// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use k8s_openapi::api::networking::v1::NetworkPolicy;
use k8s_openapi::api::rbac::v1::RoleBinding;
use kube::api::{Api, ListParams};

use super::{CopilotAction, CopilotResponse};
use crate::api::handlers::compliance::{
    CIS_CONTROLS_KAIRON, kairon_controls, remediation, score_framework,
};
use crate::kube::KubeClient;

/// Fleet compliance posture: the same Machine controls and score as the Compliance page's
/// CIS Benchmark.
pub async fn compliance_advisor(client: &KubeClient, scope: &str) -> CopilotResponse {
    let mut r = CopilotResponse::new(
        "Veyron Compliance Advisor",
        "compliance_advisor",
        "Compliance posture in workspace",
    );

    let k8s = client.client();
    let machines = match crate::api::vm_backend::list_machines(client, scope).await {
        Ok(m) => m,
        Err(e) => {
            r.summary = format!("Machines could not be listed, so nothing was evaluated: {e}");
            return r;
        }
    };
    if machines.is_empty() {
        r.summary = "No VMs in scope — add workloads to evaluate compliance controls.".into();
        return r;
    }

    let all = ListParams::default();
    let np_api: Api<NetworkPolicy> = if scope == "all" {
        Api::all(k8s.clone())
    } else {
        Api::namespaced(k8s.clone(), scope)
    };
    let rb_api: Api<RoleBinding> = if scope == "all" {
        Api::all(k8s.clone())
    } else {
        Api::namespaced(k8s.clone(), scope)
    };
    let mut warnings = Vec::new();
    let np_present = match np_api.list(&all).await {
        Ok(l) => !l.items.is_empty(),
        Err(e) => {
            warnings.push(format!("NetworkPolicies could not be listed: {e}"));
            false
        }
    };
    let rbac_present = match rb_api.list(&all).await {
        Ok(l) => !l.items.is_empty(),
        Err(e) => {
            warnings.push(format!("RoleBindings could not be listed: {e}"));
            false
        }
    };

    let controls = kairon_controls(&machines, np_present, rbac_present);
    let status = score_framework(
        "CIS Benchmark",
        CIS_CONTROLS_KAIRON,
        &controls,
        &chrono::Utc::now().to_rfc3339(),
        &warnings,
    );

    r.evidence
        .push(format!("VMs evaluated: {}", machines.len()));
    r.evidence.extend(warnings);
    let mut gaps = 0usize;
    for c in status.controls.iter().filter(|c| c.applicable) {
        r.evidence
            .push(format!("{}: {}/{}", c.title, c.passing, c.total));
        if !c.failing_subjects.is_empty() {
            gaps += 1;
            if let Some(fix) = remediation(&c.id) {
                r.recommendations.push(fix.to_string());
            } else if c.id == "network-policies" {
                r.recommendations.push(
                    "Add namespace NetworkPolicies or Cilium policies for east-west isolation."
                        .into(),
                );
            }
        }
    }

    let score = status.score;
    r.health_score = Some(score);
    r.summary = if gaps == 0 {
        format!("Compliance score {score}/100 — every applicable control passes.")
    } else {
        format!("Compliance score {score}/100 — {gaps} control gap(s) in scope.")
    };

    r.actions = vec![
        CopilotAction {
            label: "Open Compliance".into(),
            action: "navigate".into(),
            page: Some("compliance".into()),
        },
        CopilotAction {
            label: "Open Policies".into(),
            action: "navigate".into(),
            page: Some("policies".into()),
        },
    ];
    r
}
