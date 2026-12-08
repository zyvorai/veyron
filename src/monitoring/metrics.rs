// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Metrics Collector - Real-time resource usage tracking

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use kube::api::Api;
use serde::{Deserialize, Serialize};

/// VM resource metrics at a point in time
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VMMetrics {
    pub timestamp: DateTime<Utc>,
    pub cpu: CPUMetrics,
    pub memory: MemoryMetrics,
    pub disk: DiskMetrics,
    pub network: NetworkMetrics,
    /// Why there is no usage reading at all, when that is the case.
    pub unavailable: Option<String>,
}

impl VMMetrics {
    pub fn new() -> Self {
        Self {
            timestamp: Utc::now(),
            cpu: CPUMetrics::default(),
            memory: MemoryMetrics::default(),
            disk: DiskMetrics::default(),
            network: NetworkMetrics::default(),
            unavailable: None,
        }
    }
}

impl Default for VMMetrics {
    fn default() -> Self {
        Self::new()
    }
}

/// CPU metrics
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CPUMetrics {
    /// CPU the VM process has used since it started, as a share of the allocated vCPUs.
    /// Kairon reports a lifetime average, so this is not the load right now.
    pub usage_percent: Option<f64>,
    pub cores_allocated: u32,
    /// Same lifetime average, in cores.
    pub cores_used: Option<f64>,
}

/// Memory metrics
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MemoryMetrics {
    /// Share of its memory the guest uses. Null for Kairon Machines: nothing reports it.
    pub usage_percent: Option<f64>,
    /// Memory the host holds for the VM (cgroup `memory.current`: guest pages, hypervisor
    /// overhead and page cache), so it can exceed `total_bytes`. Not guest usage.
    pub host_bytes: Option<u64>,
    /// Memory the VM is configured with.
    pub total_bytes: u64,
}

impl MemoryMetrics {
    pub fn host_gb(&self) -> Option<f64> {
        self.host_bytes.map(|b| b as f64 / GIB)
    }

    pub fn total_gb(&self) -> f64 {
        self.total_bytes as f64 / GIB
    }
}

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

/// Disk metrics. Kairon reports cumulative byte counters only.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DiskMetrics {
    /// Bytes read since the VM started.
    pub read_bytes_total: Option<u64>,
    /// Bytes written since the VM started.
    pub write_bytes_total: Option<u64>,
    pub read_bytes_per_sec: Option<u64>,
    pub write_bytes_per_sec: Option<u64>,
    pub read_ops_per_sec: Option<u64>,
    pub write_ops_per_sec: Option<u64>,
    /// How full the guest's filesystems are.
    pub usage_percent: Option<f64>,
}

/// Network I/O metrics. Kairon reports none per Machine.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct NetworkMetrics {
    pub rx_bytes_per_sec: Option<u64>,
    pub tx_bytes_per_sec: Option<u64>,
    pub rx_packets_per_sec: Option<u64>,
    pub tx_packets_per_sec: Option<u64>,
}

/// Resource usage summary; a field is None when nothing measures it.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ResourceUsage {
    pub cpu_percent: Option<f64>,
    pub memory_percent: Option<f64>,
    pub disk_percent: Option<f64>,
    pub network_mb_per_sec: Option<f64>,
}

impl ResourceUsage {
    pub fn from_metrics(metrics: &VMMetrics) -> Self {
        let net = &metrics.network;
        Self {
            cpu_percent: metrics.cpu.usage_percent,
            memory_percent: metrics.memory.usage_percent,
            disk_percent: metrics.disk.usage_percent,
            network_mb_per_sec: net
                .rx_bytes_per_sec
                .zip(net.tx_bytes_per_sec)
                .map(|(rx, tx)| (rx + tx) as f64 / (1024.0 * 1024.0)),
        }
    }
}

/// `12.5%`, or `n/a` when there is no reading.
pub fn percent_or_na(value: Option<f64>) -> String {
    value.map_or_else(|| "n/a".to_string(), |v| format!("{v:.1}%"))
}

/// Bytes as GiB or MiB, or `n/a`.
pub fn bytes_or_na(value: Option<u64>) -> String {
    match value {
        None => "n/a".to_string(),
        Some(b) if b as f64 >= GIB => format!("{:.1} GiB", b as f64 / GIB),
        Some(b) => format!("{:.1} MiB", b as f64 / (1024.0 * 1024.0)),
    }
}

/// Metrics collector for VMs
pub struct MetricsCollector {
    namespace: String,
}

impl MetricsCollector {
    pub fn new(namespace: impl Into<String>) -> Self {
        Self {
            namespace: namespace.into(),
        }
    }

