// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Off-hours scheduler for single Machines: a `veyron.io/schedule` annotation names a weekly window; outside
//! it the machine is stopped, and when the window opens it is started.
//!
//! This is the *window* view. Power schedules (`power_schedules.rs`) fire a start or a stop at one clock
//! time and know nothing about protection; this module keeps a machine in a window, skips protected
//! machines, and has a preview. Same limits as there: a fixed UTC offset, no zone database, no daylight
//! saving.
//!
//! Annotation: `days=mon-fri;from=08:00;to=19:00;offset=330` (`offset` is minutes east of UTC, default 0).
//! `days` is a list (`mon,wed,fri`), a range (`mon-fri`, may wrap: `fri-mon`) or `daily`. A window belongs to
//! the day it opens on; when `to` is not after `from` it runs past midnight into the next day.
//!
//! Safe by default: the worker is off unless `VEYRON_OFFHOURS_ENABLED=1`; it only looks at machines that
//! carry the annotation, never at a machine labelled `veyron.io/protected` or in an infrastructure namespace
//! (same rules as the lease reaper), and a machine is only *started* in the first [`CATCH_UP_MINUTES`] of a
//! window, so someone who stops it by hand mid-day is not overruled. A machine that is started by hand
//! outside its window is stopped again, so remove the annotation or label it protected to keep it up.
//! Every action is audited, and a notice goes to the notification channels [`NOTICE_MINUTES`] before a
//! window closes on a running machine.

use super::machine_leases::{Config, MachineView, is_protected};
use chrono::{DateTime, Datelike, Duration, NaiveTime, Utc};
use serde::Serialize;

pub const SCHEDULE_ANNOTATION: &str = "veyron.io/schedule";
/// `<rfc3339 time>|start` or `|stop`: the last action taken; also the claim written before acting.
pub const LAST_ANNOTATION: &str = "veyron.io/schedule-last";
/// The window end (rfc3339) for which the heads-up was already sent.
pub const NOTICED_ANNOTATION: &str = "veyron.io/schedule-noticed";
/// A window is opened (started) only this long after it opens.
pub const CATCH_UP_MINUTES: i64 = 10;
/// How long before a window closes the heads-up is sent.
pub const NOTICE_MINUTES: i64 = 10;
/// A failed or claimed stop is not repeated for this long.
pub const RETRY_AFTER_MINUTES: i64 = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schedule {
    /// 0 = Monday … 6 = Sunday: the day a window opens on.
    pub days: Vec<u8>,
    pub from_min: u32,
    pub to_min: u32,
    pub offset_minutes: i32,
}

const DAY_NAMES: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

fn day_index(s: &str) -> Option<u8> {
    DAY_NAMES
        .iter()
        .position(|d| *d == s.trim().to_ascii_lowercase())
        .map(|i| i as u8)
}

fn parse_days(v: &str) -> Result<Vec<u8>, String> {
    let v = v.trim().to_ascii_lowercase();
    if v == "daily" || v == "*" {
        return Ok((0..7).collect());
    }
    let mut out = Vec::new();
    for part in v.split(',') {
        if let Some((a, b)) = part.split_once('-') {
            let (a, b) = (
                day_index(a).ok_or_else(|| format!("'{a}' is not a weekday"))?,
                day_index(b).ok_or_else(|| format!("'{b}' is not a weekday"))?,
            );
            let mut d = a;
            loop {
                out.push(d);
                if d == b {
                    break;
                }
                d = (d + 1) % 7;
            }
        } else {
            out.push(day_index(part).ok_or_else(|| format!("'{part}' is not a weekday"))?);
        }
    }
    out.sort_unstable();
    out.dedup();
    if out.is_empty() {
        return Err("days is empty".into());
    }
    Ok(out)
}

fn parse_hhmm(v: &str) -> Result<u32, String> {
    use chrono::Timelike;
    NaiveTime::parse_from_str(v.trim(), "%H:%M")
        .map(|t| t.hour() * 60 + t.minute())
        .map_err(|_| format!("'{v}' is not HH:MM"))
}

