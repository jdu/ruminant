use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, Borders, Clear, List, ListItem, Paragraph, Wrap},
};

use crate::app::{App, CreateFocus, DetailOverlay, EditFocus, GroupedListRow, InputMode, IssueFilterMode, IssueListModal, IssueListTab, PrDiffOverlay, PrDiffRow, Screen, SubIssueRow, TreeRow, BODY_WRAP_WIDTH, word_wrap, summarize_reviews, summarize_checks, pr_diff_file_lines};
use crate::github::types::{Issue, Label, ProjectFieldType, TimelineEventKind};

pub fn render(frame: &mut Frame, app: &App) {
    match app.screen {
        Screen::RepoSelect => render_repo_select(frame, app),
        Screen::IssueList => render_issue_list(frame, app),
        Screen::IssueDetail => render_issue_detail(frame, app),
        Screen::TemplateSelect => render_template_select(frame, app),
        Screen::CreateIssue => render_create_issue(frame, app),
        Screen::EditIssue => render_edit_issue(frame, app),
        Screen::AddComment => render_add_comment(frame, app),
        Screen::ThreadView => render_thread_view(frame, app),
        Screen::PrDiffView => render_pr_diff_view(frame, app),
    }

    if app.show_help {
        render_help_overlay(frame, app);
    }
}

// ── Layout helpers ────────────────────────────────────────────────────────────

fn base_layout(area: Rect) -> (Rect, Rect, Rect) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(0),
            Constraint::Length(1),
        ])
        .split(area);
    (chunks[0], chunks[1], chunks[2])
}

fn render_title_bar(frame: &mut Frame, area: Rect, left: &str, right: &str) {
    let title = Line::from(vec![
        Span::styled(" ruminant ", Style::default().fg(Color::Black).bg(Color::Cyan)),
        Span::raw(" "),
        Span::styled(left.to_string(), Style::default().fg(Color::White).add_modifier(Modifier::BOLD)),
        Span::raw(" "),
        Span::styled(right.to_string(), Style::default().fg(Color::DarkGray)),
    ]);
    frame.render_widget(Paragraph::new(title), area);
}

fn render_status_bar(frame: &mut Frame, area: Rect, keys: &str, app: &App) {
    let msg = if let Some(err) = &app.error {
        Span::styled(format!(" ✗ {}", err), Style::default().fg(Color::Red))
    } else if app.loading {
        let text = app.status.as_deref().unwrap_or("Loading…");
        Span::styled(format!(" ⟳ {}", text), Style::default().fg(Color::Yellow))
    } else if let Some(s) = &app.status {
        Span::styled(format!(" {}", s), Style::default().fg(Color::Green))
    } else {
        Span::styled(format!(" {}", keys), Style::default().fg(Color::DarkGray))
    };
    frame.render_widget(Paragraph::new(Line::from(vec![msg])), area);
}

// ── Cursor highlight ──────────────────────────────────────────────────────────

fn highlight_cursor(line: Line<'static>, lnum: u16, cursor: u16) -> Line<'static> {
    if lnum != cursor {
        return line;
    }
    let bg = Style::default().bg(Color::Rgb(40, 40, 72));
    Line::from(
        line.spans
            .into_iter()
            .map(|s| s.patch_style(bg))
            .collect::<Vec<_>>(),
    )
}

// ── Repo select ───────────────────────────────────────────────────────────────

fn render_repo_select(frame: &mut Frame, app: &App) {
    let area = frame.area();
    let (title_area, content_area, status_area) = base_layout(area);

    render_title_bar(frame, title_area, "Select a repository", "");
    render_status_bar(frame, status_area, "j/k navigate  Enter select  ? help  q quit", app);

    let items: Vec<ListItem> = app
        .repos
        .iter()
        .map(|r| {
            let line = Line::from(vec![
                Span::styled(
                    format!(" {}/{}", r.owner, r.name),
                    Style::default().fg(Color::White),
                ),
                if r.project_number.is_some() {
                    Span::styled("  [project]", Style::default().fg(Color::DarkGray))
                } else {
                    Span::raw("")
                },
            ]);
            ListItem::new(line)
        })
        .collect();

    let list = List::new(items)
        .block(Block::default().borders(Borders::ALL).title(" Repositories "))
        .highlight_style(Style::default().bg(Color::DarkGray).add_modifier(Modifier::BOLD))
        .highlight_symbol("▶ ");

    let mut state = app.repo_list_state.clone();
    frame.render_stateful_widget(list, content_area, &mut state);
}

// ── Issue list ────────────────────────────────────────────────────────────────

fn issue_list_item(issue: &Issue) -> ListItem<'static> {
    let dim = Style::default().fg(Color::DarkGray);
    let (dot, dot_style) = if issue.state == "open" {
        ("●", Style::default().fg(Color::Green))
    } else {
        ("○", Style::default().fg(Color::DarkGray))
    };
    let mut spans = vec![
        Span::styled(dot, dot_style),
        Span::raw(" "),
        Span::styled(format!("#{}", issue.number), Style::default().fg(Color::Yellow)),
        Span::raw("  "),
        Span::raw(issue.title.clone()),
    ];
    if !issue.labels.is_empty() {
        spans.push(Span::raw("  "));
        for label in &issue.labels {
            spans.push(label_span(label));
            spans.push(Span::raw(" "));
        }
    }
    if issue.comments > 0 {
        spans.push(Span::styled(
            format!(" 💬{}", issue.comments),
            dim,
        ));
    }
    ListItem::new(Line::from(spans))
}

