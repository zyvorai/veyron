// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Reading the recording: the frame list, the fleet at a moment, what changed between two
//! moments, and one machine's history. Plain functions over the stored chunks, so they are tested
//! with an in-memory store and explicit times.
//!
//! A frame is the whole truth about its instant and nothing more. When there is no frame close to
//! the time asked (the recorder was down, disabled, or not yet running) the answer is a gap or
//! "before history", never a guess from the frames either side. `diff` clamps to the frames it
//! has and says so.

use chrono::DateTime;
use serde::Serialize;

use super::record::Config;
use super::{Body, Chunk, Entry, EventRec, MachineRec, NodeRec, State, apply_delta};

pub fn rfc(t: i64) -> String {
    DateTime::from_timestamp(t, 0)
        .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        .unwrap_or_default()
}

/// A frame later than this after the previous one means frames were missed.
pub fn gap_limit(e: &Entry) -> i64 {
    2 * i64::from(e.iv.max(1))
}

/// The state after each entry, one chunk at a time (every chunk starts from a full frame).
pub fn replay_chunk<'a>(c: &'a Chunk, mut f: impl FnMut(&'a Entry, &State)) {
    let mut state: Option<State> = None;
    for e in &c.entries {
        match (&e.body, state.as_mut()) {
            (Body::Full(s), _) => state = Some(s.clone()),
            (Body::Delta(d), Some(st)) => apply_delta(st, d),
            // A diff with nothing to apply to (a damaged chunk): skip until a full frame.
            (Body::Delta(_), None) => continue,
        }
        if let Some(st) = state.as_ref() {
            f(e, st);
        }
    }
}

pub fn replay<'a>(chunks: &'a [Chunk], mut f: impl FnMut(&'a Entry, &State)) {
    for c in chunks {
        replay_chunk(c, &mut f);
    }
}

pub fn final_state(c: &Chunk) -> State {
    let mut out = State::default();
    replay_chunk(c, |_, s| out = s.clone());
    out
}

