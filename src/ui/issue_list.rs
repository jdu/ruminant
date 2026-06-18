use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, List, ListItem, Paragraph},
};

use crate::app::{App, GroupedListRow, IssueFilterMode, IssueListModal, IssueListTab, TreeRow};
use crate::github::types::Issue;
use crate::ui::common::{base_layout, label_span, render_status_bar, render_title_bar};
use crate::ui::modals::{render_assignee_modal, render_close_with_comment_modal, render_filter_mode_modal};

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

pub(crate) fn render_issue_list(frame: &mut Frame, app: &App) {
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