fn tree_list_item<'a>(row: &TreeRow, app: &App) -> ListItem<'a> {
    let issue = match app.issues.get(row.issue_idx) {
        Some(i) => i,
        None => return ListItem::new(Line::raw("")),
    };
    let dim = Style::default().fg(Color::DarkGray);
    let (dot, dot_style) = if issue.state == "open" {
        ("●", Style::default().fg(Color::Green))
    } else {
        ("○", Style::default().fg(Color::DarkGray))
    };

    // Build ASCII tree prefix: "│   " or "    " per ancestor, then "├── " or "└── ".
    let mut prefix = String::new();
    for &continues in &row.parent_continues {
        prefix.push_str(if continues { "│   " } else { "    " });
    }
    if row.depth > 0 {
        prefix.push_str(if row.is_last_child { "└── " } else { "├── " });
    }

    let child_indicator = if row.has_children {
        Span::styled(" ▸", Style::default().fg(Color::DarkGray))
    } else {
        Span::raw("")
    };

    let mut spans = vec![
        Span::styled(prefix, dim),
        Span::styled(dot, dot_style),
        Span::raw(" "),
        Span::styled(format!("#{}", issue.number), Style::default().fg(Color::Yellow)),
        Span::raw("  "),
        Span::raw(issue.title.clone()),
        child_indicator,
    ];
    if !issue.labels.is_empty() {
        spans.push(Span::raw("  "));
        for label in &issue.labels {
            spans.push(label_span(label));
            spans.push(Span::raw(" "));
        }
    }
    ListItem::new(Line::from(spans))
}

