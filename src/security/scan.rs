// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Vulnerability Scanning - Scan VMs for security vulnerabilities

use super::{Severity, Vulnerability};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Vulnerability scan configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanConfig {
    pub vm_name: String,
    pub scan_type: ScanType,
    pub enabled_scanners: Vec<Scanner>,
    pub scan_depth: ScanDepth,
    pub include_os_packages: bool,
    pub include_containers: bool,
    pub include_config_files: bool,
}

impl ScanConfig {
    pub fn new(vm_name: impl Into<String>, scan_type: ScanType) -> Self {
        Self {
            vm_name: vm_name.into(),
            scan_type,
            enabled_scanners: vec![Scanner::OSPackages, Scanner::ConfigFiles],
            scan_depth: ScanDepth::Standard,
            include_os_packages: true,
            include_containers: false,
            include_config_files: true,
        }
    }

    pub fn with_depth(mut self, depth: ScanDepth) -> Self {
        self.scan_depth = depth;
        self
    }

    pub fn enable_containers(mut self) -> Self {
        self.include_containers = true;
        if !self.enabled_scanners.contains(&Scanner::Containers) {
            self.enabled_scanners.push(Scanner::Containers);
        }
        self
    }

    pub fn add_scanner(mut self, scanner: Scanner) -> Self {
        if !self.enabled_scanners.contains(&scanner) {
            self.enabled_scanners.push(scanner);
        }
        self
    }
}

/// Scan type
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum ScanType {
    Quick,      // Fast scan, essential vulnerabilities only
    Standard,   // Standard comprehensive scan
    Deep,       // Deep scan including all checks
    Compliance, // Compliance-focused scan
}

/// Scanner type
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum Scanner {
    OSPackages,  // OS package vulnerabilities (CVE scanning)
    Containers,  // Container image scanning
    ConfigFiles, // Configuration security issues
    Secrets,     // Exposed secrets detection
    Malware,     // Malware scanning
    Network,     // Network vulnerability scanning
}

/// Scan depth
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum ScanDepth {
    Quick,    // Surface-level scan
    Standard, // Standard depth
    Deep,     // Deep analysis
}

/// Scan result
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanResult {
    pub scan_id: String,
    pub vm_name: String,
    pub scan_type: ScanType,
    pub started_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
    pub status: ScanStatus,
    pub vulnerabilities: Vec<Vulnerability>,
    pub statistics: ScanStatistics,
    pub error_message: Option<String>,
}

impl ScanResult {
    pub fn new(
        scan_id: impl Into<String>,
        vm_name: impl Into<String>,
        scan_type: ScanType,
    ) -> Self {
        Self {
            scan_id: scan_id.into(),
            vm_name: vm_name.into(),
            scan_type,
            started_at: Utc::now(),
            completed_at: None,
            status: ScanStatus::Running,
            vulnerabilities: Vec::new(),
            statistics: ScanStatistics::default(),
            error_message: None,
        }
    }

    pub fn add_vulnerability(&mut self, vuln: Vulnerability) {
        match vuln.severity {
            Severity::Critical => self.statistics.critical += 1,
            Severity::High => self.statistics.high += 1,
            Severity::Medium => self.statistics.medium += 1,
            Severity::Low => self.statistics.low += 1,
            Severity::Info => self.statistics.info += 1,
        }
        self.statistics.total += 1;
        self.vulnerabilities.push(vuln);
    }

    pub fn complete(&mut self) {
        self.completed_at = Some(Utc::now());
        self.status = ScanStatus::Completed;
    }

    pub fn fail(&mut self, error: impl Into<String>) {
        self.completed_at = Some(Utc::now());
        self.status = ScanStatus::Failed;
        self.error_message = Some(error.into());
    }

    pub fn duration_secs(&self) -> i64 {
        match self.completed_at {
            Some(completed) => completed
                .signed_duration_since(self.started_at)
                .num_seconds(),
            None => Utc::now()
                .signed_duration_since(self.started_at)
                .num_seconds(),
        }
    }

    /// No scanner to run: nothing about the target is known.
    pub fn not_configured(&mut self, reason: impl Into<String>) {
        self.completed_at = Some(Utc::now());
        self.status = ScanStatus::NotConfigured;
        self.error_message = Some(reason.into());
    }

    pub fn is_complete(&self) -> bool {
        matches!(
            self.status,
            ScanStatus::Completed | ScanStatus::Failed | ScanStatus::NotConfigured
        )
    }

    /// Whether a scanner actually examined the target. Only then do zero findings mean anything.
    pub fn was_scanned(&self) -> bool {
        self.status == ScanStatus::Completed
    }
}

/// Scan status
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum ScanStatus {
    Pending,
    Running,
    Completed,
    Failed,
    NotConfigured,
}

