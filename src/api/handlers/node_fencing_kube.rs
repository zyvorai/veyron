// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! The real [`Env`] behind node fencing (Kubernetes Nodes, Kairon Machines, one ConfigMap per
//! fenced node in the veyron-api namespace) and the worker that advances running fences, so a
//! restarted veyron-api resumes. Not verified on hardware: only the logic in `node_fencing` is
//! tested (against a fake cluster).

use std::collections::BTreeMap;

use k8s_openapi::api::core::v1::{ConfigMap, Node, PersistentVolume, PersistentVolumeClaim};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use kube::api::{Api, ListParams, Patch, PatchParams, PostParams};
use serde_json::{Value, json};

use super::failover_headroom as fo;
use super::node_fencing::{
    Env, FENCED_AT, FENCED_BY, FenceEvent, MachineFacts, NodeFacts, PRIORITY_KEY, PROTECTED_LABEL,
    Record, ReleaseError, Snapshot, StoreError,
};
use crate::kairon::{LABEL_ASSIGNED_NODE, Machine};
use crate::kube::KubeClient;

const TYPE_LABEL: &str = "veyron.io/type";
const FENCE_TYPE: &str = "node-fence";
/// Kairon's runtime-cleanup finalizer: only the dead node's kairon-node could remove it.
const RUNTIME_FINALIZER: &str = "kairon.zyvor.dev/runtime-cleanup";

pub fn cm_name(node: &str) -> String {
    let n = format!("veyron-fence-{node}");
    if n.len() <= 253 {
        n
    } else {
        use sha2::{Digest, Sha256};
        format!(
            "veyron-fence-{}",
            hex::encode(Sha256::digest(node.as_bytes()))
        )
    }
}

pub struct KubeEnv {
    kube: KubeClient,
    namespace: String,
}

impl KubeEnv {
    pub fn new(kube: KubeClient, namespace: String) -> Self {
        KubeEnv { kube, namespace }
    }

    fn cms(&self) -> Api<ConfigMap> {
        Api::namespaced(self.kube.client(), &self.namespace)
    }
}

fn store_err(e: kube::Error) -> StoreError {
    match e {
        kube::Error::Api(ref r) if r.code == 404 => StoreError::NotFound(r.message.clone()),
        kube::Error::Api(ref r) if r.code == 409 => StoreError::Conflict(r.message.clone()),
        other => StoreError::Other(other.to_string()),
    }
}

fn parse(cm: &ConfigMap) -> Option<Record> {
    let raw = cm.data.as_ref()?.get("record")?;
    let mut r: Record = serde_json::from_str(raw).ok()?;
    r.version = cm.metadata.resource_version.clone();
    Some(r)
}

pub fn node_facts(n: &Node) -> NodeFacts {
    let ready = n
        .status
        .as_ref()
        .and_then(|s| s.conditions.as_ref())
        .and_then(|c| c.iter().find(|c| c.type_ == "Ready"));
    let ann = n.metadata.annotations.as_ref();
    let get = |k: &str| {
        ann.and_then(|a| a.get(k))
            .cloned()
            .filter(|v| !v.is_empty())
    };
    NodeFacts {
        name: n.metadata.name.clone().unwrap_or_default(),
        uid: n.metadata.uid.clone().unwrap_or_default(),
        ready_status: ready.map(|c| c.status.clone()).unwrap_or_default(),
        ready_reason: ready.and_then(|c| c.reason.clone()),
        ready_since: ready.and_then(|c| c.last_transition_time.as_ref().map(|t| t.0)),
        fenced_at: get(FENCED_AT),
        fenced_by: get(FENCED_BY),
    }
}

pub fn machine_facts(m: &Machine) -> MachineFacts {
    let ann = m.metadata.annotations.as_ref();
    let labels = m.metadata.labels.as_ref();
    MachineFacts {
        namespace: m.namespace().to_string(),
        name: m.name().to_string(),
        uid: m.metadata.uid.clone().unwrap_or_default(),
        phase: m.phase().to_string(),
        node: m.node().unwrap_or("").to_string(),
        // The annotation wins over the label.
        priority_raw: ann
            .and_then(|a| a.get(PRIORITY_KEY))
            .or_else(|| labels.and_then(|l| l.get(PRIORITY_KEY)))
            .cloned(),
        protected: labels
            .and_then(|l| l.get(PROTECTED_LABEL))
            .is_some_and(|v| v.eq_ignore_ascii_case("true")),
        unreachable: m
            .condition("NodeUnreachable")
            .is_some_and(|c| c.status == "True"),
        deleting: m.metadata.deletion_timestamp.is_some(),
    }
}

