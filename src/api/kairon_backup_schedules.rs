// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Scheduled backups as Kairon `MachineBackupPolicy` objects. kairon-controller runs them
//! (incremental S3 backups, experimental in Kairon) and applies retention; Veyron creates,
//! lists and deletes them, and refuses one whose prerequisites it can see are missing.
//!
//! A schedule made here covers one Machine, selected by the label
//! `veyron.io/backup-schedule=<schedule name>`.

use crate::kairon::{LABEL_MANAGED_BY, Machine};
use crate::kube::KubeClient;
use anyhow::{Result, anyhow, bail};
use k8s_openapi::api::core::v1::{Node, Secret};
use kube::Api;
use kube::api::{
    ApiResource, DeleteParams, DynamicObject, GroupVersionKind, ListParams, Patch, PatchParams,
    PostParams,
};
use serde::Deserialize;
use serde_json::{Value, json};

pub const LABEL_SCHEDULE: &str = "veyron.io/backup-schedule";
/// Node label kairon-node sets when its FluxVM can take incremental S3 backups.
const CBT_NODE_LABEL: &str = "kairon.zyvor.dev/cbt";
/// kairon-node reads no Secret for a backup unless it carries this label.
const CREDENTIALS_LABEL: &str = "kairon.zyvor.dev/backup-credentials";
const MIN_EVERY_SECS: u64 = 300;
const DEFAULT_FULL_EVERY: &str = "168h";

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleRequest {
    pub namespace: String,
    pub vm_name: String,
    /// Name of the schedule; `<vm_name>-backup` when omitted.
    #[serde(default)]
    pub name: Option<String>,
    /// Time between backups, e.g. `1h` or `1d`; at least `5m`.
    pub every: String,
    /// Time between full backups; `168h` when omitted.
    pub full_every: Option<String>,
    /// Newest backup of each of the last N hours, days and months to keep. All zero keeps all.
    #[serde(default)]
    pub keep_hourly: u32,
    #[serde(default)]
    pub keep_daily: u32,
    #[serde(default)]
    pub keep_monthly: u32,
    pub s3: S3Target,
    /// Secret holding the AES key; backups are not encrypted by Kairon when omitted.
    pub encryption_key_secret: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct S3Target {
    pub endpoint: String,
    pub bucket: String,
    pub region: Option<String>,
    pub prefix: Option<String>,
    pub credentials_secret: String,
}

impl ScheduleRequest {
    /// The schedule's object name, which is also its selector label value.
    pub fn schedule_name(&self) -> String {
        match self.name.as_deref().filter(|n| !n.is_empty()) {
            Some(n) => n.to_string(),
            None => schedule_name(&self.vm_name),
        }
    }
}

fn invalid(message: impl std::fmt::Display) -> anyhow::Error {
    anyhow!("{message} (invalid)")
}

fn conflict(message: impl std::fmt::Display) -> anyhow::Error {
    anyhow!("{message} (conflict)")
}

/// Seconds of a duration Kairon's CRD accepts: whole days (`30d`) or `1h30m`-style parts.
pub(crate) fn duration_secs(text: &str) -> Option<u64> {
    if let Some(days) = text.strip_suffix('d') {
        return days.parse::<u64>().ok()?.checked_mul(86_400);
    }
    let mut total = 0u64;
    let mut digits = String::new();
    for c in text.chars() {
        if c.is_ascii_digit() {
            digits.push(c);
            continue;
        }
        let unit = match c {
            'h' => 3600,
            'm' => 60,
            's' => 1,
            _ => return None,
        };
        let n = digits.parse::<u64>().ok()?;
        total = total.checked_add(n.checked_mul(unit)?)?;
        digits.clear();
    }
    (digits.is_empty() && !text.is_empty()).then_some(total)
}

fn is_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 253
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '.')
}

