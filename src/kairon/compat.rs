// Copyright 2027 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Machine -> `VirtualMachine`-shaped view for handlers that were written against KubeVirt.
//!
//! Dozens of advisors, scanners and dashboards only need a VM's name, namespace, labels,
//! readiness and size. Rather than teach each of them about Machines, `KubeClient::
//! list_vms_for_scope` returns this projection when Kairon is the backend, so they all see
//! real data. The projection is read-only: never write it back to the cluster.

use super::{Machine, NetworkSpec};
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
    let mut domain = json!({
        "cpu": {"cores": vcpus},
        "resources": {"requests": requests},
    });
    let mut spec = serde_json::Map::new();
    project_storage(m, &mut domain, &mut spec);
    project_network(m, &mut domain, &mut spec);
    spec.insert("domain".into(), domain);
    serde_json::from_value(json!({
        "apiVersion": "kubevirt.io/v1",
        "kind": "VirtualMachine",
        "metadata": metadata,
        "spec": {
            "running": running,
            "runStrategy": if running { "Always" } else { "Halted" },
            "template": {"spec": spec},
        },
        "status": {
            "ready": m.is_running(),
            "created": m.status.is_some(),
            "printableStatus": m.printable_status(),
        },
    }))
    .ok()
}

/// The Machine's PVCs as KubeVirt volumes: `volumes[0]` is the boot disk, later `volumes` are
/// virtiofs shares and `disks` are data disks. A root disk made from `spec.image` has no claim,
/// so it has no volume here.
fn project_storage(
    m: &Machine,
    domain: &mut serde_json::Value,
    spec: &mut serde_json::Map<String, serde_json::Value>,
) {
    let mut volumes = Vec::new();
    let mut disks = Vec::new();
    let mut shares = Vec::new();
    let claim = |name: &str, claim: &str| json!({"name": name, "persistentVolumeClaim": {"claimName": claim}});
    for (i, v) in m.spec.volumes.iter().enumerate() {
        if v.claim_name.is_empty() {
            continue;
        }
        volumes.push(claim(&v.name, &v.claim_name));
        if i == 0 {
            disks.push(json!({"name": v.name, "disk": {"bus": "virtio"}, "bootOrder": 1}));
        } else {
            shares.push(json!({"name": v.name, "virtiofs": {}}));
        }
    }
    for d in m.spec.disks.iter().filter(|d| !d.claim_name.is_empty()) {
        volumes.push(claim(&d.name, &d.claim_name));
        disks.push(json!({"name": d.name, "disk": {"bus": "scsi"}}));
    }
    if !volumes.is_empty() {
        spec.insert("volumes".into(), volumes.into());
    }
    if !disks.is_empty() {
        domain["devices"]["disks"] = disks.into();
    }
    if !shares.is_empty() {
        domain["filesystems"] = shares.into();
    }
}

/// The Machine's NICs. A user-mode NIC is NAT (`masquerade`); a bridged one names its bridge
/// as the network. Container sandboxes only have a NIC when they use the node's network.
fn project_network(
    m: &Machine,
    domain: &mut serde_json::Value,
    spec: &mut serde_json::Map<String, serde_json::Value>,
) {
    let mut interfaces = Vec::new();
    let mut networks = Vec::new();
    let oci = m.spec.sandbox.as_ref().and_then(|s| s.oci.as_ref());
    let offline = oci.is_some_and(|o| o.offline == Some(true));
    let container = oci.is_some_and(|o| o.runtime.as_deref() == Some("container"));
    let host = oci.is_some_and(|o| o.host_network == Some(true));
    if host && !offline {
        interfaces.push(json!({"name": "host"}));
        networks.push(json!({"name": "host"}));
    } else if !offline && !container {
        let none = NetworkSpec::default();
        let net = m.spec.network.as_ref().unwrap_or(&none);
        let bridge = net.bridge.as_deref().filter(|b| !b.is_empty());
        let mut nic = json!({"name": "default"});
        if let Some(mac) = &net.mac {
            nic["macAddress"] = json!(mac);
        }
        match net.mode.as_deref() {
            Some("tap" | "macvtap") => {
                nic["bridge"] = json!({});
                networks.push(match bridge {
                    Some(b) => json!({"name": "default", "multus": {"networkName": b}}),
                    None => json!({"name": "default"}),
                });
            }
            _ => {
                nic["masquerade"] = json!({});
                networks.push(json!({"name": "default", "pod": {}}));
            }
        }
        interfaces.push(nic);
        for extra in &net.extra_interfaces {
            let mut nic = json!({"name": extra.name, "bridge": {}});
            if let Some(mac) = &extra.mac {
                nic["macAddress"] = json!(mac);
            }
            interfaces.push(nic);
            networks.push(json!({"name": extra.name, "multus": {"networkName": extra.bridge}}));
        }
    }
    if !interfaces.is_empty() {
        domain["devices"]["interfaces"] = interfaces.into();
        spec.insert("networks".into(), networks.into());
    }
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

/// The root disk a Machine makes from `spec.image`. It has no claim, so the `VirtualMachine`
/// projection has no volume for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageRootDisk {
    /// `containerDisk` | `dataSource` (catalog image) | `blank` (install target) | `image` (URL or node path).
    pub source_type: &'static str,
    /// The OCI reference, catalog name, URL or path; `None` for a blank disk.
    pub reference: Option<String>,
    /// `spec.image.diskSize`, when set.
    pub size: Option<String>,
}