impl std::fmt::Display for ScanStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ScanStatus::Pending => write!(f, "Pending"),
            ScanStatus::Running => write!(f, "Running"),
            ScanStatus::Completed => write!(f, "Completed"),
            ScanStatus::Failed => write!(f, "Failed"),
            ScanStatus::NotConfigured => write!(f, "Not configured"),
        }
    }
}

/// Scan statistics
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ScanStatistics {
    pub total: usize,
    pub critical: usize,
    pub high: usize,
    pub medium: usize,
    pub low: usize,
    pub info: usize,
    pub packages_scanned: usize,
    pub files_scanned: usize,
}

impl ScanStatistics {
    pub fn risk_score(&self) -> f64 {
        // Weighted risk score
        (self.critical as f64 * 10.0)
            + (self.high as f64 * 5.0)
            + (self.medium as f64 * 2.0)
            + (self.low as f64 * 0.5)
    }
}

/// How long one scanner request may take.
#[cfg(feature = "web")]
const REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// The scanner's base URL from `VEYRON_TRIVY_URL`, if set.
pub fn scanner_url() -> Option<String> {
    std::env::var("VEYRON_TRIVY_URL")
        .ok()
        .map(|u| u.trim().to_string())
        .filter(|u| !u.is_empty())
}

/// Why nothing is scanned when no scanner is set up.
pub const NOT_CONFIGURED: &str =
    "no vulnerability scanner is configured: VEYRON_TRIVY_URL is not set";

/// Vulnerability scanner
pub struct VulnerabilityScanner;

impl VulnerabilityScanner {
    /// Scan with the scanner named by `VEYRON_TRIVY_URL`.
    pub async fn scan(config: &ScanConfig) -> ScanResult {
        Self::scan_with(scanner_url().as_deref(), config).await
    }

    /// Scan with the scanner at `url`. Findings come only from the scanner: without one, or
    /// when it fails, the result is `NotConfigured` or `Failed` with the reason.
    pub async fn scan_with(url: Option<&str>, config: &ScanConfig) -> ScanResult {
        let scan_id = format!("scan-{}", Utc::now().format("%Y%m%d-%H%M%S"));
        let mut result = ScanResult::new(scan_id, &config.vm_name, config.scan_type.clone());
        let Some(url) = url else {
            result.not_configured(NOT_CONFIGURED);
            return result;
        };
        match Self::fetch(url, &config.vm_name).await {
            Ok(found) => {
                for vuln in found {
                    result.add_vulnerability(vuln);
                }
                result.complete();
            }
            Err(reason) => result.fail(reason),
        }
        result
    }

    #[cfg(not(feature = "web"))]
    async fn fetch(_base_url: &str, _vm_name: &str) -> Result<Vec<Vulnerability>, String> {
        Err("this build has no scanner support (the `web` feature is off)".to_string())
    }

    /// Errors never carry the URL, which may hold credentials.
    #[cfg(feature = "web")]
    async fn fetch(base_url: &str, vm_name: &str) -> Result<Vec<Vulnerability>, String> {
        let url = format!("{}/scan/{}", base_url.trim_end_matches('/'), vm_name);
        let describe = |e: reqwest::Error| {
            if e.is_timeout() {
                "the scanner did not answer in time".to_string()
            } else if e.is_connect() {
                "could not connect to the scanner".to_string()
            } else {
                format!("the scanner request failed: {}", e.without_url())
            }
        };
        let client = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(describe)?;
        let resp = client.get(&url).send().await.map_err(describe)?;
        if !resp.status().is_success() {
            return Err(format!(
                "the scanner answered HTTP {}",
                resp.status().as_u16()
            ));
        }
        let body: serde_json::Value = resp
            .json()
            .await
            .map_err(|_| "the scanner reply was not valid JSON".to_string())?;
        parse_reply(&body)
    }
}

