mod app;
mod cache;
mod config;
mod diff_notes;
mod github;
mod tasks;
mod ui;

use std::panic;

use anyhow::Result;
use crossterm::event::{Event, EventStream};
use futures::StreamExt;
use ratatui::backend::Backend;
use ratatui::Terminal;
use tokio::sync::mpsc::error::TryRecvError;
use tokio::time::{Duration, interval};

use app::{App, RefreshUpdate, Screen};
use github::GitHubClient;

#[tokio::main]
async fn main() -> Result<()> {
    let cfg = match config::load_config() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("ruminant: {}", e);
            std::process::exit(1);
        }
    };

    let github = GitHubClient::new(cfg.github_token.clone())?;
    let mut app = App::new(cfg.repos, github, cfg.github_token.clone());
    if app.repos.is_empty() {
        // No repos yet: land on the Repos tab so the user can add some via the
        // picker (press `e`) rather than exiting outright.
        app.status = Some("No repos configured — press 'e' to add repositories.".into());
    }

    let original_hook = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        ratatui::restore();
        original_hook(info);
    }));

    let mut terminal = ratatui::init();

    // Fetch current user in the background so "Assigned to me" filter works.
    if let Ok(login) = app.github.get_current_user().await {
        app.current_user = Some(login);
    }
    app.refresh_work_data();

    let result = run_app(&mut terminal, &mut app).await;
    ratatui::restore();
    result
}

async fn run_app<B: Backend>(terminal: &mut Terminal<B>, app: &mut App) -> Result<()> {
    let mut events = EventStream::new();
    let mut tick = interval(Duration::from_millis(100));

    loop {
        terminal.draw(|frame| ui::render(frame, app))?;

        // Keep view heights in sync with the actual terminal height.
        let term_height = terminal.size()?.height;
        app.detail_view_height = term_height.saturating_sub(4);
        // Thread view: total - title(1) - status(1) - reply_box(6) - borders(2)
        app.thread_view_height = term_height.saturating_sub(10);
        app.pr_diff_view_height = term_height.saturating_sub(4);

        // Keep the detail document's wrap width in sync with the actual
        // terminal width (matches `inner_width` in render_issue_detail).
        // total_lines depends on this, so the layout must be recomputed
        // whenever it changes or scroll bounds drift out of sync with what's
        // actually rendered.
        let new_detail_view_width = terminal.size()?.width.saturating_sub(2);
        if new_detail_view_width != app.detail_view_width {
            app.detail_view_width = new_detail_view_width;
            if matches!(app.screen, Screen::IssueDetail | Screen::PrDetail) {
                app.detail_layout = app.compute_layout();
            }
        }

        // Drain any tree-load results (non-blocking).
        if let Some(mut rx) = app.tree_rx.take() {
            match rx.try_recv() {
                Ok(msg) => {
                    app.apply_tree_update(msg);
                }
                Err(TryRecvError::Empty) => {
                    app.tree_rx = Some(rx);
                }
                Err(TryRecvError::Disconnected) => {
                    app.tree_loading = false;
                }
            }
        }

        // Drain sub-issues load result (non-blocking).
        if let Some(mut rx) = app.sub_issues_rx.take() {
            match rx.try_recv() {
                Ok(msg) => app.apply_sub_issues_update(msg),
                Err(TryRecvError::Empty) => { app.sub_issues_rx = Some(rx); }
                Err(TryRecvError::Disconnected) => { app.sub_issues_loading = false; }
            }
        }

        // Drain discussion refresh result (non-blocking).
        if let Some(mut rx) = app.disc_refresh_rx.take() {
            match rx.try_recv() {
                Ok(msg) => app.apply_disc_update(msg),
                Err(TryRecvError::Empty) => { app.disc_refresh_rx = Some(rx); }
                Err(TryRecvError::Disconnected) => { app.disc_loading = false; }
            }
        }

        // Drain repo picker load result (non-blocking).
        if let Some(mut rx) = app.repo_picker_rx.take() {
            match rx.try_recv() {
                Ok(msg) => app.apply_repo_picker_update(msg),
                Err(TryRecvError::Empty) => { app.repo_picker_rx = Some(rx); }
                Err(TryRecvError::Disconnected) => { app.repo_picker_loading = false; }
            }
        }

        // Drain pull requests refresh result (non-blocking).
        if let Some(mut rx) = app.pr_refresh_rx.take() {
            match rx.try_recv() {
                Ok(msg) => app.apply_pr_update(msg),
                Err(TryRecvError::Empty) => { app.pr_refresh_rx = Some(rx); }
                Err(TryRecvError::Disconnected) => { app.pr_loading = false; }
            }
        }

        // Drain any available refresh progress messages (non-blocking).
        // We take the receiver out so app is freely borrowable for apply_refresh_update.
        if let Some(mut rx) = app.refresh_rx.take() {
            let mut done = false;
            loop {
                match rx.try_recv() {
                    Ok(msg) => {
                        done = matches!(&msg, RefreshUpdate::Done { .. } | RefreshUpdate::Error(_));
                        app.apply_refresh_update(msg);
                        if done {
                            break;
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        app.loading = false;
                        done = true;
                        break;
                    }
                }
            }
            if !done {
                app.refresh_rx = Some(rx);
            }
        }

        tokio::select! {
            _ = tick.tick() => {
                // Re-draw to show refresh progress; no key to handle.
            }
            event = events.next() => {
                match event {
                    Some(Ok(Event::Key(key))) => app.handle_key(key).await?,
                    Some(Ok(Event::Resize(_, _))) => {}
                    Some(Err(e)) => return Err(e.into()),
                    None => break,
                    _ => {}
                }
            }
        }

        if app.should_quit {
            break;
        }
    }

    Ok(())
}
