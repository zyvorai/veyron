// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! What Veyron read from the cluster, as plain data. The checks only look at this, so a test builds
//! a [`Facts`] by hand (a fake cluster) and a real run builds it from the Kubernetes API.
//!
//! Every source is a `Result`: a source that could not be read is an `Err` with the reason, and a
//! check that needs it reports "could not read", never pass and never fail.

use chrono::{DateTime, Utc};
use std::collections::BTreeSet;

pub type Source<T> = Result<T, String>;

#[derive(Debug, Clone, Default)]
pub struct MachineFact {
    pub namespace: String,
    pub name: String,
    /// False for blank disks and sandbox Machines: there is no disk image whose origin could be judged.
    pub image_evaluable: bool,
    /// `spec.image.digest` is set (the bytes are pinned).
    pub image_digest: bool,
    /// The image download skips server certificate verification.
    pub image_insecure_tls: bool,
    /// PVC names the Machine mounts (`spec.volumes[].claimName`, `spec.disks[].claimName`).
    pub claims: Vec<String>,
    /// `Some(true)` for a user-mode guest whose outbound policy is open; `None` when the policy
    /// does not govern this guest (bridged networking).
    pub egress_open: Option<bool>,
    /// Where something that looks like a literal secret sits. Never the value.
    pub secret_findings: Vec<String>,
}

impl MachineFact {
    pub fn key(&self) -> String {
        format!("{}/{}", self.namespace, self.name)
    }
}

#[derive(Debug, Clone, Default)]
pub struct PvcFact {
    pub namespace: String,
    pub name: String,
    pub storage_class: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct StorageClassFact {
    pub name: String,
    pub provisioner: String,
    pub is_default: bool,
    /// The class parameters declare encryption (see `declares_encryption`).
    pub declares_encryption: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Subject {
    pub kind: String,
    pub name: String,
    pub namespace: Option<String>,
}

impl Subject {
    pub fn label(&self) -> String {
        match &self.namespace {
            Some(ns) => format!("{} {ns}/{}", self.kind, self.name),
            None => format!("{} {}", self.kind, self.name),
        }
    }
    pub fn is_system(&self) -> bool {
        self.name.starts_with("system:")
    }
}

#[derive(Debug, Clone, Default)]
pub struct BindingFact {
    pub name: String,
    pub role: String,
    pub subjects: Vec<Subject>,
}

#[derive(Debug, Clone, Default)]
pub struct RoleFact {
    pub name: String,
    /// A rule grants every verb on every resource of every API group.
    pub wildcard: bool,
}

#[derive(Debug, Clone, Default)]
pub struct IngressFact {
    pub namespace: String,
    pub name: String,
    pub has_tls: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ExportFact {
    pub backend: String,
    pub configured: bool,
    pub last_push_ok: bool,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct AuditFact {
    pub total: usize,
    pub chained: usize,
    pub unchained: usize,
    pub chain_ok: bool,
    /// Why the chain broke, with the event index.
    pub chain_break: Option<String>,
    pub oldest: Option<DateTime<Utc>>,
    pub newest: Option<DateTime<Utc>>,
    /// How many events the local log keeps at most.
    pub max_stored: usize,
    pub exports: Vec<ExportFact>,
}

#[derive(Debug, Clone, Default)]
pub struct KeyFact {
    pub name: String,
    pub role: String,
    /// `active` | `expired` | `revoked`
    pub status: String,
    pub created_at: Option<DateTime<Utc>>,
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Default)]
pub struct BackupFact {
    pub namespace: String,
    pub machine: String,
    pub succeeded: bool,
    pub at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
pub struct Facts {
    pub now: DateTime<Utc>,
    pub machines: Source<Vec<MachineFact>>,
    pub pvcs: Source<Vec<PvcFact>>,
    pub storage_classes: Source<Vec<StorageClassFact>>,
    pub cluster_role_bindings: Source<Vec<BindingFact>>,
    pub cluster_roles: Source<Vec<RoleFact>>,
    /// Namespaces that hold at least one NetworkPolicy.
    pub netpol_namespaces: Source<BTreeSet<String>>,
    pub ingresses: Source<Vec<IngressFact>>,
    pub audit: Source<AuditFact>,
    /// OIDC (SSO) is configured on this API. Read from this process's own settings.
    pub oidc_configured: bool,
    pub api_keys: Source<Vec<KeyFact>>,
    pub backups: Source<Vec<BackupFact>>,
}

impl Facts {
    /// A cluster with nothing in it: every source readable and empty. Tests and fakes start here.
    pub fn empty(now: DateTime<Utc>) -> Self {
        Self {
            now,
            machines: Ok(vec![]),
            pvcs: Ok(vec![]),
            storage_classes: Ok(vec![]),
            cluster_role_bindings: Ok(vec![]),
            cluster_roles: Ok(vec![]),
            netpol_namespaces: Ok(BTreeSet::new()),
            ingresses: Ok(vec![]),
            audit: Ok(AuditFact::default()),
            oidc_configured: false,
            api_keys: Ok(vec![]),
            backups: Ok(vec![]),
        }
    }

    /// The reasons for every source that could not be read, for the report header.
    pub fn read_errors(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut add = |what: &str, e: Option<&String>| {
            if let Some(e) = e {
                out.push(format!("{what}: {e}"));
            }
        };
        add("Machines", self.machines.as_ref().err());
        add("PersistentVolumeClaims", self.pvcs.as_ref().err());
        add("StorageClasses", self.storage_classes.as_ref().err());
        add(
            "ClusterRoleBindings",
            self.cluster_role_bindings.as_ref().err(),
        );
        add("ClusterRoles", self.cluster_roles.as_ref().err());
        add("NetworkPolicies", self.netpol_namespaces.as_ref().err());
        add("Ingresses", self.ingresses.as_ref().err());
        add("audit log", self.audit.as_ref().err());
        add("API keys", self.api_keys.as_ref().err());
        add("MachineBackups", self.backups.as_ref().err());
        out
    }
}
