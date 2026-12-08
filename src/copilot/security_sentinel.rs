// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use k8s_openapi::api::networking::v1::NetworkPolicy;
use kube::api::{Api, ListParams};

use super::{CopilotAction, CopilotResponse};
use crate::kube::KubeClient;
use crate::kube::vm_rdp;
use crate::kube::windows_rdp::veyron_rdp_service_name;
use crate::operator_crds::VeyronVM;
use crate::security::scan::{self, ScanConfig, ScanType, VulnerabilityScanner};

/// Per-VM security posture: exposure, policies, and operator drift.
pub async fn security_sentinel(
    client: &KubeClient,
    namespace: &str,
    name: &str,
) -> CopilotResponse {
    let mut r = CopilotResponse::new(
        "Veyron Security Sentinel",
        "security_sentinel",
        format!("Security view: {namespace}/{name}"),
    );

    let mut findings = 0u32;

    let k8s = client.client();
    let np_api: Api<NetworkPolicy> = Api::namespaced(k8s.clone(), namespace);
    let policies = np_api.list(&ListParams::default()).await;
    let policy_count = policies.as_ref().map(|l| l.items.len()).unwrap_or(0);
    r.evidence
        .push(format!("Namespace NetworkPolicies: {policy_count}"));
    if policy_count == 0 {
        findings += 1;
        r.evidence
            .push("No Kubernetes NetworkPolicies in namespace".into());
    }

    match vm_rdp::get_rdp_expose_service(k8s.clone(), namespace, name).await {
        Ok(Some(svc)) => {
            let np = vm_rdp::rdp_node_port_from_service(&svc);
            findings += 1;
            r.evidence.push(format!(
                "RDP exposed via NodePort Service `{}`{}",
                veyron_rdp_service_name(name),
                np.map(|p| format!(" on port {p}")).unwrap_or_default()
            ));
            r.recommendations.push(
                "Restrict RDP NodePort with firewall, VPN, or Gateway API — avoid public exposure."
                    .into(),
            );
        }
        Ok(None) => r.evidence.push("No RDP NodePort Service".into()),
        Err(e) => r.evidence.push(format!("RDP lookup: {e}")),
    }

    match client.get_vm_expose_service(namespace, name).await {
        Ok(Some(svc)) => {
            let st = svc
                .spec
                .as_ref()
                .and_then(|s| s.type_.as_deref())
                .unwrap_or("ClusterIP");
            if st == "NodePort" || st == "LoadBalancer" {
                findings += 1;
                r.evidence.push(format!(
                    "SSH expose Service is {st} — guest reachable from outside cluster"
                ));
            } else {
                r.evidence.push(format!("SSH expose Service — {st}"));
            }
        }
        Ok(None) => r.evidence.push("No SSH expose Service".into()),
        Err(e) => r.evidence.push(format!("SSH expose lookup: {e}")),
    }

    let vrvm_api: Api<VeyronVM> = Api::namespaced(k8s, namespace);
    match vrvm_api.get(name).await {
        Ok(vrvm) => {
            if vrvm.status.as_ref().is_some_and(|s| s.drift_detected) {
                findings += 1;
                let msg = vrvm
                    .status
                    .as_ref()
                    .and_then(|s| s.drift_message.clone())
                    .unwrap_or_else(|| "spec drift from template/profile".into());
                r.evidence.push(format!("Operator drift detected: {msg}"));
                r.recommendations
                    .push("Reconcile VeyronVM or update template/profile to clear drift.".into());
            } else {
                r.evidence
                    .push("VeyronVM operator: in sync (no drift)".into());
            }
        }
        Err(_) => r
            .evidence
            .push("Not operator-managed (no VeyronVM CR)".into()),
    }

    let allow_inet = client
        .get_vm(namespace, name)
        .await
        .ok()
        .and_then(|vm| {
            vm.metadata
                .labels
                .as_ref()
                .and_then(|l| l.get("veyron.io/allow-internet"))
                .map(|v| v == "true")
        })
        .unwrap_or(true);
    if allow_inet {
        r.evidence.push("Internet egress: allowed (default)".into());
    } else {
        r.evidence
            .push("Internet egress: restricted by label".into());
    }

    let url = scan::scanner_url();
    let scanned = append_trivy_evidence(&mut r, url.as_deref(), name, &mut findings).await;

    r.summary = if findings == 0 {
        format!("No high-risk exposure signals for {name}.")
    } else {
        format!("{findings} security signal(s) for {name} — review exposure and drift.")
    };
    if !scanned {
        r.summary.push_str(" CVEs were not scanned.");
    }

    if policy_count == 0 {
        r.recommendations.push(
            "Add default-deny NetworkPolicies with explicit egress for production VMs.".into(),
        );
    }
    if findings == 0 && r.recommendations.is_empty() {
        r.recommendations
            .push("Continue periodic snapshot and Velero backup checks.".into());
    }

    r.actions = vec![
        CopilotAction {
            label: "Security page".into(),
            action: "navigate".into(),
            page: Some("security".into()),
        },
        CopilotAction {
            label: "Network policies".into(),
            action: "navigate".into(),
            page: Some("network-policies".into()),
        },
        CopilotAction {
            label: "Open VM detail".into(),
            action: "open_vm".into(),
            page: Some(format!("{namespace}:{name}")),
        },
    ];
    r
}

