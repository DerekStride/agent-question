//! Single-request frontend. J/K switch requests without opening a queue pane.
use chrono::{DateTime, Utc};
use crossterm::event::KeyEvent;
use ratatui::{layout::Rect, Frame};

use crate::store::Store;
use crate::tui::{
    app::{App, FocusPane},
    ui, Frontend,
};

pub struct Focused;

impl Frontend for Focused {
    fn handle_key(&self, app: &mut App, key: KeyEvent, store: &Store) {
        // Esc and backing out of Q1 must never leave input in an invisible list.
        app.focus = FocusPane::Workspace;
        app.handle_key(key, store);
        app.focus = FocusPane::Workspace;
    }

    fn render(&self, frame: &mut Frame, area: Rect, app: &App, now: DateTime<Utc>) {
        let area = area.intersection(frame.area());
        let [header, editor, footer] = ui::regions(area);
        ui::render_header(frame, app, header);
        if app.current_list().is_empty() {
            ui::render_empty_state(frame, app, editor);
        } else {
            ui::render_workspace(frame, app, now, editor);
        }
        ui::render_footer(frame, app, footer, "J/K requests · ");
        ui::render_dialog(
            frame,
            app,
            area,
            [
                ("j / k  or  ↓ / ↑", "Move between options"),
                (
                    "h / ←  or  Shift+Tab",
                    "Previous question (stop at the first)",
                ),
                ("J / K", "Next / previous request"),
            ],
        );
    }
}
