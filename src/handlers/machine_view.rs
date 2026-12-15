// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Pure logic behind the machine-facing commands (`search`, `troubleshoot`, `placement`,
//! `capacity`, `resources`, `resize`/`hotplug`): parsing, filtering, ranking and reports built
//! from objects already read from the cluster, so each branch can be tested without one.

use crate::kairon::Machine;
use crate::kube::status::{parse_memory_to_gi, vm_is_running, vm_memory, vm_vcpus};
use crate::kube::types::VirtualMachine;
use crate::nlp_search::{Filter, SearchQuery, SortField, StatusFilter};
use anyhow::{Result, anyhow, bail};
use k8s_openapi::api::core::v1::Node;
use serde::Serialize;
use std::collections::HashMap;

// ---------------------------------------------------------------- output format

/// `-o` value of a command that supports table, json and yaml.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutFmt {
    Table,
    Json,
    Yaml,
}

impl OutFmt {
    /// Parse `-o`. An unknown value is an error, never a silent fallback to the table.
    pub fn parse(s: &str) -> Result<Self> {
        match s.to_ascii_lowercase().as_str() {
            "table" => Ok(Self::Table),
            "json" => Ok(Self::Json),
            "yaml" | "yml" => Ok(Self::Yaml),
            other => bail!("unknown output format '{other}': use table, json or yaml"),
        }
    }

    pub fn is_table(self) -> bool {
        self == Self::Table
    }

    /// Print `value` as json or yaml (never for `Table`).
    pub fn print<T: Serialize>(self, value: &T) -> Result<()> {
        match self {
            Self::Json => println!("{}", crate::output::to_json(value)?),
            Self::Yaml => println!("{}", crate::output::to_yaml(value)?),
            Self::Table => bail!("internal error: table output is rendered by the caller"),
        }
        Ok(())
    }
}

// ---------------------------------------------------------------- quantities

/// A Kubernetes CPU quantity in cores: `"8"`, `"0.5"`, `"7910m"`.
pub fn parse_cpu_quantity(s: &str) -> Option<f64> {
    let s = s.trim();
    if let Some(milli) = s.strip_suffix('m') {
        return milli.parse::<f64>().ok().map(|m| m / 1000.0);
    }
    s.parse::<f64>().ok()
}

/// Reject a resize/hotplug request the API would only fail later. Shared by `resize` and `hotplug`.
pub fn validate_resize_args(cpus: Option<u32>, memory: Option<&str>) -> Result<()> {
    if let Some(mem) = memory {
        let valid = regex::Regex::new(r"^\d+(\.\d+)?(Mi|Gi|Ti|M|G|T)$")
            .map(|re| re.is_match(mem))
            .unwrap_or(false);
        if !valid {
            bail!("Invalid memory format '{mem}'. Use Kubernetes quantities like '4Gi', '512Mi'");
        }
    }
    if let Some(c) = cpus {
        if c == 0 || c > 256 {
            bail!("CPU count must be between 1 and 256, got {c}");
        }
    }
    Ok(())
}

/// What a resize/hotplug really did: patched the Machine spec. Whether it took effect live is up
/// to the controller, so say that instead of claiming either.
pub fn resize_requested_message(name: &str, cpus: Option<u32>, memory: Option<&str>) -> String {
    let mut changes = Vec::new();
    if let Some(c) = cpus {
        changes.push(format!("CPUs: {c}"));
    }
    if let Some(m) = memory {
        changes.push(format!("Memory: {m}"));
    }
    format!(
        "Resize requested for VM '{name}' ({}). The controller hotplugs it live when it can \
         (grow-only, within the limits set at creation); otherwise it needs a restart. \
         Check `veyron status {name}`.",
        changes.join(", ")
    )
}

// ---------------------------------------------------------------- search

