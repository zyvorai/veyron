// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Rightsizing and waste findings from measured utilisation.
//!
//! Findings are conservative: a Machine needs enough samples, and Machines that are not Running
//! or have no measurements are skipped, never scored on a guess. Savings are the configured
//! unit prices applied to the capacity that would be released: estimates, not billing.
//!
//! Evidence limits, repeated in each finding's `basis`: CPU is the average since the Machine
//! started (bursts are invisible, so CPU findings carry `confidence: "low"`), and memory is the
//! host memory held for the Machine (an over-statement of guest use, so a low peak is solid
//! evidence and the suggested size keeps headroom).

use super::{pricing::Pricing, round2, utilisation::MachineUsage};
use crate::kairon::{Machine, MachineInstanceType};
use k8s_openapi::api::core::v1::PersistentVolumeClaim;
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Thresholds {
    /// A Running Machine whose CPU average and peak stay below this percent of one core is idle.
    pub idle_cpu_percent: f64,
    /// Idle also needs memory at most this share of the configured size.
    pub idle_memory_share: f64,
    /// CPU is oversized when the peak needs less than this share of the vCPUs.
    pub oversized_cpu_share: f64,
    /// Memory is oversized when the peak needs less than this share of the configured size.
    pub oversized_memory_share: f64,
    /// Suggested sizes keep this much headroom over the measured peak.
    pub headroom: f64,
    /// Fewer samples than this and a Machine is not judged.
    pub min_samples: u64,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            idle_cpu_percent: 5.0,
            idle_memory_share: 0.5,
            oversized_cpu_share: 0.4,
            oversized_memory_share: 0.4,
            headroom: 1.3,
            min_samples: 24,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    IdleVm,
    OversizedCpu,
    OversizedMemory,
    OrphanedVolume,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Finding {
    pub kind: Kind,
    pub namespace: String,
    pub name: String,
    pub current: String,
    pub suggested: Option<String>,
    pub monthly_savings: f64,
    pub currency: String,
    /// `low`, `medium` or `high`: how much the evidence supports acting.
    pub confidence: &'static str,
    /// What was measured, in words, with its limits.
    pub basis: String,
}

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

const CPU_BASIS: &str = "CPU is the average since the machine started, so short bursts are not visible; check the workload before shrinking";
const MEM_BASIS: &str = "host memory held for the machine, which includes hypervisor overhead and page cache, so it over-states what the guest uses";

fn ceil_gib(v: f64) -> f64 {
    v.ceil().max(1.0)
}

/// Findings from utilisation. `usage` rows with too few samples, or for Machines that are not
/// Running or have no resolved size, produce nothing.
pub fn from_usage(
    machines: &[Machine],
    types: &[MachineInstanceType],
    usage: &[MachineUsage],
    pricing: &Pricing,
    t: &Thresholds,
) -> Vec<Finding> {
    let mut out = Vec::new();
    for u in usage {
        if u.samples < t.min_samples {
            continue;
        }
        let Some(m) = machines
            .iter()
            .find(|m| m.name() == u.machine && m.namespace() == u.namespace)
        else {
            continue;
        };
        if !m.is_running() {
            continue;
        }
        let Some((vcpus, gib)) = crate::api::handlers::costs::machine_size(m, types) else {
            continue;
        };
        let full = pricing.cpu_month(vcpus) + pricing.memory_month(gib);
        let cpu_idle = matches!((u.cpu_avg_percent, u.cpu_peak_percent),
            (Some(a), Some(p)) if a < t.idle_cpu_percent && p < t.idle_cpu_percent);
        let mem_share = u.memory_peak_bytes.map(|b| b / GIB / gib);
        let mem_idle = mem_share.is_some_and(|s| s <= t.idle_memory_share);
        let mk = |kind,
                  current: String,
                  suggested: Option<String>,
                  savings: f64,
                  confidence,
                  basis: String| Finding {
            kind,
            namespace: u.namespace.clone(),
            name: u.machine.clone(),
            current,
            suggested,
            monthly_savings: round2(savings),
            currency: pricing.currency.clone(),
            confidence,
            basis,
        };
        let window = format!("{} samples", u.samples);
        if cpu_idle && mem_idle {
            out.push(mk(
                Kind::IdleVm,
                format!("{vcpus} vCPU, {gib} GiB"),
                Some("stop or delete".into()),
                full,
                "low",
                format!(
                    "CPU peak {:.1}% of one core and memory peak {:.0}% of its size over {window}. {CPU_BASIS}.",
                    u.cpu_peak_percent.unwrap_or_default(),
                    mem_share.unwrap_or_default() * 100.0
                ),
            ));
            // An idle Machine is reported once, not also as oversized.
            continue;
        }
        if let Some(peak) = u.cpu_peak_percent {
            let needed = peak / 100.0;
            if vcpus > 1.0 && needed < vcpus * t.oversized_cpu_share {
                let rec = (needed * t.headroom).ceil().max(1.0);
                if rec < vcpus {
                    out.push(mk(
                        Kind::OversizedCpu,
                        format!("{vcpus} vCPU"),
                        Some(format!("{rec} vCPU")),
                        pricing.cpu_month(vcpus - rec),
                        "low",
                        format!("CPU peak {peak:.1}% of one core over {window}. {CPU_BASIS}."),
                    ));
                }
            }
        }
        if let (Some(peak), Some(share)) = (u.memory_peak_bytes, mem_share) {
            if gib > 1.0 && share < t.oversized_memory_share {
                let rec = ceil_gib(peak / GIB * t.headroom);
                if rec < gib {
                    out.push(mk(
                        Kind::OversizedMemory,
                        format!("{gib} GiB"),
                        Some(format!("{rec} GiB")),
                        pricing.memory_month(gib - rec),
                        "medium",
                        format!(
                            "Peak {:.1} GiB held of {gib} GiB over {window}; {MEM_BASIS}.",
                            peak / GIB
                        ),
                    ));
                }
            }
        }
    }
    out.sort_by(|a, b| {
        b.monthly_savings
            .total_cmp(&a.monthly_savings)
            .then_with(|| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)))
    });
    out
}

