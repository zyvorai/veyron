// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Run history and waivers, kept server-side in ConfigMaps in Veyron's namespace.
//!
//! * `veyron-compliance-runs-<framework>`: the newest [`MAX_RUNS`] runs of that framework, newest
//!   first, trimmed further to stay under the ConfigMap size limit. Older runs are dropped; that is
//!   the bound on history, and the notice says so.
//! * `veyron-compliance-waivers`: every waiver (expired ones are listed for 90 days, then pruned).
//!
//! All writes go through one lock in this process. Veyron runs as one API instance (the
//! background workers hold a Lease for the same reason), so there is no second writer to race.
//! Every change to a waiver and every stored run writes a SOC audit event.

use chrono::{DateTime, Duration, Utc};
use std::sync::OnceLock;
use tokio::sync::Mutex;

use super::{Run, RunHeader, Waiver, WaiverInput, validate_waiver};

pub const MAX_RUNS: usize = 20;
/// A ConfigMap holds at most 1 MiB; stay under it so a write is never rejected.
pub const MAX_BYTES: usize = 800_000;
pub const MAX_WAIVERS: usize = 200;
const KEEP_EXPIRED_DAYS: i64 = 90;

pub const TYPE_LABEL: &str = "veyron.io/type";
pub const RUNS_LABEL: &str = "compliance-runs";
pub const WAIVERS_LABEL: &str = "compliance-waivers";
pub const WAIVERS_CM: &str = "veyron-compliance-waivers";
pub const RUNS_KEY: &str = "runs.json";
pub const WAIVERS_KEY: &str = "waivers.json";

pub fn runs_cm(framework: &str) -> String {
    format!("veyron-compliance-runs-{framework}")
}

#[derive(Debug, PartialEq, Eq)]
pub enum StoreError {
    BadRequest(String),
    NotFound(String),
    /// The cluster could not be read or written.
    Cluster(String),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::BadRequest(m) | StoreError::NotFound(m) | StoreError::Cluster(m) => {
                f.write_str(m)
            }
        }
    }
}

impl std::error::Error for StoreError {}

/// Where the records live and where audit events go. The cluster implements it with ConfigMaps and
/// the SOC event log; tests implement it in memory.
#[allow(async_fn_in_trait)]
pub trait Backend {
    /// The JSON text under `key` of ConfigMap `name`, or None when there is no such ConfigMap.
    async fn get(&self, name: &str, key: &str) -> Result<Option<String>, String>;
    /// Create or replace ConfigMap `name` (labelled `veyron.io/type=<label>`) with `key` = `value`.
    async fn put(&self, name: &str, label: &str, key: &str, value: &str) -> Result<(), String>;
    async fn audit(&self, actor: &str, action: &str, outcome: &str, detail: String);
}

fn lock() -> &'static Mutex<()> {
    static L: OnceLock<Mutex<()>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(()))
}

fn cluster(e: impl std::fmt::Display) -> StoreError {
    StoreError::Cluster(e.to_string())
}

/// Newest [`MAX_RUNS`] runs that fit the byte budget; the oldest are dropped first.
pub fn trim_runs(runs: Vec<Run>) -> Vec<Run> {
    let mut used = 2usize;
    let mut out = Vec::new();
    for r in runs.into_iter().take(MAX_RUNS) {
        let n = serde_json::to_string(&r).map(|s| s.len() + 1).unwrap_or(0);
        if used + n > MAX_BYTES && !out.is_empty() {
            break;
        }
        used += n;
        out.push(r);
    }
    out
}

pub async fn load_runs<B: Backend>(b: &B, framework: &str) -> Result<Vec<Run>, StoreError> {
    match b
        .get(&runs_cm(framework), RUNS_KEY)
        .await
        .map_err(cluster)?
    {
        None => Ok(vec![]),
        // A corrupt record must not read as "no history" and then be overwritten.
        Some(t) => serde_json::from_str(&t).map_err(|e| {
            cluster(format!(
                "stored compliance history for {framework} is unreadable: {e}"
            ))
        }),
    }
}

/// Store a finished run (newest first) and write the audit event.
pub async fn record_run<B: Backend>(b: &B, run: &Run) -> Result<(), StoreError> {
    let _g = lock().lock().await;
    let mut runs = load_runs(b, &run.framework).await?;
    runs.insert(0, run.clone());
    let runs = trim_runs(runs);
    let text = serde_json::to_string(&runs).map_err(cluster)?;
    b.put(&runs_cm(&run.framework), RUNS_LABEL, RUNS_KEY, &text)
        .await
        .map_err(cluster)?;
    let s = &run.summary;
    b.audit(
        &run.run_by,
        "compliance.run",
        "success",
        format!(
            "{} run {}: score {}, {} failed, {} waived, {} manual",
            run.framework,
            run.id,
            s.score
                .map(|v| format!("{v}%"))
                .unwrap_or_else(|| "n/a".into()),
            s.failed,
            s.waived,
            s.manual
        ),
    )
    .await;
    Ok(())
}

