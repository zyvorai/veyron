// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Time Machine, read-only.
//!
//! * `GET /timeline/frames?from&to&limit`   the recorded frames (and gaps) in a range
//! * `GET /timeline/at?time=`               the fleet as it was at a moment
//! * `GET /timeline/diff?from&to`           what changed between two moments
//! * `GET /timeline/machines/:ns/:name?from&to`  one machine's history and events
//!
//! Times are RFC 3339, unix seconds, `now`, or a span back from now (`2h`, `1d`). Every answer
//! carries a `recorder` block saying how long the recording is and whether it is running. See
//! [`crate::timeline`] for what is recorded and how it is kept.

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    routing::get,
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api::http_server::web::SharedState;
use crate::timeline::query as q;
use crate::timeline::record::Config;
use crate::timeline::store::{KubeStore, Store};
use crate::timeline::{Chunk, parse_time};

pub const MAX_FRAMES: usize = 2000;
const DAY: i64 = 86_400;

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/timeline/frames", get(frames))
        .route("/timeline/at", get(at))
        .route("/timeline/diff", get(diff))
        .route("/timeline/machines/:ns/:name", get(machine))
        .with_state(state)
}

type Failure = (StatusCode, Json<Value>);

fn bad(msg: impl Into<String>) -> Failure {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": msg.into() })),
    )
}

#[derive(Debug, Default, Deserialize)]
pub struct Range {
    pub from: Option<String>,
    pub to: Option<String>,
    pub time: Option<String>,
    pub limit: Option<usize>,
}

fn time_arg(
    raw: &Option<String>,
    name: &str,
    default: i64,
    now: DateTime<Utc>,
) -> Result<i64, Failure> {
    match raw.as_deref().filter(|s| !s.trim().is_empty()) {
        None => Ok(default),
        Some(s) => parse_time(s, now)
            .map(|t| t.timestamp())
            .map_err(|e| bad(format!("{name}: {e}"))),
    }
}

fn range(r: &Range, now: DateTime<Utc>, default_span: i64) -> Result<(i64, i64), Failure> {
    let n = now.timestamp();
    let to = time_arg(&r.to, "to", n, now)?;
    let from = time_arg(&r.from, "from", to - default_span, now)?;
    if from > to {
        return Err(bad("`from` is after `to`"));
    }
    Ok((from, to))
}

// The handlers' logic over already-loaded chunks, so it is tested without a cluster.

pub fn frames_answer(
    chunks: &[Chunk],
    cfg: &Config,
    now: DateTime<Utc>,
    r: &Range,
) -> Result<Value, Failure> {
    let (from, to) = range(r, now, DAY)?;
    let limit = r.limit.unwrap_or(500).clamp(1, MAX_FRAMES);
    let (frames, truncated) = q::frames(chunks, from, to, limit);
    Ok(json!({
        "from": q::rfc(from),
        "to": q::rfc(to),
        "frames": frames,
        "truncated": truncated,
        "gaps": q::gaps(chunks, now.timestamp())
            .into_iter()
            .filter(|g| g.to_unix.is_none_or(|e| e >= from) && g.from_unix <= to)
            .collect::<Vec<_>>(),
        "recorder": q::recorder_info(chunks, cfg, now.timestamp()),
    }))
}

pub fn at_answer(
    chunks: &[Chunk],
    cfg: &Config,
    now: DateTime<Utc>,
    r: &Range,
) -> Result<Value, Failure> {
    let raw = r
        .time
        .as_ref()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| bad("`time` is required (RFC 3339, unix seconds, or a span such as 2h)"))?;
    let t = parse_time(raw, now)
        .map_err(|e| bad(format!("time: {e}")))?
        .timestamp();
    if t > now.timestamp() {
        return Err(bad("`time` is in the future"));
    }
    let mut v = serde_json::to_value(q::at(chunks, t)).unwrap_or_default();
    v["recorder"] =
        serde_json::to_value(q::recorder_info(chunks, cfg, now.timestamp())).unwrap_or_default();
    Ok(v)
}

pub fn diff_answer(
    chunks: &[Chunk],
    cfg: &Config,
    now: DateTime<Utc>,
    r: &Range,
) -> Result<Value, Failure> {
    let (from, to) = range(r, now, 3600)?;
    let mut v =
        serde_json::to_value(q::diff(chunks, from, to, now.timestamp())).unwrap_or_default();
    v["recorder"] =
        serde_json::to_value(q::recorder_info(chunks, cfg, now.timestamp())).unwrap_or_default();
    Ok(v)
}

