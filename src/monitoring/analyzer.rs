// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Performance Analyzer - Bottleneck detection and performance scoring

use super::AlertThresholds;
use super::metrics::{ResourceUsage, VMMetrics};
use serde::{Deserialize, Serialize};

/// Performance bottleneck type
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum BottleneckType {
    CPU,
    Memory,
    Disk,
    Network,
    None,
}

/// Performance bottleneck information
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Bottleneck {
    pub bottleneck_type: BottleneckType,
    pub severity: String,
    pub current_usage: f64,
    pub recommendation: String,
}

/// Performance report for a VM
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PerformanceReport {
    pub vm_name: String,
    /// Null unless CPU, memory and disk are all measured.
    pub performance_score: Option<u8>,
    pub current_metrics: VMMetrics,
    /// Null: Veyron keeps no usage history to average.
    pub average_usage: Option<ResourceUsage>,
    /// Null: Veyron keeps no usage history to take a peak from.
    pub peak_usage: Option<ResourceUsage>,
    pub bottlenecks: Vec<Bottleneck>,
    pub recommendations: Vec<String>,
    pub status: PerformanceStatus,
}

/// Performance status
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum PerformanceStatus {
    Excellent, // 90-100
    Good,      // 70-89
    Fair,      // 50-69
    Poor,      // 0-49
    Unknown,   // not enough measurements to score
}

impl PerformanceStatus {
    pub fn from_score(score: u8) -> Self {
        match score {
            90..=100 => PerformanceStatus::Excellent,
            70..=89 => PerformanceStatus::Good,
            50..=69 => PerformanceStatus::Fair,
            _ => PerformanceStatus::Poor,
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            PerformanceStatus::Excellent => "Excellent",
            PerformanceStatus::Good => "Good",
            PerformanceStatus::Fair => "Fair",
            PerformanceStatus::Poor => "Poor",
            PerformanceStatus::Unknown => "Not rated",
        }
    }
}

/// Performance analyzer
pub struct PerformanceAnalyzer {
    thresholds: AlertThresholds,
}

impl PerformanceAnalyzer {
    pub fn new(thresholds: AlertThresholds) -> Self {
        Self { thresholds }
    }

    pub fn with_default_thresholds() -> Self {
        Self {
            thresholds: AlertThresholds::default(),
        }
    }

    /// Analyze VM performance
    pub fn analyze(&self, vm_name: &str, metrics: &VMMetrics) -> PerformanceReport {
        let current_usage = ResourceUsage::from_metrics(metrics);
        let bottlenecks = self.detect_bottlenecks(&current_usage);
        let recommendations = self.generate_recommendations(&current_usage, &bottlenecks, metrics);
        let performance_score = self.calculate_performance_score(&current_usage);
        let status =
            performance_score.map_or(PerformanceStatus::Unknown, PerformanceStatus::from_score);

        PerformanceReport {
            vm_name: vm_name.to_string(),
            performance_score,
            current_metrics: metrics.clone(),
            average_usage: None,
            peak_usage: None,
            bottlenecks,
            recommendations,
            status,
        }
    }

