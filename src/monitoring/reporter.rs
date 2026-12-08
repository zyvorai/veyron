// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Monitoring Reporter - Report generation and formatting

use super::analyzer::PerformanceReport;
use super::metrics::{VMMetrics, bytes_or_na, percent_or_na};
use anyhow::Result;
use serde::{Deserialize, Serialize};

/// Report format
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ReportFormat {
    Table,
    Json,
    Yaml,
    Summary,
}

/// Monitoring reporter
pub struct MonitoringReporter;

impl MonitoringReporter {
    pub fn new() -> Self {
        Self
    }

    /// Format performance report
    pub fn format_performance_report(
        &self,
        report: &PerformanceReport,
        format: &ReportFormat,
    ) -> Result<String> {
        match format {
            ReportFormat::Table => Ok(self.format_table(report)),
            ReportFormat::Json => {
                let json = serde_json::to_string_pretty(report)?;
                Ok(json)
            }
            ReportFormat::Yaml => {
                let yaml = serde_yml::to_string(report)?;
                Ok(yaml)
            }
            ReportFormat::Summary => Ok(self.format_summary(report)),
        }
    }

    /// Format as table
    fn format_table(&self, report: &PerformanceReport) -> String {
        let mut output = String::new();

        output.push_str("╔═══════════════════════════════════════════════╗\n");
        output.push_str(&format!("║  Performance Report: {:<24}║\n", report.vm_name));
        output.push_str("╚═══════════════════════════════════════════════╝\n\n");

        match report.performance_score {
            Some(score) => output.push_str(&format!(
                "Performance Score: {score}/100 [{}]\n\n",
                report.status.as_str()
            )),
            None => output.push_str("Performance Score: n/a (not enough measurements)\n\n"),
        }

        output.push_str("Current Resource Usage:\n");
        output.push_str(&self.usage_block(&report.current_metrics, 30));
        output.push('\n');

        // Bottlenecks
        if !report.bottlenecks.is_empty() {
            output.push_str("Bottlenecks Detected:\n");
            for bottleneck in &report.bottlenecks {
                output.push_str(&format!(
                    "  ⚠ {:?}: {} ({:.1}%)\n",
                    bottleneck.bottleneck_type, bottleneck.severity, bottleneck.current_usage
                ));
            }
            output.push('\n');
        }

        // Recommendations
        if !report.recommendations.is_empty() {
            output.push_str("Recommendations:\n");
            for (i, rec) in report.recommendations.iter().enumerate() {
                output.push_str(&format!("  {}. {}\n", i + 1, rec));
            }
        }

        output
    }

    /// Format as summary
    fn format_summary(&self, report: &PerformanceReport) -> String {
        let m = &report.current_metrics;
        format!(
            "{}: Score {} [{}] - CPU: {}, Host memory: {}",
            report.vm_name,
            score_or_na(report.performance_score),
            report.status.as_str(),
            percent_or_na(m.cpu.usage_percent),
            bytes_or_na(m.memory.host_bytes)
        )
    }

    /// The measured readings, shared by the report and the live view.
    fn usage_block(&self, metrics: &VMMetrics, width: usize) -> String {
        let mut output = String::new();
        if let Some(reason) = &metrics.unavailable {
            output.push_str(&format!("  No usage data: {reason}\n"));
        }
        match metrics.cpu.usage_percent {
            Some(cpu) => output.push_str(&format!(
                "  CPU:          {cpu:>5.1}% {} average since start, of {} vCPU\n",
                self.create_bar(cpu, width),
                metrics.cpu.cores_allocated
            )),
            None => output.push_str("  CPU:          n/a\n"),
        }
        output.push_str(&format!(
            "  Host memory:  {} (VM size {:.1} GiB; guest usage is not measured)\n",
            bytes_or_na(metrics.memory.host_bytes),
            metrics.memory.total_gb()
        ));
        output.push_str(&format!(
            "  Disk I/O:     {} read, {} written since start\n",
            bytes_or_na(metrics.disk.read_bytes_total),
            bytes_or_na(metrics.disk.write_bytes_total)
        ));
        output.push_str("  Network I/O:  n/a (Kairon reports none per Machine)\n");
        output
    }

    /// Create ASCII progress bar
    fn create_bar(&self, percentage: f64, width: usize) -> String {
        let clamped = percentage.clamp(0.0, 100.0);
        let filled = ((clamped / 100.0) * width as f64) as usize;
        let empty = width - filled;

        let bar_char = "▓";

        let mut bar = String::new();
        bar.push('[');
        for _ in 0..filled {
            bar.push_str(bar_char);
        }
        for _ in 0..empty {
            bar.push('░');
        }
        bar.push(']');
        bar
    }

    /// Format comparison table
    pub fn format_comparison(&self, reports: &[PerformanceReport]) -> String {
        let mut output = String::new();

        output.push_str("╔════════════════════════════════════════════╗\n");
        output.push_str("║     VM Performance Comparison              ║\n");
        output.push_str("╚════════════════════════════════════════════╝\n\n");

        output.push_str(&format!(
            "{:<30} {:>8} {:>12} {:>8} {:>10}\n",
            "VM NAME", "CPU AVG", "HOST MEM", "SCORE", "STATUS"
        ));
        output.push_str(&"-".repeat(72));
        output.push('\n');

        for r in reports {
            output.push_str(&format!(
                "{:<30} {:>8} {:>12} {:>8} {:>10}\n",
                r.vm_name,
                percent_or_na(r.current_metrics.cpu.usage_percent),
                bytes_or_na(r.current_metrics.memory.host_bytes),
                score_or_na(r.performance_score),
                r.status.as_str()
            ));
        }

        output
    }

    /// Format metrics for live display
    pub fn format_live_metrics(&self, vm_name: &str, metrics: &VMMetrics) -> String {
        format!(
            "═══ Live Metrics: {vm_name} ═══\n\n{}\nRead at: {}\n",
            self.usage_block(metrics, 40),
            metrics.timestamp.format("%Y-%m-%d %H:%M:%S UTC")
        )
    }
}

fn score_or_na(score: Option<u8>) -> String {
    score.map_or_else(|| "n/a".to_string(), |s| format!("{s}/100"))
}

impl Default for MonitoringReporter {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitoring::analyzer::PerformanceAnalyzer;

    #[test]
    fn test_create_bar() {
        let reporter = MonitoringReporter::new();

        let bar = reporter.create_bar(50.0, 10);
        assert!(bar.contains('['));
        assert!(bar.contains(']'));
        assert!(bar.len() > 10);

        let bar_high = reporter.create_bar(95.0, 10);
        assert!(bar_high.contains('▓'));
    }

    fn unmeasured(name: &str) -> PerformanceReport {
        PerformanceAnalyzer::with_default_thresholds().analyze(name, &VMMetrics::new())
    }

    #[test]
    fn unmeasured_vm_prints_na_not_zero() {
        let reporter = MonitoringReporter::new();
        let summary = reporter.format_summary(&unmeasured("test-vm"));
        assert!(summary.contains("test-vm"));
        assert!(summary.contains("Score n/a"));
        assert!(!summary.contains('%'));
        let table = reporter.format_comparison(&[unmeasured("vm1")]);
        assert!(table.contains("vm1") && table.contains("n/a"));
    }

    #[test]
    fn test_format_live_metrics() {
        let output = MonitoringReporter::new().format_live_metrics("test-vm", &VMMetrics::new());
        assert!(output.contains("Live Metrics"));
        assert!(output.contains("CPU:          n/a"));
        assert!(output.contains("Host memory:  n/a"));
    }
}
