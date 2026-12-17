// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Tracked migrate jobs. A real `discovery-migrate` is a record in a ConfigMap (one per job) that a
//! background task works through one VM at a time. The record, not the task, is the source of
//! truth: abort is a flag in the record that the task reads before every VM, and a job whose
//! runner died is `interrupted` and only continues when an operator resumes it.
//!
//! Abort and interruption never delete a Machine that was already created.

use std::collections::BTreeMap;
use std::future::Future;

use k8s_openapi::api::core::v1::ConfigMap;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use kube::api::{Api, DeleteParams, ListParams, Patch, PatchParams, PostParams};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::transport::DiscError;
use crate::api::handlers::import_lifecycle::MachineStore;
use crate::api::handlers::import_mappings::MappingStore;
use crate::api::handlers::import_plans::{BatchItem, BatchReport, BatchRequest, run_batch};

/// Finished jobs kept beyond the active ones.
pub const MAX_JOBS: usize = 20;
pub const JOB_TYPE: &str = "discovery-job";
const TYPE_LABEL: &str = "veyron.io/type";

// Job states.
pub const RUNNING: &str = "running";
pub const DONE: &str = "done";
pub const FAILED: &str = "failed";
pub const ABORTED: &str = "aborted";
pub const INTERRUPTED: &str = "interrupted";

// Per-VM states.
pub const PENDING: &str = "pending";
pub const V_RUNNING: &str = "running";
pub const V_DONE: &str = "done";
pub const V_FAILED: &str = "failed";
pub const V_SKIPPED: &str = "skipped";

/// Runner tag: the API process, or a CLI process running it in the foreground.
pub const RUNNER_API: &str = "api";
pub const RUNNER_CLI: &str = "cli";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct JobVm {
    /// Machine name.
    pub name: String,
    pub namespace: String,
    /// Name of the VM on the source.
    pub vm: String,
    pub wave: u32,
    pub state: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub import_id: Option<String>,
    #[serde(default)]
    pub started_at: Option<String>,
    #[serde(default)]
    pub finished_at: Option<String>,
    /// The VM was `running` when a runner stopped: the Machine may exist already, so on resume an
    /// ALREADY_EXISTS counts as done instead of a conflict with something else.
    #[serde(default)]
    pub maybe_created: bool,
    /// The import request (an `ImportRequest` plus `wave`). Kept so resume needs no new scan.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub item: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct JobRecord {
    pub id: String,
    pub source: String,
    pub plan_hash: String,
    pub namespace: String,
    pub state: String,
    pub actor: String,
    pub runner: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub finished_at: Option<String>,
    #[serde(default)]
    pub resumes: u32,
    /// Read from its own ConfigMap key so an abort never races the runner's writes.
    #[serde(default)]
    pub abort_requested: bool,
    pub vms: Vec<JobVm>,
}

impl JobRecord {
    pub fn is_active(&self) -> bool {
        self.state == RUNNING
    }

    /// The API/CLI view: no import requests.
    pub fn view(&self) -> JobRecord {
        let mut v = self.clone();
        for vm in &mut v.vms {
            vm.item = Value::Null;
        }
        v
    }

    pub fn count(&self, state: &str) -> usize {
        self.vms.iter().filter(|v| v.state == state).count()
    }
}

pub fn new_id(now: &chrono::DateTime<chrono::Utc>) -> String {
    use rand::Rng;
    format!(
        "mig-{}-{:04x}",
        now.format("%Y%m%d%H%M%S"),
        rand::thread_rng().gen_range(0..0x10000)
    )
}

pub trait JobStore: Send + Sync {
    fn list(&self) -> impl Future<Output = Result<Vec<JobRecord>, DiscError>> + Send;
    fn get(&self, id: &str) -> impl Future<Output = Result<JobRecord, DiscError>> + Send;
    fn create(&self, rec: &JobRecord) -> impl Future<Output = Result<(), DiscError>> + Send;
    /// Write the record. Does not touch the abort flag.
    fn save(&self, rec: &JobRecord) -> impl Future<Output = Result<(), DiscError>> + Send;
    fn set_abort(&self, id: &str, on: bool) -> impl Future<Output = Result<(), DiscError>> + Send;
    fn delete(&self, id: &str) -> impl Future<Output = Result<(), DiscError>> + Send;
}