/// The same rules Kairon applies (`MachineBackupPolicySpec.Validate`), so a mistake is reported
/// before anything is created.
pub fn validate(req: &ScheduleRequest) -> Result<()> {
    if !is_name(&req.namespace) || !is_name(&req.vm_name) {
        return Err(invalid("namespace and vm_name must be Kubernetes names"));
    }
    if let Some(name) = req.name.as_deref().filter(|n| !n.is_empty()) {
        let edge =
            |c: Option<char>| c.is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
        if name.len() > 63
            || !is_name(name)
            || name.contains('.')
            || !edge(name.chars().next())
            || !edge(name.chars().last())
        {
            return Err(invalid(
                "the schedule name must be at most 63 characters of a-z, 0-9 and -, starting and ending with a letter or digit",
            ));
        }
    }
    let every =
        duration_secs(&req.every).ok_or_else(|| invalid("every must look like 30m, 6h or 1d"))?;
    if every < MIN_EVERY_SECS {
        return Err(invalid("every must be at least 5m"));
    }
    let full = req.full_every.as_deref().unwrap_or(DEFAULT_FULL_EVERY);
    let full =
        duration_secs(full).ok_or_else(|| invalid("full_every must look like 7d or 168h"))?;
    if full < every {
        return Err(invalid("full_every must not be shorter than every"));
    }
    let s3 = &req.s3;
    let host = s3
        .endpoint
        .strip_prefix("https://")
        .or_else(|| s3.endpoint.strip_prefix("http://"))
        .ok_or_else(|| invalid("the S3 endpoint must be an http(s) URL"))?;
    if host.is_empty() || host.split('/').next().is_some_and(|h| h.contains('@')) {
        return Err(invalid(
            "the S3 endpoint needs a host and must not carry credentials",
        ));
    }
    if s3.bucket.trim().is_empty() {
        return Err(invalid("the S3 bucket is required"));
    }
    if let Some(prefix) = s3.prefix.as_deref().filter(|p| !p.is_empty()) {
        let segment = |s: &str| {
            !s.is_empty()
                && s != "."
                && s != ".."
                && s.len() <= 128
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
        };
        if !prefix.split('/').all(segment) {
            return Err(invalid(
                "the S3 prefix may use only A-Z a-z 0-9 . _ - and /",
            ));
        }
    }
    for secret in std::iter::once(&s3.credentials_secret).chain(&req.encryption_key_secret) {
        if !is_name(secret) {
            return Err(invalid("a Secret name is required"));
        }
    }
    Ok(())
}

/// Schedule name for a Machine; it is used as a label value, so at most 63 characters.
pub fn schedule_name(vm: &str) -> String {
    let stem: String = vm.chars().take(56).collect();
    format!("{}-backup", stem.trim_end_matches(['-', '.']))
}

/// The `MachineBackupPolicy` for a request that passed [`validate`].
pub fn policy_manifest(req: &ScheduleRequest) -> Value {
    let name = req.schedule_name();
    let mut s3 = json!({
        "endpoint": req.s3.endpoint,
        "bucket": req.s3.bucket,
        "credentialsSecretRef": req.s3.credentials_secret,
    });
    for (key, value) in [("region", &req.s3.region), ("prefix", &req.s3.prefix)] {
        if let Some(v) = value.as_deref().filter(|v| !v.is_empty()) {
            s3[key] = json!(v);
        }
    }
    let mut spec = json!({
        "selector": { LABEL_SCHEDULE: name },
        "incrementalEvery": req.every,
        "fullEvery": req.full_every.as_deref().unwrap_or(DEFAULT_FULL_EVERY),
        "target": { "s3": s3 },
        "retention": {
            "hourly": req.keep_hourly,
            "daily": req.keep_daily,
            "monthly": req.keep_monthly,
        },
    });
    if let Some(key) = &req.encryption_key_secret {
        spec["encryption"] = json!({ "keySecretRef": key });
    }
    json!({
        "apiVersion": "kairon.zyvor.dev/v1beta1",
        "kind": "MachineBackupPolicy",
        "metadata": {
            "name": name,
            "namespace": req.namespace,
            "labels": { LABEL_MANAGED_BY: "veyron" },
        },
        "spec": spec,
    })
}

