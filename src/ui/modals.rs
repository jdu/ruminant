//! Modals shared between the issue list and issue detail screens
//! (`IssueListModal` is common to both).

use ratatui::{
    Frame,
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, Borders, Clear, List, ListItem, Paragraph},
};

use crate::app::{App, IssueFilterMode};
use crate::ui::common::centered_rect_fixed;

/// Shared by the Work tab list and the Task Detail screen — both let you
/// press `D` on a task, and both should confirm before it's gone for good.
pub(crate) fn render_confirm_delete_task_modal(frame: &mut Frame, app: &App) {
    let Some(idx) = app.confirm_delete_task else { return };
    let Some(task) = app.tasks.get(idx) else { return };

    let area = centered_rect_fixed(50, 5, frame.area());
    frame.render_widget(Clear, area);

    let block = Block::default()
        .title(" Delete Task ")
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Red))
        .style(Style::default().bg(Color::Black));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let lines = vec![
        Line::from(format!("Delete \"{}\"?", task.title)),
        Line::from(""),
        Line::from(vec![
            Span::styled("y", Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)),
            Span::raw(" confirm   "),
            Span::styled("any other key", Style::default().fg(Color::DarkGray)),
            Span::raw(" cancel"),
        ]),
    ];
    frame.render_widget(Paragraph::new(Text::from(lines)), inner);
}

pub(crate) fn render_close_with_comment_modal(frame: &mut Frame, app: &App) {
    let area = centered_rect_fixed(60, 14, frame.area());
    frame.render_widget(Clear, area);

    let mode = if app.close_comment_insert { "-- INSERT --" } else { "NORMAL" };
    let block = Block::default()
        .title(format!(
            " Close issue #{}  {}  Esc normal · i insert · Ctrl+s submit · Backspace cancel ",
            app.close_issue_number, mode
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Red))
        .style(Style::default().bg(Color::Black));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    frame.render_widget(&app.close_comment, inner);
}

pub(crate) fn render_filter_mode_modal(frame: &mut Frame, app: &App) {
    let modes = IssueFilterMode::all();
    let height = (modes.len() as u16) + 4;
    let area = centered_rect_fixed(40, height, frame.area());
    frame.render_widget(Clear, area);

    let items: Vec<ListItem> = modes
        .iter()
        .map(|m| {
            let is_current = m == &app.filter_mode;
            let style = if is_current {
                Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::White)
            };
            let prefix = if is_current { "● " } else { "  " };
            ListItem::new(Line::from(vec![
                Span::styled(prefix, style),
                Span::styled(m.label(), style),
            ]))
        })
        .collect();

    let list = List::new(items)
        .block(
            Block::default()
                .title(" Filter  j/k  Enter select  Backspace cancel ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Cyan))
                .style(Style::default().bg(Color::Black)),
        )
        .highlight_style(Style::default().bg(Color::DarkGray).add_modifier(Modifier::BOLD))
        .highlight_symbol("▶ ");

    let mut state = app.filter_modal_state.clone();
    frame.render_stateful_widget(list, area, &mut state);
}

pub(crate) fn render_assignee_modal(frame: &mut Frame, app: &App) {
    let assignees = &app.repo_assignees;
    let height = (assignees.len().min(12) as u16) + 4;
    let area = centered_rect_fixed(44, height, frame.area());
    frame.render_widget(Clear, area);

    let items: Vec<ListItem> = assignees
        .iter()
        .map(|login| {
            let selected = app.assignee_modal_selected.contains(login);
            let mark = if selected { "[x]" } else { "[ ]" };
            let style = if selected {
                Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::White)
            };
            ListItem::new(Line::from(vec![
                Span::styled(format!("{} ", mark), style),
                Span::styled(format!("@{}", login), style),
            ]))
        })
        .collect();

    let list = List::new(items)
        .block(
            Block::default()
                .title(format!(
                    " Assignees #{}  Space toggle  Ctrl+s save  Esc cancel ",
                    app.assignee_editing_number
                ))
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Cyan))
                .style(Style::default().bg(Color::Black)),
        )
        .highlight_style(Style::default().bg(Color::DarkGray).add_modifier(Modifier::BOLD))
        .highlight_symbol("▶ ");

    let mut state = app.assignee_modal_state.clone();
    frame.render_stateful_widget(list, area, &mut state);
}
