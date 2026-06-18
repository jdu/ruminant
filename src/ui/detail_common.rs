//! Content shared by the issue detail and PR detail screens — building the
//! scrollable document and the inline edit overlays. Neither this module nor
//! `App::compute_layout` (in `app.rs`) branches on issue-vs-PR: PR-only
//! sections (reviews/checks summary, review comments, PR-only timeline event
//! kinds) are simply absent from the data when the current issue isn't a PR.
//!
//! `build_issue_document` (rendering) and `App::compute_layout` (cursor/scroll
//! bounds) must stay in lockstep: same sections, same order, same wrap
//! widths. See the module-level note in `app.rs` near `compute_layout`.

use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, Borders, Clear, List, ListItem, Paragraph},
};

use crate::app::{
    App, SubIssueRow, word_wrap, wrap_width, pack_metadata_items, DETAIL_BOTTOM_PADDING,
    summarize_reviews, summarize_checks, review_summary_item_texts, check_summary_item_texts,
    pr_review_threads,
};
use crate::github::types::{Issue, ProjectFieldType, TimelineEventKind};
use crate::ui::common::{centered_rect, centered_rect_fixed, hex_to_color, highlight_cursor, label_span, sep_line};

fn build_sub_issue_line(row: &SubIssueRow, is_cursor: bool) -> Line<'static> {
    let dim = Style::default().fg(Color::DarkGray);
    let green = Style::default().fg(Color::Green);
    let red = Style::default().fg(Color::Red);

    // Build ASCII tree prefix
    let mut prefix = String::new();
    for &continues in &row.parent_continues {
        prefix.push_str(if continues { "│  " } else { "   " });
    }
    if row.depth > 0 || !row.parent_continues.is_empty() {
        prefix.push_str(if row.is_last_child { "└── " } else { "├── " });
    } else {
        prefix.push_str(if row.is_last_child { "└── " } else { "├── " });
    }

    let state_dot = if row.state == "open" {
        Span::styled("● ", green)
    } else {
        Span::styled("○ ", red)
    };

    let number_span = Span::styled(format!("#{} ", row.number), dim);
    let title_style = if is_cursor {
        Style::default().fg(Color::White).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::White)
    };
    let title_span = Span::styled(row.title.clone(), title_style);

    let hint = if is_cursor {
        Span::styled(" [Enter to open]", Style::default().fg(Color::Cyan))
    } else {
        Span::raw("")
    };

    Line::from(vec![
        Span::raw(prefix),
        state_dot,
        number_span,
        title_span,
        hint,
    ])
}