/// Why a Secret cannot serve a backup, if it cannot.
fn secret_problem(secret: Option<&Secret>, name: &str, keys: &[&str]) -> Option<String> {
    let Some(secret) = secret else {
        return Some(format!("Secret '{name}' does not exist in this namespace"));
    };
    let labelled = secret
        .metadata
        .labels
        .as_ref()
        .and_then(|l| l.get(CREDENTIALS_LABEL))
        .is_some_and(|v| v == "true");
    if !labelled {
        return Some(format!(
            "Secret '{name}' needs the label {CREDENTIALS_LABEL}=true, or Kairon will not read it"
        ));
    }
    let has = |k: &str| {
        secret.data.as_ref().is_some_and(|d| d.contains_key(k))
            || secret
                .string_data
                .as_ref()
                .is_some_and(|d| d.contains_key(k))
    };
    let missing: Vec<&str> = keys.iter().copied().filter(|k| !has(k)).collect();
    (!missing.is_empty()).then(|| format!("Secret '{name}' is missing {}", missing.join(", ")))
}

/// Why Kairon would skip this Machine (`runBackupPolicy`), if it would.
fn machine_problem(m: &Machine, capable_nodes: &[String]) -> Option<String> {
    if !m.spec.volumes.is_empty() {
        return Some(format!(
            "Machine '{}' boots from volumes; Kairon's S3 backups cover only image-booted Machines",
            m.name()
        ));
    }
    let Some(node) = m.spec.node_name.as_deref().filter(|n| !n.is_empty()) else {
        return Some(format!("Machine '{}' is not on a node yet", m.name()));
    };
    (!capable_nodes.iter().any(|n| n == node)).then(|| {
        format!(
            "node '{node}' is not labelled {CBT_NODE_LABEL}=true, so its FluxVM cannot take S3 backups"
        )
    })
}

fn policies(c: &KubeClient, ns: Option<&str>) -> Api<DynamicObject> {
    let gvk = GroupVersionKind::gvk("kairon.zyvor.dev", "v1beta1", "MachineBackupPolicy");
    let resource = ApiResource::from_gvk_with_plural(&gvk, "machinebackuppolicies");
    match ns {
        Some(ns) => Api::namespaced_with(c.client(), ns, &resource),
        None => Api::all_with(c.client(), &resource),
    }
}

async fn capable_nodes(c: &KubeClient) -> Result<Vec<String>> {
    Ok(Api::<Node>::all(c.client())
        .list(&ListParams::default().labels(&format!("{CBT_NODE_LABEL}=true")))
        .await?
        .items
        .into_iter()
        .filter_map(|n| n.metadata.name)
        .collect())
}

/// One schedule as the API reports it.
pub fn row(p: &DynamicObject) -> Value {
    let spec = |path: &str| p.data.pointer(&format!("/spec{path}")).cloned();
    let machines = p
        .data
        .pointer("/status/machines")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let text = |m: &Value, k: &str| m.get(k).and_then(Value::as_str).map(str::to_string);
    // RFC 3339 UTC timestamps sort as text.
    let last_backup = machines
        .iter()
        .flat_map(|m| [text(m, "lastFull"), text(m, "lastIncremental")])
        .flatten()
        .max();
    let next_run = machines.iter().filter_map(|m| text(m, "nextRun")).min();
    let problems: Vec<String> = machines
        .iter()
        .flat_map(|m| {
            let name = text(m, "machineName").unwrap_or_default();
            [text(m, "skipped"), text(m, "lastError")]
                .into_iter()
                .flatten()
                .map(move |why| format!("{name}: {why}"))
        })
        .collect();
    json!({
        "name": p.metadata.name,
        "namespace": p.metadata.namespace,
        "machines": machines.iter().filter_map(|m| text(m, "machineName")).collect::<Vec<_>>(),
        "selector": spec("/selector"),
        "every": spec("/incrementalEvery"),
        "full_every": spec("/fullEvery"),
        "retention": spec("/retention"),
        "bucket": spec("/target/s3/bucket"),
        "prefix": spec("/target/s3/prefix"),
        "encrypted": spec("/encryption").is_some(),
        "suspended": spec("/suspend").and_then(|v| v.as_bool()).unwrap_or(false),
        "last_backup": last_backup,
        "next_run": next_run,
        "problems": problems,
    })
}