/// A reply without a `vulnerabilities` list is an error, not a clean result.
#[cfg(feature = "web")]
fn parse_reply(body: &serde_json::Value) -> Result<Vec<Vulnerability>, String> {
    let vulns = body
        .get("vulnerabilities")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "the scanner reply has no `vulnerabilities` list".to_string())?;
    Ok(vulns
        .iter()
        .map(|v| {
            let text = |key: &str| v.get(key).and_then(|x| x.as_str());
            let severity = match text("Severity") {
                Some("CRITICAL") => Severity::Critical,
                Some("HIGH") => Severity::High,
                Some("LOW") => Severity::Low,
                _ => Severity::Medium,
            };
            let mut vuln = Vulnerability::new(
                text("VulnerabilityID").unwrap_or("CVE-?"),
                text("Title").unwrap_or("Trivy finding"),
                severity,
            )
            .with_description("Trivy scan result");
            vuln.fixed_version = text("FixedVersion").map(str::to_string);
            vuln
        })
        .collect())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn test_scan_config() {
        let config = ScanConfig::new("test-vm", ScanType::Standard)
            .with_depth(ScanDepth::Deep)
            .enable_containers();

        assert_eq!(config.scan_type, ScanType::Standard);
        assert_eq!(config.scan_depth, ScanDepth::Deep);
        assert!(config.include_containers);
    }

    #[test]
    fn test_scan_result() {
        let mut result = ScanResult::new("scan-001", "test-vm", ScanType::Standard);

        result.add_vulnerability(Vulnerability::new(
            "V1",
            "Critical vuln",
            Severity::Critical,
        ));
        result.add_vulnerability(Vulnerability::new("V2", "High vuln", Severity::High));

        assert_eq!(result.statistics.total, 2);
        assert_eq!(result.statistics.critical, 1);
        assert_eq!(result.statistics.high, 1);
    }

    #[test]
    fn test_scan_completion() {
        let mut result = ScanResult::new("scan-001", "test-vm", ScanType::Quick);
        assert!(!result.is_complete());

        result.complete();
        assert!(result.is_complete());
        assert_eq!(result.status, ScanStatus::Completed);
        assert!(result.completed_at.is_some());
    }

    #[test]
    fn test_scan_failure() {
        let mut result = ScanResult::new("scan-001", "test-vm", ScanType::Quick);

        result.fail("Network timeout");
        assert!(result.is_complete());
        assert_eq!(result.status, ScanStatus::Failed);
        assert_eq!(result.error_message, Some("Network timeout".to_string()));
    }

    #[test]
    fn test_risk_score() {
        let stats = ScanStatistics {
            critical: 1,
            high: 2,
            medium: 3,
            low: 4,
            ..Default::default()
        };

        let score = stats.risk_score();
        assert_eq!(score, 10.0 + 10.0 + 6.0 + 2.0); // 28.0
    }

    /// A scanner that answers every request with `status` and `body`.
    #[cfg(feature = "web")]
    pub(crate) async fn fake_scanner(status: u16, body: &'static str) -> String {
        let app = axum::Router::new().fallback(move || async move {
            (axum::http::StatusCode::from_u16(status).unwrap(), body)
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        url
    }

    #[tokio::test]
    async fn no_scanner_means_no_findings_and_a_reason() {
        let config = ScanConfig::new("test-vm", ScanType::Standard).enable_containers();
        let result = VulnerabilityScanner::scan_with(None, &config).await;
        assert_eq!(result.status, ScanStatus::NotConfigured);
        assert!(!result.was_scanned());
        assert!(result.vulnerabilities.is_empty());
        assert_eq!(result.statistics.packages_scanned, 0);
        assert_eq!(result.statistics.files_scanned, 0);
        assert_eq!(result.error_message.as_deref(), Some(NOT_CONFIGURED));
    }

    #[cfg(feature = "web")]
    #[tokio::test]
    async fn a_failing_scanner_is_a_failed_scan_not_a_clean_or_invented_one() {
        let config = ScanConfig::new("test-vm", ScanType::Standard);
        for (status, body, reason) in [
            (503, "", "HTTP 503"),
            (200, "<html>", "not valid JSON"),
            (
                200,
                r#"{"error":"db missing"}"#,
                "no `vulnerabilities` list",
            ),
        ] {
            let url = fake_scanner(status, body).await;
            let result = VulnerabilityScanner::scan_with(Some(&url), &config).await;
            assert_eq!(result.status, ScanStatus::Failed, "{status} {body}");
            assert!(result.vulnerabilities.is_empty());
            let got = result.error_message.unwrap();
            assert!(got.contains(reason), "{got}");
        }
    }

    #[cfg(feature = "web")]
    #[tokio::test]
    async fn findings_are_the_scanners_own() {
        let url = fake_scanner(
            200,
            r#"{"vulnerabilities":[{"VulnerabilityID":"CVE-1","Title":"t","Severity":"HIGH"}]}"#,
        )
        .await;
        let config = ScanConfig::new("test-vm", ScanType::Quick);
        let result = VulnerabilityScanner::scan_with(Some(&url), &config).await;
        assert!(result.was_scanned());
        assert_eq!((result.statistics.total, result.statistics.high), (1, 1));
        assert_eq!(result.vulnerabilities[0].id, "CVE-1");
    }

    #[test]
    fn test_scanner_addition() {
        let config = ScanConfig::new("test-vm", ScanType::Standard)
            .add_scanner(Scanner::Secrets)
            .add_scanner(Scanner::Malware);

        assert!(config.enabled_scanners.contains(&Scanner::Secrets));
        assert!(config.enabled_scanners.contains(&Scanner::Malware));
    }

    #[test]
    fn test_scan_status_display() {
        assert_eq!(ScanStatus::Pending.to_string(), "Pending");
        assert_eq!(ScanStatus::Running.to_string(), "Running");
        assert_eq!(ScanStatus::Completed.to_string(), "Completed");
    }
}