pub(crate) fn build_issue_document(app: &App, width: u16, cursor: u16) -> Vec<Line<'static>> {
    let issue = match &app.current_issue {
        Some(i) => i,
        None => return vec![],
    };
    let dim = Style::default().fg(Color::DarkGray);
    let white = Style::default().fg(Color::White);
    let green = Style::default().fg(Color::Green);
    let red = Style::default().fg(Color::Red);
    let yellow = Style::default().fg(Color::Yellow);

    let mut lines: Vec<Line<'static>> = vec![];
    let mut lnum = 0u16;

    macro_rules! push {
        ($line:expr) => {{
            let l: Line<'static> = $line;
            lines.push(highlight_cursor(l, lnum, cursor));
            lnum += 1;
        }};
    }

    // ── Title (line 0, editable) ──
    let title_indicator = match app.detail_layout.section_at(cursor) {
        crate::app::DocSection::Title => {
            Span::styled(" [title] ", Style::default().fg(Color::Cyan))
        }
        _ => Span::raw(""),
    };
    push!(Line::from(vec![
        Span::styled(
            format!("#{} ", issue.number),
            Style::default().fg(Color::Yellow),
        ),
        Span::styled(
            issue.title.clone(),
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ),
        title_indicator,
    ]));

    // ── Metadata ──
    push!(Line::from(vec![
        Span::styled("@", dim),
        Span::styled(
            issue.user.login.clone(),
            white.add_modifier(Modifier::BOLD),
        ),
        Span::styled("  ·  opened ", dim),
        Span::raw(Issue::short_date(&issue.created_at).to_string()),
        Span::styled("  ·  updated ", dim),
        Span::raw(Issue::short_date(&issue.updated_at).to_string()),
        Span::styled("  ·  ", dim),
        if issue.state == "open" {
            Span::styled("● open", green)
        } else {
            Span::styled("○ closed", red)
        },
    ]));

    if !issue.assignees.is_empty() {
        let widths: Vec<usize> = issue.assignees.iter().map(|u| u.login.len() + 2).collect();
        let packed = pack_metadata_items(12, &widths, wrap_width(width, 0));
        for (i, group) in packed.iter().enumerate() {
            let prefix = if i == 0 { Span::styled("Assignees:  ", dim) } else { Span::raw(" ".repeat(12)) };
            let names = group.iter().map(|&idx| issue.assignees[idx].login.as_str()).collect::<Vec<_>>().join(", ");
            push!(Line::from(vec![prefix, Span::raw(names)]));
        }
    }

    if !issue.labels.is_empty() {
        let widths: Vec<usize> = issue.labels.iter().map(|l| l.name.len() + 3).collect();
        let packed = pack_metadata_items(12, &widths, wrap_width(width, 0));
        for (i, group) in packed.iter().enumerate() {
            let mut label_spans: Vec<Span<'static>> =
                vec![if i == 0 { Span::styled("Labels:     ", dim) } else { Span::raw(" ".repeat(12)) }];
            for &idx in group {
                label_spans.push(label_span(&issue.labels[idx]));
                label_spans.push(Span::raw(" "));
            }
            push!(Line::from(label_spans));
        }
    }

    if let Some(summary) = summarize_reviews(&app.pr_reviews) {
        let items = review_summary_item_texts(&summary);
        let widths: Vec<usize> = items.iter().map(|s| s.len()).collect();
        let packed = pack_metadata_items(12, &widths, wrap_width(width, 0));
        let approved_end = summary.approved.len();
        let changes_end = approved_end + summary.changes_requested.len();
        for (i, group) in packed.iter().enumerate() {
            let mut spans: Vec<Span<'static>> =
                vec![if i == 0 { Span::styled("Reviews:    ", dim) } else { Span::raw(" ".repeat(12)) }];
            for &idx in group {
                let style = if idx < approved_end {
                    green
                } else if idx < changes_end {
                    red
                } else {
                    dim
                };
                spans.push(Span::styled(items[idx].clone(), style));
            }
            push!(Line::from(spans));
        }
    }

    if let Some(summary) = summarize_checks(&app.pr_checks) {
        let items = check_summary_item_texts(&summary);
        let widths: Vec<usize> = items.iter().map(|s| s.len()).collect();
        let packed = pack_metadata_items(12, &widths, wrap_width(width, 0));
        // Item order is [success?][pending?][failing...] — only present
        // categories occupy a slot, matching `check_summary_item_texts`.
        let success_idx = if summary.success > 0 { Some(0) } else { None };
        let pending_idx = if summary.pending > 0 { Some(success_idx.is_some() as usize) } else { None };
        let failing_start = success_idx.is_some() as usize + pending_idx.is_some() as usize;
        for (i, group) in packed.iter().enumerate() {
            let mut spans: Vec<Span<'static>> =
                vec![if i == 0 { Span::styled("Checks:     ", dim) } else { Span::raw(" ".repeat(12)) }];
            for &idx in group {
                let style = if Some(idx) == success_idx {
                    green
                } else if Some(idx) == pending_idx {
                    yellow
                } else if idx >= failing_start {
                    red
                } else {
                    white
                };
                spans.push(Span::styled(items[idx].clone(), style));
            }
            push!(Line::from(spans));
        }
    }

    push!(Line::from(""));

    // ── Project fields ──
    if !app.project_fields.is_empty() {
        push!(sep_line("Project Fields", width));
        for field in &app.project_fields {
            push!(Line::from(vec![
                Span::styled(format!("  {:<22}", field.name), dim),
                Span::styled(field.value.clone(), white),
                Span::styled(
                    match field.field_type {
                        ProjectFieldType::SingleSelect => "  ≡",
                        ProjectFieldType::Text => "  T",
                        ProjectFieldType::Number => "  #",
                        ProjectFieldType::Date => "  D",
                        ProjectFieldType::Iteration => "  ↺",
                    },
                    dim,
                ),
            ]));
        }
        push!(Line::from(""));
    }

    // ── Description ──
    push!(sep_line("Description", width));
    let body = issue.body.as_deref().unwrap_or("");
    if body.trim().is_empty() {
        push!(Line::from(Span::styled("  (No description)", dim)));
    } else {
        for wline in word_wrap(body, wrap_width(width, 2)) {
            push!(Line::from(format!("  {}", wline)));
        }
    }
    push!(Line::from(""));

    // ── Sub-issues ──
    if app.sub_issues_loading {
        push!(sep_line("Sub-issues", width));
        push!(Line::from(Span::styled("  Loading…", dim)));
        push!(Line::from(""));
    } else {
        let sub_rows = app.build_sub_issue_rows();
        if !sub_rows.is_empty() {
            push!(sep_line(&format!("Sub-issues ({})", sub_rows.len()), width));
            for (row_idx, row) in sub_rows.iter().enumerate() {
                let is_cursor = app.detail_layout.sub_issue_lines.get(row_idx).copied() == Some(lnum);
                push!(build_sub_issue_line(row, is_cursor));
            }
            push!(Line::from(""));
        }
    }

    // ── Review Comments ──
    let review_threads = pr_review_threads(&app.pr_review_comments);
    if !review_threads.is_empty() {
        push!(sep_line(&format!("Review Comments  ({} threads)", review_threads.len()), width));
        for (path, line, thread_comments) in &review_threads {
            for wl in word_wrap(&format!("{}:{}", path, line), wrap_width(width, 2)) {
                push!(Line::from(Span::styled(format!("  {}", wl), dim)));
            }
            for c in thread_comments {
                let date = Issue::short_date(&c.created_at).to_string();
                push!(Line::from(Span::styled(
                    format!("    {}  {}", c.user.login, date),
                    white,
                )));
                if c.body.trim().is_empty() {
                    push!(Line::from(Span::styled("      (empty)", dim)));
                } else {
                    for wl in word_wrap(&c.body, wrap_width(width, 6)) {
                        push!(Line::from(format!("      {}", wl)));
                    }
                }
            }
            push!(Line::from(""));
        }
    }

    // ── Activity ──
    if !app.timeline.is_empty() {
        let comment_count = app
            .timeline
            .iter()
            .filter(|e| matches!(e.kind, TimelineEventKind::Comment { .. }))
            .count();
        let review_count = app
            .timeline
            .iter()
            .filter(|e| matches!(e.kind, TimelineEventKind::Reviewed { .. }))
            .count();
        let activity_title = match (comment_count, review_count) {
            (0, 0) => "Activity".to_string(),
            (c, 0) => format!("Activity  ({} comments)", c),
            (0, r) => format!("Activity  ({} reviews)", r),
            (c, r) => format!("Activity  ({} comments, {} reviews)", c, r),
        };
        push!(sep_line(&activity_title, width));

        for event in &app.timeline {
            let date = Issue::short_date(&event.created_at).to_string();
            match &event.kind {
                TimelineEventKind::Comment { body, .. } => {
                    push!(Line::from(vec![
                        Span::styled("●", Style::default().fg(Color::Cyan)),
                        Span::raw("  "),
                        Span::styled("@", dim),
                        Span::styled(
                            event.actor.clone(),
                            white.add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(format!("  ·  {}", date), dim),
                    ]));
                    if body.trim().is_empty() {
                        push!(Line::from(Span::styled("   (empty)", dim)));
                    } else {
                        for wline in word_wrap(body, wrap_width(width, 3)) {
                            push!(Line::from(format!("   {}", wline)));
                        }
                    }
                    push!(Line::from(""));
                }
                TimelineEventKind::CrossReferenced { number, title, is_pr } => {
                    let kind = if *is_pr { "PR" } else { "issue" };
                    push!(Line::from(vec![
                        Span::styled("◈", Style::default().fg(Color::Yellow)),
                        Span::raw("  "),
                        Span::styled(
                            format!("{} #{}", kind, number),
                            Style::default().fg(Color::Yellow),
                        ),
                        Span::styled(
                            format!(" referenced by @{}  ·  {}", event.actor, date),
                            dim,
                        ),
                    ]));
                    if !title.is_empty() {
                        for wl in word_wrap(&format!("\"{}\"", title), wrap_width(width, 3)) {
                            push!(Line::from(Span::styled(format!("   {}", wl), dim)));
                        }
                    }
                    push!(Line::from(""));
                }
                TimelineEventKind::Connected { number, title } => {
                    push!(Line::from(vec![
                        Span::styled("⬡", Style::default().fg(Color::Magenta)),
                        Span::raw("  "),
                        Span::styled(
                            format!("PR #{}", number),
                            Style::default().fg(Color::Magenta),
                        ),
                        Span::styled(
                            format!(" linked by @{}  ·  {}", event.actor, date),
                            dim,
                        ),
                    ]));
                    if !title.is_empty() {
                        for wl in word_wrap(&format!("\"{}\"", title), wrap_width(width, 3)) {
                            push!(Line::from(Span::styled(format!("   {}", wl), dim)));
                        }
                    }
                    push!(Line::from(""));
                }
                TimelineEventKind::Closed => {
                    push!(Line::from(vec![
                        Span::styled("○", red),
                        Span::styled(
                            format!("  @{} closed  ·  {}", event.actor, date),
                            dim,
                        ),
                    ]));
                    push!(Line::from(""));
                }
                TimelineEventKind::Reopened => {
                    push!(Line::from(vec![
                        Span::styled("●", green),
                        Span::styled(
                            format!("  @{} reopened  ·  {}", event.actor, date),
                            dim,
                        ),
                    ]));
                    push!(Line::from(""));
                }
                TimelineEventKind::Merged => {
                    push!(Line::from(vec![
                        Span::styled("⬡", Style::default().fg(Color::Magenta)),
                        Span::styled(
                            format!("  @{} merged  ·  {}", event.actor, date),
                            dim,
                        ),
                    ]));
                    push!(Line::from(""));
                }
                TimelineEventKind::Assigned { to } => {
                    push!(Line::from(Span::styled(
                        format!("→  @{} assigned @{}  ·  {}", event.actor, to, date),
                        dim,
                    )));
                }
                TimelineEventKind::Unassigned { from } => {
                    push!(Line::from(Span::styled(
                        format!("←  @{} unassigned @{}  ·  {}", event.actor, from, date),
                        dim,
                    )));
                }
                TimelineEventKind::Labeled { name, color } => {
                    let lbl_color = hex_to_color(color);
                    push!(Line::from(vec![
                        Span::styled(format!("⊕  @{} labeled  ", event.actor), dim),
                        Span::styled(
                            format!(" {} ", name),
                            Style::default().fg(Color::Black).bg(lbl_color),
                        ),
                        Span::styled(format!("  ·  {}", date), dim),
                    ]));
                }
                TimelineEventKind::Unlabeled { name } => {
                    push!(Line::from(Span::styled(
                        format!("⊖  @{} removed label {}  ·  {}", event.actor, name, date),
                        dim,
                    )));
                }
                TimelineEventKind::Reviewed { state, body } => {
                    let (icon, state_label, state_style) = match state.as_str() {
                        "APPROVED" => ("✓", "approved", green),
                        "CHANGES_REQUESTED" => ("✗", "requested changes", red),
                        _ => ("◎", "reviewed", dim),
                    };
                    push!(Line::from(vec![
                        Span::styled(icon, state_style),
                        Span::raw("  "),
                        Span::styled("@", dim),
                        Span::styled(event.actor.clone(), white.add_modifier(Modifier::BOLD)),
                        Span::styled(format!("  {}  ·  {}", state_label, date), dim),
                    ]));
                    if !body.trim().is_empty() {
                        for wline in word_wrap(body, wrap_width(width, 3)) {
                            push!(Line::from(format!("   {}", wline)));
                        }
                    }
                    push!(Line::from(""));
                }
                TimelineEventKind::ReviewRequested { reviewer } => {
                    push!(Line::from(Span::styled(
                        format!("→  @{} requested review from @{}  ·  {}", event.actor, reviewer, date),
                        dim,
                    )));
                }
            }
        }
    }

    for _ in 0..DETAIL_BOTTOM_PADDING {
        push!(Line::from(""));
    }

    lines
}

