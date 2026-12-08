// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use super::{CopilotAction, CopilotResponse};
use crate::kube::KubeClient;

/// Fleet performance hotspots from live metrics (Prometheus when configured).
pub async fn performance_advisor(client: &KubeClient, scope: &str) -> CopilotResponse {
    let mut r = CopilotResponse::new(
        "Veyron Performance Advisor",
        "performance_advisor",
        "Performance hotspots in workspace",
    );

    let vms = client.list_vms_for_scope(scope).await;
    let running: Vec<_> = vms
        .iter()
        .filter(|vm| {
            vm.status
                .as_ref()
                .and_then(|s| s.printable_status.as_deref())
                == Some("Running")
        })
        .collect();

    if running.is_empty() {
        r.summary =
            "No running VMs in scope — start workloads to collect performance signals.".into();
        return r;
    }

    r.evidence.push(format!("Running VMs: {}", running.len()));
    r.evidence.push(
        "Data source: Kairon resource usage. CPU is the average since each VM started; guest memory use is not measured."
            .into(),
    );

    let mut hot = Vec::new();
    let mut measured = 0usize;
    for vm in running.iter().take(12) {
        let name = vm.metadata.name.as_deref().unwrap_or("?");
        let ns = vm.metadata.namespace.as_deref().unwrap_or("default");
        let collector = crate::monitoring::metrics::MetricsCollector::new(ns.to_string());
        let Ok(m) = collector.collect(name).await else {
            continue;
        };
        let Some(cpu) = m.cpu.usage_percent else {
            continue;
        };
        measured += 1;
        let host = crate::monitoring::metrics::bytes_or_na(m.memory.host_bytes);
        let row = format!("{ns}/{name}: CPU average {cpu:.0}%, host memory {host}");
        if cpu >= 80.0 {
            hot.push(row);
        } else {
            r.evidence.push(row);
        }
    }

    for row in hot.iter().take(8) {
        r.evidence.push(format!("Hot: {row}"));
    }

    r.summary = summarize(running.len(), measured, hot.len());

    if !hot.is_empty() {
        r.recommendations
            .push("Right-size CPU or migrate busy VMs before they throttle.".into());
    }

    r.actions = vec![
        CopilotAction {
            label: "Open Performance".into(),
            action: "navigate".into(),
            page: Some("performance".into()),
        },
        CopilotAction {
            label: "Open Monitoring".into(),
            action: "navigate".into(),
            page: Some("monitoring".into()),
        },
    ];
    r
}

fn summarize(running: usize, measured: usize, hot: usize) -> String {
    if measured == 0 {
        format!("{running} running VM(s), but no CPU usage is reported for any of them.")
    } else if hot == 0 {
        format!(
            "{measured} of {running} running VM(s) report usage; none averages 80% CPU or more. Memory pressure is not measured."
        )
    } else {
        format!("{hot} VM(s) have averaged 80% CPU or more since they started.")
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn no_readings_is_not_reported_as_healthy() {
        assert!(super::summarize(3, 0, 0).contains("no CPU usage"));
    }
}
