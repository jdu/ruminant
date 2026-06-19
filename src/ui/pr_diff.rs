use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, Borders, Clear, List, ListItem, Paragraph, Wrap},
};

use crate::app::{App, PrDiffCommentEntry, PrDiffFocus, PrDiffOverlay, PrDiffRow, pr_diff_file_lines, word_wrap, wrap_width};
use crate::github::types::Issue;
use crate::ui::common::{base_layout, centered_rect_fixed, render_status_bar, render_title_bar};

/// Renders the current file's diff rows (one file shown at a time). Built
/// from `app.pr_diff_rows()` — the single source of truth shared with the
/// cursor/scroll math in app.rs, so they can't drift. Each source line is
/// prefixed with the original (old) and new file line numbers, then a
/// one-column gutter block when it has a comment thread or local annotation
/// attached — see `App::pr_diff_comments_by_line` — so the actual content
/// lives in the side panel instead of inline.
fn build_diff_rows_styled(app: &App) -> Vec<Line<'static>> {
    let file_header = Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD);
    let path_header = Style::default().fg(Color::White).add_modifier(Modifier::BOLD);
    let hunk_header = Style::default().fg(Color::Magenta);
    let added = Style::default().fg(Color::Green);
    let removed = Style::default().fg(Color::Red);
    let context = Style::default().fg(Color::DarkGray);
    let cursor_bg = Style::default().bg(Color::DarkGray).add_modifier(Modifier::BOLD);
    let line_no_style = Style::default().fg(Color::DarkGray);

    let idx = app.pr_diff_file_state.selected().unwrap_or(0);
    let lines = pr_diff_file_lines(&app.pr_diff, &app.pr_diff_files, idx);
    let in_selection = |i: u16| match app.pr_diff_visual_anchor {
        Some(anchor) => i >= anchor.min(app.pr_diff_cursor) && i <= anchor.max(app.pr_diff_cursor),
        None => i == app.pr_diff_cursor,
    };
    let comments_by_line = app.pr_diff_comments_by_line();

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
                let pos = app.pr_diff_line_positions.get(i as usize).copied().flatten();
                let old_str = pos.and_then(|p| p.old_line).map(|n| n.to_string()).unwrap_or_default();
                let new_str = pos.and_then(|p| p.new_line).map(|n| n.to_string()).unwrap_or_default();
                let line_no = Span::styled(format!("{:>5} {:>5} ", old_str, new_str), line_no_style);
                let gutter = match comments_by_line.get(&i) {
                    Some(entries) if entries.iter().any(|e| matches!(e, PrDiffCommentEntry::Pending(_))) => {
                        Span::styled("▌", Style::default().fg(Color::Yellow))
                    }
                    Some(entries) if entries.iter().any(|e| matches!(e, PrDiffCommentEntry::Existing(_))) => {
                        Span::styled("▌", Style::default().fg(Color::Cyan))
                    }
                    Some(_) => Span::styled("▌", Style::default().fg(Color::Green)),
                    None => Span::raw(" "),
                };
                Line::from(vec![line_no, gutter, Span::styled(line.to_string(), style)])
            }
            PrDiffRow::Blank => Line::from(""),
        })
        .collect()
}

