// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Bulk-migrate planning: map each discovered VM to a Kairon machine spec and say what does not
//! carry over. Pure: no network, no cluster. The plan hash covers the source, the options and
//! every item, so an inventory that changed after the dry run is caught at confirmation.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::model::{DiscoveredVm, Inventory};

pub const MAX_CPUS: u32 = 256;
pub const MAX_CONCURRENCY: usize = 16;
pub const DEFAULT_CONCURRENCY: usize = 2;
pub const LARGE_DISK_GIB: u64 = 2048;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PlanOptions {
    /// Namespace for the new Machines.
    pub namespace: String,
    /// Prepended to every machine name.
    pub name_prefix: String,
    /// VM names or ids to include; empty means every VM that is not a template.
    pub select: Vec<String>,
    /// Import mapping profile (`/import-mappings`) for networks and datastores.
    pub mapping: Option<String>,
    /// Machines created at once in a wave (1 to 16).
    pub concurrency: usize,
    /// Wave per VM name; others are wave 1. Waves run in ascending order.
    pub waves: BTreeMap<String, u32>,
    /// Import only the first disk of a multi-disk VM. Without it such a VM is blocked.
    pub allow_boot_disk_only: bool,
    /// Start the Machine after it is created.
    pub start: bool,
}

impl Default for PlanOptions {
    fn default() -> Self {
        Self {
            namespace: "default".into(),
            name_prefix: String::new(),
            select: Vec::new(),
            mapping: None,
            concurrency: DEFAULT_CONCURRENCY,
            waves: BTreeMap::new(),
            allow_boot_disk_only: false,
            start: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Issue {
    pub code: String,
    pub message: String,
}

fn issue(code: &str, message: impl Into<String>) -> Issue {
    Issue {
        code: code.to_string(),
        message: message.into(),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PlanItem {
    /// The VM's name on the source.
    pub vm: String,
    pub vm_id: String,
    /// The Kairon machine this becomes.
    pub machine: String,
    pub namespace: String,
    pub cpus: u32,
    /// Kubernetes quantity, e.g. `8Gi`.
    pub memory: String,
    pub boot_disk_gib: u64,
    pub extra_disks: usize,
    pub network: Option<String>,
    /// `linux`, `windows`, `unknown` or `unsupported`.
    pub os_family: String,
    /// Ask FluxVM to repair the guest offline (Windows virtio drivers, Linux initramfs).
    pub repair: bool,
    pub wave: u32,
    pub power_state: String,
    /// `ready` (waiting for an exported disk) or `blocked`.
    pub status: String,
    pub blockers: Vec<Issue>,
    pub warnings: Vec<Issue>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Summary {
    pub total: usize,
    pub ready: usize,
    pub blocked: usize,
    pub with_warnings: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Plan {
    pub source: String,
    pub kind: String,
    pub options: PlanOptions,
    pub items: Vec<PlanItem>,
    /// Selected names that matched no VM.
    pub unmatched: Vec<String>,
    pub summary: Summary,
    pub plan_hash: String,
    pub verified: String,
    pub note: String,
}

/// What an operator provides per VM before it can be created: where the exported disk is.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ExportRef {
    pub image_url: String,
    pub sha256: String,
    #[serde(default)]
    pub format: Option<String>,
}

pub fn confirmation_phrase(source: &str, n: usize) -> String {
    format!("migrate {n} vms from {source}")
}

fn dns_label(raw: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in raw.chars().flat_map(|c| c.to_lowercase()) {
        if c.is_ascii_alphanumeric() {
            out.push(c);
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
    }
    out.trim_matches('-').to_string()
}

fn memory_quantity(mib: u64) -> String {
    if mib > 0 && mib % 1024 == 0 {
        format!("{}Gi", mib / 1024)
    } else {
        format!("{mib}Mi")
    }
}

pub fn os_family(guest: &str) -> &'static str {
    let g = guest.to_ascii_lowercase();
    if g.is_empty() || g.starts_with("other") || g == "unknown" {
        return "unknown";
    }
    if [
        "darwin",
        "macos",
        "mac_os",
        "osx",
        "solaris",
        "netware",
        "os2",
        "openserver",
        "unixware",
        "sco",
        "esx",
        "vmkernel",
    ]
    .iter()
    .any(|k| g.contains(k))
    {
        return "unsupported";
    }
    if g.contains("win") {
        return "windows";
    }
    "linux"
}

fn old_windows(guest: &str) -> bool {
    let g = guest.to_ascii_lowercase();
    [
        "xp",
        "win2k",
        "2000",
        "2003",
        "nt4",
        "winnt",
        "win98",
        "win95",
        "winme",
        "windows_me",
        "windows_3",
    ]
    .iter()
    .any(|k| g.contains(k))
}

const KNOWN_NICS: [&str; 9] = [
    "virtio", "vmxnet3", "vmxnet2", "vmxnet", "e1000", "e1000e", "rtl8139", "pcnet", "sriov",
];

fn assess(vm: &DiscoveredVm, name: &str, opts: &PlanOptions, wave: u32) -> PlanItem {
    let mut blockers = Vec::new();
    let mut warnings = Vec::new();

    if vm.template {
        blockers.push(issue(
            "TEMPLATE",
            "this is a template; import it as a golden image rather than as a machine",
        ));
    }
    let family = os_family(&vm.guest_os);
    match family {
        "unsupported" => blockers.push(issue(
            "UNSUPPORTED_GUEST_OS",
            format!("guest OS {:?} does not run on KVM/Kairon", vm.guest_os),
        )),
        "unknown" => warnings.push(issue(
            "UNKNOWN_GUEST_OS",
            "the guest OS is not known; check it boots after import",
        )),
        "windows" => {
            if old_windows(&vm.guest_os) {
                blockers.push(issue(
                    "UNSUPPORTED_GUEST_OS",
                    format!("guest OS {:?} is too old for virtio drivers", vm.guest_os),
                ));
            } else {
                warnings.push(issue(
                    "WINDOWS_DRIVERS",
                    "Windows needs virtio drivers: repair is switched on so FluxVM injects them offline",
                ));
            }
        }
        _ => {}
    }

    if vm.cpus == 0 || vm.cpus > MAX_CPUS {
        blockers.push(issue(
            "CPU_COUNT",
            format!("{} vCPUs; Kairon takes 1 to {MAX_CPUS}", vm.cpus),
        ));
    }
    if vm.memory_mib == 0 {
        blockers.push(issue("MEMORY_UNKNOWN", "the memory size could not be read"));
    } else if vm.memory_mib > 4 * 1024 * 1024 {
        warnings.push(issue(
            "LARGE_MEMORY",
            "more than 4 TiB of memory; check the target node can hold it",
        ));
    }

    if vm.disks.is_empty() {
        blockers.push(issue(
            "NO_DISK",
            "no disk was found (or the config could not be read)",
        ));
    }
    for d in &vm.disks {
        if let Some(why) = &d.unsupported {
            blockers.push(issue(
                "UNSUPPORTED_DISK",
                format!("{}: {why} cannot be exported to an image", d.label),
            ));
        }
        if d.size_gib == 0 && d.unsupported.is_none() {
            warnings.push(issue(
                "DISK_SIZE_UNKNOWN",
                format!("{}: size not known", d.label),
            ));
        }
    }
    let usable: Vec<_> = vm
        .disks
        .iter()
        .filter(|d| d.unsupported.is_none())
        .collect();
    let extra = vm.disks.len().saturating_sub(1);
    if extra > 0 {
        if opts.allow_boot_disk_only {
            warnings.push(issue(
                "EXTRA_DISKS_DROPPED",
                format!(
                    "{extra} additional disk(s) are NOT imported; their data stays on the source"
                ),
            ));
        } else {
            blockers.push(issue(
                "MULTI_DISK",
                format!(
                    "{} disks; the import path lands one disk per machine. Set allow_boot_disk_only to import the first and leave the rest",
                    vm.disks.len()
                ),
            ));
        }
    }
    let boot = usable.first().map(|d| d.size_gib).unwrap_or(0);
    if boot > LARGE_DISK_GIB {
        warnings.push(issue(
            "LARGE_DISK",
            format!("boot disk is {boot} GiB; export and download will be slow"),
        ));
    }

    for n in &vm.nics {
        if !KNOWN_NICS.contains(&n.model.as_str()) {
            warnings.push(issue(
                "NIC_MODEL",
                format!(
                    "{}: NIC model {:?} is not known; it becomes virtio",
                    n.label, n.model
                ),
            ));
        }
    }
    if vm.nics.len() > 1 {
        warnings.push(issue(
            "MULTI_NIC",
            format!(
                "{} NICs; only the first NIC's network is mapped on import. Attach the others after import",
                vm.nics.len()
            ),
        ));
    }
    if vm.nics.is_empty() {
        warnings.push(issue(
            "NO_NIC",
            "no network adapter: the machine will have no network",
        ));
    }
    if vm.power_state == "on" {
        warnings.push(issue(
            "POWERED_ON",
            "powered on: export the disk from a snapshot or power the VM off first, or the copy is only crash-consistent",
        ));
    }
    if vm.firmware.as_deref() == Some("efi") {
        warnings.push(issue(
            "UEFI",
            "UEFI guest: check the converted image boots with UEFI firmware",
        ));
    }
    for n in &vm.notes {
        warnings.push(issue("SCAN_NOTE", n.clone()));
    }

    PlanItem {
        vm: vm.name.clone(),
        vm_id: vm.id.clone(),
        machine: name.to_string(),
        namespace: opts.namespace.clone(),
        cpus: vm.cpus,
        memory: memory_quantity(vm.memory_mib),
        boot_disk_gib: boot,
        extra_disks: extra,
        network: vm.nics.first().and_then(|n| n.network.clone()),
        os_family: family.to_string(),
        repair: family == "windows",
        wave,
        power_state: vm.power_state.clone(),
        status: if blockers.is_empty() {
            "ready"
        } else {
            "blocked"
        }
        .to_string(),
        blockers,
        warnings,
    }
}

fn hash_of(source: &str, kind: &str, opts: &PlanOptions, items: &[PlanItem]) -> String {
    let body = serde_json::json!({"source": source, "kind": kind, "options": opts, "items": items});
    let mut h = Sha256::new();
    h.update(serde_json::to_vec(&body).unwrap_or_default());
    format!("sha256:{}", hex::encode(h.finalize()))
}

/// Build the plan. Names are DNS-1123 labels (prefix + sanitized VM name), made unique.
pub fn build_plan(
    source: &str,
    kind: &str,
    inv: &Inventory,
    opts: &PlanOptions,
) -> Result<Plan, String> {
    if opts.concurrency == 0 || opts.concurrency > MAX_CONCURRENCY {
        return Err(format!("concurrency must be 1 to {MAX_CONCURRENCY}"));
    }
    let prefix = dns_label(&opts.name_prefix);
    let selected: BTreeSet<&str> = opts.select.iter().map(String::as_str).collect();
    let mut unmatched: Vec<String> = selected
        .iter()
        .filter(|s| !inv.vms.iter().any(|v| v.name == **s || v.id == **s))
        .map(|s| s.to_string())
        .collect();
    unmatched.sort();

    let mut used: BTreeSet<String> = BTreeSet::new();
    let mut items = Vec::new();
    for vm in &inv.vms {
        let pick = if selected.is_empty() {
            !vm.template
        } else {
            selected.contains(vm.name.as_str()) || selected.contains(vm.id.as_str())
        };
        if !pick {
            continue;
        }
        let mut base = dns_label(&vm.name);
        if base.is_empty() {
            base = format!("vm-{}", dns_label(&vm.id));
        }
        let mut name = if prefix.is_empty() {
            base.clone()
        } else {
            format!("{prefix}-{base}")
        };
        name.truncate(60);
        let name = name.trim_end_matches('-').to_string();
        let mut unique = name.clone();
        let mut n = 2;
        while !used.insert(unique.clone()) {
            unique = format!("{name}-{n}");
            n += 1;
        }
        let wave = opts.waves.get(&vm.name).copied().unwrap_or(1).max(1);
        items.push(assess(vm, &unique, opts, wave));
    }
    let summary = Summary {
        total: items.len(),
        ready: items.iter().filter(|i| i.status == "ready").count(),
        blocked: items.iter().filter(|i| i.status == "blocked").count(),
        with_warnings: items.iter().filter(|i| !i.warnings.is_empty()).count(),
    };
    Ok(Plan {
        plan_hash: hash_of(source, kind, opts, &items),
        source: source.to_string(),
        kind: kind.to_string(),
        options: opts.clone(),
        items,
        unmatched,
        summary,
        verified: super::VERIFIED.to_string(),
        note: super::VERIFIED_NOTE.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery::model::{DiscoveredDisk, DiscoveredNic};

    pub fn vm(id: &str, name: &str) -> DiscoveredVm {
        DiscoveredVm {
            id: id.into(),
            name: name.into(),
            power_state: "off".into(),
            cpus: 4,
            memory_mib: 8192,
            guest_os: "RHEL_9_64".into(),
            disks: vec![DiscoveredDisk {
                label: "d0".into(),
                size_gib: 40,
                bus: "scsi".into(),
                ..Default::default()
            }],
            nics: vec![DiscoveredNic {
                label: "n0".into(),
                network: Some("VM Network".into()),
                model: "vmxnet3".into(),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    fn inv(vms: Vec<DiscoveredVm>) -> Inventory {
        Inventory {
            vms,
            platform: "vcenter".into(),
            ..Default::default()
        }
    }

    fn plan(vms: Vec<DiscoveredVm>, o: PlanOptions) -> Plan {
        build_plan("dc1", "vcenter", &inv(vms), &o).unwrap()
    }

    fn codes(i: &PlanItem) -> Vec<&str> {
        i.blockers
            .iter()
            .chain(&i.warnings)
            .map(|x| x.code.as_str())
            .collect()
    }

    #[test]
    fn a_plain_linux_vm_is_ready_and_maps_to_a_machine_spec() {
        let p = plan(vec![vm("vm-1", "Web Server 01")], PlanOptions::default());
        let i = &p.items[0];
        assert_eq!(i.status, "ready");
        assert_eq!(i.machine, "web-server-01");
        assert_eq!((i.cpus, i.memory.as_str(), i.boot_disk_gib), (4, "8Gi", 40));
        assert_eq!(i.network.as_deref(), Some("VM Network"));
        assert!(!i.repair);
        assert_eq!(
            p.summary,
            Summary {
                total: 1,
                ready: 1,
                blocked: 0,
                with_warnings: 0
            }
        );
        assert!(p.plan_hash.starts_with("sha256:"));
        assert_eq!(p.verified, "fake-tested");
    }

    #[test]
    fn unsupported_guests_disks_and_sizes_block() {
        let mut mac = vm("1", "mac");
        mac.guest_os = "DARWIN_21_64".into();
        let mut nodisk = vm("2", "nodisk");
        nodisk.disks.clear();
        let mut raw = vm("3", "raw");
        raw.disks[0].unsupported = Some("host block device passthrough".into());
        let mut big = vm("4", "big");
        big.cpus = 512;
        let mut tpl = vm("5", "tpl");
        tpl.template = true;
        let mut xp = vm("6", "xp");
        xp.guest_os = "WINDOWS_XP".into();
        let p = plan(
            vec![mac, nodisk, raw, big, tpl, xp],
            PlanOptions {
                select: ["mac", "nodisk", "raw", "big", "tpl", "xp"]
                    .map(String::from)
                    .to_vec(),
                ..Default::default()
            },
        );
        assert!(p.items.iter().all(|i| i.status == "blocked"));
        let by = |n: &str| p.items.iter().find(|i| i.vm == n).unwrap();
        assert!(codes(by("mac")).contains(&"UNSUPPORTED_GUEST_OS"));
        assert!(codes(by("nodisk")).contains(&"NO_DISK"));
        assert!(codes(by("raw")).contains(&"UNSUPPORTED_DISK"));
        assert!(codes(by("big")).contains(&"CPU_COUNT"));
        assert!(codes(by("tpl")).contains(&"TEMPLATE"));
        assert!(codes(by("xp")).contains(&"UNSUPPORTED_GUEST_OS"));
        assert_eq!(p.summary.blocked, 6);
    }

    #[test]
    fn templates_are_left_out_unless_asked_for_by_name() {
        let mut tpl = vm("5", "tpl");
        tpl.template = true;
        let p = plan(vec![vm("1", "a"), tpl.clone()], PlanOptions::default());
        assert_eq!(p.items.len(), 1);
        let p = plan(
            vec![vm("1", "a"), tpl],
            PlanOptions {
                select: vec!["tpl".into()],
                ..Default::default()
            },
        );
        assert_eq!(p.items[0].status, "blocked");
    }

    #[test]
    fn multi_disk_blocks_unless_the_operator_accepts_leaving_data_behind() {
        let mut v = vm("1", "db");
        v.disks.push(DiscoveredDisk {
            label: "d1".into(),
            size_gib: 500,
            ..Default::default()
        });
        let p = plan(vec![v.clone()], PlanOptions::default());
        assert_eq!(p.items[0].status, "blocked");
        assert!(codes(&p.items[0]).contains(&"MULTI_DISK"));
        let p = plan(
            vec![v],
            PlanOptions {
                allow_boot_disk_only: true,
                ..Default::default()
            },
        );
        assert_eq!(p.items[0].status, "ready");
        assert!(codes(&p.items[0]).contains(&"EXTRA_DISKS_DROPPED"));
        assert_eq!(p.items[0].extra_disks, 1);
    }

    #[test]
    fn windows_gets_repair_and_a_driver_warning_and_running_vms_a_consistency_warning() {
        let mut w = vm("1", "win");
        w.guest_os = "WINDOWS_SERVER_2019_64".into();
        w.power_state = "on".into();
        w.firmware = Some("efi".into());
        w.nics.push(DiscoveredNic {
            label: "n1".into(),
            model: "weird".into(),
            ..Default::default()
        });
        let p = plan(vec![w], PlanOptions::default());
        let i = &p.items[0];
        assert_eq!(i.status, "ready");
        assert!(i.repair);
        for c in [
            "WINDOWS_DRIVERS",
            "POWERED_ON",
            "UEFI",
            "MULTI_NIC",
            "NIC_MODEL",
        ] {
            assert!(codes(i).contains(&c), "{c}");
        }
    }

    #[test]
    fn names_are_unique_dns_labels_with_an_optional_prefix() {
        let p = plan(
            vec![vm("1", "App_01"), vm("2", "app-01"), vm("3", "***")],
            PlanOptions {
                name_prefix: "Mig".into(),
                ..Default::default()
            },
        );
        let names: Vec<&str> = p.items.iter().map(|i| i.machine.as_str()).collect();
        assert_eq!(names, ["mig-app-01", "mig-app-01-2", "mig-vm-3"]);
    }

    #[test]
    fn selection_waves_and_unmatched_names() {
        let p = plan(
            vec![vm("vm-1", "a"), vm("vm-2", "b"), vm("vm-3", "c")],
            PlanOptions {
                select: vec!["a".into(), "vm-3".into(), "ghost".into()],
                waves: BTreeMap::from([("c".to_string(), 2)]),
                ..Default::default()
            },
        );
        assert_eq!(p.items.len(), 2);
        assert_eq!(p.unmatched, ["ghost"]);
        assert_eq!(p.items.iter().find(|i| i.vm == "c").unwrap().wave, 2);
    }

    #[test]
    fn the_hash_is_stable_and_changes_with_the_inventory_or_the_options() {
        let a = plan(vec![vm("1", "a")], PlanOptions::default());
        let b = plan(vec![vm("1", "a")], PlanOptions::default());
        assert_eq!(a.plan_hash, b.plan_hash);
        let mut changed = vm("1", "a");
        changed.cpus = 8;
        assert_ne!(
            a.plan_hash,
            plan(vec![changed], PlanOptions::default()).plan_hash
        );
        assert_ne!(
            a.plan_hash,
            plan(
                vec![vm("1", "a")],
                PlanOptions {
                    namespace: "prod".into(),
                    ..Default::default()
                }
            )
            .plan_hash
        );
        let other = build_plan(
            "dc2",
            "vcenter",
            &inv(vec![vm("1", "a")]),
            &PlanOptions::default(),
        )
        .unwrap();
        assert_ne!(a.plan_hash, other.plan_hash);
    }

    #[test]
    fn concurrency_is_bounded() {
        let bad = PlanOptions {
            concurrency: 0,
            ..Default::default()
        };
        assert!(build_plan("s", "vcenter", &inv(vec![]), &bad).is_err());
        let bad = PlanOptions {
            concurrency: 17,
            ..Default::default()
        };
        assert!(build_plan("s", "vcenter", &inv(vec![]), &bad).is_err());
    }

    #[test]
    fn memory_uses_gi_when_it_divides_evenly() {
        assert_eq!(memory_quantity(8192), "8Gi");
        assert_eq!(memory_quantity(1536), "1536Mi");
    }

    #[test]
    fn the_confirmation_phrase_names_the_count_and_source() {
        assert_eq!(confirmation_phrase("dc1", 3), "migrate 3 vms from dc1");
    }
}
