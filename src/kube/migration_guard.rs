// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Per-Machine live-migration eligibility. A Machine must be running to migrate, and one
//! holding passthrough devices (DRA `deviceClaims`, VFIO) can never live-migrate: the device
//! state lives on the physical card. Such Machines can still be cold-moved
//! (`strategy: "cold"`). `VmBackend::migrate` enforces the same rule; this module explains it
//! up front (migration assistant, bulk actions, drain proposals).

use serde::{Deserialize, Serialize};

use crate::kairon::Machine;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MigrationBlocker {
    /// Stable machine-readable code, e.g. `DEVICE_CLAIMS_NOT_MIGRATABLE`.
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MigrationEligibility {
    pub eligible: bool,
    /// Hard blockers: a live migration will be refused.
    pub blockers: Vec<MigrationBlocker>,
    /// Soft signals: migration may work but deserves attention.
    pub warnings: Vec<MigrationBlocker>,
}

const COLD_MOVE_SUGGESTION: &str = "use strategy \"cold\": stop the Machine and start it on \
     another node; a passthrough device can only move with a cold move";

/// Pure eligibility evaluation over a Machine.
pub fn evaluate_machine(m: &Machine) -> MigrationEligibility {
    let mut blockers = Vec::new();
    if !m.is_running() {
        blockers.push(MigrationBlocker {
            code: "NOT_RUNNING".into(),
            message: format!(
                "Machine '{}' is not running (phase {})",
                m.name(),
                m.phase()
            ),
            suggestion: Some("start the Machine first".into()),
        });
    }
    if m.has_device_claims() {
        blockers.push(MigrationBlocker {
            code: "DEVICE_CLAIMS_NOT_MIGRATABLE".into(),
            message: format!(
                "Machine '{}' holds passthrough devices and cannot live-migrate",
                m.name()
            ),
            suggestion: Some(COLD_MOVE_SUGGESTION.into()),
        });
    }
    MigrationEligibility {
        eligible: blockers.is_empty(),
        blockers,
        warnings: Vec::new(),
    }
}

impl crate::kube::KubeClient {
    /// Eligibility of one Machine for live migration.
    pub async fn migration_eligibility(
        &self,
        namespace: &str,
        name: &str,
    ) -> anyhow::Result<MigrationEligibility> {
        let m = kube::Api::<Machine>::namespaced(self.client(), namespace)
            .get(name)
            .await?;
        Ok(evaluate_machine(&m))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine(phase: &str, claims: bool) -> Machine {
        let mut spec = serde_json::json!({"image": {}, "resources": {"cpu": "1", "memory": "1Gi"}});
        if claims {
            spec["deviceClaims"] = serde_json::json!([{"name": "gpu0"}]);
        }
        serde_json::from_value(serde_json::json!({
            "apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "Machine",
            "metadata": {"name": "m", "namespace": "ns"},
            "spec": spec,
            "status": {"phase": phase}
        }))
        .unwrap()
    }

    #[test]
    fn running_machine_without_devices_is_eligible() {
        assert!(evaluate_machine(&machine("Running", false)).eligible);
    }

    #[test]
    fn stopped_machine_is_blocked() {
        let e = evaluate_machine(&machine("Stopped", false));
        assert!(!e.eligible);
        assert_eq!(e.blockers[0].code, "NOT_RUNNING");
    }

    #[test]
    fn passthrough_devices_block_live_migration_with_cold_move_hint() {
        let e = evaluate_machine(&machine("Running", true));
        assert!(!e.eligible);
        assert_eq!(e.blockers[0].code, "DEVICE_CLAIMS_NOT_MIGRATABLE");
        assert!(
            e.blockers[0]
                .suggestion
                .as_deref()
                .unwrap()
                .contains("cold")
        );
    }
}
