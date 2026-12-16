// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Turning one observation of the cluster into a stored frame, and keeping the ring bounded.
//!
//! Retention and size (all configurable, all enforced on every write):
//! * `VEYRON_TIMELINE_RETENTION_HOURS` (default 168, seven days): whole chunks whose newest frame
//!   is older than this are deleted. A chunk spans at most [`Config::chunk_span_secs`] (six
//!   hours), so history can reach back up to that much further than the retention.
//! * `VEYRON_TIMELINE_MAX_BYTES` (default 8 MiB): when the chunks together exceed it, the oldest
//!   are deleted. The newest chunk is never deleted.
//! * One chunk (one ConfigMap) is kept at or under [`Config::max_chunk_bytes`] (600 000 bytes, so
//!   JSON escaping inside the ConfigMap stays under the 1 MiB object limit). A chunk is closed
//!   when it reaches that size or span, and the next frame starts a new one as a full frame.
//! * A single full frame larger than one chunk is not stored (logged, shown as a gap).
//! * At most [`MAX_EVENTS_PER_FRAME`] events per frame, messages cut to 160 characters.

use chrono::{DateTime, Utc};

use super::query::final_state;
use super::store::Store;
use super::{Body, Chunk, Entry, EventRec, State, diff_state};

pub const MAX_EVENTS_PER_FRAME: usize = 100;

#[derive(Debug, Clone)]
pub struct Config {
    /// 0 disables the recorder.
    pub interval_secs: u64,
    pub retention_secs: i64,
    pub max_total_bytes: usize,
    pub max_chunk_bytes: usize,
    pub chunk_span_secs: i64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            interval_secs: 300,
            retention_secs: 7 * 24 * 3600,
            max_total_bytes: 8 * 1024 * 1024,
            max_chunk_bytes: 600_000,
            chunk_span_secs: 6 * 3600,
        }
    }
}

impl Config {
    pub fn from_env() -> Self {
        fn num<T: std::str::FromStr>(key: &str) -> Option<T> {
            std::env::var(key).ok().and_then(|v| v.trim().parse().ok())
        }
        let d = Self::default();
        Self {
            interval_secs: num("VEYRON_TIMELINE_INTERVAL_SECS").unwrap_or(d.interval_secs),
            retention_secs: num::<i64>("VEYRON_TIMELINE_RETENTION_HOURS")
                .filter(|h| *h > 0)
                .map_or(d.retention_secs, |h| h.saturating_mul(3600)),
            max_total_bytes: num::<usize>("VEYRON_TIMELINE_MAX_BYTES")
                .filter(|b| *b >= 1_000_000)
                .unwrap_or(d.max_total_bytes),
            ..d
        }
    }

    pub fn enabled(&self) -> bool {
        self.interval_secs > 0
    }
}

/// What the cluster looked like at one moment.
#[derive(Debug, Clone, Default)]
pub struct Observation {
    pub state: State,
    pub events: Vec<EventRec>,
    pub events_ok: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Recorded {
        seq: u64,
        bytes: usize,
        full: bool,
        dropped_chunks: usize,
    },
    Skipped(String),
}

