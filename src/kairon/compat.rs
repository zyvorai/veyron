// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Machine -> `VirtualMachine`-shaped view for handlers that were written against KubeVirt.
//!
//! Dozens of advisors, scanners and dashboards only need a VM's name, namespace, labels,
//! readiness and size. Rather than teach each of them about Machines, `KubeClient::
//! list_vms_for_scope` returns this projection when Kairon is the backend, so they all see
//! real data. The projection is read-only: never write it back to the cluster.

use super::Machine;
use crate::kube::types::{VirtualMachine, VirtualMachineInstance};
use serde_json::json;

/// Project a Machine onto the KubeVirt `VirtualMachine` fields read-only consumers use.
pub fn machine_as_vm(m: &Machine) -> Option<VirtualMachine> {
    let vcpus = m.vcpus().max(1);
    let mem = if m.memory().is_empty() {
        match m.memory_bytes() {
            0 => String::new(),
            b => format!("{}Mi", b / (1024 * 1024)),
        }
    } else {
        m.memory().to_string()
    };
    let mut requests = serde_json::Map::new();
    if !mem.is_empty() {
        requests.insert("memory".into(), json!(mem));
    }
    let running = m.power_state() == super::POWER_RUNNING;
    let mut metadata = json!({
        "name": m.name(),
        "namespace": m.namespace(),
        "labels": m.metadata.labels.clone().unwrap_or_default(),
        "annotations": m.metadata.annotations.clone().unwrap_or_default(),
    });
    if let Some(uid) = &m.metadata.uid {
        metadata["uid"] = json!(uid);
    }
    if let Some(ts) = &m.metadata.creation_timestamp {
        metadata["creationTimestamp"] = json!(ts.0.to_rfc3339());
    }
    serde_json::from_value(json!({
        "apiVersion": "kubevirt.io/v1",
        "kind": "VirtualMachine",
        "metadata": metadata,
        "spec": {
            "running": running,
            "runStrategy": if running { "Always" } else { "Halted" },
            "template": {"spec": {"domain": {
                "cpu": {"cores": vcpus},
                "resources": {"requests": requests},
            }}},
        },
        "status": {
            "ready": m.is_running(),
            "created": m.status.is_some(),
            "printableStatus": m.printable_status(),
        },
    }))
    .ok()
}

/// Project a Machine onto a `VirtualMachineInstance`: node, phase and guest addresses. Only
/// Machines that have a node (a runtime instance exists) project; stopped ones have no VMI.
pub fn machine_as_vmi(m: &Machine) -> Option<VirtualMachineInstance> {
    let node = m.node()?;
    let ips = m.guest_ips();
    let interfaces: Vec<serde_json::Value> = if ips.is_empty() {
        Vec::new()
    } else {
        vec![json!({"name": "default", "ipAddress": ips[0], "ipAddresses": ips})]
    };
    let mut metadata = json!({
        "name": m.name(),
        "namespace": m.namespace(),
        "labels": m.metadata.labels.clone().unwrap_or_default(),
    });
    if let Some(ts) = &m.metadata.creation_timestamp {
        metadata["creationTimestamp"] = json!(ts.0.to_rfc3339());
    }
    serde_json::from_value(json!({
        "apiVersion": "kubevirt.io/v1",
        "kind": "VirtualMachineInstance",
        "metadata": metadata,
        "spec": {"domain": {"cpu": {"cores": m.vcpus().max(1)}}},
        "status": {
            "phase": m.phase(),
            "nodeName": node,
            "interfaces": interfaces,
        },
    }))
    .ok()
}

/// `(namespace, claim name) -> Machine name` for every PVC a Machine references.
pub fn claim_owners(machines: &[Machine]) -> std::collections::HashMap<(String, String), String> {
    let mut out = std::collections::HashMap::new();
    for m in machines {
        for claim in m.claim_names() {
            out.insert((m.namespace().to_string(), claim), m.name().to_string());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine(json: serde_json::Value) -> Machine {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn running_machine_projects_size_labels_and_readiness() {
        let m = machine(json!({
            "apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "Machine",
            "metadata": {"name": "web", "namespace": "prod", "labels": {"team": "a"}},
            "spec": {"image": {}, "resources": {"cpu": "4", "memory": "8Gi"}},
            "status": {"phase": "Running"}
        }));
        let vm = machine_as_vm(&m).unwrap();
        assert_eq!(vm.metadata.name.as_deref(), Some("web"));
        assert_eq!(vm.metadata.namespace.as_deref(), Some("prod"));
        assert_eq!(vm.metadata.labels.as_ref().unwrap()["team"], "a");
        let st = vm.status.unwrap();
        assert_eq!(st.ready, Some(true));
        assert_eq!(st.printable_status.as_deref(), Some("Running"));
        let d = vm.spec.template.spec.domain;
        assert_eq!(d.cpu.unwrap().cores, Some(4));
        assert_eq!(d.resources.requests.unwrap()["memory"], "8Gi");
    }

    #[test]
    fn stopped_machine_is_not_ready_and_halted() {
        let m = machine(json!({
            "apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "Machine",
            "metadata": {"name": "db", "namespace": "prod"},
            "spec": {"image": {}, "resources": {"cpu": "2", "memory": "4Gi"}, "powerState": "Stopped"},
            "status": {"phase": "Stopped"}
        }));
        let vm = machine_as_vm(&m).unwrap();
        assert_eq!(vm.status.as_ref().unwrap().ready, Some(false));
        assert_eq!(vm.spec.run_strategy.as_deref(), Some("Halted"));
    }

    #[test]
    fn unreported_machine_is_pending() {
        let m = machine(json!({
            "apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "Machine",
            "metadata": {"name": "new", "namespace": "d"},
            "spec": {"image": {}, "resources": {"cpu": "1", "memory": "1Gi"}}
        }));
        let vm = machine_as_vm(&m).unwrap();
        assert_eq!(
            vm.status.unwrap().printable_status.as_deref(),
            Some("Pending")
        );
    }

    #[test]
    fn vmi_projection_needs_a_node_and_carries_ip() {
        let m = machine(json!({
            "apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "Machine",
            "metadata": {"name": "web", "namespace": "prod"},
            "spec": {"image": {}, "resources": {"cpu": "2", "memory": "2Gi"}},
            "status": {"phase": "Running", "nodeName": "n1", "guestIP": "10.1.2.3"}
        }));
        let vmi = machine_as_vmi(&m).unwrap();
        let st = vmi.status.unwrap();
        assert_eq!(st.node_name.as_deref(), Some("n1"));
        assert_eq!(st.interfaces[0].ip_address.as_deref(), Some("10.1.2.3"));
        let unplaced = machine(json!({
            "apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "Machine",
            "metadata": {"name": "x", "namespace": "prod"},
            "spec": {"image": {}, "resources": {"cpu": "2", "memory": "2Gi"}}
        }));
        assert!(machine_as_vmi(&unplaced).is_none());
    }

    #[test]
    fn claim_owners_maps_boot_and_data_disks() {
        let m = machine(json!({
            "apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "Machine",
            "metadata": {"name": "web", "namespace": "prod"},
            "spec": {"image": {}, "resources": {"cpu": "1", "memory": "1Gi"},
                "volumes": [{"name": "root", "claimName": "web-root"}],
                "disks": [{"name": "d1", "claimName": "web-data"}]}
        }));
        let idx = claim_owners(&[m]);
        assert_eq!(idx[&("prod".to_string(), "web-root".to_string())], "web");
        assert_eq!(idx[&("prod".to_string(), "web-data".to_string())], "web");
    }
}
