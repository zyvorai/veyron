// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Resource Forecast Dashboard View

use crate::tui::colors::gradient;
use crate::tui::state::AppState;
use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
};

pub fn render(f: &mut Frame, area: Rect, state: &AppState) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Length(5),
            Constraint::Min(0),
            Constraint::Length(3),
        ])
        .split(area);

    // Header
    // Gradient brand header
    let mut header_spans = gradient::brand().text("Veyron");
    header_spans.push(Span::styled(
        " | ",
        Style::default().fg(Color::Rgb(128, 128, 128)),
    ));
    header_spans.push(Span::styled(
        "Resource Forecast",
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

    let stats = state.get_stats();
    super::render_unavailable(
        f,
        chunks[1],
        " Current utilization ",
        super::USAGE_UNAVAILABLE,
    );

    // Forecast details
    let forecast_chunks = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(chunks[2]);

    super::render_unavailable(
        f,
        forecast_chunks[0],
        " Forecast ",
        "No capacity forecast: no usage history is recorded, so nothing can be projected.",
    );

    // Recommendations panel - derived from actual data
    let mut recommendations: Vec<Line> = Vec::new();
    recommendations.push(Line::from(""));
    recommendations.push(Line::from(Span::styled(
        "  Recommendations",
        Style::default()
            .fg(Color::Rgb(222, 115, 86))
            .add_modifier(Modifier::BOLD),
    )));
    recommendations.push(Line::from(""));

    let mut rec_num = 0u32;

    if stats.stopped > 0 {
        rec_num += 1;
        recommendations.push(Line::from(vec![
            Span::styled(
                format!("  {}. ", rec_num),
                Style::default().fg(Color::Rgb(100, 150, 255)),
            ),
            Span::styled("Review stopped VMs", Style::default().fg(Color::White)),
        ]));
        recommendations.push(Line::from(vec![Span::styled(
            format!("     {} VMs are stopped, consider cleanup", stats.stopped),
            Style::default().fg(Color::Gray),
        )]));
        recommendations.push(Line::from(""));
    }

    if stats.failed > 0 {
        rec_num += 1;
        recommendations.push(Line::from(vec![
            Span::styled(
                format!("  {}. ", rec_num),
                Style::default().fg(Color::Rgb(220, 50, 47)),
            ),
            Span::styled("Investigate failed VMs", Style::default().fg(Color::White)),
        ]));
        recommendations.push(Line::from(vec![Span::styled(
            format!("     {} VMs in failed state need attention", stats.failed),
            Style::default().fg(Color::Gray),
        )]));
        recommendations.push(Line::from(""));
    }

    if rec_num == 0 {
        recommendations.push(Line::from(Span::styled(
            "  No stopped or failed VMs (capacity is not assessed)",
            Style::default().fg(Color::Gray),
        )));
        recommendations.push(Line::from(""));
    }

    // VM growth info
    recommendations.push(Line::from(Span::styled(
        "  VM Growth",
        Style::default()
            .fg(Color::Rgb(222, 115, 86))
            .add_modifier(Modifier::BOLD),
    )));
    recommendations.push(Line::from(vec![
        Span::styled("  Current VMs: ", Style::default().fg(Color::Gray)),
        Span::styled(
            format!("{}", stats.total),
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ),
    ]));
    recommendations.push(Line::from(vec![
        Span::styled("  Running:     ", Style::default().fg(Color::Gray)),
        Span::styled(
            format!("{}", stats.running),
            Style::default().fg(Color::Rgb(50, 205, 50)),
        ),
    ]));

    let rec_widget = Paragraph::new(recommendations).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Rgb(222, 115, 86)))
            .title(Span::styled(
                " Actions & Growth ",
                Style::default()
                    .fg(Color::Rgb(222, 115, 86))
                    .add_modifier(Modifier::BOLD),
            )),
    );
    f.render_widget(rec_widget, forecast_chunks[1]);

    // Help
    let help = Paragraph::new(Line::from(vec![
        Span::styled(
            "p",
            Style::default()
                .fg(Color::Rgb(222, 115, 86))
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(": Period | ", Style::default().fg(Color::Gray)),
        Span::styled(
            "r",
            Style::default()
                .fg(Color::Rgb(222, 115, 86))
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(": Refresh | ", Style::default().fg(Color::Gray)),
        Span::styled(
            "e",
            Style::default()
                .fg(Color::Rgb(222, 115, 86))
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(": Export | ", Style::default().fg(Color::Gray)),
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
    f.render_widget(help, chunks[3]);
}
