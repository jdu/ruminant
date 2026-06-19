use ratatui::{
    Frame,
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, Borders, Clear, Paragraph, Wrap},
};

use crate::app::{App, Screen};
use crate::ui::common::centered_rect;

pub(crate) fn render_help_overlay(frame: &mut Frame, app: &App) {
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
        Screen::PrDetail => vec![
            blank.clone(),
            hdr("PR Detail — Cursor Mode"),
            blank.clone(),
            kv("j / k", "Move cursor down / up"),
            kv("Ctrl+d / Ctrl+u", "Half-page down / up"),
            kv("g / G", "Top / bottom"),
            kv("i / Enter", "Edit section under cursor"),
            kv("c", "Add comment"),
            kv("d", "Close issue with comment"),
            kv("p", "Jump to project fields"),
            kv("v", "View diff"),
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
        Screen::Work => vec![
            blank.clone(),
            hdr("Work / Repos"),
            blank.clone(),
            kv("Tab", "Switch Work ↔ Repos tab"),
            kv("j / k", "Navigate"),
            kv("g / G", "First / last"),
            kv("Enter", "Open issue / task / repo"),
            kv("Space", "Cycle task status (Work tab)"),
            kv("a", "Quick-add annotation to task (Work tab)"),
            kv("n", "New task (Work tab)"),
            kv("D", "Delete task (Work tab)"),
            kv("?", "This help"),
            kv("q / Backspace", "Quit"),
        ],
        Screen::TaskDetail => vec![
            blank.clone(),
            hdr("Task Detail"),
            blank.clone(),
            kv("j / k", "Navigate rows"),
            kv("Enter", "Edit title / status / labels, or add annotation"),
            kv("Space", "Cycle status"),
            kv("a", "Add annotation"),
            kv("D", "Delete task"),
            kv("?", "This help"),
            kv("Backspace / q", "Back to Work tab"),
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
            kv("j / k", "Move cursor / select file (files focused) / select entry (comments focused)"),
            kv("v", "Toggle visual line-range selection (diff pane) / toggle viewed (files panel)"),
            kv("c", "Comment on cursor line or visual range (queues it)"),
            kv("a", "Add a local annotation (not part of the review) on cursor line or visual range"),
            kv("A", "Add a general local note about the PR, not tied to any line"),
            kv("n", "Browse all local notes for this PR — jump to a line, edit, or delete"),
            kv("D", "Delete the pending comment or local annotation under the cursor"),
            kv("R", "Submit queued comments as a review"),
            kv("[[q", "Previous file (wraps to last)"),
            kv("]]q", "Next file (wraps to first)"),
            kv("Ctrl+d / Ctrl+u", "Half-page down / up, or jump 5 files"),
            kv("g / G", "Top / bottom, or first / last file"),
            kv("Tab", "Cycle focus: diff -> files changed panel -> comments panel"),
            kv("Enter", "Jump to selected file's diff (files focused) / edit selected note (comments focused)"),
            kv("O", "Open in browser (Firefox)"),
            kv("?", "This help"),
            kv("Backspace / q", "Back to PR detail"),
        ],
    }
}
