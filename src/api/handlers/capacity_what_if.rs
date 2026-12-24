// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! What-if capacity planner: "can I add 20 machines of this template?" and "can I drain node X
//! for patching?". Read-only; nothing is created, moved or cordoned.
//!
//! * `POST /capacity/what-if`  hypothetical additions and/or nodes to drain or cordon
//!
//! There is no second placer. Both the machines that a drain would move and the machines that
//! would be added are placed by [`failover_headroom::node_loss`], the same biggest-memory-first
//! simulation behind `GET /failover/headroom`: the hypothetical machines are given a node name
//! that does not exist, so the check treats them as the machines of a node that failed and
//! restarts them on the surviving (Ready, schedulable, not cordoned or drained) nodes. The
//! N+1 answer after the change is [`failover_headroom::assess`] over the resulting state.
//!
//! The decision logic is plain functions tested with fixtures only; it has not been run on a
//! cluster. Everything the failover check does not evaluate, this does not evaluate either, and
//! the response says so. Added machines carry no node selector, tolerations, architecture or
//! volumes, so a node with a `NoSchedule` or `NoExecute` taint is not a target for them.
//!
//! Cost: Veyron has no embedded list-price table. The only rates it has are the `VEYRON_PRICE_*`
//! settings in [`crate::finops::pricing`]; when none is set the defaults are reference rates, not
//! a list price, and the response says `no list price` instead of stating a figure.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use super::failover_headroom::{self as fh, NodeIn, VmIn, VmVerdict};
use crate::finops::pricing::Pricing;
use crate::kairon::parse_quantity_bytes;

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
/// Names that cannot be a real node: the machines to place are "on" them when asked to restart.
const DRAINED: &str = "the drained nodes";
const NEW: &str = "(new machines)";
pub const MAX_COUNT_PER_ADDITION: u32 = 500;
pub const MAX_TOTAL_MACHINES: u32 = 1000;

pub const BLIND_SPOTS: [&str; 6] = [
    "Affinity, anti-affinity and topology spread are not evaluated (existing machines that set them carry a note).",
    "Device (GPU, SR-IOV) claims are not matched against free devices on other nodes: such existing machines are reported blocked when they would have to move, and an added machine cannot ask for a device.",
    "NUMA placement, CPU pinning and hugepages are not evaluated; CPU and memory are summed per node.",
    "Disk size is not placed against storage capacity, and storage-class attach limits are not checked.",
    "Network reachability is not checked.",
    "Only running machines count as load; stopped machines hold no capacity here and are not moved by a drain.",
];

// ── Request ────────────────────────────────────────────────────────

/// One line of the request: a template, or explicit sizes, times `count`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AdditionSpec {
    pub template: Option<String>,
    pub label: Option<String>,
    pub cpu: Option<u32>,
    pub memory_gib: Option<f64>,
    pub disk_gib: Option<f64>,
    pub count: Option<u32>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct WhatIfRequest {
    #[serde(default)]
    pub additions: Vec<AdditionSpec>,
    /// Nodes to drain: their running machines must restart elsewhere, and nothing lands on them.
    #[serde(default)]
    pub drain: Vec<String>,
    /// Nodes to cordon: nothing new lands on them; what runs there stays.
    #[serde(default)]
    pub cordon: Vec<String>,
}

/// A resolved addition.
#[derive(Debug, Clone, PartialEq)]
pub struct Addition {
    pub label: String,
    pub cpu_milli: u64,
    pub mem_bytes: u64,
    pub disk_gib: Option<f64>,
    pub count: u32,
}

/// Size of a template as read from its config: cores x sockets x threads, memory, and the
/// regular disks (not CD-ROMs).
pub fn template_size(
    cores: u32,
    sockets: u32,
    threads: u32,
    memory: &str,
    disks: &[&str],
) -> Option<(u64, u64, Option<f64>)> {
    let vcpus = u64::from(cores) * u64::from(sockets.max(1)) * u64::from(threads.max(1));
    let mem = parse_quantity_bytes(memory).filter(|m| *m > 0)?;
    if vcpus == 0 {
        return None;
    }
    let mut disk = 0u64;
    let mut known = !disks.is_empty();
    for d in disks {
        match parse_quantity_bytes(d) {
            Some(b) => disk += b,
            None => known = false,
        }
    }
    Some((
        vcpus * 1000,
        mem,
        known.then(|| (disk as f64 / GIB * 100.0).round() / 100.0),
    ))
}

