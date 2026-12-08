// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
//! Reserve VM capacity with ConfigMap resourceVersion CAS across API replicas.
//! Ambiguous creates retain reservations until inventory observes the VM or an administrator reviews them.
//! Resizes hold their target size only while the Machine is being patched.
//! This covers writes made through Veyron; it is not a cluster admission webhook.
use crate::{
    config::VMConfig,
    enterprise::planning::{Capacity, quantity},
    kube::KubeClient,
};
use anyhow::{Result, anyhow, bail};
use k8s_openapi::api::core::v1::{ConfigMap, Namespace, ResourceQuota};
use kube::api::ListParams;
use kube::{Api, api::PostParams};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
const LEDGER: &str = "veyron-vm-admission";
/// A hold left behind by a crashed resize is dropped after this long.
const RESIZE_HOLD_SECS: i64 = 600;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct Ledger {
    pending: BTreeMap<String, Capacity>,
    #[serde(default)]
    resizing: BTreeMap<String, Hold>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Hold {
    size: Capacity,
    at: i64,
}

/// The tenant budget refused a create or resize. Handlers answer it with 409.
#[derive(Debug)]
pub struct QuotaExceeded(pub String);

impl std::fmt::Display for QuotaExceeded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for QuotaExceeded {}
fn add(total: &mut Capacity, r: &Capacity) -> Result<()> {
    total.cpu_millis = total
        .cpu_millis
        .checked_add(r.cpu_millis)
        .ok_or_else(|| anyhow!("CPU overflow"))?;
    total.memory_bytes = total
        .memory_bytes
        .checked_add(r.memory_bytes)
        .ok_or_else(|| anyhow!("memory overflow"))?;
    total.gpu = total
        .gpu
        .checked_add(r.gpu)
        .ok_or_else(|| anyhow!("GPU overflow"))?;
    Ok(())
}
fn number(v: &Value, path: &str, default: u64) -> Result<u64> {
    match v.pointer(path) {
        None => Ok(default),
        Some(v) => v
            .as_u64()
            .ok_or_else(|| anyhow!("invalid resource field {path}")),
    }
}
fn q(v: &Value, path: &str, cpu: bool) -> Result<u64> {
    let s = v
        .pointer(path)
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("resource sizing unresolved at {path}"))?;
    quantity(s, cpu).map_err(|e| anyhow!(e))
}
pub(crate) fn object_size(v: &Value, kairon: bool) -> Result<Capacity> {
    if kairon {
        // The larger of the size and its hot-add ceiling: a cold resize can leave an older,
        // smaller ceiling behind.
        let largest = |field: &str, max_field: &str, is_cpu: bool| -> Result<u64> {
            let size = q(v, &format!("/spec/resources/{field}"), is_cpu);
            if v.pointer(&format!("/spec/resources/{max_field}")).is_none() {
                return size;
            }
            let ceiling = q(v, &format!("/spec/resources/{max_field}"), is_cpu)?;
            Ok(size.map_or(ceiling, |s| s.max(ceiling)))
        };
        let cpu = largest("cpu", "maxCpu", true)?;
        let mem = largest("memory", "maxMemory", false)?;
        Ok(Capacity {
            cpu_millis: cpu,
            memory_bytes: mem,
            gpu: v
                .pointer("/spec/deviceClaims")
                .and_then(Value::as_array)
                .map_or(0, |a| a.len() as u64),
        })
    } else {
        if v.pointer("/spec/instancetype").is_some() {
            bail!("cannot safely account unresolved instancetype VM");
        }
        let base = "/spec/template/spec/domain";
        let cpu = if v.pointer(&format!("{base}/cpu")).is_some() {
            let cores = number(v, &format!("{base}/cpu/cores"), 1)?;
            let sockets = number(
                v,
                &format!("{base}/cpu/maxSockets"),
                number(v, &format!("{base}/cpu/sockets"), 1)?,
            )?;
            cores
                .checked_mul(sockets)
                .and_then(|n| n.checked_mul(number(v, &format!("{base}/cpu/threads"), 1).ok()?))
                .and_then(|n| n.checked_mul(1000))
                .ok_or_else(|| anyhow!("CPU overflow"))?
        } else {
            q(v, &format!("{base}/resources/requests/cpu"), true)?
        };
        let mem = [
            "/memory/maxGuest",
            "/memory/guest",
            "/resources/requests/memory",
        ]
        .iter()
        .find_map(|s| {
            let p = format!("{base}{s}");
            v.pointer(&p).map(|_| p)
        })
        .ok_or_else(|| anyhow!("memory unresolved"))?;
        if v.pointer(&format!("{base}/devices/hostDevices"))
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty())
        {
            bail!("host device accounting requires administrator review");
        }
        Ok(Capacity {
            cpu_millis: cpu,
            memory_bytes: q(v, &mem, false)?,
            gpu: v
                .pointer(&format!("{base}/devices/gpus"))
                .and_then(Value::as_array)
                .map_or(0, |a| a.len() as u64),
        })
    }
}
fn config_size(c: &VMConfig) -> Result<Capacity> {
    // A Kairon instance-type create leaves sizing to the controller, but Veyron resolved the
    // type when it built the request and recorded the size so the quota check can count it.
    let resolved = c
        .annotations
        .get(crate::kairon::instance_types::ANN_RESOLVED_SIZE)
        .and_then(|a| serde_json::from_str::<crate::kairon::MachineResources>(a).ok());
    let type_sized = c.instancetype.is_some() && resolved.is_some();
    if type_sized && c.memory.size.is_empty() && c.host_devices.is_empty() {
        if let Some(r) = resolved {
            let cpu = r.max_cpu.as_deref().unwrap_or(&r.cpu);
            let mem = r.max_memory.as_deref().unwrap_or(&r.memory);
            let cap = Capacity {
                cpu_millis: quantity(cpu, true).map_err(|e| anyhow!(e))?,
                memory_bytes: quantity(mem, false).map_err(|e| anyhow!(e))?,
                gpu: c.gpus.len() as u64,
            };
            if cap.cpu_millis == 0 || cap.memory_bytes == 0 {
                bail!("positive CPU and memory required");
            }
            return Ok(cap);
        }
    }
    if (c.instancetype.is_some() && !type_sized) || !c.host_devices.is_empty() {
        bail!("managed tenant quotas require explicit sizing and no unclassified host devices");
    }
    let cpu = u64::from(c.cpu.cores)
        .checked_mul(u64::from(c.cpu.sockets))
        .and_then(|n| n.checked_mul(u64::from(c.cpu.threads)))
        .and_then(|n| n.checked_mul(1000))
        .ok_or_else(|| anyhow!("CPU overflow"))?;
    let mem = quantity(
        c.memory.max_guest.as_deref().unwrap_or(&c.memory.size),
        false,
    )
    .map_err(|e| anyhow!(e))?;
    let mem = mem.max(quantity(&c.memory.size, false).map_err(|e| anyhow!(e))?);
    if cpu == 0 || mem == 0 {
        bail!("positive CPU and memory required");
    }
    Ok(Capacity {
        cpu_millis: cpu,
        memory_bytes: mem,
        gpu: c.gpus.len() as u64,
    })
}
fn fits(total: &Capacity, count: u64, limits: &Capacity, max_vms: u64) -> bool {
    limits.fits(total) && count <= max_vms
}

