// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

#[cfg(feature = "web")]
use axum::{
    Json, Router,
    extract::{Query, State},
    http::StatusCode,
    routing::get,
};
use serde::{Deserialize, Serialize};

#[cfg(feature = "web")]
use crate::api::http_server::web::SharedState;

use super::compliance;
use super::feature_context::VmrogueFeatureContext;
#[cfg(feature = "web")]
use super::namespace_scope::{self, DashboardNamespaceQuery};

/// Security posture
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecurityPosture {
    pub veyron_context: VmrogueFeatureContext,
    /// `None` when there is nothing to score: no Machines, or a configured scan that did not
    /// cover all of them.
    pub overall_score: Option<u8>,
    /// `Unknown` whenever there is no score.
    pub risk_level: String,
    /// What the score covers: `configuration`, `configuration_and_vulnerabilities` or
    /// `not_assessed`.
    pub score_scope: String,
    pub vulnerability_scan: VulnerabilityScanReport,
    pub total_findings: u32,
    pub critical_findings: u32,
    pub high_findings: u32,
    pub medium_findings: u32,
    pub low_findings: u32,
}

/// Security finding
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecurityFinding {
    pub id: String,
    pub severity: String,
    pub category: String,
    pub title: String,
    pub description: String,
    pub resource: String,
    pub recommendation: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecurityFindingsResponse {
    pub veyron_context: VmrogueFeatureContext,
    pub vulnerability_scan: VulnerabilityScanReport,
    pub findings: Vec<SecurityFinding>,
}

/// What the vulnerability scanner covered. Without `completed`, an absence of CVE findings
/// says nothing about the Machines.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VulnerabilityScanReport {
    /// `not_configured`, `completed`, `partial`, `unavailable` or `no_targets`.
    pub status: String,
    /// Why not every Machine was scanned.
    pub reason: Option<String>,
    pub machines_total: u32,
    pub machines_scanned: u32,
}

impl VulnerabilityScanReport {
    fn new(configured: bool, total: usize, failures: &[String]) -> Self {
        let scanned = if configured {
            total - failures.len()
        } else {
            0
        };
        let (status, reason) = if !configured {
            (
                "not_configured",
                Some(crate::security::scan::NOT_CONFIGURED.to_string()),
            )
        } else if total == 0 {
            ("no_targets", None)
        } else if failures.is_empty() {
            ("completed", None)
        } else {
            let status = if scanned == 0 {
                "unavailable"
            } else {
                "partial"
            };
            (status, failures.first().cloned())
        };
        Self {
            status: status.to_string(),
            reason,
            machines_total: total as u32,
            machines_scanned: scanned as u32,
        }
    }
}

/// Longest a request waits for the scanner, kept below the API's request timeout so the
/// reason reaches the caller.
#[cfg(feature = "web")]
const SCAN_DEADLINE: std::time::Duration = std::time::Duration::from_secs(20);

/// Configuration findings plus whatever the scanner at `url` reports for each Machine.
#[cfg(feature = "web")]
async fn assess(
    url: Option<&str>,
    machines: &[crate::kairon::Machine],
) -> (Vec<SecurityFinding>, VulnerabilityScanReport) {
    use crate::security::scan::{ScanConfig, ScanType, VulnerabilityScanner};
    use futures_util::StreamExt;

    let mut findings = config_findings(machines);
    let Some(url) = url else {
        return (
            findings,
            VulnerabilityScanReport::new(false, machines.len(), &[]),
        );
    };

    let deadline = tokio::time::Instant::now() + SCAN_DEADLINE;
    let targets: Vec<(String, String)> = machines
        .iter()
        .map(|m| (m.namespace().to_string(), m.name().to_string()))
        .collect();
    let scans: Vec<_> = futures_util::stream::iter(targets)
        .map(|(ns, name)| async move {
            let config = ScanConfig::new(&name, ScanType::Quick);
            let scan = tokio::time::timeout_at(
                deadline,
                VulnerabilityScanner::scan_with(Some(url), &config),
            )
            .await;
            (format!("{ns}/{name}"), scan)
        })
        .buffered(8)
        .collect()
        .await;

    let mut failures = Vec::new();
    for (resource, scan) in scans {
        let scan = match scan {
            Ok(scan) if scan.was_scanned() => scan,
            Ok(scan) => {
                let why = scan.error_message.unwrap_or_default();
                failures.push(format!("{resource}: {why}"));
                continue;
            }
            Err(_) => {
                failures.push(format!("{resource}: the scan did not finish in time"));
                continue;
            }
        };
        for vuln in scan.vulnerabilities {
            findings.push(SecurityFinding {
                id: format!("SEC-{:04}", findings.len() + 1),
                severity: vuln.severity.to_string(),
                category: "Vulnerability".to_string(),
                title: vuln.title,
                description: format!("{}: {}", vuln.id, vuln.description),
                resource: resource.clone(),
                recommendation: vuln
                    .fixed_version
                    .map(|v| format!("Upgrade to fixed version: {v}"))
                    .unwrap_or_else(|| {
                        "Apply vendor patches or rebuild the golden image".to_string()
                    }),
            });
        }
    }
    let report = VulnerabilityScanReport::new(true, machines.len(), &failures);
    (findings, report)
}