/// Turn a request line into an [`Addition`]. `template` is the size looked up for
/// `spec.template` (None when the template is unknown or has no readable size).
pub fn resolve_addition(
    spec: &AdditionSpec,
    index: usize,
    template: Option<(u64, u64, Option<f64>)>,
) -> Result<Addition, String> {
    let count = spec.count.unwrap_or(1);
    if count > MAX_COUNT_PER_ADDITION {
        return Err(format!(
            "additions[{index}]: count {count} is more than {MAX_COUNT_PER_ADDITION}"
        ));
    }
    let bad_num = |v: Option<f64>| v.is_some_and(|v| !v.is_finite() || v < 0.0);
    if bad_num(spec.memory_gib) || bad_num(spec.disk_gib) {
        return Err(format!(
            "additions[{index}]: memory_gib and disk_gib must be non-negative numbers"
        ));
    }
    match &spec.template {
        Some(t) => {
            if spec.cpu.is_some() || spec.memory_gib.is_some() || spec.disk_gib.is_some() {
                return Err(format!(
                    "additions[{index}]: give a template or cpu and memory_gib, not both"
                ));
            }
            let (cpu_milli, mem_bytes, disk_gib) = template.ok_or_else(|| {
                format!("additions[{index}]: template '{t}' was not found or has no readable size")
            })?;
            Ok(Addition {
                label: spec.label.clone().unwrap_or_else(|| t.clone()),
                cpu_milli,
                mem_bytes,
                disk_gib,
                count,
            })
        }
        None => {
            let cpu = spec.cpu.filter(|c| *c > 0);
            let mem = spec.memory_gib.filter(|m| *m > 0.0);
            let (Some(cpu), Some(mem)) = (cpu, mem) else {
                return Err(format!(
                    "additions[{index}]: give a template, or cpu and memory_gib above zero"
                ));
            };
            Ok(Addition {
                label: spec
                    .label
                    .clone()
                    .unwrap_or_else(|| format!("custom-{}", index + 1)),
                cpu_milli: u64::from(cpu) * 1000,
                mem_bytes: (mem * GIB) as u64,
                disk_gib: spec.disk_gib,
                count,
            })
        }
    }
}

