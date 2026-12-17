// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! Compliance frameworks beyond CIS (PCI DSS, HIPAA, SOC 2). The controls, checks, scoring and
//! waivers live in [`crate::compliance_fw`]; this file reads the cluster into
//! [`crate::compliance_fw::facts::Facts`] and serves it.
//!
//! * `GET /compliance/frameworks`, `GET /compliance/frameworks/:id`: the controls (automated or manual)
//! * `POST /compliance/runs {framework}`: run now, store it, return it (Write)
//! * `GET /compliance/runs?framework=&limit=`, `GET /compliance/runs/:id?format=json|csv`: history and export
//! * `GET/POST /compliance/waivers`, `DELETE /compliance/waivers/:id`: per-control waivers (POST and DELETE are Admin)
//!
//! A technical-controls check, not an audit or a certification; every response says so. Not verified
//! against a real PCI, HIPAA or SOC 2 assessment: the mapping from requirement to check is Veyron's.

use chrono::Utc;
use k8s_openapi::api::core::v1::{ConfigMap, PersistentVolumeClaim};
use k8s_openapi::api::networking::v1::{Ingress, NetworkPolicy};
use k8s_openapi::api::rbac::v1::{ClusterRole, ClusterRoleBinding};
use k8s_openapi::api::storage::v1::StorageClass;
use kube::api::{Api, ListParams, ObjectMeta, PostParams};
use std::collections::{BTreeMap, BTreeSet};

use crate::compliance_fw::catalog::{self, FrameworkDef};
use crate::compliance_fw::checks::{
    declares_encryption, rule_is_wildcard, secret_findings_in_text,
};
use crate::compliance_fw::facts::*;
use crate::compliance_fw::store::{self, Backend, StoreError};
use crate::compliance_fw::{Run, evaluate};
use crate::kube::KubeClient;

/// Kubernetes ConfigMaps and the SOC event log, as the store's [`Backend`].
pub struct ClusterBackend {
    client: kube::Client,
    ns: String,
}

impl ClusterBackend {
    pub fn new(kube: &KubeClient, ns: &str) -> Self {
        Self {
            client: kube.client(),
            ns: ns.to_string(),
        }
    }
}

impl Backend for ClusterBackend {
    async fn get(&self, name: &str, key: &str) -> Result<Option<String>, String> {
        let api: Api<ConfigMap> = Api::namespaced(self.client.clone(), &self.ns);
        let cm = api.get_opt(name).await.map_err(|e| e.to_string())?;
        Ok(cm.and_then(|c| c.data).and_then(|mut d| d.remove(key)))
    }