/// What Veyron can and cannot tell about whether schedules can work here.
fn prerequisites(installed: bool, capable: Option<usize>) -> Value {
    let mut missing = Vec::new();
    if !installed {
        missing.push("Kairon's MachineBackupPolicy CRD is not installed.".to_string());
    }
    if capable == Some(0) {
        missing.push(format!(
            "No node is labelled {CBT_NODE_LABEL}=true: kairon-node found no FluxVM that can take S3 backups (QEMU 5.1 or newer)."
        ));
    }
    json!({
        "installed": installed,
        "capable_nodes": capable,
        "missing": missing,
        "notes": [
            "You need an S3-compatible bucket and, in the Machine's namespace, a Secret with accessKeyId and secretAccessKey labelled kairon.zyvor.dev/backup-credentials=true.",
            "Kairon must be installed with node.cbtBackup.enabled=true so kairon-node can read that Secret. Veyron cannot check this.",
            "Only Machines that boot from an image are covered. Kairon marks these backups experimental.",
        ],
    })
}

fn not_installed(e: &kube::Error) -> bool {
    matches!(e, kube::Error::Api(ae) if ae.code == 404)
}

pub async fn list(c: &KubeClient, scope_ns: &str) -> Result<Value> {
    let ns = (scope_ns != "all").then_some(scope_ns);
    let (installed, rows) = match policies(c, ns).list(&ListParams::default()).await {
        Ok(l) => (true, l.items.iter().map(row).collect::<Vec<_>>()),
        Err(e) if not_installed(&e) => (false, Vec::new()),
        Err(e) => return Err(e.into()),
    };
    // Unknown, not zero, when nodes cannot be listed.
    let capable = capable_nodes(c).await.ok().map(|n| n.len());
    Ok(json!({
        "schedules": rows,
        "prerequisites": prerequisites(installed, capable),
    }))
}

pub async fn create(c: &KubeClient, req: &ScheduleRequest) -> Result<Value> {
    validate(req)?;
    let (ns, vm) = (req.namespace.as_str(), req.vm_name.as_str());
    let machines = Api::<Machine>::namespaced(c.client(), ns);
    let machine = machines.get(vm).await?;
    if let Some(why) = machine_problem(&machine, &capable_nodes(c).await?) {
        return Err(conflict(why));
    }
    let secrets = Api::<Secret>::namespaced(c.client(), ns);
    let wanted = std::iter::once((
        &req.s3.credentials_secret,
        &["accessKeyId", "secretAccessKey"][..],
    ))
    .chain(req.encryption_key_secret.iter().map(|k| (k, &["key"][..])));
    for (name, keys) in wanted {
        let secret = secrets.get_opt(name).await?;
        if let Some(why) = secret_problem(secret.as_ref(), name, keys) {
            return Err(conflict(why));
        }
    }

    let name = req.schedule_name();
    let existing = policies(c, Some(ns));
    // A Machine carries one schedule label, so a second schedule would silently detach the first.
    if let Some(other) = machine
        .metadata
        .labels
        .as_ref()
        .and_then(|l| l.get(LABEL_SCHEDULE))
    {
        match existing.get(other).await {
            Ok(_) => bail!("Machine '{vm}' already has the backup schedule '{other}' (conflict)"),
            Err(e) if not_installed(&e) => {}
            Err(e) => return Err(e.into()),
        }
    }
    let policy: DynamicObject = serde_json::from_value(policy_manifest(req))?;
    let created = existing.create(&PostParams::default(), &policy).await?;
    let label = json!({ "metadata": { "labels": { LABEL_SCHEDULE: name } } });
    if let Err(e) = machines
        .patch(vm, &PatchParams::default(), &Patch::Merge(&label))
        .await
    {
        // Without the label the policy selects nothing, so do not leave it behind.
        if let Err(undo) = existing.delete(&name, &DeleteParams::default()).await {
            log::error!("could not remove backup schedule {ns}/{name}: {undo}");
        }
        return Err(e.into());
    }
    Ok(row(&created))
}

/// S3 keys typed into the console, to be stored where kairon-node will read them.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialsRequest {
    pub namespace: String,
    pub name: String,
    pub access_key_id: String,
    pub secret_access_key: String,
}

