// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Hyper-V inventory over WinRM (HTTPS, Basic auth), read-only. Runs two FIXED PowerShell scripts
//! (a connection check and a `Get-VM` inventory that prints JSON); nothing from a request is ever
//! part of a script.
//!
//! Tested against a recorded/fake WinRM transport, not verified against a real Hyper-V host.
//! Needs WinRM over HTTPS with Basic authentication enabled on the host (`AllowBasic`); NTLM and
//! Kerberos are not supported.

use serde_json::Value;

use super::Discoverer;
use super::model::{DiscoveredDisk, DiscoveredNic, DiscoveredVm, Inventory, SCAN_LIMIT};
use super::transport::{DiscError, HttpsTransport};
use super::winrm::{Soap, SoapReply, WinRm};

/// Connection check. Fixed text.
pub const TEST_SCRIPT: &str = "$ErrorActionPreference='Stop'; \
$n=@(Get-Command Get-VM -ErrorAction Stop).Count; \
Write-Output ('Hyper-V host ' + $env:COMPUTERNAME + ' (' + [Environment]::OSVersion.VersionString + ')')";

/// Read-only inventory: `Get-VM` with selected properties, printed as JSON. Fixed text; this is
/// also what an operator can run by hand to produce an import file.
pub const INVENTORY_SCRIPT: &str = "$ErrorActionPreference='Stop'; $ProgressPreference='SilentlyContinue'; \
@(Get-VM | ForEach-Object { $vm=$_; [pscustomobject]@{ \
id=$vm.Id.ToString(); name=$vm.Name; state=[string]$vm.State; generation=[int]$vm.Generation; \
cpus=[int]$vm.ProcessorCount; memory_bytes=[int64]$vm.MemoryStartup; \
disks=@(Get-VMHardDiskDrive -VM $vm | ForEach-Object { $d=$_; $sz=$null; \
if ($d.Path) { try { $sz=[int64](Get-VHD -Path $d.Path -ErrorAction Stop).Size } catch {} }; \
[pscustomobject]@{ path=$d.Path; size_bytes=$sz; controller=[string]$d.ControllerType } }); \
nics=@(Get-VMNetworkAdapter -VM $vm | ForEach-Object { [pscustomobject]@{ \
name=$_.Name; switch=$_.SwitchName; mac=$_.MacAddress; legacy=[bool]$_.IsLegacy } }) } }) \
| ConvertTo-Json -Depth 4 -Compress";

/// HTTPS to the host's `/wsman` with Basic auth; the credentials never leave this struct.
pub struct HttpsSoap {
    transport: HttpsTransport,
    user: String,
    pass: String,
}

impl HttpsSoap {
    pub fn new(transport: HttpsTransport, user: &str, pass: &str) -> Self {
        Self {
            transport,
            user: user.to_string(),
            pass: pass.to_string(),
        }
    }
}

impl Soap for HttpsSoap {
    async fn post(&self, envelope: String) -> Result<SoapReply, DiscError> {
        let (status, body) = self
            .transport
            .post_xml("/wsman", &self.user, &self.pass, envelope)
            .await?;
        Ok(SoapReply {
            status,
            body: String::from_utf8_lossy(&body).into_owned(),
        })
    }
}

pub struct HypervClient<S: Soap> {
    pub(crate) winrm: WinRm<S>,
}

impl<S: Soap> HypervClient<S> {
    pub fn new(soap: S, origin: &str) -> Self {
        Self {
            winrm: WinRm::new(soap, origin),
        }
    }
}

fn failed(what: &str, exit: i32, stderr: &str) -> DiscError {
    let s: String = stderr
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(200)
        .collect();
    DiscError::Upstream(format!(
        "{what} failed on the host (exit {exit}): {}",
        s.trim()
    ))
}

impl<S: Soap> Discoverer for HypervClient<S> {
    async fn test(&self) -> Result<String, DiscError> {
        let out = self.winrm.run_ps(TEST_SCRIPT).await?;
        if out.exit_code != 0 {
            return Err(failed("the Hyper-V check", out.exit_code, &out.stderr));
        }
        let line = out.stdout.lines().next().unwrap_or("").trim();
        if line.is_empty() {
            return Err(DiscError::Upstream(
                "the host ran the check but printed nothing".into(),
            ));
        }
        Ok(line.chars().take(120).collect())
    }

    async fn inventory(&self) -> Result<Inventory, DiscError> {
        let out = self.winrm.run_ps(INVENTORY_SCRIPT).await?;
        if out.exit_code != 0 {
            return Err(failed("Get-VM", out.exit_code, &out.stderr));
        }
        parse_inventory(&out.stdout)
    }
}

fn gib_up(bytes: u64) -> u64 {
    bytes.div_ceil(1024 * 1024 * 1024)
}

fn power(state: &str) -> &'static str {
    match state {
        "Running" | "Starting" | "Resuming" => "on",
        "Off" | "Stopping" | "ShuttingDown" => "off",
        "Paused" | "Saved" | "Saving" | "Pausing" => "suspended",
        _ => "unknown",
    }
}

