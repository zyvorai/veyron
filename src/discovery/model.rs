// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Types shared by the registry, the platform clients and the planner.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

pub const KINDS: [&str; 3] = ["vcenter", "hyperv", "proxmox"];
pub const MAX_CA_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Vcenter,
    Hyperv,
    Proxmox,
}

impl Kind {
    pub fn parse(s: &str) -> Option<Kind> {
        match s.trim().to_ascii_lowercase().as_str() {
            "vcenter" => Some(Kind::Vcenter),
            "hyperv" | "hyper-v" => Some(Kind::Hyperv),
            "proxmox" => Some(Kind::Proxmox),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Vcenter => "vcenter",
            Kind::Hyperv => "hyperv",
            Kind::Proxmox => "proxmox",
        }
    }
    /// Secret keys a source of this kind must have.
    pub fn secret_keys(self) -> &'static [&'static str] {
        match self {
            Kind::Vcenter | Kind::Hyperv => &["username", "password"],
            Kind::Proxmox => &["token_id", "token_secret"],
        }
    }
}

/// A registered source. Holds nothing secret: credentials live in the Secret named by `secret_ref`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Source {
    pub name: String,
    pub kind: String,
    /// `https://host[:port]`, no path, no embedded credentials.
    pub url: String,
    /// PEM CA bundle that signs the endpoint's certificate (public data, kept in the ConfigMap).
    pub ca_pem: Option<String>,
    /// TLS verification is OFF for this source. Shown loudly and audited.
    pub insecure: bool,
    /// An Admin allowed loopback/private/internal addresses for this source (lab networks).
    pub allow_private: bool,
    pub secret_ref: Option<String>,
    pub created_at: String,
    pub created_by: String,
    pub last_test_at: Option<String>,
    pub last_test_ok: Option<bool>,
    pub last_test_message: Option<String>,
}

/// A source with its credentials. Never serialised, no `Debug`.
pub struct Record {
    pub source: Source,
    pub secrets: BTreeMap<String, String>,
}

impl fmt::Debug for Record {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Record")
            .field("source", &self.source)
            .field("secrets", &format!("<{} redacted>", self.secrets.len()))
            .finish()
    }
}

/// Request body to register a source. Credentials are write-only.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct SourceInput {
    pub name: String,
    pub kind: String,
    pub url: String,
    #[serde(default)]
    pub ca_pem: Option<String>,
    #[serde(default)]
    pub insecure_skip_tls_verify: bool,
    #[serde(default)]
    pub allow_private: bool,
    /// vcenter, hyperv
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
    /// proxmox API token: `user@realm!tokenname` and its secret.
    #[serde(default)]
    pub token_id: Option<String>,
    #[serde(default)]
    pub token_secret: Option<String>,
}

impl fmt::Debug for SourceInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SourceInput")
            .field("name", &self.name)
            .field("kind", &self.kind)
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

/// What the API returns for a source: no credentials, only whether they are set.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SourceView {
    pub name: String,
    pub kind: String,
    pub url: String,
    /// `verified` (system roots), `custom-ca` or `INSECURE`.
    pub tls: String,
    pub insecure: bool,
    pub allow_private: bool,
    pub has_credentials: bool,
    pub implemented: bool,
    pub created_at: String,
    pub created_by: String,
    pub last_test_at: Option<String>,
    pub last_test_ok: Option<bool>,
    pub last_test_message: Option<String>,
    pub warnings: Vec<String>,
    pub verified: &'static str,
}

impl Record {
    pub fn view(&self) -> SourceView {
        let s = &self.source;
        let kind = Kind::parse(&s.kind);
        let tls = if s.insecure {
            "INSECURE"
        } else if s.ca_pem.is_some() {
            "custom-ca"
        } else {
            "verified"
        };
        let mut warnings = Vec::new();
        if s.insecure {
            warnings.push(
                "TLS verification is OFF for this source: anyone on the path can read the credentials and the inventory"
                    .to_string(),
            );
        }
        if s.allow_private {
            warnings.push("private and internal addresses are allowed for this source".to_string());
        }
        if kind == Some(Kind::Hyperv) {
            warnings.push(HYPERV_NOTE.to_string());
        }
        SourceView {
            name: s.name.clone(),
            kind: s.kind.clone(),
            url: s.url.clone(),
            tls: tls.to_string(),
            insecure: s.insecure,
            allow_private: s.allow_private,
            has_credentials: kind.is_some_and(|k| {
                k.secret_keys()
                    .iter()
                    .all(|key| self.secrets.get(*key).is_some_and(|v| !v.is_empty()))
            }),
            implemented: true,
            created_at: s.created_at.clone(),
            created_by: s.created_by.clone(),
            last_test_at: s.last_test_at.clone(),
            last_test_ok: s.last_test_ok,
            last_test_message: s.last_test_message.clone(),
            warnings,
            verified: super::VERIFIED,
        }
    }
}

pub const HYPERV_NOTE: &str = "Hyper-V is read over WinRM on HTTPS (usually port 5986) with Basic authentication, running a fixed read-only Get-VM script. \
Basic auth must be enabled on the host and the account must be a local administrator; NTLM and Kerberos are not supported. \
Tested against a fake WinRM transport, not verified against a real Hyper-V host.";

pub fn valid_source_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 40
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.starts_with('-')
        && !name.ends_with('-')
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct DiscoveredDisk {
    pub label: String,
    pub size_gib: u64,
    /// `scsi`, `sata`, `ide`, `virtio`, `nvme`, `unknown`.
    pub bus: String,
    /// Datastore or storage name, when known.
    pub storage: Option<String>,
    /// Set when this disk cannot be imported (passthrough, raw device).
    pub unsupported: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct DiscoveredNic {
    pub label: String,
    pub mac: Option<String>,
    /// Port group, bridge or virtual switch name.
    pub network: Option<String>,
    /// `vmxnet3`, `e1000`, `virtio`, ...
    pub model: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct DiscoveredVm {
    /// The platform's id (`vm-123`, vmid).
    pub id: String,
    pub name: String,
    /// `on`, `off`, `suspended`, `unknown`.
    pub power_state: String,
    pub cpus: u32,
    pub memory_mib: u64,
    pub disks: Vec<DiscoveredDisk>,
    pub nics: Vec<DiscoveredNic>,
    /// The platform's guest OS id (`RHEL_9_64`, `l26`, `win10`).
    pub guest_os: String,
    pub host: Option<String>,
    /// `bios`, `efi` or unknown.
    pub firmware: Option<String>,
    pub template: bool,
    /// Things the scan could not read for this VM.
    pub notes: Vec<String>,
}

/// One scan.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Inventory {
    pub vms: Vec<DiscoveredVm>,
    /// More VMs exist than the scan limit.
    pub truncated: bool,
    /// Containers and other objects left out.
    pub skipped: Vec<String>,
    pub platform: String,
}

pub const SCAN_LIMIT: usize = 2000;