#[cfg(feature = "web")]
fn context_for(report: &VulnerabilityScanReport) -> VmrogueFeatureContext {
    if report.machines_scanned > 0 {
        VmrogueFeatureContext::security_trivy()
    } else {
        VmrogueFeatureContext::security_config()
    }
}

#[cfg(feature = "web")]
pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/security/posture", get(get_security_posture))
        .route("/security/findings", get(list_security_findings))
        .with_state(state)
}

/// Configuration findings: one per Machine failing a per-Machine compliance control, with
/// the same rules and severities as the Compliance page.
pub fn config_findings(machines: &[crate::kairon::Machine]) -> Vec<SecurityFinding> {
    // The cluster-wide flags only affect controls that are not per-Machine.
    let mut findings = Vec::new();
    for control in compliance::kairon_controls(machines, true, true) {
        if !compliance::MACHINE_CONTROL_IDS.contains(&control.id.as_str()) {
            continue;
        }
        let (title, category) = match control.id.as_str() {
            "resource-limits" => ("No resource limits set", "Resource"),
            "tpm-device" => ("No vTPM device", "Configuration"),
            "secure-boot" => ("Secure Boot not enabled", "Configuration"),
            "egress-policy" => ("Outbound network access is open", "Network"),
            "anti-spoof" => ("Anti-spoofing is off", "Network"),
            _ => (control.title.as_str(), "Configuration"),
        };
        for subject in &control.failing_subjects {
            findings.push(SecurityFinding {
                id: format!("SEC-{:04}", findings.len() + 1),
                severity: title_case(&control.severity),
                category: category.to_string(),
                title: title.to_string(),
                description: format!(
                    "Machine '{subject}' fails the compliance control \"{}\"",
                    control.title
                ),
                resource: subject.clone(),
                recommendation: compliance::remediation(&control.id)
                    .unwrap_or_default()
                    .to_string(),
            });
        }
    }
    findings
}

fn title_case(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_ascii_uppercase().to_string() + c.as_str())
        .unwrap_or_default()
}

/// Counts and score of `findings`, so the posture always agrees with the findings list. No
/// score is given for what was not looked at.
pub fn posture_from(
    findings: &[SecurityFinding],
    scan: VulnerabilityScanReport,
) -> SecurityPosture {
    let count = |sev: &str| findings.iter().filter(|f| f.severity == sev).count() as u32;
    let (critical, high, medium, low) = (
        count("Critical"),
        count("High"),
        count("Medium"),
        count("Low"),
    );
    let deductions = critical * 20 + high * 10 + medium * 5 + low * 2;
    let score = 100u8.saturating_sub(deductions.min(100) as u8);
    let scope = match scan.status.as_str() {
        _ if scan.machines_total == 0 => "not_assessed",
        "not_configured" => "configuration",
        "completed" => "configuration_and_vulnerabilities",
        _ => "not_assessed",
    };
    let score = (scope != "not_assessed").then_some(score);
    let risk_level = match score {
        None => "Unknown",
        Some(90..) => "Low",
        Some(70..=89) => "Medium",
        Some(50..=69) => "High",
        Some(_) => "Critical",
    }
    .to_string();
    SecurityPosture {
        veyron_context: VmrogueFeatureContext::security_config(),
        overall_score: score,
        risk_level,
        score_scope: scope.to_string(),
        vulnerability_scan: scan,
        total_findings: critical + high + medium + low,
        critical_findings: critical,
        high_findings: high,
        medium_findings: medium,
        low_findings: low,
    }
}

/// A failed list is an error, not an empty (and therefore perfect) fleet.
#[cfg(feature = "web")]
async fn machines_in_scope(
    state: &SharedState,
    q: DashboardNamespaceQuery,
) -> Result<Vec<crate::kairon::Machine>, (StatusCode, String)> {
    let (kube_client, default_ns) = {
        let s = state.read().await;
        (s.kube_client.clone(), s.namespace.clone())
    };
    let scope = namespace_scope::resolve_opt(q.namespace, &default_ns);
    crate::api::vm_backend::list_machines(&kube_client, &scope)
        .await
        .map_err(|e| {
            (
                StatusCode::BAD_GATEWAY,
                format!("Machines could not be listed: {e}"),
            )
        })
}