// ── Inline edit renderers ─────────────────────────────────────────────────────

pub(crate) fn render_title_inline(frame: &mut Frame, area: Rect, app: &App) {
    let title_area = Rect { height: 3.min(area.height), ..area };
    let mode = if app.detail_overlay_insert { "-- INSERT -- " } else { "NORMAL" };
    let block = Block::default()
        .title(format!(" Edit Title  {}  Esc normal · Ctrl+s save · Backspace cancel ", mode))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan));
    let inner = block.inner(title_area);
    frame.render_widget(block, title_area);
    frame.render_widget(&app.edit_title, inner);
}

pub(crate) fn render_body_inline(frame: &mut Frame, area: Rect, app: &App) {
    // Outer border — same as the normal document box.
    let outer = Block::default().borders(Borders::ALL);
    let inner = outer.inner(area);
    frame.render_widget(outer, area);
    if inner.height == 0 {
        return;
    }

    // Build the full document without cursor highlighting so we can slice it.
    let width = inner.width;
    let all_lines = build_issue_document(app, width, u16::MAX);

    let body_start = app.detail_layout.body_start as usize;
    let body_end = app.detail_layout.body_end as usize;
    let footer_start = (body_end + 2).min(all_lines.len());

    let header: Vec<Line<'static>> = all_lines[..body_start.min(all_lines.len())].to_vec();
    let footer: Vec<Line<'static>> = all_lines[footer_start..].to_vec();

    // How many header lines are visible after applying the current scroll offset.
    let hdr_total = header.len() as u16;
    let hdr_scroll = app.detail_scroll.min(hdr_total);
    let visible_hdr = hdr_total.saturating_sub(hdr_scroll).min(inner.height.saturating_sub(3));

    // Give the textarea the remaining height, with a small footer peek if there's room.
    let remaining = inner.height.saturating_sub(visible_hdr);
    let visible_ftr = if remaining > 6 {
        (footer.len() as u16).min(4)
    } else {
        0
    };
    let textarea_h = remaining.saturating_sub(visible_ftr).max(1);

    // Build split layout inside the outer block.
    let mut constraints = vec![];
    if visible_hdr > 0 {
        constraints.push(Constraint::Length(visible_hdr));
    }
    constraints.push(Constraint::Length(textarea_h));
    if visible_ftr > 0 {
        constraints.push(Constraint::Length(visible_ftr));
    }
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(inner);

    let mut ci = 0usize;

    if visible_hdr > 0 {
        frame.render_widget(
            Paragraph::new(Text::from(header)).scroll((hdr_scroll, 0)),
            chunks[ci],
        );
        ci += 1;
    }

    let mode = if app.detail_overlay_insert { "-- INSERT -- " } else { "NORMAL" };
    let ta_block = Block::default()
        .title(format!(" {}  Esc normal · i insert · Ctrl+s save · Backspace cancel ", mode))
        .borders(Borders::TOP)
        .border_style(Style::default().fg(Color::Cyan));
    let ta_inner = ta_block.inner(chunks[ci]);
    frame.render_widget(ta_block, chunks[ci]);
    frame.render_widget(&app.edit_body, ta_inner);
    ci += 1;

    if visible_ftr > 0 {
        frame.render_widget(
            Paragraph::new(Text::from(footer))
                .style(Style::default().fg(Color::DarkGray)),
            chunks[ci],
        );
    }
}

