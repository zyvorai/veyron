// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! vCenter inventory over the vSphere Automation REST API (`/api/...`, vCenter 7.0 U2 or later),
//! read-only. A session is opened per operation and closed afterwards.
//! Tested with a fake transport, not verified against a real vCenter.

use std::collections::BTreeMap;

use futures_util::StreamExt;
use serde_json::Value;

use super::Discoverer;
use super::model::{DiscoveredDisk, DiscoveredNic, DiscoveredVm, Inventory, SCAN_LIMIT};
use super::transport::{DiscError, Req, Transport};

const DETAIL_CONCURRENCY: usize = 4;
const MAX_HOSTS: usize = 200;
const SESSION_HEADER: &str = "vmware-api-session-id";

pub struct VcenterClient<T: Transport> {
    pub transport: T,
    username: String,
    password: String,
}

impl<T: Transport> VcenterClient<T> {
    pub fn new(transport: T, username: &str, password: &str) -> Self {
        Self {
            transport,
            username: username.to_string(),
            password: password.to_string(),
        }
    }

    async fn login(&self) -> Result<String, DiscError> {
        let v = self
            .transport
            .send(
                Req::get("/api/session")
                    .with_method("POST")
                    .basic(&self.username, &self.password),
            )
            .await
            .map_err(|e| match e {
                DiscError::Upstream(m) if m.contains("HTTP 404") => DiscError::Upstream(
                    "this endpoint has no /api/session: vCenter 7.0 Update 2 or later is required"
                        .into(),
                ),
                other => other,
            })?;
        match v.as_str() {
            Some(id) if !id.is_empty() && !id.chars().any(|c| c.is_control()) => Ok(id.to_string()),
            _ => Err(DiscError::Upstream(
                "the reply is not from a vCenter API (no session id)".into(),
            )),
        }
    }

    async fn logout(&self, session: &str) {
        let _ = self
            .transport
            .send(
                Req::get("/api/session")
                    .with_method("DELETE")
                    .header(SESSION_HEADER, session),
            )
            .await;
    }

    fn get(path: &str, session: &str) -> Req {
        Req::get(path).header(SESSION_HEADER, session)
    }

    async fn inventory_with(&self, session: &str) -> Result<Inventory, DiscError> {
        let list = self
            .transport
            .send(Self::get("/api/vcenter/vm", session))
            .await?;
        let rows = list
            .as_array()
            .ok_or_else(|| DiscError::Upstream("unexpected reply from /api/vcenter/vm".into()))?;
        let mut inv = Inventory {
            platform: "vcenter".into(),
            ..Default::default()
        };
        if rows.len() > SCAN_LIMIT {
            inv.truncated = true;
        }
        let ids: Vec<(String, Value)> = rows
            .iter()
            .take(SCAN_LIMIT)
            .filter_map(|r| Some((r.get("vm")?.as_str()?.to_string(), r.clone())))
            .collect();

        // Which host each VM runs on: one list per host. A failure only costs the host column.
        let mut host_of: BTreeMap<String, String> = BTreeMap::new();
        match self
            .transport
            .send(Self::get("/api/vcenter/host", session))
            .await
        {
            Ok(Value::Array(hosts)) => {
                if hosts.len() > MAX_HOSTS {
                    inv.skipped.push(format!(
                        "host names were read for the first {MAX_HOSTS} of {} hosts only",
                        hosts.len()
                    ));
                }
                for h in hosts.iter().take(MAX_HOSTS) {
                    let (Some(id), name) = (
                        h.get("host").and_then(Value::as_str),
                        h.get("name").and_then(Value::as_str),
                    ) else {
                        continue;
                    };
                    if let Ok(Value::Array(vms)) = self
                        .transport
                        .send(Self::get("/api/vcenter/vm", session).query("hosts", id))
                        .await
                    {
                        for v in vms {
                            if let Some(vid) = v.get("vm").and_then(Value::as_str) {
                                host_of.insert(vid.to_string(), name.unwrap_or(id).to_string());
                            }
                        }
                    }
                }
            }
            _ => inv.skipped.push("host names could not be read".into()),
        }

        let host_of = &host_of;
        let vms: Vec<DiscoveredVm> = futures_util::stream::iter(ids)
            .map(|(id, summary)| async move {
                let mut vm = from_summary(&summary);
                vm.host = host_of.get(&id).cloned();
                if !safe_id(&id) {
                    vm.notes.push("unusable VM id; details not read".into());
                    return vm;
                }
                match self
                    .transport
                    .send(Self::get(&format!("/api/vcenter/vm/{id}"), session))
                    .await
                {
                    Ok(detail) => apply_detail(&mut vm, &detail),
                    Err(e) => vm.notes.push(format!("details not readable: {e}")),
                }
                vm
            })
            .buffered(DETAIL_CONCURRENCY)
            .collect()
            .await;
        inv.vms = vms;
        inv.vms.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(inv)
    }
}

fn safe_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn power(s: &str) -> &'static str {
    match s {
        "POWERED_ON" => "on",
        "POWERED_OFF" => "off",
        "SUSPENDED" => "suspended",
        _ => "unknown",
    }
}