impl Env for KubeEnv {
    async fn snapshot(&self) -> Result<Snapshot, String> {
        let c = self.kube.client();
        let lp = ListParams::default();
        let err = |what: &str, e: kube::Error| format!("could not list {what}: {e}");
        let nodes = Api::<Node>::all(c.clone())
            .list(&lp)
            .await
            .map_err(|e| err("nodes", e))?
            .items;
        let machines = Api::<Machine>::all(c.clone())
            .list(&lp)
            .await
            .map_err(|e| err("Machines", e))?
            .items;
        let pvcs = Api::<PersistentVolumeClaim>::all(c.clone()).list(&lp).await;
        let pvs = Api::<PersistentVolume>::all(c).list(&lp).await;
        let (local, unknown, storage_note) = match (pvcs, pvs) {
            (Ok(c), Ok(p)) => {
                let (l, u) = fo::local_claims(&c.items, &p.items);
                (l, u, None)
            }
            _ => (
                fo::LocalClaims::new(),
                Vec::new(),
                Some("Storage locality is unknown: PersistentVolumes or claims could not be read, so local volumes were not checked.".to_string()),
            ),
        };
        Ok(Snapshot {
            nodes: nodes.iter().map(fo::node_in).collect(),
            node_facts: nodes.iter().map(node_facts).collect(),
            vms: machines
                .iter()
                .map(|m| fo::vm_in(m, &local, &unknown))
                .collect(),
            facts: machines.iter().map(machine_facts).collect(),
            storage_note,
        })
    }

    async fn cordon(&self, node: &str, cordon: bool) -> Result<(), String> {
        self.kube
            .set_node_schedulable(node, !cordon)
            .await
            .map_err(|e| format!("{e:#}"))
    }

