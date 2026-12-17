// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! The operations behind the API and the CLI: register, test, scan, plan, execute. Generic over
//! the source store, the platform connector and the machine store, so tests run on fakes.

use std::collections::BTreeMap;
use std::future::Future;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::hyperv::{HttpsSoap, HypervClient};
use super::jobs::{self, JobRecord, JobStore, JobVm};
use super::model::{Inventory, Kind, Record, SourceInput, SourceView};
use super::plan::{self, ExportRef, Plan, PlanOptions, build_plan, confirmation_phrase};
use super::policy;
use super::proxmox::ProxmoxClient;
use super::store::SourceStore;
use super::transport::{DiscError, HttpsTransport};
use super::vcenter::VcenterClient;
use super::{Discoverer, VERIFIED, VERIFIED_NOTE};
use crate::api::handlers::import_lifecycle::MachineStore;
use crate::api::handlers::import_mappings::MappingStore;
use crate::api::handlers::import_plans::{BatchItem, BatchReport, BatchRequest, run_batch};

#[derive(Debug)]
pub enum SvcError {
    Disc(DiscError),
    /// The inventory changed since the plan the caller confirmed.
    Stale(Box<Plan>),
    /// The typed confirmation is missing or wrong.
    Confirm {
        expected: String,
    },
    /// The batch path refused the request as a whole.
    Batch {
        status: u16,
        code: String,
        message: String,
    },
}

impl From<DiscError> for SvcError {
    fn from(e: DiscError) -> Self {
        SvcError::Disc(e)
    }
}

/// Connects to a platform. The real one resolves, guards and opens HTTPS; tests return fakes.
pub trait Connector: Send + Sync {
    type D: Discoverer;
    fn connect(&self, rec: &Record) -> impl Future<Output = Result<Self::D, DiscError>> + Send;
}

pub enum AnyDiscoverer {
    Proxmox(ProxmoxClient<HttpsTransport>),
    Vcenter(VcenterClient<HttpsTransport>),
    Hyperv(HypervClient<HttpsSoap>),
}

impl Discoverer for AnyDiscoverer {
    async fn test(&self) -> Result<String, DiscError> {
        match self {
            AnyDiscoverer::Proxmox(c) => c.test().await,
            AnyDiscoverer::Vcenter(c) => c.test().await,
            AnyDiscoverer::Hyperv(c) => c.test().await,
        }
    }
    async fn inventory(&self) -> Result<Inventory, DiscError> {
        match self {
            AnyDiscoverer::Proxmox(c) => c.inventory().await,
            AnyDiscoverer::Vcenter(c) => c.inventory().await,
            AnyDiscoverer::Hyperv(c) => c.inventory().await,
        }
    }
}

pub struct HttpsConnector;

impl Connector for HttpsConnector {
    type D = AnyDiscoverer;
    async fn connect(&self, rec: &Record) -> Result<AnyDiscoverer, DiscError> {
        let kind = Kind::parse(&rec.source.kind)
            .ok_or_else(|| DiscError::Invalid(format!("unknown kind '{}'", rec.source.kind)))?;
        let secret = |k: &str| {
            rec.secrets
                .get(k)
                .filter(|v| !v.is_empty())
                .cloned()
                .ok_or_else(|| {
                    DiscError::Invalid(format!("the source's credentials are missing '{k}'"))
                })
        };
        // Credentials first: a source without them fails before any DNS or network.
        let creds = match kind {
            Kind::Proxmox => (secret("token_id")?, secret("token_secret")?),
            _ => (secret("username")?, secret("password")?),
        };
        let (origin, host, addr) = policy::resolve(&rec.source)
            .await
            .map_err(DiscError::Refused)?;
        let t = HttpsTransport::new(&rec.source, &origin, &host, addr)?;
        Ok(match kind {
            Kind::Proxmox => AnyDiscoverer::Proxmox(ProxmoxClient::new(t, &creds.0, &creds.1)),
            Kind::Hyperv => AnyDiscoverer::Hyperv(HypervClient::new(
                HttpsSoap::new(t, &creds.0, &creds.1),
                &origin,
            )),
            Kind::Vcenter => AnyDiscoverer::Vcenter(VcenterClient::new(t, &creds.0, &creds.1)),
        })
    }
}

