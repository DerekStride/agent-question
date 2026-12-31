//! Embed the question UI with [App::from_store] and [Frontend::render].
//! Route key presses to [Frontend::handle_key] and call [App::reload_from_store]
//! with `true` when another process changes the queue. The host decides
//! whether to honor [App::should_quit] or stop on its own completion event.
//! [run] provides the standalone terminal and watcher loop.

pub mod app;
pub mod ui;

pub use ui::{Focused, Inbox};

use std::{
    fs, io,
    io::Write,
    path::Path,
    sync::mpsc,
    time::{Duration, SystemTime},
};

use anyhow::{Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::{DateTime, Utc};
use crossterm::{
    event::{self, Event, KeyEvent, KeyEventKind},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use notify::{Event as NotifyEvent, RecommendedWatcher, RecursiveMode, Watcher};
use ratatui::{backend::CrosstermBackend, layout::Rect, Frame, Terminal};

use crate::{
    store::{Store, StorePaths},
    tui::app::{App, ViewMode},
};

/// A question screen that can be hosted without starting the standalone loop.
pub trait Frontend {
    fn handle_key(&self, app: &mut App, key: KeyEvent, store: &Store);
    fn render(&self, frame: &mut Frame, area: Rect, app: &App, now: DateTime<Utc>);
}

struct TerminalGuard {
    terminal: Terminal<CrosstermBackend<io::Stdout>>,
}

impl TerminalGuard {
    fn enter() -> Result<Self> {
        enable_raw_mode().context("enabling terminal raw mode")?;
        let mut stdout = io::stdout();
        execute!(stdout, EnterAlternateScreen).context("entering alternate screen")?;
        let backend = CrosstermBackend::new(stdout);
        let terminal = Terminal::new(backend).context("initializing ratatui terminal")?;
        Ok(Self { terminal })
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = write!(
            self.terminal.backend_mut(),
            "\x1b]7501;state=clear:id=agent-question\x1b\\"
        );
        let _ = self.terminal.backend_mut().flush();
        let _ = disable_raw_mode();
        let _ = execute!(self.terminal.backend_mut(), LeaveAlternateScreen);
        let _ = self.terminal.show_cursor();
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileSig {
    exists: bool,
    len: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    ino: u64,
}

impl FileSig {
    fn capture(path: &Path) -> Self {
        match fs::metadata(path) {
            Ok(meta) => Self {
                exists: true,
                len: meta.len(),
                modified: meta.modified().ok(),
                #[cfg(unix)]
                ino: std::os::unix::fs::MetadataExt::ino(&meta),
            },
            Err(_) => Self {
                exists: false,
                len: 0,
                modified: None,
                #[cfg(unix)]
                ino: 0,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum StoreSig {
    Filesystem(FileSig, FileSig),
    Sqlite(FileSig, FileSig),
}

impl StoreSig {
    fn refresh(&mut self, store: &Store, app: &mut App) {
        let observed = Self::capture(store);
        if observed != *self && app.reload_from_store(store, true) {
            *self = observed;
        }
    }

    fn capture(store: &Store) -> Self {
        match store.paths() {
            StorePaths::Filesystem {
                active, history, ..
            } => Self::Filesystem(FileSig::capture(&active), FileSig::capture(&history)),
            StorePaths::Sqlite { database, .. } => {
                let mut wal = database.clone().into_os_string();
                wal.push("-wal");
                Self::Sqlite(
                    FileSig::capture(&database),
                    FileSig::capture(Path::new(&wal)),
                )
            }
        }
    }
}

// OSC 7501 is ignored by terminals that do not support program status.
// Count requests, not individual questions: each request is answered as a unit.
fn program_status(count: usize) -> String {
    if count == 0 {
        return "\x1b]7501;state=clear:id=agent-question\x1b\\".to_string();
    }
    let message = format!(
        "{count} pending question request{}",
        if count == 1 { "" } else { "s" }
    );
    format!(
        "\x1b]7501;state=blocked:kind=question:id=agent-question:app=agent-question:msg={}\x1b\\",
        STANDARD.encode(message)
    )
}

/// Launch the interactive TUI over the selected store.
pub fn run(store: &Store, initial_view: ViewMode, frontend: impl Frontend) -> Result<()> {
    // Ensure state directory exists so the filesystem watcher can attach immediately.
    fs::create_dir_all(store.dir())
        .with_context(|| format!("creating state directory {}", store.dir().display()))?;

    // Sample before reading so a concurrent write cannot be acknowledged unseen.
    let mut last_sig = StoreSig::capture(store);
    let mut app = App::from_store(store, initial_view)?;

    // Watch the state directory for external storage changes.
    let (fs_tx, fs_rx) = mpsc::channel::<()>();
    let _watcher = start_watcher(store.dir(), fs_tx);

    let mut guard = TerminalGuard::enter()?;
    let mut reported_count = None;

    loop {
        let count = app.active.len();
        if reported_count != Some(count) {
            write!(guard.terminal.backend_mut(), "{}", program_status(count))
                .context("reporting terminal status")?;
            guard
                .terminal
                .backend_mut()
                .flush()
                .context("flushing terminal status")?;
            reported_count = Some(count);
        }
        guard
            .terminal
            .draw(|frame| frontend.render(frame, frame.area(), &app, Utc::now()))
            .context("drawing TUI frame")?;

        if app.should_quit {
            break;
        }

        // Wait up to 150ms for keyboard/resize events so file changes & relative timestamps stay responsive.
        if event::poll(Duration::from_millis(150)).context("polling terminal events")? {
            if let Event::Key(key) = event::read().context("reading terminal event")? {
                if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
                    frontend.handle_key(&mut app, key, store);
                }
            }
        }

        // A key may coincide with an external write, even on local submission.
        while fs_rx.try_recv().is_ok() {}
        last_sig.refresh(store, &mut app);
    }

    Ok(())
}

fn start_watcher(dir: &Path, tx: mpsc::Sender<()>) -> Option<RecommendedWatcher> {
    let mut watcher = notify::recommended_watcher(
        move |res: std::result::Result<NotifyEvent, notify::Error>| {
            if res.is_ok() {
                let _ = tx.send(());
            }
        },
    )
    .ok()?;
    watcher.watch(dir, RecursiveMode::NonRecursive).ok()?;
    Some(watcher)
}

fn display_path(path: &Path) -> String {
    let rendered = path.display().to_string();
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            if let Some(rest) = rendered.strip_prefix(&home) {
                return format!("~{rest}");
            }
        }
    }
    rendered
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_reports_pending_requests_and_clears_when_empty() {
        assert_eq!(
            program_status(0),
            "\x1b]7501;state=clear:id=agent-question\x1b\\"
        );
        for (count, text) in [
            (1, "1 pending question request"),
            (2, "2 pending question requests"),
        ] {
            assert_eq!(program_status(count), format!(
                "\x1b]7501;state=blocked:kind=question:id=agent-question:app=agent-question:msg={}\x1b\\",
                STANDARD.encode(text)
            ));
        }
    }

    #[test]
    fn failed_snapshot_keeps_previous_signature() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().into());
        let mut app = App::from_store(&store, ViewMode::Active).unwrap();
        let mut applied = StoreSig::capture(&store);
        let before = applied.clone();
        fs::write(dir.path().join("active.jsonl"), "").unwrap();
        let lock = dir.path().join(".lock");
        let _socket = std::os::unix::net::UnixListener::bind(&lock).unwrap();
        applied.refresh(&store, &mut app);
        assert_eq!(applied, before);
        assert_ne!(applied, StoreSig::capture(&store));
        fs::remove_file(lock).unwrap();
        applied.refresh(&store, &mut app);
        assert_eq!(applied, StoreSig::capture(&store));
    }
}
