use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, Borders, Clear, List, ListItem, Paragraph},
};

use crate::app::{App, PrDiffOverlay, PrDiffRow, pr_diff_file_lines};
use crate::github::types::Issue;
use crate::ui::common::{base_layout, centered_rect_fixed, render_status_bar, render_title_bar};

/// Renders the current file's diff rows (one file shown at a time), interleaving
/// existing/pending comment threads. Built from `app.pr_diff_rows()` — the single
/// source of truth shared with the cursor/scroll math in app.rs, so they can't drift.
fn build_diff_rows_styled(app: &App) -> Vec<Line<'static>> {
    let file_header = Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD);
    let path_header = Style::default().fg(Color::White).add_modifier(Modifier::BOLD);
    let hunk_header = Style::default().fg(Color::Magenta);
    let added = Style::default().fg(Color::Green);
    let removed = Style::default().fg(Color::Red);
    let context = Style::default().fg(Color::DarkGray);
    let cursor_bg = Style::default().bg(Color::DarkGray).add_modifier(Modifier::BOLD);
    let posted_header = Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD);
    let pending_header = Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD);
    let comment_body = Style::default().fg(Color::White);

    let idx = app.pr_diff_file_state.selected().unwrap_or(0);
    let lines = pr_diff_file_lines(&app.pr_diff, &app.pr_diff_files, idx);
    let in_selection = |i: u16| match app.pr_diff_visual_anchor {
        Some(anchor) => i >= anchor.min(app.pr_diff_cursor) && i <= anchor.max(app.pr_diff_cursor),
        None => i == app.pr_diff_cursor,
    };

    app.pr_diff_rows()
        .into_iter()
        .map(|row| match row {
            PrDiffRow::Source(i) => {
                let line = lines.get(i as usize).copied().unwrap_or("");
                let mut style = if line.starts_with("diff --git") {
                    file_header
                } else if line.starts_with("+++") || line.starts_with("---") {
                    path_header
                } else if line.starts_with("@@") {
                    hunk_header
                } else if line.starts_with('+') {
                    added
                } else if line.starts_with('-') {
                    removed
                } else {
                    context
                };
                if in_selection(i) {
                    style = style.patch(cursor_bg);
                }
                Line::from(Span::styled(line.to_string(), style))
            }
            PrDiffRow::CommentHeader { author, pending, created_at } => {
                let style = if pending { pending_header } else { posted_header };
                let label = if pending {
                    format!("  ● pending — {}", author)
                } else {
                    format!("  💬 {}  {}", author, Issue::short_date(&created_at))
                };
                Line::from(Span::styled(label, style))
            }
            PrDiffRow::CommentBody(text) => {
                Line::from(Span::styled(format!("    {}", text), comment_body))
            }
            PrDiffRow::CommentBlank => Line::from(""),
        })
        .collect()
}

