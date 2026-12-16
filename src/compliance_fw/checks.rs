// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! The automated checks. Each reads [`Facts`] and returns pass, fail, manual or not applicable with
//! the evidence (what was read) and the remediation. A check never passes on data it could not read.

use super::facts::*;
use super::{CheckOutcome, Status};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CheckId {
    EncryptionAtRest,
    RbacClusterAdmin,
    RbacWildcard,
    AuditChain,
    AuditRetention,
    SiemForwarding,
    TlsIngress,
    SsoConfigured,
    ApiKeyHygiene,
    BackupRecency,
    NetworkPolicy,
    EgressRestricted,
    SecretsHandling,
    ImageProvenance,
}

pub const ALL_CHECKS: &[CheckId] = &[
    CheckId::EncryptionAtRest,
    CheckId::RbacClusterAdmin,
    CheckId::RbacWildcard,
    CheckId::AuditChain,
    CheckId::AuditRetention,
    CheckId::SiemForwarding,
    CheckId::TlsIngress,
    CheckId::SsoConfigured,
    CheckId::ApiKeyHygiene,
    CheckId::BackupRecency,
    CheckId::NetworkPolicy,
    CheckId::EgressRestricted,
    CheckId::SecretsHandling,
    CheckId::ImageProvenance,
];

/// A check and its one numeric parameter (retention days, backup age hours; 0 when unused).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckRef {
    pub id: CheckId,
    pub arg: u32,
}

impl CheckId {
    pub fn as_str(self) -> &'static str {
        match self {
            CheckId::EncryptionAtRest => "encryption-at-rest",
            CheckId::RbacClusterAdmin => "rbac-cluster-admin",
            CheckId::RbacWildcard => "rbac-wildcard",
            CheckId::AuditChain => "audit-chain",
            CheckId::AuditRetention => "audit-retention",
            CheckId::SiemForwarding => "siem-forwarding",
            CheckId::TlsIngress => "tls-ingress",
            CheckId::SsoConfigured => "sso-configured",
            CheckId::ApiKeyHygiene => "api-key-hygiene",
            CheckId::BackupRecency => "backup-recency",
            CheckId::NetworkPolicy => "network-policy",
            CheckId::EgressRestricted => "egress-restricted",
            CheckId::SecretsHandling => "secrets-handling",
            CheckId::ImageProvenance => "image-provenance",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            CheckId::EncryptionAtRest => {
                "Machine disks sit on storage classes that declare encryption"
            }
            CheckId::RbacClusterAdmin => "No non-system subject is bound to cluster-admin",
            CheckId::RbacWildcard => {
                "No non-system ClusterRole grants every verb on every resource"
            }
            CheckId::AuditChain => "Audit log hash chain verifies",
            CheckId::AuditRetention => "Audit log history covers the retention period",
            CheckId::SiemForwarding => "Audit events are forwarded to a SIEM",
            CheckId::TlsIngress => "Every Ingress terminates TLS",
            CheckId::SsoConfigured => "Single sign-on (OIDC) is configured",
            CheckId::ApiKeyHygiene => "Active API keys expire within a year",
            CheckId::BackupRecency => "Every Machine has a recent successful backup",
            CheckId::NetworkPolicy => "Every namespace with Machines has a NetworkPolicy",
            CheckId::EgressRestricted => "No user-mode Machine has open outbound access",
            CheckId::SecretsHandling => "No literal secrets in Machine cloud-init or container env",
            CheckId::ImageProvenance => {
                "Machine images are digest-pinned and fetched with TLS verification"
            }
        }
    }

    /// What to do about a failure.
    pub fn remediation(self) -> &'static str {
        match self {
            CheckId::EncryptionAtRest => {
                "Put Machine disks on a StorageClass whose parameters turn on encryption (for example encrypted: \"true\" for Ceph RBD, Longhorn or AWS EBS, or a KMS key). Boot disks that are node-local files are not PVCs; encrypt the node volume and record that as a waiver with the evidence."
            }
            CheckId::RbacClusterAdmin => {
                "Bind people to narrower roles (admin, edit, view) per namespace, or use a group from your identity provider. Remove cluster-admin bindings that are not needed; if one is, waive it with the reason and approver."
            }
            CheckId::RbacWildcard => {
                "Replace the wildcard rule with the verbs and resources the role needs."
            }
            CheckId::AuditChain => {
                "Treat a broken chain as a possible tamper: compare with your SIEM copy, find the first broken event (shown in the evidence) and open an incident."
            }
            CheckId::AuditRetention => {
                "Veyron's own log keeps only the newest events in a ConfigMap. Forward audit events to a SIEM with the retention you need (the export settings on the veyron-api Deployment; the SOC page shows their status) and keep the evidence of that retention."
            }
            CheckId::SiemForwarding => {
                "Configure an export backend (syslog, Splunk, Elastic, Sentinel or QRadar) on the veyron-api Deployment and check on the SOC page that the last push succeeded."
            }
            CheckId::TlsIngress => {
                "Add a tls section with a certificate secret to each Ingress listed, or remove the Ingress."
            }
            CheckId::SsoConfigured => {
                "Set VEYRON_OIDC_CLIENT_ID and VEYRON_OIDC_ISSUER (or the authorization URL) on veyron-api so people sign in through your identity provider, and enforce MFA there."
            }
            CheckId::ApiKeyHygiene => {
                "Revoke the keys listed and create replacements with an expiry of at most 365 days (Settings, API keys)."
            }
            CheckId::BackupRecency => {
                "Run a MachineBackup for the Machines listed and put them on a backup schedule."
            }
            CheckId::NetworkPolicy => {
                "Add a NetworkPolicy to each namespace listed (a default-deny plus the allowed flows)."
            }
            CheckId::EgressRestricted => {
                "On the Network access page, change the Machine's outbound policy from open to allowlist or loopback."
            }
            CheckId::SecretsHandling => {
                "Move the value out of cloud-init or the environment into a Kubernetes Secret or your secret manager, rotate it (it is in the Machine spec in clear text), and fetch it at boot."
            }
            CheckId::ImageProvenance => {
                "Boot from a catalog image (it carries a pinned digest) or set spec.image.digest, and remove insecureSkipTLSVerify."
            }
        }
    }
}

