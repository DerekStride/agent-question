#[macro_use]
#[path = "../src/test_backends.rs"]
mod test_backends;

use agent_question::{
    schema::RequestInput,
    store::Store,
    tui::{
        app::{App, ViewMode},
        Focused, Frontend, Inbox,
    },
};
use chrono::Utc;
use crossterm::event::{KeyCode::*, KeyEvent, KeyModifiers};
use ratatui::{backend::TestBackend, layout::Rect, Terminal};
use serde_json::json;

backend_specs!(super::Store::new, super::Store::sqlite; focused_host, inbox_host);

fn focused_host(open: fn(std::path::PathBuf) -> Store) {
    exercise(Focused, false, open).unwrap();
}

fn inbox_host(open: fn(std::path::PathBuf) -> Store) {
    exercise(Inbox, true, open).unwrap();
}

fn exercise(
    screen: impl Frontend,
    sidebar: bool,
    open: fn(std::path::PathBuf) -> Store,
) -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = open(dir.path().into());
    let mut app = App::from_store(&store, ViewMode::Active)?;
    let input: RequestInput = serde_json::from_value(json!({
        "questions": [{"id":"mode", "kind":"single_select", "prompt":"Which mode?", "options":["Fast","Safe"]}]
    }))?;
    let request = store.create(
        input.clone().into_spec()?,
        serde_json::from_value(json!({"id":"worker"}))?,
    )?;
    let mut other = input.into_spec()?;
    other.subject = "Second request".into();
    store.create(other, serde_json::from_value(json!({"id":"worker"}))?)?;
    app.reload_from_store(&store, true);

    let mut terminal = Terminal::new(TestBackend::new(150, 42))?;
    let area = Rect::new(45, 2, 100, 38);
    let mut draw = |app: &App| -> String {
        let frame = terminal
            .draw(|frame| screen.render(frame, area, app, Utc::now()))
            .unwrap();
        let mut text = String::new();
        for (i, cell) in frame.buffer.content.iter().enumerate() {
            let (x, y) = frame.buffer.pos_of(i);
            if area.contains((x, y).into()) {
                text.push_str(cell.symbol());
            } else {
                assert_eq!(cell.symbol(), " ", "overwrote host at {x},{y}");
            }
        }
        text
    };
    let first = draw(&app);
    assert!(first.contains("Which mode?"));
    assert_eq!(first.contains("Pending Queue"), sidebar);
    assert_eq!(first.contains("Second request"), sidebar);
    if !sidebar {
        for key in [Esc, Char('h'), Char('J')] {
            screen.handle_key(&mut app, KeyEvent::new(key, KeyModifiers::NONE), &store);
        }
        assert!(draw(&app).contains("Second request"));
        screen.handle_key(
            &mut app,
            KeyEvent::new(Char('K'), KeyModifiers::NONE),
            &store,
        );
        screen.handle_key(&mut app, KeyEvent::new(Left, KeyModifiers::NONE), &store);
    }

    enum Event {
        Key(crossterm::event::KeyCode),
        Complete,
    }
    use Event::*;
    let mut events = [
        Key(Char('?')),
        Key(Esc),
        Key(Char('1')),
        Key(Tab),
        Key(Enter),
        Key(Char('H')),
        Key(Char('2')),
        Key(Tab),
        Key(Enter),
        Complete,
        Key(Char('q')),
    ]
    .into_iter();
    let mut revisions = Vec::new();
    for event in events.by_ref() {
        let Key(code) = event else { break };
        screen.handle_key(&mut app, KeyEvent::new(code, KeyModifiers::NONE), &store);
        let rendered = draw(&app);
        if !sidebar {
            assert!(!rendered.contains("Queue List"));
            assert!(!rendered.contains("Pending Queue"));
        }
        assert!(!app.should_quit);
        if code == Enter {
            let record = store.list_history()?.pop().unwrap();
            assert_eq!(record.id, request.id);
            let answer = &record.response.unwrap().answers[0];
            revisions.push((record.revision, answer.selected[0].label.clone()));
        }
    }
    assert_eq!(
        revisions,
        [(1, "Fast".to_string()), (2, "Safe".to_string())]
    );
    assert_eq!(events.len(), 1);
    Ok(())
}
