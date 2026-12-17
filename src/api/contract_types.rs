// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Typed `data` payloads of the machine, snapshot and health routes.
//!
//! The handlers used to build these with `json!`, which left nothing to derive an OpenAPI schema
//! from. They now serialize these structs, and [`crate::api::openapi_contract`] reads the schemas
//! from the same types, so the published spec cannot drift from what the handlers send.

use schemars::JsonSchema;
use serde::Serialize;
use std::collections::BTreeMap;

/// `data` of the routes that only answer with a sentence (start, stop, update, delete).
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[schemars(rename = "Message")]
pub struct MessageResult {
    pub message: String,
}

impl MessageResult {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// `data` of a restart that is still running when the reply window closes (HTTP 202).
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct RestartInProgress {
    pub in_progress: bool,
    pub vm: String,
    pub namespace: String,
    pub message: String,
}

/// Per-machine internet policy note in the create answer (Kairon machines have none).
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct InternetNote {
    pub applied: bool,
    pub skipped: bool,
}

/// `data` of `POST /api/v1/vms`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct CreateVmResult {
    pub message: String,
    pub name: String,
    pub namespace: String,
    /// Whether the machine was created powered on; the guest boots asynchronously.
    pub started: bool,
    pub internet: InternetNote,
    /// Host port forwarded to guest port 22, when Veyron picked one.
    pub ssh_port: Option<u16>,
    pub ssh_user: Option<String>,
}

/// `data` of `POST /api/v1/snapshots/:ns/:vm/create`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct CreateSnapshotResult {
    pub message: String,
    pub status: String,
    pub name: String,
    pub vm_name: String,
    /// `disk` or `vm-state`.
    pub kind: String,
    /// Human label of `kind`.
    #[serde(rename = "type")]
    pub type_label: String,
    /// `quiesced`, `crash-consistent`, `unconfirmed`, `pending` or `failed` (disk snapshots only).
    pub consistency: Option<String>,
}

/// `data` of `POST /api/v1/snapshots/:ns/:name/delete`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct DeleteSnapshotResult {
    pub message: String,
    pub note: Option<String>,
}

/// `data` of `POST /api/v1/snapshots/:ns/:name/restore`. A checkpoint restores in place
/// (`in_place` true, `status` set); a disk snapshot restores into a new machine
/// (`restored_vm` and `claims` set).
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct RestoreResult {
    pub name: String,
    pub vm_name: String,
    pub kind: String,
    pub in_place: bool,
    /// In-place restores only: `Ready`, `Restoring` or `Unconfirmed`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    pub message: String,
    /// Disk snapshots only: the new machine.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restored_vm: Option<String>,
    /// Disk snapshots only: source volume name to the new claim.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claims: Option<BTreeMap<String, String>>,
}

/// `data` of `GET /api/v1/health`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct HealthData {
    pub status: String,
    pub version: String,
    pub service: String,
    pub kubevirt_disk_image_registry: Option<String>,
    pub cluster_context: String,
}

/// `data` of the network-attachment create and delete routes (bare JSON, no envelope).
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct NadChange {
    /// `created` or `deleted`.
    pub status: String,
    pub name: Option<String>,
    pub namespace: String,
}