pub async fn reserve(client: &KubeClient, config: &VMConfig) -> Result<()> {
    reserve_sized(client, &config.namespace, &config.name, || {
        config_size(config)
    })
    .await
}

/// The same check for a Machine that is about to be created as it is, such as a clone.
pub async fn reserve_machine(client: &KubeClient, machine: &crate::kairon::Machine) -> Result<()> {
    reserve_sized(client, machine.namespace(), machine.name(), || {
        object_size(&serde_json::to_value(machine)?, true)
    })
    .await
}

/// The CPU/memory/GPU and VM-count limits of a tenant namespace; None when it is not a tenant.
async fn tenant_limits(client: &KubeClient, namespace: &str) -> Result<Option<(Capacity, u64)>> {
    let ns = Api::<Namespace>::all(client.client())
        .get(namespace)
        .await?;
    if !ns
        .metadata
        .labels
        .as_ref()
        .is_some_and(|l| l.contains_key("veyron.io/tenant"))
    {
        return Ok(None);
    }
    if ns
        .metadata
        .labels
        .as_ref()
        .and_then(|l| l.get("veyron.io/vm-backend"))
        .map(String::as_str)
        != Some(crate::api::vm_backend::BACKEND)
    {
        bail!(
            "managed namespace backend label is missing or mismatched; inspect inventory before adopting"
        );
    }
    let quota = Api::<ResourceQuota>::namespaced(client.client(), namespace)
        .get("tenant-quota")
        .await?;
    let hard = quota
        .spec
        .and_then(|s| s.hard)
        .ok_or_else(|| anyhow!("tenant quota has no limits"))?;
    let get = |key: &str, cpu: bool| -> Result<u64> {
        quantity(
            &hard
                .get(key)
                .ok_or_else(|| anyhow!("missing quota {key}"))?
                .0,
            cpu,
        )
        .map_err(|e| anyhow!(e))
    };
    let limits = Capacity {
        cpu_millis: get("limits.cpu", true)?,
        memory_bytes: get("limits.memory", false)?,
        gpu: get("requests.nvidia.com/gpu", false)?,
    };
    let count_key = "count/machines.kairon.zyvor.dev";
    Ok(Some((limits, get(count_key, false)?)))
}

