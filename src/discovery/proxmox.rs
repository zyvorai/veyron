// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Proxmox VE inventory over its REST API (`/api2/json`), read-only, API-token auth.
//! Tested with a fake transport, not verified against a real Proxmox.

use futures_util::StreamExt;
use serde_json::Value;

use super::Discoverer;
use super::model::{DiscoveredDisk, DiscoveredNic, DiscoveredVm, Inventory, SCAN_LIMIT};
use super::transport::{DiscError, Req, Transport};

const CONFIG_CONCURRENCY: usize = 4;

pub struct ProxmoxClient<T: Transport> {
    pub transport: T,
    /// `PVEAPIToken=user@realm!name=secret`. Secret: never logged or returned.
    auth: String,
}

impl<T: Transport> ProxmoxClient<T> {
    pub fn new(transport: T, token_id: &str, token_secret: &str) -> Self {
        Self {
            transport,
            auth: format!("PVEAPIToken={token_id}={token_secret}"),
        }
    }

    fn get(&self, path: &str) -> Req {
        Req::get(path).header("Authorization", &self.auth)
    }
}

fn num(v: &Value) -> Option<u64> {
    v.as_u64()
        .or_else(|| v.as_f64().map(|f| f as u64))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}

/// `32G`, `512M`, `1T`, `100K`, bare bytes, to GiB (rounded up).
pub fn size_gib(s: &str) -> Option<u64> {
    let s = s.trim();
    let (digits, unit) = s.split_at(
        s.find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(s.len()),
    );
    let n: f64 = digits.parse().ok()?;
    let gib = match unit.trim().to_ascii_uppercase().as_str() {
        "T" | "TB" | "TIB" => n * 1024.0,
        "" => n / (1024.0 * 1024.0 * 1024.0),
        "G" | "GB" | "GIB" => n,
        "M" | "MB" | "MIB" => n / 1024.0,
        "K" | "KB" | "KIB" => n / (1024.0 * 1024.0),
        _ => return None,
    };
    Some(gib.ceil() as u64)
}

fn disk_bus(key: &str) -> Option<&'static str> {
    let (prefix, rest) = key.split_at(key.find(|c: char| c.is_ascii_digit())?);
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    match prefix {
        "scsi" => Some("scsi"),
        "virtio" => Some("virtio"),
        "sata" => Some("sata"),
        "ide" => Some("ide"),
        "nvme" => Some("nvme"),
        _ => None,
    }
}

fn is_net_key(key: &str) -> bool {
    key.strip_prefix("net")
        .is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()))
}

fn options(s: &str) -> (String, Vec<(String, String)>) {
    let mut parts = s.split(',');
    let first = parts.next().unwrap_or("").to_string();
    let kv = parts
        .filter_map(|p| {
            p.split_once('=')
                .map(|(k, v)| (k.to_string(), v.to_string()))
        })
        .collect();
    (first, kv)
}

/// Parse one `qemu/<id>/config` reply (the `data` object) into `vm`. Fields the config does not
/// carry keep the values from the resource list.
pub fn apply_config(vm: &mut DiscoveredVm, cfg: &Value) {
    let Some(map) = cfg.as_object() else {
        vm.notes.push("config is not an object".into());
        return;
    };
    let cores = map.get("cores").and_then(num).unwrap_or(1);
    let sockets = map.get("sockets").and_then(num).unwrap_or(1);
    let total = map.get("vcpus").and_then(num).unwrap_or(cores * sockets);
    vm.cpus = total.clamp(1, u32::MAX as u64) as u32;
    if let Some(m) = map.get("memory").and_then(num) {
        vm.memory_mib = m;
    }
    if let Some(o) = map.get("ostype").and_then(Value::as_str) {
        vm.guest_os = o.to_string();
    }
    vm.firmware = Some(
        if map.get("bios").and_then(Value::as_str) == Some("ovmf") {
            "efi"
        } else {
            "bios"
        }
        .to_string(),
    );
    vm.disks.clear();
    vm.nics.clear();
    let mut keys: Vec<&String> = map.keys().collect();
    keys.sort();
    for key in keys {
        let Some(raw) = map[key].as_str() else {
            continue;
        };
        if let Some(bus) = disk_bus(key) {
            let (volume, kv) = options(raw);
            let get = |k: &str| kv.iter().find(|(a, _)| a == k).map(|(_, v)| v.as_str());
            if get("media") == Some("cdrom") || volume == "none" {
                vm.notes.push(format!("{key}: removable media skipped"));
                continue;
            }
            let storage = volume.split_once(':').map(|(s, _)| s.to_string());
            let unsupported = if volume.starts_with('/') {
                Some("host block device passthrough".to_string())
            } else {
                None
            };
            vm.disks.push(DiscoveredDisk {
                label: key.clone(),
                size_gib: get("size").and_then(size_gib).unwrap_or(0),
                bus: bus.to_string(),
                storage,
                unsupported,
            });
        } else if is_net_key(key) {
            let (first, kv) = options(raw);
            let (model, mac) = first
                .split_once('=')
                .map(|(m, a)| (m.to_string(), Some(a.to_string())))
                .unwrap_or((first.clone(), None));
            let get = |k: &str| kv.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone());
            let network = get("bridge").map(|b| match get("tag") {
                Some(t) => format!("{b} (vlan {t})"),
                None => b,
            });
            vm.nics.push(DiscoveredNic {
                label: key.clone(),
                mac,
                network,
                model,
            });
        } else if key.starts_with("hostpci") || (key.starts_with("usb") && raw.contains("host=")) {
            vm.notes.push(format!("{key}: host device passthrough"));
        }
    }
}