pub fn cm_name(id: &str) -> String {
    format!("discovery-job-{id}")
}

pub struct KubeJobs {
    pub client: kube::Client,
    pub namespace: String,
}

fn other(e: impl std::fmt::Display) -> DiscError {
    DiscError::Store(e.to_string())
}

fn is_code(e: &kube::Error, code: u16) -> bool {
    matches!(e, kube::Error::Api(a) if a.code == code)
}

fn from_cm(cm: &ConfigMap) -> Option<JobRecord> {
    let d = cm.data.as_ref()?;
    let mut rec: JobRecord = serde_json::from_str(d.get("record")?).ok()?;
    rec.abort_requested = d.get("abort").is_some_and(|v| v == "true");
    Some(rec)
}

impl KubeJobs {
    fn api(&self) -> Api<ConfigMap> {
        Api::namespaced(self.client.clone(), &self.namespace)
    }
}

impl JobStore for KubeJobs {
    async fn list(&self) -> Result<Vec<JobRecord>, DiscError> {
        let l = self
            .api()
            .list(&ListParams::default().labels(&format!("{TYPE_LABEL}={JOB_TYPE}")))
            .await
            .map_err(|e| other(format!("could not list migrate jobs: {e}")))?;
        let mut out: Vec<JobRecord> = l.items.iter().filter_map(from_cm).collect();
        out.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(b.id.cmp(&a.id)));
        Ok(out)
    }

    async fn get(&self, id: &str) -> Result<JobRecord, DiscError> {
        let cm = self.api().get(&cm_name(id)).await.map_err(|e| {
            if is_code(&e, 404) {
                DiscError::NotFound(format!("no migrate job '{id}'"))
            } else {
                other(format!("could not read migrate job '{id}': {e}"))
            }
        })?;
        from_cm(&cm).ok_or_else(|| other(format!("migrate job '{id}' is unreadable")))
    }

    async fn create(&self, rec: &JobRecord) -> Result<(), DiscError> {
        let data: BTreeMap<String, String> = [
            (
                "record".to_string(),
                serde_json::to_string(rec).map_err(other)?,
            ),
            ("abort".to_string(), String::new()),
        ]
        .into_iter()
        .collect();
        let cm = ConfigMap {
            metadata: ObjectMeta {
                name: Some(cm_name(&rec.id)),
                namespace: Some(self.namespace.clone()),
                labels: Some(
                    [(TYPE_LABEL.to_string(), JOB_TYPE.to_string())]
                        .into_iter()
                        .collect(),
                ),
                ..Default::default()
            },
            data: Some(data),
            ..Default::default()
        };
        self.api()
            .create(&PostParams::default(), &cm)
            .await
            .map(|_| ())
            .map_err(|e| other(format!("could not create the migrate job: {e}")))
    }

    async fn save(&self, rec: &JobRecord) -> Result<(), DiscError> {
        let body = serde_json::to_string(rec).map_err(other)?;
        self.api()
            .patch(
                &cm_name(&rec.id),
                &PatchParams::default(),
                &Patch::Merge(serde_json::json!({ "data": { "record": body } })),
            )
            .await
            .map(|_| ())
            .map_err(|e| {
                if is_code(&e, 404) {
                    DiscError::NotFound(format!("no migrate job '{}'", rec.id))
                } else {
                    other(format!("could not update migrate job '{}': {e}", rec.id))
                }
            })
    }

    async fn set_abort(&self, id: &str, on: bool) -> Result<(), DiscError> {
        self.api()
            .patch(
                &cm_name(id),
                &PatchParams::default(),
                &Patch::Merge(
                    serde_json::json!({ "data": { "abort": if on { "true" } else { "" } } }),
                ),
            )
            .await
            .map(|_| ())
            .map_err(|e| {
                if is_code(&e, 404) {
                    DiscError::NotFound(format!("no migrate job '{id}'"))
                } else {
                    other(format!("could not flag migrate job '{id}': {e}"))
                }
            })
    }

    async fn delete(&self, id: &str) -> Result<(), DiscError> {
        match self
            .api()
            .delete(&cm_name(id), &DeleteParams::default())
            .await
        {
            Ok(_) => Ok(()),
            Err(e) if is_code(&e, 404) => Ok(()),
            Err(e) => Err(other(format!("could not delete migrate job '{id}': {e}"))),
        }
    }
}