/// The ledger ConfigMap and its contents; `existing` says whether it is already stored.
async fn read_ledger(api: &Api<ConfigMap>, namespace: &str) -> Result<(ConfigMap, Ledger, bool)> {
    let existing = api.get_opt(LEDGER).await?;
    let stored = existing.is_some();
    let cm = existing.unwrap_or_else(|| ConfigMap {
        metadata: kube::api::ObjectMeta {
            name: Some(LEDGER.into()),
            namespace: Some(namespace.to_string()),
            labels: Some(BTreeMap::from([(
                "veyron.io/type".into(),
                "tenant-admission".into(),
            )])),
            ..Default::default()
        },
        ..Default::default()
    });
    let ledger: Ledger = match cm.data.as_ref().and_then(|d| d.get("ledger.json")) {
        Some(raw) => serde_json::from_str(raw)?,
        None if !stored => Ledger::default(),
        None => bail!("tenant admission ledger corrupt"),
    };
    Ok((cm, ledger, stored))
}

/// False when another writer got there first and the caller should start over.
async fn write_ledger(
    api: &Api<ConfigMap>,
    mut cm: ConfigMap,
    ledger: &Ledger,
    stored: bool,
) -> Result<bool> {
    cm.data
        .get_or_insert_with(BTreeMap::new)
        .insert("ledger.json".into(), serde_json::to_string(ledger)?);
    let result = if stored {
        api.replace(LEDGER, &PostParams::default(), &cm).await
    } else {
        api.create(&PostParams::default(), &cm).await
    };
    match result {
        Ok(_) => Ok(true),
        Err(kube::Error::Api(e)) if e.code == 409 => Ok(false),
        Err(e) => Err(e.into()),
    }
}

async fn inventory(client: &KubeClient, namespace: &str) -> Result<BTreeMap<String, Capacity>> {
    let mut out = BTreeMap::new();
    for vm in Api::<crate::kairon::Machine>::namespaced(client.client(), namespace)
        .list(&ListParams::default())
        .await?
        .items
    {
        let name = vm
            .metadata
            .name
            .clone()
            .ok_or_else(|| anyhow!("Machine missing name"))?;
        out.insert(name, object_size(&serde_json::to_value(vm)?, true)?);
    }
    Ok(out)
}

fn largest(a: &Capacity, b: &Capacity) -> Capacity {
    Capacity {
        cpu_millis: a.cpu_millis.max(b.cpu_millis),
        memory_bytes: a.memory_bytes.max(b.memory_bytes),
        gpu: a.gpu.max(b.gpu),
    }
}

/// What every other VM takes: Machines, creates not yet observed, and resizes in flight.
fn used_by_others(
    inventory: &BTreeMap<String, Capacity>,
    ledger: &Ledger,
    except: &str,
) -> Result<Capacity> {
    let mut total = Capacity {
        cpu_millis: 0,
        memory_bytes: 0,
        gpu: 0,
    };
    for (name, size) in inventory.iter().chain(
        ledger
            .pending
            .iter()
            .filter(|(n, _)| !inventory.contains_key(*n)),
    ) {
        if name == except {
            continue;
        }
        match ledger.resizing.get(name) {
            Some(hold) => add(&mut total, &largest(size, &hold.size))?,
            None => add(&mut total, size)?,
        }
    }
    Ok(total)
}

fn grows(old: &Capacity, new: &Capacity) -> bool {
    !old.fits(new)
}