    /// Read what Kairon reports for a Machine. Fails when the Machine cannot be read; a Machine
    /// with no usage sample returns metrics whose readings are None, with `unavailable` set.
    pub async fn collect(&self, vm_name: &str) -> Result<VMMetrics> {
        let client = crate::kube::get_client()
            .await
            .with_context(|| format!("Failed to collect metrics for VM '{vm_name}'"))?;
        let api: Api<crate::kairon::Machine> = Api::namespaced(client, &self.namespace);
        let machine = api
            .get(vm_name)
            .await
            .with_context(|| format!("Failed to collect metrics for VM '{vm_name}'"))?;
        Ok(metrics_from_machine(&machine))
    }
}

/// Metrics from a Machine's `status.resourceUsage`, which kairon-node samples from FluxVM. The
/// status copy is only as fresh as the Machine's last status write; `kairon_machine_resource_usage`
/// in Prometheus carries the frequent samples.
pub fn metrics_from_machine(machine: &crate::kairon::Machine) -> VMMetrics {
    let cores = machine.vcpus();
    let mut metrics = VMMetrics::new();
    metrics.cpu.cores_allocated = cores;
    metrics.memory.total_bytes = machine.memory_bytes();

    if machine.phase() != "Running" {
        metrics.unavailable = Some(format!(
            "the Machine is not running (phase {})",
            machine.phase()
        ));
        return metrics;
    }
    let Some(usage) = machine.resource_usage().filter(|u| u.memory_bytes > 0) else {
        metrics.unavailable =
            Some("Kairon has not reported resource usage for this Machine yet".to_string());
        return metrics;
    };
    let cores_used = usage.cpu_percent / 100.0;
    metrics.cpu.cores_used = Some(cores_used);
    metrics.cpu.usage_percent =
        (cores > 0).then(|| (cores_used / f64::from(cores) * 100.0).min(100.0));
    metrics.memory.host_bytes = Some(usage.memory_bytes);
    metrics.disk.read_bytes_total = Some(usage.disk_read_bytes);
    metrics.disk.write_bytes_total = Some(usage.disk_write_bytes);
    metrics
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine(status: serde_json::Value) -> crate::kairon::Machine {
        serde_json::from_value(serde_json::json!({
            "apiVersion": "kairon.zyvor.dev/v1",
            "kind": "Machine",
            "metadata": {"name": "vm", "namespace": "ns"},
            "spec": {"resources": {"cpu": "2", "memory": "1Gi"}},
            "status": status,
        }))
        .expect("machine")
    }

    #[test]
    fn running_machine_reports_what_kairon_measures_and_nothing_else() {
        let m = metrics_from_machine(&machine(serde_json::json!({
            "phase": "Running",
            "resourceUsage": {"cpuPercent": 50.0, "memoryBytes": 1664u64 << 20, "diskReadBytes": 5, "diskWriteBytes": 7}
        })));
        assert_eq!(m.cpu.usage_percent, Some(25.0));
        assert_eq!(m.cpu.cores_used, Some(0.5));
        assert_eq!(m.memory.host_bytes, Some(1664 << 20));
        assert_eq!(m.memory.usage_percent, None);
        assert_eq!(m.disk.write_bytes_total, Some(7));
        assert_eq!(m.disk.write_bytes_per_sec, None);
        assert_eq!(m.network.rx_bytes_per_sec, None);
        assert_eq!(m.unavailable, None);
    }

    #[test]
    fn no_sample_is_not_zero_percent() {
        for status in [
            serde_json::json!({"phase": "Running"}),
            serde_json::json!({"phase": "Stopped", "resourceUsage": {"cpuPercent": 9.0, "memoryBytes": 10}}),
        ] {
            let m = metrics_from_machine(&machine(status));
            assert_eq!(m.cpu.usage_percent, None);
            assert_eq!(m.memory.host_bytes, None);
            assert!(m.unavailable.is_some());
            assert_eq!(m.cpu.cores_allocated, 2);
        }
    }

    #[test]
    fn missing_values_print_as_na() {
        assert_eq!(percent_or_na(None), "n/a");
        assert_eq!(percent_or_na(Some(12.345)), "12.3%");
        assert_eq!(bytes_or_na(None), "n/a");
        assert_eq!(bytes_or_na(Some(2 << 30)), "2.0 GiB");
    }

    #[tokio::test]
    async fn test_metrics_collector() {
        let collector = MetricsCollector::new("default");
        // Without a K8s cluster, collect should return an error
        let result = collector.collect("test-vm").await;
        assert!(result.is_err());
    }
}
