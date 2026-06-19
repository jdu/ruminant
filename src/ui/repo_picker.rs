use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Direction, Layout},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, List, ListItem, Paragraph},
};

use crate::app::{App, PickerRow};
use crate::ui::common::centered_rect;

pub(crate) fn render_repo_picker(frame: &mut Frame, app: &App) {
    let area = centered_rect(80, 80, frame.area());
    frame.render_widget(Clear, area);

    let block = Block::default()
        .title(" Select repositories  ←/→ org · type to filter · Space toggle · Ctrl+s save · Esc cancel ")
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan))
        .style(Style::default().bg(Color::Black));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // org selector
            Constraint::Length(1), // filter input
            Constraint::Min(0),    // list
            Constraint::Length(1), // status
        ])
        .split(inner);

    render_org_selector(frame, app, chunks[0]);

    // Filter input line.
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" filter: ", Style::default().fg(Color::Yellow)),
            Span::raw(app.repo_picker_query.clone()),
            Span::styled("█", Style::default().fg(Color::Yellow)),
        ])),
        chunks[1],
    );

    // Body: loading / error / empty / list.
    if app.repo_picker_loading {
        frame.render_widget(
            Paragraph::new("Loading repositories…")
                .alignment(Alignment::Center)
                .style(Style::default().fg(Color::DarkGray)),
            chunks[2],
        );
    } else if let Some(err) = &app.repo_picker_error {
        frame.render_widget(
            Paragraph::new(format!("Error: {}", err))
                .alignment(Alignment::Center)
                .style(Style::default().fg(Color::Red)),
            chunks[2],
        );
    } else if app.repo_picker_filtered.is_empty() {
        let msg = if app.repo_picker_all.is_empty() {
            "No accessible repositories"
        } else {
            "No repositories match"
        };
        frame.render_widget(
            Paragraph::new(msg)
                .alignment(Alignment::Center)
                .style(Style::default().fg(Color::DarkGray)),
            chunks[2],
        );
    } else {
        let rows = app.build_picker_rows();
        let items: Vec<ListItem> = rows
            .iter()
            .map(|row| match row {
                PickerRow::Header(org) => ListItem::new(Line::from(vec![
                    Span::styled("── ", Style::default().fg(Color::DarkGray)),
                    Span::styled(
                        org.clone(),
                        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(" ──", Style::default().fg(Color::DarkGray)),
                ])),
                PickerRow::Repo(pos) => {
                    let repo = &app.repo_picker_all[app.repo_picker_filtered[*pos]];
                    let selected = app.repo_picker_selected.contains(&repo.full_name);
                    let mark = if selected { "[x] " } else { "[ ] " };
                    let mark_style = if selected {
                        Style::default().fg(Color::Green)
                    } else {
                        Style::default().fg(Color::DarkGray)
                    };
                    let mut spans = vec![
                        Span::styled(format!("  {}", mark), mark_style),
                        Span::styled(repo.name.clone(), Style::default().fg(Color::White)),
                    ];
                    if repo.private {
                        spans.push(Span::styled("  [private]", Style::default().fg(Color::DarkGray)));
                    }
                    if repo.archived {
                        spans.push(Span::styled("  [archived]", Style::default().fg(Color::DarkGray)));
                    }
                    ListItem::new(Line::from(spans))
                }
            })
            .collect();

        let list = List::new(items)
            .highlight_style(Style::default().bg(Color::DarkGray).add_modifier(Modifier::BOLD))
            .highlight_symbol("▶ ");
        let mut state = app.repo_picker_list_state.clone();
        frame.render_stateful_widget(list, chunks[2], &mut state);
    }

    // Status line.
    let status = format!(" {} selected", app.repo_picker_selected.len());
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(status, Style::default().fg(Color::DarkGray)))),
        chunks[3],
    );
}

fn render_org_selector(frame: &mut Frame, app: &App, area: ratatui::layout::Rect) {
    let mut spans = vec![Span::styled(" Org: ", Style::default().fg(Color::DarkGray))];
    for (i, org) in app.repo_picker_orgs.iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled(" ▸ ", Style::default().fg(Color::DarkGray)));
        }
        let style = if i == app.repo_picker_org_idx {
            Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray)
        };
        spans.push(Span::styled(format!(" {} ", org), style));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}