    /// Detect performance bottlenecks
    fn detect_bottlenecks(&self, usage: &ResourceUsage) -> Vec<Bottleneck> {
        let mut bottlenecks = Vec::new();
        // A resource with no reading cannot be a bottleneck, nor be cleared of being one.
        let cpu = usage.cpu_percent.unwrap_or(f64::NAN);
        let memory = usage.memory_percent.unwrap_or(f64::NAN);
        let disk = usage.disk_percent.unwrap_or(f64::NAN);

        // Check CPU
        if cpu >= self.thresholds.cpu_critical {
            bottlenecks.push(Bottleneck {
                bottleneck_type: BottleneckType::CPU,
                severity: "Critical".to_string(),
                current_usage: cpu,
                recommendation: "Consider increasing CPU cores or optimize workload".to_string(),
            });
        } else if cpu >= self.thresholds.cpu_warning {
            bottlenecks.push(Bottleneck {
                bottleneck_type: BottleneckType::CPU,
                severity: "Warning".to_string(),
                current_usage: cpu,
                recommendation: "Monitor CPU usage, may need more cores soon".to_string(),
            });
        }

        // Check Memory
        if memory >= self.thresholds.memory_critical {
            bottlenecks.push(Bottleneck {
                bottleneck_type: BottleneckType::Memory,
                severity: "Critical".to_string(),
                current_usage: memory,
                recommendation: "Increase memory allocation immediately".to_string(),
            });
        } else if memory >= self.thresholds.memory_warning {
            bottlenecks.push(Bottleneck {
                bottleneck_type: BottleneckType::Memory,
                severity: "Warning".to_string(),
                current_usage: memory,
                recommendation: "Consider increasing memory allocation".to_string(),
            });
        }

        // Check Disk
        if disk >= self.thresholds.disk_critical {
            bottlenecks.push(Bottleneck {
                bottleneck_type: BottleneckType::Disk,
                severity: "Critical".to_string(),
                current_usage: disk,
                recommendation: "Expand disk space immediately or clean up data".to_string(),
            });
        } else if disk >= self.thresholds.disk_warning {
            bottlenecks.push(Bottleneck {
                bottleneck_type: BottleneckType::Disk,
                severity: "Warning".to_string(),
                current_usage: disk,
                recommendation: "Plan for disk expansion".to_string(),
            });
        }

        bottlenecks
    }

    /// Generate performance recommendations
    fn generate_recommendations(
        &self,
        usage: &ResourceUsage,
        bottlenecks: &[Bottleneck],
        metrics: &VMMetrics,
    ) -> Vec<String> {
        let mut recommendations: Vec<String> = bottlenecks
            .iter()
            .map(|b| {
                format!(
                    "{:?} {} ({:.1}%): {}",
                    b.bottleneck_type,
                    b.severity.to_lowercase(),
                    b.current_usage,
                    b.recommendation
                )
            })
            .collect();

        if let Some(reason) = &metrics.unavailable {
            recommendations.push(format!("No usage data: {reason}"));
            return recommendations;
        }
        let missing: Vec<&str> = [
            ("CPU", usage.cpu_percent),
            ("memory", usage.memory_percent),
            ("disk", usage.disk_percent),
        ]
        .iter()
        .filter(|(_, v)| v.is_none())
        .map(|(n, _)| *n)
        .collect();
        if !missing.is_empty() {
            recommendations.push(format!(
                "Not assessed: {} usage is not measured for this VM",
                missing.join(", ")
            ));
        } else if bottlenecks.is_empty() {
            recommendations.push("No bottlenecks detected".to_string());
        }

        recommendations
    }

    /// Performance score (0-100), only when CPU, memory and disk are all measured.
    fn calculate_performance_score(&self, usage: &ResourceUsage) -> Option<u8> {
        let cpu_score = Self::resource_score(usage.cpu_percent?, 60.0);
        let memory_score = Self::resource_score(usage.memory_percent?, 70.0);
        let disk_score = Self::resource_score(usage.disk_percent?, 75.0);

        // Weighted average: CPU 40%, Memory 35%, Disk 25%
        let total_score =
            (cpu_score as f64 * 0.4) + (memory_score as f64 * 0.35) + (disk_score as f64 * 0.25);

        Some(total_score.clamp(0.0, 100.0).round() as u8)
    }

    /// Calculate score for a single resource (0-100)
    fn resource_score(usage_percent: f64, optimal_percent: f64) -> u8 {
        if usage_percent < optimal_percent {
            // Below optimal: good score
            let ratio = usage_percent / optimal_percent;
            (80.0 + (ratio * 20.0)).clamp(0.0, 100.0).round() as u8
        } else if usage_percent < 85.0 {
            // Moderate usage
            let ratio = (85.0 - usage_percent) / (85.0 - optimal_percent);
            (60.0 + (ratio * 20.0)).clamp(0.0, 100.0).round() as u8
        } else if usage_percent < 95.0 {
            // High usage
            50
        } else {
            // Critical usage
            20
        }
    }

