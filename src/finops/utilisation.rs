// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Where per-Machine utilisation comes from.
//!
//! The one real source is Prometheus scraping kairon-node's `kairon_machine_resource_usage`
//! series (`VEYRON_PROMETHEUS_URL`). metrics-server (`metrics.k8s.io`) was considered and does
//! not help: it reports Pods and Nodes, and a Kairon Machine is a process on the node, not a Pod,
//! so it has no per-Machine series. When Prometheus is not configured, callers get an
//! [`Unavailable`] that says exactly that.
//!
//! What the series means, which the findings repeat:
//! - `cpu_percent` is the percent of one core averaged since the Machine started, so a short
//!   burst after a long idle stretch hardly moves it. CPU-based findings are low confidence.
//! - `memory_bytes` is the host memory held for the Machine (guest pages, overhead, page cache),
//!   so it over-states what the guest needs. A peak well below the configured size is still
//!   solid evidence that the memory is not used.

use serde::Serialize;
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MachineUsage {
    pub namespace: String,
    pub machine: String,
    /// Percent of one core (100 = one full core), averaged over the window.
    pub cpu_avg_percent: Option<f64>,
    pub cpu_peak_percent: Option<f64>,
    pub memory_avg_bytes: Option<f64>,
    pub memory_peak_bytes: Option<f64>,
    /// Number of samples inside the window; findings need enough of them.
    pub samples: u64,
}

/// Why no utilisation is available, and what to configure.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Unavailable {
    pub reason: String,
    pub missing: Vec<String>,
}

impl std::fmt::Display for Unavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.reason)
    }
}

pub fn no_source() -> Unavailable {
    Unavailable {
        reason: "No utilisation source is configured. Set VEYRON_PROMETHEUS_URL to a Prometheus that scrapes kairon-node's kairon_machine_resource_usage series. metrics-server (metrics.k8s.io) cannot stand in: it reports Pods and Nodes, and Kairon Machines are not Pods.".into(),
        missing: vec!["VEYRON_PROMETHEUS_URL".into()],
    }
}

/// A place per-Machine utilisation can be read from. Tests use a fake.
#[allow(async_fn_in_trait)]
pub trait UtilisationSource {
    fn name(&self) -> &str;
    async fn usage(&self, window_hours: u32) -> Result<Vec<MachineUsage>, Unavailable>;
}

pub struct PrometheusSource {
    pub base: String,
}

impl PrometheusSource {
    /// From `VEYRON_PROMETHEUS_URL`, or the explicit "nothing configured" error.
    pub fn from_env() -> Result<Self, Unavailable> {
        std::env::var("VEYRON_PROMETHEUS_URL")
            .ok()
            .map(|u| u.trim().to_string())
            .filter(|u| !u.is_empty())
            .map(|base| Self { base })
            .ok_or_else(no_source)
    }
}

/// PromQL for one aggregate of one resource over the window, one series per Machine.
pub(crate) fn query(agg: &str, over: &str, resource: &str, window_hours: u32) -> String {
    format!(
        "{agg} by (namespace, machine) ({over}_over_time(kairon_machine_resource_usage{{resource=\"{resource}\"}}[{window_hours}h]))"
    )
}

type Sample = (HashMap<String, String>, f64);

fn by_machine(series: &[Sample]) -> HashMap<(String, String), f64> {
    series
        .iter()
        .filter_map(|(labels, v)| {
            Some((
                (
                    labels.get("namespace")?.clone(),
                    labels.get("machine")?.clone(),
                ),
                *v,
            ))
        })
        .collect()
}