/// Renders whichever comment entries are attached to the line the cursor is
/// currently on — empty when there are none, so moving off a highlighted
/// line clears the panel.
fn render_pr_diff_comment_panel(frame: &mut Frame, area: Rect, app: &App) {
    let posted_header = Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD);
    let pending_header = Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD);
    let note_header = Style::default().fg(Color::Green).add_modifier(Modifier::BOLD);
    let comment_body = Style::default().fg(Color::White);
    let dim = Style::default().fg(Color::DarkGray);

    let panel_focused = app.pr_diff_focus == PrDiffFocus::Comments;
    let border_style = if panel_focused { Style::default().fg(Color::Cyan) } else { dim };
    let title = if panel_focused { " Comments — Tab to focus diff " } else { " Comments " };
    let block = Block::default().title(title).borders(Borders::ALL).border_style(border_style);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let by_line = app.pr_diff_comments_by_line();
    let entries = by_line.get(&app.pr_diff_cursor);
    let selected = app.pr_comment_panel_state.selected().unwrap_or(0);

    let mut lines: Vec<Line<'static>> = vec![];
    match entries {
        None => {
            lines.push(Line::from(Span::styled("No comments on this line", dim)));
        }
        Some(entries) => {
            for (i, entry) in entries.iter().enumerate() {
                let marker = if panel_focused && i == selected { "▶ " } else { "  " };
                match entry {
                    PrDiffCommentEntry::Existing(c) => {
                        lines.push(Line::from(vec![
                            Span::raw(marker),
                            Span::styled(
                                format!("💬 {}  {}", c.user.login, Issue::short_date(&c.created_at)),
                                posted_header,
                            ),
                        ]));
                        if c.body.trim().is_empty() {
                            lines.push(Line::from(Span::styled("    (empty)", dim)));
                        } else {
                            for wl in word_wrap(&c.body, wrap_width(inner.width, 2)) {
                                lines.push(Line::from(Span::styled(format!("    {}", wl), comment_body)));
                            }
                        }
                    }
                    PrDiffCommentEntry::Pending(p) => {
                        lines.push(Line::from(vec![Span::raw(marker), Span::styled("● pending — you", pending_header)]));
                        for wl in word_wrap(&p.body, wrap_width(inner.width, 2)) {
                            lines.push(Line::from(Span::styled(format!("    {}", wl), comment_body)));
                        }
                    }
                    PrDiffCommentEntry::Note(_, n) => {
                        lines.push(Line::from(vec![
                            Span::raw(marker),
                            Span::styled(format!("📝 note  {}", Issue::short_date(&n.created_at)), note_header),
                        ]));
                        for wl in word_wrap(&n.text, wrap_width(inner.width, 2)) {
                            lines.push(Line::from(Span::styled(format!("    {}", wl), comment_body)));
                        }
                    }
                }
                lines.push(Line::from(""));
            }
        }
    }

    frame.render_widget(Paragraph::new(Text::from(lines)).wrap(Wrap { trim: false }), inner);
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

    let main_chunks = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(40), Constraint::Length(36)])
        .split(content_area);
    let (main_area, panel_area) = (main_chunks[0], main_chunks[1]);

    let (diff_area, file_area) = if app.pr_diff_files.is_empty() {
        (main_area, None)
    } else {
        let panel_height = (app.pr_diff_files.len() as u16 + 2).min(8);
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(0), Constraint::Length(panel_height)])
            .split(main_area);
        (chunks[0], Some(chunks[1]))
    };

    let lines = build_diff_rows_styled(app);
    let para = Paragraph::new(Text::from(lines))
        .block(Block::default().borders(Borders::ALL))
        .scroll((app.pr_diff_scroll, 0));
    frame.render_widget(para, diff_area);

    render_pr_diff_comment_panel(frame, panel_area, app);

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
        let border_style = if app.pr_diff_focus == PrDiffFocus::Files {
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

    let hint = if app.pr_diff_focus == PrDiffFocus::Files {
        "j/k select file  v toggle viewed  Ctrl+d/u jump 5  g/G first/last  Enter/Tab back to diff  Backspace back"
    } else if app.pr_diff_focus == PrDiffFocus::Comments {
        "j/k select entry  Enter edit note  Tab back to diff  Backspace back"
    } else if app.pr_diff_visual_anchor.is_some() {
        "j/k extend selection  c comment range  a note range  v/Esc cancel  [[q/]]q prev/next file"
    } else {
        "j/k move  v select  c comment  a note  A PR note  n all notes  D delete pending/note  R submit review  Tab panel  Backspace back"
    };
    render_status_bar(frame, status_area, hint, app);

    match app.pr_diff_overlay {
        PrDiffOverlay::None => {}
        PrDiffOverlay::Comment => render_pr_comment_overlay(frame, app),
        PrDiffOverlay::Review => render_pr_review_modal(frame, app),
        PrDiffOverlay::Note => render_pr_note_overlay(frame, app),
        PrDiffOverlay::AllNotes => render_pr_notes_browser(frame, app),
    }
}

fn render_pr_notes_browser(frame: &mut Frame, app: &App) {
    let area = centered_rect_fixed(76, 20, frame.area());
    frame.render_widget(Clear, area);

    let indices = app.pr_diff_all_note_indices();
    let block = Block::default()
        .title(format!(
            " All Notes ({}) — Enter jump/edit · e edit · D delete · Backspace close ",
            indices.len()
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Green))
        .style(Style::default().bg(Color::Black));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if indices.is_empty() {
        let dim = Style::default().fg(Color::DarkGray);
        frame.render_widget(
            Paragraph::new("No notes yet — press a to annotate a line, A for a general PR note.").style(dim),
            inner,
        );
        return;
    }

    let location_style = Style::default().fg(Color::Cyan);
    let snippet_style = Style::default().fg(Color::White);
    let items: Vec<ListItem> = indices
        .iter()
        .map(|&idx| {
            let n = &app.diff_notes[idx];
            let location = match (&n.path, n.line) {
                (Some(path), Some(line)) => format!("{}:{}", path, line),
                _ => "(general PR note)".to_string(),
            };
            let snippet = n.text.lines().next().unwrap_or("").to_string();
            ListItem::new(Line::from(vec![
                Span::styled(format!("{:<40} ", location), location_style),
                Span::styled(snippet, snippet_style),
            ]))
        })
        .collect();

    let list = List::new(items)
        .highlight_style(Style::default().bg(Color::DarkGray).add_modifier(Modifier::BOLD))
        .highlight_symbol("▶ ");
    let mut state = app.pr_notes_browser_state.clone();
    frame.render_stateful_widget(list, inner, &mut state);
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

fn render_pr_note_overlay(frame: &mut Frame, app: &App) {
    let area = centered_rect_fixed(65, 12, frame.area());
    frame.render_widget(Clear, area);

    let mode = if app.pr_note_insert { "-- INSERT -- " } else { "NORMAL" };
    let label = if app.pr_note_editing.is_some() { "Edit local annotation" } else { "Local annotation — not part of the review" };
    let block = Block::default()
        .title(format!(" {}  {}  Esc normal · i insert · Ctrl+s save · Backspace cancel ", label, mode))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Green))
        .style(Style::default().bg(Color::Black));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    frame.render_widget(&app.pr_note_input, inner);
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