fn render_tab_bar(frame: &mut Frame, area: Rect, tab: &IssueListTab) {
    let active = Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD);
    let inactive = Style::default().fg(Color::DarkGray);
    let (issues_style, disc_style, pr_style) = match tab {
        IssueListTab::Issues => (active, inactive, inactive),
        IssueListTab::Discussion => (inactive, active, inactive),
        IssueListTab::PullRequests => (inactive, inactive, active),
    };
    let line = Line::from(vec![
        Span::raw(" "),
        Span::styled(" Issues ", issues_style),
        Span::raw("  "),
        Span::styled(" Discussion ", disc_style),
        Span::raw("  "),
        Span::styled(" Pull Requests ", pr_style),
        Span::styled("   Tab to switch", Style::default().fg(Color::DarkGray)),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

fn render_issue_list(frame: &mut Frame, app: &App) {
    use crate::app::PAGE_JUMP;
    let area = frame.area();
    let (title_area, body_area, status_area) = base_layout(area);

    // Split body into tab bar (1 line) + list content.
    let body_chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(0)])
        .split(body_area);
    let tab_area = body_chunks[0];
    let content_area = body_chunks[1];

    let repo_name = app.current_repo().map(|r| r.full_name()).unwrap_or_default();
    render_tab_bar(frame, tab_area, &app.issue_list_tab);

    if app.issue_list_tab == IssueListTab::Discussion {
        render_title_bar(frame, title_area, &repo_name, "");
        render_discussion_content(frame, app, content_area);
        render_status_bar(
            frame, status_area,
            "j/k navigate  Enter open thread  r refresh  O browser  Tab switch  q quit",
            app,
        );
        match &app.issue_list_modal {
            IssueListModal::None => {}
            IssueListModal::CloseWithComment => render_close_with_comment_modal(frame, app),
            IssueListModal::FilterMode => render_filter_mode_modal(frame, app),
            IssueListModal::AssigneeEdit => render_assignee_modal(frame, app),
        }
        return;
    }

    if app.issue_list_tab == IssueListTab::PullRequests {
        render_title_bar(frame, title_area, &repo_name, "");
        render_pr_content(frame, app, content_area);
        render_status_bar(
            frame, status_area,
            "j/k navigate  Enter open detail  o open/closed  r refresh  O browser  Tab switch  q quit",
            app,
        );
        match &app.issue_list_modal {
            IssueListModal::None => {}
            IssueListModal::CloseWithComment => render_close_with_comment_modal(frame, app),
            IssueListModal::FilterMode => render_filter_mode_modal(frame, app),
            IssueListModal::AssigneeEdit => render_assignee_modal(frame, app),
        }
        return;
    }

    // ── Issues tab ────────────────────────────────────────────────────────────
    let state_label = format!("[{}]", app.filter_mode.label());
    render_title_bar(frame, title_area, &repo_name, &state_label);

    let has_search_bar = app.search_active || !app.search_query.is_empty();
    let mut inner_constraints = vec![Constraint::Min(0)]; // list
    if has_search_bar {
        inner_constraints.push(Constraint::Length(1)); // search
    }
    inner_constraints.push(Constraint::Length(1)); // pagination

    let inner_chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(inner_constraints)
        .split(content_area);

    let list_area = inner_chunks[0];
    let (search_area, pagination_area) = if has_search_bar {
        (Some(inner_chunks[1]), inner_chunks[2])
    } else {
        (None, inner_chunks[1])
    };

    render_status_bar(
        frame,
        status_area,
        "j/k navigate  Enter open  a assignees  d close  f filter  / search  c new  r refresh  Tab switch  ? help  q back",
        app,
    );

    let dim = Style::default().fg(Color::DarkGray);
    let key_style = Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD);
    let white = Style::default().fg(Color::White);

    if app.filter_mode == IssueFilterMode::TreeView {
        // ── Tree (hierarchical sub-issues) rendering ──────────────────────────
        let rows = app.build_tree_rows();

        let count_label = if app.tree_loading {
            "  Loading hierarchy…".to_string()
        } else if rows.is_empty() && !app.issue_children.is_empty() {
            format!("  {} issues (hierarchical)", app.issues.len())
        } else {
            format!("  {} issues in tree", rows.len())
        };
        frame.render_widget(
            Paragraph::new(Line::from(vec![Span::styled(count_label, dim)])),
            pagination_area,
        );

        // Search bar not shown in tree view (tree is always unfiltered).
        let _ = search_area;

        if app.tree_loading {
            let p = Paragraph::new("Loading hierarchy — fetching sub-issues…")
                .block(Block::default().borders(Borders::ALL))
                .style(dim);
            frame.render_widget(p, list_area);
        } else if rows.is_empty() {
            let msg = if app.issue_children.is_empty() {
                if app.issues.is_empty() {
                    "No cache — press r to fetch from GitHub"
                } else {
                    "No sub-issue relationships found.  Press r to refresh."
                }
            } else {
                "No issues found"
            };
            frame.render_widget(
                Paragraph::new(msg).block(Block::default().borders(Borders::ALL)).style(dim),
                list_area,
            );
        } else {
            let items: Vec<ListItem> = rows.iter().map(|row| tree_list_item(row, app)).collect();
            let list = List::new(items)
                .block(Block::default().borders(Borders::ALL).title(" Issues (hierarchical) "))
                .highlight_style(Style::default().bg(Color::DarkGray).add_modifier(Modifier::BOLD))
                .highlight_symbol("");  // prefix is embedded in each row
            let mut state = app.issue_list_state.clone();
            frame.render_stateful_widget(list, list_area, &mut state);
        }
    } else if app.filter_mode == IssueFilterMode::GroupedByAssignee {
        // ── Grouped-by-assignee rendering ────────────────────────────────────
        let rows = app.grouped_by_assignee();
        let issue_count = rows.iter().filter(|r| matches!(r, GroupedListRow::Issue(_))).count();

        let count_label = if !app.search_query.is_empty() {
            format!("  {} issues (filtered, grouped by assignee)", issue_count)
        } else {
            format!("  {} issues (grouped by assignee)", issue_count)
        };
        frame.render_widget(
            Paragraph::new(Line::from(vec![Span::styled(count_label, dim)])),
            pagination_area,
        );

        if let Some(sa) = search_area {
            let cursor = if app.search_active { "█" } else { "" };
            let hint = if !app.search_active && !app.search_query.is_empty() {
                Span::styled("  Esc to clear", dim)
            } else {
                Span::raw("")
            };
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(" / ", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
                    Span::raw(app.search_query.clone()),
                    Span::styled(cursor, Style::default().fg(Color::Yellow)),
                    hint,
                ])),
                sa,
            );
        }

        if rows.is_empty() && !app.loading {
            let msg = if app.issues.is_empty() {
                "No cache — press r to fetch from GitHub"
            } else if !app.search_query.is_empty() {
                "No issues match your filter"
            } else {
                "No issues found"
            };
            frame.render_widget(
                Paragraph::new(msg).block(Block::default().borders(Borders::ALL)).style(dim),
                list_area,
            );
        } else {
            let header_style = Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD);
            let items: Vec<ListItem> = rows
                .iter()
                .map(|row| match row {
                    GroupedListRow::AssigneeHeader(name) => {
                        let display = if name == "Unassigned" {
                            name.clone()
                        } else {
                            format!("@{}", name)
                        };
                        ListItem::new(Line::from(vec![
                            Span::styled("── ", dim),
                            Span::styled(display, header_style),
                            Span::styled(" ──", dim),
                        ]))
                    }
                    GroupedListRow::Issue(idx) => {
                        if let Some(issue) = app.issues.get(*idx) {
                            issue_list_item(issue)
                        } else {
                            ListItem::new(Line::raw(""))
                        }
                    }
                })
                .collect();

            let list = List::new(items)
                .block(Block::default().borders(Borders::ALL).title(" Issues (group by assignee) "))
                .highlight_style(Style::default().bg(Color::DarkGray).add_modifier(Modifier::BOLD))
                .highlight_symbol("▶ ");
            let mut state = app.issue_list_state.clone();
            frame.render_stateful_widget(list, list_area, &mut state);
        }
    } else {
        // ── Flat rendering ────────────────────────────────────────────────────
        let displayed = app.displayed_issues();
        let total = displayed.len();
        let sel = app.issue_list_state.selected().unwrap_or(0);
        let total_pages = (total + PAGE_JUMP - 1).max(1) / PAGE_JUMP;
        let cur_page = sel / PAGE_JUMP + 1;
        let can_prev = sel >= PAGE_JUMP;
        let can_next = sel + PAGE_JUMP < total;

        let prev_key_style = if can_prev { key_style } else { dim };
        let next_key_style = if can_next { key_style } else { dim };

        let base_count = match &app.filter_mode {
            IssueFilterMode::Open
            | IssueFilterMode::GroupedByAssignee
            | IssueFilterMode::TreeView => {
                app.issues.iter().filter(|i| i.state == "open").count()
            }
            IssueFilterMode::Closed => app.issues.iter().filter(|i| i.state == "closed").count(),
            IssueFilterMode::AssignedToMe => {
                let me = app.current_user.as_deref().unwrap_or("");
                app.issues
                    .iter()
                    .filter(|i| i.state == "open" && i.assignees.iter().any(|a| a.login == me))
                    .count()
            }
        };
        let count_label = if !app.search_query.is_empty() {
            format!("  {}/{} {}", total, base_count, app.filter_mode.label())
        } else {
            format!("  {} {}", total, app.filter_mode.label())
        };

        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(" ", white),
                Span::styled("[", dim),
                Span::styled(" [ ", prev_key_style),
                Span::styled("] prev", dim),
                Span::styled("  │  ", dim),
                Span::styled(format!("pg {}/{}", cur_page, total_pages), white),
                Span::styled("  │  ", dim),
                Span::styled("next [", dim),
                Span::styled(" ] ", next_key_style),
                Span::styled("]", dim),
                Span::styled(count_label, dim),
            ])),
            pagination_area,
        );

        if let Some(sa) = search_area {
            let cursor = if app.search_active { "█" } else { "" };
            let hint = if !app.search_active && !app.search_query.is_empty() {
                Span::styled("  Esc to clear", dim)
            } else {
                Span::raw("")
            };
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(" / ", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
                    Span::raw(app.search_query.clone()),
                    Span::styled(cursor, Style::default().fg(Color::Yellow)),
                    hint,
                ])),
                sa,
            );
        }

        if displayed.is_empty() && !app.loading {
            let msg = if app.issues.is_empty() {
                "No cache — press r to fetch from GitHub"
            } else if !app.search_query.is_empty() {
                "No issues match your filter"
            } else {
                "No issues found"
            };
            frame.render_widget(
                Paragraph::new(msg).block(Block::default().borders(Borders::ALL)).style(dim),
                list_area,
            );
        } else {
            let list_title = if !app.search_query.is_empty() {
                format!(" Issues — {} matches ", total)
            } else {
                format!(" Issues ({}) ", total)
            };
            let items: Vec<ListItem> = displayed.iter().map(|issue| issue_list_item(issue)).collect();
            let list = List::new(items)
                .block(Block::default().borders(Borders::ALL).title(list_title))
                .highlight_style(Style::default().bg(Color::DarkGray).add_modifier(Modifier::BOLD))
                .highlight_symbol("▶ ");
            let mut state = app.issue_list_state.clone();
            frame.render_stateful_widget(list, list_area, &mut state);
        }
    }

    // Render any active issue-list modal on top.
    match &app.issue_list_modal {
        IssueListModal::None => {}
        IssueListModal::CloseWithComment => {
            render_close_with_comment_modal(frame, app);
        }
        IssueListModal::FilterMode => {
            render_filter_mode_modal(frame, app);
        }
        IssueListModal::AssigneeEdit => {
            render_assignee_modal(frame, app);
        }
    }
}