/// Utilisation from `src`, then [`from_usage`]. The error says what is missing.
pub async fn utilisation_findings<S: super::utilisation::UtilisationSource>(
    src: &S,
    window_hours: u32,
    machines: &[Machine],
    types: &[MachineInstanceType],
    pricing: &Pricing,
    t: &Thresholds,
) -> Result<Vec<Finding>, super::utilisation::Unavailable> {
    let usage = src.usage(window_hours).await?;
    Ok(from_usage(machines, types, &usage, pricing, t))
}

/// Bound claims nothing uses, priced at the configured storage rate. `orphans` is the output of
/// the same scan `/storage/orphans` runs.
pub fn orphaned_volumes(orphans: &[PersistentVolumeClaim], pricing: &Pricing) -> Vec<Finding> {
    let mut out: Vec<Finding> = orphans
        .iter()
        .map(|p| {
            let gib = p
                .status
                .as_ref()
                .and_then(|s| s.capacity.as_ref())
                .and_then(|c| c.get("storage"))
                .map(|q| crate::utils::parse_memory_gib(q.0.trim()))
                .unwrap_or(0.0);
            Finding {
                kind: Kind::OrphanedVolume,
                namespace: p.metadata.namespace.clone().unwrap_or_default(),
                name: p.metadata.name.clone().unwrap_or_default(),
                current: format!("{} GiB", round2(gib)),
                suggested: Some("delete after checking it holds nothing needed".into()),
                monthly_savings: round2(pricing.storage_month(gib)),
                currency: pricing.currency.clone(),
                confidence: "high",
                basis: "Bound claim with no owner, referenced by no Machine and mounted by no pod (same scan as /storage/orphans)".into(),
            }
        })
        .collect();
    out.sort_by(|a, b| {
        b.monthly_savings
            .total_cmp(&a.monthly_savings)
            .then_with(|| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kairon::{MachineResources, MachineSpec};
    use serde_json::json;

    fn running(name: &str, ns: &str, cpu: &str, mem: &str) -> Machine {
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
        m.status = Some(Default::default());
        m.status.as_mut().unwrap().phase = Some("Running".into());
        m
    }

    fn usage(
        name: &str,
        cpu_avg: f64,
        cpu_peak: f64,
        mem_peak_gib: f64,
        samples: u64,
    ) -> MachineUsage {
        MachineUsage {
            namespace: "dev".into(),
            machine: name.into(),
            cpu_avg_percent: Some(cpu_avg),
            cpu_peak_percent: Some(cpu_peak),
            memory_avg_bytes: Some(mem_peak_gib * GIB / 2.0),
            memory_peak_bytes: Some(mem_peak_gib * GIB),
            samples,
        }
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
    fn idle_machine_is_reported_once_with_the_full_run_rate() {
        let ms = [running("idle", "dev", "4", "16Gi")];
        let f = from_usage(
            &ms,
            &[],
            &[usage("idle", 0.5, 2.0, 1.0, 100)],
            &pricing(),
            &Thresholds::default(),
        );
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].kind, Kind::IdleVm);
        assert_eq!(
            f[0].monthly_savings,
            round2(4.0 * 0.01 * 730.0 + 16.0 * 0.001 * 730.0)
        );
        assert_eq!(f[0].confidence, "low");
        assert!(f[0].basis.contains("average since"));
    }

    #[test]
    fn oversized_cpu_and_memory_get_a_smaller_suggestion() {
        let ms = [running("big", "dev", "8", "32Gi")];
        // 150% of a core at peak = 1.5 cores needed of 8; 6 GiB of 32 GiB held.
        let f = from_usage(
            &ms,
            &[],
            &[usage("big", 80.0, 150.0, 6.0, 100)],
            &pricing(),
            &Thresholds::default(),
        );
        let cpu = f.iter().find(|f| f.kind == Kind::OversizedCpu).unwrap();
        assert_eq!(cpu.suggested.as_deref(), Some("2 vCPU"));
        assert_eq!(cpu.monthly_savings, round2(6.0 * 0.01 * 730.0));
        let mem = f.iter().find(|f| f.kind == Kind::OversizedMemory).unwrap();
        assert_eq!(mem.suggested.as_deref(), Some("8 GiB"));
        assert_eq!(mem.confidence, "medium");
        assert!(f.iter().all(|f| f.kind != Kind::IdleVm));
    }

    #[test]
    fn busy_few_samples_stopped_and_unknown_machines_produce_nothing() {
        let mut stopped = running("off", "dev", "4", "8Gi");
        stopped.status.as_mut().unwrap().phase = Some("Stopped".into());
        let ms = [
            running("busy", "dev", "2", "4Gi"),
            running("new", "dev", "4", "8Gi"),
            stopped,
        ];
        let us = [
            usage("busy", 90.0, 190.0, 3.5, 100),
            usage("new", 0.1, 0.2, 0.1, 3),
            usage("off", 0.1, 0.2, 0.1, 100),
            usage("ghost", 0.1, 0.2, 0.1, 100),
        ];
        assert!(from_usage(&ms, &[], &us, &pricing(), &Thresholds::default()).is_empty());
    }

    #[test]
    fn missing_measurements_are_not_scored() {
        let ms = [running("m", "dev", "4", "8Gi")];
        let mut u = usage("m", 0.0, 0.0, 0.0, 100);
        u.cpu_avg_percent = None;
        u.cpu_peak_percent = None;
        u.memory_peak_bytes = None;
        assert!(from_usage(&ms, &[], &[u], &pricing(), &Thresholds::default()).is_empty());
    }

    struct Fake(Result<Vec<MachineUsage>, super::super::utilisation::Unavailable>);
    impl super::super::utilisation::UtilisationSource for Fake {
        fn name(&self) -> &str {
            "fake"
        }
        async fn usage(
            &self,
            _w: u32,
        ) -> Result<Vec<MachineUsage>, super::super::utilisation::Unavailable> {
            self.0.clone()
        }
    }

    #[tokio::test]
    async fn a_fake_source_feeds_findings_and_its_error_passes_through() {
        let ms = [running("idle", "dev", "4", "16Gi")];
        let src = Fake(Ok(vec![usage("idle", 0.5, 2.0, 1.0, 100)]));
        let f = utilisation_findings(&src, 168, &ms, &[], &pricing(), &Thresholds::default())
            .await
            .unwrap();
        assert_eq!(f.len(), 1);
        let none = Fake(Err(super::super::utilisation::no_source()));
        let e = utilisation_findings(&none, 168, &ms, &[], &pricing(), &Thresholds::default())
            .await
            .unwrap_err();
        assert!(e.reason.contains("VEYRON_PROMETHEUS_URL"));
    }

    #[test]
    fn orphaned_volumes_are_priced_at_the_storage_rate() {
        let pvc: PersistentVolumeClaim = serde_json::from_value(json!({
            "metadata": {"name": "old", "namespace": "dev"},
            "status": {"phase": "Bound", "capacity": {"storage": "100Gi"}}
        }))
        .unwrap();
        let f = orphaned_volumes(&[pvc], &pricing());
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].kind, Kind::OrphanedVolume);
        assert_eq!(f[0].monthly_savings, 10.0);
        assert_eq!(f[0].confidence, "high");
    }
}
