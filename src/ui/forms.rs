//! Standalone full-screen forms: template select, create issue, add comment, edit issue.

use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, List, ListItem},
};

use crate::app::{App, CreateFocus, EditFocus, InputMode};
use crate::ui::common::{base_layout, block_with_focus, render_status_bar, render_title_bar};

pub(crate) fn render_template_select(frame: &mut Frame, app: &App) {
    let area = frame.area();
    let (title_area, content_area, status_area) = base_layout(area);

    render_title_bar(frame, title_area, "Select issue template", "");
    render_status_bar(frame, status_area, "j/k navigate  Enter select  q cancel", app);

    let mut items: Vec<ListItem> = vec![ListItem::new(Line::from(vec![
        Span::styled(" ✦ ", Style::default().fg(Color::Cyan)),
        Span::raw("Blank issue"),
    ]))];

    for tmpl in &app.templates {
        items.push(ListItem::new(Line::from(vec![
            Span::styled("   ", Style::default()),
            Span::raw(tmpl.name.clone()),
        ])));
    }

    let list = List::new(items)
        .block(Block::default().borders(Borders::ALL).title(" Templates "))
        .highlight_style(Style::default().bg(Color::DarkGray).add_modifier(Modifier::BOLD))
        .highlight_symbol("▶ ");

    let mut state = app.template_list_state.clone();
    frame.render_stateful_widget(list, content_area, &mut state);
}

pub(crate) fn render_create_issue(frame: &mut Frame, app: &App) {
    let area = frame.area();
    let (title_area, content_area, status_area) = base_layout(area);

    let repo = app.current_repo().map(|r| r.full_name()).unwrap_or_default();
    render_title_bar(frame, title_area, &format!("New issue  {}", repo), "");

    let mode_hint = if app.input_mode == InputMode::Insert {
        "-- INSERT --  Esc normal mode  Tab next field"
    } else {
        "i insert  Tab/j/k field  Enter submit  ? help  q cancel"
    };
    render_status_bar(frame, status_area, mode_hint, app);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(6),
            Constraint::Length(3),
        ])
        .split(content_area);

    let title_focused = app.create_focus == CreateFocus::Title;
    let title_block = block_with_focus("Title (required)", title_focused);
    let title_inner = title_block.inner(chunks[0]);
    frame.render_widget(title_block, chunks[0]);
    frame.render_widget(&app.create_title, title_inner);

    let body_focused = app.create_focus == CreateFocus::Body;
    let body_block = block_with_focus("Body", body_focused);
    let body_inner = body_block.inner(chunks[1]);
    frame.render_widget(body_block, chunks[1]);
    frame.render_widget(&app.create_body, body_inner);

    let labels_focused = app.create_focus == CreateFocus::Labels;
    let labels_block = block_with_focus("Labels (comma-separated)", labels_focused);
    let labels_inner = labels_block.inner(chunks[2]);
    frame.render_widget(labels_block, chunks[2]);
    frame.render_widget(&app.create_labels, labels_inner);
}

pub(crate) fn render_add_comment(frame: &mut Frame, app: &App) {
    let area = frame.area();
    let (title_area, content_area, status_area) = base_layout(area);

    let issue_ref = app
        .current_issue
        .as_ref()
        .map(|i| format!("#{} {}", i.number, i.title))
        .unwrap_or_default();
    render_title_bar(frame, title_area, &format!("Add comment  {}", issue_ref), "");

    let mode_hint = if app.input_mode == InputMode::Insert {
        "-- INSERT --  Esc normal mode"
    } else {
        "i insert  Enter submit  ? help  q cancel"
    };
    render_status_bar(frame, status_area, mode_hint, app);

    let block = block_with_focus("Comment", app.input_mode == InputMode::Insert);
    let inner = block.inner(content_area);
    frame.render_widget(block, content_area);
    frame.render_widget(&app.comment_input, inner);
}

pub(crate) fn render_edit_issue(frame: &mut Frame, app: &App) {
    let area = frame.area();
    let (title_area, content_area, status_area) = base_layout(area);

    let issue_ref = app
        .current_issue
        .as_ref()
        .map(|i| format!("#{}", i.number))
        .unwrap_or_default();
    render_title_bar(frame, title_area, &format!("Edit issue  {}", issue_ref), "");

    let mode_hint = if app.input_mode == InputMode::Insert {
        "-- INSERT --  Esc normal mode  Tab switch field"
    } else {
        "i insert  Tab/j/k switch field  Enter save  ? help  q cancel"
    };
    render_status_bar(frame, status_area, mode_hint, app);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(4)])
        .split(content_area);

    let title_focused = app.edit_focus == EditFocus::Title;
    let title_block = block_with_focus("Title", title_focused);
    let title_inner = title_block.inner(chunks[0]);
    frame.render_widget(title_block, chunks[0]);
    frame.render_widget(&app.edit_title, title_inner);

    let body_focused = app.edit_focus == EditFocus::Body;
    let body_block = block_with_focus("Description", body_focused);
    let body_inner = body_block.inner(chunks[1]);
    frame.render_widget(body_block, chunks[1]);
    frame.render_widget(&app.edit_body, body_inner);
}