pub const fn c(id: CheckId) -> CheckRef {
    CheckRef { id, arg: 0 }
}
pub const fn with(id: CheckId, arg: u32) -> CheckRef {
    CheckRef { id, arg }
}

// ------------------------------------------------------------------ outcome helpers

const MAX_LISTED: usize = 8;

/// `label: a, b, c and N more`, so evidence stays small however large the cluster is.
pub fn listed(label: &str, items: &[String]) -> String {
    let shown: Vec<&str> = items.iter().take(MAX_LISTED).map(String::as_str).collect();
    let more = items.len().saturating_sub(MAX_LISTED);
    if more > 0 {
        format!("{label}: {} and {more} more", shown.join(", "))
    } else {
        format!("{label}: {}", shown.join(", "))
    }
}

fn outcome(id: CheckId, status: Status, evidence: Vec<String>) -> CheckOutcome {
    CheckOutcome {
        check: id.as_str().to_string(),
        title: id.title().to_string(),
        status,
        unreadable: false,
        evidence,
        remediation: if status == Status::Fail {
            id.remediation().to_string()
        } else {
            String::new()
        },
    }
}

fn pass(id: CheckId, evidence: Vec<String>) -> CheckOutcome {
    outcome(id, Status::Pass, evidence)
}
fn fail(id: CheckId, evidence: Vec<String>) -> CheckOutcome {
    outcome(id, Status::Fail, evidence)
}
fn manual(id: CheckId, evidence: Vec<String>) -> CheckOutcome {
    outcome(id, Status::Manual, evidence)
}
fn na(id: CheckId, why: &str) -> CheckOutcome {
    outcome(id, Status::NotApplicable, vec![why.to_string()])
}
fn unreadable(id: CheckId, what: &str, err: &str) -> CheckOutcome {
    let mut o = outcome(
        id,
        Status::Manual,
        vec![format!(
            "Could not read {what}: {err}. Nothing was judged; check this by hand."
        )],
    );
    o.unreadable = true;
    o
}

/// Run one check.
pub fn run(r: CheckRef, f: &Facts) -> CheckOutcome {
    match r.id {
        CheckId::EncryptionAtRest => encryption_at_rest(f),
        CheckId::RbacClusterAdmin => rbac_cluster_admin(f),
        CheckId::RbacWildcard => rbac_wildcard(f),
        CheckId::AuditChain => audit_chain(f),
        CheckId::AuditRetention => audit_retention(f, r.arg),
        CheckId::SiemForwarding => siem_forwarding(f),
        CheckId::TlsIngress => tls_ingress(f),
        CheckId::SsoConfigured => sso_configured(f),
        CheckId::ApiKeyHygiene => api_key_hygiene(f),
        CheckId::BackupRecency => backup_recency(f, r.arg),
        CheckId::NetworkPolicy => network_policy(f),
        CheckId::EgressRestricted => egress_restricted(f),
        CheckId::SecretsHandling => secrets_handling(f),
        CheckId::ImageProvenance => image_provenance(f),
    }
}

// ------------------------------------------------------------------ checks

/// Whether a StorageClass's parameters turn encryption on. Only parameters are read: a class that
/// says nothing may still sit on an encrypted node volume, which Veyron cannot see.
pub fn declares_encryption(params: &std::collections::BTreeMap<String, String>) -> bool {
    params.iter().any(|(k, v)| {
        let k = k.to_ascii_lowercase();
        let v = v.trim().to_ascii_lowercase();
        match k.as_str() {
            "encrypted" | "encryption" | "csi.storage.k8s.io/encrypted" => v == "true",
            "kmskeyid" | "disk-encryption-kms-key" | "diskencryptionsetid" | "encryptionkmsid" => {
                !v.is_empty()
            }
            _ => false,
        }
    })
}

fn encryption_at_rest(f: &Facts) -> CheckOutcome {
    let id = CheckId::EncryptionAtRest;
    let machines = match &f.machines {
        Ok(m) => m,
        Err(e) => return unreadable(id, "Machines", e),
    };
    let pvcs = match &f.pvcs {
        Ok(p) => p,
        Err(e) => return unreadable(id, "PersistentVolumeClaims", e),
    };
    let classes = match &f.storage_classes {
        Ok(c) => c,
        Err(e) => return unreadable(id, "StorageClasses", e),
    };
    if machines.is_empty() {
        return na(id, "There are no Machines.");
    }
    let mut failing = Vec::new();
    let mut unknown = Vec::new();
    let mut ok = 0usize;
    for m in machines {
        if m.claims.is_empty() {
            unknown.push(format!(
                "{}: no PVC-backed disk (a node-local boot disk has no storage class to read)",
                m.key()
            ));
            continue;
        }
        for claim in &m.claims {
            let Some(pvc) = pvcs
                .iter()
                .find(|p| p.namespace == m.namespace && &p.name == claim)
            else {
                unknown.push(format!("{} claim {claim}: PVC not found", m.key()));
                continue;
            };
            let class = match &pvc.storage_class {
                Some(c) => classes.iter().find(|s| &s.name == c),
                None => classes.iter().find(|s| s.is_default),
            };
            match class {
                None => unknown.push(format!(
                    "{} claim {claim}: storage class not found or none set",
                    m.key()
                )),
                Some(s) if s.declares_encryption => ok += 1,
                Some(s) => failing.push(format!(
                    "{} claim {claim} on class {}: no encryption parameter",
                    m.key(),
                    s.name
                )),
            }
        }
    }
    let mut ev = vec![format!(
        "Read {} Machines, {} PVCs and {} StorageClasses; {ok} claim(s) on classes that declare encryption.",
        machines.len(),
        pvcs.len(),
        classes.len()
    )];
    if !failing.is_empty() {
        ev.push(listed("Not declared", &failing));
    }
    if !unknown.is_empty() {
        ev.push(listed("Could not be judged", &unknown));
    }
    ev.push("Only StorageClass parameters are read; encryption done below them (LUKS on the node, encrypted cloud volumes) is not visible to Veyron.".into());
    if !failing.is_empty() {
        fail(id, ev)
    } else if !unknown.is_empty() || ok == 0 {
        manual(id, ev)
    } else {
        pass(id, ev)
    }
}

