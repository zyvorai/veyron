// Copyright 2027 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Cluster Health View - node readiness and VM states, as the cluster reports them

use crate::tui::state::{AppState, NodeInfo, VmInfo};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Style},
    text::Line,
    widgets::{Block, Borders, Paragraph},
};

pub fn render(f: &mut Frame, area: Rect, state: &AppState) {
    draw(f, area, "Cluster Health", lines(&state.nodes, &state.vms));
}

fn lines(nodes: &[NodeInfo], vms: &[VmInfo]) -> Vec<String> {
    let mut out = vec![String::new()];
    if nodes.is_empty() {
        out.push("No nodes listed (still loading, or this account cannot list nodes).".into());
    } else {
        let ready = nodes.iter().filter(|n| n.status == "Ready").count();
        out.push(format!("Nodes ready: {ready} of {}", nodes.len()));
        for n in nodes {
            out.push(format!(
                "  {:<28} {:<9} {:<14} {} CPU, {} memory",
                n.name, n.status, n.role, n.cpu_capacity, n.memory_capacity
            ));
        }
    }
    let mut states = std::collections::BTreeMap::new();
    for vm in vms {
        *states.entry(vm.status.as_str()).or_insert(0usize) += 1;
    }
    out.push(String::new());
    out.push(format!("VMs in this namespace: {}", vms.len()));
    out.extend(states.iter().map(|(s, n)| format!("  {s}: {n}")));
    out.push(String::new());
    out.push("Not measured here: API latency, etcd, and CPU, memory or storage use.".into());
    out
}

fn draw(f: &mut Frame, area: Rect, title: &str, lines: Vec<String>) {
    let widget = Paragraph::new(lines.into_iter().map(Line::from).collect::<Vec<_>>()).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Rgb(222, 115, 86)))
            .title(format!(" Veyron | {title} ")),
    );
    f.render_widget(widget, area);
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_empty_cluster_is_not_reported_healthy() {
        let text = super::lines(&[], &[]).join("\n");
        assert!(text.contains("No nodes listed"), "{text}");
        assert!(!text.contains("HEALTHY") && !text.contains('%'), "{text}");
    }
}