pub fn machine_answer(
    chunks: &[Chunk],
    cfg: &Config,
    now: DateTime<Utc>,
    ns: &str,
    name: &str,
    r: &Range,
) -> Result<(StatusCode, Value), Failure> {
    let (from, to) = range(r, now, 7 * DAY)?;
    let h = q::machine_history(chunks, ns, name, from, to, now.timestamp());
    let found = h.found;
    let mut v = serde_json::to_value(h).unwrap_or_default();
    v["from"] = json!(q::rfc(from));
    v["to"] = json!(q::rfc(to));
    v["recorder"] =
        serde_json::to_value(q::recorder_info(chunks, cfg, now.timestamp())).unwrap_or_default();
    if !found {
        v["error"] = json!(format!(
            "{ns}/{name} does not appear in any recorded frame. {}",
            v["recorder"]["summary"].as_str().unwrap_or("")
        ));
        return Ok((StatusCode::NOT_FOUND, v));
    }
    Ok((StatusCode::OK, v))
}

async fn load(state: &SharedState) -> Result<Vec<Chunk>, Failure> {
    let (client, ns) = {
        let s = state.read().await;
        (s.kube_client.client(), s.namespace.clone())
    };
    KubeStore::new(client, ns).load().await.map_err(|e| {
        log::error!("timeline: {e}");
        (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": "The recording could not be read; see the Veyron server log." })),
        )
    })
}

async fn frames(
    State(state): State<SharedState>,
    Query(r): Query<Range>,
) -> Result<Json<Value>, Failure> {
    let chunks = load(&state).await?;
    frames_answer(&chunks, &Config::from_env(), Utc::now(), &r).map(Json)
}

async fn at(
    State(state): State<SharedState>,
    Query(r): Query<Range>,
) -> Result<Json<Value>, Failure> {
    let chunks = load(&state).await?;
    at_answer(&chunks, &Config::from_env(), Utc::now(), &r).map(Json)
}

async fn diff(
    State(state): State<SharedState>,
    Query(r): Query<Range>,
) -> Result<Json<Value>, Failure> {
    let chunks = load(&state).await?;
    diff_answer(&chunks, &Config::from_env(), Utc::now(), &r).map(Json)
}

async fn machine(
    State(state): State<SharedState>,
    Path((ns, name)): Path<(String, String)>,
    Query(r): Query<Range>,
) -> Result<(StatusCode, Json<Value>), Failure> {
    let chunks = load(&state).await?;
    let (code, v) = machine_answer(&chunks, &Config::from_env(), Utc::now(), &ns, &name, &r)?;
    Ok((code, Json(v)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timeline::record::{Observation, record};
    use crate::timeline::store::fake::FakeStore;
    use crate::timeline::testutil::*;
    use chrono::Duration;

    async fn chunks() -> Vec<Chunk> {
        let store = FakeStore::default();
        let cfg = Config::default();
        for (off, phase) in [(0, "Running"), (300, "Stopped")] {
            let obs = Observation {
                state: state(vec![m("a", phase, "n1")], vec![node("n1", true, 1)]),
                events: vec![],
                events_ok: true,
            };
            record(&store, &cfg, t0() + Duration::seconds(off), obs)
                .await
                .unwrap();
        }
        store.load().await.unwrap()
    }

    fn r(from: &str, to: &str) -> Range {
        Range {
            from: Some(from.into()),
            to: Some(to.into()),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn answers_carry_the_recorder_summary_and_validate_input() {
        let c = chunks().await;
        let cfg = Config::default();
        let now = t0() + Duration::seconds(400);
        let v = diff_answer(&c, &cfg, now, &r("10m", "now")).unwrap();
        assert_eq!(v["machines"]["phase_changed"][0]["to"], "Stopped");
        assert!(
            v["recorder"]["summary"]
                .as_str()
                .unwrap()
                .contains("2 frame(s)")
        );
        assert!(diff_answer(&c, &cfg, now, &r("now", "1h")).is_err());
        assert!(diff_answer(&c, &cfg, now, &r("nonsense", "now")).is_err());
        let f = frames_answer(&c, &cfg, now, &r("1h", "now")).unwrap();
        assert_eq!(f["frames"].as_array().unwrap().len(), 2);
        let at = at_answer(
            &c,
            &cfg,
            now,
            &Range {
                time: Some("2026-12-20T10:00:00Z".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(at["status"], "ok");
        assert_eq!(at["machines"][0]["phase"], "Running");
        assert!(at_answer(&c, &cfg, now, &Range::default()).is_err());
        let future = Range {
            time: Some("2027-01-01T00:00:00Z".into()),
            ..Default::default()
        };
        assert!(at_answer(&c, &cfg, now, &future).is_err());
    }

    #[tokio::test]
    async fn an_unknown_machine_is_404_and_says_how_long_the_recorder_has_run() {
        let c = chunks().await;
        let cfg = Config::default();
        let now = t0() + Duration::seconds(400);
        let (code, v) = machine_answer(&c, &cfg, now, "prod", "a", &Range::default()).unwrap();
        assert_eq!(code, StatusCode::OK);
        assert_eq!(v["changes"][0]["kind"], "phase");
        let (code, v) = machine_answer(&c, &cfg, now, "prod", "zzz", &Range::default()).unwrap();
        assert_eq!(code, StatusCode::NOT_FOUND);
        assert!(v["error"].as_str().unwrap().contains("2 frame(s)"));
    }
}