    /// Compare multiple VMs by performance
    pub fn compare(&self, reports: Vec<PerformanceReport>) -> Vec<PerformanceReport> {
        let mut comparison = reports;
        // Unscored VMs sort last, then by CPU so the busiest still come first.
        comparison.sort_by(|a, b| {
            b.performance_score.cmp(&a.performance_score).then_with(|| {
                b.current_metrics
                    .cpu
                    .usage_percent
                    .partial_cmp(&a.current_metrics.cpu.usage_percent)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
        });
        comparison
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitoring::metrics::{CPUMetrics, DiskMetrics, MemoryMetrics, VMMetrics};

    fn measured(cpu: Option<f64>, memory: Option<f64>, disk: Option<f64>) -> VMMetrics {
        VMMetrics {
            cpu: CPUMetrics {
                usage_percent: cpu,
                ..Default::default()
            },
            memory: MemoryMetrics {
                usage_percent: memory,
                ..Default::default()
            },
            disk: DiskMetrics {
                usage_percent: disk,
                ..Default::default()
            },
            ..VMMetrics::new()
        }
    }

    #[test]
    fn test_performance_status_from_score() {
        assert_eq!(
            PerformanceStatus::from_score(95),
            PerformanceStatus::Excellent
        );
        assert_eq!(PerformanceStatus::from_score(75), PerformanceStatus::Good);
        assert_eq!(PerformanceStatus::from_score(55), PerformanceStatus::Fair);
        assert_eq!(PerformanceStatus::from_score(30), PerformanceStatus::Poor);
    }

    #[test]
    fn test_bottleneck_detection() {
        let report = PerformanceAnalyzer::with_default_thresholds()
            .analyze("vm", &measured(Some(92.0), None, None));
        assert_eq!(report.bottlenecks.len(), 1);
        assert_eq!(report.bottlenecks[0].bottleneck_type, BottleneckType::CPU);
    }

    #[test]
    fn full_measurements_are_scored_without_invented_history() {
        let report = PerformanceAnalyzer::with_default_thresholds()
            .analyze("vm", &measured(Some(65.0), Some(70.0), Some(55.0)));
        assert!(report.performance_score.is_some_and(|s| s > 0));
        assert!(report.average_usage.is_none() && report.peak_usage.is_none());
        assert!(!report.recommendations.is_empty());
    }

    #[test]
    fn partial_measurements_are_not_scored() {
        let report = PerformanceAnalyzer::with_default_thresholds()
            .analyze("vm", &measured(Some(5.0), None, None));
        assert_eq!(report.performance_score, None);
        assert_eq!(report.status, PerformanceStatus::Unknown);
        assert!(report.recommendations[0].contains("memory, disk"));
    }

    #[test]
    fn test_resource_score() {
        assert!(PerformanceAnalyzer::resource_score(50.0, 60.0) > 80);
        assert!(PerformanceAnalyzer::resource_score(70.0, 60.0) > 60);
        assert!(PerformanceAnalyzer::resource_score(90.0, 60.0) < 60);
        assert!(PerformanceAnalyzer::resource_score(96.0, 60.0) < 30);
    }

    #[test]
    fn test_compare_vms() {
        let analyzer = PerformanceAnalyzer::with_default_thresholds();
        let reports = vec![
            analyzer.analyze("unscored", &measured(Some(99.0), None, None)),
            analyzer.analyze("scored", &measured(Some(10.0), Some(10.0), Some(10.0))),
        ];
        let comparison = analyzer.compare(reports);
        assert_eq!(comparison[0].vm_name, "scored");
        assert_eq!(comparison[1].vm_name, "unscored");
    }
}