// ── Discussion tab ────────────────────────────────────────────────────────────

fn discussion_list_item(issue: &Issue) -> ListItem<'static> {
    let dim = Style::default().fg(Color::DarkGray);
    let (icon, icon_style) = if issue.is_pr() {
        ("⤴", Style::default().fg(Color::Magenta))
    } else if issue.state == "open" {
        ("●", Style::default().fg(Color::Green))
    } else {
        ("○", Style::default().fg(Color::DarkGray))
    };
    let mut spans = vec![
        Span::styled(icon, icon_style),
        Span::raw(" "),
        Span::styled(format!("#{}", issue.number), Style::default().fg(Color::Yellow)),
        Span::raw("  "),
        Span::raw(issue.title.clone()),
    ];
    if issue.comments > 0 {
        spans.push(Span::styled(format!("  💬{}", issue.comments), dim));
    }
    spans.push(Span::styled(
        format!("  {}", Issue::short_date(&issue.updated_at)),
        dim,
    ));
    ListItem::new(Line::from(spans))
}

fn render_discussion_content(frame: &mut Frame, app: &App, area: Rect) {
    let dim = Style::default().fg(Color::DarkGray);
    if app.disc_loading {
        let p = Paragraph::new("Loading discussions…")
            .block(Block::default().borders(Borders::ALL))
            .style(dim);
        frame.render_widget(p, area);
        return;
    }
    if app.discussion_items.is_empty() {
        let p = Paragraph::new("No open discussions — press r to load")
            .block(Block::default().borders(Borders::ALL))
            .style(dim);
        frame.render_widget(p, area);
        return;
    }
    let items: Vec<ListItem> = app
        .discussion_items
        .iter()
        .map(|i| discussion_list_item(i))
        .collect();
    let list = List::new(items)
        .block(Block::default().borders(Borders::ALL).title(format!(
            " Discussions ({}) — sorted by last activity ",
            app.discussion_items.len()
        )))
        .highlight_style(Style::default().bg(Color::DarkGray).add_modifier(Modifier::BOLD))
        .highlight_symbol("▶ ");
    let mut state = app.discussion_list_state.clone();
    frame.render_stateful_widget(list, area, &mut state);
}

fn render_pr_content(frame: &mut Frame, app: &App, area: Rect) {
    let dim = Style::default().fg(Color::DarkGray);
    if app.pr_loading {
        let p = Paragraph::new("Loading pull requests…")
            .block(Block::default().borders(Borders::ALL))
            .style(dim);
        frame.render_widget(p, area);
        return;
    }
    let prs = app.displayed_prs();
    if prs.is_empty() {
        let p = Paragraph::new("No pull requests — press r to load")
            .block(Block::default().borders(Borders::ALL))
            .style(dim);
        frame.render_widget(p, area);
        return;
    }
    let items: Vec<ListItem> = prs.iter().map(|i| discussion_list_item(i)).collect();
    let mode = if app.pr_show_closed { "closed" } else { "open" };
    let list = List::new(items)
        .block(Block::default().borders(Borders::ALL).title(format!(
            " Pull Requests ({}) — {} ",
            prs.len(), mode
        )))
        .highlight_style(Style::default().bg(Color::DarkGray).add_modifier(Modifier::BOLD))
        .highlight_symbol("▶ ");
    let mut state = app.pr_list_state.clone();
    frame.render_stateful_widget(list, area, &mut state);
}

// ── Thread view ───────────────────────────────────────────────────────────────