/// Join the five instant queries into one row per Machine that has any CPU or memory sample.
pub(crate) fn assemble(
    cpu_avg: &[Sample],
    cpu_peak: &[Sample],
    mem_avg: &[Sample],
    mem_peak: &[Sample],
    count: &[Sample],
) -> Vec<MachineUsage> {
    let (ca, cp, ma, mp, n) = (
        by_machine(cpu_avg),
        by_machine(cpu_peak),
        by_machine(mem_avg),
        by_machine(mem_peak),
        by_machine(count),
    );
    let mut keys: Vec<&(String, String)> = ca.keys().chain(mp.keys()).chain(cp.keys()).collect();
    keys.sort();
    keys.dedup();
    keys.into_iter()
        .map(|k| MachineUsage {
            namespace: k.0.clone(),
            machine: k.1.clone(),
            cpu_avg_percent: ca.get(k).copied(),
            cpu_peak_percent: cp.get(k).copied(),
            memory_avg_bytes: ma.get(k).copied(),
            memory_peak_bytes: mp.get(k).copied(),
            samples: n.get(k).copied().unwrap_or(0.0).max(0.0) as u64,
        })
        .collect()
}

impl UtilisationSource for PrometheusSource {
    fn name(&self) -> &str {
        "prometheus:kairon_machine_resource_usage"
    }

    async fn usage(&self, window_hours: u32) -> Result<Vec<MachineUsage>, Unavailable> {
        use crate::api::prometheus::instant_query_vector as q;
        let fail = |e: anyhow::Error| Unavailable {
            reason: format!("Prometheus at VEYRON_PROMETHEUS_URL could not be queried: {e:#}"),
            missing: vec!["a reachable Prometheus".into()],
        };
        let w = window_hours;
        let cpu_avg = q(&self.base, &query("avg", "avg", "cpu_percent", w))
            .await
            .map_err(fail)?;
        let cpu_peak = q(&self.base, &query("max", "max", "cpu_percent", w))
            .await
            .map_err(fail)?;
        let mem_avg = q(&self.base, &query("avg", "avg", "memory_bytes", w))
            .await
            .map_err(fail)?;
        let mem_peak = q(&self.base, &query("max", "max", "memory_bytes", w))
            .await
            .map_err(fail)?;
        let count = q(&self.base, &query("max", "count", "cpu_percent", w))
            .await
            .map_err(fail)?;
        let rows = assemble(&cpu_avg, &cpu_peak, &mem_avg, &mem_peak, &count);
        if rows.is_empty() {
            return Err(Unavailable {
                reason: format!(
                    "Prometheus answered but has no kairon_machine_resource_usage samples in the last {w}h. Check that it scrapes kairon-node."
                ),
                missing: vec!["kairon_machine_resource_usage samples".into()],
            });
        }
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(ns: &str, m: &str, v: f64) -> (HashMap<String, String>, f64) {
        (
            HashMap::from([
                ("namespace".into(), ns.into()),
                ("machine".into(), m.into()),
            ]),
            v,
        )
    }

    #[test]
    fn promql_names_the_series_and_window() {
        assert_eq!(
            query("max", "max", "memory_bytes", 168),
            r#"max by (namespace, machine) (max_over_time(kairon_machine_resource_usage{resource="memory_bytes"}[168h]))"#
        );
    }

    #[test]
    fn rows_join_by_machine_and_skip_unlabelled_series() {
        let rows = assemble(
            &[s("a", "vm1", 3.0)],
            &[s("a", "vm1", 9.0)],
            &[],
            &[s("a", "vm1", 1e9), s("a", "vm2", 2e9)],
            &[s("a", "vm1", 40.0), (HashMap::new(), 5.0)],
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].machine, "vm1");
        assert_eq!(rows[0].cpu_avg_percent, Some(3.0));
        assert_eq!(rows[0].memory_avg_bytes, None);
        assert_eq!(rows[0].samples, 40);
        assert_eq!(rows[1].machine, "vm2");
        assert_eq!(rows[1].cpu_avg_percent, None);
        assert_eq!(rows[1].samples, 0);
    }

    #[test]
    fn missing_prometheus_is_an_explicit_error() {
        let e = no_source();
        assert!(e.reason.contains("VEYRON_PROMETHEUS_URL"));
        assert!(e.reason.contains("metrics-server"));
        assert_eq!(e.missing, vec!["VEYRON_PROMETHEUS_URL"]);
    }
}