fn from_summary(r: &Value) -> DiscoveredVm {
    let id = r["vm"].as_str().unwrap_or("").to_string();
    DiscoveredVm {
        name: r["name"]
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| id.clone()),
        id,
        power_state: power(r["power_state"].as_str().unwrap_or("")).to_string(),
        cpus: r["cpu_count"].as_u64().unwrap_or(1).max(1) as u32,
        memory_mib: r["memory_size_MiB"].as_u64().unwrap_or(0),
        ..Default::default()
    }
}

fn gib_ceil(bytes: u64) -> u64 {
    bytes.div_ceil(1024 * 1024 * 1024)
}

/// Fill `vm` from `GET /api/vcenter/vm/{vm}`.
pub fn apply_detail(vm: &mut DiscoveredVm, d: &Value) {
    if let Some(n) = d["name"].as_str() {
        vm.name = n.to_string();
    }
    if let Some(p) = d["power_state"].as_str() {
        vm.power_state = power(p).to_string();
    }
    if let Some(c) = d["cpu"]["count"].as_u64() {
        vm.cpus = c.max(1) as u32;
    }
    if let Some(m) = d["memory"]["size_MiB"].as_u64() {
        vm.memory_mib = m;
    }
    vm.guest_os = d["guest_OS"].as_str().unwrap_or("").to_string();
    vm.firmware = d["boot"]["type"].as_str().map(|t| t.to_ascii_lowercase());
    vm.disks.clear();
    vm.nics.clear();
    if let Some(disks) = d["disks"].as_object() {
        let mut keys: Vec<&String> = disks.keys().collect();
        keys.sort();
        for k in keys {
            let disk = &disks[k];
            let backing = &disk["backing"];
            let file = backing["vmdk_file"].as_str().unwrap_or("");
            let storage = file
                .strip_prefix('[')
                .and_then(|r| r.split_once(']'))
                .map(|(s, _)| s.to_string());
            let unsupported = match backing["type"].as_str() {
                Some("VMDK_FILE") | None => None,
                Some(other) => Some(format!("disk backing {other}")),
            };
            vm.disks.push(DiscoveredDisk {
                label: disk["label"].as_str().unwrap_or(k).to_string(),
                size_gib: gib_ceil(disk["capacity"].as_u64().unwrap_or(0)),
                bus: disk["type"]
                    .as_str()
                    .unwrap_or("unknown")
                    .to_ascii_lowercase(),
                storage,
                unsupported,
            });
        }
    }
    if let Some(nics) = d["nics"].as_object() {
        let mut keys: Vec<&String> = nics.keys().collect();
        keys.sort();
        for k in keys {
            let nic = &nics[k];
            vm.nics.push(DiscoveredNic {
                label: nic["label"].as_str().unwrap_or(k).to_string(),
                mac: nic["mac_address"].as_str().map(str::to_string),
                network: nic["backing"]["network_name"].as_str().map(str::to_string),
                model: nic["type"]
                    .as_str()
                    .unwrap_or("unknown")
                    .to_ascii_lowercase(),
            });
        }
    }
    if let Some(cd) = d["cdroms"].as_object()
        && !cd.is_empty()
    {
        vm.notes
            .push(format!("{} CD/DVD drive(s) not migrated", cd.len()));
    }
    if d["floppies"].as_object().is_some_and(|f| !f.is_empty()) {
        vm.notes.push("floppy drive not migrated".into());
    }
}

impl<T: Transport> Discoverer for VcenterClient<T> {
    async fn test(&self) -> Result<String, DiscError> {
        let session = self.login().await?;
        let r = self
            .transport
            .send(Self::get("/api/vcenter/vm", &session).query("names", "veyron-connection-test"))
            .await
            .map(|_| ());
        self.logout(&session).await;
        r.map(|_| "vCenter REST API (session opened and closed)".to_string())
    }

