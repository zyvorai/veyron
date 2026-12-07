// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Guard rails for applying the migration advisor's output. The advisor only looks at
//! host pressure and memory; this decides which of its suggestions may actually run right
//! now, given what is already in flight and which nodes may receive VMs.

use std::collections::HashSet;

use serde::Serialize;

use super::advisor::Advice;

#[derive(Debug, Clone, Default)]
pub struct RebalanceCtx {
    /// Nodes that must not receive or shed VMs through a rebalance (cordoned, not ready,
    /// or in maintenance, which has its own driver).
    pub blocked_nodes: HashSet<String>,
    /// `namespace/name` of VMs with an active migration.
    pub in_flight_vms: HashSet<String>,
    /// Active migrations cluster-wide.
    pub in_flight_total: usize,
    pub max_parallel: usize,
    /// When set, only these `namespace/name` VMs are considered.
    pub only: Option<HashSet<String>>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Skipped {
    pub vm: String,
    pub from: String,
    pub to: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RebalancePlan {
    pub accepted: Vec<Advice>,
    pub skipped: Vec<Skipped>,
}

pub const DEFAULT_PARALLEL: usize = 2;
pub const MAX_PARALLEL: usize = 5;

pub fn clamp_parallel(requested: Option<usize>) -> usize {
    requested.unwrap_or(DEFAULT_PARALLEL).clamp(1, MAX_PARALLEL)
}

pub fn filter_advice(advice: Vec<Advice>, ctx: &RebalanceCtx) -> RebalancePlan {
    let mut budget = ctx.max_parallel.saturating_sub(ctx.in_flight_total);
    let mut accepted = Vec::new();
    let mut skipped = Vec::new();
    let mut seen = HashSet::new();
    for a in advice {
        if let Some(only) = &ctx.only
            && !only.contains(&a.vm)
        {
            continue;
        }
        let skip = |reason: &str| Skipped {
            vm: a.vm.clone(),
            from: a.from.clone(),
            to: a.to.clone(),
            reason: reason.to_string(),
        };
        if !seen.insert(a.vm.clone()) {
            skipped.push(skip("already advised once in this run"));
        } else if ctx.in_flight_vms.contains(&a.vm) {
            skipped.push(skip("a migration for this VM is already running"));
        } else if ctx.blocked_nodes.contains(&a.to) {
            skipped.push(skip("target node is cordoned, not ready or in maintenance"));
        } else if ctx.blocked_nodes.contains(&a.from) {
            skipped.push(skip(
                "source node is cordoned, not ready or in maintenance (maintenance moves its VMs itself)",
            ));
        } else if budget == 0 {
            skipped.push(skip(
                "deferred: parallel migration limit reached, apply again once some finish",
            ));
        } else {
            budget -= 1;
            accepted.push(a);
        }
    }
    RebalancePlan { accepted, skipped }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adv(vm: &str, from: &str, to: &str) -> Advice {
        Advice {
            vm: vm.into(),
            from: from.into(),
            to: to.into(),
            reason: "hot".into(),
            request: serde_json::json!({ "target_hostname": to, "strategy": "live" }),
        }
    }

    fn ctx(max: usize) -> RebalanceCtx {
        RebalanceCtx {
            max_parallel: max,
            ..Default::default()
        }
    }

    #[test]
    fn respects_the_parallel_budget_net_of_in_flight() {
        let mut c = ctx(2);
        c.in_flight_total = 1;
        let p = filter_advice(vec![adv("d/a", "n1", "n2"), adv("d/b", "n1", "n2")], &c);
        assert_eq!(p.accepted.len(), 1);
        assert_eq!(p.skipped.len(), 1);
        assert!(p.skipped[0].reason.contains("parallel"));
    }

    #[test]
    fn skips_running_vms_and_cordoned_nodes_and_duplicates() {
        let mut c = ctx(5);
        c.in_flight_vms.insert("d/busy".into());
        c.blocked_nodes.insert("n3".into());
        c.blocked_nodes.insert("n9".into());
        let p = filter_advice(
            vec![
                adv("d/busy", "n1", "n2"),
                adv("d/x", "n1", "n3"),
                adv("d/y", "n9", "n2"),
                adv("d/ok", "n1", "n2"),
                adv("d/ok", "n1", "n2"),
            ],
            &c,
        );
        assert_eq!(p.accepted.len(), 1);
        assert_eq!(p.accepted[0].vm, "d/ok");
        assert_eq!(p.skipped.len(), 4);
    }

    #[test]
    fn only_filter_and_empty_advice_are_idempotent() {
        let mut c = ctx(5);
        c.only = Some(["d/b".to_string()].into_iter().collect());
        let p = filter_advice(vec![adv("d/a", "n1", "n2"), adv("d/b", "n1", "n2")], &c);
        assert_eq!(p.accepted.len(), 1);
        assert!(p.skipped.is_empty());
        let none = filter_advice(vec![], &c);
        assert!(none.accepted.is_empty() && none.skipped.is_empty());
    }

    #[test]
    fn parallel_is_clamped() {
        assert_eq!(clamp_parallel(None), 2);
        assert_eq!(clamp_parallel(Some(0)), 1);
        assert_eq!(clamp_parallel(Some(99)), 5);
    }
}