/// The labelled Secret for a request, or why it cannot be one.
pub fn credentials_secret(req: &CredentialsRequest) -> Result<Secret> {
    if !is_name(&req.namespace) || !is_name(&req.name) {
        return Err(invalid(
            "the namespace and the Secret name must be Kubernetes names",
        ));
    }
    let (id, key) = (req.access_key_id.trim(), req.secret_access_key.trim());
    if id.is_empty() || key.is_empty() {
        return Err(invalid(
            "both the access key ID and the secret access key are required",
        ));
    }
    if id.len() > 1024 || key.len() > 1024 {
        return Err(invalid("a key is too long"));
    }
    Ok(serde_json::from_value(json!({
        "apiVersion": "v1",
        "kind": "Secret",
        "metadata": {
            "name": req.name,
            "namespace": req.namespace,
            "labels": { CREDENTIALS_LABEL: "true", LABEL_MANAGED_BY: "veyron" },
        },
        "type": "Opaque",
        "stringData": { "accessKeyId": id, "secretAccessKey": key },
    }))?)
}

/// Create only. An existing Secret is never read back, changed or labelled: labelling one would
/// hand its contents to kairon-node.
pub async fn create_credentials(c: &KubeClient, req: &CredentialsRequest) -> Result<Value> {
    let secret = credentials_secret(req)?;
    let api = Api::<Secret>::namespaced(c.client(), &req.namespace);
    match api.create(&PostParams::default(), &secret).await {
        Ok(_) => Ok(json!({ "namespace": req.namespace, "name": req.name })),
        Err(kube::Error::Api(ae)) if ae.code == 409 => Err(conflict(format!(
            "A Secret named '{}' already exists in {}; choose another name",
            req.name, req.namespace
        ))),
        Err(e) => Err(e.into()),
    }
}

