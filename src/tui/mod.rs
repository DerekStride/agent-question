pub mod app;
pub mod ui;

use std::{
    fs, io,
    path::Path,
    sync::mpsc,
    time::{Duration, SystemTime},
};

use anyhow::{Context, Result};
use chrono::Utc;
use crossterm::{
    event::{self, Event, KeyEventKind},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use notify::{Event as NotifyEvent, RecommendedWatcher, RecursiveMode, Watcher};
use ratatui::{backend::CrosstermBackend, Terminal};

use crate::{
    store::Store,
    tui::app::{App, ViewMode},
};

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
struct StoreSig {
    active: FileSig,
    history: FileSig,
}

impl StoreSig {
    fn capture(store: &Store) -> Self {
        Self {
            active: FileSig::capture(&store.active_path()),
            history: FileSig::capture(&store.history_path()),
        }
    }
}

/// Launch the interactive TUI over `active.jsonl` and `history.jsonl`.
pub fn run(store: &Store, initial_view: ViewMode) -> Result<()> {
    // Ensure state directory exists so the filesystem watcher can attach immediately.
    fs::create_dir_all(store.dir())
        .with_context(|| format!("creating state directory {}", store.dir().display()))?;

    let (active, history) = store.snapshot()?;
    let display_dir = display_path(store.dir());
    let mut app = App::new(active, history, initial_view, display_dir);
    let mut last_sig = StoreSig::capture(store);

    // Watch the state directory for external JSONL changes.
    let (fs_tx, fs_rx) = mpsc::channel::<()>();
    let _watcher = start_watcher(store.dir(), fs_tx);

    let mut guard = TerminalGuard::enter()?;

    loop {
        guard
            .terminal
            .draw(|frame| ui::render(frame, &app, Utc::now()))
            .context("drawing TUI frame")?;

        if app.should_quit {
            break;
        }

        // Wait up to 150ms for keyboard/resize events so file changes & relative timestamps stay responsive.
        if event::poll(Duration::from_millis(150)).context("polling terminal events")? {
            if let Event::Key(key) = event::read().context("reading terminal event")? {
                if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
                    app.handle_key(key, store);
                    // Capture our own write signature so we don't treat local submissions as external edits.
                    last_sig = StoreSig::capture(store);
                }
            }
        }

        // Drain fs-watcher events; atomic rename changes inode + mtime, so comparing
        // signatures catches every real write while ignoring .lock touches and our own writes.
        while fs_rx.try_recv().is_ok() {}

        let current_sig = StoreSig::capture(store);
        if current_sig != last_sig {
            last_sig = current_sig;
            app.reload_from_store(store, true);
        }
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