fn mac(raw: &str) -> Option<String> {
    let h: String = raw.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if h.len() != 12 {
        return None;
    }
    Some(
        h.as_bytes()
            .chunks(2)
            .map(|p| String::from_utf8_lossy(p).to_ascii_lowercase())
            .collect::<Vec<_>>()
            .join(":"),
    )
}

fn bus(controller: &str) -> &'static str {
    match controller {
        "SCSI" => "scsi",
        "IDE" => "ide",
        _ => "unknown",
    }
}

/// Parse the JSON the inventory script prints: an array, a single object (PowerShell unrolls a
/// one-element array) or nothing (no VMs).
pub fn parse_inventory(stdout: &str) -> Result<Inventory, DiscError> {
    let text = stdout.trim().trim_start_matches('\u{feff}');
    let mut inv = Inventory {
        platform: "hyperv".into(),
        ..Default::default()
    };
    if text.is_empty() {
        return Ok(inv);
    }
    let v: Value = serde_json::from_str(text)
        .map_err(|e| DiscError::Upstream(format!("the host's Get-VM output is not JSON: {e}")))?;
    let list = match v {
        Value::Array(a) => a,
        Value::Null => Vec::new(),
        o @ Value::Object(_) => vec![o],
        _ => return Err(DiscError::Upstream("unexpected Get-VM output".into())),
    };
    let as_list = |v: &Value| -> Vec<Value> {
        match v {
            Value::Array(a) => a.clone(),
            Value::Object(_) => vec![v.clone()],
            _ => Vec::new(),
        }
    };
    for item in list {
        if inv.vms.len() >= SCAN_LIMIT {
            inv.truncated = true;
            break;
        }
        let s = |k: &str| item[k].as_str().unwrap_or_default().to_string();
        let mut notes = vec![
            "Hyper-V does not report the guest OS through Get-VM; the planner treats it as unknown"
                .to_string(),
        ];
        let mut disks = Vec::new();
        for d in as_list(&item["disks"]) {
            let path = d["path"].as_str().unwrap_or_default();
            let label = path
                .rsplit(['\\', '/'])
                .next()
                .filter(|l| !l.is_empty())
                .unwrap_or("disk")
                .to_string();
            let unsupported = if path.is_empty() {
                Some("pass-through (physical) disk or empty drive: nothing to export".to_string())
            } else {
                None
            };
            let size = d["size_bytes"].as_u64();
            if size.is_none() && unsupported.is_none() {
                notes.push(format!("{label}: size not readable (Get-VHD failed)"));
            }
            disks.push(DiscoveredDisk {
                label,
                size_gib: size.map(gib_up).unwrap_or(0),
                bus: bus(d["controller"].as_str().unwrap_or_default()).into(),
                storage: path
                    .rsplit_once(['\\', '/'])
                    .map(|(dir, _)| dir.to_string())
                    .filter(|d| !d.is_empty()),
                unsupported,
            });
        }
        let nics = as_list(&item["nics"])
            .iter()
            .map(|n| DiscoveredNic {
                label: n["name"].as_str().unwrap_or_default().to_string(),
                mac: n["mac"].as_str().and_then(mac),
                network: n["switch"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
                model: if n["legacy"].as_bool() == Some(true) {
                    "legacy".into()
                } else {
                    "synthetic".into()
                },
            })
            .collect();
        inv.vms.push(DiscoveredVm {
            id: s("id"),
            name: s("name"),
            power_state: power(item["state"].as_str().unwrap_or_default()).into(),
            cpus: item["cpus"].as_u64().unwrap_or(0) as u32,
            memory_mib: item["memory_bytes"].as_u64().unwrap_or(0) / (1024 * 1024),
            disks,
            nics,
            guest_os: String::new(),
            host: None,
            firmware: match item["generation"].as_u64() {
                Some(1) => Some("bios".into()),
                Some(2) => Some("efi".into()),
                _ => None,
            },
            template: false,
            notes,
        });
    }
    Ok(inv)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery::winrm::fake::{FakeHost, receive_done};

    const SAMPLE: &str = r#"[
      {"id":"b1","name":"web1","state":"Running","generation":2,"cpus":4,"memory_bytes":8589934592,
       "disks":[{"path":"D:\\VMs\\web1\\web1.vhdx","size_bytes":53687091201,"controller":"SCSI"}],
       "nics":[{"name":"Network Adapter","switch":"External","mac":"00155D010203","legacy":false}]},
      {"id":"b2","name":"old","state":"Off","generation":1,"cpus":1,"memory_bytes":1073741824,
       "disks":[{"path":"","size_bytes":null,"controller":"IDE"}],"nics":[]}
    ]"#;

    #[test]
    fn the_inventory_is_mapped_honestly() {
        let inv = parse_inventory(SAMPLE).unwrap();
        assert_eq!(inv.platform, "hyperv");
        let w = &inv.vms[0];
        assert_eq!(
            (w.name.as_str(), w.power_state.as_str(), w.cpus),
            ("web1", "on", 4)
        );
        assert_eq!(w.memory_mib, 8192);
        assert_eq!(w.firmware.as_deref(), Some("efi"));
        assert_eq!(w.disks[0].size_gib, 51, "rounded up from 50 GiB + 1 byte");
        assert_eq!(w.disks[0].label, "web1.vhdx");
        assert_eq!(w.disks[0].bus, "scsi");
        assert_eq!(w.disks[0].storage.as_deref(), Some("D:\\VMs\\web1"));
        assert_eq!(w.nics[0].mac.as_deref(), Some("00:15:5d:01:02:03"));
        assert_eq!(w.nics[0].network.as_deref(), Some("External"));
        assert_eq!(w.guest_os, "", "Get-VM does not report it");
        assert!(w.notes[0].contains("guest OS"));
        let o = &inv.vms[1];
        assert_eq!(
            (o.power_state.as_str(), o.firmware.as_deref()),
            ("off", Some("bios"))
        );
        assert!(
            o.disks[0]
                .unsupported
                .as_ref()
                .unwrap()
                .contains("pass-through")
        );
    }

    #[test]
    fn a_single_vm_is_an_object_not_an_array_and_no_vms_is_empty_output() {
        let one = r#"{"id":"x","name":"solo","state":"Paused","generation":2,"cpus":2,
            "memory_bytes":2147483648,"disks":{"path":"C:\\a.vhd","size_bytes":1073741824,"controller":"SCSI"},
            "nics":null}"#;
        let inv = parse_inventory(one).unwrap();
        assert_eq!(inv.vms.len(), 1);
        assert_eq!(inv.vms[0].power_state, "suspended");
        assert_eq!(inv.vms[0].disks.len(), 1);
        assert!(inv.vms[0].nics.is_empty());
        assert!(parse_inventory("  \n").unwrap().vms.is_empty());
        assert!(parse_inventory("null").unwrap().vms.is_empty());
        assert!(matches!(
            parse_inventory("<html>"),
            Err(DiscError::Upstream(_))
        ));
        assert!(matches!(parse_inventory("42"), Err(DiscError::Upstream(_))));
    }

    #[test]
    fn an_unreadable_disk_size_is_noted_not_invented() {
        let inv = parse_inventory(
            r#"[{"id":"x","name":"n","state":"Off","generation":2,"cpus":1,"memory_bytes":1,
            "disks":[{"path":"C:\\a.vhdx","size_bytes":null,"controller":"SCSI"}],"nics":[]}]"#,
        )
        .unwrap();
        assert_eq!(inv.vms[0].disks[0].size_gib, 0);
        assert!(
            inv.vms[0]
                .notes
                .iter()
                .any(|n| n.contains("size not readable"))
        );
    }

    #[tokio::test]
    async fn scan_runs_the_fixed_inventory_script_over_winrm() {
        let host = FakeHost::new(vec![receive_done(SAMPLE, "", 0)]);
        let c = HypervClient::new(host, "https://hv.example.com:5986");
        let inv = c.inventory().await.unwrap();
        assert_eq!(inv.vms.len(), 2);
        let sent = c.winrm.soap.sent.lock().unwrap().clone();
        let wanted = crate::discovery::winrm::encode_command(INVENTORY_SCRIPT);
        assert!(sent.iter().any(|e| e.contains(&wanted)));
    }

    #[tokio::test]
    async fn test_reports_the_host_line_and_a_failing_script_is_an_error() {
        let ok = FakeHost::new(vec![receive_done(
            "Hyper-V host HV01 (Microsoft Windows NT 10.0.20348.0)\r\n",
            "",
            0,
        )]);
        let c = HypervClient::new(ok, "https://h");
        assert!(c.test().await.unwrap().starts_with("Hyper-V host HV01"));
        let bad = FakeHost::new(vec![receive_done(
            "",
            "Get-VM : The term is not recognized",
            1,
        )]);
        let e = HypervClient::new(bad, "https://h")
            .test()
            .await
            .unwrap_err();
        assert!(matches!(e, DiscError::Upstream(m) if m.contains("not recognized")));
        let none = FakeHost::new(vec![receive_done("", "", 0)]);
        assert!(HypervClient::new(none, "https://h").test().await.is_err());
    }

    #[test]
    fn the_scripts_are_read_only() {
        for s in [TEST_SCRIPT, INVENTORY_SCRIPT] {
            for verb in [
                "Set-",
                "New-",
                "Remove-",
                "Start-",
                "Stop-",
                "Restart-",
                "Invoke-",
                "Add-",
                "Import-",
                "Export-",
                "Move-",
                "Checkpoint-",
                "Save-",
                "Suspend-",
                "Resume-",
                "Enable-",
                "Disable-",
                "Out-File",
                "iex",
                "DownloadString",
            ] {
                assert!(!s.contains(verb), "script contains {verb}");
            }
        }
        assert!(INVENTORY_SCRIPT.contains("Get-VM "));
        assert!(
            (INVENTORY_SCRIPT.len() + TEST_SCRIPT.len()) * 4 / 3 * 2 < 8000,
            "the encoded command line must stay under the 8191 character limit"
        );
    }
}