pub(crate) fn render_field_overlay(frame: &mut Frame, app: &App) {
    let idx = app.detail_field_idx;
    let field = match app.project_fields.get(idx) {
        Some(f) => f,
        None => return,
    };

    match field.field_type {
        ProjectFieldType::SingleSelect | ProjectFieldType::Iteration => {
            let height = ((field.options.len() as u16) + 4).min(frame.area().height.saturating_sub(4));
            let area = centered_rect_fixed(60, height, frame.area());
            frame.render_widget(Clear, area);

            let items: Vec<ListItem> = field
                .options
                .iter()
                .map(|opt| {
                    let is_current = field
                        .current_option_id
                        .as_ref()
                        .map(|id| id == &opt.id)
                        .unwrap_or(false);
                    let style = if is_current {
                        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(Color::White)
                    };
                    let prefix = if is_current { "● " } else { "  " };
                    ListItem::new(Line::from(vec![
                        Span::styled(prefix, style),
                        Span::styled(opt.name.clone(), style),
                    ]))
                })
                .collect();

            let list = List::new(items)
                .block(
                    Block::default()
                        .title(format!(" {}  — j/k  Enter select  Backspace cancel ", field.name))
                        .borders(Borders::ALL)
                        .border_style(Style::default().fg(Color::Cyan))
                        .style(Style::default().bg(Color::Black)),
                )
                .highlight_style(Style::default().bg(Color::DarkGray).add_modifier(Modifier::BOLD))
                .highlight_symbol("▶ ");

            let mut state = app.field_option_state.clone();
            frame.render_stateful_widget(list, area, &mut state);
        }
        _ => {
            let area = centered_rect(65, 15, frame.area());
            frame.render_widget(Clear, area);

            let mode = if app.detail_overlay_insert { "-- INSERT -- " } else { "NORMAL" };
            let block = Block::default()
                .title(format!(" {}  {}  Esc save · i insert · Backspace cancel ", field.name, mode))
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Cyan))
                .style(Style::default().bg(Color::Black));

            let inner = block.inner(area);
            frame.render_widget(block, area);
            frame.render_widget(&app.field_edit_input, inner);
        }
    }
}