fn all_entries(chunks: &[Chunk]) -> impl Iterator<Item = &Entry> {
    chunks.iter().flat_map(|c| c.entries.iter())
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Gap {
    pub from: String,
    pub from_unix: i64,
    /// Absent while the gap is still open (no frame since).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to_unix: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seconds: Option<i64>,
    pub ongoing: bool,
}

fn gap(from: i64, to: Option<i64>) -> Gap {
    Gap {
        from: rfc(from),
        from_unix: from,
        to: to.map(rfc),
        to_unix: to,
        seconds: to.map(|t| t - from),
        ongoing: to.is_none(),
    }
}

/// Every stretch with no frames, including one still open at `now_t`.
pub fn gaps(chunks: &[Chunk], now_t: i64) -> Vec<Gap> {
    let mut out = Vec::new();
    let mut prev: Option<&Entry> = None;
    for e in all_entries(chunks) {
        if let Some(p) = prev
            && e.t - p.t > gap_limit(p)
        {
            out.push(gap(p.t, Some(e.t)));
        }
        prev = Some(e);
    }
    if let Some(p) = prev
        && now_t - p.t > gap_limit(p)
    {
        out.push(gap(p.t, None));
    }
    out
}

/// Gaps that touch `[from, to]`.
fn gaps_in(chunks: &[Chunk], now_t: i64, from: i64, to: i64) -> Vec<Gap> {
    gaps(chunks, now_t)
        .into_iter()
        .filter(|g| g.to_unix.is_none_or(|e| e >= from) && g.from_unix <= to)
        .collect()
}

fn span_text(secs: i64) -> String {
    let secs = secs.max(0);
    if secs < 120 {
        format!("{secs} seconds")
    } else if secs < 2 * 3600 {
        format!("{} minutes", secs / 60)
    } else if secs < 2 * 86400 {
        format!("{} hours", secs / 3600)
    } else {
        format!("{} days", secs / 86400)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct RecorderInfo {
    pub enabled: bool,
    pub interval_secs: u64,
    pub retention_hours: i64,
    pub max_bytes: usize,
    pub frames: usize,
    pub chunks: usize,
    pub bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_frame: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_frame: Option<String>,
    /// How far back the recording reaches.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub history_seconds: Option<i64>,
    /// One sentence a person can read: how long the recorder has been going, or why there is
    /// nothing yet.
    pub summary: String,
}

pub fn recorder_info(chunks: &[Chunk], cfg: &Config, now_t: i64) -> RecorderInfo {
    let frames: usize = chunks.iter().map(|c| c.entries.len()).sum();
    let first = all_entries(chunks).next().map(|e| e.t);
    let last = chunks.last().and_then(|c| c.entries.last()).map(|e| e.t);
    let summary = match (first, last) {
        _ if !cfg.enabled() && frames == 0 => {
            "The recorder is disabled (VEYRON_TIMELINE_INTERVAL_SECS=0) and has recorded nothing."
                .to_string()
        }
        (Some(f), Some(l)) => {
            let mut s = format!(
                "{frames} frame(s) covering {} (since {}).",
                span_text(l - f),
                rfc(f)
            );
            if !cfg.enabled() {
                s.push_str(" The recorder is disabled now, so this history is not growing.");
            } else if now_t - l > 2 * cfg.interval_secs as i64 {
                s.push_str(&format!(
                    " No frame for {}: the recorder is not running or cannot read the cluster.",
                    span_text(now_t - l)
                ));
            }
            s
        }
        _ => format!(
            "No frames yet. The recorder takes one every {} once the API has been up that long.",
            span_text(cfg.interval_secs as i64)
        ),
    };
    RecorderInfo {
        enabled: cfg.enabled(),
        interval_secs: cfg.interval_secs,
        retention_hours: cfg.retention_secs / 3600,
        max_bytes: cfg.max_total_bytes,
        frames,
        chunks: chunks.len(),
        bytes: chunks.iter().map(Chunk::bytes).sum(),
        first_frame: first.map(rfc),
        last_frame: last.map(rfc),
        history_seconds: first.zip(last).map(|(f, l)| l - f),
        summary,
    }
}

// ── frames ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct FrameInfo {
    pub at: String,
    pub unix: i64,
    pub full: bool,
    pub machines: usize,
    pub nodes: usize,
    pub machines_changed: usize,
    pub machines_removed: usize,
    pub nodes_changed: usize,
    pub events: usize,
    pub events_ok: bool,
    /// Seconds with no frame before this one, when that is a gap.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gap_before_seconds: Option<i64>,
}

/// Frames with `from <= t <= to`, newest `limit` of them. The flag says some were cut.
pub fn frames(chunks: &[Chunk], from: i64, to: i64, limit: usize) -> (Vec<FrameInfo>, bool) {
    let mut out = Vec::new();
    let mut prev: Option<&Entry> = None;
    replay(chunks, |e, s| {
        let gap_before = prev.and_then(|p| (e.t - p.t > gap_limit(p)).then_some(e.t - p.t));
        prev = Some(e);
        if e.t < from || e.t > to {
            return;
        }
        let (full, mc, mr, nc) = match &e.body {
            Body::Full(_) => (true, 0, 0, 0),
            Body::Delta(d) => (false, d.ms.len(), d.md.len(), d.ns.len() + d.nd.len()),
        };
        out.push(FrameInfo {
            at: rfc(e.t),
            unix: e.t,
            full,
            machines: s.machines.len(),
            nodes: s.nodes.len(),
            machines_changed: mc,
            machines_removed: mr,
            nodes_changed: nc,
            events: e.events.len(),
            events_ok: e.events_ok,
            gap_before_seconds: gap_before,
        });
    });
    let truncated = out.len() > limit;
    if truncated {
        out.drain(..out.len() - limit);
    }
    (out, truncated)
}

// ── at ─────────────────────────────────────────────────────────────

/// The newest frame at or before `t` and the fleet as it recorded it. No judgement about gaps.
pub fn state_upto(chunks: &[Chunk], t: i64) -> Option<(State, i64)> {
    let chunk = chunks
        .iter()
        .rev()
        .find(|c| c.entries.first().is_some_and(|e| e.t <= t))?;
    let mut found: Option<(State, i64)> = None;
    replay_chunk(chunk, |e, s| {
        if e.t <= t {
            found = Some((s.clone(), e.t));
        }
    });
    found
}

/// The first frame at or after `t`.
pub fn first_frame_from(chunks: &[Chunk], t: i64) -> Option<(State, i64)> {
    let mut found: Option<(State, i64)> = None;
    replay(chunks, |e, s| {
        if found.is_none() && e.t >= t {
            found = Some((s.clone(), e.t));
        }
    });
    found
}

#[derive(Debug, Clone, Serialize)]
pub struct At {
    pub requested: String,
    /// `ok`, `gap` (no frame near that time), `before_history` or `empty`.
    pub status: &'static str,
    pub message: String,
    /// The frame this answer is read from (status `ok` only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame: Option<String>,
    /// The nearest frames either side, so a gap or an early time can be understood.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_frame: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_frame: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub machines: Option<Vec<MachineRec>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nodes: Option<Vec<NodeRec>>,
}

pub fn at(chunks: &[Chunk], t: i64) -> At {
    let mut a = At {
        requested: rfc(t),
        status: "empty",
        message: String::new(),
        frame: None,
        previous_frame: None,
        next_frame: None,
        machines: None,
        nodes: None,
    };
    let Some(first) = all_entries(chunks).next() else {
        a.message = "Nothing has been recorded yet.".into();
        return a;
    };
    let next = first_frame_from(chunks, t + 1).map(|(_, ft)| ft);
    a.next_frame = next.map(rfc);
    let Some((state, ft)) = state_upto(chunks, t) else {
        a.status = "before_history";
        a.message = format!(
            "The recording starts at {}; nothing was recorded before that.",
            rfc(first.t)
        );
        return a;
    };
    let limit = all_entries(chunks)
        .find(|e| e.t == ft)
        .map_or(600, gap_limit);
    if t - ft > limit {
        a.status = "gap";
        a.previous_frame = Some(rfc(ft));
        a.message = match next {
            Some(n) => format!(
                "No frames between {} and {} ({}): the recorder was not running or could not read the cluster. Nothing is guessed for that time.",
                rfc(ft),
                rfc(n),
                span_text(n - ft)
            ),
            None => format!(
                "No frame since {}: the recorder is not running or cannot read the cluster. Nothing is guessed for that time.",
                rfc(ft)
            ),
        };
        return a;
    }
    a.status = "ok";
    a.frame = Some(rfc(ft));
    a.message = if ft == t {
        "Fleet as recorded at that moment.".into()
    } else {
        format!(
            "Fleet as recorded {} before that moment.",
            span_text(t - ft)
        )
    };
    a.machines = Some(state.machines.into_values().collect());
    a.nodes = Some(state.nodes.into_values().collect());
    a
}

// ── diff ───────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Change {
    pub ns: String,
    pub name: String,
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct MachineChanges {
    pub created: Vec<MachineRec>,
    pub deleted: Vec<MachineRec>,
    pub phase_changed: Vec<Change>,
    pub moved_node: Vec<Change>,
    pub resized: Vec<Change>,
    pub restarted: Vec<Change>,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct NodeChanges {
    pub added: Vec<NodeRec>,
    pub removed: Vec<NodeRec>,
    pub state_changed: Vec<Change>,
}

pub const MAX_DIFF_EVENTS: usize = 200;

#[derive(Debug, Clone, Serialize)]
pub struct DiffReport {
    pub requested_from: String,
    pub requested_to: String,
    /// The frames actually compared; absent when there were none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_frame: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to_frame: Option<String>,
    pub notes: Vec<String>,
    pub machines: MachineChanges,
    pub nodes: NodeChanges,
    pub events: Vec<EventRec>,
    pub events_truncated: bool,
    pub gaps: Vec<Gap>,
}

fn size_text(m: &MachineRec) -> String {
    let cpu = if m.cpu.is_empty() { "?" } else { &m.cpu };
    let mem = if m.mem.is_empty() { "?" } else { &m.mem };
    format!("{cpu} vCPU / {mem}")
}

fn node_text(n: &Option<String>) -> String {
    n.clone().unwrap_or_else(|| "-".into())
}

fn ready_text(r: bool) -> String {
    if r { "Ready" } else { "NotReady" }.into()
}

pub fn diff_states(from: &State, to: &State) -> (MachineChanges, NodeChanges) {
    let mut mc = MachineChanges::default();
    for (k, m) in &to.machines {
        let Some(p) = from.machines.get(k) else {
            mc.created.push(m.clone());
            continue;
        };
        let ch = |a: String, b: String| Change {
            ns: m.ns.clone(),
            name: m.name.clone(),
            from: a,
            to: b,
        };
        if p.phase != m.phase {
            mc.phase_changed.push(ch(p.phase.clone(), m.phase.clone()));
        }
        if p.node != m.node {
            mc.moved_node
                .push(ch(node_text(&p.node), node_text(&m.node)));
        }
        if p.cpu != m.cpu || p.mem != m.mem {
            mc.resized.push(ch(size_text(p), size_text(m)));
        }
        if m.restarts > p.restarts {
            mc.restarted
                .push(ch(p.restarts.to_string(), m.restarts.to_string()));
        }
    }
    for (k, m) in &from.machines {
        if !to.machines.contains_key(k) {
            mc.deleted.push(m.clone());
        }
    }
    let mut nc = NodeChanges::default();
    for (k, n) in &to.nodes {
        match from.nodes.get(k) {
            None => nc.added.push(n.clone()),
            Some(p) if p.ready != n.ready => nc.state_changed.push(Change {
                ns: String::new(),
                name: n.name.clone(),
                from: ready_text(p.ready),
                to: ready_text(n.ready),
            }),
            Some(_) => {}
        }
    }
    for (k, n) in &from.nodes {
        if !to.nodes.contains_key(k) {
            nc.removed.push(n.clone());
        }
    }
    (mc, nc)
}

/// What changed between two moments. Compares the fleet at the frame covering `from` (or the
/// first frame after it) with the last frame at or before `to`; frames in between are not
/// compared, so a machine that stopped and started again shows no change here (the machine
/// history shows it).
pub fn diff(chunks: &[Chunk], from: i64, to: i64, now_t: i64) -> DiffReport {
    let mut r = DiffReport {
        requested_from: rfc(from),
        requested_to: rfc(to),
        from_frame: None,
        to_frame: None,
        notes: vec![],
        machines: MachineChanges::default(),
        nodes: NodeChanges::default(),
        events: vec![],
        events_truncated: false,
        gaps: gaps_in(chunks, now_t, from, to),
    };
    if from > to {
        r.notes.push("`from` is after `to`.".into());
        return r;
    }
    if chunks.is_empty() {
        r.notes.push("Nothing has been recorded yet.".into());
        return r;
    }
    let start = if at(chunks, from).status == "ok" {
        state_upto(chunks, from)
    } else {
        let s = first_frame_from(chunks, from);
        if s.is_some() {
            r.notes.push(format!(
                "No frame covers {}; comparing from the first frame after it.",
                rfc(from)
            ));
        }
        s
    };
    let end = state_upto(chunks, to);
    let (Some((sa, ta)), Some((sb, tb))) = (start, end) else {
        r.notes
            .push("The recording has no frames in that range.".into());
        return r;
    };
    if ta > tb {
        r.notes
            .push("The recording has no frames in that range.".into());
        return r;
    }
    if at(chunks, to).status != "ok" {
        r.notes.push(format!(
            "No frame covers {}; comparing up to the last frame before it ({}).",
            rfc(to),
            rfc(tb)
        ));
    }
    r.from_frame = Some(rfc(ta));
    r.to_frame = Some(rfc(tb));
    if ta == tb {
        r.notes
            .push("Both ends are the same frame, so nothing can differ.".into());
    }
    let (mc, nc) = diff_states(&sa, &sb);
    r.machines = mc;
    r.nodes = nc;
    for e in all_entries(chunks).filter(|e| e.t > ta && e.t <= tb) {
        r.events.extend(e.events.iter().cloned());
    }
    if r.events.len() > MAX_DIFF_EVENTS {
        r.events_truncated = true;
        r.events.drain(..r.events.len() - MAX_DIFF_EVENTS);
    }
    if !r.gaps.is_empty() {
        r.notes.push(
            "The range contains gaps with no frames; changes inside a gap show only as their end result."
                .into(),
        );
    }
    r
}

// ── per machine ────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct HistoryItem {
    pub at: String,
    pub unix: i64,
    /// `appeared`, `disappeared`, `phase`, `node`, `resized`, `restarts`, `health` or `conditions`.
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// The change happened somewhere in a stretch with no frames; `at` is when it was first seen.
    pub after_gap: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct MachineHistory {
    pub ns: String,
    pub name: String,
    /// Seen in at least one frame.
    pub found: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_seen: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_seen: Option<String>,
    /// The record at the newest frame at or before the start of the range.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at_start: Option<MachineRec>,
    /// The record in the newest frame.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current: Option<MachineRec>,
    pub changes: Vec<HistoryItem>,
    pub events: Vec<EventRec>,
    pub gaps: Vec<Gap>,
}

pub fn machine_history(
    chunks: &[Chunk],
    ns: &str,
    name: &str,
    from: i64,
    to: i64,
    now_t: i64,
) -> MachineHistory {
    let key = format!("{ns}/{name}");
    let mut h = MachineHistory {
        ns: ns.into(),
        name: name.into(),
        found: false,
        first_seen: None,
        last_seen: None,
        at_start: None,
        current: None,
        changes: vec![],
        events: vec![],
        gaps: gaps_in(chunks, now_t, from, to),
    };
    let mut prev: Option<(Option<MachineRec>, &Entry)> = None;
    replay(chunks, |e, s| {
        let cur = s.machines.get(&key).cloned();
        if cur.is_some() {
            h.found = true;
            h.first_seen.get_or_insert_with(|| rfc(e.t));
            h.last_seen = Some(rfc(e.t));
        }
        if e.t <= from {
            h.at_start = cur.clone();
        }
        if e.t >= from && e.t <= to {
            for ev in &e.events {
                if ev.kind == "Machine" && ev.name == name && ev.ns == ns {
                    h.events.push(ev.clone());
                }
            }
            if let Some((p, pe)) = &prev {
                let after_gap = e.t - pe.t > gap_limit(pe);
                push_changes(&mut h.changes, e.t, p.as_ref(), cur.as_ref(), after_gap);
            }
        }
        h.current = cur.clone();
        prev = Some((cur, e));
    });
    h
}

fn push_changes(
    out: &mut Vec<HistoryItem>,
    t: i64,
    p: Option<&MachineRec>,
    c: Option<&MachineRec>,
    after_gap: bool,
) {
    let mut add = |kind: &'static str, from: Option<String>, to: Option<String>| {
        out.push(HistoryItem {
            at: rfc(t),
            unix: t,
            kind,
            from,
            to,
            after_gap,
        });
    };
    match (p, c) {
        (None, Some(c)) => add("appeared", None, Some(c.phase.clone())),
        (Some(p), None) => add("disappeared", Some(p.phase.clone()), None),
        (Some(p), Some(c)) => {
            if p.phase != c.phase {
                add("phase", Some(p.phase.clone()), Some(c.phase.clone()));
            }
            if p.node != c.node {
                add("node", p.node.clone(), c.node.clone());
            }
            if p.cpu != c.cpu || p.mem != c.mem {
                add("resized", Some(size_text(p)), Some(size_text(c)));
            }
            if c.restarts > p.restarts {
                add(
                    "restarts",
                    Some(p.restarts.to_string()),
                    Some(c.restarts.to_string()),
                );
            }
            if p.conds != c.conds {
                add("conditions", Some(p.conds.clone()), Some(c.conds.clone()));
            }
            if let (Some(a), Some(b)) = (p.health, c.health)
                && super::grade(a) != super::grade(b)
            {
                add(
                    "health",
                    Some(format!("{a} ({})", super::grade(a))),
                    Some(format!("{b} ({})", super::grade(b))),
                );
            }
        }
        (None, None) => {}
    }
}

/// Namespaces in which a machine called `name` appears in any frame.
pub fn namespaces_of(chunks: &[Chunk], name: &str) -> Vec<String> {
    let mut out = std::collections::BTreeSet::new();
    replay(chunks, |_, s| {
        for m in s.machines.values().filter(|m| m.name == name) {
            out.insert(m.ns.clone());
        }
    });
    out.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timeline::record::{Observation, record};
    use crate::timeline::store::{Store, fake::FakeStore};
    use crate::timeline::testutil::*;
    use chrono::Duration;

    type Frame = (i64, Vec<MachineRec>, Vec<NodeRec>);

    /// Records frames (seconds after t0) through the real recorder into a fake store.
    async fn build(frames: Vec<Frame>, cfg: &Config) -> Vec<Chunk> {
        let store = FakeStore::default();
        for (off, ms, ns) in frames {
            let obs = Observation {
                state: state(ms, ns),
                events: vec![],
                events_ok: true,
            };
            record(&store, cfg, t0() + Duration::seconds(off), obs)
                .await
                .unwrap();
        }
        store.load().await.unwrap()
    }

    fn secs(off: i64) -> i64 {
        t0().timestamp() + off
    }

    fn quiet(off: i64) -> Frame {
        (
            off,
            vec![m("a", "Running", "n1")],
            vec![node("n1", true, 1)],
        )
    }

    #[tokio::test]
    async fn at_reconstructs_the_fleet_through_diff_frames() {
        let cfg = Config::default();
        let chunks = build(
            vec![
                quiet(0),
                (
                    300,
                    vec![m("a", "Stopped", "n1"), m("b", "Running", "n2")],
                    vec![node("n1", true, 1), node("n2", true, 1)],
                ),
                (
                    600,
                    vec![m("b", "Running", "n2")],
                    vec![node("n2", true, 1)],
                ),
            ],
            &cfg,
        )
        .await;
        let a = at(&chunks, secs(0));
        assert_eq!(a.status, "ok");
        assert_eq!(a.machines.as_ref().unwrap().len(), 1);
        let a = at(&chunks, secs(310));
        assert_eq!(a.status, "ok");
        let ms = a.machines.unwrap();
        assert_eq!(ms.len(), 2);
        assert_eq!(ms[0].phase, "Stopped");
        assert_eq!(a.nodes.unwrap().len(), 2);
        let a = at(&chunks, secs(650));
        assert_eq!(a.machines.unwrap().len(), 1);
        assert_eq!(a.nodes.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn before_history_and_empty_are_stated_not_invented() {
        let cfg = Config::default();
        assert_eq!(at(&[], secs(0)).status, "empty");
        let chunks = build(vec![quiet(0)], &cfg).await;
        let a = at(&chunks, secs(-3600));
        assert_eq!(a.status, "before_history");
        assert!(a.machines.is_none());
        assert_eq!(a.next_frame, Some(rfc(secs(0))));
    }

    #[tokio::test]
    async fn a_missed_stretch_is_a_gap_and_at_inside_it_has_no_state() {
        let cfg = Config::default();
        // Frames every 5 minutes, then nothing for 2 hours (API pod down), then frames again.
        let chunks = build(
            vec![
                quiet(0),
                quiet(300),
                quiet(600),
                quiet(600 + 7200),
                quiet(600 + 7500),
            ],
            &cfg,
        )
        .await;
        let g = gaps(&chunks, secs(600 + 7500));
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].from_unix, secs(600));
        assert_eq!(g[0].to_unix, Some(secs(7800)));
        assert_eq!(g[0].seconds, Some(7200));
        assert!(!g[0].ongoing);
        let a = at(&chunks, secs(600 + 3600));
        assert_eq!(a.status, "gap");
        assert!(a.machines.is_none());
        assert_eq!(a.previous_frame, Some(rfc(secs(600))));
        assert_eq!(a.next_frame, Some(rfc(secs(7800))));
        // Just after a frame is still fine.
        assert_eq!(at(&chunks, secs(600 + 200)).status, "ok");
    }

    #[tokio::test]
    async fn an_open_gap_is_reported_as_ongoing() {
        let cfg = Config::default();
        let chunks = build(vec![quiet(0), quiet(300)], &cfg).await;
        assert!(gaps(&chunks, secs(300 + 400)).is_empty());
        let g = gaps(&chunks, secs(300 + 4000));
        assert_eq!(g.len(), 1);
        assert!(g[0].ongoing && g[0].to.is_none());
        let info = recorder_info(&chunks, &cfg, secs(300 + 4000));
        assert!(info.summary.contains("No frame for"), "{}", info.summary);
    }

    #[tokio::test]
    async fn diff_lists_every_kind_of_change() {
        let cfg = Config::default();
        let mut resized = m("c", "Running", "n1");
        resized.cpu = "4".into();
        let mut restarted = m("d", "Running", "n1");
        restarted.restarts = 2;
        let chunks = build(
            vec![
                (
                    0,
                    vec![
                        m("a", "Running", "n1"),
                        m("b", "Running", "n1"),
                        m("c", "Running", "n1"),
                        m("d", "Running", "n1"),
                        m("gone", "Running", "n1"),
                    ],
                    vec![node("n1", true, 5), node("n3", true, 0)],
                ),
                (
                    300,
                    vec![
                        m("a", "Stopped", "n1"),
                        m("b", "Running", "n2"),
                        resized,
                        restarted,
                        m("new", "Running", "n2"),
                    ],
                    vec![node("n1", false, 4), node("n2", true, 1)],
                ),
            ],
            &cfg,
        )
        .await;
        let d = diff(&chunks, secs(0), secs(300), secs(300));
        assert_eq!(d.notes, Vec::<String>::new());
        assert_eq!(d.machines.created.len(), 1);
        assert_eq!(d.machines.created[0].name, "new");
        assert_eq!(d.machines.deleted[0].name, "gone");
        assert_eq!(d.machines.phase_changed[0].name, "a");
        assert_eq!(d.machines.phase_changed[0].to, "Stopped");
        assert_eq!(d.machines.moved_node[0].name, "b");
        assert_eq!(d.machines.moved_node[0].from, "n1");
        assert_eq!(d.machines.moved_node[0].to, "n2");
        assert_eq!(d.machines.resized[0].name, "c");
        assert_eq!(d.machines.resized[0].to, "4 vCPU / 4096Mi");
        assert_eq!(d.machines.restarted[0].to, "2");
        assert_eq!(d.nodes.added[0].name, "n2");
        assert_eq!(d.nodes.removed[0].name, "n3");
        assert_eq!(d.nodes.state_changed[0].name, "n1");
        assert_eq!(d.nodes.state_changed[0].to, "NotReady");
    }

    #[tokio::test]
    async fn diff_clamps_to_observed_frames_and_says_so() {
        let cfg = Config::default();
        let chunks = build(
            vec![
                quiet(0),
                quiet(300),
                (
                    7500,
                    vec![m("a", "Stopped", "n1")],
                    vec![node("n1", true, 1)],
                ),
                (
                    7800,
                    vec![m("a", "Stopped", "n1")],
                    vec![node("n1", true, 1)],
                ),
            ],
            &cfg,
        )
        .await;
        // `from` is inside the outage: compare from the first frame after it.
        let d = diff(&chunks, secs(3000), secs(7800), secs(7800));
        assert_eq!(d.from_frame, Some(rfc(secs(7500))));
        assert!(d.notes.iter().any(|n| n.contains("No frame covers")));
        assert!(d.machines.phase_changed.is_empty());
        assert_eq!(d.gaps.len(), 1);
        // The whole window across the outage sees only the end result.
        let d = diff(&chunks, secs(0), secs(7800), secs(7800));
        assert_eq!(d.machines.phase_changed.len(), 1);
        assert!(d.notes.iter().any(|n| n.contains("gaps")));
        // `to` inside the outage stops at the last frame before it.
        let d = diff(&chunks, secs(0), secs(3000), secs(7800));
        assert_eq!(d.to_frame, Some(rfc(secs(300))));
        assert!(d.machines.phase_changed.is_empty());
        // Nothing before the recording.
        let d = diff(&chunks, secs(-9000), secs(-8000), secs(7800));
        assert!(d.from_frame.is_none());
        assert!(!d.notes.is_empty());
    }

    #[tokio::test]
    async fn machine_history_follows_one_machine_and_flags_gap_changes() {
        let cfg = Config::default();
        let mut moved = m("a", "Running", "n2");
        moved.cpu = "4".into();
        let chunks = build(
            vec![
                quiet(0),
                (
                    300,
                    vec![m("a", "Stopped", "n1")],
                    vec![node("n1", true, 1)],
                ),
                (
                    600,
                    vec![m("a", "Running", "n1")],
                    vec![node("n1", true, 1)],
                ),
                // outage, then the machine is found on another node with more CPU
                (6000, vec![moved], vec![node("n1", true, 1)]),
                (6300, vec![], vec![node("n1", true, 0)]),
            ],
            &cfg,
        )
        .await;
        let h = machine_history(&chunks, "prod", "a", secs(0), secs(6300), secs(6300));
        assert!(h.found);
        let kinds: Vec<_> = h.changes.iter().map(|c| (c.kind, c.after_gap)).collect();
        assert_eq!(
            kinds,
            vec![
                ("phase", false),
                ("phase", false),
                ("node", true),
                ("resized", true),
                ("disappeared", false),
            ]
        );
        assert_eq!(h.gaps.len(), 1);
        assert!(h.current.is_none());
        assert_eq!(h.first_seen, Some(rfc(secs(0))));
        let none = machine_history(&chunks, "prod", "nope", secs(0), secs(6300), secs(6300));
        assert!(!none.found && none.changes.is_empty());
    }

    #[tokio::test]
    async fn history_across_chunk_boundaries_does_not_invent_changes() {
        let cfg = Config {
            chunk_span_secs: 900,
            ..Config::default()
        };
        let recorded: Vec<Frame> = (0..12).map(|i| quiet(i * 300)).collect();
        let chunks = build(recorded, &cfg).await;
        assert!(chunks.len() > 2);
        let h = machine_history(&chunks, "prod", "a", secs(0), secs(4000), secs(3300));
        assert!(h.changes.is_empty(), "{:?}", h.changes);
        let a = at(&chunks, secs(2000));
        assert_eq!(a.machines.unwrap().len(), 1);
        let (f, trunc) = frames(&chunks, secs(0), secs(3300), 5);
        assert!(trunc);
        assert_eq!(f.len(), 5);
        assert_eq!(f.last().unwrap().unix, secs(3300));
    }

    #[tokio::test]
    async fn recorder_info_says_how_long_it_has_been_running() {
        let cfg = Config::default();
        let none = recorder_info(&[], &cfg, secs(0));
        assert!(
            none.summary.starts_with("No frames yet"),
            "{}",
            none.summary
        );
        let off = Config {
            interval_secs: 0,
            ..cfg.clone()
        };
        assert!(
            recorder_info(&[], &off, secs(0))
                .summary
                .contains("disabled")
        );
        let chunks = build(vec![quiet(0), quiet(300), quiet(600)], &cfg).await;
        let i = recorder_info(&chunks, &cfg, secs(650));
        assert_eq!(i.frames, 3);
        assert_eq!(i.history_seconds, Some(600));
        assert!(
            i.summary.contains("3 frame(s) covering 10 minutes"),
            "{}",
            i.summary
        );
    }
}
