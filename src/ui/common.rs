//! Layout, chrome, and styling helpers shared across the various screens.

use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
};

use crate::app::App;
use crate::github::types::Label;

/// Splits a screen into title bar (1 line), content (rest), status bar (1 line).
pub(crate) fn base_layout(area: Rect) -> (Rect, Rect, Rect) {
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

pub(crate) fn render_title_bar(frame: &mut Frame, area: Rect, left: &str, right: &str) {
    let title = Line::from(vec![
        Span::styled(" ruminant ", Style::default().fg(Color::Black).bg(Color::Cyan)),
        Span::raw(" "),
        Span::styled(left.to_string(), Style::default().fg(Color::White).add_modifier(Modifier::BOLD)),
        Span::raw(" "),
        Span::styled(right.to_string(), Style::default().fg(Color::DarkGray)),
    ]);
    frame.render_widget(Paragraph::new(title), area);
}

pub(crate) fn render_status_bar(frame: &mut Frame, area: Rect, keys: &str, app: &App) {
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

pub(crate) fn highlight_cursor(line: Line<'static>, lnum: u16, cursor: u16) -> Line<'static> {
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

// ── Popups ────────────────────────────────────────────────────────────────────

pub(crate) fn centered_rect(percent_x: u16, percent_y: u16, r: Rect) -> Rect {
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
pub(crate) fn centered_rect_fixed(percent_x: u16, height: u16, r: Rect) -> Rect {
    let margin_h = r.width.saturating_sub(r.width * percent_x / 100) / 2;
    let margin_v = r.height.saturating_sub(height) / 2;
    Rect {
        x: r.x + margin_h,
        y: r.y + margin_v,
        width: r.width.saturating_sub(margin_h * 2),
        height,
    }
}

// ── Document section separator ───────────────────────────────────────────────

pub(crate) fn sep_line(title: &str, width: u16) -> Line<'static> {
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

// ── Labels / colors ───────────────────────────────────────────────────────────

pub(crate) fn label_span(label: &Label) -> Span<'static> {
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

pub(crate) fn hex_to_color(hex: &str) -> Color {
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

// ── Forms ─────────────────────────────────────────────────────────────────────

pub(crate) fn block_with_focus(title: &str, focused: bool) -> Block<'static> {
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
