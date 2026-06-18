//! PR detail screen (`Screen::PrDetail`) — pull requests only. Shares the
//! document builder and overlay renderers with `issue_detail` via
//! `detail_common`; the only PR-specific bit here is the `v` (view diff) key
//! hint in the status bar (the diff view itself lives in `pr_diff.rs`).

use ratatui::{
    Frame,
    text::Text,
    widgets::{Block, Borders, Paragraph, Wrap},
};

use crate::app::{App, DetailOverlay, IssueListModal};
use crate::ui::common::{base_layout, render_status_bar, render_title_bar};
use crate::ui::detail_common::{
    build_issue_document, render_body_inline, render_comment_inline, render_field_overlay,
    render_title_inline,
};
use crate::ui::modals::{render_assignee_modal, render_close_with_comment_modal};

pub(crate) fn render_pr_detail(frame: &mut Frame, app: &App) {
    let area = frame.area();
    let (title_area, content_area, status_area) = base_layout(area);

    let issue = match &app.current_issue {
        Some(i) => i,
        None => return,
    };

    let state_tag = if issue.state == "open" { "[open]" } else { "[closed]" };
    let repo_name = app.current_repo().map(|r| r.full_name()).unwrap_or_default();
    // TEMP DEBUG — remove once the scroll-clamping bug is diagnosed.
    let debug_tag = format!(
        "{}  cur:{} tot:{} scr:{} h:{} w:{}",
        state_tag,
        app.detail_cursor,
        app.detail_layout.total_lines,
        app.detail_scroll,
        app.detail_view_height,
        app.detail_view_width,
    );
    render_title_bar(frame, title_area, &repo_name, &debug_tag);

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
        "j/k move  Ctrl+d/u half-page  g/G top/bot  i enter  c comment  v diff  a assignees  d close  O browser  Backspace back"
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
