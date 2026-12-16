// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! Kubernetes storage for autoscaler policies (one ConfigMap each) and their decision history
//! (one ConfigMap, one key per policy, newest 50 entries). Shared by the API, the CLI and the
//! worker.

use std::collections::BTreeMap;

use k8s_openapi::api::core::v1::ConfigMap;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use kube::api::{Api, DeleteParams, ListParams, Patch, PatchParams, PostParams};
use serde::{Deserialize, Serialize};

use super::{Action, Block, Decision, Inputs, Mode, Policy};
pub use crate::notifications::channel_store::StoreError;

pub const TYPE_LABEL: &str = "veyron.io/type";
pub const POLICY_TYPE: &str = "autoscaler-policy";
pub const HISTORY_CM: &str = "veyron-autoscaler-history";
pub const HISTORY_KEEP: usize = 50;

pub fn cm_name(policy: &str) -> String {
    format!("autoscale-policy-{policy}")
}

/// One recorded decision.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub at: String,
    pub policy: String,
    pub mode: Mode,
    pub action: Action,
    pub reason: String,
    pub blocked: Option<Block>,
    pub inputs: Inputs,
    /// `would-apply` (dry-run), `applied`, `failed` or `blocked`.
    pub outcome: String,
    #[serde(default)]
    pub detail: String,
}

impl HistoryEntry {
    pub fn new(d: &Decision, outcome: &str, detail: impl Into<String>) -> Self {
        HistoryEntry {
            at: d.at.clone(),
            policy: d.policy.clone(),
            mode: d.mode,
            action: d.action.clone(),
            reason: d.reason.clone(),
            blocked: d.blocked.clone(),
            inputs: d.inputs.clone(),
            outcome: outcome.to_string(),
            detail: detail.into(),
        }
    }

    /// The same situation as `other`, so recording it again would only repeat the history.
    pub fn repeats(&self, other: &HistoryEntry) -> bool {
        self.action == other.action
            && self.outcome == other.outcome
            && self.blocked.as_ref().map(|b| b.kind) == other.blocked.as_ref().map(|b| b.kind)
    }
}

fn other(e: impl std::fmt::Display) -> StoreError {
    StoreError::Other(e.to_string())
}

fn to_cm(p: &Policy, namespace: &str) -> ConfigMap {
    let data: BTreeMap<String, String> = [
        ("name".to_string(), p.name.clone()),
        (
            "policy".to_string(),
            serde_json::to_string(p).unwrap_or_else(|_| "{}".into()),
        ),
    ]
    .into_iter()
    .collect();
    ConfigMap {
        metadata: ObjectMeta {
            name: Some(cm_name(&p.name)),
            namespace: Some(namespace.to_string()),
            labels: Some(
                [(TYPE_LABEL.to_string(), POLICY_TYPE.to_string())]
                    .into_iter()
                    .collect(),
            ),
            ..Default::default()
        },
        data: Some(data),
        ..Default::default()
    }
}

pub fn from_cm(cm: &ConfigMap) -> Option<Policy> {
    serde_json::from_str(cm.data.as_ref()?.get("policy")?).ok()
}

