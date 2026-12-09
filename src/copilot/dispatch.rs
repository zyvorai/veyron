// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use super::fixit::explain_error_message;
use super::{
    CopilotAction, CopilotAskRequest, CopilotIntent, CopilotResponse, alert_advisor,
    backup_advisor, cilium_advisor, compliance_advisor, cost_advisor, cost_advisor_vm,
    drift_advisor, forecast_advisor, gitops_advisor, guest_filesystem_report, guest_inspector,
    integrations_advisor, migration_advisor, network_lens, node_advisor, observability_advisor,
    performance_advisor, scheduling_explainer, scheduling_fleet_advisor, security_sentinel,
    security_sentinel_fleet, slo_advisor, storage_doctor, vm_doctor, yaml_build,
};
use crate::kube::KubeClient;

/// The VM a question is about: the page's own context if it names one, else the first word of
/// the question that is the name of a VM in `scope`. A word that is not a VM (such as "did")
/// is never taken for one.
pub async fn resolve_vm_target(
    client: &KubeClient,
    req: &CopilotAskRequest,
    scope: &str,
    query: &str,
) -> Option<(String, String)> {
    if let (Some(ns), Some(name)) = (req.namespace.as_deref(), req.vm_name.as_deref()) {
        return Some((ns.to_string(), name.to_string()));
    }
    let vms: Vec<(String, String)> = client
        .list_vms_for_scope(scope)
        .await
        .iter()
        .map(|vm| {
            (
                vm.metadata
                    .namespace
                    .clone()
                    .unwrap_or_else(|| "default".into()),
                vm.metadata.name.clone().unwrap_or_default(),
            )
        })
        .collect();
    match_vm_name(query, &vms)
}

/// The first word of `query` that equals a VM name (case-insensitively), as `(namespace, name)`.
fn match_vm_name(query: &str, vms: &[(String, String)]) -> Option<(String, String)> {
    query.split_whitespace().find_map(|token| {
        let t =
            token.trim_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '_' && c != '.');
        vms.iter()
            .find(|(_, name)| !t.is_empty() && name.eq_ignore_ascii_case(t))
            .cloned()
    })
}

pub async fn dispatch_intent(
    client: &KubeClient,
    scope: &str,
    intent: CopilotIntent,
    req: &CopilotAskRequest,
) -> CopilotResponse {
    let query = req.query.trim();
    match intent {
        CopilotIntent::VmDoctor => match resolve_vm_target(client, req, scope, query).await {
            Some((ns, name)) => vm_doctor(client, &ns, &name).await,
            None => vm_name_required("Veyron Doctor", "vm_doctor", query),
        },
        CopilotIntent::SchedulingExplainer => {
            match resolve_vm_target(client, req, scope, query).await {
                Some((ns, name)) => scheduling_explainer(client, &ns, &name).await,
                None => scheduling_fleet_advisor(client, scope).await,
            }
        }
        CopilotIntent::UnhealthyFleet => list_unhealthy_vms(client, scope).await,
        CopilotIntent::YamlBuilder => {
            let spec = yaml_build::parse_spec_from_query(query);
            yaml_build::yaml_preview(client, scope, spec).await
        }
        CopilotIntent::BackupAdvisor => backup_advisor(client, scope).await,
        CopilotIntent::CostAdvisor => match resolve_vm_target(client, req, scope, query).await {
            Some((ns, name)) => cost_advisor_vm(client, &ns, &name).await,
            None => cost_advisor(client, scope).await,
        },
        CopilotIntent::NetworkLens => match resolve_vm_target(client, req, scope, query).await {
            Some((ns, name)) => network_lens(client, &ns, &name).await,
            None => vm_name_required(
                "Veyron Network Lens",
                "network_lens",
                "Include a VM name — e.g. “Show network for vm-app-01”.",
            ),
        },
        CopilotIntent::GuestInspector => match resolve_vm_target(client, req, scope, query).await {
            Some((ns, name)) => guest_inspector(client, &ns, &name).await,
            None => vm_name_required(
                "Veyron Guest Inspector",
                "guest_inspector",
                "Include a VM name — e.g. “Show guest agent status for vm-db-01”.",
            ),
        },
        CopilotIntent::GuestFilesystem => {
            match resolve_vm_target(client, req, scope, query).await {
                Some((ns, name)) => guest_filesystem_report(client, &ns, &name).await,
                None => vm_name_required(
                    "Veyron Guest Filesystem",
                    "guest_filesystem",
                    "Include a VM name — e.g. “Show guest filesystem for vm-db-01”.",
                ),
            }
        }
        CopilotIntent::StorageDoctor => storage_doctor(client, scope).await,
        CopilotIntent::SecuritySentinel => match resolve_vm_target(client, req, scope, query).await
        {
            Some((ns, name)) => security_sentinel(client, &ns, &name).await,
            None => security_sentinel_fleet(client, scope).await,
        },
        CopilotIntent::PerformanceAdvisor => performance_advisor(client, scope).await,
        CopilotIntent::GitopsAdvisor => gitops_advisor(client, scope).await,
        CopilotIntent::ForecastAdvisor => forecast_advisor(client, scope).await,
        CopilotIntent::IntegrationsAdvisor => integrations_advisor().await,
        CopilotIntent::ComplianceAdvisor => compliance_advisor(client, scope).await,
        CopilotIntent::ObservabilityAdvisor => observability_advisor(client, scope).await,
        CopilotIntent::CiliumAdvisor => cilium_advisor(client, scope).await,
        CopilotIntent::NodeAdvisor => node_advisor(client, scope).await,
        CopilotIntent::DriftAdvisor => drift_advisor(client, scope).await,
        CopilotIntent::AlertAdvisor => alert_advisor(client, scope).await,
        CopilotIntent::SloAdvisor => slo_advisor(client, scope).await,
        CopilotIntent::MigrationAdvisor => migration_advisor(client, scope).await,
        CopilotIntent::QuotaAdvisor => super::quota_advisor::quota_advisor(client, scope).await,
        CopilotIntent::CatalogAdvisor => super::catalog_advisor::catalog_advisor(client).await,
        CopilotIntent::VeleroDrAdvisor => {
            super::velero_dr_advisor::velero_dr_advisor(client, scope).await
        }
        CopilotIntent::ErrorExplainer => explain_error_message(query, Some("copilot")),
        CopilotIntent::GeneralHelp => super::general_help(),
    }
}