pub(crate) fn render_pr_diff_view(frame: &mut Frame, app: &App) {
    let area = frame.area();
    let (title_area, content_area, status_area) = base_layout(area);

    let issue = match &app.current_issue {
        Some(i) => i,
        None => return,
    };
    let file_pos = if app.pr_diff_files.is_empty() {
        String::new()
    } else {
        let idx = app.pr_diff_file_state.selected().unwrap_or(0);
        format!("[{}/{}] {}", idx + 1, app.pr_diff_files.len(), app.pr_diff_files[idx].path)
    };
    render_title_bar(
        frame,
        title_area,
        &format!("PR #{} — {}", issue.number, issue.title),
        &file_pos,
    );

    let (diff_area, file_area) = if app.pr_diff_files.is_empty() {
        (content_area, None)
    } else {
        let panel_height = (app.pr_diff_files.len() as u16 + 2).min(8);
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(0), Constraint::Length(panel_height)])
            .split(content_area);
        (chunks[0], Some(chunks[1]))
    };

    let lines = build_diff_rows_styled(app);
    let para = Paragraph::new(Text::from(lines))
        .block(Block::default().borders(Borders::ALL))
        .scroll((app.pr_diff_scroll, 0));
    frame.render_widget(para, diff_area);

    if let Some(file_area) = file_area {
        let dim = Style::default().fg(Color::DarkGray);
        let green = Style::default().fg(Color::Green);
        let red = Style::default().fg(Color::Red);
        let items: Vec<ListItem> = app
            .pr_diff_files
            .iter()
            .map(|f| {
                let viewed = app.pr_viewed_files.get(&f.path).copied().unwrap_or(false);
                let check = if viewed {
                    Span::styled("✓ ", Style::default().fg(Color::Green))
                } else {
                    Span::raw("  ")
                };
                ListItem::new(Line::from(vec![
                    check,
                    Span::raw(format!("{}  ", f.path)),
                    Span::styled(format!("+{} ", f.additions), green),
                    Span::styled(format!("-{}", f.deletions), red),
                ]))
            })
            .collect();
        let border_style = if app.pr_diff_files_focused {
            Style::default().fg(Color::Cyan)
        } else {
            dim
        };
        let list = List::new(items)
            .block(
                Block::default()
                    .title(format!(" Files Changed ({}) — Tab to focus ", app.pr_diff_files.len()))
                    .borders(Borders::ALL)
                    .border_style(border_style),
            )
            .highlight_style(Style::default().bg(Color::DarkGray).add_modifier(Modifier::BOLD))
            .highlight_symbol("▶ ");
        let mut state = app.pr_diff_file_state.clone();
        frame.render_stateful_widget(list, file_area, &mut state);
    }

    let hint = if app.pr_diff_files_focused {
        "j/k select file  v toggle viewed  Ctrl+d/u jump 5  g/G first/last  Enter/Tab back to diff  Backspace back"
    } else if app.pr_diff_visual_anchor.is_some() {
        "j/k extend selection  c comment range  v/Esc cancel  [[q/]]q prev/next file"
    } else {
        "j/k move  v select  c comment  D delete pending  R submit review  Tab files  Backspace back"
    };
    render_status_bar(frame, status_area, hint, app);

    match app.pr_diff_overlay {
        PrDiffOverlay::None => {}
        PrDiffOverlay::Comment => render_pr_comment_overlay(frame, app),
        PrDiffOverlay::Review => render_pr_review_modal(frame, app),
    }
}

fn render_pr_comment_overlay(frame: &mut Frame, app: &App) {
    let area = centered_rect_fixed(65, 12, frame.area());
    frame.render_widget(Clear, area);

    let mode = if app.pr_comment_insert { "-- INSERT -- " } else { "NORMAL" };
    let block = Block::default()
        .title(format!(" Comment on selected line(s)  {}  Esc normal · i insert · Ctrl+s queue · Backspace cancel ", mode))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan))
        .style(Style::default().bg(Color::Black));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    frame.render_widget(&app.pr_comment_input, inner);
}

fn render_pr_review_modal(frame: &mut Frame, app: &App) {
    let area = centered_rect_fixed(65, 16, frame.area());
    frame.render_widget(Clear, area);

    let outer = Block::default()
        .title(format!(
            " Submit Review — {} pending comment(s) — Tab switch · Ctrl+s submit · Backspace cancel ",
            app.pr_pending_comments.len()
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan))
        .style(Style::default().bg(Color::Black));
    let inner = outer.inner(area);
    frame.render_widget(outer, area);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(5), Constraint::Min(0)])
        .split(inner);

    let verdict_focused = !app.pr_review_body_focused;
    let options = ["Comment", "Approve", "Request changes"];
    let items: Vec<ListItem> = options.iter().map(|o| ListItem::new(Line::from(*o))).collect();
    let list = List::new(items)
        .block(
            Block::default()
                .title(" Verdict ")
                .borders(Borders::ALL)
                .border_style(if verdict_focused { Style::default().fg(Color::Cyan) } else { Style::default().fg(Color::DarkGray) }),
        )
        .highlight_style(Style::default().bg(Color::DarkGray).add_modifier(Modifier::BOLD))
        .highlight_symbol("▶ ");
    let mut state = app.pr_review_event_state.clone();
    frame.render_stateful_widget(list, chunks[0], &mut state);

    let body_mode = if app.pr_review_body_insert { "-- INSERT -- " } else { "NORMAL" };
    let body_block = Block::default()
        .title(format!(" Review body (optional)  {} ", body_mode))
        .borders(Borders::ALL)
        .border_style(if app.pr_review_body_focused { Style::default().fg(Color::Cyan) } else { Style::default().fg(Color::DarkGray) });
    let body_inner = body_block.inner(chunks[1]);
    frame.render_widget(body_block, chunks[1]);
    frame.render_widget(&app.pr_review_body, body_inner);
}