pub async fn list(client: kube::Client, namespace: &str) -> Result<Vec<Policy>, StoreError> {
    let cms: Api<ConfigMap> = Api::namespaced(client, namespace);
    let mut out: Vec<Policy> = cms
        .list(&ListParams::default().labels(&format!("{TYPE_LABEL}={POLICY_TYPE}")))
        .await
        .map_err(|e| other(format!("could not list autoscaler policies: {e}")))?
        .items
        .iter()
        .filter_map(from_cm)
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

pub async fn get(client: kube::Client, namespace: &str, name: &str) -> Result<Policy, StoreError> {
    let cms: Api<ConfigMap> = Api::namespaced(client, namespace);
    match cms.get_opt(&cm_name(name)).await {
        Ok(Some(cm)) => from_cm(&cm).ok_or_else(|| other(format!("policy '{name}' is unreadable"))),
        Ok(None) => Err(StoreError::NotFound(format!(
            "no autoscaler policy named '{name}'"
        ))),
        Err(e) => Err(other(format!("could not read policy '{name}': {e}"))),
    }
}

/// Create a policy. Refuses a second policy on the same target: two would fight.
pub async fn create(client: kube::Client, namespace: &str, p: &Policy) -> Result<(), StoreError> {
    if let Some(dup) = list(client.clone(), namespace)
        .await?
        .into_iter()
        .find(|o| o.target == p.target && o.name != p.name)
    {
        return Err(StoreError::Conflict(format!(
            "policy '{}' already manages {}/{}; one policy per target",
            dup.name, p.target.namespace, p.target.name
        )));
    }
    let cms: Api<ConfigMap> = Api::namespaced(client, namespace);
    match cms
        .create(&PostParams::default(), &to_cm(p, namespace))
        .await
    {
        Ok(_) => Ok(()),
        Err(kube::Error::Api(a)) if a.code == 409 => Err(StoreError::Conflict(format!(
            "autoscaler policy '{}' already exists",
            p.name
        ))),
        Err(e) => Err(other(format!("could not create the policy: {e}"))),
    }
}

/// Replace a policy's settings (the target and creation time are kept by the caller).
pub async fn replace(client: kube::Client, namespace: &str, p: &Policy) -> Result<(), StoreError> {
    let cms: Api<ConfigMap> = Api::namespaced(client, namespace);
    let body = to_cm(p, namespace);
    cms.patch(
        &cm_name(&p.name),
        &PatchParams::default(),
        &Patch::Merge(serde_json::json!({ "data": body.data })),
    )
    .await
    .map(|_| ())
    .map_err(|e| match e {
        kube::Error::Api(a) if a.code == 404 => {
            StoreError::NotFound(format!("no autoscaler policy named '{}'", p.name))
        }
        e => other(format!("could not update the policy: {e}")),
    })
}

pub async fn delete(client: kube::Client, namespace: &str, name: &str) -> Result<(), StoreError> {
    let cms: Api<ConfigMap> = Api::namespaced(client.clone(), namespace);
    match cms.delete(&cm_name(name), &DeleteParams::default()).await {
        Ok(_) => {}
        Err(kube::Error::Api(a)) if a.code == 404 => {
            return Err(StoreError::NotFound(format!(
                "no autoscaler policy named '{name}'"
            )));
        }
        Err(e) => return Err(other(format!("could not delete policy '{name}': {e}"))),
    }
    // The history goes with it; failing to clear it is not worth failing the delete.
    let _ = cms
        .patch(
            HISTORY_CM,
            &PatchParams::default(),
            &Patch::Merge(serde_json::json!({ "data": { name: serde_json::Value::Null } })),
        )
        .await;
    Ok(())
}

/// Newest first; `policy` narrows to one.
pub async fn history(
    client: kube::Client,
    namespace: &str,
    policy: Option<&str>,
) -> Result<Vec<HistoryEntry>, StoreError> {
    let cms: Api<ConfigMap> = Api::namespaced(client, namespace);
    let cm = match cms.get_opt(HISTORY_CM).await {
        Ok(Some(cm)) => cm,
        Ok(None) => return Ok(vec![]),
        Err(e) => return Err(other(format!("could not read autoscaler history: {e}"))),
    };
    let mut out: Vec<HistoryEntry> = cm
        .data
        .unwrap_or_default()
        .iter()
        .filter(|(k, _)| policy.is_none_or(|p| p == k.as_str()))
        .flat_map(|(_, v)| serde_json::from_str::<Vec<HistoryEntry>>(v).unwrap_or_default())
        .collect();
    out.sort_by(|a, b| b.at.cmp(&a.at));
    Ok(out)
}

/// Add an entry to its policy's history (oldest dropped past [`HISTORY_KEEP`]).
pub async fn append_history(
    client: kube::Client,
    namespace: &str,
    entry: &HistoryEntry,
) -> Result<(), StoreError> {
    let cms: Api<ConfigMap> = Api::namespaced(client.clone(), namespace);
    let mut list = history(client, namespace, Some(&entry.policy)).await?;
    list.insert(0, entry.clone());
    list.truncate(HISTORY_KEEP);
    let json = serde_json::to_string(&list).map_err(other)?;
    let patch = serde_json::json!({ "data": { entry.policy.clone(): json } });
    match cms
        .patch(HISTORY_CM, &PatchParams::default(), &Patch::Merge(&patch))
        .await
    {
        Ok(_) => Ok(()),
        Err(kube::Error::Api(a)) if a.code == 404 => {
            let cm = ConfigMap {
                metadata: ObjectMeta {
                    name: Some(HISTORY_CM.into()),
                    namespace: Some(namespace.into()),
                    ..Default::default()
                },
                data: Some(
                    [(
                        entry.policy.clone(),
                        serde_json::to_string(&list).map_err(other)?,
                    )]
                    .into_iter()
                    .collect(),
                ),
                ..Default::default()
            };
            cms.create(&PostParams::default(), &cm)
                .await
                .map(|_| ())
                .map_err(|e| other(format!("could not write autoscaler history: {e}")))
        }
        Err(e) => Err(other(format!("could not write autoscaler history: {e}"))),
    }
}

/// When the autoscaler last changed this policy's target.
pub fn last_applied(entries: &[HistoryEntry]) -> Option<chrono::DateTime<chrono::Utc>> {
    entries
        .iter()
        .filter(|e| e.outcome == "applied")
        .filter_map(|e| chrono::DateTime::parse_from_rfc3339(&e.at).ok())
        .map(|t| t.with_timezone(&chrono::Utc))
        .max()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::autoscaler::{BlockKind, Target, TargetKind};

    fn policy() -> Policy {
        serde_json::from_value(serde_json::json!({
            "name": "web",
            "target": {"kind": "MachineSet", "namespace": "d", "name": "web"},
            "min_replicas": 1, "max_replicas": 3,
            "cpu": {"up_above": 70.0, "down_below": 20.0}
        }))
        .unwrap()
    }

    #[test]
    fn a_policy_round_trips_through_its_configmap_with_defaults() {
        let p = policy();
        assert_eq!(p.mode, Mode::DryRun, "dry-run is the default");
        assert_eq!((p.cooldown_secs, p.max_step, p.window_hours), (300, 1, 1));
        let cm = to_cm(&p, "veyron-system");
        assert_eq!(cm.metadata.name.as_deref(), Some("autoscale-policy-web"));
        assert_eq!(from_cm(&cm).unwrap(), p);
        assert_eq!(
            p.target,
            Target {
                kind: TargetKind::MachineSet,
                namespace: "d".into(),
                name: "web".into()
            }
        );
    }

    #[test]
    fn history_repeats_and_last_applied() {
        let d = Decision {
            policy: "web".into(),
            mode: Mode::Enforce,
            at: "2026-12-16T10:00:00+00:00".into(),
            action: Action::Scale { from: 1, to: 2 },
            reason: "x".into(),
            blocked: None,
            inputs: Inputs {
                current_replicas: Some(1),
                current_cpus: None,
                current_memory: None,
                utilisation: None,
                cpu_thresholds: None,
                memory_thresholds: None,
                effective_min: None,
                effective_max: None,
                active_windows: vec![],
                last_action_at: None,
                cooldown_remaining_secs: 0,
            },
        };
        let a = HistoryEntry::new(&d, "applied", "ok");
        let mut later = HistoryEntry::new(&d, "applied", "ok");
        later.at = "2026-12-16T11:00:00+00:00".into();
        later.reason = "different numbers".into();
        assert!(a.repeats(&later));
        assert!(!a.repeats(&HistoryEntry::new(&d, "failed", "no")));
        let mut b = HistoryEntry::new(&d, "blocked", "");
        b.blocked = Some(Block {
            kind: BlockKind::NoMetrics,
            message: "m".into(),
        });
        assert!(!a.repeats(&b));
        assert_eq!(
            last_applied(&[a, later, b]).unwrap().to_rfc3339(),
            "2026-12-16T11:00:00+00:00"
        );
    }
}
