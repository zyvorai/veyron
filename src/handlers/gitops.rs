// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use crate::kube::types::VirtualMachine;
use crate::tui::colors::cli as color;
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Real disk size for a volume, or `None` when the VM object does not carry it
/// (PVC-backed and container disks have no size in the VM spec; it is never guessed).
fn disk_size(vm: &VirtualMachine, volume_name: &str) -> Option<String> {
    let vol = vm
        .spec
        .template
        .spec
        .volumes
        .as_ref()?
        .iter()
        .find(|v| v.name == volume_name)?;
    if let Some(e) = &vol.empty_disk {
        return Some(e.capacity.clone());
    }
    let dv = vol.data_volume.as_ref()?;
    vm.spec
        .data_volume_templates
        .as_ref()?
        .iter()
        .find(|t| t.metadata.as_ref().and_then(|m| m.name.as_deref()) == Some(dv.name.as_str()))?
        .spec
        .storage
        .as_ref()?
        .resources
        .as_ref()?
        .requests
        .as_ref()?
        .get("storage")
        .cloned()
}

/// Build the exported VeyronVM manifest for a VM. Fields the cluster object does
/// not carry are omitted rather than defaulted.
pub(crate) fn vm_manifest(vm: &VirtualMachine, default_ns: &str) -> Value {
    use crate::operator_crds::{CRDDiskSource, CRDDiskSpec};

    let vm_name = vm.metadata.name.as_deref().unwrap_or("unknown");
    let vm_namespace = vm.metadata.namespace.as_deref().unwrap_or(default_ns);
    let domain = &vm.spec.template.spec.domain;

    let cpu_cores = domain.cpu.as_ref().and_then(|c| c.cores);
    let memory_size = domain
        .memory
        .as_ref()
        .and_then(|m| m.guest.clone())
        .or_else(|| {
            domain
                .resources
                .requests
                .as_ref()
                .and_then(|r| r.get("memory"))
                .cloned()
        });
    let template_name = vm.metadata.labels.as_ref().and_then(|l| {
        l.get("veyron.io/template")
            .or_else(|| l.get("vm.kubevirt.io/template"))
            .cloned()
    });

    let mut disks: Vec<Value> = Vec::new();
    if let Some(disk_list) = domain.devices.as_ref().and_then(|d| d.disks.as_ref()) {
        for d in disk_list {
            let volume = vm
                .spec
                .template
                .spec
                .volumes
                .as_ref()
                .and_then(|vols| vols.iter().find(|v| v.name == d.name));
            if let Some(v) = volume {
                // cloud-init / sysprep media are not data disks
                if v.cloud_init_no_cloud.is_some()
                    || v.cloud_init_config_drive.is_some()
                    || v.sysprep.is_some()
                {
                    continue;
                }
            }
            let (source_type, src_name, image) = match volume {
                Some(v) if v.container_disk.is_some() => (
                    "containerDisk",
                    None,
                    v.container_disk.as_ref().map(|c| c.image.clone()),
                ),
                Some(v) if v.persistent_volume_claim.is_some() => (
                    "pvc",
                    v.persistent_volume_claim
                        .as_ref()
                        .map(|p| p.claim_name.clone()),
                    None,
                ),
                Some(v) if v.data_volume.is_some() => (
                    "dataVolume",
                    v.data_volume.as_ref().map(|p| p.name.clone()),
                    None,
                ),
                Some(v) if v.empty_disk.is_some() => ("blank", None, None),
                _ => ("unknown", None, None),
            };
            let spec = CRDDiskSpec {
                name: d.name.clone(),
                size: disk_size(vm, &d.name).unwrap_or_default(),
                storage_class: None,
                boot_order: d.boot_order.unwrap_or(0),
                source: CRDDiskSource {
                    source_type: source_type.to_string(),
                    name: src_name,
                    image,
                    namespace: None,
                    from_pvc: false,
                },
                device_type: "disk".to_string(),
                bus: d.disk.as_ref().and_then(|dd| dd.bus.clone()),
                cache: None,
                io: None,
            };
            let mut j = serde_json::to_value(&spec).unwrap_or(Value::Null);
            if spec.size.is_empty() {
                if let Some(o) = j.as_object_mut() {
                    o.remove("size");
                }
            }
            disks.push(j);
        }
    }

    let mut spec = serde_json::Map::new();
    if let Some(t) = template_name {
        spec.insert("template".into(), json!(t));
    }
    if let Some(c) = cpu_cores {
        spec.insert("cpu".into(), json!({ "cores": c }));
    }
    if let Some(m) = memory_size {
        spec.insert("memory".into(), json!({ "size": m }));
    }
    spec.insert("disks".into(), Value::Array(disks));

    json!({
        "apiVersion": "veyron.io/v1alpha1",
        "kind": "VeyronVM",
        "metadata": { "name": vm_name, "namespace": vm_namespace },
        "spec": Value::Object(spec),
    })
}