pub async fn list_headers<B: Backend>(
    b: &B,
    framework: &str,
    limit: usize,
) -> Result<Vec<RunHeader>, StoreError> {
    Ok(load_runs(b, framework)
        .await?
        .iter()
        .take(limit.clamp(1, MAX_RUNS))
        .map(RunHeader::from)
        .collect())
}

pub async fn get_run<B: Backend>(b: &B, framework: &str, id: &str) -> Result<Run, StoreError> {
    load_runs(b, framework)
        .await?
        .into_iter()
        .find(|r| r.id == id)
        .ok_or_else(|| {
            StoreError::NotFound(format!(
                "No stored {framework} run '{id}' (only the newest {MAX_RUNS} are kept)"
            ))
        })
}

/// The framework a run id belongs to (`cr-<framework>-<millis>`).
pub fn framework_of_run(id: &str) -> Option<&'static str> {
    let rest = id.strip_prefix("cr-")?;
    super::catalog::FRAMEWORKS
        .iter()
        .map(|f| f.id)
        .find(|f| rest.strip_prefix(*f).is_some_and(|r| r.starts_with('-')))
}

pub async fn load_waivers<B: Backend>(b: &B) -> Result<Vec<Waiver>, StoreError> {
    match b.get(WAIVERS_CM, WAIVERS_KEY).await.map_err(cluster)? {
        None => Ok(vec![]),
        Some(t) => serde_json::from_str(&t)
            .map_err(|e| cluster(format!("stored waivers are unreadable: {e}"))),
    }
}

async fn save_waivers<B: Backend>(
    b: &B,
    mut waivers: Vec<Waiver>,
    now: DateTime<Utc>,
) -> Result<(), StoreError> {
    waivers.retain(|w| w.expires_at > now - Duration::days(KEEP_EXPIRED_DAYS));
    waivers.sort_by_key(|w| std::cmp::Reverse(w.created_at));
    waivers.truncate(MAX_WAIVERS);
    let text = serde_json::to_string(&waivers).map_err(cluster)?;
    b.put(WAIVERS_CM, WAIVERS_LABEL, WAIVERS_KEY, &text)
        .await
        .map_err(cluster)
}

/// Create a waiver. At most one active waiver per control: a second one is refused until the first
/// is revoked or expires, so the approver on record is never ambiguous.
pub async fn add_waiver<B: Backend>(
    b: &B,
    input: &WaiverInput,
    actor: &str,
    now: DateTime<Utc>,
) -> Result<Waiver, StoreError> {
    let w = validate_waiver(input, actor, now).map_err(StoreError::BadRequest)?;
    let _g = lock().lock().await;
    let mut all = load_waivers(b).await?;
    if let Some(x) = all
        .iter()
        .find(|x| x.framework == w.framework && x.control == w.control && x.active(now))
    {
        return Err(StoreError::BadRequest(format!(
            "{} {} already has an active waiver ({}); revoke it first",
            w.framework, w.control, x.id
        )));
    }
    all.push(w.clone());
    save_waivers(b, all, now).await?;
    b.audit(
        actor,
        "compliance.waiver.create",
        "success",
        format!(
            "{} {} waived until {} (approver {}): {}",
            w.framework,
            w.control,
            w.expires_at.to_rfc3339(),
            w.approver,
            w.reason
        ),
    )
    .await;
    Ok(w)
}

pub async fn revoke_waiver<B: Backend>(
    b: &B,
    id: &str,
    actor: &str,
    now: DateTime<Utc>,
) -> Result<Waiver, StoreError> {
    let _g = lock().lock().await;
    let mut all = load_waivers(b).await?;
    let pos = all
        .iter()
        .position(|w| w.id == id)
        .ok_or_else(|| StoreError::NotFound(format!("No waiver '{id}'")))?;
    let w = all.remove(pos);
    save_waivers(b, all, now).await?;
    b.audit(
        actor,
        "compliance.waiver.revoke",
        "success",
        format!("{} {} waiver {} revoked", w.framework, w.control, w.id),
    )
    .await;
    Ok(w)
}

#[cfg(test)]
pub mod fake {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex as StdMutex;

