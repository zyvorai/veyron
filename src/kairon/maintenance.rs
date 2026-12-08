// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Node maintenance planner: which VMs have to leave a node, how (live or cold), and
//! where to. Pure logic over a snapshot of nodes and VMs so it can be tested without a
//! cluster; the HTTP handler collects the snapshot and carries the plan out.
//!
//! Rules, in order of precedence:
//! * a stopped VM is left alone (nothing runs, nothing to move);
//! * a VM pinned to the node (`spec.nodeName`) or in a state that cannot move (paused,
//!   starting, ...) is **blocked**;
//! * a running VM without passthrough devices moves **live**;
//! * a running VM with passthrough devices can only move **cold** (it is stopped and
//!   started elsewhere), which is downtime, so it is blocked unless `allow_cold`;
//! * a VM that already has a migration in flight is **in-flight** and is never started twice;
//! * every move needs a target: schedulable, ready, not itself in maintenance and with
//!   enough free memory (after what earlier VMs in the plan and in-flight migrations already
//!   claim). A VM with no such target makes the plan infeasible and nothing is moved.

use serde::Serialize;

/// A target keeps this share of its free memory unclaimed.
const TARGET_HEADROOM: f64 = 0.90;

#[derive(Debug, Clone, Default)]
pub struct NodeCap {
    pub name: String,
    pub schedulable: bool,
    pub ready: bool,
    /// Node is itself under maintenance (annotation present).
    pub in_maintenance: bool,
    pub mem_allocatable_mib: u64,
    /// Memory of the VMs currently running there.
    pub mem_used_mib: u64,
    /// Memory already promised to migrations still heading there.
    pub mem_reserved_mib: u64,
}

impl NodeCap {
    fn free_mib(&self) -> u64 {
        self.mem_allocatable_mib
            .saturating_sub(self.mem_used_mib)
            .saturating_sub(self.mem_reserved_mib)
    }

    fn is_target(&self, source: &str) -> bool {
        self.name != source && self.schedulable && self.ready && !self.in_maintenance
    }
}