/// Delete the schedule. Backups it already took, and their objects in S3, stay.
pub async fn delete(c: &KubeClient, ns: &str, name: &str) -> Result<()> {
    policies(c, Some(ns))
        .delete(name, &DeleteParams::default())
        .await?;
    let machines = Api::<Machine>::namespaced(c.client(), ns);
    let labelled = ListParams::default().labels(&format!("{LABEL_SCHEDULE}={name}"));
    let unlabel = json!({ "metadata": { "labels": { LABEL_SCHEDULE: null } } });
    // The schedule is gone either way; a leftover label selects nothing.
    match machines.list(&labelled).await {
        Ok(list) => {
            for m in list.items {
                if let Err(e) = machines
                    .patch(m.name(), &PatchParams::default(), &Patch::Merge(&unlabel))
                    .await
                {
                    log::warn!("could not unlabel {ns}/{}: {e}", m.name());
                }
            }
        }
        Err(e) => log::warn!("could not list Machines of backup schedule {ns}/{name}: {e}"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_become_a_labelled_secret_and_blanks_are_refused() {
        let mut req = CredentialsRequest {
            namespace: "default".into(),
            name: "s3-keys".into(),
            access_key_id: " AKID ".into(),
            secret_access_key: "SK".into(),
        };
        let secret = credentials_secret(&req).unwrap();
        assert!(
            secret_problem(
                Some(&secret),
                "s3-keys",
                &["accessKeyId", "secretAccessKey"]
            )
            .is_none()
        );
        assert_eq!(secret.string_data.unwrap()["accessKeyId"], "AKID");
        req.secret_access_key = "  ".into();
        assert!(
            credentials_secret(&req)
                .unwrap_err()
                .to_string()
                .ends_with("(invalid)")
        );
        req.secret_access_key = "SK".into();
        req.name = "Bad Name".into();
        assert!(credentials_secret(&req).is_err());
    }

    fn request() -> ScheduleRequest {
        serde_json::from_value(json!({
            "namespace": "default", "vm_name": "web", "every": "1h",
            "keep_hourly": 24, "keep_daily": 7,
            "s3": {"endpoint": "http://minio:9000", "bucket": "vm-backups", "credentials_secret": "s3-backup"}
        }))
        .expect("request")
    }

    #[test]
    fn a_requested_name_is_used_and_checked() {
        let mut r = request();
        r.name = Some("nightly-web".into());
        validate(&r).unwrap();
        assert_eq!(policy_manifest(&r)["metadata"]["name"], "nightly-web");
        assert_eq!(
            policy_manifest(&r)["spec"]["selector"][LABEL_SCHEDULE],
            "nightly-web"
        );
        for bad in ["Bad Name", "-x", "x-", "a.b", &"a".repeat(64)] {
            r.name = Some(bad.to_string());
            assert!(validate(&r).is_err(), "{bad}");
        }
        r.name = None;
        assert_eq!(r.schedule_name(), "web-backup");
    }

    #[test]
    fn manifest_matches_kairons_policy_shape() {
        let m = policy_manifest(&request());
        assert_eq!(m["metadata"]["name"], "web-backup");
        assert_eq!(m["spec"]["selector"][LABEL_SCHEDULE], "web-backup");
        assert_eq!(m["spec"]["incrementalEvery"], "1h");
        assert_eq!(m["spec"]["fullEvery"], "168h");
        assert_eq!(
            m["spec"]["target"]["s3"]["credentialsSecretRef"],
            "s3-backup"
        );
        assert_eq!(m["spec"]["retention"]["daily"], 7);
        assert!(m["spec"].get("encryption").is_none());
        assert!(m["spec"]["target"]["s3"].get("prefix").is_none());
    }

    #[test]
    fn requests_kairon_would_reject_are_refused_here() {
        assert!(validate(&request()).is_ok());
        let bad = |change: fn(&mut ScheduleRequest)| {
            let mut r = request();
            change(&mut r);
            validate(&r).is_err()
        };
        assert!(bad(|r| r.every = "1m".into()));
        assert!(bad(|r| r.every = "hourly".into()));
        assert!(bad(|r| r.full_every = Some("30m".into())));
        assert!(bad(|r| r.s3.endpoint = "minio:9000".into()));
        assert!(bad(|r| r.s3.endpoint = "http://user:pw@minio".into()));
        assert!(bad(|r| r.s3.bucket = " ".into()));
        assert!(bad(|r| r.s3.prefix = Some("a//b".into())));
        assert!(bad(|r| r.s3.credentials_secret = String::new()));
        assert_eq!(duration_secs("1h30m"), Some(5400));
        assert_eq!(duration_secs("2d"), Some(172_800));
        assert_eq!(duration_secs("5"), None);
    }

    #[test]
    fn long_machine_names_still_make_a_valid_label() {
        assert!(schedule_name(&"a".repeat(80)).len() <= 63);
    }

    #[test]
    fn secrets_must_be_labelled_and_complete() {
        let secret = |v: Value| serde_json::from_value::<Secret>(v).expect("secret");
        let keys = ["accessKeyId", "secretAccessKey"];
        assert!(secret_problem(None, "s", &keys).is_some());
        let unlabelled = secret(json!({"metadata": {"name": "s"}, "data": {}}));
        assert!(
            secret_problem(Some(&unlabelled), "s", &keys)
                .is_some_and(|w| w.contains(CREDENTIALS_LABEL))
        );
        let mut ok = secret(json!({
            "metadata": {"name": "s", "labels": {CREDENTIALS_LABEL: "true"}},
            "stringData": {"accessKeyId": "a"}
        }));
        assert!(
            secret_problem(Some(&ok), "s", &keys).is_some_and(|w| w.contains("secretAccessKey"))
        );
        ok.string_data
            .get_or_insert_default()
            .insert("secretAccessKey".into(), "b".into());
        assert!(secret_problem(Some(&ok), "s", &keys).is_none());
    }

    #[test]
    fn machines_kairon_would_skip_are_refused() {
        let machine = |spec: Value| {
            serde_json::from_value::<Machine>(json!({
                "apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "Machine",
                "metadata": {"name": "web", "namespace": "default"}, "spec": spec,
            }))
            .expect("machine")
        };
        let nodes = ["n1".to_string()];
        assert!(machine_problem(&machine(json!({"nodeName": "n1"})), &nodes).is_none());
        assert!(machine_problem(&machine(json!({"nodeName": "n2"})), &nodes).is_some());
        assert!(machine_problem(&machine(json!({})), &nodes).is_some());
        let volumes = json!({"nodeName": "n1", "volumes": [{"name": "root", "claimName": "c"}]});
        assert!(machine_problem(&machine(volumes), &nodes).is_some());
    }

    #[test]
    fn row_surfaces_why_a_schedule_is_not_running() {
        let p: DynamicObject = serde_json::from_value(json!({
            "apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "MachineBackupPolicy",
            "metadata": {"name": "web-backup", "namespace": "default"},
            "spec": {"incrementalEvery": "1h", "target": {"s3": {"bucket": "b"}}},
            "status": {"machines": [{"machineName": "web", "skipped": "not scheduled to a node"}]}
        }))
        .expect("policy");
        let r = row(&p);
        assert_eq!(r["problems"][0], "web: not scheduled to a node");
        assert!(r["last_backup"].is_null());
        assert_eq!(
            prerequisites(true, Some(0))["missing"]
                .as_array()
                .map(Vec::len),
            Some(1)
        );
        assert_eq!(
            prerequisites(true, None)["missing"]
                .as_array()
                .map(Vec::len),
            Some(0)
        );
    }

    type Seen = std::sync::Arc<std::sync::Mutex<Vec<String>>>;

    /// An API server with one schedulable Machine and a good Secret; `patch_status` is what
    /// labelling the Machine answers.
    fn cluster(patch_status: u16) -> (KubeClient, Seen) {
        let seen: Seen = Default::default();
        let log = seen.clone();
        let svc = tower::service_fn(move |req: axum::http::Request<kube::client::Body>| {
            let line = format!("{} {}", req.method(), req.uri().path());
            log.lock().expect("log").push(line.clone());
            async move {
                let machine = json!({"apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "Machine",
                    "metadata": {"name": "web", "namespace": "default"}, "spec": {"nodeName": "n1"}});
                let policy = {
                    let mut p = policy_manifest(&request());
                    p["metadata"]["uid"] = json!("u");
                    p
                };
                let (status, body) = if line == "GET /api/v1/nodes" {
                    (
                        200,
                        json!({"apiVersion": "v1", "kind": "NodeList", "metadata": {},
                        "items": [{"metadata": {"name": "n1"}}]}),
                    )
                } else if line.ends_with("/secrets/s3-backup") {
                    (
                        200,
                        json!({"apiVersion": "v1", "kind": "Secret",
                        "metadata": {"name": "s3-backup", "labels": {CREDENTIALS_LABEL: "true"}},
                        "data": {"accessKeyId": "YQ==", "secretAccessKey": "Yg=="}}),
                    )
                } else if line.starts_with("PATCH ") {
                    if patch_status == 200 {
                        (200, machine)
                    } else {
                        (
                            patch_status,
                            json!({"kind": "Status", "apiVersion": "v1",
                            "status": "Failure", "message": "denied", "code": patch_status}),
                        )
                    }
                } else if line.contains("/machinebackuppolicies") {
                    (200, policy)
                } else {
                    (200, machine)
                };
                Ok::<_, std::convert::Infallible>(
                    axum::http::Response::builder()
                        .status(status)
                        .header("content-type", "application/json")
                        .body(axum::body::Body::from(body.to_string()))
                        .expect("response"),
                )
            }
        });
        (
            KubeClient::from_client(kube::Client::new(svc, "default")),
            seen,
        )
    }

    #[tokio::test]
    async fn create_makes_the_policy_then_labels_the_machine() {
        let (c, seen) = cluster(200);
        let row = create(&c, &request()).await.expect("created");
        assert_eq!(row["name"], "web-backup");
        let seen = seen.lock().expect("log").clone();
        let at = |prefix: &str| seen.iter().position(|l| l.starts_with(prefix));
        assert!(
            at("POST ").expect("post") < at("PATCH ").expect("patch"),
            "{seen:?}"
        );
        assert!(!seen.iter().any(|l| l.starts_with("DELETE ")));
    }

    #[tokio::test]
    async fn a_policy_that_would_select_nothing_is_removed_again() {
        let (c, seen) = cluster(403);
        assert!(create(&c, &request()).await.is_err());
        let seen = seen.lock().expect("log").clone();
        assert!(
            seen.iter()
                .any(|l| l.starts_with("DELETE ") && l.ends_with("/web-backup")),
            "{seen:?}"
        );
    }
}
