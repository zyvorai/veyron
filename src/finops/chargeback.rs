// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Chargeback: the monthly run-rate of Machines and their volumes, grouped by namespace, by a
//! Machine label, or by tenant.
//!
//! Basis (stated in every report): CPU and memory are charged for Running Machines at their
//! configured size and the configured unit prices; storage is the capacity of Bound
//! PersistentVolumeClaims at the configured per-GiB price. Network is not charged: nothing
//! measures it. It is a run-rate estimate for a full month, not spend so far.

use super::{pricing::Pricing, round2};
use crate::kairon::{Machine, MachineInstanceType};
use k8s_openapi::api::core::v1::PersistentVolumeClaim;
use serde::Serialize;
use std::collections::BTreeMap;

pub const UNATTRIBUTED: &str = "(unattributed)";
pub const NO_TENANT: &str = "(no tenant)";

/// Namespace -> tenant id.
pub type TenantMap = BTreeMap<String, String>;

#[derive(Debug, Clone, PartialEq)]
pub enum GroupBy {
    Namespace,
    Label(String),
    Tenant,
}

impl GroupBy {
    /// `namespace`, `tenant`, or `label:KEY`.
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim() {
            "namespace" | "" => Ok(Self::Namespace),
            "tenant" => Ok(Self::Tenant),
            other => match other.strip_prefix("label:") {
                Some(k) if valid_label_key(k) => Ok(Self::Label(k.to_string())),
                Some(_) => Err(format!(
                    "'{other}': label key must look like team or example.com/team"
                )),
                None => Err(format!(
                    "unknown group-by '{other}' (use namespace, tenant or label:KEY)"
                )),
            },
        }
    }

    pub fn as_text(&self) -> String {
        match self {
            Self::Namespace => "namespace".into(),
            Self::Tenant => "tenant".into(),
            Self::Label(k) => format!("label:{k}"),
        }
    }
}

pub fn valid_label_key(k: &str) -> bool {
    !k.is_empty()
        && k.len() <= 253
        && k.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'))
}

pub struct Inputs<'a> {
    pub machines: &'a [Machine],
    pub types: &'a [MachineInstanceType],
    pub pvcs: &'a [PersistentVolumeClaim],
    pub pricing: &'a Pricing,
    pub tenants: &'a TenantMap,
}