#[derive(Debug, Clone, Default)]
pub struct VmOnNode {
    pub namespace: String,
    pub name: String,
    pub memory_mib: u64,
    pub phase: String,
    /// `spec.powerState` is Stopped/Halted.
    pub powered_off: bool,
    pub passthrough: bool,
    /// `spec.nodeName` pins the VM here.
    pub pinned: bool,
    /// Target of a migration that is still active, if any.
    pub in_flight_to: Option<String>,
    /// [`crate::kairon::Machine::control_lost`].
    pub control_lost: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PlanOptions {
    pub allow_cold: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Live,
    Cold,
    InFlight,
    Stopped,
    Blocked,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PlanItem {
    pub namespace: String,
    pub name: String,
    pub memory_mib: u64,
    pub action: Action,
    pub target: Option<String>,
    pub reason: String,
    /// Blocked for lack of room (as opposed to a policy reason).
    pub no_capacity: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Plan {
    pub node: String,
    pub items: Vec<PlanItem>,
    /// Every VM that must move has a place to go.
    pub capacity_ok: bool,
    pub blocked: usize,
    /// True when nothing is blocked and capacity suffices.
    pub ready: bool,
    pub problems: Vec<String>,
}

impl Plan {
    pub fn moves(&self) -> impl Iterator<Item = &PlanItem> {
        self.items
            .iter()
            .filter(|i| matches!(i.action, Action::Live | Action::Cold))
    }
}

pub fn plan(source: &str, nodes: &[NodeCap], vms: &[VmOnNode], opts: PlanOptions) -> Plan {
    let mut free: Vec<(String, u64)> = nodes
        .iter()
        .filter(|n| n.is_target(source))
        .map(|n| (n.name.clone(), n.free_mib()))
        .collect();

    // Largest first so the big VMs get the roomy targets.
    let mut order: Vec<&VmOnNode> = vms.iter().collect();
    order.sort_by(|a, b| {
        b.memory_mib
            .cmp(&a.memory_mib)
            .then_with(|| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)))
    });

    let mut items = Vec::new();
    for vm in order {
        let item = |action, target: Option<String>, reason: String| PlanItem {
            namespace: vm.namespace.clone(),
            name: vm.name.clone(),
            memory_mib: vm.memory_mib,
            action,
            target,
            reason,
            no_capacity: false,
        };
        if let Some(t) = &vm.in_flight_to {
            items.push(item(
                Action::InFlight,
                Some(t.clone()),
                format!("a migration to {t} is already running"),
            ));
            continue;
        }
        if vm.powered_off {
            items.push(item(
                Action::Stopped,
                None,
                "stopped; nothing to move".into(),
            ));
            continue;
        }
        if vm.control_lost {
            items.push(item(
                Action::Blocked,
                None,
                "needs a power cycle first: FluxVM cannot control it".into(),
            ));
            continue;
        }
        if vm.pinned {
            items.push(item(
                Action::Blocked,
                None,
                "pinned to this node by spec.nodeName; unpin it or stop it".into(),
            ));
            continue;
        }
        if vm.phase != "Running" {
            items.push(item(
                Action::Blocked,
                None,
                format!(
                    "phase is {}; only running VMs can be moved (stop or resume it)",
                    vm.phase
                ),
            ));
            continue;
        }
        let action = if vm.passthrough {
            if !opts.allow_cold {
                items.push(item(
                    Action::Blocked,
                    None,
                    "has passthrough devices and cannot live-migrate; allow cold migration (downtime) or stop it".into(),
                ));
                continue;
            }
            Action::Cold
        } else {
            Action::Live
        };
        let slot = free
            .iter_mut()
            .filter(|(_, f)| (*f as f64) * TARGET_HEADROOM >= vm.memory_mib as f64)
            .max_by_key(|(_, f)| *f);
        match slot {
            Some(slot) => {
                slot.1 = slot.1.saturating_sub(vm.memory_mib);
                let reason = match action {
                    Action::Cold => {
                        "passthrough devices: stopped and restarted on the target (downtime); target device availability is not checked".to_string()
                    }
                    _ => "live migration".to_string(),
                };
                items.push(item(action, Some(slot.0.clone()), reason));
            }
            None => {
                let mut it = item(
                    Action::Blocked,
                    None,
                    format!(
                        "no other node has {} MiB of free memory",
                        (vm.memory_mib as f64 / TARGET_HEADROOM).ceil() as u64
                    ),
                );
                it.no_capacity = true;
                items.push(it);
            }
        }
    }

    // Execution order: live moves first (no downtime), then cold ones, biggest first within each.
    let rank = |a: Action| match a {
        Action::InFlight => 0,
        Action::Live => 1,
        Action::Cold => 2,
        Action::Blocked => 3,
        Action::Stopped => 4,
    };
    items.sort_by_key(|i| rank(i.action));

    let blocked = items.iter().filter(|i| i.action == Action::Blocked).count();
    let capacity_ok = !items.iter().any(|i| i.no_capacity);
    let mut problems = Vec::new();
    if !capacity_ok {
        problems.push(
            "not enough free memory on the remaining schedulable nodes to take every VM"
                .to_string(),
        );
    }
    if free.is_empty() && items.iter().any(|i| matches!(i.action, Action::Blocked)) {
        problems.push("no schedulable, ready target node is available".to_string());
    }
    Plan {
        node: source.to_string(),
        items,
        capacity_ok,
        blocked,
        ready: capacity_ok && blocked == 0,
        problems,
    }
}

/// Phase of a `MachineMigration`: still going, done, or ended without moving the VM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MigrationOutcome {
    Active,
    Succeeded,
    Failed,
}