// ------------------------------------------------------------------ operations

/// Record a new job. 409 when the source already has an active one. Then drop the oldest finished
/// jobs beyond [`MAX_JOBS`].
pub async fn start<J: JobStore>(jobs: &J, rec: JobRecord) -> Result<JobRecord, DiscError> {
    let all = jobs.list().await?;
    if let Some(a) = all.iter().find(|j| j.source == rec.source && j.is_active()) {
        return Err(DiscError::Conflict(format!(
            "source '{}' already has an active migrate job ({}); abort it or wait for it to finish",
            rec.source, a.id
        )));
    }
    jobs.create(&rec).await?;
    prune(jobs, &rec.id).await;
    Ok(rec)
}

/// Keep the newest [`MAX_JOBS`] jobs; never delete an active one or `keep`.
async fn prune<J: JobStore>(jobs: &J, keep: &str) {
    let Ok(all) = jobs.list().await else { return };
    // `list` is newest first.
    for old in all.iter().skip(MAX_JOBS) {
        if !old.is_active() && old.id != keep {
            let _ = jobs.delete(&old.id).await;
        }
    }
}

pub async fn abort<J: JobStore>(jobs: &J, id: &str) -> Result<JobRecord, DiscError> {
    let mut rec = jobs.get(id).await?;
    if !rec.is_active() {
        return Err(DiscError::Conflict(format!(
            "job {id} is {}, not running; nothing to abort",
            rec.state
        )));
    }
    jobs.set_abort(id, true).await?;
    rec.abort_requested = true;
    Ok(rec)
}

/// Make an `interrupted` or `aborted` job runnable again. The caller then starts a runner.
pub async fn resume<J: JobStore>(jobs: &J, id: &str, now: &str) -> Result<JobRecord, DiscError> {
    let mut rec = jobs.get(id).await?;
    if rec.state != INTERRUPTED && rec.state != ABORTED {
        return Err(DiscError::Conflict(format!(
            "job {id} is {}; only an interrupted or aborted job can be resumed",
            rec.state
        )));
    }
    if let Some(a) = jobs
        .list()
        .await?
        .iter()
        .find(|j| j.source == rec.source && j.is_active() && j.id != rec.id)
    {
        return Err(DiscError::Conflict(format!(
            "source '{}' already has an active migrate job ({})",
            rec.source, a.id
        )));
    }
    for v in &mut rec.vms {
        if v.state == V_RUNNING {
            v.state = PENDING.into();
            v.maybe_created = true;
        }
    }
    rec.state = RUNNING.into();
    rec.finished_at = None;
    rec.resumes += 1;
    rec.updated_at = now.to_string();
    jobs.set_abort(id, false).await?;
    jobs.save(&rec).await?;
    rec.abort_requested = false;
    Ok(rec)
}

/// Mark one running job `interrupted` (its runner is gone).
pub async fn interrupt<J: JobStore>(jobs: &J, id: &str, now: &str) -> Result<(), DiscError> {
    let mut rec = jobs.get(id).await?;
    if rec.state == RUNNING {
        rec.state = INTERRUPTED.into();
        rec.updated_at = now.to_string();
        jobs.save(&rec).await?;
    }
    Ok(())
}

/// At API start: a job found `running` whose runner was the API is `interrupted`. It is NOT
/// resumed; an operator does that. Returns the ids changed.
pub async fn mark_interrupted<J: JobStore>(jobs: &J, now: &str) -> Result<Vec<String>, DiscError> {
    let mut out = Vec::new();
    for j in jobs.list().await? {
        if j.is_active() && j.runner == RUNNER_API {
            interrupt(jobs, &j.id, now).await?;
            out.push(j.id);
        }
    }
    Ok(out)
}

fn finish(rec: &mut JobRecord, state: &str, now: &str) {
    rec.state = state.into();
    rec.finished_at = Some(now.to_string());
    rec.updated_at = now.to_string();
}