fn rbac_cluster_admin(f: &Facts) -> CheckOutcome {
    let id = CheckId::RbacClusterAdmin;
    let bindings = match &f.cluster_role_bindings {
        Ok(b) => b,
        Err(e) => return unreadable(id, "ClusterRoleBindings", e),
    };
    let mut who: Vec<String> = Vec::new();
    for b in bindings
        .iter()
        .filter(|b| b.role == "cluster-admin" && !b.name.starts_with("system:"))
    {
        for s in b.subjects.iter().filter(|s| !s.is_system()) {
            who.push(format!("{} (via {})", s.label(), b.name));
        }
    }
    let mut ev = vec![format!("Read {} ClusterRoleBindings.", bindings.len())];
    if who.is_empty() {
        ev.push("No non-system subject is bound to cluster-admin.".into());
        pass(id, ev)
    } else {
        ev.push(listed("Bound to cluster-admin", &who));
        fail(id, ev)
    }
}

/// A rule is a wildcard when it allows every verb on every resource of every API group.
pub fn rule_is_wildcard(api_groups: &[String], resources: &[String], verbs: &[String]) -> bool {
    let star = |v: &[String]| v.iter().any(|s| s == "*");
    star(api_groups) && star(resources) && star(verbs)
}

fn rbac_wildcard(f: &Facts) -> CheckOutcome {
    let id = CheckId::RbacWildcard;
    let roles = match &f.cluster_roles {
        Ok(r) => r,
        Err(e) => return unreadable(id, "ClusterRoles", e),
    };
    let bad: Vec<String> = roles
        .iter()
        .filter(|r| r.wildcard && !r.name.starts_with("system:") && r.name != "cluster-admin")
        .map(|r| r.name.clone())
        .collect();
    let mut ev = vec![format!(
        "Read {} ClusterRoles (system: roles and cluster-admin itself are skipped).",
        roles.len()
    )];
    if bad.is_empty() {
        pass(id, ev)
    } else {
        ev.push(listed("Wildcard roles", &bad));
        fail(id, ev)
    }
}

fn audit_chain(f: &Facts) -> CheckOutcome {
    let id = CheckId::AuditChain;
    let a = match &f.audit {
        Ok(a) => a,
        Err(e) => return unreadable(id, "the audit log", e),
    };
    let mut ev = vec![format!(
        "Read {} stored audit events: {} hash-chained, {} from before the chain existed.",
        a.total, a.chained, a.unchained
    )];
    if !a.chain_ok {
        ev.push(format!(
            "Chain broken: {}",
            a.chain_break.as_deref().unwrap_or("unknown reason")
        ));
        return fail(id, ev);
    }
    if a.chained == 0 {
        ev.push("No chained events exist yet, so there is nothing to verify.".into());
        return manual(id, ev);
    }
    ev.push("The stored window verifies. Dropping the oldest events (normal retention) or a removed tail cannot be seen from the log alone; compare with your SIEM copy.".into());
    pass(id, ev)
}

fn audit_retention(f: &Facts, days: u32) -> CheckOutcome {
    let id = CheckId::AuditRetention;
    let a = match &f.audit {
        Ok(a) => a,
        Err(e) => return unreadable(id, "the audit log", e),
    };
    let span = a.oldest.map(|o| (f.now - o).num_days().max(0));
    let mut ev = vec![format!(
        "Required history: {days} days. The local log keeps at most {} events{}.",
        a.max_stored,
        match span {
            Some(s) => format!("; the oldest stored event is {s} day(s) old"),
            None => "; it holds no events".to_string(),
        }
    )];
    if span.is_some_and(|s| s >= i64::from(days)) {
        return pass(id, ev);
    }
    let sinks: Vec<String> = a
        .exports
        .iter()
        .filter(|e| e.configured)
        .map(|e| e.backend.clone())
        .collect();
    if !sinks.is_empty() {
        ev.push(format!(
            "Events are forwarded to {}. How long that system keeps them is not readable from here; confirm its retention is at least {days} days.",
            sinks.join(", ")
        ));
        return manual(id, ev);
    }
    ev.push(
        "No SIEM export is configured, so nothing keeps the history beyond the local window."
            .into(),
    );
    fail(id, ev)
}