/// The manifests of the Machines in `namespace` (or `all`), as export writes and diff compares them.
async fn cluster_manifests(
    client: &crate::kube::KubeClient,
    namespace: &str,
) -> Result<Vec<Value>> {
    let machines = client.list_machines_strict(namespace).await?;
    Ok(machines
        .iter()
        .filter_map(|m| machine_manifest(m, namespace))
        .collect())
}

/// [`vm_manifest`] of a Machine, with the root disk made from `spec.image` put first: the
/// `VirtualMachine` view has no volume for it, so without this the export lost it.
fn machine_manifest(m: &crate::kairon::Machine, default_ns: &str) -> Option<Value> {
    use crate::operator_crds::{CRDDiskSource, CRDDiskSpec};

    let vm = crate::kairon::compat::machine_as_vm(m)?;
    let mut manifest = vm_manifest(&vm, default_ns);
    let Some(root) = crate::kairon::compat::image_root_disk(m) else {
        return Some(manifest);
    };
    let by_name = matches!(root.source_type, "dataSource");
    let spec = CRDDiskSpec {
        name: "root".into(),
        size: root.size.clone().unwrap_or_default(),
        storage_class: None,
        boot_order: 1,
        source: CRDDiskSource {
            source_type: root.source_type.to_string(),
            name: root.reference.clone().filter(|_| by_name),
            image: root.reference.filter(|_| !by_name),
            namespace: None,
            from_pvc: false,
        },
        device_type: "disk".to_string(),
        bus: None,
        cache: None,
        io: None,
    };
    let mut disk = serde_json::to_value(&spec).ok()?;
    if spec.size.is_empty() {
        disk.as_object_mut()?.remove("size");
    }
    manifest["spec"]["disks"].as_array_mut()?.insert(0, disk);
    Some(manifest)
}

/// Export the VMs of a namespace (or `all`) as VeyronVM CRD manifests to a directory.
pub async fn handle_gitops_export(directory: String, namespace: &str) -> Result<()> {
    use crate::kube::KubeClient;

    println!("{}", color::header("GitOps Export"));
    println!("  Directory: {}", color::value(&directory));
    println!("  Namespace: {}", color::value(namespace));
    println!();

    let client = KubeClient::new().await?;
    let manifests = cluster_manifests(&client, namespace).await?;

    if manifests.is_empty() {
        println!(
            "  {}",
            color::muted(&format!("No VMs found in namespace '{}'.", namespace))
        );
        return Ok(());
    }

    let dir_path = std::path::Path::new(&directory);
    if !dir_path.exists() {
        std::fs::create_dir_all(dir_path)?;
        println!(
            "  {}",
            color::info(&format!("Created directory: {}", directory))
        );
    }

    let mut exported_files = Vec::new();
    let mut namespaces = std::collections::BTreeSet::new();
    for manifest in &manifests {
        let vm_name = manifest["metadata"]["name"].as_str().unwrap_or("unknown");
        let vm_namespace = manifest["metadata"]["namespace"]
            .as_str()
            .unwrap_or(namespace);
        namespaces.insert(vm_namespace.to_string());
        let file_name = format!("{}-{}.yaml", vm_namespace, vm_name);
        std::fs::write(dir_path.join(&file_name), serde_yml::to_string(manifest)?)?;
        exported_files.push(file_name);
    }

    println!(
        "{}",
        color::success(&format!(
            "Exported {} VM(s) from namespace(s) {} as VeyronVM CRD manifests:",
            exported_files.len(),
            namespaces.into_iter().collect::<Vec<_>>().join(", ")
        ))
    );
    for f in &exported_files {
        println!("  - {}", color::value(f));
    }
    println!();
    println!(
        "{}",
        color::info(
            "Fields the cluster object does not carry (e.g. PVC disk size) are omitted, not guessed."
        )
    );
    Ok(())
}