/// Work through a job: waves in ascending order, VMs one at a time, the abort flag read before
/// each VM. A failed VM skips every later wave (the same rule as `/imports/batch`); the rest of
/// its own wave still runs. Returns the final record.
pub async fn run<J, M, P, N, A, F>(
    jobs: &J,
    machines: &M,
    mappings: &P,
    id: &str,
    now: N,
    audit: A,
) -> Result<JobRecord, DiscError>
where
    J: JobStore,
    M: MachineStore,
    P: MappingStore,
    N: Fn() -> String,
    A: Fn(BatchReport) -> F,
    F: Future<Output = ()>,
{
    let mut rec = jobs.get(id).await?;
    if !rec.is_active() {
        return Ok(rec);
    }
    let mut order: Vec<usize> = (0..rec.vms.len())
        .filter(|&i| rec.vms[i].state == PENDING)
        .collect();
    order.sort_by_key(|&i| (rec.vms[i].wave, i));

    let mut cur_wave: Option<u32> = None;
    let mut wave_failed = false;
    let mut blocked = rec
        .vms
        .iter()
        .any(|v| v.state == V_FAILED || v.state == V_SKIPPED);
    for i in order {
        // The abort flag is read from the cluster every time, so it works across processes.
        if jobs.get(id).await?.abort_requested {
            finish(&mut rec, ABORTED, &now());
            jobs.save(&rec).await?;
            return Ok(rec);
        }
        let wave = rec.vms[i].wave;
        if cur_wave != Some(wave) {
            if wave_failed {
                blocked = true;
            }
            cur_wave = Some(wave);
            wave_failed = false;
        }
        if blocked {
            let v = &mut rec.vms[i];
            v.state = V_SKIPPED.into();
            v.error = Some("an earlier wave failed".into());
            v.finished_at = Some(now());
            rec.updated_at = now();
            jobs.save(&rec).await?;
            continue;
        }
        rec.vms[i].state = V_RUNNING.into();
        rec.vms[i].started_at = Some(now());
        rec.updated_at = now();
        jobs.save(&rec).await?;

        let item: Result<BatchItem, String> =
            serde_json::from_value(rec.vms[i].item.clone()).map_err(|e| e.to_string());
        let outcome: Result<(), String> = match item {
            Err(m) => Err(format!("stored request is unreadable: {m}")),
            Ok(item) => {
                let batch = BatchRequest {
                    vms: vec![item],
                    csv: None,
                    namespace: Some(rec.namespace.clone()),
                    mapping: None,
                    concurrency: Some(1),
                    stop_on_failure: false,
                    dry_run: false,
                };
                match run_batch(machines, mappings, &rec.namespace, batch).await {
                    Err(e) => Err(format!("{}: {}", e.code, e.message)),
                    Ok(rep) => {
                        let r = rep.results.first().cloned();
                        audit(rep).await;
                        match r {
                            Some(r) if r.status == "created" => {
                                rec.vms[i].import_id = r.import_id;
                                Ok(())
                            }
                            Some(r)
                                if rec.vms[i].maybe_created
                                    && r.error
                                        .as_ref()
                                        .is_some_and(|e| e.code == "ALREADY_EXISTS") =>
                            {
                                rec.vms[i].error = Some(
                                    "the Machine already existed (created before the job stopped)"
                                        .into(),
                                );
                                Ok(())
                            }
                            Some(r) => Err(r
                                .error
                                .map(|e| format!("{}: {}", e.code, e.message))
                                .unwrap_or_else(|| format!("unexpected status {}", r.status))),
                            None => Err("the import returned no result".into()),
                        }
                    }
                }
            }
        };
        let v = &mut rec.vms[i];
        v.finished_at = Some(now());
        match outcome {
            Ok(()) => v.state = V_DONE.into(),
            Err(m) => {
                v.state = V_FAILED.into();
                v.error = Some(m);
                wave_failed = true;
            }
        }
        rec.updated_at = now();
        jobs.save(&rec).await?;
    }
    let state = if rec.count(V_FAILED) + rec.count(V_SKIPPED) > 0 {
        FAILED
    } else {
        DONE
    };
    finish(&mut rec, state, &now());
    jobs.save(&rec).await?;
    Ok(rec)
}