fn from_resource(r: &Value) -> Option<DiscoveredVm> {
    let vmid = num(r.get("vmid")?)?;
    let status = r.get("status").and_then(Value::as_str).unwrap_or("");
    Some(DiscoveredVm {
        id: vmid.to_string(),
        name: r
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| format!("vm-{vmid}")),
        power_state: match status {
            "running" => "on",
            "stopped" => "off",
            "paused" | "suspended" => "suspended",
            _ => "unknown",
        }
        .to_string(),
        cpus: r.get("maxcpu").and_then(num).unwrap_or(1).max(1) as u32,
        memory_mib: r.get("maxmem").and_then(num).unwrap_or(0) / (1024 * 1024),
        host: r.get("node").and_then(Value::as_str).map(str::to_string),
        template: r.get("template").and_then(num) == Some(1),
        ..Default::default()
    })
}

fn safe_segment(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.' || b == b'_')
}

impl<T: Transport> Discoverer for ProxmoxClient<T> {
    async fn test(&self) -> Result<String, DiscError> {
        let v = self.transport.send(self.get("/api2/json/version")).await?;
        let d = &v["data"];
        let version = d["version"].as_str().ok_or_else(|| {
            DiscError::Upstream("the reply is not from a Proxmox VE API (no version)".into())
        })?;
        Ok(format!("Proxmox VE {version}"))
    }