    async fn put(&self, name: &str, label: &str, key: &str, value: &str) -> Result<(), String> {
        let api: Api<ConfigMap> = Api::namespaced(self.client.clone(), &self.ns);
        match api.get_opt(name).await.map_err(|e| e.to_string())? {
            Some(mut cm) => {
                cm.data
                    .get_or_insert_with(BTreeMap::new)
                    .insert(key.to_string(), value.to_string());
                api.replace(name, &PostParams::default(), &cm)
                    .await
                    .map_err(|e| e.to_string())?;
            }
            None => {
                let cm = ConfigMap {
                    metadata: ObjectMeta {
                        name: Some(name.to_string()),
                        namespace: Some(self.ns.clone()),
                        labels: Some(BTreeMap::from([(
                            store::TYPE_LABEL.to_string(),
                            label.to_string(),
                        )])),
                        ..Default::default()
                    },
                    data: Some(BTreeMap::from([(key.to_string(), value.to_string())])),
                    ..Default::default()
                };
                api.create(&PostParams::default(), &cm)
                    .await
                    .map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    async fn audit(&self, actor: &str, action: &str, outcome: &str, detail: String) {
        log::warn!("{action} by {actor}: {outcome} ({detail})");
        let ev = crate::soc::SecurityEvent::new(
            "audit",
            "low",
            "veyron",
            format!("{action} {outcome}: {detail}"),
        )
        .with_actor(actor.to_string())
        .with_action(action.to_string())
        .with_outcome(outcome.to_string());
        crate::soc::store::append_events(&self.client, &self.ns, vec![ev]).await;
    }
}

// ------------------------------------------------------------------ reading the cluster

fn s<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

/// A Machine as the checks see it. Pure, so it is tested with built Machines.
pub fn machine_fact(m: &crate::kairon::Machine) -> MachineFact {
    use crate::kairon::egress::EgressMode;
    let spec = &m.spec;
    let img = &spec.image;
    let has_image = img.digest.is_some()
        || img.catalog_name.is_some()
        || img.image_ref.is_some()
        || img.path.is_some()
        || img.source.is_some();
    let claims: Vec<String> = spec
        .volumes
        .iter()
        .map(|v| v.claim_name.clone())
        .chain(spec.disks.iter().map(|d| d.claim_name.clone()))
        .filter(|c| !c.is_empty())
        .collect();
    let user_mode = spec
        .network
        .as_ref()
        .and_then(|n| n.mode.as_deref())
        .map(|mode| mode.eq_ignore_ascii_case("user"))
        .unwrap_or(true);
    let egress_open = user_mode.then(|| {
        spec.network
            .as_ref()
            .and_then(|n| n.egress.as_ref())
            .is_some_and(|e| e.mode == EgressMode::Open)
    });

    let mut findings = Vec::new();
    if let Some(ci) = &spec.cloud_init {
        for f in &ci.write_files {
            findings.extend(secret_findings_in_text(
                &format!("cloudInit file {}", f.path),
                &f.content,
            ));
        }
        for (i, c) in ci.run_cmd.iter().enumerate() {
            findings.extend(secret_findings_in_text(
                &format!("cloudInit runCmd[{i}]"),
                c,
            ));
        }
    }
    if let Some(oci) = spec.sandbox.as_ref().and_then(|s| s.oci.as_ref()) {
        for e in &oci.env {
            findings.extend(secret_findings_in_text("container env", e));
        }
    }

    MachineFact {
        namespace: m.metadata.namespace.clone().unwrap_or_default(),
        name: m.metadata.name.clone().unwrap_or_default(),
        image_evaluable: !img.blank && spec.sandbox.is_none() && has_image,
        image_digest: img.digest.as_deref().is_some_and(|d| !d.is_empty()),
        image_insecure_tls: img
            .source
            .as_ref()
            .is_some_and(|s| s.insecure_skip_tls_verify),
        claims,
        egress_open,
        secret_findings: findings,
    }
}

fn subject(s: &k8s_openapi::api::rbac::v1::Subject) -> Subject {
    Subject {
        kind: s.kind.clone(),
        name: s.name.clone(),
        namespace: s.namespace.clone().filter(|n| !n.is_empty()),
    }
}

async fn audit_fact(client: &kube::Client, ns: &str) -> Result<AuditFact, String> {
    let events = match crate::soc::store::try_load_events(client, ns).await {
        Ok(e) => e,
        Err(kube::Error::Api(ref e)) if e.code == 404 => vec![],
        Err(e) => return Err(s(e)),
    };
    let report = crate::soc::chain::verify(&events);
    let times: Vec<chrono::DateTime<Utc>> = events
        .iter()
        .filter_map(|e| chrono::DateTime::parse_from_rfc3339(&e.timestamp).ok())
        .map(|t| t.with_timezone(&Utc))
        .collect();
    Ok(AuditFact {
        total: report.total,
        chained: report.chained,
        unchained: report.unchained,
        chain_ok: report.ok,
        chain_break: report
            .first_break
            .map(|b| format!("event {} ({}): {}", b.index, b.event_id, b.reason)),
        oldest: times.iter().min().copied(),
        newest: times.iter().max().copied(),
        max_stored: crate::soc::store::MAX_STORED_EVENTS,
        exports: crate::soc::export::export_status_all()
            .into_iter()
            .map(|e| ExportFact {
                backend: e.backend,
                configured: e.configured,
                last_push_ok: e.last_push_ok,
                last_error: e.last_error,
            })
            .collect(),
    })
}

async fn key_facts(kube: &KubeClient, ns: &str) -> Result<Vec<KeyFact>, String> {
    use crate::api::key_store::{KeyStore, Pepper};
    use crate::kube::api_key_store::KubeKeyBackend;
    let home = kube.home_or_self().await;
    let store = KeyStore::new(KubeKeyBackend::new(&home, ns), Pepper::from_env());
    let now = Utc::now();
    store
        .list(true, now)
        .await
        .map(|keys| {
            keys.into_iter()
                .map(|k| KeyFact {
                    name: k.name,
                    role: k.role,
                    status: k.status,
                    created_at: Some(k.created_at),
                    expires_at: k.expires_at,
                })
                .collect()
        })
        .map_err(s)
}

/// Read everything the checks need. A source that fails becomes an `Err` in the facts.
pub async fn gather(kube: &KubeClient, ns: &str) -> Facts {
    let client = kube.client();
    let now = Utc::now();
    let lp = ListParams::default();

    let machines_raw = kube.list_machines_strict("all").await.map_err(s);
    let machines = machines_raw.map(|l| l.iter().map(machine_fact).collect::<Vec<_>>());

    let pvcs = Api::<PersistentVolumeClaim>::all(client.clone())
        .list(&lp)
        .await
        .map(|l| {
            l.items
                .into_iter()
                .map(|p| PvcFact {
                    namespace: p.metadata.namespace.unwrap_or_default(),
                    name: p.metadata.name.unwrap_or_default(),
                    storage_class: p.spec.and_then(|sp| sp.storage_class_name),
                })
                .collect()
        })
        .map_err(s);

    let storage_classes = Api::<StorageClass>::all(client.clone())
        .list(&lp)
        .await
        .map(|l| {
            l.items
                .into_iter()
                .map(|c| StorageClassFact {
                    is_default: c
                        .metadata
                        .annotations
                        .as_ref()
                        .and_then(|a| a.get("storageclass.kubernetes.io/is-default-class"))
                        .is_some_and(|v| v == "true"),
                    declares_encryption: declares_encryption(&c.parameters.unwrap_or_default()),
                    provisioner: c.provisioner,
                    name: c.metadata.name.unwrap_or_default(),
                })
                .collect()
        })
        .map_err(s);

    let cluster_role_bindings = Api::<ClusterRoleBinding>::all(client.clone())
        .list(&lp)
        .await
        .map(|l| {
            l.items
                .into_iter()
                .map(|b| BindingFact {
                    name: b.metadata.name.unwrap_or_default(),
                    role: b.role_ref.name,
                    subjects: b.subjects.unwrap_or_default().iter().map(subject).collect(),
                })
                .collect()
        })
        .map_err(s);

    let cluster_roles = Api::<ClusterRole>::all(client.clone())
        .list(&lp)
        .await
        .map(|l| {
            l.items
                .into_iter()
                .map(|r| RoleFact {
                    wildcard: r.rules.unwrap_or_default().iter().any(|rule| {
                        rule_is_wildcard(
                            rule.api_groups.as_deref().unwrap_or_default(),
                            rule.resources.as_deref().unwrap_or_default(),
                            &rule.verbs,
                        )
                    }),
                    name: r.metadata.name.unwrap_or_default(),
                })
                .collect()
        })
        .map_err(s);

    let netpol_namespaces = Api::<NetworkPolicy>::all(client.clone())
        .list(&lp)
        .await
        .map(|l| {
            l.items
                .into_iter()
                .filter_map(|p| p.metadata.namespace)
                .collect::<BTreeSet<_>>()
        })
        .map_err(s);

    let ingresses = Api::<Ingress>::all(client.clone())
        .list(&lp)
        .await
        .map(|l| {
            l.items
                .into_iter()
                .map(|i| IngressFact {
                    namespace: i.metadata.namespace.unwrap_or_default(),
                    name: i.metadata.name.unwrap_or_default(),
                    has_tls: i.spec.and_then(|sp| sp.tls).is_some_and(|t| !t.is_empty()),
                })
                .collect()
        })
        .map_err(s);

    let backups = match crate::api::kairon_ops::list_backups(kube, "all").await {
        Ok(list) => Ok(list.iter().filter_map(backup_fact).collect()),
        Err(e) => Err(format!("{e:#}")),
    };

    Facts {
        now,
        machines,
        pvcs,
        storage_classes,
        cluster_role_bindings,
        cluster_roles,
        netpol_namespaces,
        ingresses,
        audit: audit_fact(&client, ns).await,
        oidc_configured: crate::api::oidc::oidc_configured(),
        api_keys: key_facts(kube, ns).await,
        backups,
    }
}

fn backup_fact(v: &serde_json::Value) -> Option<BackupFact> {
    let status = v.get("status")?.as_str()?.to_ascii_lowercase();
    let time = |k: &str| {
        v.get(k)
            .and_then(|t| t.as_str())
            .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
            .map(|t| t.with_timezone(&Utc))
    };
    Some(BackupFact {
        namespace: v.get("namespace")?.as_str()?.to_string(),
        machine: v.get("vm_name")?.as_str()?.to_string(),
        succeeded: matches!(
            status.as_str(),
            "succeeded" | "completed" | "complete" | "ready"
        ),
        at: time("completed_at").or_else(|| time("created_at")),
    })
}

/// Read the cluster, evaluate, store the run and return it.
pub async fn run_framework(
    kube: &KubeClient,
    ns: &str,
    fw: &FrameworkDef,
    actor: &str,
) -> Result<Run, StoreError> {
    let backend = ClusterBackend::new(kube, ns);
    let facts = gather(kube, ns).await;
    let waivers = store::load_waivers(&backend).await?;
    let run = evaluate(fw, &facts, &waivers, actor, "all namespaces");
    store::record_run(&backend, &run).await?;
    Ok(run)
}

pub use http::router;

mod http {
    use super::*;
    use crate::api::auth_context::AuthContext;
    use crate::api::http_server::web::SharedState;
    use crate::compliance_fw::{WaiverInput, to_csv};
    use axum::{
        Extension, Json, Router,
        extract::{Path, Query, State},
        http::{StatusCode, header},
        response::{IntoResponse, Response},
        routing::{delete, get},
    };
    use serde::Deserialize;
    use serde_json::{Value, json};

    pub fn router(state: SharedState) -> Router {
        Router::new()
            .route("/compliance/frameworks", get(frameworks))
            .route("/compliance/frameworks/:id", get(framework_detail))
            .route("/compliance/runs", get(list_runs).post(start_run))
            .route("/compliance/runs/:id", get(show_run))
            .route("/compliance/waivers", get(list_waivers).post(create_waiver))
            .route("/compliance/waivers/:id", delete(revoke_waiver))
            .with_state(state)
    }

    fn reply(e: StoreError) -> Response {
        let code = match &e {
            StoreError::BadRequest(_) => StatusCode::BAD_REQUEST,
            StoreError::NotFound(_) => StatusCode::NOT_FOUND,
            StoreError::Cluster(_) => StatusCode::BAD_GATEWAY,
        };
        (code, Json(json!({ "error": e.to_string() }))).into_response()
    }

    fn bad_framework(id: &str) -> Response {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": format!(
                "framework '{id}' is not implemented; supported: {}", catalog::SUPPORTED
            ) })),
        )
            .into_response()
    }

    async fn ctx(state: &SharedState) -> (KubeClient, String) {
        let s = state.read().await;
        (s.kube_client.clone(), s.namespace.clone())
    }

    fn actor(auth: Option<Extension<AuthContext>>) -> String {
        auth.map(|a| a.0.subject)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "unknown".into())
    }

    fn definition(f: &FrameworkDef, with_controls: bool) -> Value {
        let automated = f.controls.iter().filter(|c| !c.checks.is_empty()).count();
        let mut v = json!({
            "id": f.id,
            "title": f.title,
            "version": f.version,
            "notice": crate::compliance_fw::NOTICE,
            "automatedControls": automated,
            "manualControls": f.controls.len() - automated,
        });
        if with_controls {
            v["controls"] = f
                .controls
                .iter()
                .map(|c| {
                    json!({
                        "id": c.id,
                        "title": c.title,
                        "automated": !c.checks.is_empty(),
                        "checks": c.checks.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
                        "guidance": c.guidance,
                    })
                })
                .collect();
        }
        v
    }

    async fn frameworks(State(state): State<SharedState>) -> Response {
        let (kube, ns) = ctx(&state).await;
        let backend = ClusterBackend::new(&kube, &ns);
        let mut out = Vec::new();
        for f in catalog::FRAMEWORKS {
            let mut d = definition(f, false);
            d["latest"] = match store::list_headers(&backend, f.id, 1).await {
                Ok(h) => json!(h.first()),
                Err(e) => json!({ "error": e.to_string() }),
            };
            out.push(d);
        }
        Json(json!({ "notice": crate::compliance_fw::NOTICE, "frameworks": out })).into_response()
    }

    async fn framework_detail(Path(id): Path<String>) -> Response {
        match catalog::framework(&id) {
            Some(f) => Json(definition(f, true)).into_response(),
            None => bad_framework(&id),
        }
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct RunBody {
        #[serde(default)]
        framework: String,
    }

    async fn start_run(
        State(state): State<SharedState>,
        auth: Option<Extension<AuthContext>>,
        Json(body): Json<RunBody>,
    ) -> Response {
        let Some(fw) = catalog::framework(&body.framework) else {
            return bad_framework(&body.framework);
        };
        let (kube, ns) = ctx(&state).await;
        match run_framework(&kube, &ns, fw, &actor(auth)).await {
            Ok(run) => (StatusCode::CREATED, Json(run)).into_response(),
            Err(e) => reply(e),
        }
    }

    #[derive(Deserialize)]
    struct ListQuery {
        framework: Option<String>,
        limit: Option<usize>,
    }

    async fn list_runs(State(state): State<SharedState>, Query(q): Query<ListQuery>) -> Response {
        let (kube, ns) = ctx(&state).await;
        let backend = ClusterBackend::new(&kube, &ns);
        let limit = q.limit.unwrap_or(store::MAX_RUNS);
        let ids: Vec<&str> = match q.framework.as_deref() {
            Some(id) => match catalog::framework(id) {
                Some(f) => vec![f.id],
                None => return bad_framework(id),
            },
            None => catalog::FRAMEWORKS.iter().map(|f| f.id).collect(),
        };
        let mut runs = Vec::new();
        for id in ids {
            match store::list_headers(&backend, id, limit).await {
                Ok(h) => runs.extend(h),
                Err(e) => return reply(e),
            }
        }
        runs.sort_by_key(|r| std::cmp::Reverse(r.started_at));
        runs.truncate(limit.clamp(1, store::MAX_RUNS * 3));
        Json(json!({
            "notice": crate::compliance_fw::NOTICE,
            "keeps": format!("the newest {} runs per framework", store::MAX_RUNS),
            "runs": runs,
        }))
        .into_response()
    }

    #[derive(Deserialize)]
    struct FormatQuery {
        format: Option<String>,
    }

    async fn show_run(
        State(state): State<SharedState>,
        Path(id): Path<String>,
        Query(q): Query<FormatQuery>,
    ) -> Response {
        let Some(fw) = store::framework_of_run(&id) else {
            return reply(StoreError::NotFound(format!("No run '{id}'")));
        };
        let (kube, ns) = ctx(&state).await;
        let run = match store::get_run(&ClusterBackend::new(&kube, &ns), fw, &id).await {
            Ok(r) => r,
            Err(e) => return reply(e),
        };
        match q.format.as_deref().unwrap_or("json") {
            "json" => Json(run).into_response(),
            "csv" => (
                [
                    (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_string()),
                    (
                        header::CONTENT_DISPOSITION,
                        format!("attachment; filename=\"{}.csv\"", run.id),
                    ),
                ],
                to_csv(&run),
            )
                .into_response(),
            other => (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": format!("unknown format '{other}': use json or csv") })),
            )
                .into_response(),
        }
    }

    #[derive(Deserialize)]
    struct WaiverQuery {
        framework: Option<String>,
    }

    async fn list_waivers(
        State(state): State<SharedState>,
        Query(q): Query<WaiverQuery>,
    ) -> Response {
        let (kube, ns) = ctx(&state).await;
        let now = Utc::now();
        match store::load_waivers(&ClusterBackend::new(&kube, &ns)).await {
            Ok(all) => {
                let fw = q
                    .framework
                    .as_deref()
                    .and_then(catalog::framework)
                    .map(|f| f.id);
                let rows: Vec<Value> = all
                    .iter()
                    .filter(|w| q.framework.is_none() || Some(w.framework.as_str()) == fw)
                    .map(|w| {
                        let mut v = json!(w);
                        v["active"] = json!(w.active(now));
                        v
                    })
                    .collect();
                Json(json!({ "waivers": rows })).into_response()
            }
            Err(e) => reply(e),
        }
    }

    async fn create_waiver(
        State(state): State<SharedState>,
        auth: Option<Extension<AuthContext>>,
        Json(input): Json<WaiverInput>,
    ) -> Response {
        let (kube, ns) = ctx(&state).await;
        match store::add_waiver(
            &ClusterBackend::new(&kube, &ns),
            &input,
            &actor(auth),
            Utc::now(),
        )
        .await
        {
            Ok(w) => (StatusCode::CREATED, Json(json!({ "waiver": w }))).into_response(),
            Err(e) => reply(e),
        }
    }

    async fn revoke_waiver(
        State(state): State<SharedState>,
        auth: Option<Extension<AuthContext>>,
        Path(id): Path<String>,
    ) -> Response {
        let (kube, ns) = ctx(&state).await;
        match store::revoke_waiver(
            &ClusterBackend::new(&kube, &ns),
            &id,
            &actor(auth),
            Utc::now(),
        )
        .await
        {
            Ok(w) => Json(json!({ "revoked": w })).into_response(),
            Err(e) => reply(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kairon::egress::{EgressMode, EgressPolicy};
    use crate::kairon::{
        CloudInitFile, CloudInitSpec, Machine, MachineDisk, MachineImage, MachineSpec,
        MachineVolume, NetworkSpec,
    };

    fn machine(name: &str, spec: MachineSpec) -> Machine {
        let mut m = Machine::new(name, spec);
        m.metadata.namespace = Some("prod".into());
        m
    }

    #[test]
    fn machine_fact_reads_image_claims_egress_and_secrets() {
        let spec = MachineSpec {
            image: MachineImage {
                digest: Some("sha256:abc".into()),
                catalog_name: Some("ubuntu".into()),
                ..Default::default()
            },
            volumes: vec![MachineVolume {
                name: "root".into(),
                claim_name: "web-root".into(),
                ..Default::default()
            }],
            disks: vec![MachineDisk {
                name: "data".into(),
                claim_name: "web-data".into(),
                ..Default::default()
            }],
            network: Some(NetworkSpec {
                egress: Some(EgressPolicy {
                    mode: EgressMode::Open,
                    rules: vec![],
                }),
                ..Default::default()
            }),
            cloud_init: Some(CloudInitSpec {
                write_files: vec![CloudInitFile {
                    path: "/etc/app.env".into(),
                    content: "DB_PASSWORD=hunter2hunter2\n".into(),
                    permissions: None,
                }],
                run_cmd: vec!["echo hello".into()],
                ..Default::default()
            }),
            ..Default::default()
        };
        let f = machine_fact(&machine("web", spec));
        assert_eq!(f.key(), "prod/web");
        assert!(f.image_evaluable && f.image_digest && !f.image_insecure_tls);
        assert_eq!(
            f.claims,
            vec!["web-root".to_string(), "web-data".to_string()]
        );
        assert_eq!(f.egress_open, Some(true));
        assert_eq!(f.secret_findings.len(), 1);
        assert!(f.secret_findings[0].contains("/etc/app.env"));
        assert!(!f.secret_findings[0].contains("hunter2"));
    }

    #[test]
    fn bridged_machines_are_not_governed_by_the_outbound_policy_and_blank_disks_are_not_judged() {
        let spec = MachineSpec {
            image: MachineImage {
                blank: true,
                ..Default::default()
            },
            network: Some(NetworkSpec {
                mode: Some("tap".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let f = machine_fact(&machine("b", spec));
        assert_eq!(f.egress_open, None);
        assert!(!f.image_evaluable);
        // No network section at all is a user-mode guest with the default (not open) policy.
        let f = machine_fact(&machine("d", MachineSpec::default()));
        assert_eq!(f.egress_open, Some(false));
        assert!(!f.image_evaluable, "no image set means nothing to judge");
    }

    #[test]
    fn backup_rows_need_a_status_a_machine_and_a_time_to_count() {
        let v = serde_json::json!({
            "status": "Completed", "namespace": "prod", "vm_name": "web",
            "created_at": "2026-12-17T10:00:00Z"
        });
        let b = backup_fact(&v).unwrap();
        assert!(b.succeeded);
        assert!(b.at.is_some());
        let failed = serde_json::json!({"status": "Failed", "namespace": "p", "vm_name": "w"});
        let b = backup_fact(&failed).unwrap();
        assert!(!b.succeeded && b.at.is_none());
        assert!(backup_fact(&serde_json::json!({"status": "Ready"})).is_none());
    }
}