/// Only what grows is checked, so shrinking is always allowed, even in a tenant over budget.
fn resize_fits(others: &Capacity, old: &Capacity, new: &Capacity, limits: &Capacity) -> bool {
    let ok = |others: u64, old: u64, new: u64, limit: u64| {
        new <= old || others.checked_add(new).is_some_and(|t| t <= limit)
    };
    ok(
        others.cpu_millis,
        old.cpu_millis,
        new.cpu_millis,
        limits.cpu_millis,
    ) && ok(
        others.memory_bytes,
        old.memory_bytes,
        new.memory_bytes,
        limits.memory_bytes,
    ) && ok(others.gpu, old.gpu, new.gpu, limits.gpu)
}

/// `size` is only called for tenant namespaces, so unsized creates elsewhere are unaffected.
async fn reserve_sized(
    client: &KubeClient,
    namespace: &str,
    vm_name: &str,
    size: impl FnOnce() -> Result<Capacity>,
) -> Result<()> {
    let Some((limits, max_vms)) = tenant_limits(client, namespace).await? else {
        return Ok(());
    };
    let request = size()?;
    let api = Api::<ConfigMap>::namespaced(client.client(), namespace);
    for _ in 0..10 {
        let (cm, mut ledger, stored) = read_ledger(&api, namespace).await?;
        let inventory = inventory(client, namespace).await?;
        ledger
            .pending
            .retain(|name, _| !inventory.contains_key(name));
        if inventory.contains_key(vm_name) || ledger.pending.contains_key(vm_name) {
            bail!("VM already exists or a pending create requires review");
        }
        let mut total = used_by_others(&inventory, &ledger, vm_name)?;
        add(&mut total, &request)?;
        if !fits(
            &total,
            inventory.len() as u64 + ledger.pending.len() as u64 + 1,
            &limits,
            max_vms,
        ) {
            return Err(QuotaExceeded("tenant VM/CPU/memory/GPU quota exceeded".into()).into());
        }
        ledger.pending.insert(vm_name.to_string(), request.clone());
        if write_ledger(&api, cm, &ledger, stored).await? {
            return Ok(());
        }
    }
    bail!("tenant admission busy; retry later")
}

/// Budget held for a resize. Release it once the Machine has been patched (or the patch failed).
#[must_use = "release the hold after patching the Machine"]
pub struct ResizeHold {
    api: Api<ConfigMap>,
    namespace: String,
    name: String,
}

impl ResizeHold {
    /// Best effort: a hold that cannot be removed expires by itself.
    pub async fn release(self) {
        for _ in 0..10 {
            let outcome = async {
                let (cm, mut ledger, stored) = read_ledger(&self.api, &self.namespace).await?;
                if ledger.resizing.remove(&self.name).is_none() {
                    return Ok(true);
                }
                write_ledger(&self.api, cm, &ledger, stored).await
            }
            .await;
            match outcome {
                Ok(true) => return,
                Ok(false) => continue,
                Err::<bool, anyhow::Error>(e) => {
                    log::warn!(
                        "could not release the resize hold of {}/{}: {e:#}",
                        self.namespace,
                        self.name
                    );
                    return;
                }
            }
        }
    }
}

/// Admission for a change of an existing Machine's size: `target` is the Machine as it is about
/// to be written. Returns a hold when the tenant budget is affected, None otherwise.
pub async fn reserve_resize(
    client: &KubeClient,
    current: &crate::kairon::Machine,
    target: &crate::kairon::Machine,
) -> Result<Option<ResizeHold>> {
    admit_resize(client, current, target, true).await
}

/// The same verdict without holding anything, for dry runs.
pub async fn check_resize(
    client: &KubeClient,
    current: &crate::kairon::Machine,
    target: &crate::kairon::Machine,
) -> Result<()> {
    admit_resize(client, current, target, false)
        .await
        .map(|_| ())
}

/// Whether a change touches anything the tenant budget counts.
fn changes_size(current: &crate::kairon::Machine, target: &crate::kairon::Machine) -> Result<bool> {
    let of = |m: &crate::kairon::Machine| -> Result<[Value; 3]> {
        let v = serde_json::to_value(m)?;
        Ok([
            "/spec/resources",
            "/spec/deviceClaims",
            "/spec/instanceTypeName",
        ]
        .map(|p| v.pointer(p).cloned().unwrap_or(Value::Null)))
    };
    Ok(of(current)? != of(target)?)
}