    async fn set_mark(&self, node: &str, mark: Option<(&str, &str)>) -> Result<(), String> {
        let ann = match mark {
            Some((at, by)) => json!({ FENCED_AT: at, FENCED_BY: by }),
            None => json!({ FENCED_AT: null, FENCED_BY: null }),
        };
        Api::<Node>::all(self.kube.client())
            .patch(
                node,
                &PatchParams::default(),
                &Patch::Merge(&json!({ "metadata": { "annotations": ann } })),
            )
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// Kairon's fence primitive, as `kaironctl fence` applies it (internal/fencing in Kairon):
    /// clear `spec.nodeName`, the assigned-node label and the runtime-cleanup finalizer, then
    /// the runtime status, and set the `Fenced` condition. kairon-controller places it again.
    async fn release(
        &self,
        namespace: &str,
        name: &str,
        uid: &str,
        node: &str,
        message: &str,
    ) -> Result<(), ReleaseError> {
        let api = Api::<Machine>::namespaced(self.kube.client(), namespace);
        let failed = |e: kube::Error| ReleaseError::Failed(e.to_string());
        let m = match api.get_opt(name).await.map_err(failed)? {
            Some(m) => m,
            None => return Err(ReleaseError::Gone("the machine no longer exists".into())),
        };
        if !uid.is_empty() && m.metadata.uid.as_deref() != Some(uid) {
            return Err(ReleaseError::Gone(
                "the machine was recreated; it was not in the plan".into(),
            ));
        }
        if m.metadata.deletion_timestamp.is_some() {
            return Err(ReleaseError::Gone("the machine is being deleted".into()));
        }
        if m.node() != Some(node) {
            return Err(ReleaseError::Gone(format!(
                "the machine is no longer assigned to {node}"
            )));
        }
        // Kairon refuses to fence a machine that is not NodeUnreachable (its node looks Ready to
        // the controller). Hold to the same rule.
        if !m
            .condition("NodeUnreachable")
            .is_some_and(|c| c.status == "True")
        {
            return Err(ReleaseError::Waiting(
                "kairon-controller has not marked the machine NodeUnreachable=True yet".into(),
            ));
        }
        let mut meta = json!({ "labels": { LABEL_ASSIGNED_NODE: null } });
        let fins = m.metadata.finalizers.clone().unwrap_or_default();
        if fins.iter().any(|f| f == RUNTIME_FINALIZER) {
            let rest: Vec<&String> = fins.iter().filter(|f| *f != RUNTIME_FINALIZER).collect();
            meta["finalizers"] = json!(rest);
        }
        api.patch(
            name,
            &PatchParams::default(),
            &Patch::Merge(&json!({ "spec": { "nodeName": "" }, "metadata": meta })),
        )
        .await
        .map_err(failed)?;
        let mut conds: Vec<Value> = m
            .status
            .as_ref()
            .map(|s| {
                s.conditions
                    .iter()
                    .filter(|c| c.type_ != "Fenced")
                    .filter_map(|c| serde_json::to_value(c).ok())
                    .collect()
            })
            .unwrap_or_default();
        conds.push(json!({
            "type": "Fenced",
            "status": "True",
            "reason": "OperatorAttested",
            "message": message,
            "lastTransitionTime": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        }));
        let status = json!({ "status": {
            "phase": null, "nodeName": null, "runtimeID": null, "guestIP": null,
            "guestIPs": null, "network": null, "appliedVCPUs": null, "appliedMemoryMiB": null,
            "conditions": conds,
        }});
        api.patch_status(name, &PatchParams::default(), &Patch::Merge(&status))
            .await
            .map_err(failed)?;
        Ok(())
    }

    async fn get(&self, node: &str) -> Result<Option<Record>, StoreError> {
        match self
            .cms()
            .get_opt(&cm_name(node))
            .await
            .map_err(store_err)?
        {
            Some(cm) => parse(&cm)
                .map(Some)
                .ok_or_else(|| StoreError::Other(format!("fence record for {node} is unreadable"))),
            None => Ok(None),
        }
    }

    async fn list(&self) -> Result<Vec<Record>, StoreError> {
        let list = self
            .cms()
            .list(&ListParams::default().labels(&format!("{TYPE_LABEL}={FENCE_TYPE}")))
            .await
            .map_err(store_err)?;
        let mut out: Vec<Record> = list.items.iter().filter_map(parse).collect();
        out.sort_by(|a, b| b.requested_at.cmp(&a.requested_at));
        Ok(out)
    }

    async fn put(&self, rec: &Record) -> Result<(), StoreError> {
        let record = serde_json::to_string(rec).map_err(|e| StoreError::Other(e.to_string()))?;
        let cm = ConfigMap {
            metadata: ObjectMeta {
                name: Some(cm_name(&rec.node)),
                namespace: Some(self.namespace.clone()),
                labels: Some(BTreeMap::from([(
                    TYPE_LABEL.to_string(),
                    FENCE_TYPE.to_string(),
                )])),
                resource_version: rec.version.clone(),
                ..Default::default()
            },
            data: Some(BTreeMap::from([("record".to_string(), record)])),
            ..Default::default()
        };
        match rec.version {
            None => self.cms().create(&PostParams::default(), &cm).await,
            Some(_) => {
                self.cms()
                    .replace(&cm_name(&rec.node), &PostParams::default(), &cm)
                    .await
            }
        }
        .map(|_| ())
        .map_err(store_err)
    }

    /// Every event is a SOC audit event; those marked `notify` also go to the notification channels.
    async fn emit(&self, ev: FenceEvent) {
        let action = format!("node-fence-{}", ev.action);
        log::warn!("{action} by {}: {} ({})", ev.actor, ev.outcome, ev.detail);
        let severity = match ev.outcome {
            "success" => "low",
            "warning" => "medium",
            _ => "high",
        };
        let sec = crate::soc::SecurityEvent::new(
            "audit",
            severity,
            "veyron",
            format!("{action} {}: {}", ev.outcome, ev.detail),
        )
        .with_actor(ev.actor.clone())
        .with_action(action.clone())
        .with_target(format!("node/{}", ev.node))
        .with_outcome(ev.outcome.to_string());
        let client = self.kube.client();
        crate::soc::store::append_events(&client, &self.namespace, vec![sec]).await;
        if !ev.notify {
            return;
        }
        use crate::notifications::{channels, worker};
        let now = chrono::Utc::now();
        let event = channels::Event {
            id: format!("fence/{}/{}/{}", ev.node, ev.action, now.timestamp_millis()),
            name: format!("Node fencing: {}", ev.action.replace('-', " ")),
            severity: if ev.outcome == "success" {
                "warning"
            } else {
                "critical"
            }
            .into(),
            message: ev.detail.clone(),
            object_kind: "Node".into(),
            object_name: ev.node.clone(),
            namespace: String::new(),
            source: "veyron-fencing".into(),
            fired_at: now.to_rfc3339(),
        };
        let records = worker::recipients(&client, &self.namespace).await;
        worker::dispatch(
            &client,
            &self.namespace,
            &records,
            &worker::Transition::Triggered(event),
            channels::NetPolicy::from_env(),
        )
        .await;
    }
}

/// Advance running fences every few seconds. Run one veyron-api replica.
/// `VEYRON_FENCE_INTERVAL_SECS=0` turns the worker off.
pub fn spawn(kube: KubeClient, namespace: String) {
    let secs: u64 = std::env::var("VEYRON_FENCE_INTERVAL_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(5);
    if secs == 0 {
        log::info!("node fencing worker disabled (VEYRON_FENCE_INTERVAL_SECS=0)");
        return;
    }
    tokio::spawn(async move {
        let env = KubeEnv::new(kube, namespace);
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(secs));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            super::node_fencing::advance_all(&env, chrono::Utc::now()).await;
        }
    });
}