fn siem_forwarding(f: &Facts) -> CheckOutcome {
    let id = CheckId::SiemForwarding;
    let a = match &f.audit {
        Ok(a) => a,
        Err(e) => return unreadable(id, "the audit log", e),
    };
    let configured: Vec<&ExportFact> = a.exports.iter().filter(|e| e.configured).collect();
    let mut ev = vec![format!(
        "Checked {} export backends; {} configured.",
        a.exports.len(),
        configured.len()
    )];
    if configured.is_empty() {
        ev.push("No export backend is configured.".into());
        return fail(id, ev);
    }
    let broken: Vec<String> = configured
        .iter()
        .filter(|e| !e.last_push_ok)
        .map(|e| match &e.last_error {
            Some(err) => format!("{} ({err})", e.backend),
            None => format!("{} (no successful push yet)", e.backend),
        })
        .collect();
    if broken.is_empty() {
        ev.push(format!(
            "Last push succeeded for {}.",
            configured
                .iter()
                .map(|e| e.backend.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
        pass(id, ev)
    } else {
        ev.push(listed("Not delivering", &broken));
        fail(id, ev)
    }
}

fn tls_ingress(f: &Facts) -> CheckOutcome {
    let id = CheckId::TlsIngress;
    let ing = match &f.ingresses {
        Ok(i) => i,
        Err(e) => return unreadable(id, "Ingresses", e),
    };
    if ing.is_empty() {
        return na(
            id,
            "There are no Ingress objects. Other exposure (LoadBalancer Services, Gateway routes, Veyron's own listener) is not read.",
        );
    }
    let plain: Vec<String> = ing
        .iter()
        .filter(|i| !i.has_tls)
        .map(|i| format!("{}/{}", i.namespace, i.name))
        .collect();
    let mut ev = vec![format!(
        "Read {} Ingresses; {} have a tls section. Only Ingress objects are read.",
        ing.len(),
        ing.len() - plain.len()
    )];
    if plain.is_empty() {
        pass(id, ev)
    } else {
        ev.push(listed("Without TLS", &plain));
        fail(id, ev)
    }
}

fn sso_configured(f: &Facts) -> CheckOutcome {
    let id = CheckId::SsoConfigured;
    if f.oidc_configured {
        pass(
            id,
            vec![
                "OIDC client and issuer settings are present on this API.".into(),
                "That SSO is on does not show that your identity provider enforces MFA; that is a manual control.".into(),
            ],
        )
    } else {
        fail(
            id,
            vec!["OIDC is not configured on this API; people sign in with local accounts or API keys.".into()],
        )
    }
}

fn api_key_hygiene(f: &Facts) -> CheckOutcome {
    let id = CheckId::ApiKeyHygiene;
    let keys = match &f.api_keys {
        Ok(k) => k,
        Err(e) => return unreadable(id, "API keys", e),
    };
    let active: Vec<&KeyFact> = keys.iter().filter(|k| k.status == "active").collect();
    if active.is_empty() {
        return na(id, "There are no active API keys.");
    }
    let mut bad = Vec::new();
    for k in &active {
        match (k.created_at, k.expires_at) {
            (_, None) => bad.push(format!("{} ({}): never expires", k.name, k.role)),
            (Some(c), Some(e)) if (e - c).num_days() > 365 => bad.push(format!(
                "{} ({}): lives {} days",
                k.name,
                k.role,
                (e - c).num_days()
            )),
            _ => {}
        }
    }
    let mut ev = vec![format!(
        "Read {} active API keys (never a token or hash).",
        active.len()
    )];
    if bad.is_empty() {
        pass(id, ev)
    } else {
        ev.push(listed("Too long-lived", &bad));
        fail(id, ev)
    }
}

fn backup_recency(f: &Facts, hours: u32) -> CheckOutcome {
    let id = CheckId::BackupRecency;
    let machines = match &f.machines {
        Ok(m) => m,
        Err(e) => return unreadable(id, "Machines", e),
    };
    let backups = match &f.backups {
        Ok(b) => b,
        Err(e) => return unreadable(id, "MachineBackups", e),
    };
    if machines.is_empty() {
        return na(id, "There are no Machines.");
    }
    let limit = chrono::Duration::hours(i64::from(hours));
    let mut stale = Vec::new();
    for m in machines {
        let newest = backups
            .iter()
            .filter(|b| b.succeeded && b.namespace == m.namespace && b.machine == m.name)
            .filter_map(|b| b.at)
            .max();
        match newest {
            Some(t) if f.now - t <= limit => {}
            Some(t) => stale.push(format!(
                "{}: last success {}h ago",
                m.key(),
                (f.now - t).num_hours()
            )),
            None => stale.push(format!("{}: no successful backup with a time", m.key())),
        }
    }
    let mut ev = vec![format!(
        "Read {} Machines and {} MachineBackups; required: a successful backup within {hours}h. Velero backups are not read.",
        machines.len(),
        backups.len()
    )];
    if stale.is_empty() {
        pass(id, ev)
    } else {
        ev.push(listed("Without a recent backup", &stale));
        fail(id, ev)
    }
}

fn network_policy(f: &Facts) -> CheckOutcome {
    let id = CheckId::NetworkPolicy;
    let machines = match &f.machines {
        Ok(m) => m,
        Err(e) => return unreadable(id, "Machines", e),
    };
    let covered = match &f.netpol_namespaces {
        Ok(n) => n,
        Err(e) => return unreadable(id, "NetworkPolicies", e),
    };
    if machines.is_empty() {
        return na(id, "There are no Machines.");
    }
    let namespaces: std::collections::BTreeSet<&str> =
        machines.iter().map(|m| m.namespace.as_str()).collect();
    let bare: Vec<String> = namespaces
        .iter()
        .filter(|n| !covered.contains(**n))
        .map(|n| n.to_string())
        .collect();
    let mut ev = vec![format!(
        "Read NetworkPolicies in {} namespace(s); Machines run in {}. Whether the policies are strict enough is not judged.",
        covered.len(),
        namespaces.len()
    )];
    if bare.is_empty() {
        pass(id, ev)
    } else {
        ev.push(listed("Namespaces without a NetworkPolicy", &bare));
        fail(id, ev)
    }
}

fn egress_restricted(f: &Facts) -> CheckOutcome {
    let id = CheckId::EgressRestricted;
    let machines = match &f.machines {
        Ok(m) => m,
        Err(e) => return unreadable(id, "Machines", e),
    };
    let governed: Vec<&MachineFact> = machines
        .iter()
        .filter(|m| m.egress_open.is_some())
        .collect();
    if governed.is_empty() {
        return na(
            id,
            "No user-mode Machines (the outbound policy only governs user-mode guests).",
        );
    }
    let open: Vec<String> = governed
        .iter()
        .filter(|m| m.egress_open == Some(true))
        .map(|m| m.key())
        .collect();
    let mut ev = vec![format!(
        "Read the outbound policy of {} user-mode Machines.",
        governed.len()
    )];
    if open.is_empty() {
        pass(id, ev)
    } else {
        ev.push(listed("Open outbound", &open));
        fail(id, ev)
    }
}

const SECRET_WORDS: &[&str] = &[
    "password",
    "passwd",
    "secret",
    "token",
    "api_key",
    "apikey",
    "api-key",
    "private_key",
    "access_key",
];

/// Where `text` holds something that looks like a literal secret. It returns the place and the
/// reason, never the value. This is a heuristic: it finds `password=hunter2` and private-key
/// blocks, not every secret, and a clean result proves nothing.
pub fn secret_findings_in_text(location: &str, text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let lower = line.to_ascii_lowercase();
        if lower.contains("-----begin") && lower.contains("private key") {
            out.push(format!("{location} line {}: private key block", i + 1));
            continue;
        }
        for w in SECRET_WORDS {
            let Some(pos) = lower.find(w) else { continue };
            let rest = line[pos + w.len()..]
                .trim_start_matches(['"', '\''])
                .trim_start();
            let Some(rest) = rest.strip_prefix('=').or_else(|| rest.strip_prefix(':')) else {
                continue;
            };
            let val = rest.trim().trim_matches(|c| c == '"' || c == '\'').trim();
            let placeholder = val.is_empty()
                || val.starts_with('$')
                || val.starts_with('<')
                || val.starts_with("{{")
                || val.starts_with('%')
                || val.starts_with('/')
                || val.starts_with('@')
                || val.starts_with('#');
            if !placeholder {
                out.push(format!(
                    "{location} line {}: literal value for \"{w}\"",
                    i + 1
                ));
                break;
            }
        }
    }
    out
}

fn secrets_handling(f: &Facts) -> CheckOutcome {
    let id = CheckId::SecretsHandling;
    let machines = match &f.machines {
        Ok(m) => m,
        Err(e) => return unreadable(id, "Machines", e),
    };
    if machines.is_empty() {
        return na(id, "There are no Machines.");
    }
    let hits: Vec<String> = machines
        .iter()
        .flat_map(|m| {
            m.secret_findings
                .iter()
                .map(move |s| format!("{}: {s}", m.key()))
        })
        .collect();
    let mut ev = vec![format!(
        "Scanned cloud-init files and commands and container env of {} Machines for literal secrets. This is a pattern match, so a clean result does not prove there are none. Values are never shown.",
        machines.len()
    )];
    if hits.is_empty() {
        pass(id, ev)
    } else {
        ev.push(listed("Found", &hits));
        fail(id, ev)
    }
}

fn image_provenance(f: &Facts) -> CheckOutcome {
    let id = CheckId::ImageProvenance;
    let machines = match &f.machines {
        Ok(m) => m,
        Err(e) => return unreadable(id, "Machines", e),
    };
    let judged: Vec<&MachineFact> = machines.iter().filter(|m| m.image_evaluable).collect();
    if judged.is_empty() {
        return na(id, "No Machine boots from a disk image.");
    }
    let mut bad = Vec::new();
    for m in &judged {
        if m.image_insecure_tls {
            bad.push(format!(
                "{}: image fetched without TLS verification",
                m.key()
            ));
        } else if !m.image_digest {
            bad.push(format!("{}: no pinned digest", m.key()));
        }
    }
    let mut ev = vec![format!(
        "Read the image settings of {} Machines. A digest pins the bytes; a signature is not checked because Kairon records none.",
        judged.len()
    )];
    if bad.is_empty() {
        pass(id, ev)
    } else {
        ev.push(listed("Not pinned", &bad));
        fail(id, ev)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, TimeZone, Utc};
    use std::collections::{BTreeMap, BTreeSet};

    fn now() -> chrono::DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 17, 12, 0, 0).unwrap()
    }
    fn facts() -> Facts {
        Facts::empty(now())
    }
    fn machine(ns: &str, name: &str) -> MachineFact {
        MachineFact {
            namespace: ns.into(),
            name: name.into(),
            ..Default::default()
        }
    }
    fn st(f: &Facts, id: CheckId, arg: u32) -> CheckOutcome {
        run(CheckRef { id, arg }, f)
    }

    #[test]
    fn every_source_error_is_reported_as_unreadable_never_pass_or_fail() {
        let mut f = facts();
        f.machines = Err("forbidden".into());
        f.pvcs = Err("forbidden".into());
        f.storage_classes = Err("forbidden".into());
        f.cluster_role_bindings = Err("forbidden".into());
        f.cluster_roles = Err("forbidden".into());
        f.netpol_namespaces = Err("forbidden".into());
        f.ingresses = Err("forbidden".into());
        f.audit = Err("forbidden".into());
        f.api_keys = Err("forbidden".into());
        f.backups = Err("forbidden".into());
        for id in ALL_CHECKS
            .iter()
            .copied()
            .filter(|i| *i != CheckId::SsoConfigured)
        {
            let o = st(&f, id, 48);
            assert_eq!(o.status, Status::Manual, "{id:?}");
            assert!(o.unreadable, "{id:?}");
            assert!(o.evidence[0].contains("forbidden"), "{id:?}");
        }
    }

    #[test]
    fn storage_class_encryption_parameters() {
        let p = |k: &str, v: &str| BTreeMap::from([(k.to_string(), v.to_string())]);
        assert!(declares_encryption(&p("encrypted", "true")));
        assert!(declares_encryption(&p("Encrypted", "TRUE")));
        assert!(declares_encryption(&p("kmsKeyId", "arn:aws:kms:x")));
        assert!(declares_encryption(&p("diskEncryptionSetID", "/subs/x")));
        assert!(!declares_encryption(&p("encrypted", "false")));
        assert!(!declares_encryption(&p("kmsKeyId", "")));
        assert!(!declares_encryption(&p("type", "gp3")));
        assert!(!declares_encryption(&BTreeMap::new()));
    }

    fn enc_facts() -> Facts {
        let mut f = facts();
        let mut a = machine("prod", "a");
        a.claims = vec!["a-data".into()];
        let mut b = machine("prod", "b");
        b.claims = vec!["b-data".into()];
        f.machines = Ok(vec![a, b]);
        f.pvcs = Ok(vec![
            PvcFact {
                namespace: "prod".into(),
                name: "a-data".into(),
                storage_class: Some("secure".into()),
            },
            PvcFact {
                namespace: "prod".into(),
                name: "b-data".into(),
                storage_class: None,
            },
        ]);
        f.storage_classes = Ok(vec![
            StorageClassFact {
                name: "secure".into(),
                declares_encryption: true,
                ..Default::default()
            },
            StorageClassFact {
                name: "plain".into(),
                is_default: true,
                ..Default::default()
            },
        ]);
        f
    }

    #[test]
    fn encryption_fails_when_a_claim_uses_the_unencrypted_default_class() {
        let o = st(&enc_facts(), CheckId::EncryptionAtRest, 0);
        assert_eq!(o.status, Status::Fail);
        assert!(
            o.evidence
                .iter()
                .any(|e| e.contains("prod/b claim b-data on class plain"))
        );
        assert!(!o.remediation.is_empty());
    }

    #[test]
    fn encryption_passes_only_when_every_claim_is_on_an_encrypting_class() {
        let mut f = enc_facts();
        f.storage_classes.as_mut().unwrap()[1].declares_encryption = true;
        let o = st(&f, CheckId::EncryptionAtRest, 0);
        assert_eq!(o.status, Status::Pass, "{:?}", o.evidence);
    }

    #[test]
    fn encryption_is_manual_for_node_local_boot_disks_and_missing_claims() {
        let mut f = facts();
        f.machines = Ok(vec![machine("prod", "local")]);
        let o = st(&f, CheckId::EncryptionAtRest, 0);
        assert_eq!(o.status, Status::Manual);
        assert!(!o.unreadable);
        assert!(o.evidence.iter().any(|e| e.contains("node-local")));

        let mut f = enc_facts();
        f.pvcs = Ok(vec![]);
        assert_eq!(st(&f, CheckId::EncryptionAtRest, 0).status, Status::Manual);
    }

    #[test]
    fn encryption_failure_wins_over_unjudged_machines() {
        let mut f = enc_facts();
        f.machines.as_mut().unwrap().push(machine("prod", "local"));
        assert_eq!(st(&f, CheckId::EncryptionAtRest, 0).status, Status::Fail);
    }

    #[test]
    fn no_machines_means_not_applicable_never_pass() {
        let f = facts();
        for id in [
            CheckId::EncryptionAtRest,
            CheckId::BackupRecency,
            CheckId::NetworkPolicy,
            CheckId::EgressRestricted,
            CheckId::SecretsHandling,
            CheckId::ImageProvenance,
        ] {
            assert_eq!(st(&f, id, 48).status, Status::NotApplicable, "{id:?}");
        }
        assert_eq!(st(&f, CheckId::TlsIngress, 0).status, Status::NotApplicable);
        assert_eq!(
            st(&f, CheckId::ApiKeyHygiene, 0).status,
            Status::NotApplicable
        );
    }

    fn subject(kind: &str, name: &str) -> Subject {
        Subject {
            kind: kind.into(),
            name: name.into(),
            namespace: None,
        }
    }

    #[test]
    fn cluster_admin_ignores_system_bindings_and_flags_people() {
        let mut f = facts();
        f.cluster_role_bindings = Ok(vec![
            BindingFact {
                name: "cluster-admin".into(),
                role: "cluster-admin".into(),
                subjects: vec![subject("Group", "system:masters")],
            },
            BindingFact {
                name: "system:controller:x".into(),
                role: "cluster-admin".into(),
                subjects: vec![subject("User", "bob")],
            },
            BindingFact {
                name: "view-all".into(),
                role: "view".into(),
                subjects: vec![subject("User", "carol")],
            },
        ]);
        assert_eq!(st(&f, CheckId::RbacClusterAdmin, 0).status, Status::Pass);
        f.cluster_role_bindings.as_mut().unwrap().push(BindingFact {
            name: "ops-admin".into(),
            role: "cluster-admin".into(),
            subjects: vec![
                subject("User", "alice"),
                subject("Group", "system:authenticated"),
            ],
        });
        let o = st(&f, CheckId::RbacClusterAdmin, 0);
        assert_eq!(o.status, Status::Fail);
        let all = o.evidence.join(" ");
        assert!(all.contains("User alice (via ops-admin)"), "{all}");
        assert!(!all.contains("system:authenticated"), "{all}");
    }

    #[test]
    fn wildcard_rule_needs_all_three_stars() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert!(rule_is_wildcard(&s(&["*"]), &s(&["*"]), &s(&["*"])));
        assert!(!rule_is_wildcard(&s(&["apps"]), &s(&["*"]), &s(&["*"])));
        assert!(!rule_is_wildcard(&s(&["*"]), &s(&["pods"]), &s(&["*"])));
        assert!(!rule_is_wildcard(&s(&["*"]), &s(&["*"]), &s(&["get"])));
    }

    #[test]
    fn wildcard_roles_are_flagged_except_system_and_cluster_admin() {
        let mut f = facts();
        f.cluster_roles = Ok(vec![
            RoleFact {
                name: "cluster-admin".into(),
                wildcard: true,
            },
            RoleFact {
                name: "system:kube-x".into(),
                wildcard: true,
            },
            RoleFact {
                name: "narrow".into(),
                wildcard: false,
            },
        ]);
        assert_eq!(st(&f, CheckId::RbacWildcard, 0).status, Status::Pass);
        f.cluster_roles.as_mut().unwrap().push(RoleFact {
            name: "god".into(),
            wildcard: true,
        });
        let o = st(&f, CheckId::RbacWildcard, 0);
        assert_eq!(o.status, Status::Fail);
        assert!(o.evidence.join(" ").contains("god"));
    }

    fn audit(chained: usize, ok: bool) -> AuditFact {
        AuditFact {
            total: chained,
            chained,
            unchained: 0,
            chain_ok: ok,
            chain_break: if ok {
                None
            } else {
                Some("event 3 does not follow the previous event".into())
            },
            oldest: Some(now() - Duration::days(10)),
            newest: Some(now()),
            max_stored: 500,
            exports: vec![],
        }
    }

    #[test]
    fn audit_chain_pass_fail_and_nothing_to_verify() {
        let mut f = facts();
        f.audit = Ok(audit(40, true));
        assert_eq!(st(&f, CheckId::AuditChain, 0).status, Status::Pass);
        f.audit = Ok(audit(40, false));
        let o = st(&f, CheckId::AuditChain, 0);
        assert_eq!(o.status, Status::Fail);
        assert!(o.evidence.join(" ").contains("does not follow"));
        f.audit = Ok(audit(0, true));
        assert_eq!(st(&f, CheckId::AuditChain, 0).status, Status::Manual);
    }

    #[test]
    fn retention_passes_on_span_is_manual_with_a_siem_and_fails_otherwise() {
        let mut f = facts();
        f.audit = Ok(audit(40, true));
        assert_eq!(st(&f, CheckId::AuditRetention, 7).status, Status::Pass);
        // 10 days stored, 365 required, no SIEM: fail.
        let o = st(&f, CheckId::AuditRetention, 365);
        assert_eq!(o.status, Status::Fail);
        assert!(o.evidence.join(" ").contains("No SIEM export"));
        // With a SIEM the retention is not readable: manual, never pass.
        f.audit.as_mut().unwrap().exports = vec![ExportFact {
            backend: "syslog".into(),
            configured: true,
            last_push_ok: true,
            last_error: None,
        }];
        let o = st(&f, CheckId::AuditRetention, 365);
        assert_eq!(o.status, Status::Manual);
        assert!(!o.unreadable);
        // An empty log never passes.
        f.audit.as_mut().unwrap().oldest = None;
        f.audit.as_mut().unwrap().exports.clear();
        assert_eq!(st(&f, CheckId::AuditRetention, 1).status, Status::Fail);
    }

    #[test]
    fn siem_needs_a_configured_backend_that_delivers() {
        let mut f = facts();
        let ex = |ok: bool, err: Option<&str>| ExportFact {
            backend: "splunk".into(),
            configured: true,
            last_push_ok: ok,
            last_error: err.map(String::from),
        };
        f.audit = Ok(audit(1, true));
        assert_eq!(st(&f, CheckId::SiemForwarding, 0).status, Status::Fail);
        f.audit.as_mut().unwrap().exports = vec![ex(false, Some("connection refused"))];
        let o = st(&f, CheckId::SiemForwarding, 0);
        assert_eq!(o.status, Status::Fail);
        assert!(o.evidence.join(" ").contains("connection refused"));
        f.audit.as_mut().unwrap().exports = vec![ex(true, None)];
        assert_eq!(st(&f, CheckId::SiemForwarding, 0).status, Status::Pass);
        // A backend that is not configured does not count as delivering.
        f.audit.as_mut().unwrap().exports = vec![ExportFact {
            backend: "syslog".into(),
            configured: false,
            last_push_ok: true,
            last_error: None,
        }];
        assert_eq!(st(&f, CheckId::SiemForwarding, 0).status, Status::Fail);
    }

    #[test]
    fn ingress_without_tls_fails() {
        let mut f = facts();
        f.ingresses = Ok(vec![
            IngressFact {
                namespace: "a".into(),
                name: "ok".into(),
                has_tls: true,
            },
            IngressFact {
                namespace: "a".into(),
                name: "plain".into(),
                has_tls: false,
            },
        ]);
        let o = st(&f, CheckId::TlsIngress, 0);
        assert_eq!(o.status, Status::Fail);
        assert!(o.evidence.join(" ").contains("a/plain"));
        f.ingresses.as_mut().unwrap().pop();
        assert_eq!(st(&f, CheckId::TlsIngress, 0).status, Status::Pass);
    }

    #[test]
    fn sso_follows_the_oidc_setting_and_does_not_claim_mfa() {
        let mut f = facts();
        assert_eq!(st(&f, CheckId::SsoConfigured, 0).status, Status::Fail);
        f.oidc_configured = true;
        let o = st(&f, CheckId::SsoConfigured, 0);
        assert_eq!(o.status, Status::Pass);
        assert!(o.evidence.join(" ").contains("MFA"));
    }

    #[test]
    fn api_keys_must_expire_within_a_year() {
        let key = |name: &str, status: &str, days: Option<i64>| KeyFact {
            name: name.into(),
            role: "write".into(),
            status: status.into(),
            created_at: Some(now() - Duration::days(1)),
            expires_at: days.map(|d| now() - Duration::days(1) + Duration::days(d)),
        };
        let mut f = facts();
        f.api_keys = Ok(vec![
            key("ci", "active", Some(90)),
            key("old", "revoked", None),
        ]);
        assert_eq!(st(&f, CheckId::ApiKeyHygiene, 0).status, Status::Pass);
        f.api_keys
            .as_mut()
            .unwrap()
            .push(key("forever", "active", None));
        f.api_keys
            .as_mut()
            .unwrap()
            .push(key("long", "active", Some(900)));
        let o = st(&f, CheckId::ApiKeyHygiene, 0);
        assert_eq!(o.status, Status::Fail);
        let ev = o.evidence.join(" ");
        assert!(ev.contains("forever") && ev.contains("long"), "{ev}");
        assert!(!ev.contains("old"), "{ev}");
        // Only revoked keys: nothing active to judge.
        f.api_keys = Ok(vec![key("old", "revoked", None)]);
        assert_eq!(
            st(&f, CheckId::ApiKeyHygiene, 0).status,
            Status::NotApplicable
        );
    }

    fn backup(ns: &str, m: &str, ok: bool, hours_ago: i64) -> BackupFact {
        BackupFact {
            namespace: ns.into(),
            machine: m.into(),
            succeeded: ok,
            at: Some(now() - Duration::hours(hours_ago)),
        }
    }

    #[test]
    fn backup_must_be_successful_and_recent_per_machine() {
        let mut f = facts();
        f.machines = Ok(vec![
            machine("p", "a"),
            machine("p", "b"),
            machine("p", "c"),
        ]);
        f.backups = Ok(vec![
            backup("p", "a", true, 5),
            backup("p", "b", true, 100),
            backup("p", "b", false, 1), // a recent failure does not count
            backup("q", "c", true, 1),  // another namespace's machine of the same name
        ]);
        let o = st(&f, CheckId::BackupRecency, 48);
        assert_eq!(o.status, Status::Fail);
        let ev = o.evidence.join(" ");
        assert!(ev.contains("p/b: last success 100h ago"), "{ev}");
        assert!(ev.contains("p/c: no successful backup"), "{ev}");
        assert!(!ev.contains("p/a:"), "{ev}");
        f.backups = Ok(vec![
            backup("p", "a", true, 5),
            backup("p", "b", true, 6),
            backup("p", "c", true, 7),
        ]);
        assert_eq!(st(&f, CheckId::BackupRecency, 48).status, Status::Pass);
        // A successful backup with no timestamp cannot prove recency.
        f.backups.as_mut().unwrap()[0].at = None;
        assert_eq!(st(&f, CheckId::BackupRecency, 48).status, Status::Fail);
    }

    #[test]
    fn network_policy_is_judged_per_namespace_that_has_machines() {
        let mut f = facts();
        f.machines = Ok(vec![
            machine("a", "x"),
            machine("b", "y"),
            machine("b", "z"),
        ]);
        f.netpol_namespaces = Ok(BTreeSet::from(["a".to_string(), "other".to_string()]));
        let o = st(&f, CheckId::NetworkPolicy, 0);
        assert_eq!(o.status, Status::Fail);
        assert!(
            o.evidence
                .join(" ")
                .contains("Namespaces without a NetworkPolicy: b")
        );
        f.netpol_namespaces.as_mut().unwrap().insert("b".into());
        assert_eq!(st(&f, CheckId::NetworkPolicy, 0).status, Status::Pass);
    }

    #[test]
    fn egress_only_judges_machines_the_policy_governs() {
        let mut f = facts();
        let mut open = machine("p", "open");
        open.egress_open = Some(true);
        let mut shut = machine("p", "shut");
        shut.egress_open = Some(false);
        let bridged = machine("p", "bridged"); // None: not governed
        f.machines = Ok(vec![shut.clone(), bridged.clone()]);
        assert_eq!(st(&f, CheckId::EgressRestricted, 0).status, Status::Pass);
        f.machines = Ok(vec![open, shut, bridged]);
        let o = st(&f, CheckId::EgressRestricted, 0);
        assert_eq!(o.status, Status::Fail);
        let ev = o.evidence.join(" ");
        assert!(ev.contains("p/open") && !ev.contains("p/bridged"), "{ev}");
        f.machines = Ok(vec![machine("p", "bridged")]);
        assert_eq!(
            st(&f, CheckId::EgressRestricted, 0).status,
            Status::NotApplicable
        );
    }

    #[test]
    fn secret_scan_finds_literals_and_never_prints_the_value() {
        let text = "#cloud-config\nwrite_files:\n  - password: hunter2\nDB_PASSWORD=\"s3cr3tvalue\"\nrun: echo $TOKEN\napi_key: ${API_KEY}\npassword: <set me>\ntoken:\n";
        let hits = secret_findings_in_text("cloudInit file /etc/app.env", text);
        assert_eq!(hits.len(), 2, "{hits:?}");
        assert!(
            hits.iter()
                .all(|h| !h.contains("hunter2") && !h.contains("s3cr3tvalue"))
        );
        assert!(hits[0].contains("line 3"));
        assert!(hits[1].contains("line 4"));
        let key = "-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----";
        let hits = secret_findings_in_text("f", key);
        assert_eq!(hits, vec!["f line 1: private key block".to_string()]);
        assert!(secret_findings_in_text("f", "hello world\nuser: bob").is_empty());
    }

    #[test]
    fn secrets_check_reports_findings_without_values() {
        let mut f = facts();
        let mut m = machine("p", "a");
        f.machines = Ok(vec![m.clone()]);
        assert_eq!(st(&f, CheckId::SecretsHandling, 0).status, Status::Pass);
        m.secret_findings =
            vec!["cloudInit runCmd[0] line 1: literal value for \"password\"".into()];
        f.machines = Ok(vec![m]);
        let o = st(&f, CheckId::SecretsHandling, 0);
        assert_eq!(o.status, Status::Fail);
        assert!(o.evidence.join(" ").contains("p/a: cloudInit runCmd[0]"));
    }

    #[test]
    fn image_provenance_needs_a_digest_and_tls_verification() {
        let img = |name: &str, digest: bool, insecure: bool, evaluable: bool| MachineFact {
            image_evaluable: evaluable,
            image_digest: digest,
            image_insecure_tls: insecure,
            ..machine("p", name)
        };
        let mut f = facts();
        f.machines = Ok(vec![
            img("ok", true, false, true),
            img("blank", false, false, false),
        ]);
        assert_eq!(st(&f, CheckId::ImageProvenance, 0).status, Status::Pass);
        f.machines = Ok(vec![
            img("ok", true, false, true),
            img("nodigest", false, false, true),
            img("insecure", true, true, true),
        ]);
        let o = st(&f, CheckId::ImageProvenance, 0);
        assert_eq!(o.status, Status::Fail);
        let ev = o.evidence.join(" ");
        assert!(ev.contains("p/nodigest: no pinned digest"), "{ev}");
        assert!(ev.contains("p/insecure: image fetched without TLS"), "{ev}");
        f.machines = Ok(vec![img("blank", false, false, false)]);
        assert_eq!(
            st(&f, CheckId::ImageProvenance, 0).status,
            Status::NotApplicable
        );
    }

    #[test]
    fn long_lists_are_cut_in_the_evidence() {
        let items: Vec<String> = (0..20).map(|i| format!("m{i}")).collect();
        let s = listed("x", &items);
        assert!(s.ends_with("and 12 more"), "{s}");
    }

    #[test]
    fn every_check_has_a_title_and_remediation() {
        for id in ALL_CHECKS {
            assert!(!id.title().is_empty() && !id.remediation().is_empty());
            assert!(!id.as_str().is_empty());
        }
    }
}
