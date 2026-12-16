// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! The real [`Cluster`] (Kairon Machines, `MachineMigration`s, nodes) and [`BatchStore`]
//! (one ConfigMap per batch in the veyron-api namespace) behind batch migration, plus the worker
//! that advances running batches. Because the record lives in the cluster, a restarted
//! veyron-api picks the batch up where it was.
//!
//! Not verified on hardware: only the pure logic in `fleet` is tested (against a fake cluster).

use std::collections::BTreeMap;

use k8s_openapi::api::core::v1::{ConfigMap, Node};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use kube::api::{Api, ListParams, PostParams};

use super::fleet::{Batch, BatchStore, Cluster, MachineInfo, MigInfo, Snapshot, StoreError};
use crate::api::vm_backend::{MigrateRequest, MigrationBlocked, VmBackend};
use crate::kairon::maintenance::NodeCap;
use crate::kairon::{Machine, MachineMigration, parse_quantity_bytes};

const TYPE_LABEL: &str = "veyron.io/type";
const BATCH_TYPE: &str = "migration-batch";
const MAINTENANCE_ANNOTATION: &str = "veyron.io/maintenance";

pub fn cm_name(id: &str) -> String {
    format!("veyron-migbatch-{id}")
}

pub struct KubeCluster(pub crate::kube::KubeClient);

fn node_of(m: &Machine) -> Option<&str> {
    m.status
        .as_ref()
        .and_then(|s| s.node_name.as_deref())
        .filter(|n| !n.is_empty())
}

fn mem_mib(m: &Machine) -> u64 {
    m.memory_bytes() / (1024 * 1024)
}

fn target_of(m: &MachineMigration) -> Option<&str> {
    m.status
        .as_ref()
        .and_then(|s| s.target_node.as_deref())
        .or(m.spec.target_node.as_deref())
        .filter(|n| !n.is_empty())
}

impl Cluster for KubeCluster {
    async fn snapshot(&self) -> Result<Snapshot, String> {
        let c = self.0.client();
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
        let migs = Api::<MachineMigration>::all(c)
            .list(&lp)
            .await
            .map_err(|e| err("MachineMigrations", e))?
            .items;
        let active: Vec<&MachineMigration> = migs
            .iter()
            .filter(|m| {
                crate::kairon::maintenance::migration_outcome(
                    m.status.as_ref().and_then(|s| s.phase.as_deref()),
                ) == crate::kairon::maintenance::MigrationOutcome::Active
            })
            .collect();
        let is_up = |m: &Machine| m.is_running() || matches!(m.phase(), "Paused" | "Migrating");
        let caps = nodes
            .iter()
            .map(|n| {
                let name = n.metadata.name.clone().unwrap_or_default();
                let used = machines
                    .iter()
                    .filter(|m| node_of(m) == Some(name.as_str()) && is_up(m))
                    .map(mem_mib)
                    .sum();
                let reserved = active
                    .iter()
                    .filter(|mig| target_of(mig) == Some(name.as_str()))
                    .filter_map(|mig| {
                        machines.iter().find(|m| {
                            m.name() == mig.spec.machine_name
                                && Some(m.namespace()) == mig.metadata.namespace.as_deref()
                        })
                    })
                    .map(mem_mib)
                    .sum();
                let status = n.status.as_ref();
                NodeCap {
                    schedulable: !n
                        .spec
                        .as_ref()
                        .and_then(|s| s.unschedulable)
                        .unwrap_or(false),
                    ready: status.and_then(|s| s.conditions.as_ref()).is_some_and(|c| {
                        c.iter().any(|c| c.type_ == "Ready" && c.status == "True")
                    }),
                    in_maintenance: n
                        .metadata
                        .annotations
                        .as_ref()
                        .is_some_and(|a| a.contains_key(MAINTENANCE_ANNOTATION)),
                    mem_allocatable_mib: status
                        .and_then(|s| s.allocatable.as_ref())
                        .and_then(|a| a.get("memory"))
                        .and_then(|q| parse_quantity_bytes(&q.0))
                        .unwrap_or(0)
                        / (1024 * 1024),
                    mem_used_mib: used,
                    mem_reserved_mib: reserved,
                    name,
                }
            })
            .collect();
        Ok(Snapshot {
            machines: machines
                .iter()
                .map(|m| MachineInfo {
                    namespace: m.namespace().to_string(),
                    name: m.name().to_string(),
                    labels: m.metadata.labels.clone().unwrap_or_default(),
                    node: node_of(m).map(String::from),
                    memory_mib: mem_mib(m),
                    running: m.is_running(),
                    passthrough: m.has_device_claims(),
                    pinned: m.spec.node_name.as_deref().is_some_and(|n| !n.is_empty()),
                    control_lost: m.control_lost(),
                    deleting: m.metadata.deletion_timestamp.is_some(),
                    phase: m.phase().to_string(),
                })
                .collect(),
            nodes: caps,
            migrations: migs
                .iter()
                .map(|m| MigInfo {
                    namespace: m.metadata.namespace.clone().unwrap_or_default(),
                    machine: m.spec.machine_name.clone(),
                    name: m.metadata.name.clone().unwrap_or_default(),
                    phase: m.status.as_ref().and_then(|s| s.phase.clone()),
                    message: m
                        .status
                        .as_ref()
                        .and_then(|s| s.message.clone())
                        .filter(|s| !s.trim().is_empty()),
                    created: m.metadata.creation_timestamp.as_ref().map(|t| t.0),
                })
                .collect(),
        })
    }