#[cfg(feature = "web")]
async fn get_security_posture(
    State(state): State<SharedState>,
    Query(q): Query<DashboardNamespaceQuery>,
) -> Result<Json<SecurityPosture>, (StatusCode, String)> {
    let machines = machines_in_scope(&state, q).await?;
    let url = crate::security::scan::scanner_url();
    let (findings, scan) = assess(url.as_deref(), &machines).await;
    let context = context_for(&scan);
    let mut posture = posture_from(&findings, scan);
    posture.veyron_context = context;
    Ok(Json(posture))
}

#[cfg(feature = "web")]
async fn list_security_findings(
    State(state): State<SharedState>,
    Query(q): Query<DashboardNamespaceQuery>,
) -> Result<Json<SecurityFindingsResponse>, (StatusCode, String)> {
    let machines = machines_in_scope(&state, q).await?;
    let url = crate::security::scan::scanner_url();
    let (findings, vulnerability_scan) = assess(url.as_deref(), &machines).await;
    Ok(Json(SecurityFindingsResponse {
        veyron_context: context_for(&vulnerability_scan),
        vulnerability_scan,
        findings,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kairon::{Machine, MachineResources, MachineSpec, SecuritySpec};

    fn machine(name: &str, security: Option<SecuritySpec>) -> Machine {
        let mut m = Machine::new(
            name,
            MachineSpec {
                resources: MachineResources {
                    cpu: "2".into(),
                    memory: "4Gi".into(),
                    ..Default::default()
                },
                security,
                ..Default::default()
            },
        );
        m.metadata.namespace = Some("default".into());
        m
    }

    #[test]
    fn findings_agree_with_compliance_and_skip_what_a_machine_cannot_have() {
        let machines = [machine("a", None), machine("b", None)];
        let f = config_findings(&machines);
        let titles: Vec<&str> = f.iter().map(|f| f.title.as_str()).collect();
        // Both have CPU and memory set, and there is no per-VM RNG setting.
        assert!(!titles.iter().any(|t| t.contains("resource limits")));
        assert!(!titles.iter().any(|t| t.contains("RNG")));
        assert_eq!(
            titles,
            [
                "No vTPM device",
                "No vTPM device",
                "Secure Boot not enabled",
                "Secure Boot not enabled",
            ]
        );
        assert!(f.iter().all(|f| f.severity == "Medium"));
        assert!(
            f.iter()
                .all(|f| f.recommendation.contains("spec.security."))
        );
        assert_eq!(f[0].resource, "default/a");

        let controls = compliance::kairon_controls(&machines, true, true);
        let failing: usize = controls.iter().map(|c| c.failing_subjects.len()).sum();
        assert_eq!(f.len(), failing);

        let p = posture_from(&f, unconfigured(2));
        assert_eq!((p.total_findings, p.medium_findings), (4, 4));
        assert_eq!(
            (p.overall_score, p.risk_level.as_str()),
            (Some(80), "Medium")
        );
        assert_eq!(p.score_scope, "configuration");
        assert_eq!(p.vulnerability_scan.status, "not_configured");
    }

    #[test]
    fn a_hardened_machine_has_no_findings() {
        let secure = SecuritySpec {
            secure_boot: true,
            tpm: true,
        };
        let f = config_findings(&[machine("a", Some(secure))]);
        assert!(f.is_empty(), "{f:?}");
        assert_eq!(posture_from(&f, unconfigured(1)).overall_score, Some(100));
    }

    fn unconfigured(total: usize) -> VulnerabilityScanReport {
        VulnerabilityScanReport::new(false, total, &[])
    }

    #[test]
    fn nothing_to_look_at_is_not_a_perfect_score() {
        let p = posture_from(&[], unconfigured(0));
        assert_eq!((p.overall_score, p.risk_level.as_str()), (None, "Unknown"));
        assert_eq!(p.score_scope, "not_assessed");
    }

    #[cfg(feature = "web")]
    #[tokio::test]
    async fn a_scanner_that_fails_leaves_the_fleet_unscored_and_adds_no_findings() {
        use crate::security::scan::tests::fake_scanner;
        let secure = SecuritySpec {
            secure_boot: true,
            tpm: true,
        };
        let machines = [machine("a", Some(secure))];
        let url = fake_scanner(500, "").await;
        let (findings, scan) = assess(Some(&url), &machines).await;
        assert!(findings.is_empty(), "{findings:?}");
        assert_eq!(
            (scan.status.as_str(), scan.machines_scanned),
            ("unavailable", 0)
        );
        assert!(
            scan.reason
                .as_deref()
                .unwrap()
                .contains("default/a: the scanner answered HTTP 500")
        );
        let p = posture_from(&findings, scan);
        assert_eq!((p.overall_score, p.risk_level.as_str()), (None, "Unknown"));
    }

    #[cfg(feature = "web")]
    #[tokio::test]
    async fn scanner_findings_count_towards_the_score() {
        use crate::security::scan::tests::fake_scanner;
        let url = fake_scanner(
            200,
            r#"{"vulnerabilities":[{"VulnerabilityID":"CVE-1","Title":"t","Severity":"CRITICAL"}]}"#,
        )
        .await;
        let secure = SecuritySpec {
            secure_boot: true,
            tpm: true,
        };
        let (findings, scan) = assess(Some(&url), &[machine("a", Some(secure))]).await;
        assert_eq!(
            (scan.status.as_str(), scan.machines_scanned),
            ("completed", 1)
        );
        assert_eq!(findings[0].resource, "default/a");
        let p = posture_from(&findings, scan);
        assert_eq!((p.overall_score, p.critical_findings), (Some(80), 1));
        assert_eq!(p.score_scope, "configuration_and_vulnerabilities");
    }

    #[test]
    fn one_unscanned_machine_makes_the_scan_partial_and_unscored() {
        let scan = VulnerabilityScanReport::new(true, 2, &["default/b: x".to_string()]);
        assert_eq!(
            (scan.status.as_str(), scan.machines_scanned),
            ("partial", 1)
        );
        assert_eq!(posture_from(&[], scan).overall_score, None);
    }

    #[test]
    fn every_machine_control_has_a_remediation() {
        for id in compliance::MACHINE_CONTROL_IDS {
            assert!(compliance::remediation(id).is_some(), "{id}");
        }
    }
}

/// Through the routes, against a fake API server, so it holds the handlers themselves to the rules.
#[cfg(all(test, feature = "web"))]
mod route_tests {
    use super::*;
    use crate::api::http_server::web::WebState;
    use axum::body::Body;
    use serde_json::{Value, json};
    use tower::ServiceExt;

    async fn get_json(uri: &str, status: u16, reply: Value) -> (u16, Value) {
        let svc = tower::service_fn(move |_: axum::http::Request<kube::client::Body>| {
            let body = serde_json::to_vec(&reply).unwrap();
            async move {
                Ok::<_, std::convert::Infallible>(
                    axum::http::Response::builder()
                        .status(status)
                        .body(kube::client::Body::from(body))
                        .unwrap(),
                )
            }
        });
        let mut st = WebState::for_router_test();
        st.kube_client = crate::kube::KubeClient::from_client(kube::Client::new(svc, "default"));
        let app = router(std::sync::Arc::new(tokio::sync::RwLock::new(st)));
        let req = axum::http::Request::builder()
            .uri(uri)
            .body(Body::empty())
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        let code = resp.status().as_u16();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap();
        (code, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    fn two_machines() -> Value {
        let m = |name: &str| {
            json!({
                "apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "Machine",
                "metadata": {"name": name, "namespace": "default"},
                "spec": {"image": {}, "resources": {"cpu": "2", "memory": "4Gi"}}
            })
        };
        json!({
            "apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "MachineList",
            "metadata": {}, "items": [m("a"), m("b")]
        })
    }

    #[tokio::test]
    async fn findings_route_reports_only_what_a_machine_can_fix() {
        let (code, v) = get_json("/security/findings?namespace=all", 200, two_machines()).await;
        assert_eq!(code, 200);
        let findings = v["findings"].as_array().unwrap();
        assert_eq!(findings.len(), 4, "{v}");
        for f in findings {
            let title = f["title"].as_str().unwrap();
            assert!(
                title.contains("TPM") || title.contains("Secure Boot"),
                "{f}"
            );
            assert!(f.get("detected_at").is_none(), "{f}");
        }
        let (_, p) = get_json("/security/posture?namespace=all", 200, two_machines()).await;
        assert_eq!(p["total_findings"], 4, "{p}");
        assert_eq!(p["overall_score"], 80, "{p}");
        // The test environment has no scanner, and both routes must say so.
        for body in [&v, &p] {
            assert_eq!(body["vulnerability_scan"]["status"], "not_configured");
            let reason = body["vulnerability_scan"]["reason"].as_str().unwrap();
            assert!(reason.contains("VEYRON_TRIVY_URL is not set"), "{body}");
        }
    }

    #[tokio::test]
    async fn an_unlistable_cluster_is_not_a_perfect_score() {
        let denied = json!({
            "kind": "Status", "apiVersion": "v1", "status": "Failure",
            "reason": "Forbidden", "message": "forbidden", "code": 403
        });
        let (code, _) = get_json("/security/posture", 403, denied).await;
        assert_eq!(code, 502);
    }
}
