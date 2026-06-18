use ratatui::{
    Frame,
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, Borders, Clear, List, ListItem},
};

use crate::app::{App, TaskDetailOverlay, TaskDetailRow, build_task_detail_rows, word_wrap, wrap_width};
use crate::github::types::Issue;
use crate::tasks::TaskStatus;
use crate::ui::common::{base_layout, centered_rect_fixed, render_status_bar, render_title_bar, sep_line};
use crate::ui::modals::render_confirm_delete_task_modal;

pub(crate) fn render_task_detail(frame: &mut Frame, app: &App) {
    let area = frame.area();
    let (title_area, content_area, status_area) = base_layout(area);

    let task = match app.current_task.and_then(|i| app.tasks.get(i)) {
        Some(t) => t,
        None => return,
    };

    render_title_bar(frame, title_area, &task.title, "");
    render_status_bar(
        frame, status_area,
        "j/k move  Enter edit  Space cycle status  a annotate  D delete  ? help  Backspace back",
        app,
    );

    let dim = Style::default().fg(Color::DarkGray);
    let white = Style::default().fg(Color::White);
    let width = content_area.width.saturating_sub(2);

    let rows = build_task_detail_rows(task);
    let items: Vec<ListItem> = rows
        .iter()
        .map(|row| match row {
            TaskDetailRow::Title => ListItem::new(Line::from(vec![
                Span::styled("Title:   ", dim),
                Span::styled(task.title.clone(), white.add_modifier(Modifier::BOLD)),
            ])),
            TaskDetailRow::Status => ListItem::new(Line::from(vec![
                Span::styled("Status:  ", dim),
                Span::styled(task.status.label(), Style::default().fg(Color::Cyan)),
            ])),
            TaskDetailRow::Labels => {
                if task.labels.is_empty() {
                    ListItem::new(Line::from(vec![
                        Span::styled("Labels:  ", dim),
                        Span::styled("(none)", dim),
                    ]))
                } else {
                    let mut spans = vec![Span::styled("Labels:  ", dim)];
                    for name in &task.labels {
                        spans.push(Span::styled(format!(" {} ", name), Style::default().fg(Color::Black).bg(Color::DarkGray)));
                        spans.push(Span::raw(" "));
                    }
                    ListItem::new(Line::from(spans))
                }
            }
            TaskDetailRow::AnnotationsHeader => {
                ListItem::new(sep_line(&format!("Annotations ({})", task.annotations.len()), width))
            }
            TaskDetailRow::Annotation(i) => match task.annotations.get(*i) {
                Some(a) => {
                    let mut lines = vec![Line::from(Span::styled(Issue::short_date(&a.created_at).to_string(), dim))];
                    for wl in word_wrap(&a.text, wrap_width(width, 2)) {
                        lines.push(Line::from(format!("  {}", wl)));
                    }
                    ListItem::new(Text::from(lines))
                }
                None => ListItem::new(Line::raw("")),
            },
        })
        .collect();

    let list = List::new(items)
        .block(Block::default().borders(Borders::ALL))
        .highlight_style(Style::default().bg(Color::DarkGray).add_modifier(Modifier::BOLD))
        .highlight_symbol("▶ ");
    let mut state = app.task_detail_state.clone();
    frame.render_stateful_widget(list, content_area, &mut state);

    match app.task_detail_overlay {
        TaskDetailOverlay::None => {}
        TaskDetailOverlay::Title => render_title_overlay(frame, app),
        TaskDetailOverlay::Labels => render_labels_overlay(frame, app),
        TaskDetailOverlay::Status => render_status_overlay(frame, app),
        TaskDetailOverlay::Annotation => render_annotation_overlay(frame, app),
    }
    if app.confirm_delete_task.is_some() {
        render_confirm_delete_task_modal(frame, app);
    }
}

fn render_title_overlay(frame: &mut Frame, app: &App) {
    let area = centered_rect_fixed(60, 3, frame.area());
    frame.render_widget(Clear, area);
    let mode = if app.task_detail_overlay_insert { "-- INSERT -- " } else { "NORMAL" };
    let block = Block::default()
        .title(format!(" Edit Title  {}  Esc normal · Ctrl+s save · Backspace cancel ", mode))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    frame.render_widget(&app.task_title_edit, inner);
}

fn render_labels_overlay(frame: &mut Frame, app: &App) {
    let area = centered_rect_fixed(60, 3, frame.area());
    frame.render_widget(Clear, area);
    let mode = if app.task_detail_overlay_insert { "-- INSERT -- " } else { "NORMAL" };
    let block = Block::default()
        .title(format!(" Labels (comma-separated)  {}  Esc normal · Ctrl+s save · Backspace cancel ", mode))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    frame.render_widget(&app.task_labels_edit, inner);
}

pub(crate) fn render_annotation_overlay(frame: &mut Frame, app: &App) {
    let area = centered_rect_fixed(65, 8, frame.area());
    frame.render_widget(Clear, area);
    let mode = if app.task_detail_overlay_insert { "-- INSERT -- " } else { "NORMAL" };
    let block = Block::default()
        .title(format!(" Add Annotation  {}  Esc normal · i insert · Ctrl+s save · Backspace cancel ", mode))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan))
        .style(Style::default().bg(Color::Black));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    frame.render_widget(&app.task_annotation_input, inner);
}

fn render_status_overlay(frame: &mut Frame, app: &App) {
    let options = TaskStatus::all();
    let height = (options.len() as u16) + 4;
    let area = centered_rect_fixed(40, height, frame.area());
    frame.render_widget(Clear, area);

    let current = app.current_task.and_then(|i| app.tasks.get(i)).map(|t| &t.status);
    let items: Vec<ListItem> = options
        .iter()
        .map(|s| {
            let is_current = Some(s) == current;
            let style = if is_current {
                Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::White)
            };
            let prefix = if is_current { "● " } else { "  " };
            ListItem::new(Line::from(vec![
                Span::styled(prefix, style),
                Span::styled(s.label(), style),
            ]))
        })
        .collect();

    let list = List::new(items)
        .block(
            Block::default()
                .title(" Status  j/k  Enter select  Backspace cancel ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Cyan))
                .style(Style::default().bg(Color::Black)),
        )
        .highlight_style(Style::default().bg(Color::DarkGray).add_modifier(Modifier::BOLD))
        .highlight_symbol("▶ ");

    let mut state = app.task_status_modal_state.clone();
    frame.render_stateful_widget(list, area, &mut state);
}