pub fn parse(raw: &str) -> Result<Schedule, String> {
    let (mut days, mut from, mut to, mut offset) = (None, None, None, 0i32);
    for part in raw.split(';').map(str::trim).filter(|p| !p.is_empty()) {
        let (k, v) = part
            .split_once('=')
            .ok_or_else(|| format!("'{part}' is not key=value"))?;
        match k.trim() {
            "days" => days = Some(parse_days(v)?),
            "from" => from = Some(parse_hhmm(v)?),
            "to" => to = Some(parse_hhmm(v)?),
            "offset" => {
                offset = v
                    .trim()
                    .trim_start_matches('+')
                    .parse()
                    .map_err(|_| format!("offset '{v}' is not a number of minutes"))?;
                if !(-14 * 60..=14 * 60).contains(&offset) {
                    return Err("offset is outside -840..840 minutes".into());
                }
            }
            other => return Err(format!("unknown key '{other}'")),
        }
    }
    let (from_min, to_min) = (from.ok_or("from is missing")?, to.ok_or("to is missing")?);
    if from_min == to_min {
        return Err("from and to are the same time".into());
    }
    Ok(Schedule {
        days: days.ok_or("days is missing")?,
        from_min,
        to_min,
        offset_minutes: offset,
    })
}

/// The window (open, close) that contains `now`, if any.
pub fn window_containing(
    s: &Schedule,
    now: DateTime<Utc>,
) -> Option<(DateTime<Utc>, DateTime<Utc>)> {
    let offset = Duration::minutes(s.offset_minutes as i64);
    let local_today = (now + offset).date_naive();
    let len = if s.to_min > s.from_min {
        s.to_min - s.from_min
    } else {
        s.to_min + 1440 - s.from_min
    };
    // Today's and yesterday's window: one that opened before midnight is still open just after it.
    for back in 0..=1 {
        let date = local_today - Duration::days(back);
        if !s
            .days
            .contains(&(date.weekday().num_days_from_monday() as u8))
        {
            continue;
        }
        let open = date.and_hms_opt(s.from_min / 60, s.from_min % 60, 0)?;
        let open = DateTime::<Utc>::from_naive_utc_and_offset(open - offset, Utc);
        let close = open + Duration::minutes(len as i64);
        if open <= now && now < close {
            return Some((open, close));
        }
    }
    None
}

pub fn in_window(s: &Schedule, now: DateTime<Utc>) -> bool {
    window_containing(s, now).is_some()
}

/// What the worker knows about a machine besides its schedule.
#[derive(Debug, Clone, Default)]
pub struct State {
    pub protected: bool,
    pub skipped_namespace: bool,
    pub off: bool,
    /// Time and word (`start`/`stop`) of the last action.
    pub last: Option<(DateTime<Utc>, String)>,
    pub noticed: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "action", rename_all = "lowercase")]
pub enum Decision {
    /// Nothing to do, and why.
    Nothing {
        reason: String,
    },
    /// Left alone on purpose (protected, infrastructure namespace, tried a moment ago).
    Skip {
        reason: String,
    },
    Start {
        window_opened: DateTime<Utc>,
    },
    Stop,
    /// Running and the window closes soon: tell people.
    Notice {
        window_closes: DateTime<Utc>,
    },
}

pub fn decide(now: DateTime<Utc>, s: &Schedule, st: &State) -> Decision {
    if st.protected {
        return Decision::Skip {
            reason: "labelled veyron.io/protected".into(),
        };
    }
    if st.skipped_namespace {
        return Decision::Skip {
            reason: "namespace is not managed".into(),
        };
    }
    match window_containing(s, now) {
        Some((open, close)) => {
            if st.off {
                let started_for_this_window = st
                    .last
                    .as_ref()
                    .is_some_and(|(t, w)| w == "start" && *t >= open);
                if now - open > Duration::minutes(CATCH_UP_MINUTES) {
                    Decision::Nothing {
                        reason: "stopped inside its window; started only when the window opens"
                            .into(),
                    }
                } else if started_for_this_window {
                    Decision::Nothing {
                        reason: "already started for this window".into(),
                    }
                } else {
                    Decision::Start {
                        window_opened: open,
                    }
                }
            } else if close - now <= Duration::minutes(NOTICE_MINUTES) && st.noticed != Some(close)
            {
                Decision::Notice {
                    window_closes: close,
                }
            } else {
                Decision::Nothing {
                    reason: "inside its window".into(),
                }
            }
        }
        None => {
            if st.off {
                return Decision::Nothing {
                    reason: "outside its window and already stopped".into(),
                };
            }
            if st.last.as_ref().is_some_and(|(t, w)| {
                w == "stop" && now - *t < Duration::minutes(RETRY_AFTER_MINUTES)
            }) {
                return Decision::Skip {
                    reason: "stop tried a moment ago".into(),
                };
            }
            Decision::Stop
        }
    }
}