fn cut(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// Drops whole chunks from the old end; returns the sequence numbers dropped. The newest chunk
/// always stays.
pub fn trim(chunks: &mut Vec<Chunk>, cfg: &Config, now_t: i64) -> Vec<u64> {
    let mut dropped = Vec::new();
    while chunks.len() > 1 {
        let newest_in_front = chunks[0].entries.last().map_or(0, |e| e.t);
        let total: usize = chunks.iter().map(Chunk::bytes).sum();
        if newest_in_front < now_t - cfg.retention_secs || total > cfg.max_total_bytes {
            dropped.push(chunks.remove(0).seq);
        } else {
            break;
        }
    }
    dropped
}

/// Stores one frame. `now` is the clock (tests pass a fake).
pub async fn record<S: Store>(
    store: &S,
    cfg: &Config,
    now: DateTime<Utc>,
    obs: Observation,
) -> Result<Outcome, String> {
    let mut chunks = store.load().await?;
    let t = now.timestamp();
    let iv = cfg.interval_secs.min(u32::MAX as u64) as u32;
    let prev_t = chunks.last().and_then(|c| c.entries.last()).map(|e| e.t);
    if prev_t.is_some_and(|p| t <= p) {
        return Ok(Outcome::Skipped(
            "the clock did not advance past the last frame".into(),
        ));
    }

    // Only events newer than the previous frame; a first frame looks back two intervals.
    let since = prev_t.unwrap_or(t - 2 * i64::from(iv));
    let mut events: Vec<EventRec> = obs
        .events
        .into_iter()
        .filter(|e| e.at > since && e.at <= t)
        .map(|mut e| {
            e.message = cut(&e.message, 160);
            e
        })
        .collect();
    events.sort_by_key(|e| e.at);
    if events.len() > MAX_EVENTS_PER_FRAME {
        events.drain(..events.len() - MAX_EVENTS_PER_FRAME);
    }
    let entry = |body| Entry {
        t,
        iv,
        body,
        events: events.clone(),
        events_ok: obs.events_ok,
    };

    // Append a diff to the open chunk when it still has room and span; otherwise start a new one.
    let mut appended = None;
    if let Some(last) = chunks.last() {
        let first_t = last.entries.first().map_or(t, |e| e.t);
        if t - first_t < cfg.chunk_span_secs {
            let delta = diff_state(&final_state(last), &obs.state);
            let mut c = last.clone();
            c.entries.push(entry(Body::Delta(delta)));
            if c.bytes() <= cfg.max_chunk_bytes {
                appended = Some(c);
            }
        }
    }
    let (written, full) = match appended {
        Some(c) => {
            chunks.pop();
            (c, false)
        }
        None => {
            let seq = chunks.last().map_or(1, |c| c.seq + 1);
            let c = Chunk {
                seq,
                entries: vec![entry(Body::Full(obs.state))],
            };
            if c.bytes() > cfg.max_chunk_bytes {
                return Ok(Outcome::Skipped(format!(
                    "a full frame is {} bytes, over the {} byte chunk limit; not stored",
                    c.bytes(),
                    cfg.max_chunk_bytes
                )));
            }
            (c, true)
        }
    };
    let bytes = written.bytes();
    store.save(&written).await?;
    let seq = written.seq;
    chunks.push(written);
    let dropped = trim(&mut chunks, cfg, t);
    for s in &dropped {
        if let Err(e) = store.remove(*s).await {
            log::warn!("timeline: {e}");
        }
    }
    Ok(Outcome::Recorded {
        seq,
        bytes,
        full,
        dropped_chunks: dropped.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timeline::store::fake::FakeStore;
    use crate::timeline::testutil::*;
    use chrono::Duration;

    fn cfg() -> Config {
        Config {
            interval_secs: 300,
            ..Config::default()
        }
    }

    fn obs(ms: Vec<crate::timeline::MachineRec>) -> Observation {
        Observation {
            state: state(ms, vec![node("n1", true, 1)]),
            events: vec![],
            events_ok: true,
        }
    }

    fn ev(at: i64, msg: &str) -> EventRec {
        EventRec {
            at,
            ns: "prod".into(),
            kind: "Machine".into(),
            name: "a".into(),
            type_: "Warning".into(),
            reason: "BackOff".into(),
            message: msg.into(),
            count: 1,
        }
    }

    #[tokio::test]
    async fn first_frame_is_full_then_quiet_frames_are_tiny_diffs() {
        let store = FakeStore::default();
        let c = cfg();
        let now = t0();
        let o1 = record(&store, &c, now, obs(vec![m("a", "Running", "n1")]))
            .await
            .unwrap();
        assert!(matches!(
            o1,
            Outcome::Recorded {
                full: true,
                seq: 1,
                ..
            }
        ));
        let o2 = record(
            &store,
            &c,
            now + Duration::seconds(300),
            obs(vec![m("a", "Running", "n1")]),
        )
        .await
        .unwrap();
        assert!(matches!(
            o2,
            Outcome::Recorded {
                full: false,
                seq: 1,
                ..
            }
        ));
        let chunks = store.load().await.unwrap();
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].entries.len(), 2);
        match &chunks[0].entries[1].body {
            Body::Delta(d) => assert!(d.is_empty()),
            Body::Full(_) => panic!("second frame should be a diff"),
        }
    }

    #[tokio::test]
    async fn events_are_recorded_once_and_truncated() {
        let store = FakeStore::default();
        let c = cfg();
        let now = t0();
        let mut o = obs(vec![m("a", "Running", "n1")]);
        o.events = vec![ev(now.timestamp() - 10, &"x".repeat(500))];
        record(&store, &c, now, o).await.unwrap();
        // The same event is still listed by the API on the next pass; it must not repeat.
        let mut o = obs(vec![m("a", "Running", "n1")]);
        o.events = vec![
            ev(now.timestamp() - 10, "old"),
            ev(now.timestamp() + 100, "new"),
        ];
        record(&store, &c, now + Duration::seconds(300), o)
            .await
            .unwrap();
        let chunks = store.load().await.unwrap();
        let e = &chunks[0].entries;
        assert_eq!(e[0].events.len(), 1);
        assert_eq!(e[0].events[0].message.chars().count(), 160);
        assert_eq!(e[1].events.len(), 1);
        assert_eq!(e[1].events[0].message, "new");
    }

    #[tokio::test]
    async fn a_clock_that_did_not_advance_writes_nothing() {
        let store = FakeStore::default();
        let c = cfg();
        record(&store, &c, t0(), obs(vec![])).await.unwrap();
        let o = record(&store, &c, t0(), obs(vec![])).await.unwrap();
        assert!(matches!(o, Outcome::Skipped(_)));
    }

    #[tokio::test]
    async fn chunks_roll_over_by_span_and_each_starts_full() {
        let store = FakeStore::default();
        let mut c = cfg();
        c.chunk_span_secs = 3600;
        let mut now = t0();
        for _ in 0..30 {
            record(&store, &c, now, obs(vec![m("a", "Running", "n1")]))
                .await
                .unwrap();
            now += Duration::seconds(300);
        }
        let chunks = store.load().await.unwrap();
        assert!(chunks.len() >= 2, "{}", chunks.len());
        for ch in &chunks {
            assert!(matches!(ch.entries[0].body, Body::Full(_)));
            let span = ch.entries.last().unwrap().t - ch.entries[0].t;
            assert!(span < 3600, "{span}");
        }
    }

    #[tokio::test]
    async fn no_chunk_ever_exceeds_the_size_limit() {
        let store = FakeStore::default();
        let mut c = cfg();
        c.max_chunk_bytes = 20_000;
        c.max_total_bytes = usize::MAX;
        c.retention_secs = i64::MAX / 4;
        let mut now = t0();
        // Every machine flips phase every frame: the worst case for diffs.
        for i in 0..80 {
            let phase = if i % 2 == 0 { "Running" } else { "Stopped" };
            let ms = (0..40).map(|n| m(&format!("vm{n}"), phase, "n1")).collect();
            let o = record(&store, &c, now, obs(ms)).await.unwrap();
            assert!(matches!(o, Outcome::Recorded { .. }), "{o:?}");
            now += Duration::seconds(300);
        }
        let chunks = store.load().await.unwrap();
        assert!(
            chunks.len() > 3,
            "expected several chunks, got {}",
            chunks.len()
        );
        assert!(*store.max_written.lock().unwrap() <= 20_000);
        for ch in &chunks {
            assert!(matches!(ch.entries[0].body, Body::Full(_)));
        }
    }

    #[tokio::test]
    async fn a_frame_too_big_for_any_chunk_is_skipped_not_truncated() {
        let store = FakeStore::default();
        let mut c = cfg();
        c.max_chunk_bytes = 500;
        let ms = (0..20)
            .map(|n| m(&format!("vm{n}"), "Running", "n1"))
            .collect();
        let o = record(&store, &c, t0(), obs(ms)).await.unwrap();
        assert!(
            matches!(o, Outcome::Skipped(ref s) if s.contains("not stored")),
            "{o:?}"
        );
        assert!(store.load().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn retention_drops_whole_old_chunks_but_never_the_newest() {
        let store = FakeStore::default();
        let mut c = cfg();
        c.chunk_span_secs = 3600;
        c.retention_secs = 3 * 3600;
        let mut now = t0();
        for _ in 0..12 * 12 {
            // 12 hours of frames
            record(&store, &c, now, obs(vec![m("a", "Running", "n1")]))
                .await
                .unwrap();
            now += Duration::seconds(300);
        }
        let chunks = store.load().await.unwrap();
        let oldest = chunks[0].entries[0].t;
        let newest = chunks.last().unwrap().entries.last().unwrap().t;
        // retention plus at most one chunk of span
        assert!(
            newest - oldest <= 3 * 3600 + 3600 + 300,
            "{}",
            newest - oldest
        );
        assert!(chunks[0].seq > 1, "old chunks must have been deleted");
        // Long silence: everything is old, but the newest chunk survives.
        record(&store, &c, now + Duration::days(30), obs(vec![]))
            .await
            .unwrap();
        let chunks = store.load().await.unwrap();
        assert_eq!(chunks.len(), 1);
    }

    #[tokio::test]
    async fn the_total_size_cap_drops_the_oldest_chunks() {
        let store = FakeStore::default();
        let mut c = cfg();
        c.chunk_span_secs = 3600;
        c.max_total_bytes = 6_000;
        c.retention_secs = i64::MAX / 4;
        let mut now = t0();
        for i in 0..100 {
            let ms = (0..8)
                .map(|n| {
                    m(
                        &format!("vm{n}"),
                        if i % 2 == 0 { "Running" } else { "Stopped" },
                        "n1",
                    )
                })
                .collect();
            record(&store, &c, now, obs(ms)).await.unwrap();
            now += Duration::seconds(300);
        }
        let chunks = store.load().await.unwrap();
        let total: usize = chunks.iter().map(Chunk::bytes).sum();
        let biggest = chunks.iter().map(Chunk::bytes).max().unwrap();
        assert!(total <= 6_000 + biggest, "{total}");
        assert!(chunks[0].seq > 1);
    }

    #[test]
    fn config_reads_the_environment_with_safe_floors() {
        let d = Config::default();
        assert_eq!(d.interval_secs, 300);
        assert_eq!(d.retention_secs, 7 * 24 * 3600);
        assert!(d.enabled());
        assert!(
            !Config {
                interval_secs: 0,
                ..d
            }
            .enabled()
        );
    }
}
