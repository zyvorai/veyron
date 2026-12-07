// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Restore over Kairon. A checkpoint (RAM+disk) restores in place; a disk snapshot restores
//! its volumes into a new Machine (`MachineSnapshotRestore`), leaving the source untouched.

use super::types::{RestoreInfo, RestoreStatus};
use crate::api::kairon_ops;
use crate::kube::KubeClient;
use anyhow::Result;
use kube::Client;

pub struct RestoreManager {
    client: KubeClient,
    namespace: String,
}

impl RestoreManager {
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

    async fn run(
        &self,
        snapshot: &str,
        new_name: Option<&str>,
        vm: &str,
        start: bool,
    ) -> Result<RestoreInfo> {
        let r =
            kairon_ops::restore_snapshot(&self.client, &self.namespace, snapshot, new_name, start)
                .await?;
        let target = r
            .get("restored_vm")
            .and_then(|v| v.as_str())
            .unwrap_or(vm)
            .to_string();
        Ok(RestoreInfo {
            name: snapshot.to_string(),
            snapshot_name: snapshot.to_string(),
            target_vm_name: target,
            namespace: self.namespace.clone(),
            status: RestoreStatus::InProgress,
            created_at: Some(chrono::Utc::now()),
            completed_at: None,
            error: None,
        })
    }

    /// Restore into a new Machine, created stopped unless `start`. A checkpoint restores in
    /// place and resumes regardless.
    pub async fn restore_to_new_vm(
        &self,
        snapshot: &str,
        target_vm: &str,
        start: bool,
    ) -> Result<RestoreInfo> {
        self.run(snapshot, Some(target_vm), target_vm, start).await
    }

    /// Checkpoints restore in place; disk snapshots restore into a `-restored-` Machine.
    pub async fn restore_in_place(
        &self,
        vm_name: &str,
        snapshot: &str,
        start: bool,
    ) -> Result<RestoreInfo> {
        self.run(snapshot, None, vm_name, start).await
    }
}