/// One Machine as `search` reports it.
#[derive(Debug, Clone, Serialize)]
pub struct SearchRow {
    pub name: String,
    pub namespace: String,
    pub status: String,
    pub cpus: u32,
    pub memory: String,
    pub node: Option<String>,
    pub image: Option<String>,
    pub created: Option<String>,
    #[serde(skip)]
    memory_bytes: u64,
    #[serde(skip)]
    created_ts: i64,
}

impl SearchRow {
    pub fn from_machine(m: &Machine) -> Self {
        let created = m.metadata.creation_timestamp.as_ref().map(|t| t.0);
        Self {
            name: m.name().to_string(),
            namespace: m.namespace().to_string(),
            status: m.printable_status(),
            cpus: m.vcpus(),
            memory: m.memory().to_string(),
            node: m.node().map(str::to_string),
            image: m.image_ref(),
            created: created.map(|t| t.to_rfc3339()),
            memory_bytes: m.memory_bytes(),
            created_ts: created.map(|t| t.timestamp()).unwrap_or(0),
        }
    }
}

/// Whether the query names a namespace (then the search must not stop at `--namespace`).
pub fn query_names_namespace(q: &SearchQuery) -> bool {
    q.filters.iter().any(|f| matches!(f, Filter::Namespace(_)))
}

/// Apply every parsed filter, sort and limit. A filter that cannot be honoured is an error: a
/// table that ignored it would read as the answer to the question asked.
pub fn apply_query(mut rows: Vec<SearchRow>, q: &SearchQuery) -> Result<Vec<SearchRow>> {
    for f in &q.filters {
        match f {
            Filter::CpuUsage(_) | Filter::MemoryUsage(_) => bail!(
                "search cannot filter on cpu/memory usage (no live metrics here); \
                 sort by size instead, e.g. `veyron search running vms sort by cpu top 5`, \
                 or use `veyron resources --sort-by cpu`"
            ),
            Filter::Tag(_) => bail!("search cannot filter on tags"),
            _ => {}
        }
    }
    rows.retain(|r| {
        let phase = r.status.to_lowercase();
        q.filters.iter().all(|f| match f {
            Filter::Status(StatusFilter::Running) => r.status == "Running",
            Filter::Status(StatusFilter::Stopped) => {
                phase.contains("stop") || phase.contains("halt")
            }
            Filter::Status(StatusFilter::Failed) => {
                phase.contains("fail") || phase.contains("error")
            }
            Filter::Status(StatusFilter::Any) => true,
            Filter::Name(n) => r.name.to_lowercase().contains(&n.to_lowercase()),
            Filter::Namespace(ns) => r.namespace.to_lowercase().contains(&ns.to_lowercase()),
            Filter::NodeName(n) => r
                .node
                .as_deref()
                .map(|x| x.to_lowercase().contains(&n.to_lowercase()))
                .unwrap_or(false),
            Filter::OsType(os) => {
                r.name.to_lowercase().contains(os)
                    || r.image
                        .as_deref()
                        .map(|i| i.to_lowercase().contains(os))
                        .unwrap_or(false)
            }
            Filter::CpuUsage(_) | Filter::MemoryUsage(_) | Filter::Tag(_) => true,
        })
    });
    match q.sort_by {
        Some(SortField::Cpu) => rows.sort_by(|a, b| b.cpus.cmp(&a.cpus).then(a.name.cmp(&b.name))),
        Some(SortField::Memory) => rows.sort_by(|a, b| {
            b.memory_bytes
                .cmp(&a.memory_bytes)
                .then(a.name.cmp(&b.name))
        }),
        Some(SortField::Name) => rows.sort_by(|a, b| a.name.cmp(&b.name)),
        Some(SortField::Age) => {
            rows.sort_by(|a, b| a.created_ts.cmp(&b.created_ts).then(a.name.cmp(&b.name)))
        }
        Some(SortField::Status) => {
            rows.sort_by(|a, b| a.status.cmp(&b.status).then(a.name.cmp(&b.name)))
        }
        None => {}
    }
    if let Some(limit) = q.limit {
        rows.truncate(limit);
    }
    Ok(rows)
}