    async fn inventory(&self) -> Result<Inventory, DiscError> {
        let session = self.login().await?;
        let r = self.inventory_with(&session).await;
        self.logout(&session).await;
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery::transport::fake::FakeTransport;
    use serde_json::json;

    fn fake() -> FakeTransport {
        FakeTransport::default()
            .on("POST /api/session", json!("sess-1"))
            .on("DELETE /api/session", Value::Null)
            .on(
                "GET /api/vcenter/vm",
                json!([
                    {"vm": "vm-10", "name": "app01", "power_state": "POWERED_ON", "cpu_count": 4, "memory_size_MiB": 8192},
                    {"vm": "vm-11", "name": "old-box", "power_state": "POWERED_OFF", "cpu_count": 1, "memory_size_MiB": 1024}
                ]),
            )
            .on("GET /api/vcenter/host", json!([{"host": "host-1", "name": "esx1.example.com"}]))
            .on("GET /api/vcenter/vm?hosts=host-1", json!([{"vm": "vm-10", "name": "app01"}]))
            .on(
                "GET /api/vcenter/vm/vm-10",
                json!({
                    "name": "app01", "guest_OS": "RHEL_9_64", "power_state": "POWERED_ON",
                    "cpu": {"count": 4}, "memory": {"size_MiB": 8192}, "boot": {"type": "EFI"},
                    "disks": {
                        "2000": {"label": "Hard disk 1", "type": "SCSI", "capacity": 53687091200u64,
                                 "backing": {"type": "VMDK_FILE", "vmdk_file": "[ds-gold] app01/app01.vmdk"}},
                        "2001": {"label": "Hard disk 2", "type": "SATA", "capacity": 1073741824u64,
                                 "backing": {"type": "VMDK_FILE", "vmdk_file": "[ds-gold] app01/app01_1.vmdk"}}
                    },
                    "nics": {"4000": {"label": "Network adapter 1", "type": "VMXNET3", "mac_address": "00:50:56:aa:bb:cc",
                                      "backing": {"type": "STANDARD_PORTGROUP", "network_name": "VM Network"}}},
                    "cdroms": {"3000": {"label": "CD/DVD 1"}}
                }),
            )
            .fail("GET /api/vcenter/vm/vm-11", DiscError::Upstream("HTTP 500".into()))
    }

    #[tokio::test]
    async fn lists_vms_with_host_disks_nics_and_closes_the_session() {
        let c = VcenterClient::new(fake(), "admin@vsphere.local", "pw");
        let inv = c.inventory().await.unwrap();
        assert_eq!(inv.platform, "vcenter");
        assert_eq!(inv.vms.len(), 2);
        let app = inv.vms.iter().find(|v| v.name == "app01").unwrap();
        assert_eq!((app.cpus, app.memory_mib), (4, 8192));
        assert_eq!(app.power_state, "on");
        assert_eq!(app.host.as_deref(), Some("esx1.example.com"));
        assert_eq!(app.guest_os, "RHEL_9_64");
        assert_eq!(app.firmware.as_deref(), Some("efi"));
        assert_eq!(app.disks.len(), 2);
        assert_eq!(
            (app.disks[0].size_gib, app.disks[0].bus.as_str()),
            (50, "scsi")
        );
        assert_eq!(app.disks[0].storage.as_deref(), Some("ds-gold"));
        assert_eq!(app.nics[0].network.as_deref(), Some("VM Network"));
        assert_eq!(app.nics[0].model, "vmxnet3");
        assert!(app.notes.iter().any(|n| n.contains("CD/DVD")));
        let old = inv.vms.iter().find(|v| v.name == "old-box").unwrap();
        assert_eq!(old.power_state, "off");
        assert!(old.notes[0].contains("details not readable"));
        let seen = c.transport.seen.lock().unwrap();
        assert_eq!(seen.first().unwrap(), "POST /api/session");
        assert_eq!(seen.last().unwrap(), "DELETE /api/session");
    }

    #[tokio::test]
    async fn the_session_id_goes_in_a_header_and_not_the_url() {
        let c = VcenterClient::new(fake(), "u", "p");
        c.inventory().await.unwrap();
        let seen = c.transport.seen.lock().unwrap();
        assert!(seen.iter().all(|s| !s.contains("sess-1")));
        let headers = c.transport.seen_headers.lock().unwrap();
        assert!(
            headers[1]
                .iter()
                .any(|(k, v)| k == SESSION_HEADER && v == "sess-1")
        );
    }

    #[tokio::test]
    async fn a_failed_login_stops_before_any_inventory_call() {
        let t = FakeTransport::default().fail(
            "POST /api/session",
            DiscError::Auth("the endpoint rejected the credentials (HTTP 401)".into()),
        );
        let c = VcenterClient::new(t, "u", "bad");
        assert!(matches!(c.inventory().await, Err(DiscError::Auth(_))));
        assert_eq!(c.transport.seen.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn an_old_vcenter_is_told_what_to_upgrade() {
        let t = FakeTransport::default().fail(
            "POST /api/session",
            DiscError::Upstream("HTTP 404 from the endpoint: not found".into()),
        );
        let e = VcenterClient::new(t, "u", "p").test().await.unwrap_err();
        assert!(e.to_string().contains("7.0 Update 2"));
    }

    #[tokio::test]
    async fn a_non_vcenter_reply_is_called_out() {
        let t = FakeTransport::default().on("POST /api/session", json!({"nope": 1}));
        let e = VcenterClient::new(t, "u", "p").test().await.unwrap_err();
        assert!(e.to_string().contains("not from a vCenter"));
    }

    #[tokio::test]
    async fn a_host_list_failure_only_costs_the_host_column() {
        let t = FakeTransport::default()
            .on("POST /api/session", json!("s"))
            .on("DELETE /api/session", Value::Null)
            .on(
                "GET /api/vcenter/vm",
                json!([{"vm": "vm-1", "name": "a", "power_state": "POWERED_ON"}]),
            )
            .on("GET /api/vcenter/vm/vm-1", json!({"name": "a"}));
        let inv = VcenterClient::new(t, "u", "p").inventory().await.unwrap();
        assert_eq!(inv.vms[0].host, None);
        assert!(inv.skipped.iter().any(|s| s.contains("host names")));
    }
}