async fn admit_resize(
    client: &KubeClient,
    current: &crate::kairon::Machine,
    target: &crate::kairon::Machine,
    hold: bool,
) -> Result<Option<ResizeHold>> {
    if !changes_size(current, target)? {
        return Ok(None);
    }
    let (namespace, name) = (current.namespace(), current.name());
    let Some((limits, _)) = tenant_limits(client, namespace).await? else {
        return Ok(None);
    };
    if current.spec.instance_type_name != target.spec.instance_type_name {
        bail!(
            "managed tenant quotas require explicit sizing: change CPU and memory, not the instance type"
        );
    }
    let new = object_size(&serde_json::to_value(target)?, true)?;
    let api = Api::<ConfigMap>::namespaced(client.client(), namespace);
    for _ in 0..10 {
        let (cm, mut ledger, stored) = read_ledger(&api, namespace).await?;
        let now = chrono::Utc::now().timestamp();
        ledger.resizing.retain(|_, h| now - h.at < RESIZE_HOLD_SECS);
        let inventory = inventory(client, namespace).await?;
        ledger.pending.retain(|n, _| !inventory.contains_key(n));
        let old = inventory
            .get(name)
            .ok_or_else(|| anyhow!("Machine {namespace}/{name} not found"))?;
        if !grows(old, &new) {
            return Ok(None);
        }
        if ledger.resizing.contains_key(name) {
            bail!("another resize of this VM is in progress; retry in a moment");
        }
        let others = used_by_others(&inventory, &ledger, name)?;
        if !resize_fits(&others, old, &new, &limits) {
            return Err(QuotaExceeded(format!(
                "tenant CPU/memory/GPU quota exceeded: this VM would count {}m CPU and {} MiB, on top of {}m and {} MiB used by others (limits {}m, {} MiB). A Machine counts its maxCpu/maxMemory when set",
                new.cpu_millis,
                new.memory_bytes >> 20,
                others.cpu_millis,
                others.memory_bytes >> 20,
                limits.cpu_millis,
                limits.memory_bytes >> 20,
            ))
            .into());
        }
        if !hold {
            return Ok(None);
        }
        ledger.resizing.insert(
            name.to_string(),
            Hold {
                size: new.clone(),
                at: now,
            },
        );
        if write_ledger(&api, cm, &ledger, stored).await? {
            return Ok(Some(ResizeHold {
                api,
                namespace: namespace.to_string(),
                name: name.to_string(),
            }));
        }
    }
    bail!("tenant admission busy; retry later")
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn typed_config(memory: &str, resolved: Option<&str>) -> VMConfig {
        let mut c = VMConfig {
            name: "vm".into(),
            ..Default::default()
        };
        c.instancetype = Some(crate::config::VmMatcherRef {
            name: "u1.large".into(),
            kind: None,
            infer_from_volume: None,
        });
        c.memory.size = memory.into();
        if let Some(r) = resolved {
            c.annotations.insert(
                crate::kairon::instance_types::ANN_RESOLVED_SIZE.into(),
                r.into(),
            );
        }
        c
    }

    #[test]
    fn instance_type_create_counts_the_resolved_ceiling() {
        let r = r#"{"cpu":"2","memory":"8Gi","maxCpu":"8","maxMemory":"32Gi"}"#;
        let cap = config_size(&typed_config("", Some(r))).unwrap();
        assert_eq!(cap.cpu_millis, 8000);
        assert_eq!(cap.memory_bytes, 32 << 30);
    }

    #[test]
    fn instance_type_without_resolved_size_is_still_refused() {
        assert!(config_size(&typed_config("", None)).is_err());
    }

    #[test]
    fn explicit_size_with_instance_type_uses_the_explicit_size() {
        let r = r#"{"cpu":"2","memory":"8Gi"}"#;
        let cap = config_size(&typed_config("4Gi", Some(r))).unwrap();
        assert_eq!(cap.memory_bytes, 4 << 30);
        assert_eq!(cap.cpu_millis, 1000);
    }

    #[test]
    fn quota_checks_gpu_and_vm_count() {
        let r = Capacity {
            cpu_millis: 1000,
            memory_bytes: 1024,
            gpu: 1,
        };
        assert!(fits(&r, 1, &r, 1));
        assert!(!fits(&r, 2, &r, 1));
        assert!(!fits(
            &r,
            1,
            &Capacity {
                gpu: 0,
                ..r.clone()
            },
            1
        ));
    }
    fn cap(cpu: u64, mem: u64, gpu: u64) -> Capacity {
        Capacity {
            cpu_millis: cpu,
            memory_bytes: mem,
            gpu,
        }
    }

    #[test]
    fn resize_is_refused_only_for_what_grows_past_the_limit() {
        let limits = cap(8000, 1000, 1);
        let others = cap(6000, 600, 0);
        let old = cap(2000, 200, 0);
        assert!(resize_fits(&others, &old, &cap(2000, 400, 0), &limits));
        assert!(!resize_fits(&others, &old, &cap(3000, 200, 0), &limits));
        assert!(!resize_fits(&others, &old, &cap(2000, 401, 0), &limits));
        assert!(!resize_fits(&others, &old, &cap(2000, 200, 2), &limits));
        // Already over budget: shrinking is still allowed.
        let over = cap(9000, 2000, 0);
        assert!(resize_fits(&over, &old, &cap(1000, 100, 0), &limits));
        assert!(!grows(&old, &cap(1000, 200, 0)));
    }

    #[test]
    fn creates_and_resizes_count_in_flight_holds() {
        let inventory = BTreeMap::from([
            ("a".to_string(), cap(1000, 10, 0)),
            ("b".to_string(), cap(1000, 10, 0)),
        ]);
        let ledger = Ledger {
            pending: BTreeMap::from([("new".to_string(), cap(500, 5, 0))]),
            resizing: BTreeMap::from([(
                "a".to_string(),
                Hold {
                    size: cap(4000, 5, 0),
                    at: 0,
                },
            )]),
        };
        let total = used_by_others(&inventory, &ledger, "b").unwrap();
        assert_eq!((total.cpu_millis, total.memory_bytes), (4500, 15));
        let old: Ledger = serde_json::from_str(r#"{"pending":{}}"#).unwrap();
        assert!(old.resizing.is_empty());
    }

    fn machine(spec: Value) -> crate::kairon::Machine {
        serde_json::from_value(json!({
            "apiVersion": "kairon.zyvor.dev/v1",
            "kind": "Machine",
            "metadata": {"name": "vm", "namespace": "t"},
            "spec": spec,
        }))
        .expect("machine")
    }

    #[test]
    fn only_size_changes_need_admission() {
        let a = machine(json!({"resources": {"cpu": "1", "memory": "1Gi"}}));
        let mut b = a.clone();
        b.spec.power_state = Some("Stopped".into());
        assert!(!changes_size(&a, &b).unwrap());
        b.spec.resources.cpu = "2".into();
        assert!(changes_size(&a, &b).unwrap());
    }

    #[test]
    fn a_size_above_its_stale_ceiling_is_counted_in_full() {
        let v =
            json!({"spec":{"resources":{"cpu":"8","maxCpu":"4","memory":"8Gi","maxMemory":"4Gi"}}});
        let size = object_size(&v, true).unwrap();
        assert_eq!(size.cpu_millis, 8000);
        assert_eq!(size.memory_bytes, 8 << 30);
    }

    #[test]
    fn kairon_accounts_maximum_hotplug_capacity() {
        let v = json!({"spec":{"resources":{"cpu":"2","maxCpu":"8","memory":"2Gi","maxMemory":"16Gi"}}});
        let size = object_size(&v, true).unwrap();
        assert_eq!(size.cpu_millis, 8000);
        assert_eq!(size.memory_bytes, 17179869184);
    }
    #[test]
    fn kubevirt_uses_full_topology() {
        let v = json!({"spec":{"template":{"spec":{"domain":{"cpu":{"cores":2,"sockets":2,"threads":2},"resources":{"requests":{"memory":"4Gi"}}}}}}});
        assert_eq!(object_size(&v, false).unwrap().cpu_millis, 8000);
    }
    #[test]
    fn unresolved_instancetype_fails_closed() {
        assert!(object_size(&json!({"spec":{"instancetype":{"name":"large"}}}), false).is_err());
    }

    type Seen = std::sync::Arc<std::sync::Mutex<Vec<String>>>;

    /// A tenant namespace with an 8 CPU budget, holding "vm" (2 CPU) and "other" (4 CPU).
    fn tenant() -> (KubeClient, Seen) {
        let seen: Seen = Default::default();
        let ledger: std::sync::Arc<std::sync::Mutex<Option<Vec<u8>>>> = Default::default();
        let vm = |name: &str, cpu: &str| {
            json!({"apiVersion": "kairon.zyvor.dev/v1", "kind": "Machine",
                "metadata": {"name": name, "namespace": "t"},
                "spec": {"resources": {"cpu": cpu, "memory": "1Gi"}}})
        };
        let log = seen.clone();
        let svc = tower::service_fn(move |req: axum::http::Request<kube::client::Body>| {
            let (log, ledger) = (log.clone(), ledger.clone());
            let (small, big) = (vm("vm", "2"), vm("other", "4"));
            async move {
                let method = req.method().to_string();
                let path = req.uri().path().to_string();
                log.lock().unwrap().push(format!("{method} {path}"));
                let body = axum::body::to_bytes(axum::body::Body::new(req.into_body()), 1 << 20)
                    .await
                    .unwrap()
                    .to_vec();
                let ok = |v: Value| (200, serde_json::to_vec(&v).unwrap());
                let (status, reply) = if path == "/api/v1/namespaces/t" {
                    ok(
                        json!({"apiVersion": "v1", "kind": "Namespace", "metadata": {"name": "t",
                        "labels": {"veyron.io/tenant": "t", "veyron.io/vm-backend": "kairon"}}}),
                    )
                } else if path.ends_with("/resourcequotas/tenant-quota") {
                    ok(json!({"apiVersion": "v1", "kind": "ResourceQuota",
                        "metadata": {"name": "tenant-quota"},
                        "spec": {"hard": {"limits.cpu": "8", "limits.memory": "64Gi",
                            "requests.nvidia.com/gpu": "0",
                            "count/machines.kairon.zyvor.dev": "10"}}}))
                } else if path.contains("/configmaps") {
                    let mut stored = ledger.lock().unwrap();
                    if method != "GET" {
                        *stored = Some(body);
                    }
                    match stored.clone() {
                        Some(cm) => (200, cm),
                        None => (
                            404,
                            serde_json::to_vec(&json!({"kind": "Status",
                            "apiVersion": "v1", "status": "Failure", "reason": "NotFound",
                            "message": "not found", "code": 404}))
                            .unwrap(),
                        ),
                    }
                } else if path.ends_with("/machines") {
                    ok(
                        json!({"apiVersion": "kairon.zyvor.dev/v1", "kind": "MachineList",
                        "metadata": {}, "items": [small, big]}),
                    )
                } else {
                    // GET or PATCH of the one Machine being resized.
                    ok(small)
                };
                Ok::<_, std::convert::Infallible>(
                    axum::http::Response::builder()
                        .status(status)
                        .body(kube::client::Body::from(reply))
                        .unwrap(),
                )
            }
        });
        (
            KubeClient::from_client(kube::Client::new(svc, "default")),
            seen,
        )
    }

    fn patched(seen: &Seen) -> bool {
        seen.lock().unwrap().iter().any(|r| r.starts_with("PATCH"))
    }

    #[tokio::test]
    async fn hotplug_past_the_tenant_budget_never_reaches_the_machine() {
        let (client, seen) = tenant();
        let err = crate::api::vm_backend::VmBackend::for_client(&client)
            .hotplug("t", "vm", Some(5), None)
            .await
            .expect_err("4 used by others + 5 > 8");
        assert!(err.is::<QuotaExceeded>(), "{err:#}");
        assert!(!patched(&seen));
    }

    #[tokio::test]
    async fn hotplug_within_budget_holds_patches_and_releases() {
        let (client, seen) = tenant();
        crate::api::vm_backend::VmBackend::for_client(&client)
            .hotplug("t", "vm", Some(4), None)
            .await
            .expect("4 + 4 fits");
        let seen = seen.lock().unwrap().clone();
        let at = |prefix: &str| {
            seen.iter()
                .position(|r| r.starts_with(prefix))
                .expect(prefix)
        };
        let release = seen
            .iter()
            .rposition(|r| r.starts_with("PUT"))
            .expect("release");
        assert!(
            at("POST") < at("PATCH") && at("PATCH") < release,
            "{seen:?}"
        );
    }
}
