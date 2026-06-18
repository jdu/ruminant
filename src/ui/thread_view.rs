use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, Borders, Paragraph, Wrap},
};

use crate::app::{App, BODY_WRAP_WIDTH, word_wrap};
use crate::github::types::Issue;
use crate::ui::common::{base_layout, render_status_bar, render_title_bar, sep_line};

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

pub(crate) fn render_thread_view(frame: &mut Frame, app: &App) {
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
