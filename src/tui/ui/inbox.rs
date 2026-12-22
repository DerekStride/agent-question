//! Inbox frontend with a responsive queue pane.
use super::super::Frontend;
use super::*;
use crate::schema::RequestStatus;
use ratatui::widgets::{List, ListItem, ListState};

pub struct Inbox;

impl Frontend for Inbox {
    fn handle_key(
        &self,
        app: &mut App,
        key: crossterm::event::KeyEvent,
        store: &crate::store::Store,
    ) {
        app.handle_key(key, store);
    }

    fn render(&self, frame: &mut Frame, area: Rect, app: &App, now: DateTime<Utc>) {
        let area = area.intersection(frame.area());
        let [header, body, footer] = regions(area);
        render_header(frame, app, header);
        render_body(frame, app, now, body);
        render_footer(frame, app, footer, "");
        render_dialog(
            frame,
            app,
            area,
            [
                (
                    "j / k  or  ↓ / ↑",
                    "Move options (Workspace) or requests (Queue List)",
                ),
                (
                    "h / ←  or  Shift+Tab",
                    "Previous question tab (at Q1, returns to Queue List, saving progress)",
                ),
                (
                    "Esc  /  J / K",
                    "Return to Queue List / jump next or previous request",
                ),
            ],
        );
    }
}

fn render_body(frame: &mut Frame, app: &App, now: DateTime<Utc>, area: Rect) {
    if app.current_list().is_empty() {
        render_empty_state(frame, app, area);
        return;
    }

    // Two-pane layout on wide screens; single focused pane on narrow screens.
    if area.width >= 84 {
        let panes = Layout::horizontal([Constraint::Percentage(30), Constraint::Percentage(70)])
            .split(area);
        render_queue_list(frame, app, now, panes[0]);
        render_workspace(frame, app, now, panes[1]);
    } else if app.focus == FocusPane::List {
        render_queue_list(frame, app, now, area);
    } else {
        render_workspace(frame, app, now, area);
    }
}

fn render_queue_list(frame: &mut Frame, app: &App, now: DateTime<Utc>, area: Rect) {
    let focused = app.focus == FocusPane::List;
    let border_color = if focused {
        ALUCARD_PINK
    } else {
        ALUCARD_BORDER
    };
    let title = match app.view {
        ViewMode::Active => " Pending Queue ",
        ViewMode::History => " History ",
    };

    let items: Vec<ListItem> = app
        .current_list()
        .iter()
        .map(|req| {
            let has_draft_progress = app
                .drafts
                .get(&req.id)
                .is_some_and(|d| d.dirty && req.status == RequestStatus::Pending);

            let status_span = match req.status {
                RequestStatus::Pending if has_draft_progress => {
                    Span::styled("◐ ", Style::default().fg(ALUCARD_PURPLE))
                }
                RequestStatus::Pending => Span::styled("● ", Style::default().fg(ALUCARD_YELLOW)),
                RequestStatus::Answered => Span::styled("✓ ", Style::default().fg(ALUCARD_GREEN)),
                RequestStatus::Dismissed => Span::styled("✕ ", Style::default().fg(ALUCARD_RED)),
            };

            let rev_text = if req.revision > 1 {
                format!(" r{}", req.revision)
            } else {
                String::new()
            };
            let q_count = format!("{}q", req.questions.len());
            let age = format_relative_age(now, req.updated_at);

            let line1 = Line::from(vec![
                status_span,
                Span::styled(
                    req.subject.clone(),
                    Style::default().fg(ALUCARD_FG).add_modifier(Modifier::BOLD),
                ),
            ]);
            let line2 = Line::from(vec![
                Span::raw("  "),
                Span::styled(req.agent.id.clone(), Style::default().fg(ALUCARD_CYAN)),
                Span::styled(
                    format!(" · {q_count}{rev_text} · {age}"),
                    Style::default().fg(ALUCARD_COMMENT),
                ),
            ]);
            ListItem::new(vec![line1, line2])
        })
        .collect();

    let list = List::new(items)
        .block(
            Block::default()
                .title(Span::styled(
                    title,
                    Style::default()
                        .fg(if focused {
                            ALUCARD_PINK
                        } else {
                            ALUCARD_SUBTLE
                        })
                        .add_modifier(Modifier::BOLD),
                ))
                .borders(Borders::ALL)
                .border_style(Style::default().fg(border_color)),
        )
        .highlight_style(
            Style::default()
                .bg(ALUCARD_SELECTION)
                .fg(ALUCARD_FG)
                .add_modifier(Modifier::BOLD),
        );

    let mut state = ListState::default();
    state.select(app.selected_index());
    frame.render_stateful_widget(list, area, &mut state);
}
