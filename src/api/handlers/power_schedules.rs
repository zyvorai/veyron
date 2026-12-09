// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Scheduled power: start or stop a machine at a set time on chosen weekdays, to switch off what nobody uses
//! overnight and at weekends.
//!
//! Each schedule is one labelled ConfigMap in Veyron's namespace (Veyron keeps no database). The background
//! loop that already runs once a minute on the leader replica calls [`power_schedule_tick`]. A schedule is
//! claimed (its `last-run` written) before the machine is touched, so a slow action or a change of leader does
//! not run it twice. A time missed by up to [`CATCH_UP_MINUTES`] (a restart of Veyron) is still run; after that
//! it is skipped rather than surprising someone hours late.
//!
//! Times are in a fixed offset from UTC, taken from the browser that created the schedule. There is no zone
//! database, so a schedule does not follow daylight saving: edit it when the clocks change.

use chrono::{DateTime, Datelike, Duration, NaiveTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const TYPE_LABEL: &str = "veyron.io/type";
pub const TYPE_VALUE: &str = "power-schedule";
/// How late a due time may be and still run.
pub const CATCH_UP_MINUTES: i64 = 10;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PowerSchedule {
    pub id: String,
    pub namespace: String,
    pub vm: String,
    /// `start` or `stop`.
    pub action: String,
    /// 0 = Monday … 6 = Sunday.
    pub days: Vec<u8>,
    /// `HH:MM` in the schedule's own offset.
    pub time: String,
    pub utc_offset_minutes: i32,
    pub enabled: bool,
    pub last_run: Option<String>,
    pub last_result: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct NewSchedule {
    pub namespace: String,
    pub vm: String,
    pub action: String,
    pub days: Vec<u8>,
    pub time: String,
    #[serde(default)]
    pub utc_offset_minutes: i32,
}

fn is_dns_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 63
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.')
        && !s.starts_with(['-', '.'])
        && !s.ends_with(['-', '.'])
}

/// Checks a request and turns it into a schedule that starts out enabled and not yet run.
pub fn validate(n: &NewSchedule, now: DateTime<Utc>) -> Result<PowerSchedule, String> {
    if !is_dns_name(&n.namespace) || !is_dns_name(&n.vm) {
        return Err("Give the machine as a namespace and a name".into());
    }
    if n.action != "start" && n.action != "stop" {
        return Err("The action is start or stop".into());
    }
    let t = NaiveTime::parse_from_str(&n.time, "%H:%M")
        .map_err(|_| "The time is HH:MM, for example 07:30".to_string())?;
    let mut days = n.days.clone();
    days.sort_unstable();
    days.dedup();
    if days.is_empty() || days.iter().any(|d| *d > 6) {
        return Err("Choose at least one weekday".into());
    }
    if !(-14 * 60..=14 * 60).contains(&n.utc_offset_minutes) {
        return Err("The time zone offset is outside -14:00 to +14:00".into());
    }
    let hhmm = t.format("%H%M").to_string();
    Ok(PowerSchedule {
        id: format!("{}-{}-{}", n.vm, n.action, hhmm),
        namespace: n.namespace.clone(),
        vm: n.vm.clone(),
        action: n.action.clone(),
        days,
        time: t.format("%H:%M").to_string(),
        utc_offset_minutes: n.utc_offset_minutes,
        enabled: true,
        // Created at 09:05 for 09:00: today's time has passed and must not fire now.
        last_run: Some(now.to_rfc3339()),
        last_result: None,
    })
}

/// The moment this schedule is due, if it is due now and has not already run for it.
pub fn due(s: &PowerSchedule, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    if !s.enabled {
        return None;
    }
    let t = NaiveTime::parse_from_str(&s.time, "%H:%M").ok()?;
    let offset = Duration::minutes(s.utc_offset_minutes as i64);
    let local_now = (now + offset).naive_utc();
    let last = s
        .last_run
        .as_deref()
        .and_then(|l| DateTime::parse_from_rfc3339(l).ok())
        .map(|l| l.with_timezone(&Utc));
    // Today's and yesterday's local date, so a time just before midnight is still caught just after it.
    for back in 0..=1 {
        let date = local_now.date() - Duration::days(back);
        if !s
            .days
            .contains(&(date.weekday().num_days_from_monday() as u8))
        {
            continue;
        }
        let scheduled = DateTime::<Utc>::from_naive_utc_and_offset(date.and_time(t) - offset, Utc);
        let age = now - scheduled;
        if age < Duration::zero() || age > Duration::minutes(CATCH_UP_MINUTES) {
            continue;
        }
        if last.is_some_and(|l| l >= scheduled) {
            continue;
        }
        return Some(scheduled);
    }
    None
}

/// The ConfigMap name for a schedule: unique per machine, action and time.
pub fn cm_name(namespace: &str, id: &str) -> String {
    format!("veyron-power-{namespace}-{id}")
}

pub fn to_data(s: &PowerSchedule) -> BTreeMap<String, String> {
    let mut d = BTreeMap::from([
        ("id".to_string(), s.id.clone()),
        ("namespace".to_string(), s.namespace.clone()),
        ("vm".to_string(), s.vm.clone()),
        ("action".to_string(), s.action.clone()),
        (
            "days".to_string(),
            s.days
                .iter()
                .map(u8::to_string)
                .collect::<Vec<_>>()
                .join(","),
        ),
        ("time".to_string(), s.time.clone()),
        (
            "utc-offset-minutes".to_string(),
            s.utc_offset_minutes.to_string(),
        ),
        ("enabled".to_string(), s.enabled.to_string()),
    ]);
    if let Some(l) = &s.last_run {
        d.insert("last-run".into(), l.clone());
    }
    if let Some(r) = &s.last_result {
        d.insert("last-result".into(), r.clone());
    }
    d
}

pub fn from_data(d: &BTreeMap<String, String>) -> Option<PowerSchedule> {
    Some(PowerSchedule {
        id: d.get("id")?.clone(),
        namespace: d.get("namespace")?.clone(),
        vm: d.get("vm")?.clone(),
        action: d.get("action")?.clone(),
        days: d
            .get("days")?
            .split(',')
            .filter_map(|x| x.trim().parse().ok())
            .collect(),
        time: d.get("time")?.clone(),
        utc_offset_minutes: d.get("utc-offset-minutes")?.parse().ok()?,
        enabled: d.get("enabled").is_some_and(|v| v == "true"),
        last_run: d.get("last-run").cloned(),
        last_result: d.get("last-result").cloned(),
    })
}

#[cfg(feature = "web")]
mod http {
    use super::*;
    use crate::api::http_server::web::SharedState;
    use crate::kube::KubeClient;
    use axum::{
        Json, Router,
        extract::{Path, State},
        http::StatusCode,
        routing::{delete, get, post},
    };
    use k8s_openapi::api::core::v1::ConfigMap;
    use kube::api::{Api, ListParams, ObjectMeta, Patch, PatchParams, PostParams};
    use serde_json::{Value, json};

    type Reply = (StatusCode, Json<Value>);

    pub fn router(state: SharedState) -> Router {
        Router::new()
            .route(
                "/power-schedules",
                get(list_schedules).post(create_schedule),
            )
            .route("/power-schedules/:ns/:id", delete(delete_schedule))
            .route("/power-schedules/:ns/:id/enabled", post(set_enabled))
            .with_state(state)
    }

    fn err(code: StatusCode, msg: impl ToString) -> Reply {
        (code, Json(json!({ "error": msg.to_string() })))
    }

    async fn context(state: &SharedState) -> (kube::Client, String) {
        let s = state.read().await;
        (s.kube_client.client(), s.namespace.clone())
    }

    async fn read_all(cms: &Api<ConfigMap>) -> Result<Vec<PowerSchedule>, kube::Error> {
        let lp = ListParams::default().labels(&format!("{TYPE_LABEL}={TYPE_VALUE}"));
        let mut out: Vec<PowerSchedule> = cms
            .list(&lp)
            .await?
            .items
            .iter()
            .filter_map(|cm| from_data(cm.data.as_ref()?))
            .collect();
        out.sort_by(|a, b| (&a.namespace, &a.vm, &a.time).cmp(&(&b.namespace, &b.vm, &b.time)));
        Ok(out)
    }

    async fn list_schedules(State(state): State<SharedState>) -> Reply {
        let (client, ns) = context(&state).await;
        match read_all(&Api::namespaced(client, &ns)).await {
            Ok(s) => (StatusCode::OK, Json(json!({ "schedules": s }))),
            Err(e) => err(StatusCode::BAD_GATEWAY, e),
        }
    }

    async fn create_schedule(
        State(state): State<SharedState>,
        Json(req): Json<NewSchedule>,
    ) -> Reply {
        let s = match validate(&req, Utc::now()) {
            Ok(s) => s,
            Err(e) => return err(StatusCode::BAD_REQUEST, e),
        };
        let (client, ns) = context(&state).await;
        let cms: Api<ConfigMap> = Api::namespaced(client, &ns);
        let cm = ConfigMap {
            metadata: ObjectMeta {
                name: Some(cm_name(&s.namespace, &s.id)),
                namespace: Some(ns.clone()),
                labels: Some(BTreeMap::from([(
                    TYPE_LABEL.to_string(),
                    TYPE_VALUE.to_string(),
                )])),
                ..Default::default()
            },
            data: Some(to_data(&s)),
            ..Default::default()
        };
        match cms.create(&PostParams::default(), &cm).await {
            Ok(_) => (StatusCode::CREATED, Json(json!({ "schedule": s }))),
            Err(kube::Error::Api(e)) if e.code == 409 => err(
                StatusCode::CONFLICT,
                format!(
                    "{} already has a {} schedule at {}. Delete it first to change its days.",
                    s.vm, s.action, s.time
                ),
            ),
            Err(e) => err(StatusCode::BAD_GATEWAY, e),
        }
    }

    async fn delete_schedule(
        State(state): State<SharedState>,
        Path((vm_ns, id)): Path<(String, String)>,
    ) -> Reply {
        let (client, ns) = context(&state).await;
        let cms: Api<ConfigMap> = Api::namespaced(client, &ns);
        match cms.delete(&cm_name(&vm_ns, &id), &Default::default()).await {
            Ok(_) => (StatusCode::OK, Json(json!({ "ok": true }))),
            Err(kube::Error::Api(e)) if e.code == 404 => {
                err(StatusCode::NOT_FOUND, "No such schedule")
            }
            Err(e) => err(StatusCode::BAD_GATEWAY, e),
        }
    }

    #[derive(Deserialize)]
    struct Enabled {
        enabled: bool,
    }

    async fn set_enabled(
        State(state): State<SharedState>,
        Path((vm_ns, id)): Path<(String, String)>,
        Json(body): Json<Enabled>,
    ) -> Reply {
        let (client, ns) = context(&state).await;
        let cms: Api<ConfigMap> = Api::namespaced(client, &ns);
        let patch = json!({ "data": { "enabled": body.enabled.to_string() } });
        match cms
            .patch(
                &cm_name(&vm_ns, &id),
                &PatchParams::default(),
                &Patch::Merge(&patch),
            )
            .await
        {
            Ok(_) => (StatusCode::OK, Json(json!({ "ok": true }))),
            Err(kube::Error::Api(e)) if e.code == 404 => {
                err(StatusCode::NOT_FOUND, "No such schedule")
            }
            Err(e) => err(StatusCode::BAD_GATEWAY, e),
        }
    }

    async fn record(cms: &Api<ConfigMap>, name: &str, data: Value) {
        let patch = json!({ "data": data });
        if let Err(e) = cms
            .patch(name, &PatchParams::default(), &Patch::Merge(&patch))
            .await
        {
            log::warn!("power schedule {name}: could not record the run: {e}");
        }
    }

    /// Runs the schedules that are due. Called once a minute from the leader's loop.
    pub async fn power_schedule_tick(kube: KubeClient, api_ns: String) -> anyhow::Result<()> {
        let cms: Api<ConfigMap> = Api::namespaced(kube.client(), &api_ns);
        let now = Utc::now();
        for s in read_all(&cms).await? {
            let Some(when) = due(&s, now) else { continue };
            let name = cm_name(&s.namespace, &s.id);
            // Claim it first, so nothing else (or a later tick) runs the same time again.
            record(&cms, &name, json!({ "last-run": now.to_rfc3339() })).await;
            let outcome = match s.action.as_str() {
                "stop" => crate::api::power::stop(&kube, &s.namespace, &s.vm)
                    .await
                    .map(|_| "Stopped".to_string()),
                _ => crate::api::power::start(&kube, &s.namespace, &s.vm)
                    .await
                    .map(|started| {
                        if started {
                            "Started".to_string()
                        } else {
                            "Skipped: a restart is already powering it on".to_string()
                        }
                    }),
            };
            let (result, outcome_word, reason) = match &outcome {
                Ok(r) => (
                    format!("{r} at {}", when.format("%Y-%m-%d %H:%M UTC")),
                    "success",
                    None,
                ),
                Err(e) => (format!("Failed: {e}"), "failure", Some(format!("{e}"))),
            };
            record(&cms, &name, json!({ "last-result": result })).await;
            let why = reason.unwrap_or_else(|| format!("scheduled {} at {}", s.action, s.time));
            crate::api::power::report(
                &kube,
                &s.namespace,
                &s.vm,
                &s.action,
                outcome_word,
                Some(&why),
            )
            .await;
        }
        Ok(())
    }
}

#[cfg(feature = "web")]
pub use http::{power_schedule_tick, router};

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(y: i32, m: u32, d: u32, h: u32, mi: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, h, mi, 0).unwrap()
    }

    fn weekdays_stop() -> PowerSchedule {
        PowerSchedule {
            id: "web-stop-1900".into(),
            namespace: "default".into(),
            vm: "web".into(),
            action: "stop".into(),
            days: vec![0, 1, 2, 3, 4],
            time: "19:00".into(),
            utc_offset_minutes: 0,
            enabled: true,
            last_run: Some(at(2026, 12, 1, 0, 0).to_rfc3339()),
            last_result: None,
        }
    }

    // 2026-12-10 is a Thursday.
    #[test]
    fn it_is_due_in_the_minutes_after_its_time_on_a_chosen_day() {
        let s = weekdays_stop();
        assert_eq!(
            due(&s, at(2026, 12, 10, 19, 0)),
            Some(at(2026, 12, 10, 19, 0))
        );
        assert!(due(&s, at(2026, 12, 10, 19, 9)).is_some());
        assert!(due(&s, at(2026, 12, 10, 18, 59)).is_none(), "not before");
        assert!(
            due(&s, at(2026, 12, 10, 19, 11)).is_none(),
            "missed by too long"
        );
    }

    #[test]
    fn it_skips_days_that_were_not_chosen_and_disabled_schedules() {
        let mut s = weekdays_stop();
        assert!(due(&s, at(2026, 12, 12, 19, 0)).is_none(), "Saturday");
        s.enabled = false;
        assert!(due(&s, at(2026, 12, 10, 19, 0)).is_none());
    }

    #[test]
    fn it_runs_once_per_time() {
        let mut s = weekdays_stop();
        s.last_run = Some(at(2026, 12, 10, 19, 1).to_rfc3339());
        assert!(due(&s, at(2026, 12, 10, 19, 2)).is_none());
        // Tomorrow's time is a new one.
        assert!(due(&s, at(2026, 12, 11, 19, 0)).is_some());
    }

    #[test]
    fn the_time_is_read_in_the_schedules_own_offset() {
        let mut s = weekdays_stop();
        s.utc_offset_minutes = 330; // India: 19:00 local is 13:30 UTC
        assert!(due(&s, at(2026, 12, 10, 13, 30)).is_some());
        assert!(due(&s, at(2026, 12, 10, 19, 0)).is_none());
    }

    #[test]
    fn a_time_just_before_midnight_is_still_caught_just_after_it() {
        let mut s = weekdays_stop();
        s.time = "23:58".into();
        s.days = vec![3]; // Thursday only
        // Friday 00:03 UTC is still within ten minutes of Thursday 23:58.
        assert_eq!(
            due(&s, at(2026, 12, 11, 0, 3)),
            Some(at(2026, 12, 10, 23, 58))
        );
    }

    #[test]
    fn a_new_schedule_does_not_run_for_a_time_already_past_today() {
        let now = at(2026, 12, 10, 9, 5);
        let n = NewSchedule {
            namespace: "default".into(),
            vm: "web".into(),
            action: "start".into(),
            days: vec![3],
            time: "09:00".into(),
            utc_offset_minutes: 0,
        };
        let s = validate(&n, now).unwrap();
        assert!(due(&s, now).is_none());
        assert!(
            due(&s, at(2026, 12, 11, 9, 0)).is_none(),
            "Friday is not chosen"
        );
    }

    #[test]
    fn requests_are_checked() {
        let ok = NewSchedule {
            namespace: "default".into(),
            vm: "web-1".into(),
            action: "stop".into(),
            days: vec![4, 0, 0],
            time: "7:30".into(),
            utc_offset_minutes: -300,
        };
        let s = validate(&ok, Utc::now()).unwrap();
        assert_eq!(s.days, vec![0, 4]);
        assert_eq!(s.time, "07:30");
        assert_eq!(s.id, "web-1-stop-0730");
        let bad = |f: fn(&mut NewSchedule)| {
            let mut n = ok.clone();
            f(&mut n);
            validate(&n, Utc::now()).is_err()
        };
        assert!(bad(|n| n.action = "reboot".into()));
        assert!(bad(|n| n.days = vec![]));
        assert!(bad(|n| n.days = vec![7]));
        assert!(bad(|n| n.time = "25:00".into()));
        assert!(bad(|n| n.vm = "Web 1".into()));
        assert!(bad(|n| n.namespace = String::new()));
        assert!(bad(|n| n.utc_offset_minutes = 900));
    }

    #[test]
    fn a_schedule_survives_a_round_trip_through_its_config_map() {
        let mut s = weekdays_stop();
        s.last_result = Some("Stopped at 2026-12-10 19:00 UTC".into());
        assert_eq!(from_data(&to_data(&s)), Some(s));
        assert_eq!(from_data(&BTreeMap::new()), None);
    }
}
