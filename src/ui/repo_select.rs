use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, List, ListItem},
};

use crate::app::App;

pub(crate) fn render_repos_tab(frame: &mut Frame, app: &App, content_area: Rect) {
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
