// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// TUI UI Components - Views and widgets

pub mod activity_log;
pub mod ai_troubleshoot;
pub mod audit_panel;
pub mod autoscaler;
pub mod blueprints;
pub mod change_approval;
pub mod cluster_health;
pub mod compliance_checker;
pub mod cost_analytics;
pub mod custom_metrics;
pub mod dashboard;
pub mod dependency_graph;
pub mod events_table;
pub mod forecast_dashboard;
pub mod help;
pub mod macro_view;
pub mod migration_wizard;
pub mod nlp_search;
pub mod nodes_table;
pub mod performance_profiler;
pub mod pods_table;
pub mod profiles;
pub mod rbac_visualizer;
pub mod security_dashboard;
pub mod security_posture;
pub mod session_sharing;
pub mod snapshots;
pub mod timeline;
pub mod topology;
pub mod vm_details;
pub mod vm_list;
pub mod vmi_table;
pub mod vulnerability_scanner;

use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Style},
    widgets::{Block, Borders, Paragraph, Wrap},
};

/// What the TUI says where it would show CPU, memory, disk or network usage.
pub const USAGE_UNAVAILABLE: &str =
    "Not available: usage is not collected here. Per VM: veyron monitor-stats <vm>";

/// A bordered panel that says why there is nothing to show.
pub fn render_unavailable(f: &mut Frame, area: Rect, title: &str, reason: &str) {
    let panel = Paragraph::new(reason)
        .style(Style::default().fg(Color::Gray))
        .wrap(Wrap { trim: true })
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Rgb(222, 115, 86)))
                .title(title.to_string()),
        );
    f.render_widget(panel, area);
}

#[cfg(test)]
mod tests {
    use crate::tui::state::AppState;
    use ratatui::{Frame, Terminal, backend::TestBackend, layout::Rect};

    fn text(render: fn(&mut Frame, Rect, &AppState)) -> String {
        let mut state = AppState::new("default".to_string());
        state.update_history();
        let mut terminal = Terminal::new(TestBackend::new(160, 50)).expect("terminal");
        terminal
            .draw(|f| render(f, f.area(), &state))
            .expect("draw");
        let buffer = terminal.backend().buffer().clone();
        buffer.content().iter().map(|c| c.symbol()).collect()
    }

    #[test]
    fn usage_screens_say_not_available_instead_of_a_percentage() {
        for render in [
            super::forecast_dashboard::render,
            super::autoscaler::render,
            super::performance_profiler::render,
            super::custom_metrics::render,
        ] {
            let out = text(render);
            assert!(
                out.contains("Not available") || out.contains("Not collected"),
                "{out}"
            );
            assert!(!out.contains("0%)"), "{out}");
        }
    }
}