    /// An in-memory cluster: ConfigMaps by name, and the audit events written.
    #[derive(Default)]
    pub struct Fake {
        pub cms: StdMutex<HashMap<String, (String, String, String)>>,
        pub events: StdMutex<Vec<(String, String, String, String)>>,
        pub fail_writes: StdMutex<bool>,
    }

    impl Backend for Fake {
        async fn get(&self, name: &str, key: &str) -> Result<Option<String>, String> {
            Ok(self
                .cms
                .lock()
                .unwrap()
                .get(name)
                .filter(|(_, k, _)| k == key)
                .map(|(_, _, v)| v.clone()))
        }
        async fn put(&self, name: &str, label: &str, key: &str, value: &str) -> Result<(), String> {
            if *self.fail_writes.lock().unwrap() {
                return Err("etcd unavailable".into());
            }
            self.cms
                .lock()
                .unwrap()
                .insert(name.into(), (label.into(), key.into(), value.into()));
            Ok(())
        }
        async fn audit(&self, actor: &str, action: &str, outcome: &str, detail: String) {
            self.events
                .lock()
                .unwrap()
                .push((actor.into(), action.into(), outcome.into(), detail));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::Fake;
    use super::*;
    use crate::compliance_fw::{catalog, evaluate, facts::Facts};
    use chrono::TimeZone;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 17, 12, 0, 0).unwrap()
    }

    fn run_at(fw: &str, mins: i64) -> Run {
        let mut f = Facts::empty(now() + Duration::minutes(mins));
        f.machines = Err("x".into());
        evaluate(catalog::framework(fw).unwrap(), &f, &[], "alice", "all")
    }

    fn input(control: &str) -> WaiverInput {
        WaiverInput {
            framework: "pci-dss".into(),
            control: control.into(),
            reason: "Accepted: perimeter firewall filters outbound traffic".into(),
            approver: "ciso".into(),
            expires_at: "2027-02-01".into(),
        }
    }

    #[tokio::test]
    async fn runs_are_stored_newest_first_and_bounded() {
        let b = Fake::default();
        for i in 0..(MAX_RUNS as i64 + 5) {
            record_run(&b, &run_at("hipaa", i)).await.unwrap();
        }
        let h = list_headers(&b, "hipaa", 100).await.unwrap();
        assert_eq!(h.len(), MAX_RUNS);
        assert!(h[0].started_at > h[1].started_at);
        assert_eq!(
            h[0].started_at,
            now() + Duration::minutes(MAX_RUNS as i64 + 4)
        );
        // Another framework has its own history.
        assert!(list_headers(&b, "soc2", 5).await.unwrap().is_empty());
        let cms = b.cms.lock().unwrap();
        let (label, key, _) = &cms["veyron-compliance-runs-hipaa"];
        assert_eq!(
            (label.as_str(), key.as_str()),
            ("compliance-runs", "runs.json")
        );
    }

    #[tokio::test]
    async fn a_stored_run_can_be_fetched_and_a_missing_one_is_404() {
        let b = Fake::default();
        let r = run_at("soc2", 1);
        record_run(&b, &r).await.unwrap();
        assert_eq!(get_run(&b, "soc2", &r.id).await.unwrap(), r);
        let e = get_run(&b, "soc2", "cr-soc2-1").await.unwrap_err();
        assert!(matches!(e, StoreError::NotFound(_)), "{e}");
        assert_eq!(framework_of_run(&r.id), Some("soc2"));
        assert_eq!(framework_of_run("cr-pci-dss-123"), Some("pci-dss"));
        assert_eq!(framework_of_run("cr-nope-1"), None);
        assert_eq!(framework_of_run("x"), None);
    }

    #[test]
    fn history_is_trimmed_to_the_byte_budget_keeping_the_newest() {
        let mut big = run_at("pci-dss", 0);
        big.read_errors = vec!["x".repeat(300_000)];
        let runs: Vec<Run> = (0..5)
            .map(|i| {
                let mut r = big.clone();
                r.id = format!("cr-pci-dss-{i}");
                r
            })
            .collect();
        let kept = trim_runs(runs);
        assert!(kept.len() < 5 && !kept.is_empty());
        assert_eq!(kept[0].id, "cr-pci-dss-0");
        // Even one oversized run is kept (the newest is never dropped).
        assert_eq!(trim_runs(vec![big]).len(), 1);
    }