    async fn start(
        &self,
        namespace: &str,
        name: &str,
        target: &str,
        strategy: &str,
    ) -> Result<String, String> {
        let req = MigrateRequest {
            target_node: Some(target.to_string()),
            strategy: Some(strategy.to_string()),
            force: false,
            options: Default::default(),
        };
        VmBackend::for_client(&self.0)
            .migrate(namespace, name, &req)
            .await
            .map_err(|e| match e.downcast_ref::<MigrationBlocked>() {
                Some(b) => format!("blocked: {}", b.0),
                None => format!("{e:#}"),
            })
    }
}

pub struct CmStore {
    api: Api<ConfigMap>,
    namespace: String,
}

impl CmStore {
    pub fn new(client: kube::Client, namespace: &str) -> Self {
        CmStore {
            api: Api::namespaced(client, namespace),
            namespace: namespace.to_string(),
        }
    }

    fn parse(cm: &ConfigMap) -> Option<Batch> {
        let raw = cm.data.as_ref()?.get("record")?;
        let mut b: Batch = serde_json::from_str(raw).ok()?;
        b.version = cm.metadata.resource_version.clone();
        Some(b)
    }

    fn object(&self, b: &Batch) -> Result<ConfigMap, StoreError> {
        let record = serde_json::to_string(b).map_err(|e| StoreError::Other(e.to_string()))?;
        Ok(ConfigMap {
            metadata: ObjectMeta {
                name: Some(cm_name(&b.id)),
                namespace: Some(self.namespace.clone()),
                labels: Some(BTreeMap::from([(
                    TYPE_LABEL.to_string(),
                    BATCH_TYPE.to_string(),
                )])),
                resource_version: b.version.clone(),
                ..Default::default()
            },
            data: Some(BTreeMap::from([("record".to_string(), record)])),
            ..Default::default()
        })
    }
}

fn store_err(e: kube::Error) -> StoreError {
    match e {
        kube::Error::Api(ref r) if r.code == 404 => StoreError::NotFound(r.message.clone()),
        kube::Error::Api(ref r) if r.code == 409 => StoreError::Conflict(r.message.clone()),
        other => StoreError::Other(other.to_string()),
    }
}

impl BatchStore for CmStore {
    async fn create(&self, b: &Batch) -> Result<(), StoreError> {
        let mut cm = self.object(b)?;
        cm.metadata.resource_version = None;
        self.api
            .create(&PostParams::default(), &cm)
            .await
            .map(|_| ())
            .map_err(store_err)
    }

    async fn get(&self, id: &str) -> Result<Batch, StoreError> {
        let cm = self
            .api
            .get(&cm_name(id))
            .await
            .map_err(|e| match store_err(e) {
                StoreError::NotFound(_) => StoreError::NotFound(format!("batch {id} not found")),
                other => other,
            })?;
        Self::parse(&cm).ok_or_else(|| StoreError::Other(format!("batch {id} is unreadable")))
    }

    async fn list(&self) -> Result<Vec<Batch>, StoreError> {
        let list = self
            .api
            .list(&ListParams::default().labels(&format!("{TYPE_LABEL}={BATCH_TYPE}")))
            .await
            .map_err(store_err)?;
        let mut out: Vec<Batch> = list.items.iter().filter_map(Self::parse).collect();
        out.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(b.id.cmp(&a.id)));
        Ok(out)
    }

    async fn save(&self, b: &Batch) -> Result<(), StoreError> {
        if b.version.is_none() {
            return Err(StoreError::Other(
                "record has no version to save over".into(),
            ));
        }
        let cm = self.object(b)?;
        self.api
            .replace(&cm_name(&b.id), &PostParams::default(), &cm)
            .await
            .map(|_| ())
            .map_err(store_err)
    }
}

/// Advance running batches every few seconds. Run one veyron-api replica: two would race to
/// start the same migration (the second is caught by the record's version and by adoption, but
/// do not rely on it). `VEYRON_BATCH_MIGRATION_INTERVAL_SECS=0` turns the worker off.
pub fn spawn(kube_client: crate::kube::KubeClient, namespace: String) {
    let secs: u64 = std::env::var("VEYRON_BATCH_MIGRATION_INTERVAL_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(5);
    if secs == 0 {
        log::info!("batch migration worker disabled (VEYRON_BATCH_MIGRATION_INTERVAL_SECS=0)");
        return;
    }
    tokio::spawn(async move {
        let store = CmStore::new(kube_client.client(), &namespace);
        let cluster = KubeCluster(kube_client);
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(secs));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            super::fleet::advance_all(&cluster, &store, chrono::Utc::now()).await;
        }
    });
}
