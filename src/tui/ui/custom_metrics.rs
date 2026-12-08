// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Custom Metrics Display View

use crate::tui::colors::gradient;
use crate::tui::state::AppState;
use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Cell, Paragraph, Row, Table},
};

pub fn render(f: &mut Frame, area: Rect, state: &AppState) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(0),
            Constraint::Length(3),
        ])
        .split(area);

    // Header
    let mut header_spans = gradient::brand().text("Veyron");
    header_spans.push(Span::styled(
        " | ",
        Style::default().fg(Color::Rgb(128, 128, 128)),
    ));
    header_spans.push(Span::styled(
        "Custom Metrics",
        Style::default()
            .fg(Color::Rgb(255, 145, 115))
            .add_modifier(Modifier::BOLD),
    ));
    let header_text = Line::from(header_spans);
    let header = Paragraph::new(header_text)
        .alignment(Alignment::Center)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Rgb(222, 115, 86))),
        );
    f.render_widget(header, chunks[0]);

    // Metrics content
    let content_chunks = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(60), Constraint::Percentage(40)])
        .split(chunks[1]);

    // Metrics table
    let header_cells = ["Metric", "Value", "Unit", "Trend", "Alert"]
        .iter()
        .map(|h| {
            Cell::from(*h).style(
                Style::default()
                    .fg(Color::Rgb(222, 115, 86))
                    .add_modifier(Modifier::BOLD),
            )
        });
    let table_header = Row::new(header_cells)
        .style(Style::default().bg(Color::Rgb(40, 35, 55)))
        .height(1);

    let stats = state.get_stats();
    let metrics: Vec<(&str, String, &str, String, bool, &str)> = vec![
        (
            "vm_total_count",
            format!("{}", stats.total),
            "vms",
            "--".to_string(),
            false,
            "OK",
        ),
        (
            "vm_running_count",
            format!("{}", stats.running),
            "vms",
            "--".to_string(),
            false,
            if stats.running < stats.total {
                "WARN"
            } else {
                "OK"
            },
        ),
        (
            "vm_failed_count",
            format!("{}", stats.failed),
            "vms",
            "--".to_string(),
            false,
            if stats.failed > 0 { "ALERT" } else { "OK" },
        ),
        (
            "vm_stopped_count",
            format!("{}", stats.stopped),
            "vms",
            "--".to_string(),
            false,
            "OK",
        ),
        (
            "node_count",
            format!("{}", state.nodes.len()),
            "nodes",
            "--".to_string(),
            false,
            "OK",
        ),
        (
            "snapshot_count",
            format!("{}", state.snapshots.len()),
            "snaps",
            "--".to_string(),
            false,
            "OK",
        ),
    ];

    let rows: Vec<Row> = metrics
        .iter()
        .map(|(name, val, unit, trend, is_up, alert)| {
            let alert_color = match *alert {
                "OK" => Color::Rgb(50, 205, 50),
                "WARN" => Color::Rgb(255, 200, 0),
                "ALERT" => Color::Rgb(220, 50, 47),
                _ => Color::Gray,
            };
            let trend_color = if *is_up {
                Color::Rgb(255, 200, 0)
            } else {
                Color::Rgb(50, 205, 50)
            };
            Row::new(vec![
                Cell::from(*name).style(Style::default().fg(Color::Rgb(222, 115, 86))),
                Cell::from(val.as_str()).style(
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                ),
                Cell::from(*unit),
                Cell::from(trend.as_str()).style(Style::default().fg(trend_color)),
                Cell::from(*alert).style(
                    Style::default()
                        .fg(alert_color)
                        .add_modifier(Modifier::BOLD),
                ),
            ])
            .height(1)
        })
        .collect();

    let widths = [
        Constraint::Percentage(30),
        Constraint::Percentage(16),
        Constraint::Percentage(14),
        Constraint::Percentage(18),
        Constraint::Percentage(14),
    ];

    let table = Table::new(rows, widths)
        .header(table_header)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Rgb(222, 115, 86)))
                .title(Span::styled(
                    " Metrics ",
                    Style::default()
                        .fg(Color::Rgb(222, 115, 86))
                        .add_modifier(Modifier::BOLD),
                )),
        )
        .column_spacing(1);
    f.render_widget(table, content_chunks[0]);

    let config_lines = vec![
        Line::from(""),
        Line::from(Span::styled(
            format!("  {}", super::USAGE_UNAVAILABLE),
            Style::default().fg(Color::Gray),
        )),
        Line::from(""),
        Line::from(Span::styled(
            "  Alert Thresholds",
            Style::default()
                .fg(Color::Rgb(222, 115, 86))
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                format!("  Failed VMs > 0   (now: {})   ", stats.failed),
                Style::default().fg(Color::White),
            ),
            Span::styled(
                if stats.failed > 0 { "TRIGGERED" } else { "OK" },
                Style::default()
                    .fg(if stats.failed > 0 {
                        Color::Rgb(220, 50, 47)
                    } else {
                        Color::Rgb(50, 205, 50)
                    })
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(""),
        Line::from(vec![
            Span::styled("  Refresh: ", Style::default().fg(Color::Gray)),
            Span::styled(
                format!("every {}s", state.refresh_interval),
                Style::default().fg(Color::White),
            ),
        ]),
    ];
    let config_widget = Paragraph::new(config_lines)
        .wrap(ratatui::widgets::Wrap { trim: false })
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Rgb(222, 115, 86)))
                .title(Span::styled(
                    " Configuration ",
                    Style::default()
                        .fg(Color::Rgb(222, 115, 86))
                        .add_modifier(Modifier::BOLD),
                )),
        );
    f.render_widget(config_widget, content_chunks[1]);

    // Help
    let help = Paragraph::new(Line::from(vec![
        Span::styled(
            "↑↓",
            Style::default()
                .fg(Color::Rgb(222, 115, 86))
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(": Navigate | ", Style::default().fg(Color::Gray)),
        Span::styled(
            "a",
            Style::default()
                .fg(Color::Rgb(222, 115, 86))
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(": Add Metric | ", Style::default().fg(Color::Gray)),
        Span::styled(
            "t",
            Style::default()
                .fg(Color::Rgb(222, 115, 86))
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(": Thresholds | ", Style::default().fg(Color::Gray)),
        Span::styled(
            "r",
            Style::default()
                .fg(Color::Rgb(222, 115, 86))
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(": Refresh | ", Style::default().fg(Color::Gray)),
        Span::styled(
            "q",
            Style::default()
                .fg(Color::Rgb(222, 115, 86))
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(": Back", Style::default().fg(Color::Gray)),
    ]))
    .alignment(Alignment::Center)
    .block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Rgb(222, 115, 86))),
    );
    f.render_widget(help, chunks[2]);
}