fn last_of(v: &MachineView) -> Option<(DateTime<Utc>, String)> {
    let raw = v.annotations.get(LAST_ANNOTATION)?;
    let (t, w) = raw.split_once('|')?;
    Some((
        DateTime::parse_from_rfc3339(t).ok()?.with_timezone(&Utc),
        w.to_string(),
    ))
}

pub fn state_of(v: &MachineView, cfg: &Config) -> State {
    State {
        protected: is_protected(&v.labels),
        skipped_namespace: cfg.skip_namespaces.contains(&v.namespace),
        off: v.off,
        last: last_of(v),
        noticed: v
            .annotations
            .get(NOTICED_ANNOTATION)
            .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
            .map(|t| t.with_timezone(&Utc)),
    }
}

/// One row of the preview.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Preview {
    pub namespace: String,
    pub name: String,
    pub schedule: String,
    pub running: bool,
    pub decision: Decision,
}

/// What the worker would do now to each machine that has the annotation. Machines without it do not appear.
pub fn preview(now: DateTime<Utc>, machines: &[MachineView], cfg: &Config) -> Vec<Preview> {
    machines
        .iter()
        .filter_map(|m| {
            let raw = m.annotations.get(SCHEDULE_ANNOTATION)?;
            let decision = match parse(raw) {
                Ok(s) => decide(now, &s, &state_of(m, cfg)),
                Err(e) => Decision::Skip {
                    reason: format!("{SCHEDULE_ANNOTATION} is invalid: {e}"),
                },
            };
            Some(Preview {
                namespace: m.namespace.clone(),
                name: m.name.clone(),
                schedule: raw.clone(),
                running: !m.off,
                decision,
            })
        })
        .collect()
}

pub fn enabled(raw: Option<&str>) -> bool {
    matches!(
        raw.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("1" | "true" | "yes")
    )
}

#[cfg(feature = "web")]
pub use http::{offhours_tick, router};

#[cfg(feature = "web")]
mod http {
    use super::*;
    use crate::api::http_server::web::SharedState;
    use crate::kairon::Machine;
    use crate::kube::KubeClient;
    use axum::{
        Json, Router,
        extract::{Query, State},
        http::StatusCode,
        routing::get,
    };
    use kube::api::{Api, Patch, PatchParams};
    use serde::Deserialize;
    use serde_json::{Value, json};

    pub fn router(state: SharedState) -> Router {
        Router::new()
            .route("/machines/schedules", get(list))
            .with_state(state)
    }

    #[derive(Deserialize)]
    struct Q {
        namespace: Option<String>,
    }