    async fn inventory(&self) -> Result<Inventory, DiscError> {
        let v = self
            .transport
            .send(self.get("/api2/json/cluster/resources").query("type", "vm"))
            .await?;
        let rows = v["data"]
            .as_array()
            .ok_or_else(|| DiscError::Upstream("unexpected reply from cluster/resources".into()))?;
        let mut inv = Inventory {
            platform: "proxmox".into(),
            ..Default::default()
        };
        let mut containers = 0usize;
        let mut vms: Vec<(DiscoveredVm, String)> = Vec::new();
        for r in rows {
            match r.get("type").and_then(Value::as_str) {
                Some("qemu") => {
                    if let Some(vm) = from_resource(r) {
                        if vms.len() >= SCAN_LIMIT {
                            inv.truncated = true;
                            continue;
                        }
                        let node = vm.host.clone().unwrap_or_default();
                        vms.push((vm, node));
                    }
                }
                Some("lxc") => containers += 1,
                _ => {}
            }
        }
        if containers > 0 {
            inv.skipped.push(format!(
                "{containers} LXC container(s): containers are not virtual machines and are not migrated"
            ));
        }
        let fetched: Vec<DiscoveredVm> = futures_util::stream::iter(vms)
            .map(|(mut vm, node)| async move {
                if !safe_segment(&node) || !safe_segment(&vm.id) {
                    vm.notes.push("unusable node or id; config not read".into());
                    return vm;
                }
                let path = format!("/api2/json/nodes/{node}/qemu/{}/config", vm.id);
                match self.transport.send(self.get(&path)).await {
                    Ok(c) => apply_config(&mut vm, &c["data"]),
                    Err(e) => vm.notes.push(format!("config not readable: {e}")),
                }
                vm
            })
            .buffered(CONFIG_CONCURRENCY)
            .collect()
            .await;
        inv.vms = fetched;
        inv.vms.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(inv)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery::transport::fake::FakeTransport;
    use serde_json::json;

    fn fake() -> FakeTransport {
        FakeTransport::default()
            .on("GET /api2/json/version", json!({"data": {"version": "8.2.4", "release": "8.2"}}))
            .on(
                "GET /api2/json/cluster/resources",
                json!({"data": [
                    {"type": "qemu", "vmid": 100, "name": "web01", "node": "pve1", "status": "running", "maxcpu": 4, "maxmem": 8589934592u64},
                    {"type": "qemu", "vmid": 101, "name": "db01", "node": "pve2", "status": "stopped", "maxcpu": 2, "maxmem": 4294967296u64},
                    {"type": "qemu", "vmid": 102, "name": "tpl", "node": "pve1", "status": "stopped", "template": 1},
                    {"type": "lxc", "vmid": 200, "name": "ct", "node": "pve1", "status": "running"},
                    {"type": "storage", "id": "local"}
                ]}),
            )
            .on(
                "GET /api2/json/nodes/pve1/qemu/100/config",
                json!({"data": {
                    "cores": 2, "sockets": 2, "memory": 8192, "ostype": "l26", "bios": "ovmf",
                    "scsi0": "local-lvm:vm-100-disk-0,iothread=1,size=32G",
                    "scsi1": "ceph:vm-100-disk-1,size=1T",
                    "ide2": "local:iso/debian.iso,media=cdrom,size=600M",
                    "net0": "virtio=BC:24:11:AA:BB:CC,bridge=vmbr0,tag=20,firewall=1",
                    "hostpci0": "0000:01:00.0"
                }}),
            )
            .on(
                "GET /api2/json/nodes/pve2/qemu/101/config",
                json!({"data": {"cores": 2, "memory": 4096, "ostype": "win10",
                    "sata0": "/dev/disk/by-id/ata-x,size=500G", "net0": "e1000=11:22:33:44:55:66,bridge=vmbr1"}}),
            )
            .fail(
                "GET /api2/json/nodes/pve1/qemu/102/config",
                DiscError::Upstream("HTTP 500".into()),
            )
    }

    #[tokio::test]
    async fn tests_the_connection_with_the_token_header_only() {
        let c = ProxmoxClient::new(fake(), "root@pam!veyron", "s3cret");
        assert_eq!(c.test().await.unwrap(), "Proxmox VE 8.2.4");
        let h = c.transport.seen_headers.lock().unwrap();
        assert_eq!(h[0][0].1, "PVEAPIToken=root@pam!veyron=s3cret");
    }

    #[tokio::test]
    async fn lists_vms_with_disks_nics_and_host() {
        let c = ProxmoxClient::new(fake(), "root@pam!veyron", "s3cret");
        let inv = c.inventory().await.unwrap();
        assert_eq!(inv.platform, "proxmox");
        assert_eq!(inv.vms.len(), 3);
        assert!(inv.skipped[0].contains("1 LXC"));
        let web = inv.vms.iter().find(|v| v.name == "web01").unwrap();
        assert_eq!(
            (web.cpus, web.memory_mib, web.power_state.as_str()),
            (4, 8192, "on")
        );
        assert_eq!(web.host.as_deref(), Some("pve1"));
        assert_eq!(web.firmware.as_deref(), Some("efi"));
        assert_eq!(web.guest_os, "l26");
        assert_eq!(web.disks.len(), 2);
        assert_eq!(web.disks[0].size_gib, 32);
        assert_eq!(web.disks[0].storage.as_deref(), Some("local-lvm"));
        assert_eq!(web.disks[1].size_gib, 1024);
        assert_eq!(web.nics[0].mac.as_deref(), Some("BC:24:11:AA:BB:CC"));
        assert_eq!(web.nics[0].network.as_deref(), Some("vmbr0 (vlan 20)"));
        assert_eq!(web.nics[0].model, "virtio");
        assert!(web.notes.iter().any(|n| n.contains("media skipped")));
        assert!(web.notes.iter().any(|n| n.contains("passthrough")));
        let db = inv.vms.iter().find(|v| v.name == "db01").unwrap();
        assert_eq!(db.power_state, "off");
        assert!(db.disks[0].unsupported.is_some());
        assert_eq!(db.firmware.as_deref(), Some("bios"));
    }

    #[tokio::test]
    async fn one_unreadable_config_does_not_fail_the_scan() {
        let c = ProxmoxClient::new(fake(), "root@pam!veyron", "s3cret");
        let inv = c.inventory().await.unwrap();
        let tpl = inv.vms.iter().find(|v| v.name == "tpl").unwrap();
        assert!(tpl.template);
        assert!(tpl.notes[0].contains("config not readable"));
    }

    #[test]
    fn sizes_convert_to_gib() {
        assert_eq!(size_gib("32G"), Some(32));
        assert_eq!(size_gib("1T"), Some(1024));
        assert_eq!(size_gib("512M"), Some(1));
        assert_eq!(size_gib("100K"), Some(1));
        assert_eq!(size_gib("34359738368"), Some(32));
        assert_eq!(size_gib("zz"), None);
    }

    #[tokio::test]
    async fn a_non_proxmox_reply_is_called_out() {
        let t = FakeTransport::default().on("GET /api2/json/version", json!({"x": 1}));
        let c = ProxmoxClient::new(t, "a@b!c", "d");
        assert!(
            c.test()
                .await
                .unwrap_err()
                .to_string()
                .contains("not from a Proxmox")
        );
    }
}