fn build_thread_lines(app: &App, width: u16) -> Vec<Line<'static>> {
    let issue = match &app.current_issue {
        Some(i) => i,
        None => return vec![],
    };
    let dim = Style::default().fg(Color::DarkGray);
    let white = Style::default().fg(Color::White);
    let green = Style::default().fg(Color::Green);
    let red = Style::default().fg(Color::Red);
    let magenta = Style::default().fg(Color::Magenta);

    let mut lines: Vec<Line<'static>> = vec![];

    // Header line
    let state_span = if issue.is_pr() {
        if issue.state == "open" {
            Span::styled("⤴ open PR", magenta)
        } else {
            Span::styled("⤴ closed PR", dim)
        }
    } else if issue.state == "open" {
        Span::styled("● open", green)
    } else {
        Span::styled("○ closed", red)
    };
    lines.push(Line::from(vec![
        Span::styled("@", dim),
        Span::styled(issue.user.login.clone(), white.add_modifier(Modifier::BOLD)),
        Span::styled("  ·  opened ", dim),
        Span::raw(Issue::short_date(&issue.created_at).to_string()),
        Span::styled("  ·  ", dim),
        state_span,
    ]));

    // Original body
    let body = issue.body.as_deref().unwrap_or("");
    if body.trim().is_empty() {
        lines.push(Line::from(Span::styled("  (no description)", dim)));
    } else {
        lines.push(Line::from(""));
        for wline in word_wrap(body, BODY_WRAP_WIDTH) {
            lines.push(Line::from(format!("  {}", wline)));
        }
    }

    // Blank after body
    lines.push(Line::from(""));

    // Comments
    if app.thread_timeline.is_empty() {
        lines.push(Line::from(Span::styled("  No comments yet.", dim)));
    } else {
        let n = app.thread_timeline.len();
        lines.push(sep_line(
            &format!("{} comment{}", n, if n == 1 { "" } else { "s" }),
            width,
        ));
        for event in &app.thread_timeline {
            lines.push(Line::from(""));
            lines.push(Line::from(vec![
                Span::styled("●", Style::default().fg(Color::Cyan)),
                Span::raw("  "),
                Span::styled("@", dim),
                Span::styled(event.actor.clone(), white.add_modifier(Modifier::BOLD)),
                Span::styled(
                    format!("  ·  {}", Issue::short_date(&event.created_at)),
                    dim,
                ),
            ]));
            if let crate::github::types::TimelineEventKind::Comment { body, .. } = &event.kind {
                if body.trim().is_empty() {
                    lines.push(Line::from(Span::styled("   (empty)", dim)));
                } else {
                    for wline in word_wrap(body, BODY_WRAP_WIDTH) {
                        lines.push(Line::from(format!("   {}", wline)));
                    }
                }
            }
        }
    }

    lines.push(Line::from(""));
    lines
}

fn render_thread_view(frame: &mut Frame, app: &App) {
    let area = frame.area();
    let (title_area, content_area, status_area) = base_layout(area);

    let issue = match &app.current_issue {
        Some(i) => i,
        None => return,
    };
    let kind = if issue.is_pr() { "PR" } else { "Issue" };
    render_title_bar(
        frame,
        title_area,
        &format!("{} #{} — {}", kind, issue.number, issue.title),
        "",
    );

    let reply_height = 6u16;
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(0), Constraint::Length(reply_height)])
        .split(content_area);
    let thread_area = chunks[0];
    let reply_area = chunks[1];

    // Thread (scrollable)
    let inner_width = thread_area.width.saturating_sub(2);
    let lines = build_thread_lines(app, inner_width);
    let para = Paragraph::new(Text::from(lines))
        .block(Block::default().borders(Borders::ALL))
        .wrap(Wrap { trim: false })
        .scroll((app.thread_scroll, 0));
    frame.render_widget(para, thread_area);

    // Reply box
    let (reply_title, reply_border_style) = if app.thread_reply_focus {
        let mode = if app.thread_reply_insert { "-- INSERT --" } else { "NORMAL" };
        (
            format!(" Reply  {}  Esc normal · i insert · Ctrl+s submit · Backspace unfocus ", mode),
            Style::default().fg(Color::Cyan),
        )
    } else {
        (
            " Reply  r to reply  Backspace back ".to_string(),
            Style::default().fg(Color::DarkGray),
        )
    };
    let reply_block = Block::default()
        .title(reply_title)
        .borders(Borders::ALL)
        .border_style(reply_border_style);
    let reply_inner = reply_block.inner(reply_area);
    frame.render_widget(reply_block, reply_area);
    frame.render_widget(&app.thread_reply, reply_inner);

    // Status bar
    let hint = if app.thread_reply_focus {
        if app.thread_reply_insert {
            "-- INSERT --  Esc normal mode  Ctrl+s submit"
        } else {
            "h/j/k/l move  i insert  Ctrl+s submit  Backspace unfocus"
        }
    } else {
        "j/k scroll  Ctrl+d/u half-page  g/G top/bot  r reply  O browser  Backspace back"
    };
    render_status_bar(frame, status_area, hint, app);
}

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