fn scalar(v: &Value) -> String {
    v.to_string()
}

fn flatten(v: &Value, prefix: &str, out: &mut BTreeMap<String, Value>) {
    match v {
        Value::Object(m) => {
            for (k, x) in m {
                let p = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                flatten(x, &p, out);
            }
        }
        Value::Array(a) => {
            for (i, x) in a.iter().enumerate() {
                flatten(x, &format!("{prefix}[{i}]"), out);
            }
        }
        Value::Null => {}
        _ => {
            out.insert(prefix.to_string(), v.clone());
        }
    }
}

/// Field-level differences between two JSON documents (nulls count as absent).
pub(crate) fn diff_lines(a_label: &str, a: &Value, b_label: &str, b: &Value) -> Vec<String> {
    let (mut fa, mut fb) = (BTreeMap::new(), BTreeMap::new());
    flatten(a, "", &mut fa);
    flatten(b, "", &mut fb);
    let mut lines = Vec::new();
    for (k, va) in &fa {
        match fb.get(k) {
            Some(vb) if vb == va => {}
            Some(vb) => lines.push(format!(
                "{k}: {a_label}={} {b_label}={}",
                scalar(va),
                scalar(vb)
            )),
            None => lines.push(format!("{k}: only in {a_label} ({})", scalar(va))),
        }
    }
    for (k, vb) in &fb {
        if !fa.contains_key(k) {
            lines.push(format!("{k}: only in {b_label} ({})", scalar(vb)));
        }
    }
    lines
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct DriftReport {
    pub synced: Vec<String>,
    pub changed: Vec<(String, Vec<String>)>,
    pub cluster_only: Vec<String>,
    pub dir_only: Vec<String>,
}

impl DriftReport {
    pub fn has_drift(&self) -> bool {
        !(self.changed.is_empty() && self.cluster_only.is_empty() && self.dir_only.is_empty())
    }
}

/// Compare cluster manifests with directory manifests, both keyed `namespace/name`.
pub(crate) fn compute_drift(
    cluster: &BTreeMap<String, Value>,
    dir: &BTreeMap<String, Value>,
) -> DriftReport {
    let mut r = DriftReport::default();
    for (key, c) in cluster {
        match dir.get(key) {
            None => r.cluster_only.push(key.clone()),
            Some(d) => {
                let lines = diff_lines("file", &d["spec"], "cluster", &c["spec"]);
                if lines.is_empty() {
                    r.synced.push(key.clone());
                } else {
                    r.changed.push((key.clone(), lines));
                }
            }
        }
    }
    for key in dir.keys() {
        if !cluster.contains_key(key) {
            r.dir_only.push(key.clone());
        }
    }
    r
}

/// Read every VeyronVM manifest in `dir`, keyed `namespace/name`. Files of other
/// kinds, or in another namespace than `namespace` (unless `all`), are skipped.
/// An unreadable or unparseable YAML file is an error.
pub(crate) fn load_dir_manifests(
    dir: &std::path::Path,
    namespace: &str,
) -> Result<BTreeMap<String, Value>> {
    if !dir.is_dir() {
        bail!(
            "directory '{}' does not exist. Run 'veyron gitops-export' first.",
            dir.display()
        );
    }
    let mut out = BTreeMap::new();
    let mut paths: Vec<_> = std::fs::read_dir(dir)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .map(|e| e == "yaml" || e == "yml")
                .unwrap_or(false)
        })
        .collect();
    paths.sort();
    for path in paths {
        let text = std::fs::read_to_string(&path)
            .map_err(|e| anyhow::anyhow!("cannot read {}: {e}", path.display()))?;
        let doc: Value = serde_yml::from_str(&text)
            .map_err(|e| anyhow::anyhow!("cannot parse {}: {e}", path.display()))?;
        if doc["kind"].as_str() != Some("VeyronVM") {
            continue;
        }
        let Some(name) = doc["metadata"]["name"].as_str() else {
            bail!("{} has no metadata.name", path.display());
        };
        let ns = match doc["metadata"]["namespace"].as_str() {
            Some(n) => n.to_string(),
            None if namespace != "all" => namespace.to_string(),
            None => bail!(
                "{} has no metadata.namespace (needed with --namespace all)",
                path.display()
            ),
        };
        if namespace != "all" && ns != namespace {
            continue;
        }
        let key = format!("{ns}/{name}");
        if out.insert(key.clone(), doc).is_some() {
            bail!(
                "{key} is defined in more than one file in {}",
                dir.display()
            );
        }
    }
    Ok(out)
}

