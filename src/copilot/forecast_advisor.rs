// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use super::{CopilotAction, CopilotResponse};
use crate::kube::KubeClient;

/// Current capacity figures. No growth is forecast: no history is recorded.
pub async fn forecast_advisor(client: &KubeClient, scope: &str) -> CopilotResponse {
    let mut r = CopilotResponse::new(
        "Veyron Forecast Advisor",
        "forecast_advisor",
        "Capacity in workspace",
    );

    let vms = client.list_vms_for_scope(scope).await;
    let nodes = client.list_nodes().await.unwrap_or_default();

    let total = vms.len() as f64;
    let running = vms
        .iter()
        .filter(|vm| {
            vm.status
                .as_ref()
                .and_then(|s| s.printable_status.as_deref())
                == Some("Running")
        })
        .count() as f64;
    let node_count = nodes.len().max(1) as f64;
    let density = running / node_count;
    let running_ratio = if total > 0.0 { running / total } else { 0.0 };

    r.evidence.push(format!("VMs in scope: {}", vms.len()));
    r.evidence.push(format!("Nodes: {}", nodes.len()));
    r.evidence
        .push(format!("Running density: {density:.1} VMs/node"));

    if density > 8.0 {
        r.evidence
            .push("High VM density per node — plan capacity or spread workloads.".into());
        r.recommendations
            .push("Add worker nodes or enable live migration before density limits.".into());
    }
    if running_ratio < 0.5 && total > 3.0 {
        r.recommendations
            .push("Many stopped VMs — review idle capacity and snapshot before delete.".into());
    }

    r.summary = format!(
        "{running:.0} of {total:.0} VM(s) running on {} node(s). No growth forecast: Veyron records no usage or VM-count history.",
        nodes.len()
    );

    r.actions = vec![CopilotAction {
        label: "Open Forecasting".into(),
        action: "navigate".into(),
        page: Some("forecasting".into()),
    }];
    r
}