fn vm_name_required(module: &str, intent: &str, summary: impl Into<String>) -> CopilotResponse {
    let mut r = CopilotResponse::new(module, intent, "Which VM should I inspect?");
    r.summary = summary.into();
    r.actions.push(CopilotAction {
        label: "Open VMs".into(),
        action: "navigate".into(),
        page: Some("vms".into()),
    });
    r
}

async fn list_unhealthy_vms(client: &KubeClient, scope: &str) -> CopilotResponse {
    let mut r = CopilotResponse::new("Veyron Doctor", "unhealthy_fleet", "Unhealthy VMs in scope");
    let vms = client.list_vms_for_scope(scope).await;
    let mut unhealthy = Vec::new();
    for vm in &vms {
        let name = vm.metadata.name.as_deref().unwrap_or("");
        let ns = vm.metadata.namespace.as_deref().unwrap_or("default");
        let status = vm
            .status
            .as_ref()
            .and_then(|s| s.printable_status.as_deref())
            .unwrap_or("Unknown");
        if matches!(status, "Failed" | "Error" | "Unknown") || status == "Pending" {
            unhealthy.push(format!("{ns}/{name} — {status}"));
        }
    }
    if unhealthy.is_empty() {
        r.summary = "No clearly unhealthy VMs in the active workspace scope.".into();
        r.evidence.push("Checked VM status only.".into());
    } else {
        r.summary = format!("Found {} VM(s) needing attention.", unhealthy.len());
        r.evidence = unhealthy;
        r.recommendations
            .push("Open Veyron Doctor on the worst offender first.".into());
    }
    r.actions.push(CopilotAction {
        label: "Open Virtual Machines".into(),
        action: "navigate".into(),
        page: Some("vms".into()),
    });
    r
}

#[cfg(test)]
mod tests {
    use super::match_vm_name;

    fn vms() -> Vec<(String, String)> {
        ["demo", "qa-ui1", "vm-app-01"]
            .iter()
            .map(|n| ("default".to_string(), n.to_string()))
            .collect()
    }

    #[test]
    fn a_word_that_is_not_a_vm_is_not_taken_for_one() {
        assert_eq!(
            match_vm_name("Why did my last VM fail to start?", &vms()),
            None
        );
        assert_eq!(
            match_vm_name("Is any node running out of capacity?", &vms()),
            None
        );
    }

    #[test]
    fn a_vm_name_is_found_wherever_it_stands() {
        let want = Some(("default".to_string(), "qa-ui1".to_string()));
        assert_eq!(match_vm_name("Show network for qa-ui1", &vms()), want);
        assert_eq!(match_vm_name("why is QA-UI1, not starting?", &vms()), want);
    }

    #[test]
    fn a_vm_named_like_an_english_word_is_still_found() {
        let want = Some(("default".to_string(), "demo".to_string()));
        assert_eq!(match_vm_name("Is demo healthy?", &vms()), want);
    }
}