    #[tokio::test]
    async fn every_stored_run_writes_an_audit_event() {
        let b = Fake::default();
        record_run(&b, &run_at("pci-dss", 0)).await.unwrap();
        let ev = b.events.lock().unwrap();
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].0, "alice");
        assert_eq!(ev[0].1, "compliance.run");
        assert!(ev[0].3.contains("pci-dss"));
    }

    #[tokio::test]
    async fn corrupt_history_is_an_error_not_an_empty_list() {
        let b = Fake::default();
        b.put(
            "veyron-compliance-runs-soc2",
            RUNS_LABEL,
            RUNS_KEY,
            "{not json",
        )
        .await
        .unwrap();
        assert!(matches!(
            record_run(&b, &run_at("soc2", 0)).await,
            Err(StoreError::Cluster(_))
        ));
        // The corrupt record is untouched.
        assert_eq!(
            b.get("veyron-compliance-runs-soc2", RUNS_KEY)
                .await
                .unwrap()
                .unwrap(),
            "{not json"
        );
    }

    #[tokio::test]
    async fn a_failed_write_is_reported_and_not_audited_as_success() {
        let b = Fake::default();
        *b.fail_writes.lock().unwrap() = true;
        let e = record_run(&b, &run_at("soc2", 0)).await.unwrap_err();
        assert!(e.to_string().contains("etcd unavailable"));
        assert!(b.events.lock().unwrap().is_empty());
        let e = add_waiver(&b, &input("1.3.2"), "alice", now())
            .await
            .unwrap_err();
        assert!(matches!(e, StoreError::Cluster(_)));
        assert!(b.events.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn waiver_create_list_revoke_with_audit_events() {
        let b = Fake::default();
        let w = add_waiver(&b, &input("1.3.2"), "alice", now())
            .await
            .unwrap();
        assert_eq!(load_waivers(&b).await.unwrap(), vec![w.clone()]);
        {
            let ev = b.events.lock().unwrap();
            assert_eq!(ev[0].1, "compliance.waiver.create");
            assert_eq!(ev[0].0, "alice");
            assert!(ev[0].3.contains("ciso") && ev[0].3.contains("1.3.2"));
        }
        let gone = revoke_waiver(&b, &w.id, "bob", now()).await.unwrap();
        assert_eq!(gone.id, w.id);
        assert!(load_waivers(&b).await.unwrap().is_empty());
        {
            let ev = b.events.lock().unwrap();
            assert_eq!(ev[1].1, "compliance.waiver.revoke");
            assert_eq!(ev[1].0, "bob");
        }
        let e = revoke_waiver(&b, &w.id, "bob", now()).await.unwrap_err();
        assert!(matches!(e, StoreError::NotFound(_)));
        assert_eq!(
            b.events.lock().unwrap().len(),
            2,
            "a refused revoke is not audited as a change"
        );
    }

    #[tokio::test]
    async fn invalid_waivers_are_refused_and_leave_no_trace() {
        let b = Fake::default();
        let mut bad = input("1.3.2");
        bad.approver = String::new();
        assert!(matches!(
            add_waiver(&b, &bad, "a", now()).await,
            Err(StoreError::BadRequest(_))
        ));
        // Manual control.
        assert!(matches!(
            add_waiver(&b, &input("12.1.1"), "a", now()).await,
            Err(StoreError::BadRequest(_))
        ));
        assert!(b.cms.lock().unwrap().is_empty());
        assert!(b.events.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn one_active_waiver_per_control() {
        let b = Fake::default();
        add_waiver(&b, &input("1.3.2"), "a", now()).await.unwrap();
        let e = add_waiver(&b, &input("1.3.2"), "a", now())
            .await
            .unwrap_err();
        assert!(
            e.to_string().contains("already has an active waiver"),
            "{e}"
        );
        // Another control is fine.
        add_waiver(&b, &input("4.2.1"), "a", now()).await.unwrap();
        assert_eq!(load_waivers(&b).await.unwrap().len(), 2);
        // Once it has expired, a new one may be made.
        let later = now() + Duration::days(200);
        let mut i = input("1.3.2");
        i.expires_at = "2027-09-01".into();
        add_waiver(&b, &i, "a", later).await.unwrap();
    }

    #[tokio::test]
    async fn old_expired_waivers_are_pruned_on_the_next_write() {
        let b = Fake::default();
        add_waiver(&b, &input("1.3.2"), "a", now()).await.unwrap();
        let much_later = now() + Duration::days(300);
        let mut i = input("4.2.1");
        i.expires_at = "2027-11-01".into();
        add_waiver(&b, &i, "a", much_later).await.unwrap();
        let left = load_waivers(&b).await.unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].control, "4.2.1");
    }
}
