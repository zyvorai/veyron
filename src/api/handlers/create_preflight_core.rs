// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Create preflight: pure decisions behind `POST /vms/preflight`.
//!
//! Given a requested size and a snapshot of the nodes, the namespace quotas and the price
//! configuration, say which nodes could host the machine, whether the quotas have room, and what
//! it would cost per month. Nothing here touches a cluster; the handler gathers the facts.
//!
//! Limits: GPU, device claims, node affinity, taints and architecture are not evaluated, and a
//! node's room is the same figure Kairon's scheduler filter uses (allocatable minus the sizes of
//! machines assigned to it that are meant to be on), so it is advice, not a reservation.

use serde::Serialize;

use super::guided_restore_core::NodeFacts;
use crate::finops::pricing::Pricing;

/// What the machine will ask for. `disk_gib` is `None` when neither the request nor the template says.
#[derive(Debug, Clone, PartialEq)]
pub struct Size {
    pub vcpus: u32,
    pub memory_mib: u64,
    pub disk_gib: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NodeVerdict {
    pub node: String,
    pub fits: bool,
    /// Machine-readable reasons (empty when it fits).
    pub reasons: Vec<Reason>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Reason {
    /// `NOT_READY`, `CORDONED`, `MAINTENANCE`, `NOT_ENOUGH_CPU`, `NOT_ENOUGH_MEMORY`, `NOT_PINNED_NODE`.
    pub code: &'static str,
    pub message: String,
}

fn reason(code: &'static str, message: String) -> Reason {
    Reason { code, message }
}

/// One verdict per node. `pinned` is the node the request asks for; every other node is out.
pub fn node_verdicts(nodes: &[NodeFacts], size: &Size, pinned: Option<&str>) -> Vec<NodeVerdict> {
    nodes
        .iter()
        .map(|n| {
            let mut reasons = Vec::new();
            if let Some(p) = pinned.filter(|p| *p != n.name) {
                reasons.push(reason(
                    "NOT_PINNED_NODE",
                    format!("The machine is pinned to node '{p}'."),
                ));
            }
            if !n.ready {
                reasons.push(reason("NOT_READY", "The node is not Ready.".into()));
            }
            if !n.schedulable {
                reasons.push(reason(
                    "CORDONED",
                    "The node is cordoned (unschedulable).".into(),
                ));
            }
            if n.maintenance {
                reasons.push(reason("MAINTENANCE", "The node is in maintenance.".into()));
            }
            let free_cpu = n.cpu_total.saturating_sub(n.cpu_used);
            if free_cpu < size.vcpus {
                reasons.push(reason(
                    "NOT_ENOUGH_CPU",
                    format!(
                        "Not enough free CPU: {} vCPU free of {}, the machine needs {}.",
                        free_cpu, n.cpu_total, size.vcpus
                    ),
                ));
            }
            if n.mem_free_mib < size.memory_mib {
                reasons.push(reason(
                    "NOT_ENOUGH_MEMORY",
                    format!(
                        "Not enough free memory: {} MiB free, the machine needs {} MiB.",
                        n.mem_free_mib, size.memory_mib
                    ),
                ));
            }
            NodeVerdict {
                node: n.name.clone(),
                fits: reasons.is_empty(),
                reasons,
            }
        })
        .collect()
}

/// One limit of one quota. CPU in millicores, memory in MiB, machines as a count.
#[derive(Debug, Clone, PartialEq)]
pub struct QuotaLimit {
    pub quota: String,
    pub resource: &'static str,
    pub hard: u64,
    pub used: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct QuotaLine {
    pub quota: String,
    pub resource: &'static str,
    pub unit: &'static str,
    pub hard: u64,
    pub used: u64,
    pub requested: u64,
    pub remaining: u64,
    /// `used + requested <= hard`: a request that lands exactly on the limit fits.
    pub fits: bool,
    pub message: String,
}

fn unit_of(resource: &str) -> &'static str {
    match resource {
        "cpu" => "millicores",
        "memory" => "MiB",
        _ => "machines",
    }
}

pub fn quota_lines(limits: &[QuotaLimit], size: &Size) -> Vec<QuotaLine> {
    limits
        .iter()
        .map(|l| {
            let requested = match l.resource {
                "cpu" => u64::from(size.vcpus) * 1000,
                "memory" => size.memory_mib,
                _ => 1,
            };
            let remaining = l.hard.saturating_sub(l.used);
            let fits = l.used.saturating_add(requested) <= l.hard;
            let unit = unit_of(l.resource);
            let message = if fits {
                format!(
                    "Quota '{}' has {remaining} {unit} of {} {} left; this machine uses {requested}.",
                    l.quota, l.hard, l.resource
                )
            } else {
                format!(
                    "Quota '{}' allows {} {unit} of {}; {} is used and this machine needs {requested}, which is {} over.",
                    l.quota,
                    l.hard,
                    l.resource,
                    l.used,
                    l.used.saturating_add(requested) - l.hard
                )
            };
            QuotaLine {
                quota: l.quota.clone(),
                resource: l.resource,
                unit,
                hard: l.hard,
                used: l.used,
                requested,
                remaining,
                fits,
                message,
            }
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CostEstimate {
    /// `false` means there is no list price: `monthly` is `None` and `note` says why.
    pub available: bool,
    pub monthly: Option<f64>,
    pub currency: Option<String>,
    pub note: String,
}

/// Monthly cost of the size. Only prices the operator configured (`VEYRON_PRICE_*`) count: the
/// built-in reference rates are placeholders for the Costs page, not a list price, so they are
/// never turned into a number here. A size without a disk is priced for CPU and memory only, and says so.
pub fn estimate_cost(pricing: &Pricing, size: &Size) -> CostEstimate {
    if pricing.source != "configured" {
        return CostEstimate {
            available: false,
            monthly: None,
            currency: None,
            note: "No list price: no VEYRON_PRICE_* rates are configured, so no estimate is shown."
                .into(),
        };
    }
    let mut total = pricing.cpu_month(f64::from(size.vcpus))
        + pricing.memory_month(size.memory_mib as f64 / 1024.0);
    let note = match size.disk_gib {
        Some(g) => {
            total += pricing.storage_month(g as f64);
            "From the configured rates (CPU, memory and disk), 730 hours a month; not a bill.".into()
        }
        None => "From the configured rates for CPU and memory only: the disk size is not known, so disk is not included.".into(),
    };
    CostEstimate {
        available: true,
        monthly: Some(pricing.money(total)),
        currency: Some(pricing.currency.clone()),
        note,
    }
}

const MACHINE_COUNT_KEY: &str = "count/machines.kairon.zyvor.dev";

fn cpu_millis(q: &str) -> Option<u64> {
    let q = q.trim();
    match q.strip_suffix('m') {
        Some(m) => m.parse().ok(),
        None => q.parse::<f64>().ok().map(|v| (v * 1000.0).round() as u64),
    }
}

/// The CPU, memory and machine-count limits of one ResourceQuota, with usage taken from `used`
/// (the effective usage, which already counts Machines). For CPU and memory the first key the quota
/// sets wins (`limits.*`, then `requests.*`, then the bare name), and usage is read from that same key.
/// A limit whose number cannot be read is left out rather than guessed.
pub fn limits_from_quota(
    quota: &str,
    hard: &std::collections::BTreeMap<String, String>,
    used: &std::collections::BTreeMap<String, String>,
) -> Vec<QuotaLimit> {
    let mut out = Vec::new();
    let mut push = |resource: &'static str, keys: &[&str], parse: &dyn Fn(&str) -> Option<u64>| {
        let Some(key) = keys.iter().find(|k| hard.contains_key(**k)) else {
            return;
        };
        let Some(h) = parse(&hard[*key]) else { return };
        let u = used.get(*key).and_then(|v| parse(v)).unwrap_or(0);
        out.push(QuotaLimit {
            quota: quota.to_string(),
            resource,
            hard: h,
            used: u,
        });
    };
    push("cpu", &["limits.cpu", "requests.cpu", "cpu"], &cpu_millis);
    push(
        "memory",
        &["limits.memory", "requests.memory", "memory"],
        &memory_mib,
    );
    push("vms", &[MACHINE_COUNT_KEY], &|v| v.trim().parse().ok());
    out
}

/// Memory text such as `4Gi` or `512Mi` in MiB.
pub fn memory_mib(text: &str) -> Option<u64> {
    crate::kairon::parse_quantity_bytes(text).map(|b| b / (1024 * 1024))
}

/// Disk text such as `20Gi` in whole GiB, rounded up.
pub fn disk_gib(text: &str) -> Option<u64> {
    crate::kairon::parse_quantity_bytes(text).map(|b| b.div_ceil(1 << 30))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(name: &str, cpu_total: u32, cpu_used: u32, mem_free_mib: u64) -> NodeFacts {
        NodeFacts {
            name: name.into(),
            ready: true,
            schedulable: true,
            maintenance: false,
            cpu_total,
            cpu_used,
            mem_free_mib,
        }
    }

    fn size(vcpus: u32, memory_mib: u64) -> Size {
        Size {
            vcpus,
            memory_mib,
            disk_gib: Some(20),
        }
    }

    fn codes(v: &NodeVerdict) -> Vec<&'static str> {
        v.reasons.iter().map(|r| r.code).collect()
    }

    #[test]
    fn fits_on_one_node_only() {
        let nodes = vec![node("a", 4, 4, 8192), node("b", 8, 2, 8192)];
        let v = node_verdicts(&nodes, &size(4, 4096), None);
        assert!(!v[0].fits);
        assert_eq!(codes(&v[0]), ["NOT_ENOUGH_CPU"]);
        assert!(v[1].fits && v[1].reasons.is_empty());
    }

    #[test]
    fn exact_fit_counts_as_fitting() {
        let v = node_verdicts(&[node("a", 4, 2, 2048)], &size(2, 2048), None);
        assert!(v[0].fits);
    }

    #[test]
    fn fits_on_none_gives_each_reason() {
        let nodes = vec![node("cpu", 2, 2, 8192), node("mem", 8, 0, 1024)];
        let v = node_verdicts(&nodes, &size(2, 4096), None);
        assert!(v.iter().all(|n| !n.fits));
        assert_eq!(codes(&v[0]), ["NOT_ENOUGH_CPU"]);
        assert_eq!(codes(&v[1]), ["NOT_ENOUGH_MEMORY"]);
        assert!(v[0].reasons[0].message.contains("0 vCPU free of 2"));
        assert!(v[1].reasons[0].message.contains("1024 MiB free"));
    }

    #[test]
    fn cordoned_not_ready_and_maintenance_nodes_are_out_even_with_room() {
        let mut cordoned = node("c", 16, 0, 65536);
        cordoned.schedulable = false;
        let mut down = node("d", 16, 0, 65536);
        down.ready = false;
        let mut maint = node("m", 16, 0, 65536);
        maint.maintenance = true;
        let v = node_verdicts(&[cordoned, down, maint], &size(1, 512), None);
        assert_eq!(codes(&v[0]), ["CORDONED"]);
        assert_eq!(codes(&v[1]), ["NOT_READY"]);
        assert_eq!(codes(&v[2]), ["MAINTENANCE"]);
    }

    #[test]
    fn a_node_can_have_several_reasons() {
        let mut n = node("x", 1, 1, 0);
        n.ready = false;
        let v = node_verdicts(&[n], &size(2, 1024), None);
        assert_eq!(
            codes(&v[0]),
            ["NOT_READY", "NOT_ENOUGH_CPU", "NOT_ENOUGH_MEMORY"]
        );
    }

    #[test]
    fn pinning_excludes_other_nodes() {
        let nodes = vec![node("a", 8, 0, 8192), node("b", 8, 0, 8192)];
        let v = node_verdicts(&nodes, &size(1, 512), Some("b"));
        assert_eq!(codes(&v[0]), ["NOT_PINNED_NODE"]);
        assert!(v[1].fits);
    }

    fn limit(resource: &'static str, hard: u64, used: u64) -> QuotaLimit {
        QuotaLimit {
            quota: "q".into(),
            resource,
            hard,
            used,
        }
    }

    #[test]
    fn quota_exactly_at_the_limit_fits() {
        // 4 vCPU = 4000m; 6000m used of 10000m.
        let l = quota_lines(&[limit("cpu", 10_000, 6_000)], &size(4, 1024));
        assert!(l[0].fits);
        assert_eq!(l[0].remaining, 4_000);
        assert_eq!(l[0].requested, 4_000);
    }

    #[test]
    fn quota_over_the_limit_says_by_how_much() {
        let l = quota_lines(&[limit("memory", 8192, 6144)], &size(1, 4096));
        assert!(!l[0].fits);
        assert!(l[0].message.contains("2048 over"), "{}", l[0].message);
    }

    #[test]
    fn machine_count_quota_counts_one() {
        let at = quota_lines(&[limit("vms", 3, 2)], &size(1, 512));
        assert!(at[0].fits);
        let over = quota_lines(&[limit("vms", 3, 3)], &size(1, 512));
        assert!(!over[0].fits);
        assert_eq!(over[0].remaining, 0);
    }

    #[test]
    fn already_over_quota_does_not_underflow() {
        let l = quota_lines(&[limit("cpu", 1000, 5000)], &size(1, 512));
        assert!(!l[0].fits);
        assert_eq!(l[0].remaining, 0);
    }

    #[test]
    fn no_price_when_rates_are_not_configured() {
        let c = estimate_cost(&Pricing::default(), &size(2, 2048));
        assert!(!c.available);
        assert_eq!(c.monthly, None);
        assert!(c.note.starts_with("No list price"));
    }

    fn configured() -> Pricing {
        Pricing::from_lookup(|k| match k {
            "VEYRON_PRICE_CPU_HOUR" => Some("0.1".into()),
            "VEYRON_PRICE_MEMORY_GIB_HOUR" => Some("0.01".into()),
            "VEYRON_PRICE_STORAGE_GIB_MONTH" => Some("0.1".into()),
            "VEYRON_PRICE_CURRENCY" => Some("EUR".into()),
            _ => None,
        })
        .unwrap()
    }

    #[test]
    fn configured_rates_give_an_estimate() {
        // 2 * 0.1 * 730 = 146; 4 GiB * 0.01 * 730 = 29.2; 20 GiB * 0.1 = 2
        let c = estimate_cost(&configured(), &size(2, 4096));
        assert_eq!(c.monthly, Some(177.2));
        assert_eq!(c.currency.as_deref(), Some("EUR"));
    }

    #[test]
    fn unknown_disk_is_left_out_and_said() {
        let s = Size {
            disk_gib: None,
            ..size(2, 4096)
        };
        let c = estimate_cost(&configured(), &s);
        assert_eq!(c.monthly, Some(175.2));
        assert!(c.note.contains("disk is not included"));
    }

    fn map(p: &[(&str, &str)]) -> std::collections::BTreeMap<String, String> {
        p.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn limits_are_read_from_the_first_key_the_quota_sets() {
        let hard = map(&[
            ("requests.cpu", "8"),
            ("limits.memory", "16Gi"),
            (MACHINE_COUNT_KEY, "5"),
            ("persistentvolumeclaims", "10"),
        ]);
        let used = map(&[
            ("requests.cpu", "2500m"),
            ("limits.memory", "4Gi"),
            (MACHINE_COUNT_KEY, "2"),
        ]);
        let l = limits_from_quota("q", &hard, &used);
        let by = |r: &str| l.iter().find(|x| x.resource == r).unwrap();
        assert_eq!((by("cpu").hard, by("cpu").used), (8000, 2500));
        assert_eq!((by("memory").hard, by("memory").used), (16384, 4096));
        assert_eq!((by("vms").hard, by("vms").used), (5, 2));
        assert_eq!(l.len(), 3);
    }

    #[test]
    fn a_quota_without_vm_limits_gives_no_lines_and_bad_numbers_are_dropped() {
        assert!(limits_from_quota("q", &map(&[("pods", "10")]), &map(&[])).is_empty());
        assert!(limits_from_quota("q", &map(&[("limits.cpu", "lots")]), &map(&[])).is_empty());
    }

    #[test]
    fn quantities_parse() {
        assert_eq!(memory_mib("4Gi"), Some(4096));
        assert_eq!(memory_mib("512Mi"), Some(512));
        assert_eq!(memory_mib("junk"), None);
        assert_eq!(disk_gib("20Gi"), Some(20));
        assert_eq!(disk_gib("1500Mi"), Some(2));
    }
}