#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    pub struct MemJobs(pub Mutex<BTreeMap<String, JobRecord>>);

    impl MemJobs {
        pub fn get_now(&self, id: &str) -> JobRecord {
            self.0.lock().unwrap()[id].clone()
        }
    }

    impl JobStore for MemJobs {
        async fn list(&self) -> Result<Vec<JobRecord>, DiscError> {
            let mut v: Vec<_> = self.0.lock().unwrap().values().cloned().collect();
            v.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(b.id.cmp(&a.id)));
            Ok(v)
        }
        async fn get(&self, id: &str) -> Result<JobRecord, DiscError> {
            self.0
                .lock()
                .unwrap()
                .get(id)
                .cloned()
                .ok_or_else(|| DiscError::NotFound(format!("no migrate job '{id}'")))
        }
        async fn create(&self, rec: &JobRecord) -> Result<(), DiscError> {
            self.0.lock().unwrap().insert(rec.id.clone(), rec.clone());
            Ok(())
        }
        async fn save(&self, rec: &JobRecord) -> Result<(), DiscError> {
            let mut m = self.0.lock().unwrap();
            let cur = m
                .get_mut(&rec.id)
                .ok_or_else(|| DiscError::NotFound("none".into()))?;
            let abort = cur.abort_requested;
            *cur = rec.clone();
            cur.abort_requested = abort;
            Ok(())
        }
        async fn set_abort(&self, id: &str, on: bool) -> Result<(), DiscError> {
            self.0
                .lock()
                .unwrap()
                .get_mut(id)
                .ok_or_else(|| DiscError::NotFound("none".into()))?
                .abort_requested = on;
            Ok(())
        }
        async fn delete(&self, id: &str) -> Result<(), DiscError> {
            self.0.lock().unwrap().remove(id);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::MemJobs;
    use super::*;
    use crate::api::handlers::import_lifecycle::tests::FakeStore;
    use crate::api::handlers::import_mappings::tests::FakeMappings;
    use serde_json::json;
    use std::sync::Mutex;

    fn item(name: &str, wave: u32, url: &str) -> Value {
        json!({
            "name": name, "namespace": "prod", "image_url": url, "sha256": "ab".repeat(32),
            "wave": wave, "start": false,
        })
    }

    fn vm(name: &str, wave: u32, url: &str) -> JobVm {
        JobVm {
            name: name.into(),
            namespace: "prod".into(),
            vm: name.into(),
            wave,
            state: PENDING.into(),
            error: None,
            import_id: None,
            started_at: None,
            finished_at: None,
            maybe_created: false,
            item: item(name, wave, url),
        }
    }

    fn job(id: &str, source: &str, vms: Vec<JobVm>) -> JobRecord {
        JobRecord {
            id: id.into(),
            source: source.into(),
            plan_hash: "h".into(),
            namespace: "prod".into(),
            state: RUNNING.into(),
            actor: "admin".into(),
            runner: RUNNER_API.into(),
            created_at: format!("2026-01-01T00:00:{:0>2}Z", id.len()),
            updated_at: "t".into(),
            finished_at: None,
            resumes: 0,
            abort_requested: false,
            vms,
        }
    }

    const OK: &str = "https://files.example/x.qcow2";
    const BAD: &str = "ftp://files.example/x.qcow2";

    async fn go(j: &MemJobs, m: &FakeStore, id: &str) -> JobRecord {
        run(
            j,
            m,
            &FakeMappings::default(),
            id,
            || "now".into(),
            |_| async {},
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn a_job_creates_every_machine_and_ends_done() {
        let j = MemJobs::default();
        let m = FakeStore::default();
        start(&j, job("a", "dc1", vec![vm("x", 1, OK), vm("y", 2, OK)]))
            .await
            .unwrap();
        let r = go(&j, &m, "a").await;
        assert_eq!(r.state, DONE);
        assert_eq!(r.count(V_DONE), 2);
        assert_eq!(m.machines.lock().unwrap().len(), 2);
        assert!(r.finished_at.is_some());
    }

    #[tokio::test]
    async fn a_failed_wave_skips_later_waves_but_not_its_own_siblings() {
        let j = MemJobs::default();
        let m = FakeStore::default();
        start(
            &j,
            job(
                "a",
                "dc1",
                vec![vm("bad", 1, BAD), vm("sib", 1, OK), vm("late", 2, OK)],
            ),
        )
        .await
        .unwrap();
        let r = go(&j, &m, "a").await;
        assert_eq!(r.state, FAILED);
        let st = |n: &str| r.vms.iter().find(|v| v.name == n).unwrap().state.clone();
        assert_eq!(
            (st("bad").as_str(), st("sib").as_str(), st("late").as_str()),
            (V_FAILED, V_DONE, V_SKIPPED)
        );
        assert_eq!(m.machines.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn abort_stops_between_vms_and_keeps_what_was_created() {
        let j = MemJobs::default();
        let m = FakeStore::default();
        start(
            &j,
            job(
                "a",
                "dc1",
                vec![vm("x", 1, OK), vm("y", 1, OK), vm("z", 1, OK)],
            ),
        )
        .await
        .unwrap();
        // The audit hook runs after the first VM: abort from "another request".
        let seen = Mutex::new(0);
        let r = run(
            &j,
            &m,
            &FakeMappings::default(),
            "a",
            || "now".into(),
            |_| {
                let n = {
                    let mut s = seen.lock().unwrap();
                    *s += 1;
                    *s
                };
                let j = &j;
                async move {
                    if n == 1 {
                        abort(j, "a").await.unwrap();
                    }
                }
            },
        )
        .await
        .unwrap();
        assert_eq!(r.state, ABORTED);
        assert_eq!(r.count(V_DONE), 1);
        assert_eq!(r.count(PENDING), 2);
        assert_eq!(m.machines.lock().unwrap().len(), 1, "nothing was deleted");
        assert_eq!(*m.deletes.lock().unwrap(), 0);
    }

    #[tokio::test]
    async fn resume_continues_an_aborted_job_without_redoing_done_vms() {
        let j = MemJobs::default();
        let m = FakeStore::default();
        let mut rec = job("a", "dc1", vec![vm("x", 1, OK), vm("y", 1, OK)]);
        rec.vms[0].state = V_DONE.into();
        rec.state = ABORTED.into();
        j.create(&rec).await.unwrap();
        j.set_abort("a", true).await.unwrap();
        let r = resume(&j, "a", "t2").await.unwrap();
        assert_eq!(
            (r.state.as_str(), r.resumes, r.abort_requested),
            (RUNNING, 1, false)
        );
        let r = go(&j, &m, "a").await;
        assert_eq!(r.state, DONE);
        // x was already done, so only y was created.
        assert_eq!(m.machines.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_vm_running_at_interruption_counts_an_existing_machine_as_done() {
        let j = MemJobs::default();
        let m = FakeStore::default();
        let mut rec = job("a", "dc1", vec![vm("x", 1, OK)]);
        rec.vms[0].state = V_RUNNING.into();
        rec.state = INTERRUPTED.into();
        j.create(&rec).await.unwrap();
        resume(&j, "a", "t2").await.unwrap();
        // First run creates it; simulate the earlier attempt having created it already.
        go(&j, &m, "a").await;
        let mut again = j.get_now("a");
        again.state = INTERRUPTED.into();
        again.vms[0].state = V_RUNNING.into();
        again.finished_at = None;
        j.0.lock().unwrap().insert("a".into(), again);
        resume(&j, "a", "t3").await.unwrap();
        let r = go(&j, &m, "a").await;
        assert_eq!(r.state, DONE, "{r:?}");
        assert!(
            r.vms[0]
                .error
                .as_deref()
                .unwrap()
                .contains("already existed")
        );
    }

    #[tokio::test]
    async fn an_existing_machine_is_a_failure_on_a_first_run() {
        let j = MemJobs::default();
        let m = FakeStore::default();
        start(&j, job("a", "dc1", vec![vm("x", 1, OK)]))
            .await
            .unwrap();
        go(&j, &m, "a").await;
        start(&j, job("bb", "dc2", vec![vm("x", 1, OK)]))
            .await
            .unwrap();
        let r = go(&j, &m, "bb").await;
        assert_eq!(r.state, FAILED);
        assert!(
            r.vms[0]
                .error
                .as_deref()
                .unwrap()
                .contains("ALREADY_EXISTS")
        );
    }

    #[tokio::test]
    async fn only_one_active_job_per_source() {
        let j = MemJobs::default();
        start(&j, job("a", "dc1", vec![vm("x", 1, OK)]))
            .await
            .unwrap();
        let e = start(&j, job("bb", "dc1", vec![vm("y", 1, OK)]))
            .await
            .unwrap_err();
        assert!(matches!(e, DiscError::Conflict(m) if m.contains("active migrate job")));
        start(&j, job("ccc", "dc2", vec![vm("y", 1, OK)]))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn abort_and_resume_refuse_jobs_in_the_wrong_state() {
        let j = MemJobs::default();
        let mut done = job("a", "dc1", vec![vm("x", 1, OK)]);
        done.state = DONE.into();
        j.create(&done).await.unwrap();
        assert!(matches!(abort(&j, "a").await, Err(DiscError::Conflict(_))));
        assert!(matches!(
            resume(&j, "a", "t").await,
            Err(DiscError::Conflict(_))
        ));
        assert!(matches!(
            abort(&j, "nope").await,
            Err(DiscError::NotFound(_))
        ));
        // A running job cannot be resumed either (no double runner).
        let r = job("bb", "dc2", vec![vm("x", 1, OK)]);
        j.create(&r).await.unwrap();
        assert!(matches!(
            resume(&j, "bb", "t").await,
            Err(DiscError::Conflict(_))
        ));
    }

    #[tokio::test]
    async fn resume_is_refused_while_another_job_of_the_source_is_active() {
        let j = MemJobs::default();
        let mut old = job("a", "dc1", vec![vm("x", 1, OK)]);
        old.state = INTERRUPTED.into();
        j.create(&old).await.unwrap();
        start(&j, job("bb", "dc1", vec![vm("y", 1, OK)]))
            .await
            .unwrap();
        assert!(matches!(
            resume(&j, "a", "t").await,
            Err(DiscError::Conflict(_))
        ));
    }

    #[tokio::test]
    async fn boot_marks_running_api_jobs_interrupted_and_never_resumes_them() {
        let j = MemJobs::default();
        let m = FakeStore::default();
        start(&j, job("a", "dc1", vec![vm("x", 1, OK)]))
            .await
            .unwrap();
        let mut cli = job("bb", "dc2", vec![vm("y", 1, OK)]);
        cli.runner = RUNNER_CLI.into();
        start(&j, cli).await.unwrap();
        let ids = mark_interrupted(&j, "boot").await.unwrap();
        assert_eq!(ids, ["a"]);
        assert_eq!(j.get_now("a").state, INTERRUPTED);
        assert_eq!(
            j.get_now("bb").state,
            RUNNING,
            "a CLI-run job is not the API's to judge"
        );
        assert!(m.machines.lock().unwrap().is_empty());
        // run() on an interrupted job does nothing.
        let r = go(&j, &m, "a").await;
        assert_eq!(r.state, INTERRUPTED);
        assert!(m.machines.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn history_is_bounded_to_the_last_twenty_and_keeps_active_jobs() {
        let j = MemJobs::default();
        for n in 0..25 {
            let mut r = job(
                &format!("old{n:02}"),
                &format!("s{n}"),
                vec![vm("x", 1, OK)],
            );
            r.state = DONE.into();
            r.created_at = format!("2026-01-01T00:{n:02}:00Z");
            j.create(&r).await.unwrap();
        }
        let mut act = job("act", "live", vec![vm("x", 1, OK)]);
        act.created_at = "2025-12-31T00:00:00Z".into(); // oldest of all, but active
        j.create(&act).await.unwrap();
        let mut newest = job("new", "fresh", vec![vm("x", 1, OK)]);
        newest.created_at = "2026-02-01T00:00:00Z".into();
        start(&j, newest).await.unwrap();
        let left = j.list().await.unwrap();
        assert!(left.iter().any(|r| r.id == "act"));
        assert!(left.iter().any(|r| r.id == "new"));
        // The newest 20 jobs survive, plus the old active one.
        assert_eq!(left.len(), MAX_JOBS + 1);
        assert_eq!(left.iter().filter(|r| !r.is_active()).count(), MAX_JOBS - 1);
    }

    #[test]
    fn the_view_hides_the_stored_requests() {
        let r = job("a", "dc1", vec![vm("x", 1, OK)]);
        let v = serde_json::to_value(r.view()).unwrap();
        assert!(v["vms"][0].get("item").is_none());
        let full = serde_json::to_value(&r).unwrap();
        assert!(full["vms"][0].get("item").is_some());
    }
}