/// Returns whether the VM's CVEs were actually scanned.
async fn append_trivy_evidence(
    r: &mut CopilotResponse,
    url: Option<&str>,
    vm_name: &str,
    findings: &mut u32,
) -> bool {
    match trivy_summary(url, vm_name).await {
        Ok((crit, high)) => {
            if crit + high > 0 {
                *findings += 1;
                r.evidence.push(format!(
                    "Trivy: {crit} critical + {high} high CVE(s) on {vm_name}"
                ));
                r.recommendations
                    .push("Patch guest OS packages or rebuild golden image.".into());
            } else {
                r.evidence
                    .push(format!("Trivy: no critical/high CVEs on {vm_name}"));
            }
            true
        }
        Err(why) => {
            r.evidence
                .push(format!("CVEs not scanned for {vm_name}: {why}"));
            false
        }
    }
}

/// Critical and high CVE counts, or why there are none to count.
async fn trivy_summary(url: Option<&str>, vm_name: &str) -> Result<(usize, usize), String> {
    let config = ScanConfig::new(vm_name, ScanType::Quick);
    let scan = VulnerabilityScanner::scan_with(url, &config).await;
    if !scan.was_scanned() {
        return Err(scan.error_message.unwrap_or_default());
    }
    Ok((scan.statistics.critical, scan.statistics.high))
}

/// CVE evidence for the first `FLEET_SAMPLE` of `names`. "No CVEs" is only said about VMs
/// that were scanned.
async fn append_fleet_trivy_evidence(r: &mut CopilotResponse, url: Option<&str>, names: &[&str]) {
    const FLEET_SAMPLE: usize = 15;
    if url.is_none() {
        r.evidence
            .push(format!("CVEs not scanned: {}", scan::NOT_CONFIGURED));
        return;
    }
    let sample = &names[..names.len().min(FLEET_SAMPLE)];
    let (mut scanned, mut affected) = (0usize, 0usize);
    let mut first_failure = None;
    for name in sample {
        match trivy_summary(url, name).await {
            Ok((crit, high)) => {
                scanned += 1;
                if crit + high > 0 {
                    affected += 1;
                    r.evidence
                        .push(format!("Trivy {name}: {crit} critical, {high} high CVE(s)"));
                }
            }
            Err(why) => {
                first_failure.get_or_insert(why);
            }
        }
    }
    if scanned > 0 && affected == 0 {
        r.evidence.push(format!(
            "Trivy: no critical/high CVEs in the {scanned} VM(s) scanned"
        ));
    }
    if scanned < names.len() {
        r.evidence.push(format!(
            "CVEs not scanned for {} of {} VM(s){}",
            names.len() - scanned,
            names.len(),
            first_failure
                .map(|why| format!(": {why}"))
                .unwrap_or_else(|| format!(" (only the first {FLEET_SAMPLE} are sampled)"))
        ));
    }
}

/// Fleet-wide security sweep for Copilot ask.
pub async fn security_sentinel_fleet(client: &KubeClient, scope: &str) -> CopilotResponse {
    let mut r = CopilotResponse::new(
        "Veyron Security Sentinel",
        "security_fleet",
        "Fleet security signals",
    );

    let vms = client.list_vms_for_scope(scope).await;
    let mut exposed_rdp = Vec::new();
    let mut drift = Vec::new();
    let k8s = client.client();

    for vm in &vms {
        let name = vm.metadata.name.as_deref().unwrap_or("");
        let ns = vm.metadata.namespace.as_deref().unwrap_or("default");
        if vm_rdp::get_rdp_expose_service(k8s.clone(), ns, name)
            .await
            .ok()
            .flatten()
            .is_some()
        {
            exposed_rdp.push(format!("{ns}/{name}"));
        }
        let vrvm_api: Api<VeyronVM> = Api::namespaced(k8s.clone(), ns);
        if let Ok(vrvm) = vrvm_api.get(name).await {
            if vrvm.status.as_ref().is_some_and(|s| s.drift_detected) {
                drift.push(format!("{ns}/{name}"));
            }
        }
    }

    r.evidence.push(format!("VMs evaluated: {}", vms.len()));
    for key in exposed_rdp.iter().take(8) {
        r.evidence.push(format!("RDP NodePort exposed: {key}"));
    }
    for key in drift.iter().take(8) {
        r.evidence.push(format!("Operator drift: {key}"));
    }

    let names: Vec<&str> = vms
        .iter()
        .map(|vm| vm.metadata.name.as_deref().unwrap_or(""))
        .collect();
    append_fleet_trivy_evidence(&mut r, scan::scanner_url().as_deref(), &names).await;

    let issues = exposed_rdp.len() + drift.len();
    r.summary = if issues == 0 {
        "No fleet-wide RDP exposure or operator drift detected in scope.".into()
    } else {
        format!("{issues} fleet security signal(s) in scope.")
    };

    if !exposed_rdp.is_empty() {
        r.recommendations
            .push("Audit RDP NodePort Services — use VPN or bastion access.".into());
    }
    if !drift.is_empty() {
        r.recommendations
            .push("Resolve VeyronVM drift before production changes.".into());
    }

    r.actions.push(CopilotAction {
        label: "Open Security".into(),
        action: "navigate".into(),
        page: Some("security".into()),
    });
    r
}

#[cfg(all(test, feature = "web"))]
mod tests {
    use super::*;
    use crate::security::scan::tests::fake_scanner;

    #[tokio::test]
    async fn a_fleet_the_scanner_could_not_scan_is_not_reported_clean() {
        let url = fake_scanner(503, "").await;
        let mut r = CopilotResponse::new("t", "t", "t");
        append_fleet_trivy_evidence(&mut r, Some(&url), &["a", "b"]).await;
        let text = r.evidence.join("\n");
        assert!(!text.contains("no critical/high CVEs"), "{text}");
        assert!(text.contains("not scanned for 2 of 2"), "{text}");
        assert!(text.contains("HTTP 503"), "{text}");
    }
}
