// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#![cfg(feature = "web")]

//! Multi-hypervisor discovery and bulk-migrate planning.
//!
//! A *source* is a vCenter, Proxmox VE or Hyper-V endpoint an administrator registered (settings
//! in a ConfigMap, credentials in a Secret, never returned). Discovery reads the VM inventory
//! through the platform's REST API. A *plan* maps each discovered VM to a Kairon machine spec and
//! lists what will not carry over. Execution reuses the h2kvm import batch path.
//!
//! Verification level: tested with fakes, not verified against a real vCenter, Proxmox or Hyper-V.
//! Hyper-V runs fixed read-only PowerShell over WinRM (HTTPS + Basic auth only), tested against a
//! fake WinRM transport, not a real host.

pub mod audit;
pub mod hyperv;
pub mod jobs;
pub mod model;
pub mod plan;
pub mod policy;
pub mod proxmox;
pub mod service;
pub mod store;
pub mod transport;
pub mod vcenter;
pub mod winrm;

/// Said in every API response, CLI output, console panel and doc page.
pub const VERIFIED: &str = "fake-tested";
pub const VERIFIED_NOTE: &str = "Tested with fakes, not verified against a real vCenter, Proxmox or Hyper-V. \
Discovery only reads inventory. Moving a VM needs its disk exported with h2kvm (or similar) to an https URL first; \
Veyron does not copy disks from the hypervisor.";

use std::future::Future;

use model::Inventory;
use transport::DiscError;

/// A platform client: connection test and read-only inventory. Tests use fakes behind this.
pub trait Discoverer: Send + Sync {
    /// A short description of the endpoint (product and version) when the credentials work.
    fn test(&self) -> impl Future<Output = Result<String, DiscError>> + Send;
    fn inventory(&self) -> impl Future<Output = Result<Inventory, DiscError>> + Send;
}