/// Kairon phase strings are matched loosely: anything that is not clearly finished or
/// failed counts as active, so a VM is never migrated twice by a mis-parsed phase.
pub fn migration_outcome(phase: Option<&str>) -> MigrationOutcome {
    let p = phase.unwrap_or("").to_ascii_lowercase();
    if p.contains("fail") || p.contains("cancel") || p.contains("abort") || p.contains("error") {
        MigrationOutcome::Failed
    } else if p.contains("succe") || p.contains("complete") || p == "done" {
        MigrationOutcome::Succeeded
    } else {
        MigrationOutcome::Active
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MaintenanceState {
    /// Not in maintenance.
    None,
    /// Cordoned and VMs are still leaving.
    Draining,
    /// Cordoned and no running VM is left on the node.
    Drained,
    /// Cordoned, VMs remain, nothing is moving: needs an operator.
    Stalled,
}

pub fn classify(
    in_maintenance: bool,
    remaining_running: usize,
    in_flight: usize,
    failed_or_blocked: usize,
) -> MaintenanceState {
    if !in_maintenance {
        MaintenanceState::None
    } else if remaining_running == 0 {
        MaintenanceState::Drained
    } else if in_flight > 0 || failed_or_blocked == 0 {
        MaintenanceState::Draining
    } else {
        MaintenanceState::Stalled
    }
}

/// How many new migrations may start now.
pub fn start_budget(max_parallel: usize, in_flight_on_node: usize) -> usize {
    max_parallel.max(1).saturating_sub(in_flight_on_node)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(name: &str, alloc: u64, used: u64) -> NodeCap {
        NodeCap {
            name: name.into(),
            schedulable: true,
            ready: true,
            in_maintenance: false,
            mem_allocatable_mib: alloc,
            mem_used_mib: used,
            mem_reserved_mib: 0,
        }
    }

    fn vm(name: &str, mib: u64) -> VmOnNode {
        VmOnNode {
            namespace: "default".into(),
            name: name.into(),
            memory_mib: mib,
            phase: "Running".into(),
            ..Default::default()
        }
    }

    fn find<'a>(p: &'a Plan, name: &str) -> &'a PlanItem {
        p.items.iter().find(|i| i.name == name).unwrap()
    }

    #[test]
    fn an_uncontrollable_vm_is_blocked_not_moved() {
        let mut stuck = vm("stuck", 100);
        stuck.control_lost = true;
        let p = plan("a", &[], &[stuck], PlanOptions::default());
        let item = find(&p, "stuck");
        assert_eq!(item.action, Action::Blocked);
        assert!(item.reason.contains("power cycle first"));
    }

    #[test]
    fn live_moves_go_to_the_roomiest_target_biggest_vm_first() {
        let nodes = [
            node("a", 32_000, 12_000),
            node("b", 32_000, 8_000),
            node("c", 32_000, 20_000),
        ];
        let p = plan(
            "a",
            &nodes,
            &[vm("small", 1_000), vm("big", 8_000)],
            Default::default(),
        );
        assert!(p.ready && p.capacity_ok);
        assert_eq!(p.items[0].name, "big");
        assert_eq!(find(&p, "big").target.as_deref(), Some("b"));
        assert_eq!(find(&p, "big").action, Action::Live);
    }

    #[test]
    fn never_overbooks_a_target() {
        let nodes = [node("a", 32_000, 12_000), node("b", 16_000, 4_000)];
        // b has 12_000 free, 90% usable: room for one 8 GiB VM but not two.
        let p = plan(
            "a",
            &nodes,
            &[vm("x", 8_000), vm("y", 8_000)],
            Default::default(),
        );
        assert!(!p.capacity_ok && !p.ready);
        assert_eq!(p.items.iter().filter(|i| i.no_capacity).count(), 1);
        assert!(p.problems[0].contains("not enough free memory"));
    }

    #[test]
    fn cordoned_unready_maintenance_and_source_nodes_are_never_targets() {
        let mut cordoned = node("c", 64_000, 0);
        cordoned.schedulable = false;
        let mut down = node("d", 64_000, 0);
        down.ready = false;
        let mut maint = node("e", 64_000, 0);
        maint.in_maintenance = true;
        let nodes = [node("a", 64_000, 1_000), cordoned, down, maint];
        let p = plan("a", &nodes, &[vm("v", 1_000)], Default::default());
        assert!(!p.capacity_ok);
        assert!(find(&p, "v").no_capacity);
        assert!(p.problems.iter().any(|m| m.contains("no schedulable")));
    }

    #[test]
    fn in_flight_reservations_reduce_free_room() {
        let mut b = node("b", 10_000, 0);
        b.mem_reserved_mib = 8_000;
        let p = plan(
            "a",
            &[node("a", 10_000, 1_000), b],
            &[vm("v", 4_000)],
            Default::default(),
        );
        assert!(!p.capacity_ok);
    }

    #[test]
    fn passthrough_needs_allow_cold_and_then_moves_cold_after_live() {
        let mut gpu = vm("gpu", 4_000);
        gpu.passthrough = true;
        let nodes = [node("a", 64_000, 8_000), node("b", 64_000, 0)];
        let vms = [gpu, vm("web", 1_000)];
        let strict = plan("a", &nodes, &vms, PlanOptions { allow_cold: false });
        assert_eq!(find(&strict, "gpu").action, Action::Blocked);
        assert!(!strict.ready && strict.capacity_ok && strict.blocked == 1);
        let cold = plan("a", &nodes, &vms, PlanOptions { allow_cold: true });
        assert!(cold.ready);
        assert_eq!(find(&cold, "gpu").action, Action::Cold);
        assert_eq!(
            cold.items[0].name, "web",
            "live moves are ordered before cold ones"
        );
        assert_eq!(cold.items[1].name, "gpu");
    }

    #[test]
    fn stopped_pinned_paused_and_in_flight_vms() {
        let mut off = vm("off", 2_000);
        off.powered_off = true;
        off.phase = "Stopped".into();
        let mut pin = vm("pin", 2_000);
        pin.pinned = true;
        let mut paused = vm("paused", 2_000);
        paused.phase = "Paused".into();
        let mut busy = vm("busy", 2_000);
        busy.in_flight_to = Some("b".into());
        let nodes = [node("a", 64_000, 8_000), node("b", 64_000, 0)];
        let p = plan("a", &nodes, &[off, pin, paused, busy], Default::default());
        assert_eq!(find(&p, "off").action, Action::Stopped);
        assert_eq!(find(&p, "pin").action, Action::Blocked);
        assert!(find(&p, "pin").reason.contains("pinned"));
        assert_eq!(find(&p, "paused").action, Action::Blocked);
        assert_eq!(find(&p, "busy").action, Action::InFlight);
        assert_eq!(p.moves().count(), 0);
        assert_eq!(p.blocked, 2);
        assert!(p.capacity_ok, "policy blocks are not capacity problems");
    }

    #[test]
    fn empty_node_is_trivially_ready() {
        let p = plan("a", &[node("a", 1, 0)], &[], Default::default());
        assert!(p.ready && p.items.is_empty());
    }

    #[test]
    fn migration_phases_are_read_loosely() {
        assert_eq!(
            migration_outcome(Some("Succeeded")),
            MigrationOutcome::Succeeded
        );
        assert_eq!(
            migration_outcome(Some("Completed")),
            MigrationOutcome::Succeeded
        );
        assert_eq!(migration_outcome(Some("Failed")), MigrationOutcome::Failed);
        assert_eq!(
            migration_outcome(Some("Cancelled")),
            MigrationOutcome::Failed
        );
        assert_eq!(
            migration_outcome(Some("Migrating")),
            MigrationOutcome::Active
        );
        assert_eq!(migration_outcome(None), MigrationOutcome::Active);
    }

    #[test]
    fn state_classification_and_budget() {
        assert_eq!(classify(false, 3, 0, 0), MaintenanceState::None);
        assert_eq!(classify(true, 0, 0, 0), MaintenanceState::Drained);
        assert_eq!(classify(true, 2, 1, 1), MaintenanceState::Draining);
        assert_eq!(classify(true, 2, 0, 0), MaintenanceState::Draining);
        assert_eq!(classify(true, 2, 0, 1), MaintenanceState::Stalled);
        assert_eq!(start_budget(2, 1), 1);
        assert_eq!(start_budget(2, 5), 0);
        assert_eq!(start_budget(0, 0), 1);
    }
}
