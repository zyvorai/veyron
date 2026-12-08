// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! What snapshot mechanisms a cluster and a Machine can use, and the plain words and install
//! commands for what is missing. Everything here is a pure function of facts, so it is tested
//! with fixtures; `gather` (in `handlers::snapshot_capabilities`) fills the facts from Kubernetes.
//!
//! Two mechanisms exist on the Kairon backend:
//! - **disk** (`MachineSnapshot`): a CSI `VolumeSnapshot` of the Machine's PVC-backed volumes.
//!   Needs the snapshot CRDs, the snapshot controller, a snapshot-capable CSI driver, a
//!   `VolumeSnapshotClass`, and a Machine that has a PVC-backed volume.
//! - **checkpoint** (FluxVM `savevm`): RAM + CPU + disk state of a Running or Paused Machine.
//!   Needs nothing in the cluster.
//!
//! Veyron never installs anything: the snippets are text for the owner to run.

use serde::Serialize;

pub const MISSING_CRDS: &str = "VolumeSnapshot CRDs";
pub const MISSING_CONTROLLER: &str = "snapshot-controller";
pub const MISSING_DRIVER: &str = "CSI driver with snapshot support";
pub const MISSING_CLASS: &str = "VolumeSnapshotClass";
pub const MISSING_PVC: &str = "Machine has no PVC-backed volume";

/// Pinned release of kubernetes-csi/external-snapshotter used by the snippets.
pub const EXTERNAL_SNAPSHOTTER_VERSION: &str = "v8.2.0";