/// Compare exported manifests with the live VMs, field by field.
pub async fn handle_gitops_diff(directory: String, namespace: &str, exit_code: bool) -> Result<()> {
    use crate::kube::KubeClient;

    println!("{}", color::header("GitOps Diff"));

    let dir_manifests = load_dir_manifests(std::path::Path::new(&directory), namespace)?;
    let client = KubeClient::new().await?;
    let mut cluster = BTreeMap::new();
    for m in cluster_manifests(&client, namespace).await? {
        let key = format!(
            "{}/{}",
            m["metadata"]["namespace"].as_str().unwrap_or(namespace),
            m["metadata"]["name"].as_str().unwrap_or("unknown")
        );
        cluster.insert(key, m);
    }

    let report = compute_drift(&cluster, &dir_manifests);
    print_drift(&report);
    if exit_code && report.has_drift() {
        bail!(
            "drift detected: {} changed, {} cluster only, {} directory only",
            report.changed.len(),
            report.cluster_only.len(),
            report.dir_only.len()
        );
    }
    Ok(())
}

fn print_drift(r: &DriftReport) {
    println!("  Synced:       {} VMs", r.synced.len());
    if !r.changed.is_empty() {
        println!(
            "  {}",
            color::warning(&format!(
                "Changed: {} VMs differ from the files",
                r.changed.len()
            ))
        );
        for (key, lines) in &r.changed {
            println!("    ~ {}", color::vm_name(key));
            for l in lines {
                println!("        {l}");
            }
        }
    }
    if !r.cluster_only.is_empty() {
        println!(
            "  {}",
            color::warning(&format!(
                "Cluster only: {} VMs (not exported)",
                r.cluster_only.len()
            ))
        );
        for k in &r.cluster_only {
            println!("    + {}", color::vm_name(k));
        }
    }
    if !r.dir_only.is_empty() {
        println!(
            "  {}",
            color::warning(&format!(
                "Directory only: {} manifests (not in cluster)",
                r.dir_only.len()
            ))
        );
        for k in &r.dir_only {
            println!("    - {k}");
        }
    }
    if !r.has_drift() {
        println!("  {}", color::success("All VMs are in sync"));
    }
}

/// Show GitOps status: VM count in the namespace and YAML manifest counts in the
/// conventional directories (no Argo CD / Flux detection).
pub async fn handle_gitops_status(namespace: &str) -> Result<()> {
    use crate::kube::KubeClient;

    println!("{}", color::header("GitOps Status"));

    let client = KubeClient::new().await?;
    let vms = client.list_vms(namespace).await?;

    println!("  Namespace: {}", color::value(namespace));
    println!("  VMs:       {}", color::value(&vms.len().to_string()));

    let mut found = false;
    for dir in &[".", "deploy", "manifests", "gitops"] {
        let n = yaml_count(std::path::Path::new(dir));
        if n > 0 {
            found = true;
            println!("  Manifests: {} YAML files in {}/", n, dir);
        }
    }
    if !found {
        println!(
            "  Manifests: {}",
            color::muted("no YAML files in ., deploy/, manifests/ or gitops/")
        );
    }
    Ok(())
}

