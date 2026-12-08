// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Snapshot manager over Kairon: `MachineSnapshot` (disk) and FluxVM checkpoints (RAM+disk),
//! driven through `api::kairon_ops`.

use super::SnapshotConfig;
use super::types::{SnapshotInfo, SnapshotStatus};
use crate::api::kairon_ops::{self, SnapshotRecord};
use crate::kube::KubeClient;
use anyhow::{Result, anyhow};
use kube::Client;

pub struct SnapshotManager {
    client: KubeClient,
    namespace: String,
}

fn info(r: SnapshotRecord) -> SnapshotInfo {
    let mut i = SnapshotInfo::new(r.name, r.vm_name, r.namespace);
    i.status = match r.status.as_str() {
        "Ready" | "Succeeded" | "Completed" => SnapshotStatus::Succeeded,
        "Failed" | "Error" => SnapshotStatus::Failed,
        "Pending" | "InProgress" | "Creating" => SnapshotStatus::InProgress,
        _ if r.ready => SnapshotStatus::Succeeded,
        _ => SnapshotStatus::Unknown,
    };
    i.ready_to_use = r.ready;
    i.size = r.size;
    i.error = r.reason;
    i.created_at = r
        .created
        .and_then(|c| chrono::DateTime::parse_from_rfc3339(&c).ok())
        .map(|d| d.with_timezone(&chrono::Utc));
    i
}

impl SnapshotManager {
    pub async fn new(namespace: impl Into<String>) -> Result<Self> {
        Ok(Self {
            client: KubeClient::new().await?,
            namespace: namespace.into(),
        })
    }

    pub fn from_client(client: Client, namespace: impl Into<String>) -> Self {
        Self {
            client: KubeClient::from_client(client),
            namespace: namespace.into(),
        }
    }

    pub async fn create_snapshot(&self, config: &SnapshotConfig) -> Result<SnapshotInfo> {
        kairon_ops::create_snapshot_with(
            &self.client,
            &self.namespace,
            &config.vm_name,
            Some(config.snapshot_name.as_str()).filter(|n| !n.is_empty()),
            config.app_consistent,
            None,
        )
        .await
        .map(info)
    }

    pub async fn list_snapshots_for_vm(&self, vm_name: &str) -> Result<Vec<SnapshotInfo>> {
        kairon_ops::list_snapshots(&self.client, &self.namespace, Some(vm_name))
            .await
            .map(|v| v.into_iter().map(info).collect())
    }

    pub async fn list_snapshots_in_scope(client: Client, scope: &str) -> Result<Vec<SnapshotInfo>> {
        kairon_ops::list_snapshots(&KubeClient::from_client(client), scope, None)
            .await
            .map(|v| v.into_iter().map(info).collect())
    }

    pub async fn list_all_snapshots(&self) -> Result<Vec<SnapshotInfo>> {
        Self::list_snapshots_in_scope(self.client.client(), &self.namespace).await
    }

    pub async fn get_snapshot(&self, name: &str) -> Result<SnapshotInfo> {
        self.list_all_snapshots()
            .await?
            .into_iter()
            .find(|s| s.name == name)
            .ok_or_else(|| anyhow!("snapshot '{name}' not found"))
    }

    pub async fn delete_snapshot(&self, name: &str) -> Result<()> {
        kairon_ops::delete_snapshot(&self.client, &self.namespace, name)
            .await
            .map(|_| ())
    }

    pub async fn list_snapshots_sorted(&self, vm_name: Option<&str>) -> Result<Vec<SnapshotInfo>> {
        let mut v = match vm_name {
            Some(vm) => self.list_snapshots_for_vm(vm).await?,
            None => self.list_all_snapshots().await?,
        };
        v.sort_by_key(|s| std::cmp::Reverse(s.created_at));
        Ok(v)
    }

    /// Kairon restores copy volumes into a new Machine, so a snapshot is never held by a restore.
    pub async fn is_snapshot_in_use(&self, _name: &str) -> Result<bool> {
        Ok(false)
    }
}