/// `None` when the Machine boots from a volume, or its image makes no disk (a container sandbox).
pub fn image_root_disk(m: &Machine) -> Option<ImageRootDisk> {
    if !m.spec.volumes.is_empty() {
        return None;
    }
    let image = &m.spec.image;
    let set = |v: &Option<String>| v.clone().filter(|s| !s.is_empty());
    let source = image.source.as_ref();
    let (source_type, reference) = if let Some(oci) = source.and_then(|s| set(&s.oci)) {
        ("containerDisk", Some(oci))
    } else if let Some(name) = set(&image.image_ref).or_else(|| set(&image.catalog_name)) {
        ("dataSource", Some(name))
    } else if let Some(other) = source
        .and_then(|s| set(&s.http_url))
        .or_else(|| set(&image.path))
    {
        ("image", Some(other))
    } else if image.blank {
        ("blank", None)
    } else {
        return None;
    };
    Some(ImageRootDisk {
        source_type,
        reference,
        size: set(&image.disk_size),
    })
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
    fn a_root_disk_made_from_the_image_is_described() {
        let with = |spec: serde_json::Value| {
            image_root_disk(&machine(json!({
                "apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "Machine",
                "metadata": {"name": "web", "namespace": "prod"}, "spec": spec
            })))
        };
        let d = with(json!({"image": {"source": {"oci": "reg/ubuntu:24"}, "diskSize": "20Gi"}}))
            .unwrap();
        assert_eq!(d.source_type, "containerDisk");
        assert_eq!(d.reference.as_deref(), Some("reg/ubuntu:24"));
        assert_eq!(d.size.as_deref(), Some("20Gi"));
        assert_eq!(
            with(json!({"image": {"blank": true}})).unwrap().source_type,
            "blank"
        );
        assert_eq!(
            with(json!({"image": {"path": "/img/a.qcow2"}}))
                .unwrap()
                .source_type,
            "image"
        );
        assert!(with(json!({"image": {}})).is_none());
        assert!(
            with(json!({"image": {"imageRef": "u"}, "volumes": [{"name": "r", "claimName": "c"}]}))
                .is_none()
        );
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
    fn projection_keeps_claims_and_nics() {
        let m = machine(json!({
            "apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "Machine",
            "metadata": {"name": "web", "namespace": "prod"},
            "spec": {"image": {}, "resources": {"cpu": "1", "memory": "1Gi"},
                "volumes": [{"name": "root", "claimName": "web-root"},
                            {"name": "share", "claimName": "web-share"}],
                "disks": [{"name": "d1", "claimName": "web-data"}],
                "network": {"mode": "tap", "bridge": "br0", "mac": "02:00:00:00:00:01",
                    "extraInterfaces": [{"name": "stor", "bridge": "br1"}]}}
        }));
        let spec = machine_as_vm(&m).unwrap().spec.template.spec;
        let claims: Vec<String> = spec
            .volumes
            .unwrap()
            .into_iter()
            .map(|v| v.persistent_volume_claim.unwrap().claim_name)
            .collect();
        assert_eq!(claims, ["web-root", "web-share", "web-data"]);
        let devices = spec.domain.devices.unwrap();
        let disks: Vec<String> = devices.disks.unwrap().into_iter().map(|d| d.name).collect();
        assert_eq!(disks, ["root", "d1"]);
        assert_eq!(spec.domain.filesystems.unwrap()[0].name, "share");
        let nics = devices.interfaces.unwrap();
        assert_eq!(nics.len(), 2);
        assert_eq!(nics[0].mac_address.as_deref(), Some("02:00:00:00:00:01"));
        let nets = spec.networks.unwrap();
        assert_eq!(nets[1].multus.as_ref().unwrap().network_name, "br1");
    }

    #[test]
    fn user_mode_nic_is_nat_and_an_offline_sandbox_has_none() {
        let m = machine(json!({
            "apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "Machine",
            "metadata": {"name": "web", "namespace": "prod"},
            "spec": {"image": {}, "resources": {"cpu": "1", "memory": "1Gi"}}
        }));
        let spec = machine_as_vm(&m).unwrap().spec.template.spec;
        assert!(spec.volumes.is_none());
        assert!(
            spec.domain.devices.unwrap().interfaces.unwrap()[0]
                .masquerade
                .is_some()
        );
        assert!(spec.networks.unwrap()[0].pod.is_some());
        let m = machine(json!({
            "apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "Machine",
            "metadata": {"name": "job", "namespace": "prod"},
            "spec": {"image": {}, "sandbox": {"oci": {"image": "alpine", "offline": true}}}
        }));
        assert!(
            machine_as_vm(&m)
                .unwrap()
                .spec
                .template
                .spec
                .networks
                .is_none()
        );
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