// ── Response ───────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DrainOutcome {
    pub nodes: Vec<String>,
    pub running_machines: usize,
    pub moved: usize,
    pub stranded: usize,
    pub machines: Vec<VmVerdict>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct AdditionsOutcome {
    pub requested: u32,
    pub placed: u32,
    pub unplaced: u32,
    /// One entry per added machine, in placement order (biggest memory first).
    pub machines: Vec<VmVerdict>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct NPlusOne {
    pub holds: bool,
    pub summary: String,
    pub at_risk_nodes: Vec<String>,
    /// Nodes counted in the answer (drained nodes are left out).
    pub nodes: usize,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Cost {
    /// `priced`, or `no_list_price`.
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    /// Monthly cost of everything requested.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requested_monthly: Option<f64>,
    /// Monthly cost of the machines that fit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placed_monthly: Option<f64>,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct FreeCapacity {
    pub cpu_cores: f64,
    pub memory_gib: f64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct WhatIf {
    /// Every machine to add was placed and every running machine on a drained node moved.
    pub fits: bool,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drain: Option<DrainOutcome>,
    pub additions: AdditionsOutcome,
    pub cordoned: Vec<String>,
    pub n_plus_1_before: bool,
    pub n_plus_1_after: NPlusOne,
    pub free_before: FreeCapacity,
    pub free_after: FreeCapacity,
    pub cost: Cost,
    pub notes: Vec<String>,
    pub blind_spots: Vec<&'static str>,
    pub basis: &'static str,
    pub verification: &'static str,
}

// ── Simulation ─────────────────────────────────────────────────────

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn free_of(nodes: &[NodeIn], vms: &[VmIn]) -> FreeCapacity {
    let (mut c, mut m) = (0i64, 0i64);
    for n in nodes.iter().filter(|n| n.ready && n.schedulable) {
        let (uc, um) = vms
            .iter()
            .filter(|v| v.running && v.node == n.name)
            .fold((0u64, 0u64), |a, v| (a.0 + v.cpu_milli, a.1 + v.mem_bytes));
        c += (n.cpu_milli as i64 - uc as i64).max(0);
        m += (n.mem_bytes as i64 - um as i64).max(0);
    }
    FreeCapacity {
        cpu_cores: round2(c as f64 / 1000.0),
        memory_gib: round2(m as f64 / GIB),
    }
}

fn price(additions: &[Addition], counts: &[u32], p: &Pricing) -> f64 {
    additions
        .iter()
        .zip(counts)
        .map(|(a, n)| {
            let one = p.cpu_month(a.cpu_milli as f64 / 1000.0)
                + p.memory_month(a.mem_bytes as f64 / GIB)
                + a.disk_gib.map(|d| p.storage_month(d)).unwrap_or(0.0);
            one * f64::from(*n)
        })
        .sum()
}

fn cost_of(additions: &[Addition], placed: &[u32], pricing: &Pricing) -> Cost {
    let requested: Vec<u32> = additions.iter().map(|a| a.count).collect();
    if requested.iter().all(|c| *c == 0) {
        return Cost {
            status: "priced",
            currency: Some(pricing.currency.clone()),
            requested_monthly: Some(0.0),
            placed_monthly: Some(0.0),
            note: "No machines were requested, so there is no cost change.".into(),
        };
    }
    if pricing.source != "configured" {
        return Cost {
            status: "no_list_price",
            currency: None,
            requested_monthly: None,
            placed_monthly: None,
            note: "No list price: Veyron has no embedded price table and no VEYRON_PRICE_* rates are configured, so no cost is stated. The built-in reference rates are not a list price.".into(),
        };
    }
    let missing_disk = additions
        .iter()
        .filter(|a| a.count > 0 && a.disk_gib.is_none())
        .count();
    let mut note = format!(
        "Computed from the configured VEYRON_PRICE_* rates ({} per vCPU-hour, {} per GiB-hour of memory, {} per GiB-month of disk) over {} hours a month; not a list price.",
        pricing.cpu_hour,
        pricing.memory_gib_hour,
        pricing.storage_gib_month,
        crate::finops::pricing::HOURS_PER_MONTH
    );
    if missing_disk > 0 {
        note.push_str(" Disk is not included for additions with no disk size.");
    }
    Cost {
        status: "priced",
        currency: Some(pricing.currency.clone()),
        requested_monthly: Some(pricing.money(price(additions, &requested, pricing))),
        placed_monthly: Some(pricing.money(price(additions, placed, pricing))),
        note,
    }
}

/// Run the what-if. `Err` carries a message for a request that names a node that does not exist.
pub fn simulate(
    nodes: &[NodeIn],
    vms: &[VmIn],
    additions: &[Addition],
    drain: &[String],
    cordon: &[String],
    pricing: &Pricing,
) -> Result<WhatIf, String> {
    let known: HashSet<&str> = nodes.iter().map(|n| n.name.as_str()).collect();
    let mut unknown: Vec<&str> = drain
        .iter()
        .chain(cordon)
        .map(String::as_str)
        .filter(|n| !known.contains(n))
        .collect();
    unknown.sort();
    unknown.dedup();
    if !unknown.is_empty() {
        return Err(format!("Unknown node(s): {}.", unknown.join(", ")));
    }
    let drain: Vec<String> = dedup(drain);
    let cordon: Vec<String> = dedup(cordon)
        .into_iter()
        .filter(|n| !drain.contains(n))
        .collect();
    let mut notes = Vec::new();

    let before = fh::assess(nodes, vms, None);
    let free_before = free_of(nodes, vms);

    // Cordoned and drained nodes take no new machines.
    let mut work: Vec<NodeIn> = nodes.to_vec();
    for n in work
        .iter_mut()
        .filter(|n| drain.contains(&n.name) || cordon.contains(&n.name))
    {
        if !n.schedulable {
            notes.push(format!("{} is already cordoned.", n.name));
        }
        n.schedulable = false;
    }
    let mut state: Vec<VmIn> = vms.to_vec();

    // 1. Drain: the running machines on those nodes restart elsewhere.
    let mut drain_out = None;
    if !drain.is_empty() {
        for v in state
            .iter_mut()
            .filter(|v| v.running && drain.contains(&v.node))
        {
            v.node = DRAINED.to_string();
        }
        let r = fh::node_loss(&work, &state, DRAINED);
        let mut moved_to: HashMap<(String, String), Option<String>> = r
            .machines
            .iter()
            .map(|m| ((m.namespace.clone(), m.name.clone()), m.target.clone()))
            .collect();
        for v in state.iter_mut().filter(|v| v.node == DRAINED) {
            match moved_to.remove(&(v.namespace.clone(), v.name.clone())) {
                Some(Some(t)) => v.node = t,
                // Not placed: it is down, and holds no capacity anywhere.
                _ => v.running = false,
            }
        }
        drain_out = Some(DrainOutcome {
            nodes: drain.clone(),
            running_machines: r.running_machines,
            moved: r.restartable,
            stranded: r.blocked,
            machines: r.machines,
        });
    }

    // 2. Additions, placed the same way, on top of the state after the drain.
    let mut labels: HashSet<String> = HashSet::new();
    let mut units: Vec<VmIn> = Vec::new();
    let mut owner: HashMap<String, usize> = HashMap::new();
    for (ai, a) in additions.iter().enumerate() {
        let mut label = a.label.clone();
        if !labels.insert(label.clone()) {
            label = format!("{}-{}", a.label, ai + 1);
            labels.insert(label.clone());
        }
        for i in 1..=a.count {
            let name = format!("{label}-{i}");
            owner.insert(name.clone(), ai);
            units.push(VmIn {
                namespace: "new".into(),
                name,
                running: true,
                node: NEW.into(),
                cpu_milli: a.cpu_milli,
                mem_bytes: a.mem_bytes,
                ..Default::default()
            });
        }
    }
    let requested = units.len() as u32;
    let mut placed_per = vec![0u32; additions.len()];
    let mut add_machines = Vec::new();
    if !units.is_empty() {
        let mut with_new = state.clone();
        with_new.extend(units.iter().cloned());
        let r = fh::node_loss(&work, &with_new, NEW);
        let by_name: HashMap<&str, &VmIn> = units.iter().map(|u| (u.name.as_str(), u)).collect();
        for m in &r.machines {
            if let Some(t) = &m.target {
                if let Some(u) = by_name.get(m.name.as_str()) {
                    let mut placed = (*u).clone();
                    placed.node = t.clone();
                    state.push(placed);
                }
                if let Some(ai) = owner.get(&m.name) {
                    placed_per[*ai] += 1;
                }
            }
        }
        add_machines = r.machines;
    }
    let placed = add_machines
        .iter()
        .filter(|m| m.verdict == "restartable")
        .count() as u32;

    // 3. N+1 after: drained nodes are out of the count, cordoned ones stay (they still run things).
    let after_nodes: Vec<NodeIn> = work
        .iter()
        .filter(|n| !drain.contains(&n.name))
        .cloned()
        .collect();
    let after = fh::assess(&after_nodes, &state, None);
    let free_after = free_of(&after_nodes, &state);

    let drain_ok = drain_out.as_ref().is_none_or(|d| d.stranded == 0);
    let fits = drain_ok && placed == requested;
    let mut parts = Vec::new();
    if let Some(d) = &drain_out {
        parts.push(if d.stranded == 0 {
            format!(
                "Draining {} moves all {} running machine{}.",
                d.nodes.join(", "),
                d.running_machines,
                plural(d.running_machines)
            )
        } else {
            format!(
                "Draining {} would strand {} of {} running machine{}.",
                d.nodes.join(", "),
                d.stranded,
                d.running_machines,
                plural(d.running_machines)
            )
        });
    }
    if requested > 0 || drain_out.is_none() {
        parts.push(if requested == 0 {
            "No machines to add.".to_string()
        } else if placed == requested {
            format!(
                "All {requested} new machine{} fit.",
                plural(requested as usize)
            )
        } else {
            format!("{placed} of {requested} new machines fit.")
        });
    }
    parts.push(if after.fleet.n_plus_1 {
        "N+1 still holds afterwards.".to_string()
    } else {
        format!("N+1 would not hold afterwards: {}", after.fleet.summary)
    });
    if additions.iter().any(|a| a.count == 0) {
        notes.push("An addition with count 0 adds nothing.".into());
    }
    notes.push("Added machines are assumed to have no node selector, tolerations, architecture or volumes, so nodes with a NoSchedule or NoExecute taint are not targets for them.".into());

    Ok(WhatIf {
        fits,
        summary: parts.join(" "),
        drain: drain_out,
        additions: AdditionsOutcome {
            requested,
            placed,
            unplaced: requested - placed,
            machines: add_machines,
        },
        cordoned: cordon,
        n_plus_1_before: before.fleet.n_plus_1,
        n_plus_1_after: NPlusOne {
            holds: after.fleet.n_plus_1,
            summary: after.fleet.summary,
            at_risk_nodes: after.fleet.at_risk_nodes,
            nodes: after_nodes.len(),
        },
        free_before,
        free_after,
        cost: cost_of(additions, &placed_per, pricing),
        notes,
        blind_spots: BLIND_SPOTS.to_vec(),
        basis: fh::BASIS,
        verification: fh::VERIFICATION,
    })
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

fn dedup(v: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    v.iter()
        .filter(|n| seen.insert(n.as_str()))
        .cloned()
        .collect()
}

// ── HTTP ───────────────────────────────────────────────────────────

use axum::{Json, Router, extract::State, http::StatusCode, routing::post};

use crate::api::http_server::web::SharedState;

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/capacity/what-if", post(what_if))
        .with_state(state)
}

type ApiErr = (StatusCode, Json<serde_json::Value>);

fn err(status: StatusCode, code: &str, message: impl std::fmt::Display) -> ApiErr {
    (
        status,
        Json(serde_json::json!({"error": code, "message": message.to_string()})),
    )
}

/// Check the request shape before any cluster read.
pub fn validate(req: &WhatIfRequest) -> Result<(), String> {
    if req.additions.is_empty() && req.drain.is_empty() && req.cordon.is_empty() {
        return Err("Give at least one of additions, drain or cordon.".into());
    }
    let total: u64 = req
        .additions
        .iter()
        .map(|a| u64::from(a.count.unwrap_or(1)))
        .sum();
    if total > u64::from(MAX_TOTAL_MACHINES) {
        return Err(format!(
            "{total} machines requested; at most {MAX_TOTAL_MACHINES} per what-if."
        ));
    }
    Ok(())
}

fn lookup_template(name: &str) -> Option<(u64, u64, Option<f64>)> {
    use crate::config::DiskDeviceType;
    let cfg = crate::templates::TemplateManager::new().get(name)?;
    let disks: Vec<&str> = cfg
        .disks
        .iter()
        .filter(|d| matches!(d.device_type, DiskDeviceType::Disk))
        .map(|d| d.size.as_str())
        .collect();
    template_size(
        cfg.cpu.cores,
        cfg.cpu.sockets,
        cfg.cpu.threads,
        &cfg.memory.size,
        &disks,
    )
}

async fn what_if(
    State(state): State<SharedState>,
    Json(req): Json<WhatIfRequest>,
) -> Result<Json<WhatIf>, ApiErr> {
    validate(&req).map_err(|m| err(StatusCode::BAD_REQUEST, "BAD_REQUEST", m))?;
    let mut additions = Vec::new();
    for (i, spec) in req.additions.iter().enumerate() {
        let t = spec.template.as_deref().and_then(lookup_template);
        additions.push(
            resolve_addition(spec, i, t)
                .map_err(|m| err(StatusCode::UNPROCESSABLE_ENTITY, "BAD_ADDITION", m))?,
        );
    }
    let pricing = Pricing::from_env().map_err(|e| {
        err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "PRICING_CONFIG_INVALID",
            e,
        )
    })?;
    let client = { state.read().await.kube_client.client() };
    let (nodes, vms, storage_note) =
        fh::read_cluster(&client, None).await.map_err(|e| match e {
            fh::Error::NoSuchNode(n) => err(StatusCode::NOT_FOUND, "NODE_NOT_FOUND", n),
            fh::Error::Kube(e) => {
                log::error!("capacity what-if: {e}");
                err(
                    StatusCode::BAD_GATEWAY,
                    "UPSTREAM_QUERY_FAILED",
                    "The cluster could not be read; see the Veyron server log.",
                )
            }
        })?;
    let mut out = simulate(&nodes, &vms, &additions, &req.drain, &req.cordon, &pricing)
        .map_err(|m| err(StatusCode::NOT_FOUND, "NODE_NOT_FOUND", m))?;
    if let Some(n) = storage_note {
        out.notes.push(n);
    }
    Ok(Json(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    const G: u64 = 1024 * 1024 * 1024;

    fn node(name: &str, cpu: u64, mem_gib: u64) -> NodeIn {
        NodeIn {
            name: name.into(),
            ready: true,
            schedulable: true,
            cpu_milli: cpu * 1000,
            mem_bytes: mem_gib * G,
            ..Default::default()
        }
    }

    fn vm(name: &str, node: &str, cpu: u64, mem_gib: u64) -> VmIn {
        VmIn {
            namespace: "default".into(),
            name: name.into(),
            running: true,
            node: node.into(),
            cpu_milli: cpu * 1000,
            mem_bytes: mem_gib * G,
            ..Default::default()
        }
    }

    fn add(label: &str, cpu: u64, mem_gib: u64, count: u32) -> Addition {
        Addition {
            label: label.into(),
            cpu_milli: cpu * 1000,
            mem_bytes: mem_gib * G,
            disk_gib: Some(50.0),
            count,
        }
    }

    fn unpriced() -> Pricing {
        Pricing::default()
    }

    fn priced() -> Pricing {
        Pricing::from_lookup(|k| match k {
            "VEYRON_PRICE_CPU_HOUR" => Some("0.1".into()),
            "VEYRON_PRICE_MEMORY_GIB_HOUR" => Some("0.01".into()),
            "VEYRON_PRICE_STORAGE_GIB_MONTH" => Some("0.1".into()),
            _ => None,
        })
        .unwrap()
    }

    fn cluster() -> (Vec<NodeIn>, Vec<VmIn>) {
        (
            vec![node("a", 16, 64), node("b", 16, 64)],
            vec![vm("x", "a", 4, 16), vm("y", "b", 4, 16)],
        )
    }

    #[test]
    fn fits_with_room_and_keeps_n_plus_1() {
        let (n, v) = cluster();
        // 5 x 1 vCPU: if either node fails the other (16 vCPU) still holds 4 + 4 + 5.
        let r = simulate(&n, &v, &[add("web", 1, 4, 5)], &[], &[], &unpriced()).unwrap();
        assert!(r.fits);
        assert_eq!(r.additions.requested, 5);
        assert_eq!(r.additions.placed, 5);
        assert!(r.n_plus_1_before && r.n_plus_1_after.holds);
        assert!(r.additions.machines.iter().all(|m| m.target.is_some()));
        assert!(r.free_after.memory_gib < r.free_before.memory_gib);
        assert!(r.verification.contains("fixtures"));
        assert!(r.basis.contains("Affinity and anti-affinity"));
        assert_eq!(r.blind_spots.len(), BLIND_SPOTS.len());
    }

    #[test]
    fn nothing_fits_names_the_reason() {
        let (n, v) = cluster();
        let r = simulate(&n, &v, &[add("huge", 2, 100, 1)], &[], &[], &unpriced()).unwrap();
        assert!(!r.fits);
        assert_eq!(r.additions.unplaced, 1);
        let m = &r.additions.machines[0];
        assert_eq!(m.verdict, "blocked");
        assert_eq!(m.reason_code, Some("memory"));
    }

    #[test]
    fn partial_fit_places_what_it_can() {
        // 48 GiB free per node: 5 x 20 GiB = two per node, the fifth does not fit.
        let (n, v) = cluster();
        let r = simulate(&n, &v, &[add("db", 2, 20, 5)], &[], &[], &unpriced()).unwrap();
        assert!(!r.fits);
        assert_eq!(r.additions.placed, 4);
        assert_eq!(r.additions.unplaced, 1);
        assert_eq!(
            r.additions
                .machines
                .iter()
                .filter(|m| m.verdict == "blocked")
                .count(),
            1
        );
    }

    #[test]
    fn exactly_full_boundary_fits_and_one_more_does_not() {
        let nodes = vec![node("a", 8, 32), node("b", 8, 32)];
        let none: Vec<VmIn> = vec![];
        // 2 x 8 vCPU x 32 GiB fills both nodes exactly.
        let r = simulate(
            &nodes,
            &none,
            &[add("full", 8, 32, 2)],
            &[],
            &[],
            &unpriced(),
        )
        .unwrap();
        assert!(r.fits);
        assert_eq!(r.free_after.cpu_cores, 0.0);
        assert_eq!(r.free_after.memory_gib, 0.0);
        let r = simulate(
            &nodes,
            &none,
            &[add("full", 8, 32, 3)],
            &[],
            &[],
            &unpriced(),
        )
        .unwrap();
        assert!(!r.fits);
        assert_eq!(r.additions.placed, 2);
    }

    #[test]
    fn count_zero_adds_nothing() {
        let (n, v) = cluster();
        let r = simulate(&n, &v, &[add("none", 2, 4, 0)], &[], &[], &priced()).unwrap();
        assert!(r.fits);
        assert_eq!(r.additions.requested, 0);
        assert!(r.additions.machines.is_empty());
        assert_eq!(r.cost.requested_monthly, Some(0.0));
        assert!(r.notes.iter().any(|n| n.contains("count 0")));
        assert_eq!(r.free_after, r.free_before);
    }

    #[test]
    fn drain_that_strands_a_machine() {
        // b and c have 12 GiB free each; a1 needs 16.
        let nodes = vec![node("a", 8, 32), node("b", 8, 32), node("c", 8, 32)];
        let vms = vec![
            vm("a1", "a", 4, 16),
            vm("b1", "b", 4, 20),
            vm("c1", "c", 4, 20),
        ];
        // So losing a is already not survivable: a drain answers the same.
        assert!(!fh::assess(&nodes, &vms, None).fleet.n_plus_1);
        let r = simulate(&nodes, &vms, &[], &["a".into()], &[], &unpriced()).unwrap();
        let d = r.drain.as_ref().unwrap();
        assert_eq!((d.moved, d.stranded), (0, 1));
        assert_eq!(d.machines[0].reason_code, Some("memory"));
        assert!(!r.fits);
        assert!(!r.n_plus_1_before);
        assert!(r.summary.contains("strand"));
    }

    #[test]
    fn drain_that_fits_but_leaves_no_n_plus_1() {
        let nodes = vec![node("a", 8, 32), node("b", 8, 32), node("c", 8, 32)];
        let vms = vec![
            vm("a1", "a", 2, 8),
            vm("b1", "b", 2, 14),
            vm("c1", "c", 2, 14),
        ];
        let r = simulate(&nodes, &vms, &[], &["a".into()], &[], &unpriced()).unwrap();
        assert!(r.fits);
        assert_eq!(r.drain.as_ref().unwrap().moved, 1);
        assert!(r.n_plus_1_before);
        // b and c now hold 36 GiB between them; if either fails the other has only 32 - 22 = 10 free
        // for 14 GiB.
        assert!(!r.n_plus_1_after.holds);
        assert_eq!(r.n_plus_1_after.nodes, 2);
        assert!(!r.n_plus_1_after.at_risk_nodes.is_empty());
    }

    #[test]
    fn drain_strands_a_pinned_machine() {
        let nodes = vec![node("a", 8, 32), node("b", 8, 32)];
        let mut pinned = vm("p", "a", 2, 4);
        pinned.pinned = true;
        let r = simulate(&nodes, &[pinned], &[], &["a".into()], &[], &unpriced()).unwrap();
        assert!(!r.fits);
        let d = r.drain.unwrap();
        assert_eq!(d.stranded, 1);
        assert_eq!(d.machines[0].reason_code, Some("pinned"));
    }

    #[test]
    fn draining_the_only_node_has_nowhere_to_go() {
        let nodes = vec![node("a", 8, 32)];
        let r = simulate(
            &nodes,
            &[vm("x", "a", 2, 4)],
            &[],
            &["a".into()],
            &[],
            &unpriced(),
        )
        .unwrap();
        assert!(!r.fits);
        assert_eq!(
            r.drain.unwrap().machines[0].reason_code,
            Some("no_other_node")
        );
    }

    #[test]
    fn cordoned_node_takes_no_additions() {
        let nodes = vec![node("a", 8, 32), node("b", 8, 32)];
        // 3 x 8 GiB fits on one node, but b is cordoned: all land on a.
        let r = simulate(
            &nodes,
            &[],
            &[add("w", 1, 8, 3)],
            &[],
            &["b".into()],
            &unpriced(),
        )
        .unwrap();
        assert!(r.fits);
        assert!(
            r.additions
                .machines
                .iter()
                .all(|m| m.target.as_deref() == Some("a"))
        );
        assert_eq!(r.cordoned, vec!["b".to_string()]);
        // Cordoning does not count as draining: nothing moved.
        assert!(r.drain.is_none());
        // Too many for a alone.
        let r = simulate(
            &nodes,
            &[],
            &[add("w", 1, 12, 3)],
            &[],
            &["b".into()],
            &unpriced(),
        )
        .unwrap();
        assert_eq!(r.additions.placed, 2);
        assert!(!r.fits);
    }

    #[test]
    fn drained_machines_use_capacity_the_additions_then_lack() {
        let nodes = vec![node("a", 8, 32), node("b", 8, 32)];
        let vms = vec![vm("x", "a", 2, 20), vm("y", "b", 2, 4)];
        // Draining a moves x (20 GiB) to b: b then has 8 GiB free, so a 10 GiB addition fails.
        let r = simulate(
            &nodes,
            &vms,
            &[add("n", 1, 10, 1)],
            &["a".into()],
            &[],
            &unpriced(),
        )
        .unwrap();
        assert_eq!(r.drain.as_ref().unwrap().moved, 1);
        assert_eq!(r.additions.placed, 0);
        assert!(!r.fits);
    }

    #[test]
    fn unknown_node_is_an_error() {
        let (n, v) = cluster();
        let e = simulate(
            &n,
            &v,
            &[],
            &["zzz".into()],
            &["a".into(), "yyy".into()],
            &unpriced(),
        )
        .unwrap_err();
        assert!(e.contains("yyy") && e.contains("zzz"));
    }

    #[test]
    fn no_list_price_is_stated_not_guessed() {
        let (n, v) = cluster();
        let r = simulate(&n, &v, &[add("web", 2, 4, 5)], &[], &[], &unpriced()).unwrap();
        assert_eq!(r.cost.status, "no_list_price");
        assert!(r.cost.requested_monthly.is_none() && r.cost.placed_monthly.is_none());
        assert!(r.cost.note.contains("No list price"));
        let j = serde_json::to_value(&r.cost).unwrap();
        assert!(j.get("requested_monthly").is_none());
    }

    #[test]
    fn configured_rates_price_requested_and_placed() {
        let nodes = vec![node("a", 4, 16)];
        // 1 vCPU, 4 GiB, 50 GiB disk: 1*0.1*730 + 4*0.01*730 + 50*0.1 = 73 + 29.2 + 5 = 107.2
        let r = simulate(&nodes, &[], &[add("w", 1, 4, 5)], &[], &[], &priced()).unwrap();
        // 16 GiB node holds four 4 GiB machines.
        assert_eq!(r.additions.placed, 4);
        assert_eq!(r.cost.status, "priced");
        assert_eq!(r.cost.requested_monthly, Some(536.0));
        assert_eq!(r.cost.placed_monthly, Some(428.8));
        assert!(r.cost.note.contains("not a list price"));
    }

    #[test]
    fn template_size_and_resolution() {
        assert_eq!(
            template_size(2, 1, 2, "4Gi", &["20Gi", "30Gi"]),
            Some((4000, 4 * G, Some(50.0)))
        );
        assert_eq!(
            template_size(2, 1, 1, "4Gi", &[]),
            Some((2000, 4 * G, None))
        );
        assert_eq!(template_size(0, 1, 1, "4Gi", &[]), None);
        assert_eq!(template_size(2, 1, 1, "", &[]), None);

        let spec = AdditionSpec {
            template: Some("t".into()),
            count: Some(20),
            ..Default::default()
        };
        let a = resolve_addition(&spec, 0, Some((2000, 4 * G, None))).unwrap();
        assert_eq!((a.label.as_str(), a.count, a.cpu_milli), ("t", 20, 2000));
        assert!(
            resolve_addition(&spec, 0, None)
                .unwrap_err()
                .contains("not found")
        );

        let both = AdditionSpec {
            template: Some("t".into()),
            cpu: Some(2),
            ..Default::default()
        };
        assert!(resolve_addition(&both, 0, Some((1, 1, None))).is_err());
        let custom = AdditionSpec {
            cpu: Some(2),
            memory_gib: Some(4.0),
            ..Default::default()
        };
        let a = resolve_addition(&custom, 1, None).unwrap();
        assert_eq!(
            (a.label.as_str(), a.count, a.mem_bytes),
            ("custom-2", 1, 4 * G)
        );
        let missing = AdditionSpec {
            cpu: Some(2),
            ..Default::default()
        };
        assert!(resolve_addition(&missing, 0, None).is_err());
        let huge = AdditionSpec {
            count: Some(MAX_COUNT_PER_ADDITION + 1),
            ..custom
        };
        assert!(
            resolve_addition(&huge, 0, None)
                .unwrap_err()
                .contains("more than")
        );
    }

    #[test]
    fn request_validation() {
        assert!(validate(&WhatIfRequest::default()).is_err());
        let ok = WhatIfRequest {
            drain: vec!["a".into()],
            ..Default::default()
        };
        assert!(validate(&ok).is_ok());
        let many = WhatIfRequest {
            additions: vec![
                AdditionSpec {
                    count: Some(500),
                    ..Default::default()
                };
                3
            ],
            ..Default::default()
        };
        assert!(validate(&many).is_err());
    }

    #[test]
    fn existing_state_is_not_modified_and_same_answer_as_failover_check() {
        // A drain of one node must give the verdicts node_loss gives for losing it.
        let (n, v) = cluster();
        let r = simulate(&n, &v, &[], &["a".into()], &[], &unpriced()).unwrap();
        let direct = fh::node_loss(&n, &v, "a");
        assert_eq!(r.drain.unwrap().machines, direct.machines);
    }
}