// ------------------------------------------------------------------ registry

pub async fn register<S: SourceStore>(
    store: &S,
    input: SourceInput,
    by: &str,
    now: &str,
) -> Result<SourceView, DiscError> {
    let rec = policy::into_record(input, now, by).map_err(|e| {
        if e.contains("private") || e.contains("internal") {
            DiscError::Refused(e)
        } else {
            DiscError::Invalid(e)
        }
    })?;
    store.create(&rec).await?;
    Ok(rec.view())
}

pub async fn list<S: SourceStore>(store: &S) -> Result<Vec<SourceView>, DiscError> {
    Ok(store.list().await?.iter().map(Record::view).collect())
}

// ------------------------------------------------------------------ test and scan

#[derive(Debug, Clone, Serialize)]
pub struct TestOutcome {
    pub source: String,
    pub ok: bool,
    pub message: String,
    pub verified: &'static str,
}

/// Test the connection. A refused address, unreachable endpoint or bad credentials are a result
/// (`ok: false`); an unknown source or an unimplemented platform is an error.
pub async fn test_source<S: SourceStore, C: Connector>(
    store: &S,
    conn: &C,
    name: &str,
) -> Result<TestOutcome, DiscError> {
    let rec = store.get(name).await?;
    let outcome = match conn.connect(&rec).await {
        Ok(d) => d.test().await,
        Err(e) => Err(e),
    };
    let (ok, message) = match outcome {
        Ok(m) => (true, m),
        Err(e @ DiscError::NotImplemented(_)) => return Err(e),
        Err(e) => (false, e.to_string()),
    };
    // The record is a convenience for the console; a failure to write it must not hide the result.
    let _ = store.record_test(name, ok, &message).await;
    Ok(TestOutcome {
        source: name.to_string(),
        ok,
        message,
        verified: VERIFIED,
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct ScanResult {
    pub source: SourceView,
    pub inventory: Inventory,
    pub scanned_at: String,
    pub verified: &'static str,
    pub note: &'static str,
}

pub async fn scan<S: SourceStore, C: Connector>(
    store: &S,
    conn: &C,
    name: &str,
    now: &str,
) -> Result<ScanResult, DiscError> {
    let rec = store.get(name).await?;
    let inventory = conn.connect(&rec).await?.inventory().await?;
    Ok(ScanResult {
        source: rec.view(),
        inventory,
        scanned_at: now.to_string(),
        verified: VERIFIED,
        note: VERIFIED_NOTE,
    })
}

// ------------------------------------------------------------------ plan and execute

#[derive(Debug, Clone, Deserialize)]
pub struct PlanRequest {
    pub source: String,
    #[serde(default)]
    pub options: PlanOptions,
}

pub async fn make_plan<S: SourceStore, C: Connector>(
    store: &S,
    conn: &C,
    req: &PlanRequest,
) -> Result<Plan, DiscError> {
    let rec = store.get(&req.source).await?;
    let inv = conn.connect(&rec).await?.inventory().await?;
    build_plan(&rec.source.name, &rec.source.kind, &inv, &req.options).map_err(DiscError::Invalid)
}

#[derive(Debug, Clone, Deserialize)]
pub struct ExecRequest {
    pub source: String,
    #[serde(default)]
    pub options: PlanOptions,
    /// The `plan_hash` of the plan the operator reviewed. Required to create anything.
    #[serde(default)]
    pub plan_hash: Option<String>,
    /// Dry run unless explicitly `false`.
    #[serde(default = "yes")]
    pub dry_run: bool,
    /// Typed confirmation, `migrate <n> vms from <source>`, required when `dry_run` is false.
    #[serde(default)]
    pub confirm: Option<String>,
    /// Exported disk per VM name (from h2kvm or similar): where the image is and its sha256.
    #[serde(default)]
    pub exports: BTreeMap<String, ExportRef>,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Serialize)]
pub struct ExecOutcome {
    pub source: String,
    pub dry_run: bool,
    pub plan_hash: String,
    /// VMs that were (or, in a dry run, would be) created through the import path.
    pub importable: Vec<String>,
    /// Ready, but no exported disk was supplied.
    pub awaiting_export: Vec<String>,
    pub blocked: Vec<String>,
    /// Phrase to type to run it for real.
    pub confirm_phrase: String,
    pub report: Option<BatchReport>,
    pub verified: &'static str,
    pub note: String,
}

fn source_hypervisor(kind: &str) -> &'static str {
    match kind {
        "vcenter" => "vmware",
        "hyperv" => "hyperv",
        _ => "proxmox",
    }
}

fn batch_value(kind: &str, i: &plan::PlanItem, e: &ExportRef, mapping: &Option<String>) -> Value {
    json!({
        "name": i.machine,
        "namespace": i.namespace,
        "image_url": e.image_url,
        "sha256": e.sha256,
        "format": e.format,
        "repair": i.repair,
        "cpus": i.cpus,
        "memory": i.memory,
        "start": false,
        "mapping": mapping,
        "wave": i.wave,
        "source": {
            "hypervisor": source_hypervisor(kind),
            "vm": i.vm,
            "network": i.network,
        },
    })
}

/// What a request resolves to against the current inventory.
struct Prepared {
    plan: Plan,
    outcome: ExecOutcome,
    vms: Vec<BatchItem>,
    jobvms: Vec<JobVm>,
}

/// Re-plan against the live inventory, check the reviewed hash (real runs) and sort the VMs into
/// importable, awaiting an export and blocked.
async fn prepare<S: SourceStore, C: Connector>(
    store: &S,
    conn: &C,
    req: &ExecRequest,
) -> Result<Prepared, SvcError> {
    let rec = store.get(&req.source).await?;
    let inv = conn.connect(&rec).await?.inventory().await?;
    let plan = build_plan(&rec.source.name, &rec.source.kind, &inv, &req.options)
        .map_err(|e| SvcError::Disc(DiscError::Invalid(e)))?;

    if !req.dry_run {
        let Some(given) = req.plan_hash.as_deref() else {
            return Err(DiscError::Invalid(
                "plan_hash is required to create anything: run the plan first and send its plan_hash".into(),
            )
            .into());
        };
        if given != plan.plan_hash {
            return Err(SvcError::Stale(Box::new(plan)));
        }
    }

    let mut importable = Vec::new();
    let mut awaiting = Vec::new();
    let mut blocked = Vec::new();
    let mut vms = Vec::new();
    let mut jobvms = Vec::new();
    for i in &plan.items {
        if i.status != "ready" {
            blocked.push(i.machine.clone());
        } else if let Some(e) = req.exports.get(&i.vm) {
            let value = batch_value(&plan.kind, i, e, &plan.options.mapping);
            vms.push(
                serde_json::from_value(value.clone())
                    .map_err(|m| SvcError::Disc(DiscError::Invalid(format!("{}: {m}", i.vm))))?,
            );
            jobvms.push(JobVm {
                name: i.machine.clone(),
                namespace: i.namespace.clone(),
                vm: i.vm.clone(),
                wave: i.wave,
                state: jobs::PENDING.into(),
                error: None,
                import_id: None,
                started_at: None,
                finished_at: None,
                maybe_created: false,
                item: value,
            });
            importable.push(i.machine.clone());
        } else {
            awaiting.push(i.machine.clone());
        }
    }
    let phrase = confirmation_phrase(&plan.source, importable.len());
    let outcome = ExecOutcome {
        source: plan.source.clone(),
        dry_run: req.dry_run,
        plan_hash: plan.plan_hash.clone(),
        importable,
        awaiting_export: awaiting,
        blocked,
        confirm_phrase: phrase,
        report: None,
        verified: VERIFIED,
        note: format!(
            "{VERIFIED_NOTE} A real run is a tracked job: it can be aborted and, after an API restart, resumed. \
             Abort never deletes machines that were already created."
        ),
    };
    Ok(Prepared {
        plan,
        outcome,
        vms,
        jobvms,
    })
}

fn batch_err(e: crate::api::handlers::import_lifecycle::ApiErr) -> SvcError {
    SvcError::Batch {
        status: e.status.as_u16(),
        code: e.code.to_string(),
        message: e.message,
    }
}

fn batch_of(p: &Prepared, dry_run: bool) -> BatchRequest {
    BatchRequest {
        vms: p.vms.clone(),
        csv: None,
        namespace: Some(p.plan.options.namespace.clone()),
        mapping: p.plan.options.mapping.clone(),
        concurrency: Some(p.plan.options.concurrency),
        stop_on_failure: true,
        dry_run,
    }
}

/// Dry run: validate every request the import path would build, create nothing. A real run is
/// [`start_migrate`].
pub async fn execute<S, C, M, P>(
    store: &S,
    conn: &C,
    machines: &M,
    mappings: &P,
    req: ExecRequest,
) -> Result<ExecOutcome, SvcError>
where
    S: SourceStore,
    C: Connector,
    M: MachineStore,
    P: MappingStore,
{
    if !req.dry_run {
        return Err(DiscError::Invalid(
            "a real migrate is a tracked job; use start_migrate (POST /discovery/migrate with dry_run false)".into(),
        )
        .into());
    }
    let p = prepare(store, conn, &req).await?;
    let mut outcome = p.outcome;
    if !p.vms.is_empty() {
        let b = BatchRequest {
            vms: p.vms,
            csv: None,
            namespace: Some(p.plan.options.namespace.clone()),
            mapping: p.plan.options.mapping.clone(),
            concurrency: Some(p.plan.options.concurrency),
            stop_on_failure: true,
            dry_run: true,
        };
        outcome.report = Some(
            run_batch(machines, mappings, &p.plan.options.namespace, b)
                .await
                .map_err(batch_err)?,
        );
    }
    Ok(outcome)
}

/// Start a real migrate as a tracked job. Needs the reviewed plan hash and the typed phrase,
/// re-plans first (a changed inventory creates nothing and returns the new plan), validates every
/// request, then records the job. The caller starts the runner; this creates no Machine.
#[allow(clippy::too_many_arguments)]
pub async fn start_migrate<S, C, M, P, J>(
    store: &S,
    conn: &C,
    machines: &M,
    mappings: &P,
    jobs: &J,
    req: ExecRequest,
    actor: &str,
    runner: &str,
    now: &str,
) -> Result<JobRecord, SvcError>
where
    S: SourceStore,
    C: Connector,
    M: MachineStore,
    P: MappingStore,
    J: JobStore,
{
    if req.dry_run {
        return Err(DiscError::Invalid("a dry run does not start a job".into()).into());
    }
    let p = prepare(store, conn, &req).await?;
    if p.vms.is_empty() {
        return Err(DiscError::Conflict(
            "nothing to migrate: no ready VM has an entry in exports (image_url and sha256 of its exported disk)".into(),
        )
        .into());
    }
    let phrase = p.outcome.confirm_phrase.clone();
    if req.confirm.as_deref().map(str::trim) != Some(phrase.as_str()) {
        return Err(SvcError::Confirm { expected: phrase });
    }
    // Refuse a job that would fail on its first request (bad URL, digest, mapping).
    let rep = run_batch(
        machines,
        mappings,
        &p.plan.options.namespace,
        batch_of(&p, true),
    )
    .await
    .map_err(batch_err)?;
    if let Some(bad) = rep.results.iter().find(|r| r.status != "valid") {
        let e = bad.error.as_ref();
        return Err(SvcError::Batch {
            status: 400,
            code: e
                .map(|e| e.code.clone())
                .unwrap_or_else(|| "INVALID_REQUEST".into()),
            message: format!(
                "{}: {} (nothing was started)",
                bad.name,
                e.map(|e| e.message.as_str())
                    .unwrap_or("the import request is invalid")
            ),
        });
    }
    let t = chrono::DateTime::parse_from_rfc3339(now)
        .map(|d| d.with_timezone(&chrono::Utc))
        .unwrap_or_else(|_| chrono::Utc::now());
    let rec = JobRecord {
        id: jobs::new_id(&t),
        source: p.plan.source.clone(),
        plan_hash: p.plan.plan_hash.clone(),
        namespace: p.plan.options.namespace.clone(),
        state: jobs::RUNNING.into(),
        actor: actor.to_string(),
        runner: runner.to_string(),
        created_at: now.to_string(),
        updated_at: now.to_string(),
        finished_at: None,
        resumes: 0,
        abort_requested: false,
        vms: p.jobvms,
    };
    Ok(jobs::start(jobs, rec).await?)
}

#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    pub struct FakeDisc {
        pub inv: Result<Inventory, DiscError>,
        pub test: Result<String, DiscError>,
    }

    impl Discoverer for FakeDisc {
        async fn test(&self) -> Result<String, DiscError> {
            self.test.clone()
        }
        async fn inventory(&self) -> Result<Inventory, DiscError> {
            self.inv.clone()
        }
    }

    pub struct FakeConn {
        pub inv: Mutex<Result<Inventory, DiscError>>,
        pub test: Result<String, DiscError>,
        pub connects: AtomicUsize,
        pub connect_err: Option<DiscError>,
    }

    impl FakeConn {
        pub fn new(inv: Inventory) -> Self {
            Self {
                inv: Mutex::new(Ok(inv)),
                test: Ok("fake platform 1.0".into()),
                connects: AtomicUsize::new(0),
                connect_err: None,
            }
        }
    }

    impl Connector for FakeConn {
        type D = FakeDisc;
        async fn connect(&self, _rec: &Record) -> Result<FakeDisc, DiscError> {
            self.connects.fetch_add(1, Ordering::SeqCst);
            if let Some(e) = &self.connect_err {
                return Err(e.clone());
            }
            Ok(FakeDisc {
                inv: self.inv.lock().unwrap().clone(),
                test: self.test.clone(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::*;
    use super::*;
    use crate::api::handlers::import_lifecycle::tests::FakeStore;
    use crate::api::handlers::import_mappings::tests::FakeMappings;
    use crate::discovery::jobs::fake::MemJobs;
    use crate::discovery::model::{DiscoveredDisk, DiscoveredNic, DiscoveredVm};
    use crate::discovery::store::fake::MemSources;

    fn vm(id: &str, name: &str) -> DiscoveredVm {
        DiscoveredVm {
            id: id.into(),
            name: name.into(),
            power_state: "off".into(),
            cpus: 2,
            memory_mib: 4096,
            guest_os: "UBUNTU_64".into(),
            disks: vec![DiscoveredDisk {
                label: "d".into(),
                size_gib: 20,
                ..Default::default()
            }],
            nics: vec![DiscoveredNic {
                label: "n".into(),
                model: "virtio".into(),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    fn inv() -> Inventory {
        let mut bad = vm("3", "bad");
        bad.guest_os = "DARWIN_64".into();
        Inventory {
            vms: vec![vm("1", "a"), vm("2", "b"), bad],
            platform: "vcenter".into(),
            ..Default::default()
        }
    }

    fn source() -> Record {
        policy::into_record(
            SourceInput {
                name: "dc1".into(),
                kind: "vcenter".into(),
                url: "https://vc.example.com".into(),
                username: Some("u".into()),
                password: Some("p".into()),
                ..Default::default()
            },
            "t",
            "admin",
        )
        .unwrap()
    }

    fn export(n: &str) -> ExportRef {
        ExportRef {
            image_url: format!("https://files.example/{n}.qcow2"),
            sha256: "ab".repeat(32),
            format: None,
        }
    }

    fn req(
        dry: bool,
        hash: Option<String>,
        confirm: Option<&str>,
        exports: &[&str],
    ) -> ExecRequest {
        ExecRequest {
            source: "dc1".into(),
            options: PlanOptions {
                namespace: "prod".into(),
                ..Default::default()
            },
            plan_hash: hash,
            dry_run: dry,
            confirm: confirm.map(String::from),
            exports: exports.iter().map(|n| (n.to_string(), export(n))).collect(),
        }
    }

    async fn hash(store: &MemSources, conn: &FakeConn) -> String {
        make_plan(
            store,
            conn,
            &PlanRequest {
                source: "dc1".into(),
                options: req(true, None, None, &[]).options,
            },
        )
        .await
        .unwrap()
        .plan_hash
    }

    #[tokio::test]
    async fn test_records_the_result_and_scan_returns_the_inventory() {
        let store = MemSources::with(source());
        let conn = FakeConn::new(inv());
        let t = test_source(&store, &conn, "dc1").await.unwrap();
        assert!(t.ok);
        assert_eq!(store.0.lock().unwrap()["dc1"].0.last_test_ok, Some(true));
        let s = scan(&store, &conn, "dc1", "now").await.unwrap();
        assert_eq!(s.inventory.vms.len(), 3);
        assert_eq!(s.verified, "fake-tested");
        assert!(matches!(
            scan(&store, &conn, "nope", "now").await,
            Err(DiscError::NotFound(_))
        ));
    }

    #[tokio::test]
    async fn a_refused_or_unreachable_source_is_a_failed_test_but_an_unimplemented_platform_is_an_error()
     {
        let store = MemSources::with(source());
        let mut conn = FakeConn::new(inv());
        conn.connect_err = Some(DiscError::Refused("10.0.0.1 is a private address".into()));
        let t = test_source(&store, &conn, "dc1").await.unwrap();
        assert!(!t.ok);
        assert!(t.message.contains("private"));
        assert_eq!(store.0.lock().unwrap()["dc1"].0.last_test_ok, Some(false));
        conn.connect_err = Some(DiscError::NotImplemented("hyperv".into()));
        assert!(matches!(
            test_source(&store, &conn, "dc1").await,
            Err(DiscError::NotImplemented(_))
        ));
    }

    #[tokio::test]
    async fn a_hyperv_source_without_credentials_fails_before_any_network_call() {
        let mut r = policy::into_record(
            SourceInput {
                name: "hv".into(),
                kind: "hyperv".into(),
                url: "https://hv.example.com".into(),
                username: Some("u".into()),
                password: Some("p".into()),
                ..Default::default()
            },
            "t",
            "a",
        )
        .unwrap();
        r.secrets.remove("password");
        match HttpsConnector.connect(&r).await {
            Err(DiscError::Invalid(m)) => assert!(m.contains("password")),
            _ => panic!("expected an invalid-credentials error"),
        }
    }

    #[tokio::test]
    async fn a_dry_run_validates_without_creating_and_needs_no_hash() {
        let store = MemSources::with(source());
        let conn = FakeConn::new(inv());
        let machines = FakeStore::default();
        let maps = FakeMappings::default();
        let out = execute(
            &store,
            &conn,
            &machines,
            &maps,
            req(true, None, None, &["a"]),
        )
        .await
        .unwrap();
        assert!(out.dry_run);
        assert_eq!(out.importable, ["a"]);
        assert_eq!(out.awaiting_export, ["b"]);
        assert_eq!(out.blocked, ["bad"]);
        assert_eq!(out.report.as_ref().unwrap().results[0].status, "valid");
        assert!(machines.machines.lock().unwrap().is_empty());
        assert_eq!(out.confirm_phrase, "migrate 1 vms from dc1");
    }

    async fn start(
        store: &MemSources,
        conn: &FakeConn,
        machines: &FakeStore,
        jobs: &MemJobs,
        r: ExecRequest,
    ) -> Result<JobRecord, SvcError> {
        start_migrate(
            store,
            conn,
            machines,
            &FakeMappings::default(),
            jobs,
            r,
            "admin",
            jobs::RUNNER_API,
            "2026-01-01T00:00:00Z",
        )
        .await
    }

    #[tokio::test]
    async fn a_real_run_needs_the_hash_and_the_typed_phrase() {
        let store = MemSources::with(source());
        let conn = FakeConn::new(inv());
        let machines = FakeStore::default();
        let jobs = MemJobs::default();
        let e = start(
            &store,
            &conn,
            &machines,
            &jobs,
            req(false, None, None, &["a"]),
        )
        .await
        .unwrap_err();
        assert!(matches!(e, SvcError::Disc(DiscError::Invalid(m)) if m.contains("plan_hash")));
        let h = hash(&store, &conn).await;
        let e = start(
            &store,
            &conn,
            &machines,
            &jobs,
            req(false, Some(h.clone()), None, &["a"]),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(e, SvcError::Confirm { expected } if expected == "migrate 1 vms from dc1")
        );
        let e = start(
            &store,
            &conn,
            &machines,
            &jobs,
            req(false, Some(h), Some("yes"), &["a"]),
        )
        .await
        .unwrap_err();
        assert!(matches!(e, SvcError::Confirm { .. }));
        assert!(machines.machines.lock().unwrap().is_empty());
        assert!(jobs.0.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn execute_is_dry_run_only_and_starting_a_job_creates_no_machine_itself() {
        let store = MemSources::with(source());
        let conn = FakeConn::new(inv());
        let machines = FakeStore::default();
        let maps = FakeMappings::default();
        let e = execute(
            &store,
            &conn,
            &machines,
            &maps,
            req(false, None, None, &["a"]),
        )
        .await
        .unwrap_err();
        assert!(matches!(e, SvcError::Disc(DiscError::Invalid(_))));
        let jobs = MemJobs::default();
        let h = hash(&store, &conn).await;
        let rec = start(
            &store,
            &conn,
            &machines,
            &jobs,
            req(false, Some(h), Some("migrate 2 vms from dc1"), &["a", "b"]),
        )
        .await
        .unwrap();
        assert_eq!(rec.state, "running");
        assert_eq!(rec.vms.len(), 2);
        assert!(machines.machines.lock().unwrap().is_empty());
        assert!(matches!(jobs.0.lock().unwrap().len(), 1), "one job record");
    }

    #[tokio::test]
    async fn a_confirmed_real_run_creates_machines_through_the_import_path() {
        let store = MemSources::with(source());
        let conn = FakeConn::new(inv());
        let machines = FakeStore::default();
        let maps = FakeMappings::default();
        let jobs = MemJobs::default();
        let h = hash(&store, &conn).await;
        let rec = start(
            &store,
            &conn,
            &machines,
            &jobs,
            req(false, Some(h), Some("migrate 2 vms from dc1"), &["a", "b"]),
        )
        .await
        .unwrap();
        let done = jobs::run(
            &jobs,
            &machines,
            &maps,
            &rec.id,
            || "now".into(),
            |_| async {},
        )
        .await
        .unwrap();
        assert_eq!(done.state, "done");
        let m = machines.machines.lock().unwrap();
        assert!(m.contains_key(&("prod".to_string(), "a".to_string())));
        let made = &m[&("prod".to_string(), "a".to_string())];
        let ann = made.metadata.annotations.as_ref().unwrap();
        assert_eq!(ann["veyron.io/import-source-hypervisor"], "vmware");
        assert_eq!(ann["veyron.io/import-source-vm"], "a");
    }

    #[tokio::test]
    async fn a_second_job_for_the_same_source_is_a_conflict() {
        let store = MemSources::with(source());
        let conn = FakeConn::new(inv());
        let machines = FakeStore::default();
        let jobs = MemJobs::default();
        let h = hash(&store, &conn).await;
        let r = || {
            req(
                false,
                Some(h.clone()),
                Some("migrate 1 vms from dc1"),
                &["a"],
            )
        };
        start(&store, &conn, &machines, &jobs, r()).await.unwrap();
        let e = start(&store, &conn, &machines, &jobs, r())
            .await
            .unwrap_err();
        assert!(matches!(e, SvcError::Disc(DiscError::Conflict(_))));
    }

    #[tokio::test]
    async fn a_changed_inventory_refuses_the_run_and_returns_the_new_plan() {
        let store = MemSources::with(source());
        let conn = FakeConn::new(inv());
        let machines = FakeStore::default();
        let jobs = MemJobs::default();
        let h = hash(&store, &conn).await;
        conn.inv.lock().unwrap().as_mut().unwrap().vms[0].cpus = 16;
        let e = start(
            &store,
            &conn,
            &machines,
            &jobs,
            req(
                false,
                Some(h.clone()),
                Some("migrate 1 vms from dc1"),
                &["a"],
            ),
        )
        .await
        .unwrap_err();
        match e {
            SvcError::Stale(p) => assert_ne!(p.plan_hash, h),
            other => panic!("{other:?}"),
        }
        assert!(machines.machines.lock().unwrap().is_empty());
        assert!(jobs.0.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_invalid_export_refuses_to_start_a_job() {
        let store = MemSources::with(source());
        let conn = FakeConn::new(inv());
        let machines = FakeStore::default();
        let jobs = MemJobs::default();
        let h = hash(&store, &conn).await;
        let mut r = req(false, Some(h), Some("migrate 1 vms from dc1"), &["a"]);
        r.exports.get_mut("a").unwrap().image_url = "ftp://x/a.qcow2".into();
        let e = start(&store, &conn, &machines, &jobs, r).await.unwrap_err();
        assert!(matches!(e, SvcError::Batch { status: 400, .. }));
        assert!(jobs.0.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn nothing_is_created_for_blocked_vms_or_vms_without_an_export() {
        let store = MemSources::with(source());
        let conn = FakeConn::new(inv());
        let machines = FakeStore::default();
        let maps = FakeMappings::default();
        let jobs = MemJobs::default();
        let h = hash(&store, &conn).await;
        let e = start(
            &store,
            &conn,
            &machines,
            &jobs,
            req(false, Some(h), Some("migrate 0 vms from dc1"), &["bad"]),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(e, SvcError::Disc(DiscError::Conflict(m)) if m.contains("nothing to migrate"))
        );
        let out = execute(&store, &conn, &machines, &maps, req(true, None, None, &[]))
            .await
            .unwrap();
        assert!(out.report.is_none() && out.importable.is_empty());
        assert_eq!(out.awaiting_export, ["a", "b"]);
    }

    #[tokio::test]
    async fn a_bad_export_is_reported_per_vm_and_never_runs() {
        let store = MemSources::with(source());
        let conn = FakeConn::new(inv());
        let machines = FakeStore::default();
        let maps = FakeMappings::default();
        let mut r = req(true, None, None, &["a"]);
        r.exports.get_mut("a").unwrap().image_url = "ftp://x/a.qcow2".into();
        let out = execute(&store, &conn, &machines, &maps, r).await.unwrap();
        let res = &out.report.unwrap().results[0];
        assert_eq!(res.status, "failed");
        assert!(machines.machines.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn register_refuses_private_targets_and_duplicates() {
        let store = MemSources::default();
        let input = |url: &str| SourceInput {
            name: "x".into(),
            kind: "proxmox".into(),
            url: url.into(),
            token_id: Some("root@pam!t".into()),
            token_secret: Some("s".into()),
            ..Default::default()
        };
        assert!(matches!(
            register(&store, input("https://192.168.1.5:8006"), "a", "t").await,
            Err(DiscError::Refused(_))
        ));
        assert!(
            register(&store, input("https://pve.example.com:8006"), "a", "t")
                .await
                .is_ok()
        );
        assert!(matches!(
            register(&store, input("https://pve.example.com:8006"), "a", "t").await,
            Err(DiscError::Conflict(_))
        ));
        assert_eq!(list(&store).await.unwrap().len(), 1);
    }
}