fn render_pr_diff_view(frame: &mut Frame, app: &App) {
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

fn render_close_with_comment_modal(frame: &mut Frame, app: &App) {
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

fn render_filter_mode_modal(frame: &mut Frame, app: &App) {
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

fn render_assignee_modal(frame: &mut Frame, app: &App) {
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

// ── Issue detail — single scrollable document with cursor ─────────────────────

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

fn sep_line(title: &str, width: u16) -> Line<'static> {
    let title_str = format!(" {} ", title);
    let prefix = "── ";
    let used = prefix.len() + title_str.len();
    let fill_width = (width as usize).saturating_sub(used + 4);
    let fill = "─".repeat(fill_width);
    Line::from(vec![
        Span::styled(prefix, Style::default().fg(Color::DarkGray)),
        Span::styled(title_str, Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
        Span::styled(fill, Style::default().fg(Color::DarkGray)),
    ])
}

fn build_issue_document(app: &App, width: u16, cursor: u16) -> Vec<Line<'static>> {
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
        let assignees = issue
            .assignees
            .iter()
            .map(|u| u.login.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        push!(Line::from(vec![
            Span::styled("Assignees:  ", dim),
            Span::raw(assignees),
        ]));
    }

    if !issue.labels.is_empty() {
        let mut label_spans: Vec<Span<'static>> = vec![Span::styled("Labels:     ", dim)];
        for label in &issue.labels {
            label_spans.push(label_span(label));
            label_spans.push(Span::raw(" "));
        }
        push!(Line::from(label_spans));
    }

    if let Some(summary) = summarize_reviews(&app.pr_reviews) {
        let mut spans: Vec<Span<'static>> = vec![Span::styled("Reviews:    ", dim)];
        for login in &summary.approved {
            spans.push(Span::styled(format!("✓ {}  ", login), green));
        }
        for login in &summary.changes_requested {
            spans.push(Span::styled(format!("✗ {}  ", login), red));
        }
        for login in &summary.commented {
            spans.push(Span::styled(format!("💬 {}  ", login), dim));
        }
        push!(Line::from(spans));
    }

    if let Some(summary) = summarize_checks(&app.pr_checks) {
        let mut spans: Vec<Span<'static>> = vec![Span::styled("Checks:     ", dim)];
        if summary.success > 0 {
            spans.push(Span::styled(format!("✓ {} passed  ", summary.success), green));
        }
        if summary.pending > 0 {
            spans.push(Span::styled(format!("⏳ {} pending  ", summary.pending), yellow));
        }
        if !summary.failing.is_empty() {
            spans.push(Span::styled(format!("✗ failing: {}", summary.failing.join(", ")), red));
        }
        push!(Line::from(spans));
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
        for wline in word_wrap(body, BODY_WRAP_WIDTH) {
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

    // ── Activity ──
    if !app.timeline.is_empty() {
        let comment_count = app
            .timeline
            .iter()
            .filter(|e| matches!(e.kind, TimelineEventKind::Comment { .. }))
            .count();
        let activity_title = if comment_count > 0 {
            format!("Activity  ({} comments)", comment_count)
        } else {
            "Activity".to_string()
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
                        for wline in word_wrap(body, BODY_WRAP_WIDTH) {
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
                        push!(Line::from(Span::styled(
                            format!("   \"{}\"", title),
                            dim,
                        )));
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
                        push!(Line::from(Span::styled(
                            format!("   \"{}\"", title),
                            dim,
                        )));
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
            }
        }
    }

    lines
}

fn render_issue_detail(frame: &mut Frame, app: &App) {
    let area = frame.area();
    let (title_area, content_area, status_area) = base_layout(area);

    let issue = match &app.current_issue {
        Some(i) => i,
        None => return,
    };

    let state_tag = if issue.state == "open" { "[open]" } else { "[closed]" };
    let repo_name = app.current_repo().map(|r| r.full_name()).unwrap_or_default();
    render_title_bar(frame, title_area, &repo_name, state_tag);

    let status_hint = if app.issue_list_modal == IssueListModal::CloseWithComment {
        if app.close_comment_insert {
            "-- INSERT --  Esc normal mode  Ctrl+s close issue"
        } else {
            "h/j/k/l move  i insert  Ctrl+s close issue  Backspace cancel"
        }
    } else if app.issue_list_modal == IssueListModal::AssigneeEdit {
        "j/k navigate  Space toggle  Ctrl+s save  Esc cancel"
    } else if app.detail_overlay != DetailOverlay::None {
        if app.detail_overlay_insert {
            "-- INSERT --  Esc normal mode  Ctrl+s save"
        } else {
            "h/j/k/l move  i insert  Ctrl+s save  Backspace cancel"
        }
    } else {
        "j/k move  Ctrl+d/u half-page  g/G top/bot  i enter  c comment  a assignees  d close  O browser  Backspace back"
    };
    render_status_bar(frame, status_area, status_hint, app);

    // Render document / overlay content.
    match &app.detail_overlay {
        DetailOverlay::None => {
            let inner_width = content_area.width.saturating_sub(2);
            let lines = build_issue_document(app, inner_width, app.detail_cursor);
            let para = Paragraph::new(Text::from(lines))
                .block(Block::default().borders(Borders::ALL))
                .wrap(Wrap { trim: false })
                .scroll((app.detail_scroll, 0));
            frame.render_widget(para, content_area);
        }
        DetailOverlay::Title => render_title_inline(frame, content_area, app),
        DetailOverlay::Body => render_body_inline(frame, content_area, app),
        DetailOverlay::Field => {
            let inner_width = content_area.width.saturating_sub(2);
            let lines = build_issue_document(app, inner_width, app.detail_cursor);
            let para = Paragraph::new(Text::from(lines))
                .block(Block::default().borders(Borders::ALL))
                .wrap(Wrap { trim: false })
                .scroll((app.detail_scroll, 0));
            frame.render_widget(para, content_area);
            render_field_overlay(frame, app);
        }
        DetailOverlay::Comment => render_comment_inline(frame, content_area, app),
    }

    // Modals float above everything else.
    match &app.issue_list_modal {
        IssueListModal::CloseWithComment => render_close_with_comment_modal(frame, app),
        IssueListModal::AssigneeEdit => render_assignee_modal(frame, app),
        _ => {}
    }
}

// ── Inline edit renderers ─────────────────────────────────────────────────────

fn render_title_inline(frame: &mut Frame, area: Rect, app: &App) {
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

fn render_body_inline(frame: &mut Frame, area: Rect, app: &App) {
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

fn render_field_overlay(frame: &mut Frame, app: &App) {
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

fn render_comment_inline(frame: &mut Frame, area: Rect, app: &App) {
    let mode = if app.detail_overlay_insert { "-- INSERT -- " } else { "NORMAL" };
    let block = Block::default()
        .title(format!(" Add Comment  {}  Esc normal · i insert · Ctrl+s submit · Backspace cancel ", mode))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    frame.render_widget(&app.comment_input, inner);
}

// ── Template select ───────────────────────────────────────────────────────────

fn render_template_select(frame: &mut Frame, app: &App) {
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

// ── Create issue ──────────────────────────────────────────────────────────────

fn render_create_issue(frame: &mut Frame, app: &App) {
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

// ── Add comment (standalone screen) ──────────────────────────────────────────

fn render_add_comment(frame: &mut Frame, app: &App) {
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

// ── Edit issue (standalone screen) ───────────────────────────────────────────

fn render_edit_issue(frame: &mut Frame, app: &App) {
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

// ── Help overlay ──────────────────────────────────────────────────────────────

fn render_help_overlay(frame: &mut Frame, app: &App) {
    let area = frame.area();
    let popup_area = centered_rect(55, 75, area);

    frame.render_widget(Clear, popup_area);

    let lines = help_content(app);
    let block = Block::default()
        .title("  Help — press ? or any key to close  ")
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan))
        .style(Style::default().bg(Color::Black));

    let para = Paragraph::new(Text::from(lines))
        .block(block)
        .wrap(Wrap { trim: false });

    frame.render_widget(para, popup_area);
}

fn centered_rect(percent_x: u16, percent_y: u16, r: Rect) -> Rect {
    let margin_v = (100u16.saturating_sub(percent_y)) / 2;
    let margin_h = (100u16.saturating_sub(percent_x)) / 2;
    let popup_layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage(margin_v),
            Constraint::Percentage(percent_y),
            Constraint::Percentage(margin_v),
        ])
        .split(r);

    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage(margin_h),
            Constraint::Percentage(percent_x),
            Constraint::Percentage(margin_h),
        ])
        .split(popup_layout[1])[1]
}

/// Fixed-height popup centered horizontally by percentage, fixed height in rows.
fn centered_rect_fixed(percent_x: u16, height: u16, r: Rect) -> Rect {
    let margin_h = r.width.saturating_sub(r.width * percent_x / 100) / 2;
    let margin_v = r.height.saturating_sub(height) / 2;
    Rect {
        x: r.x + margin_h,
        y: r.y + margin_v,
        width: r.width.saturating_sub(margin_h * 2),
        height,
    }
}

fn help_content(app: &App) -> Vec<Line<'static>> {
    let key = Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD);
    let white = Style::default().fg(Color::White);
    let yellow = Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD);

    let kv = |k: &'static str, desc: &'static str| -> Line<'static> {
        Line::from(vec![
            Span::styled(format!("  {:<16}", k), key),
            Span::styled(desc, white),
        ])
    };

    let hdr = |title: &'static str| -> Line<'static> {
        Line::from(Span::styled(format!("  {}", title), yellow))
    };

    let blank = Line::from("");

    match app.screen {
        Screen::IssueList => vec![
            blank.clone(),
            hdr("Issue List"),
            blank.clone(),
            kv("j / k", "Navigate down / up"),
            kv("[ / ]", "Page back / forward"),
            kv("g / G", "First / last issue"),
            kv("Enter", "Open selected issue"),
            kv("/", "Search issues"),
            kv("c", "New issue"),
            kv("d", "Close issue with comment"),
            kv("f", "Filter view mode"),
            kv("o", "Toggle open ↔ closed"),
            kv("O", "Open in browser (Firefox)"),
            kv("r", "Refresh from GitHub"),
            kv("?", "This help"),
            kv("q / Backspace", "Back / quit"),
        ],
        Screen::IssueDetail => vec![
            blank.clone(),
            hdr("Issue Detail — Cursor Mode"),
            blank.clone(),
            kv("j / k", "Move cursor down / up"),
            kv("Ctrl+d / Ctrl+u", "Half-page down / up"),
            kv("g / G", "Top / bottom"),
            kv("i / Enter", "Edit section under cursor"),
            kv("c", "Add comment"),
            kv("d", "Close issue with comment"),
            kv("p", "Jump to project fields"),
            kv("v", "View diff (PRs only)"),
            kv("O", "Open in browser (Firefox)"),
            kv("r", "Refresh from GitHub"),
            kv("?", "This help"),
            kv("Backspace / q", "Back to issue list"),
            blank.clone(),
            hdr("In Overlay — Normal Mode"),
            blank.clone(),
            kv("h / j / k / l", "Move cursor"),
            kv("w / b / e", "Word forward / back / end"),
            kv("0 / $", "Line start / end"),
            kv("gg / G", "Top / bottom of buffer"),
            kv("{ / }", "Paragraph back / forward"),
            kv("i / a / A / I", "Insert: at / after / EOL / BOL"),
            kv("o / O", "New line below / above"),
            kv("x / X", "Delete char at / before cursor"),
            kv("D", "Delete to end of line"),
            kv("dd", "Delete whole line"),
            kv("p", "Paste"),
            kv("u / Ctrl+R", "Undo / redo"),
            kv("Ctrl+s", "Save / submit"),
            kv("Backspace", "Cancel overlay"),
        ],
        Screen::RepoSelect => vec![
            blank.clone(),
            hdr("Repository Select"),
            blank.clone(),
            kv("j / k", "Navigate repos"),
            kv("g / G", "First / last"),
            kv("Enter", "Select repository"),
            kv("?", "This help"),
            kv("q / Backspace", "Quit"),
        ],
        Screen::CreateIssue => vec![
            blank.clone(),
            hdr("Create Issue"),
            blank.clone(),
            kv("Tab / BackTab", "Next / prev field"),
            kv("i / a / A / I", "Enter insert mode"),
            kv("Esc", "Exit insert mode"),
            kv("o / O", "New line below / above"),
            kv("w / b / e", "Word forward / back / end"),
            kv("gg / G", "Top / bottom of buffer"),
            kv("dd / D", "Delete line / to EOL"),
            kv("u / Ctrl+R", "Undo / redo"),
            kv("Ctrl+s", "Submit issue"),
            kv("?", "This help"),
            kv("Backspace", "Cancel"),
        ],
        Screen::EditIssue => vec![
            blank.clone(),
            hdr("Edit Issue"),
            blank.clone(),
            kv("Tab", "Switch title / body"),
            kv("i / a / A / I", "Enter insert mode"),
            kv("Esc", "Exit insert mode"),
            kv("o / O", "New line below / above"),
            kv("w / b / e", "Word forward / back / end"),
            kv("gg / G", "Top / bottom of buffer"),
            kv("dd / D", "Delete line / to EOL"),
            kv("u / Ctrl+R", "Undo / redo"),
            kv("Ctrl+s", "Save changes"),
            kv("?", "This help"),
            kv("Backspace", "Cancel"),
        ],
        Screen::AddComment => vec![
            blank.clone(),
            hdr("Add Comment"),
            blank.clone(),
            kv("i / a / A / I", "Enter insert mode"),
            kv("Esc", "Exit insert mode"),
            kv("o / O", "New line below / above"),
            kv("w / b / e", "Word forward / back / end"),
            kv("gg / G", "Top / bottom of buffer"),
            kv("dd / D", "Delete line / to EOL"),
            kv("u / Ctrl+R", "Undo / redo"),
            kv("Ctrl+s", "Submit comment"),
            kv("?", "This help"),
            kv("Backspace", "Cancel"),
        ],
        Screen::TemplateSelect => vec![
            blank.clone(),
            hdr("Template Select"),
            blank.clone(),
            kv("j / k", "Navigate templates"),
            kv("Enter", "Select template"),
            kv("?", "This help"),
            kv("q / Backspace", "Cancel"),
        ],
        Screen::ThreadView => vec![
            blank.clone(),
            hdr("Thread View"),
            blank.clone(),
            kv("j / k", "Scroll down / up"),
            kv("Ctrl+d / Ctrl+u", "Half-page down / up"),
            kv("g / G", "Top / bottom"),
            kv("r", "Focus reply box (insert mode)"),
            kv("Ctrl+s", "Submit reply"),
            kv("Esc", "Normal mode in reply box"),
            kv("Backspace", "Unfocus reply / back to list"),
            kv("O", "Open in browser (Firefox)"),
            kv("?", "This help"),
            kv("Backspace / q", "Back to Discussion list"),
        ],
        Screen::PrDiffView => vec![
            blank.clone(),
            hdr("PR Diff — one file shown at a time"),
            blank.clone(),
            kv("j / k", "Move cursor / select file (when files focused)"),
            kv("v", "Toggle visual line-range selection (diff pane) / toggle viewed (files panel)"),
            kv("c", "Comment on cursor line or visual range (queues it)"),
            kv("D", "Delete the pending comment under the cursor"),
            kv("R", "Submit queued comments as a review"),
            kv("[[q", "Previous file (wraps to last)"),
            kv("]]q", "Next file (wraps to first)"),
            kv("Ctrl+d / Ctrl+u", "Half-page down / up, or jump 5 files"),
            kv("g / G", "Top / bottom, or first / last file"),
            kv("Tab", "Toggle focus: diff <-> files changed panel"),
            kv("Enter", "Jump to selected file's diff (when files focused)"),
            kv("O", "Open in browser (Firefox)"),
            kv("?", "This help"),
            kv("Backspace / q", "Back to PR detail"),
        ],
    }
}

// ── Helpers ───────────────────────────────────────────────────────────────────

fn label_span(label: &Label) -> Span<'static> {
    let color = hex_to_color(&label.color);
    let fg = if color_luminance(&label.color) > 0.5 {
        Color::Black
    } else {
        Color::White
    };
    Span::styled(
        format!(" {} ", label.name.clone()),
        Style::default().fg(fg).bg(color),
    )
}

fn hex_to_color(hex: &str) -> Color {
    let hex = hex.trim_start_matches('#');
    if hex.len() == 6 {
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&hex[0..2], 16),
            u8::from_str_radix(&hex[2..4], 16),
            u8::from_str_radix(&hex[4..6], 16),
        ) {
            return Color::Rgb(r, g, b);
        }
    }
    Color::White
}

fn color_luminance(hex: &str) -> f32 {
    let hex = hex.trim_start_matches('#');
    if hex.len() == 6 {
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&hex[0..2], 16),
            u8::from_str_radix(&hex[2..4], 16),
            u8::from_str_radix(&hex[4..6], 16),
        ) {
            return (0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32) / 255.0;
        }
    }
    0.5
}

fn block_with_focus(title: &str, focused: bool) -> Block<'static> {
    let style = if focused {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    Block::default()
        .borders(Borders::ALL)
        .title(format!(" {} ", title))
        .border_style(style)
}
