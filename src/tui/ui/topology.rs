// Copyright 2027 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Topology View - which VMs run on which node

use crate::tui::state::{AppState, NodeInfo, VmInfo};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Style},
    text::Line,
    widgets::{Block, Borders, Paragraph},
};

pub fn render(f: &mut Frame, area: Rect, state: &AppState) {
    draw(f, area, "Cluster Topology", lines(&state.nodes, &state.vms));
}

fn lines(nodes: &[NodeInfo], vms: &[VmInfo]) -> Vec<String> {
    let mut out = vec![String::new()];
    let row = |vm: &VmInfo| format!("    {} ({})", vm.name, vm.status);
    if nodes.is_empty() {
        out.push("No nodes listed (still loading, or this account cannot list nodes).".into());
    }
    // Nodes that VMs report are shown even when the node list could not be read.
    let mut names: std::collections::BTreeSet<&str> =
        nodes.iter().map(|n| n.name.as_str()).collect();
    names.extend(vms.iter().map(|v| v.node.as_str()).filter(|n| *n != "N/A"));
    for name in &names {
        let about = nodes
            .iter()
            .find(|n| n.name == *name)
            .map(|n| format!("{}, {}", n.role, n.status))
            .unwrap_or_else(|| "not in the node list".into());
        out.push(format!("{name} ({about})"));
        out.extend(vms.iter().filter(|v| v.node == *name).map(row));
    }
    let unplaced: Vec<&VmInfo> = vms.iter().filter(|v| v.node == "N/A").collect();
    if !unplaced.is_empty() {
        out.push("Not on a node".into());
        out.extend(unplaced.into_iter().map(row));
    }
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