/// Provisioners known to implement CSI snapshots. `rancher.io/local-path` (k3s default),
/// `kubernetes.io/no-provisioner` and OpenEBS hostpath/local PV are deliberately absent.
pub fn provisioner_snapshot_capable(provisioner: &str) -> bool {
    let p = provisioner.trim().to_ascii_lowercase();
    const EXACT: &[&str] = &[
        "driver.longhorn.io",
        "hostpath.csi.k8s.io",
        "cstor.csi.openebs.io",
        "zfs.csi.openebs.io",
        "lvm.csi.openebs.io",
        "ebs.csi.aws.com",
        "pd.csi.storage.gke.io",
        "disk.csi.azure.com",
        "cinder.csi.openstack.org",
        "csi.vsphere.vmware.com",
        "block.csi.ibm.com",
        "csi.trident.netapp.io",
        "csi.hpe.com",
    ];
    EXACT.contains(&p.as_str())
        || p.ends_with("rbd.csi.ceph.com")
        || p.ends_with("cephfs.csi.ceph.com")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageClassFact {
    pub name: String,
    pub provisioner: String,
    pub default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotClassFact {
    pub name: String,
    pub driver: String,
}

/// What the cluster has. `None` means "could not be read": never reported as missing.
#[derive(Debug, Clone, Default)]
pub struct ClusterFacts {
    pub crds_present: Option<bool>,
    pub controller_present: Option<bool>,
    pub storage_classes: Vec<StorageClassFact>,
    pub snapshot_classes: Vec<SnapshotClassFact>,
}

/// What one Machine has.
#[derive(Debug, Clone, Default)]
pub struct MachineFacts {
    pub namespace: String,
    pub name: String,
    pub phase: String,
    /// `spec.runtime.backend` / `status.backend`, lower-cased; empty when unknown.
    pub backend: String,
    /// Claims of PVC-backed volumes with the StorageClass of each when known.
    pub claims: Vec<(String, Option<String>)>,
    /// `spec.guestAgent.enabled` on a Running Machine: filesystem quiesce can be offered.
    pub guest_agent: bool,
    /// [`crate::kairon::Machine::control_lost`].
    pub control_lost: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Capability {
    pub available: bool,
    pub reason: String,
    pub missing: Vec<&'static str>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct StorageClassView {
    pub name: String,
    pub provisioner: String,
    pub default: bool,
    pub snapshot_capable: bool,
}

pub fn storage_class_views(c: &ClusterFacts) -> Vec<StorageClassView> {
    c.storage_classes
        .iter()
        .map(|s| StorageClassView {
            name: s.name.clone(),
            provisioner: s.provisioner.clone(),
            default: s.default,
            snapshot_capable: provisioner_snapshot_capable(&s.provisioner),
        })
        .collect()
}

fn class_is_capable(c: &ClusterFacts, class: &str) -> Option<bool> {
    c.storage_classes
        .iter()
        .find(|s| s.name == class)
        .map(|s| provisioner_snapshot_capable(&s.provisioner))
}

/// Cluster-wide disk-snapshot capability (no Machine considered).
pub fn csi_cluster(c: &ClusterFacts) -> Capability {
    let mut missing = Vec::new();
    if c.crds_present == Some(false) {
        missing.push(MISSING_CRDS);
    }
    if c.controller_present == Some(false) {
        missing.push(MISSING_CONTROLLER);
    }
    let driver_ok = c
        .storage_classes
        .iter()
        .any(|s| provisioner_snapshot_capable(&s.provisioner));
    if !driver_ok {
        missing.push(MISSING_DRIVER);
    }
    if c.crds_present == Some(true) && c.snapshot_classes.is_empty() {
        missing.push(MISSING_CLASS);
    }
    if missing.is_empty() {
        if c.crds_present.is_none() || c.controller_present.is_none() {
            return Capability {
                available: false,
                reason: "Veyron could not read the cluster's snapshot components, so disk snapshots are unconfirmed.".into(),
                missing,
            };
        }
        return Capability {
            available: true,
            reason: "Disk snapshots are set up on this cluster.".into(),
            missing,
        };
    }
    Capability {
        available: false,
        reason: format!(
            "Disk snapshots are not set up on this cluster. Missing: {}. {}",
            missing.join(", "),
            why_in_one_sentence(&missing, c)
        ),
        missing,
    }
}

fn why_in_one_sentence(missing: &[&str], c: &ClusterFacts) -> String {
    if missing.contains(&MISSING_DRIVER) {
        let classes: Vec<String> = c
            .storage_classes
            .iter()
            .map(|s| format!("{} ({})", s.name, s.provisioner))
            .collect();
        if classes.is_empty() {
            "No StorageClass was found, and a disk snapshot needs a storage driver that can take snapshots.".into()
        } else {
            format!(
                "The storage here ({}) cannot take snapshots; local-path and no-provisioner storage never can.",
                classes.join(", ")
            )
        }
    } else if missing.contains(&MISSING_CRDS) || missing.contains(&MISSING_CONTROLLER) {
        "Kubernetes needs the snapshot add-ons (the VolumeSnapshot CRDs and the snapshot controller) before any storage driver can snapshot.".into()
    } else {
        "Kubernetes needs a VolumeSnapshotClass that names the storage driver.".into()
    }
}

/// Disk-snapshot capability for one Machine.
pub fn csi_machine(c: &ClusterFacts, m: &MachineFacts) -> Capability {
    let mut cap = csi_cluster(c);
    if m.claims.is_empty() {
        cap.available = false;
        cap.missing.push(MISSING_PVC);
        cap.reason = format!(
            "{} Machine '{}' has no PVC-backed volume (its root disk is kept on its node, whatever the image came from), so there is no volume for a CSI snapshot; recreate it on a PVC-backed volume to use disk snapshots.",
            if cap.missing.len() > 1 {
                cap.reason.trim_end().to_string()
            } else {
                String::new()
            },
            m.name
        )
        .trim()
        .to_string();
        return cap;
    }
    let all_known: Vec<Option<bool>> = m
        .claims
        .iter()
        .map(|(_, class)| class.as_deref().and_then(|k| class_is_capable(c, k)))
        .collect();
    let any_incapable = all_known.contains(&Some(false));
    let any_capable = all_known.contains(&Some(true));
    if any_incapable && !any_capable && !cap.missing.contains(&MISSING_DRIVER) {
        cap.available = false;
        cap.missing.push(MISSING_DRIVER);
        cap.reason = format!(
            "The volume of Machine '{}' is on a StorageClass whose driver cannot take snapshots.",
            m.name
        );
    }
    cap
}

/// `missing` entry for a Machine FluxVM cannot control; the console matches on it.
pub const MISSING_CONTROL: &str = "Power cycle";

/// Checkpoint (FluxVM savevm) capability for one Machine.
pub fn checkpoint_machine(m: &MachineFacts) -> Capability {
    if m.backend.contains("firecracker") {
        return Capability {
            available: false,
            reason: format!(
                "Machine '{}' runs on Firecracker, which cannot take VM checkpoints; checkpoints need the QEMU or Cloud Hypervisor backend.",
                m.name
            ),
            missing: vec!["QEMU or Cloud Hypervisor backend"],
        };
    }
    if !matches!(m.phase.as_str(), "Running" | "Paused") {
        return Capability {
            available: false,
            reason: format!(
                "Machine '{}' is {}; a checkpoint needs a Running or Paused Machine. Start it first.",
                m.name,
                if m.phase.is_empty() {
                    "not started"
                } else {
                    &m.phase
                }
            ),
            missing: vec!["Running or Paused Machine"],
        };
    }
    if m.control_lost {
        return Capability {
            available: false,
            reason: format!(
                "Machine '{}' needs a power cycle first: FluxVM cannot control it.",
                m.name
            ),
            missing: vec![MISSING_CONTROL],
        };
    }
    Capability {
        available: true,
        reason: "Checkpoints (RAM and disk) work on this Running or Paused Machine without any cluster add-ons.".into(),
        missing: vec![],
    }
}

/// Cluster-level checkpoint note (no Machine considered).
pub fn checkpoint_cluster() -> Capability {
    Capability {
        available: true,
        reason: "Checkpoints need no cluster add-ons; they work on a Running or Paused QEMU or Cloud Hypervisor (FluxVM) Machine.".into(),
        missing: vec![],
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mechanism {
    Disk,
    Checkpoint,
    None,
}

pub fn choose(csi: &Capability, ckpt: &Capability) -> Mechanism {
    if csi.available {
        Mechanism::Disk
    } else if ckpt.available {
        Mechanism::Checkpoint
    } else {
        Mechanism::None
    }
}

/// A snapshot request Veyron refuses, with the status to answer and the plain fix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// 409 when the Machine's state can be changed to fix it, 501 when this setup cannot do it.
    pub status: u16,
    pub reason: String,
    pub fix: String,
}

impl Refusal {
    pub fn message(&self) -> String {
        format!("{} {}", self.reason, self.fix)
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for Refusal {}

/// Explain why neither mechanism works, with the shortest way forward.
pub fn refusal(csi: &Capability, ckpt: &Capability, m: &MachineFacts) -> Refusal {
    let stopped = ckpt.missing.contains(&"Running or Paused Machine");
    let lost = ckpt.missing.contains(&MISSING_CONTROL);
    let fix = if lost {
        format!(
            "Power-cycle Machine '{}' (its disk is kept), then try again.",
            m.name
        )
    } else if stopped {
        format!(
            "Start Machine '{}' and take a checkpoint (checkpoints need no storage add-ons), or set up disk snapshots: {}.",
            m.name,
            install_summary()
        )
    } else {
        format!("To get disk snapshots: {}.", install_summary())
    };
    Refusal {
        status: if stopped || lost { 409 } else { 501 },
        reason: format!("{} {}", ckpt.reason, csi.reason).trim().to_string(),
        fix,
    }
}

pub fn install_summary() -> String {
    format!(
        "install the snapshot CRDs and snapshot-controller (external-snapshotter {EXTERNAL_SNAPSHOTTER_VERSION}), a snapshot-capable CSI driver (Longhorn for a lab, Ceph CSI for production) and a VolumeSnapshotClass, and recreate the Machine on a PVC-backed volume; see Snapshots in the console for the commands"
    )
}

/// Commands for the owner to run themselves; Veyron never runs them.
pub fn install_snippet(missing: &[&str]) -> String {
    let mut s = String::new();
    if missing.contains(&MISSING_CRDS) || missing.contains(&MISSING_CONTROLLER) {
        let v = EXTERNAL_SNAPSHOTTER_VERSION;
        s.push_str(&format!(
            "# 1. Snapshot CRDs and snapshot-controller (kubernetes-csi/external-snapshotter {v})\n\
SNAP={v}\n\
kubectl apply -k \"https://github.com/kubernetes-csi/external-snapshotter/client/config/crd?ref=$SNAP\"\n\
kubectl -n kube-system apply -k \"https://github.com/kubernetes-csi/external-snapshotter/deploy/kubernetes/snapshot-controller?ref=$SNAP\"\n\n"
        ));
    }
    if missing.contains(&MISSING_DRIVER) {
        s.push_str(
            "# 2. A snapshot-capable driver. Lab / single node: Longhorn (needs open-iscsi on the node)\n\
helm repo add longhorn https://charts.longhorn.io && helm repo update\n\
helm install longhorn longhorn/longhorn -n longhorn-system --create-namespace\n\
# Production: Ceph CSI (RBD) through Rook or ceph-csi; see https://github.com/ceph/ceph-csi\n\n",
        );
    }
    if missing.contains(&MISSING_CLASS) || missing.contains(&MISSING_DRIVER) {
        s.push_str(
            "# 3. A VolumeSnapshotClass for that driver (Longhorn shown; use your driver's name)\n\
kubectl apply -f - <<'EOF'\n\
apiVersion: snapshot.storage.k8s.io/v1\n\
kind: VolumeSnapshotClass\n\
metadata:\n  name: longhorn-snapshots\n  annotations:\n    snapshot.storage.kubernetes.io/is-default-class: \"true\"\n\
driver: driver.longhorn.io\n\
deletionPolicy: Delete\n\
EOF\n\n",
        );
    }
    if missing.contains(&MISSING_PVC) || missing.contains(&MISSING_DRIVER) {
        s.push_str(
            "# 4. Machines with no PVC-backed volume have nothing for CSI to snapshot:\n\
#    recreate them on a PVC-backed volume (StorageClass of the driver above).\n",
        );
    }
    s.trim_end().to_string()
}

/// One-line status for the Health page.
pub fn health_line(c: &Capability) -> (&'static str, String) {
    if c.available {
        return (
            "ok",
            "Disk snapshots and VM checkpoints are both available.".into(),
        );
    }
    (
        "warn",
        format!(
            "Disk snapshots are not available ({}). VM checkpoints still work on Running or Paused Machines. Fix: {}. Open Snapshots in the console for the install commands.",
            if c.missing.is_empty() {
                "could not be confirmed".to_string()
            } else {
                format!("missing: {}", c.missing.join(", "))
            },
            install_summary()
        ),
    )
}

/// Validates a checkpoint tag: it becomes a ConfigMap name suffix and a FluxVM tag.
pub fn valid_tag(tag: &str) -> Result<(), String> {
    let ok = !tag.is_empty()
        && tag.len() <= 40
        && tag
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !tag.starts_with('-')
        && !tag.ends_with('-');
    if ok {
        Ok(())
    } else {
        Err("a checkpoint name must be 1-40 characters: lowercase letters, digits and dashes, not starting or ending with a dash".into())
    }
}

pub fn machine_facts(
    m: &crate::kairon::Machine,
    classes_by_claim: &dyn Fn(&str) -> Option<String>,
) -> MachineFacts {
    let backend = m
        .status
        .as_ref()
        .and_then(|s| s.backend.clone())
        .or_else(|| m.spec.runtime.as_ref().and_then(|r| r.backend.clone()))
        .unwrap_or_default()
        .to_ascii_lowercase();
    MachineFacts {
        namespace: m.namespace().to_string(),
        name: m.name().to_string(),
        phase: m.phase().to_string(),
        backend,
        claims: m
            .spec
            .volumes
            .iter()
            .filter(|v| !v.claim_name.is_empty())
            .map(|v| (v.claim_name.clone(), classes_by_claim(&v.claim_name)))
            .collect(),
        guest_agent: m.spec.guest_agent.as_ref().is_some_and(|g| g.enabled)
            && m.phase() == "Running",
        control_lost: m.control_lost(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sc(name: &str, p: &str) -> StorageClassFact {
        StorageClassFact {
            name: name.into(),
            provisioner: p.into(),
            default: name == "local-path",
        }
    }

    fn k3s_default() -> ClusterFacts {
        ClusterFacts {
            crds_present: Some(false),
            controller_present: Some(false),
            storage_classes: vec![sc("local-path", "rancher.io/local-path")],
            snapshot_classes: vec![],
        }
    }

    fn ready_cluster() -> ClusterFacts {
        ClusterFacts {
            crds_present: Some(true),
            controller_present: Some(true),
            storage_classes: vec![sc("longhorn", "driver.longhorn.io")],
            snapshot_classes: vec![SnapshotClassFact {
                name: "longhorn-snapshots".into(),
                driver: "driver.longhorn.io".into(),
            }],
        }
    }

    fn machine(phase: &str, claims: &[(&str, Option<&str>)]) -> MachineFacts {
        MachineFacts {
            namespace: "default".into(),
            name: "vdemo".into(),
            phase: phase.into(),
            backend: "qemu".into(),
            claims: claims
                .iter()
                .map(|(c, k)| (c.to_string(), k.map(str::to_string)))
                .collect(),
            guest_agent: false,
            control_lost: false,
        }
    }

    #[test]
    fn an_uncontrollable_machine_gets_no_checkpoint() {
        let mut m = machine("Running", &[]);
        m.control_lost = true;
        let ckpt = checkpoint_machine(&m);
        assert!(!ckpt.available && ckpt.missing == [MISSING_CONTROL]);
        let r = refusal(&csi_machine(&ClusterFacts::default(), &m), &ckpt, &m);
        assert_eq!(r.status, 409);
        assert!(
            r.message().contains("needs a power cycle first"),
            "{}",
            r.message()
        );
    }

    #[test]
    fn provisioners() {
        for p in [
            "driver.longhorn.io",
            "rook-ceph.rbd.csi.ceph.com",
            "rook-ceph.cephfs.csi.ceph.com",
            "hostpath.csi.k8s.io",
            "zfs.csi.openebs.io",
        ] {
            assert!(provisioner_snapshot_capable(p), "{p}");
        }
        for p in [
            "rancher.io/local-path",
            "kubernetes.io/no-provisioner",
            "openebs.io/local",
            "",
        ] {
            assert!(!provisioner_snapshot_capable(p), "{p}");
        }
    }

    #[test]
    fn k3s_default_lists_everything_missing() {
        let c = csi_cluster(&k3s_default());
        assert!(!c.available);
        assert_eq!(
            c.missing,
            vec![MISSING_CRDS, MISSING_CONTROLLER, MISSING_DRIVER]
        );
        assert!(c.reason.contains("local-path"));
        assert!(c.reason.contains("rancher.io/local-path"));
    }

    #[test]
    fn crds_without_class_asks_for_a_snapshot_class() {
        let mut f = ready_cluster();
        f.snapshot_classes.clear();
        let c = csi_cluster(&f);
        assert_eq!(c.missing, vec![MISSING_CLASS]);
        assert!(!c.available);
    }

    #[test]
    fn unknown_facts_are_unconfirmed_not_missing() {
        let mut f = ready_cluster();
        f.controller_present = None;
        let c = csi_cluster(&f);
        assert!(!c.available);
        assert!(c.missing.is_empty());
        assert!(c.reason.contains("could not read"));
    }

    #[test]
    fn ready_cluster_needs_a_pvc_backed_machine() {
        let f = ready_cluster();
        assert!(csi_cluster(&f).available);
        let img = csi_machine(&f, &machine("Running", &[]));
        assert!(!img.available);
        assert_eq!(img.missing, vec![MISSING_PVC]);
        assert!(img.reason.contains("no PVC-backed volume"));
        assert!(!img.reason.contains("node-local image"));
        let pvc = csi_machine(&f, &machine("Running", &[("vdemo-root", Some("longhorn"))]));
        assert!(pvc.available);
    }

    #[test]
    fn pvc_on_local_path_in_a_ready_cluster_is_not_snapshot_capable() {
        let mut f = ready_cluster();
        f.storage_classes
            .push(sc("local-path", "rancher.io/local-path"));
        let m = csi_machine(&f, &machine("Running", &[("root", Some("local-path"))]));
        assert!(!m.available);
        assert_eq!(m.missing, vec![MISSING_DRIVER]);
    }

    #[test]
    fn image_booted_machine_on_k3s_keeps_the_cluster_reasons() {
        let c = csi_machine(&k3s_default(), &machine("Running", &[]));
        assert!(c.missing.contains(&MISSING_PVC) && c.missing.contains(&MISSING_CRDS));
        assert!(c.reason.contains("Missing:"));
    }

    #[test]
    fn checkpoint_rules() {
        assert!(checkpoint_machine(&machine("Running", &[])).available);
        assert!(checkpoint_machine(&machine("Paused", &[])).available);
        let stopped = checkpoint_machine(&machine("Stopped", &[]));
        assert!(!stopped.available);
        assert!(stopped.reason.contains("Start it first"));
        let mut fc = machine("Running", &[]);
        fc.backend = "firecracker".into();
        assert!(checkpoint_machine(&fc).reason.contains("Firecracker"));
    }

    #[test]
    fn choice_prefers_disk_then_checkpoint() {
        let ready = ready_cluster();
        let m = machine("Running", &[("c", Some("longhorn"))]);
        assert_eq!(
            choose(&csi_machine(&ready, &m), &checkpoint_machine(&m)),
            Mechanism::Disk
        );
        let img = machine("Running", &[]);
        assert_eq!(
            choose(
                &csi_machine(&k3s_default(), &img),
                &checkpoint_machine(&img)
            ),
            Mechanism::Checkpoint
        );
        let stopped = machine("Stopped", &[]);
        assert_eq!(
            choose(
                &csi_machine(&k3s_default(), &stopped),
                &checkpoint_machine(&stopped)
            ),
            Mechanism::None
        );
        // A PVC-backed Machine on a cluster without CSI still gets a checkpoint, never a doomed MachineSnapshot.
        let pvc = machine("Running", &[("c", Some("local-path"))]);
        assert_eq!(
            choose(
                &csi_machine(&k3s_default(), &pvc),
                &checkpoint_machine(&pvc)
            ),
            Mechanism::Checkpoint
        );
    }

    #[test]
    fn refusal_is_409_when_stopped_and_501_when_unsupported() {
        let stopped = machine("Stopped", &[]);
        let r = refusal(
            &csi_machine(&k3s_default(), &stopped),
            &checkpoint_machine(&stopped),
            &stopped,
        );
        assert_eq!(r.status, 409);
        assert!(r.fix.contains("Start Machine 'vdemo'"));
        let mut fc = machine("Running", &[]);
        fc.backend = "firecracker".into();
        let r = refusal(
            &csi_machine(&k3s_default(), &fc),
            &checkpoint_machine(&fc),
            &fc,
        );
        assert_eq!(r.status, 501);
        assert!(r.message().contains("external-snapshotter v8.2.0"));
    }

    #[test]
    fn snippet_matches_what_is_missing() {
        let all = install_snippet(&[
            MISSING_CRDS,
            MISSING_CONTROLLER,
            MISSING_DRIVER,
            MISSING_PVC,
        ]);
        assert!(all.contains("ref=$SNAP"));
        assert!(all.contains("helm install longhorn"));
        assert!(all.contains("kind: VolumeSnapshotClass"));
        assert!(all.contains("PVC-backed"));
        let class_only = install_snippet(&[MISSING_CLASS]);
        assert!(class_only.contains("VolumeSnapshotClass") && !class_only.contains("helm"));
        assert_eq!(install_snippet(&[]), "");
    }

    #[test]
    fn health_line_states() {
        let ok = health_line(&csi_cluster(&ready_cluster()));
        assert_eq!(ok.0, "ok");
        let warn = health_line(&csi_cluster(&k3s_default()));
        assert_eq!(warn.0, "warn");
        assert!(warn.1.contains("checkpoints still work"));
    }

    #[test]
    fn tags() {
        assert!(valid_tag("before-upgrade").is_ok());
        assert!(valid_tag("vdemo-snap-20261207-101500").is_ok());
        for bad in ["", "Upper", "a b", "-x", "x-", &"a".repeat(41), "a/b"] {
            assert!(valid_tag(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn machine_facts_from_a_machine() {
        let mut m = crate::kairon::Machine::new("vdemo", Default::default());
        m.metadata.namespace = Some("default".into());
        m.status = Some(crate::kairon::MachineStatus {
            phase: Some("Running".into()),
            backend: Some("QEMU".into()),
            ..Default::default()
        });
        let f = machine_facts(&m, &|_| None);
        assert!(f.claims.is_empty());
        assert_eq!((f.phase.as_str(), f.backend.as_str()), ("Running", "qemu"));
        m.spec.volumes = vec![crate::kairon::MachineVolume {
            name: "root".into(),
            claim_name: "vdemo-root".into(),
            ..Default::default()
        }];
        let f = machine_facts(&m, &|c| (c == "vdemo-root").then(|| "longhorn".to_string()));
        assert_eq!(
            f.claims,
            vec![("vdemo-root".to_string(), Some("longhorn".to_string()))]
        );
    }
}