pub(crate) fn render_comment_inline(frame: &mut Frame, area: Rect, app: &App) {
    let mode = if app.detail_overlay_insert { "-- INSERT -- " } else { "NORMAL" };
    let block = Block::default()
        .title(format!(" Add Comment  {}  Esc normal · i insert · Ctrl+s submit · Backspace cancel ", mode))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    frame.render_widget(&app.comment_input, inner);
}

#[cfg(test)]
mod layout_sync_tests {
    use super::*;
    use crate::config::RepoConfig;
    use crate::github::client::GitHubClient;
    use crate::github::types::{Issue, PrReview, PrReviewComment, SubIssuesSummary, TimelineEvent, TimelineEventKind, User};
    use crate::app::{CheckState, PrCheckItem};

    fn make_app() -> App {
        let github = GitHubClient::new("token".into()).unwrap();
        let mut app = App::new(vec![RepoConfig { owner: "o".into(), name: "r".into(), project_number: None }], github);
        app.current_issue = Some(Issue {
            number: 1,
            title: "Test PR".into(),
            body: Some("Hello world".into()),
            state: "open".into(),
            labels: vec![],
            user: User { login: "alice".into() },
            created_at: "2024-01-01T00:00:00Z".into(),
            updated_at: "2024-01-01T00:00:00Z".into(),
            comments: 0,
            html_url: String::new(),
            assignees: vec![],
            pull_request: Some(serde_json::json!({})),
            node_id: String::new(),
            sub_issues_summary: SubIssuesSummary::default(),
        });
        app.pr_review_comments = vec![
            PrReviewComment {
                id: 1,
                user: User { login: "bob".into() },
                body: "this is a fairly long review comment about a very deeply nested file path that might wrap".into(),
                path: "src/some/very/deeply/nested/module/that/has/a/long/path/that/keeps/going/and/going/and/going/for/a/while/file.rs".into(),
                line: Some(42),
                original_line: Some(42),
                start_line: None,
                side: None,
                start_side: None,
                in_reply_to_id: None,
                created_at: "2024-01-02T00:00:00Z".into(),
            },
            PrReviewComment {
                id: 2,
                user: User { login: "carol".into() },
                body: "".into(),
                path: "src/other.rs".into(),
                line: Some(7),
                original_line: Some(7),
                start_line: None,
                side: None,
                start_side: None,
                in_reply_to_id: None,
                created_at: "2024-01-02T00:00:00Z".into(),
            },
        ];
        app.timeline = vec![
            TimelineEvent {
                actor: "dave".into(),
                created_at: "2024-01-03T00:00:00Z".into(),
                kind: TimelineEventKind::Reviewed { state: "APPROVED".into(), body: "Looks good to me, nice work on this!".into() },
            },
            TimelineEvent {
                actor: "erin".into(),
                created_at: "2024-01-03T00:00:00Z".into(),
                kind: TimelineEventKind::ReviewRequested { reviewer: "frank".into() },
            },
            TimelineEvent {
                actor: "grace".into(),
                created_at: "2024-01-04T00:00:00Z".into(),
                kind: TimelineEventKind::Comment { body: "final comment on the PR".into(), id: 0 },
            },
        ];
        app
    }