    /// Dry run: reads only, changes nothing, whether or not the worker is enabled.
    async fn list(
        State(state): State<SharedState>,
        Query(q): Query<Q>,
    ) -> (StatusCode, Json<Value>) {
        let (kube, api_ns) = {
            let s = state.read().await;
            (s.kube_client.clone(), s.namespace.clone())
        };
        let scope = crate::api::handlers::namespace_scope::resolve_opt(q.namespace, "all");
        match crate::api::vm_backend::list_machines(&kube, &scope).await {
            Ok(ms) => {
                let views: Vec<_> = ms
                    .iter()
                    .map(super::super::machine_leases::view_of)
                    .collect();
                let rows = preview(Utc::now(), &views, &Config::from_env(&api_ns));
                (
                    StatusCode::OK,
                    Json(json!({
                        "dry_run": true,
                        "worker_enabled": enabled(std::env::var("VEYRON_OFFHOURS_ENABLED").ok().as_deref()),
                        "machines": rows,
                    })),
                )
            }
            Err(e) => (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "error": format!("{e:#}") })),
            ),
        }
    }

    async fn annotate(client: &kube::Client, ns: &str, name: &str, k: &str, v: &str) -> bool {
        let body = json!({ "metadata": { "annotations": { k: v } } });
        Api::<Machine>::namespaced(client.clone(), ns)
            .patch(name, &PatchParams::default(), &Patch::Merge(&body))
            .await
            .is_ok()
    }

    /// One pass, from the leader's loop. Does nothing unless `VEYRON_OFFHOURS_ENABLED=1`.
    pub async fn offhours_tick(kube: KubeClient, api_ns: String) -> anyhow::Result<()> {
        if !enabled(std::env::var("VEYRON_OFFHOURS_ENABLED").ok().as_deref()) {
            return Ok(());
        }
        let machines = crate::api::vm_backend::list_machines(&kube, "all").await?;
        let views: Vec<_> = machines
            .iter()
            .map(super::super::machine_leases::view_of)
            .filter(|v| v.annotations.contains_key(SCHEDULE_ANNOTATION))
            .collect();
        let (now, cfg, client) = (Utc::now(), Config::from_env(&api_ns), kube.client());
        for p in preview(now, &views, &cfg) {
            let (ns, name) = (&p.namespace, &p.name);
            match p.decision {
                Decision::Stop => {
                    // Claim first, so a failure or a change of leader does not repeat it at once.
                    if !annotate(
                        &client,
                        ns,
                        name,
                        LAST_ANNOTATION,
                        &format!("{}|stop", now.to_rfc3339()),
                    )
                    .await
                    {
                        continue;
                    }
                    let r = crate::api::power::stop(&kube, ns, name).await;
                    let why = match &r {
                        Ok(()) => "outside its off-hours window".to_string(),
                        Err(e) => format!("{e:#}"),
                    };
                    report(&kube, ns, name, "offhours-stop", r.is_ok(), &why).await;
                    notify(
                        &kube,
                        &client,
                        &api_ns,
                        ns,
                        name,
                        "machine stopped",
                        &why,
                        r.is_ok(),
                    )
                    .await;
                }
                Decision::Start { .. } => {
                    if !annotate(
                        &client,
                        ns,
                        name,
                        LAST_ANNOTATION,
                        &format!("{}|start", now.to_rfc3339()),
                    )
                    .await
                    {
                        continue;
                    }
                    let r = crate::api::power::start(&kube, ns, name).await;
                    let why = match &r {
                        Ok(_) => "its off-hours window opened".to_string(),
                        Err(e) => format!("{e:#}"),
                    };
                    report(&kube, ns, name, "offhours-start", r.is_ok(), &why).await;
                }
                Decision::Notice { window_closes } => {
                    if !annotate(
                        &client,
                        ns,
                        name,
                        NOTICED_ANNOTATION,
                        &window_closes.to_rfc3339(),
                    )
                    .await
                    {
                        continue;
                    }
                    let why = format!(
                        "will be stopped at {} (off-hours schedule)",
                        window_closes.format("%Y-%m-%d %H:%M UTC")
                    );
                    report(&kube, ns, name, "offhours-notice", true, &why).await;
                    notify(
                        &kube,
                        &client,
                        &api_ns,
                        ns,
                        name,
                        "machine will stop soon",
                        &why,
                        true,
                    )
                    .await;
                }
                Decision::Nothing { .. } | Decision::Skip { .. } => {}
            }
        }
        Ok(())
    }

    async fn report(kube: &KubeClient, ns: &str, name: &str, word: &str, ok: bool, why: &str) {
        crate::api::power::report(
            kube,
            ns,
            name,
            word,
            if ok { "success" } else { "failure" },
            Some(&why.to_string()),
        )
        .await;
    }

    #[allow(clippy::too_many_arguments)]
    async fn notify(
        _kube: &KubeClient,
        client: &kube::Client,
        api_ns: &str,
        ns: &str,
        name: &str,
        title: &str,
        why: &str,
        ok: bool,
    ) {
        use crate::notifications::{channels, worker};
        let ev = channels::Event {
            id: format!("offhours/{ns}/{name}/{}", Utc::now().timestamp()),
            name: format!("Off-hours: {title}"),
            severity: if ok { "warning" } else { "critical" }.into(),
            message: format!("{ns}/{name}: {why}"),
            object_kind: "Machine".into(),
            object_name: name.to_string(),
            namespace: ns.to_string(),
            source: "veyron-offhours".into(),
            fired_at: Utc::now().to_rfc3339(),
        };
        let records = worker::recipients(client, api_ns).await;
        worker::dispatch(
            client,
            api_ns,
            &records,
            &worker::Transition::Triggered(ev),
            channels::NetPolicy::from_env(),
        )
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use std::collections::BTreeMap;

    fn at(d: u32, h: u32, m: u32) -> DateTime<Utc> {
        // December 2026: the 7th is a Monday.
        Utc.with_ymd_and_hms(2026, 12, d, h, m, 0).unwrap()
    }

    fn weekdays() -> Schedule {
        parse("days=mon-fri;from=08:00;to=19:00").unwrap()
    }

    fn running() -> State {
        State::default()
    }

    fn off() -> State {
        State {
            off: true,
            ..Default::default()
        }
    }

    #[test]
    fn it_parses_days_as_lists_ranges_and_wraps() {
        assert_eq!(parse_days("mon,wed,fri").unwrap(), vec![0, 2, 4]);
        assert_eq!(parse_days("fri-mon").unwrap(), vec![0, 4, 5, 6]);
        assert_eq!(parse_days("daily").unwrap().len(), 7);
        assert!(parse_days("funday").is_err());
    }

    #[test]
    fn bad_schedules_are_rejected() {
        for bad in [
            "",
            "days=mon;from=08:00",
            "days=mon;from=08:00;to=08:00",
            "days=mon;from=25:00;to=09:00",
            "days=mon;from=08:00;to=09:00;offset=900",
            "days=mon;from=08:00;to=09:00;tz=UTC",
            "days=mon;from=08:00;to=09:00;offset=abc",
            "nonsense",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert_eq!(
            parse("days=mon;from=08:00;to=09:00;offset=+330")
                .unwrap()
                .offset_minutes,
            330
        );
    }

    #[test]
    fn window_boundaries_open_at_from_and_close_at_to() {
        let s = weekdays();
        assert!(!in_window(&s, at(7, 7, 59)));
        assert!(in_window(&s, at(7, 8, 0)), "opens at from");
        assert!(in_window(&s, at(7, 18, 59)));
        assert!(!in_window(&s, at(7, 19, 0)), "closed at to");
    }

    #[test]
    fn days_not_listed_are_outside() {
        let s = weekdays();
        assert!(in_window(&s, at(11, 12, 0)), "Friday");
        assert!(!in_window(&s, at(12, 12, 0)), "Saturday");
        assert!(!in_window(&s, at(13, 12, 0)), "Sunday");
    }

    #[test]
    fn a_window_that_wraps_midnight_belongs_to_the_day_it_opens() {
        let s = parse("days=fri;from=22:00;to=06:00").unwrap();
        assert!(in_window(&s, at(11, 23, 0)), "Friday night");
        assert!(in_window(&s, at(12, 5, 59)), "Saturday early morning");
        assert!(!in_window(&s, at(12, 6, 0)));
        assert!(!in_window(&s, at(12, 23, 0)), "Saturday is not listed");
        assert!(
            !in_window(&s, at(11, 5, 0)),
            "Friday morning belongs to Thursday's window"
        );
        let (open, close) = window_containing(&s, at(12, 1, 0)).unwrap();
        assert_eq!((open, close), (at(11, 22, 0), at(12, 6, 0)));
    }

    #[test]
    fn a_fixed_offset_moves_the_window_and_can_change_the_day() {
        // 08:00-19:00 at +330 is 02:30-13:30 UTC.
        let s = parse("days=mon-fri;from=08:00;to=19:00;offset=330").unwrap();
        assert!(!in_window(&s, at(7, 2, 29)));
        assert!(in_window(&s, at(7, 2, 30)));
        assert!(!in_window(&s, at(7, 13, 30)));
        // Behind UTC: 20:00-23:00 at -300 on Friday is Saturday 01:00-04:00 UTC.
        let s = parse("days=fri;from=20:00;to=23:00;offset=-300").unwrap();
        assert!(in_window(&s, at(12, 2, 0)));
        assert!(!in_window(&s, at(11, 21, 0)));
    }

    #[test]
    fn a_running_machine_outside_its_window_is_stopped() {
        assert_eq!(
            decide(at(7, 20, 0), &weekdays(), &running()),
            Decision::Stop
        );
        assert_eq!(
            decide(at(12, 12, 0), &weekdays(), &running()),
            Decision::Stop
        );
    }

    #[test]
    fn a_stopped_machine_is_started_only_as_the_window_opens() {
        let s = weekdays();
        assert_eq!(
            decide(at(7, 8, 3), &s, &off()),
            Decision::Start {
                window_opened: at(7, 8, 0)
            }
        );
        // Stopped by hand at noon: left alone.
        assert!(matches!(
            decide(at(7, 12, 0), &s, &off()),
            Decision::Nothing { .. }
        ));
        // Already started for this window.
        let st = State {
            off: true,
            last: Some((at(7, 8, 1), "start".into())),
            ..Default::default()
        };
        assert!(matches!(
            decide(at(7, 8, 3), &s, &st),
            Decision::Nothing { .. }
        ));
        // Yesterday's start does not count.
        let st = State {
            off: true,
            last: Some((at(4, 8, 1), "start".into())),
            ..Default::default()
        };
        assert!(matches!(
            decide(at(7, 8, 3), &s, &st),
            Decision::Start { .. }
        ));
    }

    #[test]
    fn already_in_the_desired_state_is_left_alone() {
        let s = weekdays();
        assert!(matches!(
            decide(at(7, 20, 0), &s, &off()),
            Decision::Nothing { .. }
        ));
        assert!(matches!(
            decide(at(7, 12, 0), &s, &running()),
            Decision::Nothing { .. }
        ));
    }

    #[test]
    fn protected_and_infrastructure_machines_are_never_touched() {
        let s = weekdays();
        for st in [
            State {
                protected: true,
                ..Default::default()
            },
            State {
                skipped_namespace: true,
                ..Default::default()
            },
        ] {
            assert!(matches!(
                decide(at(7, 20, 0), &s, &st),
                Decision::Skip { .. }
            ));
            let st = State { off: true, ..st };
            assert!(matches!(
                decide(at(7, 8, 1), &s, &st),
                Decision::Skip { .. }
            ));
        }
    }

    #[test]
    fn a_stop_just_tried_is_not_repeated_at_once() {
        let st = State {
            last: Some((at(7, 19, 55), "stop".into())),
            ..Default::default()
        };
        assert!(matches!(
            decide(at(7, 20, 0), &weekdays(), &st),
            Decision::Skip { .. }
        ));
        assert_eq!(decide(at(7, 20, 6), &weekdays(), &st), Decision::Stop);
    }

    #[test]
    fn a_heads_up_is_given_once_shortly_before_the_window_closes() {
        let s = weekdays();
        assert!(matches!(
            decide(at(7, 18, 49), &s, &running()),
            Decision::Nothing { .. }
        ));
        assert_eq!(
            decide(at(7, 18, 50), &s, &running()),
            Decision::Notice {
                window_closes: at(7, 19, 0)
            }
        );
        let st = State {
            noticed: Some(at(7, 19, 0)),
            ..Default::default()
        };
        assert!(matches!(
            decide(at(7, 18, 55), &s, &st),
            Decision::Nothing { .. }
        ));
    }

    #[test]
    fn the_preview_ignores_machines_without_the_annotation_and_flags_bad_ones() {
        let mk = |name: &str, ann: Option<&str>, labels: &[(&str, &str)]| MachineView {
            namespace: "dev".into(),
            name: name.into(),
            labels: labels
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            annotations: ann
                .map(|a| BTreeMap::from([(SCHEDULE_ANNOTATION.to_string(), a.to_string())]))
                .unwrap_or_default(),
            off: false,
        };
        let cfg = Config::from_values(None, None, "veyron-system");
        let ms = vec![
            mk("plain", None, &[]),
            mk("ok", Some("days=mon-fri;from=08:00;to=19:00"), &[]),
            mk("bad", Some("whenever"), &[]),
            mk(
                "safe",
                Some("days=mon-fri;from=08:00;to=19:00"),
                &[("veyron.io/protected", "true")],
            ),
        ];
        let p = preview(at(7, 20, 0), &ms, &cfg);
        assert_eq!(p.len(), 3, "the machine without the annotation is absent");
        assert_eq!(p[0].decision, Decision::Stop);
        assert!(matches!(p[1].decision, Decision::Skip { .. }));
        assert!(matches!(p[2].decision, Decision::Skip { .. }));
    }

    #[test]
    fn the_worker_switch_is_off_unless_asked() {
        assert!(!enabled(None));
        assert!(!enabled(Some("0")));
        assert!(enabled(Some("1")));
    }
}