// ---------------------------------------------------------------- troubleshoot

/// What the rule-based checks found about one Machine.
#[derive(Debug, Default)]
pub struct Diagnosis {
    /// `(severity, description)`; severity is `CRIT`, `HIGH` or `MED`.
    pub issues: Vec<(&'static str, String)>,
    /// Facts worth showing that are not problems.
    pub notes: Vec<String>,
}

/// Fixed rules over the Machine's real phase, power state, placement and conditions.
pub fn diagnose(m: &Machine) -> Diagnosis {
    let mut d = Diagnosis::default();
    let phase = m.phase().to_string();
    let power = m.power_state().to_string();
    let lower = phase.to_lowercase();
    let failed = lower.contains("fail") || lower.contains("error");
    let msg = m.message().map(|s| format!(": {s}")).unwrap_or_default();

    if failed {
        d.issues
            .push(("CRIT", format!("VM is in {phase} state{msg}")));
    } else if power == crate::kairon::POWER_RUNNING && phase != "Running" {
        d.issues.push((
            "HIGH",
            format!("VM is asked to run but its phase is {phase}{msg}"),
        ));
    } else if power != crate::kairon::POWER_RUNNING && phase == "Running" {
        d.issues.push((
            "MED",
            format!("VM is asked to be {power} but is still Running"),
        ));
    } else if power != crate::kairon::POWER_RUNNING {
        d.notes
            .push(format!("VM is {} by request (powerState {power})", lower));
    }

    if phase == "Running" {
        if m.node().is_none() {
            d.issues
                .push(("HIGH", "VM is not placed on any node".into()));
        }
        if m.guest_ips().is_empty() {
            d.notes.push(
                "no guest IP reported (expected with user-mode NAT networking or no guest agent)"
                    .into(),
            );
        }
    }

    if let Some(st) = m.status.as_ref() {
        for c in st.conditions.iter().filter(|c| c.status == "False") {
            let why = c
                .message
                .as_deref()
                .or(c.reason.as_deref())
                .map(|s| format!(": {s}"))
                .unwrap_or_default();
            d.issues
                .push(("MED", format!("condition {} is False{why}", c.type_)));
        }
    }
    d
}

// ---------------------------------------------------------------- placement

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Strategy {
    Spread,
    Binpack,
    LeastLoaded,
}

impl Strategy {
    pub fn parse(s: &str) -> Result<Self> {
        match s.to_ascii_lowercase().as_str() {
            "spread" => Ok(Self::Spread),
            "binpack" => Ok(Self::Binpack),
            "leastloaded" => Ok(Self::LeastLoaded),
            other => {
                bail!("unknown placement strategy '{other}': use spread, binpack or leastloaded")
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct NodeInfo {
    pub name: String,
    pub ready: bool,
    pub schedulable: bool,
    pub alloc_cpu: f64,
    pub alloc_mem_gib: f64,
}

pub fn node_info(node: &Node) -> Option<NodeInfo> {
    let name = node.metadata.name.clone()?;
    let ready = node
        .status
        .as_ref()
        .and_then(|s| s.conditions.as_ref())
        .and_then(|c| c.iter().find(|c| c.type_ == "Ready"))
        .map(|c| c.status == "True")
        .unwrap_or(false);
    let schedulable = !node
        .spec
        .as_ref()
        .and_then(|s| s.unschedulable)
        .unwrap_or(false);
    let alloc = node.status.as_ref().and_then(|s| s.allocatable.as_ref());
    let alloc_cpu = alloc
        .and_then(|a| a.get("cpu"))
        .and_then(|q| parse_cpu_quantity(&q.0))
        .unwrap_or(0.0);
    let alloc_mem_gib = alloc
        .and_then(|a| a.get("memory"))
        .and_then(|q| parse_memory_to_gi(&q.0))
        .unwrap_or(0.0);
    Some(NodeInfo {
        name,
        ready,
        schedulable,
        alloc_cpu,
        alloc_mem_gib,
    })
}

/// Requested size of the running Machines on one node.
#[derive(Debug, Clone, Copy, Default)]
pub struct Load {
    pub cpu: f64,
    pub mem_gib: f64,
    pub vms: usize,
}

/// Sum the requested sizes of running Machines per node, leaving out `skip` (`ns`, `name`) so a
/// VM being re-placed does not count against its own node.
pub fn node_loads(machines: &[Machine], skip: Option<(&str, &str)>) -> HashMap<String, Load> {
    let mut out: HashMap<String, Load> = HashMap::new();
    for m in machines.iter().filter(|m| m.is_running()) {
        if skip == Some((m.namespace(), m.name())) {
            continue;
        }
        let Some(node) = m.node() else { continue };
        let l = out.entry(node.to_string()).or_default();
        l.cpu += m.vcpus() as f64;
        l.mem_gib += m.memory_bytes() as f64 / 1_073_741_824.0;
        l.vms += 1;
    }
    out
}

#[derive(Debug, Clone)]
pub struct Ranked {
    pub node: String,
    pub free_cpu: f64,
    pub free_mem_gib: f64,
    pub vms: usize,
}

/// Rank the nodes that can take a VM of the given size. Free = allocatable minus the requested
/// size of the VMs already running there (not live usage). Nodes that are not Ready, are
/// cordoned or lack room are returned separately with the reason.
pub fn rank_nodes(
    nodes: &[NodeInfo],
    loads: &HashMap<String, Load>,
    need_cpu: f64,
    need_mem_gib: f64,
    strategy: Strategy,
) -> (Vec<Ranked>, Vec<(String, String)>) {
    let mut ranked = Vec::new();
    let mut skipped = Vec::new();
    for n in nodes {
        if !n.ready {
            skipped.push((n.name.clone(), "not Ready".to_string()));
            continue;
        }
        if !n.schedulable {
            skipped.push((n.name.clone(), "cordoned".to_string()));
            continue;
        }
        let load = loads.get(&n.name).copied().unwrap_or_default();
        let free_cpu = n.alloc_cpu - load.cpu;
        let free_mem = n.alloc_mem_gib - load.mem_gib;
        if free_cpu + 1e-9 < need_cpu || free_mem + 1e-9 < need_mem_gib {
            skipped.push((
                n.name.clone(),
                format!("not enough room ({free_cpu:.1} CPU, {free_mem:.1} GiB free)"),
            ));
            continue;
        }
        ranked.push(Ranked {
            node: n.name.clone(),
            free_cpu,
            free_mem_gib: free_mem,
            vms: load.vms,
        });
    }
    let by_free_desc = |a: &Ranked, b: &Ranked| {
        b.free_cpu
            .partial_cmp(&a.free_cpu)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(
                b.free_mem_gib
                    .partial_cmp(&a.free_mem_gib)
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
            .then(a.node.cmp(&b.node))
    };
    match strategy {
        Strategy::LeastLoaded => ranked.sort_by(by_free_desc),
        Strategy::Spread => {
            ranked.sort_by(|a, b| a.vms.cmp(&b.vms).then_with(|| by_free_desc(a, b)))
        }
        Strategy::Binpack => ranked.sort_by(|a, b| by_free_desc(b, a).then(a.node.cmp(&b.node))),
    }
    (ranked, skipped)
}

// ---------------------------------------------------------------- capacity

#[derive(Debug, Serialize)]
pub struct NodeRow {
    pub name: String,
    pub status: String,
    pub cpu: String,
    pub memory: String,
    pub roles: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct CapacityReport {
    pub nodes: usize,
    pub vms: usize,
    pub running_vms: usize,
    pub cpu_capacity_cores: f64,
    pub cpu_allocated_cores: u64,
    pub cpu_allocated_percent: f64,
    pub memory_capacity_gib: f64,
    pub memory_allocated_gib: f64,
    pub memory_allocated_percent: f64,
    /// What the allocated figures mean.
    pub basis: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_details: Option<Vec<NodeRow>>,
}

pub fn build_capacity(nodes: &[Node], vms: &[VirtualMachine], detailed: bool) -> CapacityReport {
    let mut cap_cpu = 0.0f64;
    let mut cap_mem = 0.0f64;
    let mut rows = Vec::new();
    for node in nodes {
        let cap = node.status.as_ref().and_then(|s| s.capacity.as_ref());
        let cpu_s = cap
            .and_then(|c| c.get("cpu"))
            .map(|v| v.0.clone())
            .unwrap_or_default();
        let mem_s = cap
            .and_then(|c| c.get("memory"))
            .map(|v| v.0.clone())
            .unwrap_or_default();
        cap_cpu += parse_cpu_quantity(&cpu_s).unwrap_or(0.0);
        cap_mem += parse_memory_to_gi(&mem_s).unwrap_or(0.0);
        let status = node
            .status
            .as_ref()
            .and_then(|s| s.conditions.as_ref())
            .and_then(|c| c.iter().find(|c| c.type_ == "Ready"))
            .map(|c| {
                if c.status == "True" {
                    "Ready"
                } else {
                    "NotReady"
                }
            })
            .unwrap_or("Unknown");
        let roles = node
            .metadata
            .labels
            .as_ref()
            .map(|l| {
                l.keys()
                    .filter_map(|k| k.strip_prefix("node-role.kubernetes.io/").map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        rows.push(NodeRow {
            name: node.metadata.name.clone().unwrap_or_default(),
            status: status.to_string(),
            cpu: cpu_s,
            memory: mem_s,
            roles,
        });
    }
    let mut cpu = 0u64;
    let mut mem = 0.0f64;
    let mut running = 0usize;
    for vm in vms.iter().filter(|v| vm_is_running(v)) {
        running += 1;
        cpu += vm_vcpus(vm) as u64;
        mem += vm_memory(vm)
            .and_then(|m| parse_memory_to_gi(&m))
            .unwrap_or(0.0);
    }
    let pct = |used: f64, total: f64| {
        if total > 0.0 {
            (used / total * 100.0).round()
        } else {
            0.0
        }
    };
    CapacityReport {
        nodes: nodes.len(),
        vms: vms.len(),
        running_vms: running,
        cpu_capacity_cores: cap_cpu,
        cpu_allocated_cores: cpu,
        cpu_allocated_percent: pct(cpu as f64, cap_cpu),
        memory_capacity_gib: cap_mem,
        memory_allocated_gib: mem,
        memory_allocated_percent: pct(mem, cap_mem),
        basis: "allocated = requested sizes of running VMs against node capacity; not live usage",
        node_details: detailed.then_some(rows),
    }
}

/// `veyron resources --sort-by` value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceSort {
    Name,
    Cpu,
    Memory,
}

impl ResourceSort {
    pub fn parse(s: &str) -> Result<Self> {
        match s.to_ascii_lowercase().as_str() {
            "name" => Ok(Self::Name),
            "cpu" => Ok(Self::Cpu),
            "memory" => Ok(Self::Memory),
            other => Err(anyhow!(
                "unknown --sort-by '{other}': use name, cpu or memory"
            )),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ResourceRow {
    pub name: String,
    pub namespace: String,
    pub cpus: u32,
    pub memory: String,
    #[serde(skip)]
    pub memory_gi: f64,
}

pub fn resource_rows(vms: &[VirtualMachine], sort: ResourceSort) -> Vec<ResourceRow> {
    let mut rows: Vec<ResourceRow> = vms
        .iter()
        .map(|vm| {
            let mem = vm_memory(vm);
            ResourceRow {
                name: vm.metadata.name.clone().unwrap_or_else(|| "N/A".into()),
                namespace: vm
                    .metadata
                    .namespace
                    .clone()
                    .unwrap_or_else(|| "N/A".into()),
                cpus: vm_vcpus(vm),
                memory_gi: mem.as_deref().and_then(parse_memory_to_gi).unwrap_or(0.0),
                memory: mem.unwrap_or_else(|| "N/A".into()),
            }
        })
        .collect();
    match sort {
        ResourceSort::Name => rows.sort_by(|a, b| a.name.cmp(&b.name)),
        ResourceSort::Cpu => rows.sort_by(|a, b| b.cpus.cmp(&a.cpus).then(a.name.cmp(&b.name))),
        ResourceSort::Memory => rows.sort_by(|a, b| {
            b.memory_gi
                .partial_cmp(&a.memory_gi)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.name.cmp(&b.name))
        }),
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn machine(
        name: &str,
        ns: &str,
        cpu: &str,
        mem: &str,
        status: serde_json::Value,
        power: &str,
    ) -> Machine {
        serde_json::from_value(json!({
            "apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "Machine",
            "metadata": {"name": name, "namespace": ns},
            "spec": {"image": {}, "resources": {"cpu": cpu, "memory": mem}, "powerState": power},
            "status": status
        }))
        .unwrap()
    }

    fn running(name: &str, node: &str, cpu: &str, mem: &str) -> Machine {
        machine(
            name,
            "dev",
            cpu,
            mem,
            json!({"phase": "Running", "nodeName": node}),
            "Running",
        )
    }

    fn node(name: &str, cpu: &str, mem: &str, ready: bool, unsched: bool) -> Node {
        serde_json::from_value(json!({
            "metadata": {"name": name, "labels": {"node-role.kubernetes.io/worker": ""}},
            "spec": {"unschedulable": unsched},
            "status": {
                "capacity": {"cpu": cpu, "memory": mem},
                "allocatable": {"cpu": cpu, "memory": mem},
                "conditions": [{"type": "Ready", "status": if ready {"True"} else {"False"}}]
            }
        }))
        .unwrap()
    }

    #[test]
    fn output_format_rejects_unknown() {
        assert_eq!(OutFmt::parse("JSON").unwrap(), OutFmt::Json);
        assert_eq!(OutFmt::parse("yml").unwrap(), OutFmt::Yaml);
        assert!(
            OutFmt::parse("wide")
                .unwrap_err()
                .to_string()
                .contains("wide")
        );
    }

    #[test]
    fn cpu_quantity_handles_milli() {
        assert_eq!(parse_cpu_quantity("8"), Some(8.0));
        assert_eq!(parse_cpu_quantity("7910m"), Some(7.91));
        assert_eq!(parse_cpu_quantity("500m"), Some(0.5));
        assert_eq!(parse_cpu_quantity("lots"), None);
    }

    #[test]
    fn resize_validation_and_message() {
        assert!(validate_resize_args(Some(0), None).is_err());
        assert!(validate_resize_args(Some(257), None).is_err());
        assert!(validate_resize_args(None, Some("4 gigs")).is_err());
        assert!(validate_resize_args(Some(4), Some("8Gi")).is_ok());
        let m = resize_requested_message("vm", Some(4), Some("8Gi"));
        assert!(m.contains("requested") && m.contains("CPUs: 4") && !m.contains("applies it live"));
    }

    fn rows() -> Vec<SearchRow> {
        vec![
            SearchRow::from_machine(&running("web-a", "node1", "4", "8Gi")),
            SearchRow::from_machine(&running("web-b", "node2", "2", "16Gi")),
            SearchRow::from_machine(&machine(
                "db",
                "prod",
                "8",
                "4Gi",
                json!({"phase": "Stopped"}),
                "Stopped",
            )),
        ]
    }

    fn names(r: &[SearchRow]) -> Vec<&str> {
        r.iter().map(|r| r.name.as_str()).collect()
    }

    #[test]
    fn search_filters_status_node_and_sorts() {
        let q = SearchQuery::parse("running vms on node node2");
        assert_eq!(names(&apply_query(rows(), &q).unwrap()), ["web-b"]);
        let q = SearchQuery::parse("stopped vms");
        assert_eq!(names(&apply_query(rows(), &q).unwrap()), ["db"]);
        let q = SearchQuery::parse("vms sort by cpu top 2");
        assert_eq!(names(&apply_query(rows(), &q).unwrap()), ["db", "web-a"]);
        let q = SearchQuery::parse("vms sort by memory");
        assert_eq!(
            names(&apply_query(rows(), &q).unwrap()),
            ["web-b", "web-a", "db"]
        );
    }

    #[test]
    fn search_refuses_filters_it_cannot_apply() {
        let q = SearchQuery::parse("running vms using more than 4 cpu");
        let err = apply_query(rows(), &q).unwrap_err().to_string();
        assert!(err.contains("usage"), "{err}");
        let q = SearchQuery::parse("vms with memory over 80");
        assert!(apply_query(rows(), &q).is_err());
    }

    #[test]
    fn search_namespace_filter_is_detected() {
        assert!(query_names_namespace(&SearchQuery::parse("vms in prod")));
        assert!(!query_names_namespace(&SearchQuery::parse("running vms")));
    }

    #[test]
    fn diagnose_uses_real_phase_not_spec_running() {
        // Powered on by request, phase Running: healthy even though a Machine has no spec.running.
        let d = diagnose(&running("a", "n1", "2", "1Gi"));
        assert!(d.issues.is_empty(), "{:?}", d.issues);
        // Asked to run, but Pending.
        let m = machine(
            "b",
            "dev",
            "2",
            "1Gi",
            json!({"phase": "Pending", "message": "no capacity"}),
            "Running",
        );
        let d = diagnose(&m);
        assert_eq!(d.issues[0].0, "HIGH");
        assert!(d.issues[0].1.contains("Pending") && d.issues[0].1.contains("no capacity"));
        // Failed.
        let m = machine(
            "c",
            "dev",
            "2",
            "1Gi",
            json!({"phase": "Failed"}),
            "Running",
        );
        assert_eq!(diagnose(&m).issues[0].0, "CRIT");
        // Stopped on purpose is a note, not an issue.
        let m = machine(
            "d",
            "dev",
            "2",
            "1Gi",
            json!({"phase": "Stopped"}),
            "Stopped",
        );
        let d = diagnose(&m);
        assert!(d.issues.is_empty() && !d.notes.is_empty());
        // Running but unplaced, and a False condition.
        let m = machine(
            "e",
            "dev",
            "2",
            "1Gi",
            json!({"phase": "Running",
            "conditions": [{"type": "Ready", "status": "False", "reason": "Boot"}]}),
            "Running",
        );
        let d = diagnose(&m);
        assert_eq!(d.issues.len(), 2);
    }

    #[test]
    fn placement_parses_milli_cpu_and_subtracts_running_load() {
        let nodes: Vec<NodeInfo> = [
            node("n1", "7910m", "16Gi", true, false),
            node("n2", "8", "16Gi", true, false),
            node("n3", "8", "16Gi", false, false),
            node("n4", "8", "16Gi", true, true),
        ]
        .iter()
        .filter_map(node_info)
        .collect();
        assert!((nodes[0].alloc_cpu - 7.91).abs() < 1e-9);
        let machines = vec![
            running("x", "n2", "6", "4Gi"),
            running("y", "n2", "1", "1Gi"),
        ];
        let loads = node_loads(&machines, None);
        let (r, skipped) = rank_nodes(&nodes, &loads, 2.0, 2.0, Strategy::LeastLoaded);
        assert_eq!(
            r.iter().map(|x| x.node.as_str()).collect::<Vec<_>>(),
            ["n1"]
        );
        assert!(skipped.iter().any(|(n, w)| n == "n2" && w.contains("room")));
        assert!(skipped.iter().any(|(n, w)| n == "n3" && w == "not Ready"));
        assert!(skipped.iter().any(|(n, w)| n == "n4" && w == "cordoned"));
        // Excluding the VM itself frees its node.
        let loads = node_loads(&machines, Some(("dev", "x")));
        assert_eq!(loads["n2"].cpu, 1.0);
    }

    #[test]
    fn placement_strategies_order_differently() {
        let nodes: Vec<NodeInfo> = [
            node("big", "16", "64Gi", true, false),
            node("mid", "8", "32Gi", true, false),
            node("small", "4", "16Gi", true, false),
        ]
        .iter()
        .filter_map(node_info)
        .collect();
        let machines = vec![
            running("a", "big", "1", "1Gi"),
            running("b", "big", "1", "1Gi"),
        ];
        let loads = node_loads(&machines, None);
        let order = |s| {
            rank_nodes(&nodes, &loads, 1.0, 1.0, s)
                .0
                .into_iter()
                .map(|r| r.node)
                .collect::<Vec<_>>()
        };
        assert_eq!(order(Strategy::LeastLoaded), ["big", "mid", "small"]);
        assert_eq!(order(Strategy::Binpack), ["small", "mid", "big"]);
        // Spread: fewest VMs first, then most free.
        assert_eq!(order(Strategy::Spread), ["mid", "small", "big"]);
        assert!(Strategy::parse("leastloded").is_err());
        assert_eq!(Strategy::parse("BinPack").unwrap(), Strategy::Binpack);
    }

    fn vm(name: &str, ready: bool, cpu: u32, mem: &str) -> VirtualMachine {
        serde_json::from_value(json!({
            "metadata": {"name": name, "namespace": "dev"},
            "spec": {"running": true, "template": {"spec": {"domain": {
                "cpu": {"cores": cpu}, "resources": {"requests": {"memory": mem}}}}}},
            "status": {"ready": ready, "printableStatus": if ready {"Running"} else {"Stopped"}}
        }))
        .unwrap()
    }

    #[test]
    fn capacity_report_counts_running_and_keeps_detail_in_structured_output() {
        let nodes = vec![
            node("n1", "8", "16Gi", true, false),
            node("n2", "8", "16Gi", true, false),
        ];
        let vms = vec![vm("a", true, 4, "8Gi"), vm("b", false, 8, "32Gi")];
        let r = build_capacity(&nodes, &vms, true);
        assert_eq!((r.nodes, r.vms, r.running_vms), (2, 2, 1));
        assert_eq!(r.cpu_allocated_cores, 4);
        assert_eq!(r.cpu_capacity_cores, 16.0);
        assert_eq!(r.memory_allocated_gib, 8.0);
        assert_eq!(r.memory_allocated_percent, 25.0);
        let j = serde_json::to_value(&r).unwrap();
        assert_eq!(j["node_details"].as_array().unwrap().len(), 2);
        assert_eq!(j["cpu_capacity_cores"], 16.0);
        assert!(
            serde_json::to_value(build_capacity(&nodes, &vms, false))
                .unwrap()
                .get("node_details")
                .is_none()
        );
    }

    #[test]
    fn resources_sort_memory_understands_decimal_suffixes() {
        let vms = vec![
            vm("a", true, 1, "512M"),
            vm("b", true, 1, "8G"),
            vm("c", true, 1, "2Gi"),
        ];
        let r = resource_rows(&vms, ResourceSort::Memory);
        assert_eq!(
            r.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(),
            ["b", "c", "a"]
        );
        let r = resource_rows(&vms, ResourceSort::Cpu);
        assert_eq!(r[0].name, "a");
        assert!(ResourceSort::parse("mem").is_err());
    }
}