#[derive(Debug, Clone, PartialEq, Serialize, Default)]
pub struct ChargebackLine {
    pub group: String,
    pub machines: u32,
    pub running: u32,
    pub vcpus: f64,
    pub memory_gib: f64,
    pub storage_gib: f64,
    pub cpu_cost: f64,
    pub memory_cost: f64,
    pub storage_cost: f64,
    pub total_cost: f64,
    pub share_percent: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChargebackReport {
    pub group_by: String,
    pub currency: String,
    pub period: &'static str,
    pub basis: &'static str,
    pub lines: Vec<ChargebackLine>,
    pub total_cost: f64,
    /// Machines with no resolved size yet: not priced, not guessed.
    pub unpriced_machines: u32,
    pub pricing: Pricing,
    pub notes: Vec<String>,
}

const BASIS: &str = "configured size of Running machines x configured unit prices, plus the capacity of Bound volumes; estimate, not billing";

fn pvc_gib(p: &PersistentVolumeClaim) -> f64 {
    let q = p
        .status
        .as_ref()
        .and_then(|s| s.capacity.as_ref())
        .and_then(|c| c.get("storage"))
        .or_else(|| {
            p.spec
                .as_ref()
                .and_then(|s| s.resources.as_ref())
                .and_then(|r| r.requests.as_ref())
                .and_then(|r| r.get("storage"))
        });
    q.map(|q| crate::utils::parse_memory_gib(q.0.trim()))
        .unwrap_or(0.0)
}

fn group_of(
    by: &GroupBy,
    ns: &str,
    labels: Option<&BTreeMap<String, String>>,
    t: &TenantMap,
) -> String {
    match by {
        GroupBy::Namespace => ns.to_string(),
        GroupBy::Tenant => t.get(ns).cloned().unwrap_or_else(|| NO_TENANT.into()),
        GroupBy::Label(k) => labels
            .and_then(|l| l.get(k))
            .filter(|v| !v.is_empty())
            .cloned()
            .unwrap_or_else(|| UNATTRIBUTED.into()),
    }
}

pub fn chargeback(inp: &Inputs<'_>, by: &GroupBy) -> ChargebackReport {
    let mut lines: BTreeMap<String, ChargebackLine> = BTreeMap::new();
    let mut unpriced = 0u32;
    let owners = crate::kairon::compat::claim_owners(inp.machines);
    let machine_labels: BTreeMap<(String, String), &Machine> = inp
        .machines
        .iter()
        .map(|m| ((m.namespace().to_string(), m.name().to_string()), m))
        .collect();

    for m in inp.machines {
        let Some((vcpus, gib)) = crate::api::handlers::costs::machine_size(m, inp.types) else {
            unpriced += 1;
            continue;
        };
        let g = group_of(by, m.namespace(), m.metadata.labels.as_ref(), inp.tenants);
        let line = lines.entry(g.clone()).or_insert_with(|| ChargebackLine {
            group: g,
            ..Default::default()
        });
        line.machines += 1;
        if m.is_running() {
            line.running += 1;
            line.vcpus += vcpus;
            line.memory_gib += gib;
            line.cpu_cost += inp.pricing.cpu_month(vcpus);
            line.memory_cost += inp.pricing.memory_month(gib);
        }
    }

    for p in inp.pvcs {
        let bound = p.status.as_ref().and_then(|s| s.phase.as_deref()) == Some("Bound");
        if !bound {
            continue;
        }
        let ns = p.metadata.namespace.clone().unwrap_or_default();
        let name = p.metadata.name.clone().unwrap_or_default();
        let g = match owners
            .get(&(ns.clone(), name))
            .and_then(|owner| machine_labels.get(&(ns.clone(), owner.clone())))
        {
            Some(m) => group_of(by, &ns, m.metadata.labels.as_ref(), inp.tenants),
            None => group_of(by, &ns, None, inp.tenants),
        };
        let gib = pvc_gib(p);
        let line = lines.entry(g.clone()).or_insert_with(|| ChargebackLine {
            group: g,
            ..Default::default()
        });
        line.storage_gib += gib;
        line.storage_cost += inp.pricing.storage_month(gib);
    }

    let total: f64 = lines
        .values()
        .map(|l| l.cpu_cost + l.memory_cost + l.storage_cost)
        .sum();
    let mut lines: Vec<ChargebackLine> = lines
        .into_values()
        .map(|mut l| {
            let t = l.cpu_cost + l.memory_cost + l.storage_cost;
            l.share_percent = if total > 0.0 {
                round2(t / total * 100.0)
            } else {
                0.0
            };
            l.total_cost = round2(t);
            l.cpu_cost = round2(l.cpu_cost);
            l.memory_cost = round2(l.memory_cost);
            l.storage_cost = round2(l.storage_cost);
            l.vcpus = round2(l.vcpus);
            l.memory_gib = round2(l.memory_gib);
            l.storage_gib = round2(l.storage_gib);
            l
        })
        .collect();
    lines.sort_by(|a, b| {
        b.total_cost
            .total_cmp(&a.total_cost)
            .then_with(|| a.group.cmp(&b.group))
    });

    let mut notes = vec![
        "Network is not charged: nothing measures per-machine traffic.".to_string(),
        "This is the monthly run-rate if today's sizes stay as they are; no spend history is kept."
            .to_string(),
    ];
    if unpriced > 0 {
        notes.push(format!(
            "{unpriced} machine(s) have no resolved size yet and are not priced."
        ));
    }
    match by {
        GroupBy::Tenant => notes.push(format!(
            "Tenants own namespaces (see /tenants); anything in a namespace no tenant lists is under '{NO_TENANT}'."
        )),
        GroupBy::Label(k) => notes.push(format!(
            "Grouped by the Machine label '{k}'. Machines without it, and volumes no Machine uses, are under '{UNATTRIBUTED}'."
        )),
        GroupBy::Namespace => {}
    }
    ChargebackReport {
        group_by: by.as_text(),
        currency: inp.pricing.currency.clone(),
        period: "monthly",
        basis: BASIS,
        lines,
        total_cost: round2(total),
        unpriced_machines: unpriced,
        pricing: inp.pricing.clone(),
        notes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kairon::{MachineResources, MachineSpec};
    use serde_json::json;

    pub(crate) fn machine(
        name: &str,
        ns: &str,
        cpu: &str,
        mem: &str,
        phase: &str,
        labels: &[(&str, &str)],
    ) -> Machine {
        let mut m = Machine::new(
            name,
            MachineSpec {
                resources: MachineResources {
                    cpu: cpu.into(),
                    memory: mem.into(),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        m.metadata.namespace = Some(ns.into());
        m.metadata.labels = Some(
            labels
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        );
        m.status = Some(Default::default());
        m.status.as_mut().unwrap().phase = Some(phase.into());
        m
    }

    fn pvc(ns: &str, name: &str, gib: &str, phase: &str) -> PersistentVolumeClaim {
        serde_json::from_value(json!({
            "metadata": {"name": name, "namespace": ns},
            "status": {"phase": phase, "capacity": {"storage": gib}}
        }))
        .unwrap()
    }

    fn pricing() -> Pricing {
        Pricing {
            currency: "USD".into(),
            cpu_hour: 0.01,
            memory_gib_hour: 0.001,
            storage_gib_month: 0.1,
            source: "configured".into(),
        }
    }

    #[test]
    fn group_by_parses_or_explains() {
        assert_eq!(GroupBy::parse("namespace"), Ok(GroupBy::Namespace));
        assert_eq!(GroupBy::parse("tenant"), Ok(GroupBy::Tenant));
        assert_eq!(
            GroupBy::parse("label:team"),
            Ok(GroupBy::Label("team".into()))
        );
        assert!(GroupBy::parse("label:").is_err());
        assert!(GroupBy::parse("project").unwrap_err().contains("label:KEY"));
    }

    #[test]
    fn by_namespace_prices_running_machines_and_bound_volumes() {
        let ms = [
            machine("a", "dev", "2", "4Gi", "Running", &[]),
            machine("b", "dev", "2", "4Gi", "Stopped", &[]),
            machine("c", "prod", "1", "1Gi", "Running", &[]),
        ];
        let pvcs = [
            pvc("dev", "d1", "10Gi", "Bound"),
            pvc("dev", "d2", "50Gi", "Pending"),
        ];
        let p = pricing();
        let tenants = TenantMap::new();
        let r = chargeback(
            &Inputs {
                machines: &ms,
                types: &[],
                pvcs: &pvcs,
                pricing: &p,
                tenants: &tenants,
            },
            &GroupBy::Namespace,
        );
        let dev = r.lines.iter().find(|l| l.group == "dev").unwrap();
        assert_eq!((dev.machines, dev.running), (2, 1));
        assert_eq!(dev.cpu_cost, round2(2.0 * 0.01 * 730.0));
        assert_eq!(dev.memory_cost, round2(4.0 * 0.001 * 730.0));
        assert_eq!(
            dev.storage_cost, 1.0,
            "only the Bound 10Gi claim is charged"
        );
        assert_eq!(r.lines.len(), 2);
        let sum: f64 = r.lines.iter().map(|l| l.total_cost).sum();
        assert!((sum - r.total_cost).abs() < 0.02);
        assert!(r.basis.contains("estimate"));
    }

    #[test]
    fn by_label_and_tenant_attribute_machines_and_their_volumes() {
        let mut a = machine("a", "dev", "1", "1Gi", "Running", &[("team", "red")]);
        a.spec.volumes = vec![crate::kairon::MachineVolume {
            name: "root".into(),
            claim_name: "a-root".into(),
            ..Default::default()
        }];
        let ms = [a, machine("b", "dev", "1", "1Gi", "Running", &[])];
        let pvcs = [
            pvc("dev", "stray", "10Gi", "Bound"),
            pvc("dev", "a-root", "20Gi", "Bound"),
        ];
        let p = pricing();
        let tenants: TenantMap = [("dev".to_string(), "acme".to_string())].into();
        let inp = Inputs {
            machines: &ms,
            types: &[],
            pvcs: &pvcs,
            pricing: &p,
            tenants: &tenants,
        };
        let by_label = chargeback(&inp, &GroupBy::Label("team".into()));
        let red = by_label.lines.iter().find(|l| l.group == "red").unwrap();
        assert_eq!(
            (red.machines, red.storage_gib),
            (1, 20.0),
            "the volume follows its Machine"
        );
        let un = by_label
            .lines
            .iter()
            .find(|l| l.group == UNATTRIBUTED)
            .unwrap();
        assert_eq!(un.machines, 1);
        assert_eq!(
            un.storage_gib, 10.0,
            "an unused volume has no label to follow"
        );
        let by_tenant = chargeback(&inp, &GroupBy::Tenant);
        assert_eq!(by_tenant.lines.len(), 1);
        assert_eq!(by_tenant.lines[0].group, "acme");
        let other = chargeback(
            &Inputs {
                tenants: &TenantMap::new(),
                ..inp
            },
            &GroupBy::Tenant,
        );
        assert_eq!(other.lines[0].group, NO_TENANT);
    }

    #[test]
    fn unsized_machines_are_counted_not_priced() {
        let ms = [machine("x", "dev", "", "", "Running", &[])];
        let p = pricing();
        let t = TenantMap::new();
        let r = chargeback(
            &Inputs {
                machines: &ms,
                types: &[],
                pvcs: &[],
                pricing: &p,
                tenants: &t,
            },
            &GroupBy::Namespace,
        );
        assert_eq!(r.unpriced_machines, 1);
        assert!(r.lines.is_empty());
        assert!(r.notes.iter().any(|n| n.contains("not priced")));
    }
}
