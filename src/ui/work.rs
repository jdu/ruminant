use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, List, ListItem, Paragraph},
};

use crate::app::{App, HomeTab, TaskDetailOverlay, WorkListRow};
use crate::tasks::TaskStatus;
use crate::ui::common::{base_layout, centered_rect_fixed, label_span, render_status_bar, render_title_bar};
use crate::ui::modals::render_confirm_delete_task_modal;
use crate::ui::repo_picker::render_repo_picker;
use crate::ui::repo_select::render_repos_tab;
use crate::ui::task_detail::render_annotation_overlay;

fn render_tab_bar(frame: &mut Frame, area: Rect, tab: &HomeTab) {
    let active = Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD);
    let inactive = Style::default().fg(Color::DarkGray);
    let (repos_style, work_style) = match tab {
        HomeTab::Repos => (active, inactive),
        HomeTab::Work => (inactive, active),
    };
    let line = Line::from(vec![
        Span::raw(" "),
        Span::styled(" Repos ", repos_style),
        Span::raw("  "),
        Span::styled(" Work ", work_style),
        Span::styled("   Tab to switch", Style::default().fg(Color::DarkGray)),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

fn status_glyph(status: &TaskStatus) -> (&'static str, Style) {
    match status {
        TaskStatus::NotStarted => ("○", Style::default().fg(Color::DarkGray)),
        TaskStatus::InProgress => ("◐", Style::default().fg(Color::Yellow)),
        TaskStatus::Blocked => ("✗", Style::default().fg(Color::Red)),
        TaskStatus::Done => ("●", Style::default().fg(Color::Green)),
        TaskStatus::NotDoing => ("○", Style::default().fg(Color::DarkGray)),
    }
}

fn label_chip(name: &str) -> Span<'static> {
    Span::styled(format!(" {} ", name), Style::default().fg(Color::Black).bg(Color::DarkGray))
}

pub(crate) fn render_work_screen(frame: &mut Frame, app: &App) {
    let area = frame.area();
    let (title_area, body_area, status_area) = base_layout(area);

    let body_chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(0)])
        .split(body_area);
    let tab_area = body_chunks[0];
    let content_area = body_chunks[1];

    render_tab_bar(frame, tab_area, &app.home_tab);

    match app.home_tab {
        HomeTab::Repos => {
            render_title_bar(frame, title_area, "Select a repository", "");
            render_repos_tab(frame, app, content_area);
            render_status_bar(frame, status_area, "j/k navigate  Enter select  e edit repos  Tab switch  ? help  q quit", app);
        }
        HomeTab::Work => {
            render_title_bar(frame, title_area, "Work", "");
            let rows = app.build_work_rows();
            let items: Vec<ListItem> = rows
                .iter()
                .map(|row| match row {
                    WorkListRow::SectionHeader(title) => {
                        ListItem::new(Line::from(vec![
                            Span::styled("── ", Style::default().fg(Color::DarkGray)),
                            Span::styled(title.clone(), Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
                            Span::styled(" ──", Style::default().fg(Color::DarkGray)),
                        ]))
                    }
                    WorkListRow::AssignedIssue(i) => {
                        match app.work_assigned_issues.get(*i) {
                            Some(r) => {
                                let repo = app.repos.get(r.repo_idx).map(|c| c.full_name()).unwrap_or_default();
                                let mut spans = vec![
                                    Span::styled("●", Style::default().fg(Color::Green)),
                                    Span::raw(" "),
                                    Span::styled(format!("{}#{}", repo, r.issue.number), Style::default().fg(Color::Yellow)),
                                    Span::raw("  "),
                                    Span::raw(r.issue.title.clone()),
                                ];
                                if !r.issue.labels.is_empty() {
                                    spans.push(Span::raw("  "));
                                    for l in &r.issue.labels {
                                        spans.push(label_span(l));
                                        spans.push(Span::raw(" "));
                                    }
                                }
                                ListItem::new(Line::from(spans))
                            }
                            None => ListItem::new(Line::raw("")),
                        }
                    }
                    WorkListRow::Task(i) | WorkListRow::CompletedTask(i) => match app.tasks.get(*i) {
                        Some(task) => {
                            let (glyph, glyph_style) = status_glyph(&task.status);
                            let mut spans = vec![
                                Span::styled(glyph, glyph_style),
                                Span::raw(" "),
                                Span::raw(task.title.clone()),
                                Span::raw("  "),
                                Span::styled(format!("[{}]", task.status.label()), Style::default().fg(Color::DarkGray)),
                            ];
                            if !task.labels.is_empty() {
                                spans.push(Span::raw("  "));
                                for name in &task.labels {
                                    spans.push(label_chip(name));
                                    spans.push(Span::raw(" "));
                                }
                            }
                            if !task.annotations.is_empty() {
                                spans.push(Span::styled(
                                    format!(" 📝{}", task.annotations.len()),
                                    Style::default().fg(Color::DarkGray),
                                ));
                            }
                            ListItem::new(Line::from(spans))
                        }
                        None => ListItem::new(Line::raw("")),
                    },
                })
                .collect();

            let list = List::new(items)
                .block(Block::default().borders(Borders::ALL).title(" Today "))
                .highlight_style(Style::default().bg(Color::DarkGray).add_modifier(Modifier::BOLD))
                .highlight_symbol("▶ ");
            let mut state = app.work_list_state.clone();
            frame.render_stateful_widget(list, content_area, &mut state);

            render_status_bar(
                frame, status_area,
                "j/k move  Enter open  Space cycle status  a annotate  D delete  n new task  Tab switch  q quit",
                app,
            );
        }
    }

    if app.repo_picker_active {
        render_repo_picker(frame, app);
    }
    if app.new_task_active {
        render_new_task_overlay(frame, app);
    }
    if app.task_detail_overlay == TaskDetailOverlay::Annotation {
        render_annotation_overlay(frame, app);
    }
    if app.confirm_delete_task.is_some() {
        render_confirm_delete_task_modal(frame, app);
    }
}

fn render_new_task_overlay(frame: &mut Frame, app: &App) {
    let area = centered_rect_fixed(60, 5, frame.area());
    frame.render_widget(Clear, area);

    let block = Block::default()
        .title(" New Task  Enter save · Esc cancel ")
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan))
        .style(Style::default().bg(Color::Black));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    frame.render_widget(&app.new_task_input, inner);
}
