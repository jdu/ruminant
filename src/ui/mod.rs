//! Rendering. `render()` dispatches to one screen-specific module per `Screen`
//! variant; `common` holds chrome/styling helpers shared across all of them.

mod common;
mod detail_common;
mod forms;
mod help;
mod issue_detail;
mod issue_list;
mod modals;
mod pr_detail;
mod pr_diff;
mod repo_picker;
mod repo_select;
mod task_detail;
mod thread_view;
mod work;

use ratatui::Frame;

use crate::app::{App, Screen};
use forms::{render_add_comment, render_create_issue, render_edit_issue, render_template_select};
use help::render_help_overlay;
use issue_detail::render_issue_detail;
use issue_list::render_issue_list;
use pr_detail::render_pr_detail;
use pr_diff::render_pr_diff_view;
use task_detail::render_task_detail;
use thread_view::render_thread_view;
use work::render_work_screen;

pub fn render(frame: &mut Frame, app: &App) {
    match app.screen {
        Screen::Work => render_work_screen(frame, app),
        Screen::IssueList => render_issue_list(frame, app),
        Screen::IssueDetail => render_issue_detail(frame, app),
        Screen::PrDetail => render_pr_detail(frame, app),
        Screen::TemplateSelect => render_template_select(frame, app),
        Screen::CreateIssue => render_create_issue(frame, app),
        Screen::EditIssue => render_edit_issue(frame, app),
        Screen::AddComment => render_add_comment(frame, app),
        Screen::ThreadView => render_thread_view(frame, app),
        Screen::PrDiffView => render_pr_diff_view(frame, app),
        Screen::TaskDetail => render_task_detail(frame, app),
    }

    if app.show_help {
        render_help_overlay(frame, app);
    }
}