fn yaml_count(path: &std::path::Path) -> usize {
    std::fs::read_dir(path)
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| {
                    e.path()
                        .extension()
                        .map(|ext| ext == "yaml" || ext == "yml")
                        .unwrap_or(false)
                })
                .count()
        })
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    #[test]
    fn export_keeps_the_root_disk_made_from_the_image() {
        let m: crate::kairon::Machine = serde_json::from_value(serde_json::json!({
            "apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "Machine",
            "metadata": {"name": "web", "namespace": "prod"},
            "spec": {"image": {"source": {"oci": "reg/ubuntu:24"}, "diskSize": "20Gi"},
                     "disks": [{"name": "data", "claimName": "web-data"}]}
        }))
        .unwrap();
        let out = super::machine_manifest(&m, "prod").unwrap();
        let disks = out["spec"]["disks"].as_array().unwrap();
        assert_eq!(disks.len(), 2, "{out}");
        assert_eq!(disks[0]["source"]["image"], "reg/ubuntu:24");
        assert_eq!(disks[0]["size"], "20Gi");
        assert_eq!(disks[1]["source"]["name"], "web-data");
    }

    use super::*;

    fn vm(json: Value) -> VirtualMachine {
        serde_json::from_value(json).expect("vm json")
    }

    fn sample_vm() -> VirtualMachine {
        vm(json!({
            "metadata": {"name": "web", "namespace": "prod"},
            "spec": {
                "dataVolumeTemplates": [{
                    "metadata": {"name": "web-root"},
                    "spec": {"storage": {"resources": {"requests": {"storage": "40Gi"}}}}
                }],
                "template": {"spec": {
                    "domain": {
                        "resources": {"requests": {"memory": "4Gi"}},
                        "cpu": {"cores": 2},
                        "devices": {"disks": [
                            {"name": "root", "bootOrder": 1, "disk": {"bus": "virtio"}},
                            {"name": "scratch", "disk": {}},
                            {"name": "pvcdisk", "disk": {}},
                            {"name": "ci", "disk": {}}
                        ]}
                    },
                    "volumes": [
                        {"name": "root", "dataVolume": {"name": "web-root"}},
                        {"name": "scratch", "emptyDisk": {"capacity": "5Gi"}},
                        {"name": "pvcdisk", "persistentVolumeClaim": {"claimName": "shared"}},
                        {"name": "ci", "cloudInitNoCloud": {"userData": "x"}}
                    ]
                }}
            }
        }))
    }

    #[test]
    fn manifest_uses_real_sizes_and_omits_unknown() {
        let m = vm_manifest(&sample_vm(), "default");
        assert_eq!(m["metadata"]["namespace"], "prod");
        assert_eq!(m["spec"]["cpu"]["cores"], 2);
        assert_eq!(m["spec"]["memory"]["size"], "4Gi");
        assert!(m["spec"].get("template").is_none(), "no null template");
        let disks = m["spec"]["disks"].as_array().unwrap();
        assert_eq!(disks.len(), 3, "cloud-init disk skipped");
        assert_eq!(disks[0]["size"], "40Gi");
        assert_eq!(disks[1]["size"], "5Gi");
        assert!(disks[2].get("size").is_none(), "pvc size is not guessed");
        assert_eq!(disks[2]["source"]["name"], "shared");
    }

    #[test]
    fn manifest_omits_cpu_and_memory_when_absent() {
        let v = vm(json!({
            "metadata": {"name": "bare"},
            "spec": {"template": {"spec": {"domain": {"resources": {}}}}}
        }));
        let m = vm_manifest(&v, "ns1");
        assert_eq!(m["metadata"]["namespace"], "ns1");
        assert!(m["spec"].get("cpu").is_none());
        assert!(m["spec"].get("memory").is_none());
    }

    #[test]
    fn diff_lines_reports_changes() {
        let a = json!({"cpu": {"cores": 2}, "gone": 1, "n": null});
        let b = json!({"cpu": {"cores": 4}, "new": "x"});
        let lines = diff_lines("file", &a, "cluster", &b);
        assert_eq!(
            lines,
            vec![
                "cpu.cores: file=2 cluster=4".to_string(),
                "gone: only in file (1)".to_string(),
                "new: only in cluster (\"x\")".to_string(),
            ]
        );
        assert!(diff_lines("a", &a, "b", &a).is_empty());
    }

    #[test]
    fn drift_after_fresh_export_is_clean() {
        let m = vm_manifest(&sample_vm(), "default");
        let mut c = BTreeMap::new();
        c.insert("prod/web".to_string(), m.clone());
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("prod-web.yaml"),
            serde_yml::to_string(&m).unwrap(),
        )
        .unwrap();
        let d = load_dir_manifests(tmp.path(), "prod").unwrap();
        let r = compute_drift(&c, &d);
        assert!(!r.has_drift(), "{r:?}");
        assert_eq!(r.synced, vec!["prod/web".to_string()]);
    }

    #[test]
    fn drift_detects_changed_cluster_only_dir_only() {
        let m = vm_manifest(&sample_vm(), "default");
        let mut edited = m.clone();
        edited["spec"]["cpu"]["cores"] = json!(8);
        let mut c = BTreeMap::new();
        c.insert("prod/web".to_string(), m.clone());
        c.insert("prod/extra".to_string(), m.clone());
        let mut d = BTreeMap::new();
        d.insert("prod/web".to_string(), edited);
        d.insert("prod/old".to_string(), m);
        let r = compute_drift(&c, &d);
        assert!(r.has_drift());
        assert_eq!(r.changed.len(), 1);
        assert_eq!(
            r.changed[0].1,
            vec!["cpu.cores: file=8 cluster=2".to_string()]
        );
        assert_eq!(r.cluster_only, vec!["prod/extra".to_string()]);
        assert_eq!(r.dir_only, vec!["prod/old".to_string()]);
    }

    #[test]
    fn load_dir_errors_and_filters() {
        let tmp = tempfile::tempdir().unwrap();
        let missing = tmp.path().join("nope");
        let e = load_dir_manifests(&missing, "default")
            .unwrap_err()
            .to_string();
        assert!(e.contains("does not exist"), "{e}");

        let doc = |ns: &str, kind: &str| {
            format!("kind: {kind}\nmetadata:\n  name: a\n  namespace: {ns}\nspec: {{}}\n")
        };
        std::fs::write(tmp.path().join("a.yaml"), doc("x", "VeyronVM")).unwrap();
        std::fs::write(tmp.path().join("b.yml"), doc("y", "VeyronVM")).unwrap();
        std::fs::write(tmp.path().join("c.yaml"), doc("x", "ConfigMap")).unwrap();
        std::fs::write(tmp.path().join("notes.txt"), "{{{").unwrap();
        let only_x = load_dir_manifests(tmp.path(), "x").unwrap();
        assert_eq!(only_x.keys().collect::<Vec<_>>(), vec!["x/a"]);
        let all = load_dir_manifests(tmp.path(), "all").unwrap();
        assert_eq!(all.len(), 2);

        std::fs::write(tmp.path().join("bad.yaml"), "a: [unclosed").unwrap();
        let e = load_dir_manifests(tmp.path(), "x").unwrap_err().to_string();
        assert!(e.contains("cannot parse"), "{e}");
    }

    #[test]
    fn load_dir_rejects_duplicates_and_nameless() {
        let tmp = tempfile::tempdir().unwrap();
        let doc = "kind: VeyronVM\nmetadata:\n  name: a\n  namespace: x\n";
        std::fs::write(tmp.path().join("1.yaml"), doc).unwrap();
        std::fs::write(tmp.path().join("2.yaml"), doc).unwrap();
        let e = load_dir_manifests(tmp.path(), "x").unwrap_err().to_string();
        assert!(e.contains("more than one file"), "{e}");
        std::fs::remove_file(tmp.path().join("2.yaml")).unwrap();
        std::fs::write(tmp.path().join("1.yaml"), "kind: VeyronVM\nmetadata: {}\n").unwrap();
        let e = load_dir_manifests(tmp.path(), "x").unwrap_err().to_string();
        assert!(e.contains("no metadata.name"), "{e}");
    }

    #[test]
    fn yaml_count_counts_only_yaml() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("a.yaml"), "").unwrap();
        std::fs::write(tmp.path().join("b.yml"), "").unwrap();
        std::fs::write(tmp.path().join("c.txt"), "").unwrap();
        assert_eq!(yaml_count(tmp.path()), 2);
        assert_eq!(yaml_count(&tmp.path().join("missing")), 0);
    }
}
