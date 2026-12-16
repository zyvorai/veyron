// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Restore over Kairon. A checkpoint (RAM+disk) restores in place; a disk snapshot restores
//! its volumes into a new Machine (`MachineSnapshotRestore`), leaving the source untouched.

use super::types::{RestoreInfo, RestoreStatus};
use crate::api::kairon_ops;
use crate::kairon::types::MachineSnapshotRestore;
use crate::kube::KubeClient;
use anyhow::Result;
use kube::{Api, Client};
use std::time::Duration;

/// How long a disk restore is followed before the command reports it as still in progress.
const RESTORE_WAIT: Duration = Duration::from_secs(120);
const RESTORE_POLL: Duration = Duration::from_secs(2);

/// Fold the phases of the per-volume `MachineSnapshotRestore` objects into one outcome:
/// any failure wins, success needs every volume done, anything else is still running.
pub(crate) fn fold_volume_phases(
    phases: &[(Option<String>, Option<String>)],
) -> (RestoreStatus, Option<String>) {
    let mut done = 0;
    for (phase, message) in phases {
        match phase.as_deref().map(str::to_ascii_lowercase).as_deref() {
            Some("failed" | "error") => {
                let why = message
                    .clone()
                    .unwrap_or_else(|| "no reason reported".into());
                return (RestoreStatus::Failed, Some(why));
            }
            Some("succeeded" | "completed" | "ready" | "bound" | "restored") => done += 1,
            _ => {}
        }
    }
    if phases.is_empty() {
        (RestoreStatus::Unknown, None)
    } else if done == phases.len() {
        (RestoreStatus::Succeeded, None)
    } else {
        (RestoreStatus::InProgress, None)
    }
}

/// Map the answer of `kairon_ops::restore_snapshot` for an in-place checkpoint restore.
pub(crate) fn in_place_status(answer: &serde_json::Value) -> (RestoreStatus, Option<String>) {
    let message = answer
        .get("message")
        .and_then(|m| m.as_str())
        .map(str::to_string);
    match answer.get("status").and_then(|s| s.as_str()) {
        Some("Ready") => (RestoreStatus::Succeeded, None),
        Some("Restoring") => (RestoreStatus::InProgress, message),
        Some("Failed") => (RestoreStatus::Failed, message),
        _ => (RestoreStatus::Unknown, message),
    }
}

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
        let (status, error) = if r.get("in_place").and_then(|v| v.as_bool()) == Some(true) {
            in_place_status(&r)
        } else {
            let claims: Vec<String> = r
                .get("claims")
                .and_then(|c| c.as_object())
                .map(|c| {
                    c.values()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            self.wait_for_volumes(&claims).await
        };
        Ok(RestoreInfo {
            name: snapshot.to_string(),
            snapshot_name: snapshot.to_string(),
            target_vm_name: target,
            namespace: self.namespace.clone(),
            status: status.clone(),
            created_at: Some(chrono::Utc::now()),
            completed_at: (status == RestoreStatus::Succeeded).then(chrono::Utc::now),
            error,
        })
    }

    /// Follow the volume restores that feed the new Machine until they all finish, one fails
    /// or `RESTORE_WAIT` passes (then the real, unfinished phase is reported).
    async fn wait_for_volumes(&self, claims: &[String]) -> (RestoreStatus, Option<String>) {
        if claims.is_empty() {
            // A snapshot with no volumes has nothing to wait for.
            return (RestoreStatus::Succeeded, None);
        }
        let api = Api::<MachineSnapshotRestore>::namespaced(self.client.client(), &self.namespace);
        let deadline = tokio::time::Instant::now() + RESTORE_WAIT;
        loop {
            let (status, error) = match api.list(&Default::default()).await {
                Ok(list) => {
                    let phases: Vec<_> = list
                        .items
                        .iter()
                        .filter(|r| claims.contains(&r.spec.target_claim_name))
                        .map(|r| {
                            let st = r.status.clone().unwrap_or_default();
                            (st.phase, st.message)
                        })
                        .collect();
                    fold_volume_phases(&phases)
                }
                Err(e) => (
                    RestoreStatus::Unknown,
                    Some(format!("could not read the restore status: {e}")),
                ),
            };
            if matches!(status, RestoreStatus::Succeeded | RestoreStatus::Failed)
                || tokio::time::Instant::now() >= deadline
            {
                return (status, error);
            }
            tokio::time::sleep(RESTORE_POLL).await;
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn p(phase: Option<&str>, msg: Option<&str>) -> (Option<String>, Option<String>) {
        (phase.map(Into::into), msg.map(Into::into))
    }

    #[test]
    fn volume_phases_fold_to_the_real_outcome() {
        assert_eq!(fold_volume_phases(&[]).0, RestoreStatus::Unknown);
        assert_eq!(
            fold_volume_phases(&[p(Some("Succeeded"), None), p(Some("Succeeded"), None)]).0,
            RestoreStatus::Succeeded
        );
        assert_eq!(
            fold_volume_phases(&[p(Some("Succeeded"), None), p(Some("Pending"), None)]).0,
            RestoreStatus::InProgress
        );
        assert_eq!(
            fold_volume_phases(&[p(None, None)]).0,
            RestoreStatus::InProgress
        );
        let (s, why) = fold_volume_phases(&[
            p(Some("Succeeded"), None),
            p(Some("Failed"), Some("storage class missing")),
        ]);
        assert_eq!(s, RestoreStatus::Failed);
        assert_eq!(why.as_deref(), Some("storage class missing"));
    }

    #[test]
    fn in_place_answer_maps_to_status() {
        let j = |s: &str| serde_json::json!({"status": s, "message": "m"});
        assert_eq!(in_place_status(&j("Ready")).0, RestoreStatus::Succeeded);
        assert_eq!(
            in_place_status(&j("Restoring")).0,
            RestoreStatus::InProgress
        );
        assert_eq!(in_place_status(&j("Failed")).0, RestoreStatus::Failed);
        assert_eq!(in_place_status(&j("Unconfirmed")).0, RestoreStatus::Unknown);
    }
}