    fn assert_no_clipping(app: &mut App, width: u16) {
        let inner_width = width.saturating_sub(2);
        app.detail_view_width = inner_width;
        let layout = app.compute_layout();
        let lines = build_issue_document(app, inner_width, 0);
        assert_eq!(layout.total_lines as usize, lines.len(), "compute_layout vs build_issue_document logical line count mismatch at width {width}");

        // Render the full document into a buffer exactly `total_lines` rows tall at
        // scroll 0. If any logical line wraps into >1 visual row, the tail of the
        // document gets clipped even though detail_scroll's max (driven by
        // total_lines) thinks everything fit. This is a strict, padding-agnostic
        // check: it would fail even with bottom padding, since padding can't help
        // when the "viewport" is exactly `total_lines` tall (there's no scrolling
        // involved at all here — see `assert_scrolls_to_true_bottom` for that).
        use ratatui::{backend::TestBackend, Terminal};
        let last_line_marker = "UNIQUE_TAIL_MARKER_XYZ";
        let mut lines = lines;
        if let Some(last) = lines.last_mut() {
            *last = ratatui::text::Line::from(last_line_marker);
        }
        let backend = TestBackend::new(width, layout.total_lines.max(1));
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                let area = f.area();
                let para = ratatui::widgets::Paragraph::new(ratatui::text::Text::from(lines.clone()))
                    .wrap(ratatui::widgets::Wrap { trim: false })
                    .scroll((0, 0));
                f.render_widget(para, area);
            })
            .unwrap();
        let buf = terminal.backend().buffer().clone();
        let rendered: String = buf.content.iter().map(|c| c.symbol()).collect();
        if !rendered.contains(last_line_marker) {
            for (i, l) in lines.iter().enumerate() {
                let text: String = l.spans.iter().map(|s| s.content.as_ref()).collect();
                eprintln!("{i}: len={} {:?}", text.chars().count(), text);
            }
        }
        assert!(
            rendered.contains(last_line_marker),
            "last logical line was clipped at width {width}: a wrapped line consumed more visual rows than total_lines accounts for"
        );
    }

    /// Simulates pressing `G` (jump to bottom) with a viewport shorter than the
    /// document and checks that the true last *content* line (the one right
    /// before the bottom padding) ends up visible. Unlike `assert_no_clipping`,
    /// this models real usage: a fixed-height viewport scrolled to
    /// `total_lines - viewport_height`, exactly what `App::scroll_to_cursor`
    /// computes for `detail_cursor == total_lines - 1`. This is what
    /// `DETAIL_BOTTOM_PADDING` is for — it can't eliminate a desync between
    /// `compute_layout` and the renderer, but it gives scrolling enough extra
    /// room to still reach the true bottom despite one.
    fn assert_scrolls_to_true_bottom(app: &mut App, width: u16, viewport_height: u16) {
        let inner_width = width.saturating_sub(2);
        app.detail_view_width = inner_width;
        let layout = app.compute_layout();
        let mut lines = build_issue_document(app, inner_width, 0);
        assert_eq!(layout.total_lines as usize, lines.len(), "compute_layout vs build_issue_document logical line count mismatch at width {width}");

        let content_end = lines.len().saturating_sub(DETAIL_BOTTOM_PADDING as usize + 1);
        let marker = "UNIQUE_TAIL_MARKER_XYZ";
        lines[content_end] = ratatui::text::Line::from(marker);

        let max_scroll = layout.total_lines.saturating_sub(viewport_height);

        use ratatui::{backend::TestBackend, Terminal};
        let backend = TestBackend::new(width, viewport_height.max(1));
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                let area = f.area();
                let para = ratatui::widgets::Paragraph::new(ratatui::text::Text::from(lines.clone()))
                    .wrap(ratatui::widgets::Wrap { trim: false })
                    .scroll((max_scroll, 0));
                f.render_widget(para, area);
            })
            .unwrap();
        let buf = terminal.backend().buffer().clone();
        let rendered: String = buf.content.iter().map(|c| c.symbol()).collect();
        if !rendered.contains(marker) {
            // Diagnostic: render into a tall backend at scroll=0 to find the
            // marker's true visual row, vs. where total_lines assumed it'd be.
            let tall_backend = TestBackend::new(width, 200);
            let mut tall_terminal = Terminal::new(tall_backend).unwrap();
            tall_terminal
                .draw(|f| {
                    let area = f.area();
                    let para = ratatui::widgets::Paragraph::new(ratatui::text::Text::from(lines.clone()))
                        .wrap(ratatui::widgets::Wrap { trim: false })
                        .scroll((0, 0));
                    f.render_widget(para, area);
                })
                .unwrap();
            let tall_buf = tall_terminal.backend().buffer().clone();
            for row in 0..200u16 {
                let row_text: String = (0..width)
                    .map(|col| tall_buf.cell((col, row)).map(|c| c.symbol()).unwrap_or(" "))
                    .collect();
                if row_text.contains(marker) {
                    eprintln!("marker actually lands at visual row {row} (content_end logical index {content_end}, total_lines {}, max_scroll {max_scroll}, viewport {viewport_height})", layout.total_lines);
                }
            }
        }
        assert!(
            rendered.contains(marker),
            "scrolling to the bottom (scroll={max_scroll}, viewport={viewport_height}) at width {width} didn't bring the true last content line into view"
        );
    }

    #[test]
    fn layout_line_count_matches_rendered_lines() {
        assert_no_clipping(&mut make_app(), 100);
    }

    #[test]
    fn layout_matches_at_narrow_terminal_width_with_ordinary_prose() {
        let mut app = make_app();
        // Ordinary prose, no pathological unbreakable tokens — just long enough
        // that, once the section indent is added at render time, it lands right
        // at the BODY_WRAP_WIDTH boundary on a normal 80-column terminal.
        app.current_issue.as_mut().unwrap().body = Some(
            "This is a fairly long description paragraph that talks about the change \
             in enough detail to wrap across several lines once rendered in the issue \
             detail pane, similar to a typical real-world PR description body."
                .into(),
        );
        for c in app.pr_review_comments.iter_mut() {
            c.body = "This review comment is also written as ordinary prose, long enough \
                      to span multiple wrapped lines without containing any single \
                      unbreakable token like a URL or file path."
                .into();
        }
        for width in [76, 80, 90, 100, 120, 160] {
            assert_no_clipping(&mut app, width);
        }
    }

    #[test]
    fn probe_long_unwrapped_fields() {
        // The title line is intentionally NOT wrapped (would need DocLayout
        // changes to track a multi-line title section) — an extremely long
        // title can still desync compute_layout from the renderer by a couple
        // of rows. DETAIL_BOTTOM_PADDING exists to absorb exactly this: with a
        // real (smaller-than-content) viewport, scrolling to the bottom must
        // still reach the true last line despite the desync.
        let mut app = make_app();
        app.current_issue.as_mut().unwrap().title =
            "A very long issue title that on its own, once the #123 number prefix and \
             bold styling are added, might exceed a narrow terminal's width all by itself"
                .into();
        app.current_issue.as_mut().unwrap().labels = vec![crate::github::types::Label {
            name: "a-fairly-long-label-name-that-could-conceivably-push-this-metadata-line-over".into(),
            color: "ff0000".into(),
        }];
        for width in [76, 80, 90, 100] {
            assert_scrolls_to_true_bottom(&mut app, width, 20);
        }
    }

    #[test]
    fn probe_max_length_github_title_and_labels() {
        // GitHub caps issue/PR titles at 256 chars and label names at 50 —
        // this is the worst case the padding margin actually needs to cover
        // in practice (not an arbitrarily long synthetic string). Viewport
        // heights below ~15 correspond to a terminal under ~19 rows tall,
        // which is below where this app is usable at all (status/title bars
        // alone take 4 rows) — not a realistic case to harden against.
        let mut app = make_app();
        app.current_issue.as_mut().unwrap().title = "T".repeat(256);
        app.current_issue.as_mut().unwrap().labels = vec![
            crate::github::types::Label { name: "L".repeat(50), color: "ff0000".into() },
            crate::github::types::Label { name: "M".repeat(50), color: "00ff00".into() },
            crate::github::types::Label { name: "N".repeat(50), color: "0000ff".into() },
        ];
        for width in [60, 76, 80, 90, 100, 120] {
            for viewport in [15, 20, 40] {
                assert_scrolls_to_true_bottom(&mut app, width, viewport);
            }
        }
    }

    #[test]
    fn probe_many_reviewers_and_failing_checks() {
        // The Reviews:/Checks: metadata lines were rendered as one unwrapped
        // Line each (regardless of how many reviewers or failing checks there
        // were) until this test was written — a real-world PR with a dozen
        // reviewers or many failing CI checks would silently overflow these
        // lines without compute_layout ever knowing, which is plausibly the
        // most common real trigger for "can't scroll to the bottom" (more
        // common than a single pathologically long title).
        let mut app = make_app();
        app.pr_reviews = (0..15)
            .map(|i| PrReview {
                user: User { login: format!("reviewer-number-{i}") },
                state: match i % 3 {
                    0 => "APPROVED",
                    1 => "CHANGES_REQUESTED",
                    _ => "COMMENTED",
                }
                .into(),
                submitted_at: Some("2024-01-02T00:00:00Z".into()),
            })
            .collect();
        app.pr_checks = (0..20)
            .map(|i| PrCheckItem {
                name: format!("ci/some-fairly-long-check-name-number-{i}"),
                state: CheckState::Failure,
            })
            .collect();
        for width in [76, 80, 100, 120] {
            for viewport in [15, 20, 40] {
                assert_scrolls_to_true_bottom(&mut app, width, viewport);
            }
        }
    }

    #[test]
    fn probe_long_cross_referenced_titles() {
        // Cross-referenced/connected issue & PR titles are quoted inline in
        // the Activity feed and can be as long as GitHub's 256-char title
        // limit, same as the current issue/PR's own title — but unlike that
        // one, these ARE wrapped (word_wrap, not a fixed single line), so
        // this is mostly a guard against a future regression. width=60 is
        // excluded: the always-present Metadata line ("@login  ·  opened
        // ...  ·  updated ...  ·  state") is itself unwrapped and already
        // exceeds that width with nothing more than a normal short username
        // — a separate, pre-existing gap covered by the padding margin (see
        // `probe_narrow_width_metadata_line` below), not by this test.
        let mut app = make_app();
        app.timeline.push(TimelineEvent {
            actor: "henry".into(),
            created_at: "2024-01-05T00:00:00Z".into(),
            kind: TimelineEventKind::CrossReferenced { number: 99, title: "X".repeat(256), is_pr: true },
        });
        app.timeline.push(TimelineEvent {
            actor: "iris".into(),
            created_at: "2024-01-06T00:00:00Z".into(),
            kind: TimelineEventKind::Connected { number: 100, title: "Y".repeat(256) },
        });
        for width in [76, 80, 100] {
            assert_no_clipping(&mut app, width);
        }
    }

    #[test]
    fn probe_narrow_width_metadata_line() {
        // The Metadata line ("@login  ·  opened ...  ·  updated ...  ·
        // state") is a fixed single Line, never wrapped — at a narrow enough
        // terminal width it overflows regardless of username length. This is
        // the kind of gap DETAIL_BOTTOM_PADDING exists for: confirm scrolling
        // to the bottom still works despite it, down to realistic minimum
        // terminal widths (60 cols).
        let mut app = make_app();
        for width in [60, 64, 70, 76] {
            for viewport in [15, 20] {
                assert_scrolls_to_true_bottom(&mut app, width, viewport);
            }
        }
    }

    #[test]
    fn probe_long_realistic_comment_history() {
        // A long-running ops/infra issue with dozens of short status-update
        // comments — exactly the shape in the bug report screenshot. If any
        // per-comment rendering desync exists, even a tiny one, it
        // accumulates across many comments and can exceed the fixed
        // DETAIL_BOTTOM_PADDING margin in a way none of the other probes
        // (which use only a handful of events) would catch.
        let mut app = make_app();
        app.timeline = (0..80)
            .map(|i| TimelineEvent {
                actor: "jdu".into(),
                created_at: "2026-06-17T00:00:00Z".into(),
                kind: TimelineEventKind::Comment {
                    id: i,
                    body: match i % 5 {
                        0 => "Kubernetes manged node groups are updated.".into(),
                        1 => "Bastion server re-deployed on newer AMI and with a smaller instance size.".into(),
                        2 => "New server is up and running for tableau, just needs to be configured. Will leave that off until I'm back from picking up kids from school, and meeting with Suhaila.".into(),
                        3 => "Older tableau prod primary instance (currently in stopped state) removed including volume and DLM.".into(),
                        _ => "Starting build of new tableau server AMI".into(),
                    },
                },
            })
            .collect();
        for width in [76, 80, 100, 120] {
            for viewport in [15, 20, 30] {
                assert_scrolls_to_true_bottom(&mut app, width, viewport);
            }
        }
    }
}
