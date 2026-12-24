#[macro_use]
#[path = "../src/test_backends.rs"]
mod test_backends;

use std::{fs, os::unix::fs::PermissionsExt, path::Path, thread, time::Duration};

use assert_cmd::Command;
use predicates::prelude::*;
use serde_json::{json, Value};
use tempfile::TempDir;

fn default_command(state_dir: &Path) -> Command {
    let mut cmd = Command::cargo_bin("agent-question").unwrap();
    cmd.env("AGENT_QUESTION_DIR", state_dir)
        .env_remove("AGENT_QUESTION_BACKEND")
        .env_remove("AGENT_QUESTION_SESSION_ID")
        .env_remove("AGENT_QUESTION_SESSION_FILE")
        .env_remove("AGENT_ID_SESSION_ID");
    cmd
}

fn commands_for(backend: &'static str) -> impl Fn(&Path) -> Command + Copy {
    move |dir| {
        let mut cmd = default_command(dir);
        cmd.env("AGENT_QUESTION_BACKEND", backend);
        cmd
    }
}

backend_specs!("filesystem", "sqlite";
    skill_flag_prints_manual_without_touching_state,
    integrates_with_agent_id_and_falls_back_to_session_id,
    full_lifecycle_schema_validation_override_and_history_revision,
    watch_wait_picks_up_asynchronous_answer,
    dismiss_moves_pending_to_history,
    local_backends_serialize_concurrent_edits,
);

fn skill_flag_prints_manual_without_touching_state(backend: &'static str) {
    let dir = TempDir::new().unwrap();
    let missing_state = dir.path().join("should-not-exist");

    commands_for(backend)(&missing_state)
        .arg("--skill")
        .assert()
        .success()
        .stdout(predicate::str::contains("agent-question ask"))
        .stdout(predicate::str::contains("XDG_STATE_HOME"));

    assert!(!missing_state.exists());
}

#[test]
fn uses_xdg_state_home_by_default() {
    let dir = TempDir::new().unwrap();
    let xdg_state = dir.path().join("xdg-state");

    let output = Command::cargo_bin("agent-question")
        .unwrap()
        .env_remove("AGENT_QUESTION_BACKEND")
        .env_remove("AGENT_QUESTION_DIR")
        .env("XDG_STATE_HOME", &xdg_state)
        .args(["path", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let paths: Value = serde_json::from_slice(&output).unwrap();
    let expected_dir = xdg_state.join("agent-question");
    assert_eq!(paths["dir"], expected_dir.display().to_string());
    assert_eq!(
        paths["active"],
        expected_dir.join("active.jsonl").display().to_string()
    );
    assert_eq!(
        paths["history"],
        expected_dir.join("history.jsonl").display().to_string()
    );
}

fn integrates_with_agent_id_and_falls_back_to_session_id(backend: &'static str) {
    let run = commands_for(backend);
    let dir = TempDir::new().unwrap();
    let state = dir.path().join("state");
    let fake_bin = dir.path().join("bin");
    fs::create_dir_all(&fake_bin).unwrap();

    // Fake `agent-id` binary returning a structured assignment for `sess-known`.
    let fake_agent_id = fake_bin.join("agent-id");
    fs::write(
        &fake_agent_id,
        r#"#!/bin/sh
if [ "$1" = "lookup" ] && [ "$2" = "sess-known" ]; then
  cat <<'JSON'
{
  "version": 1,
  "session_id": "sess-known",
  "name": "Peziza Humber of Lighthouse",
  "slug": "peziza-humber-lighthouse",
  "cwd": "/tmp/fake-repo",
  "extensions": {
    "omp": {
      "data": { "session_file": "/tmp/sessions/sess-known.jsonl", "state": "working" },
      "updated_at": "2026-12-18T14:00:00Z"
    }
  }
}
JSON
  exit 0
fi
exit 1
"#,
    )
    .unwrap();
    let mut perms = fs::metadata(&fake_agent_id).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&fake_agent_id, perms).unwrap();

    // With agent-id installed & session registered: enriched with slug, name, session_file, cwd.
    let out = run(&state)
        .env("PATH", format!("{}:/usr/bin:/bin", fake_bin.display()))
        .args([
            "ask",
            "--session-id",
            "sess-known",
            "--question",
            "Need direction?",
            "--json",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let record: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(record["agent"]["id"], "peziza-humber-lighthouse");
    assert_eq!(record["agent"]["slug"], "peziza-humber-lighthouse");
    assert_eq!(record["agent"]["name"], "Peziza Humber of Lighthouse");
    assert_eq!(record["agent"]["session_id"], "sess-known");
    assert_eq!(
        record["agent"]["session_file"],
        "/tmp/sessions/sess-known.jsonl"
    );

    // Without agent-id on PATH: cleanly falls back to session_id!
    let empty_bin = dir.path().join("empty-bin");
    fs::create_dir_all(&empty_bin).unwrap();
    let fallback_out = run(&state)
        .env("PATH", empty_bin.display().to_string())
        .args([
            "ask",
            "--session-id",
            "raw-session-123",
            "--question",
            "Fallback works?",
            "--json",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let fallback: Value = serde_json::from_slice(&fallback_out).unwrap();
    assert_eq!(fallback["agent"]["id"], "raw-session-123");
    assert_eq!(fallback["agent"]["session_id"], "raw-session-123");
    assert!(fallback["agent"].get("slug").is_none());
}

fn full_lifecycle_schema_validation_override_and_history_revision(backend: &'static str) {
    let run = commands_for(backend);
    let dir = TempDir::new().unwrap();
    let state = dir.path().join("state");

    let spec = json!({
        "subject": "Migration plan",
        "context": "Moving from v1 to v2",
        "metadata": { "pr": 99, "area": "storage" },
        "questions": [
            {
                "id": "mode",
                "label": "Mode",
                "prompt": "Pick rollout mode",
                "kind": "single_select",
                "options": [
                    { "value": "canary", "label": "Canary", "recommended": true },
                    { "value": "direct", "label": "Direct" }
                ]
            },
            {
                "id": "checks",
                "label": "Checks",
                "prompt": "Blocking checks",
                "kind": "multi_select",
                "options": ["lint", "unit", "e2e"]
            },
            {
                "id": "notes",
                "label": "Notes",
                "prompt": "Additional context",
                "kind": "free_text"
            }
        ]
    });

    let created_bytes = run(&state)
        .args(["ask", "--input", "-", "--session-id", "sess-a", "--json"])
        .write_stdin(spec.to_string())
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let created: Value = serde_json::from_slice(&created_bytes).unwrap();
    let id = created["id"].as_str().unwrap().to_string();
    assert_eq!(created["status"], "pending");
    assert_eq!(created["revision"], 0);
    assert_eq!(created["metadata"]["pr"], 99);

    assert_eq!(
        state.join("questions.sqlite3").is_file(),
        backend == "sqlite"
    );
    assert_eq!(
        state.join("active.jsonl").is_file(),
        backend == "filesystem"
    );

    // Appears in active list, not in history.
    run(&state)
        .args(["list", "--json"])
        .assert()
        .success()
        .stdout(predicate::str::contains(&id));
    run(&state)
        .args(["list", "--history", "--json"])
        .assert()
        .success()
        .stdout("[]\n");

    // Rejects selecting 2 options on single_select!
    run(&state)
        .args([
            "answer",
            &id,
            "--select",
            "mode:canary",
            "--select",
            "mode:direct",
            "--skip-question",
            "checks",
            "--skip-question",
            "notes",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("at most one option"));

    // Rejects selecting an option on free_text!
    run(&state)
        .args([
            "answer",
            &id,
            "--select",
            "mode:canary",
            "--skip-question",
            "checks",
            "--select",
            "notes:bogus",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("free_text"));

    // Valid answer: multi-select chooses 2 options, single_select chooses option + extra notes!
    let answered_bytes = run(&state)
        .args([
            "answer",
            &id[..10],
            "--select",
            "mode:canary",
            "--notes-for",
            "mode:Start at 1%",
            "--select",
            "checks:unit",
            "--select",
            "checks:e2e",
            "--notes-for",
            "notes:Coordinate with SRE",
            "--json",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let answered: Value = serde_json::from_slice(&answered_bytes).unwrap();
    assert_eq!(answered["status"], "answered");
    assert_eq!(answered["revision"], 1);
    assert_eq!(
        answered["response"]["answers"][0]["selected"][0]["value"],
        "canary"
    );
    assert_eq!(
        answered["response"]["answers"][0]["selected"][0]["label"],
        "Canary"
    );
    assert_eq!(answered["response"]["answers"][0]["notes"], "Start at 1%");
    assert_eq!(
        answered["response"]["answers"][1]["selected"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    // Moved from active to history.
    run(&state)
        .args(["list", "--json"])
        .assert()
        .success()
        .stdout("[]\n");
    run(&state)
        .args(["list", "--history", "--session-id", "sess-a", "--json"])
        .assert()
        .success()
        .stdout(predicate::str::contains(&id));

    // Revise in history with pure free-form notes override (no options selected at all!).
    let revised_bytes = run(&state)
        .args([
            "answer",
            &id,
            "--notes",
            "Actually hold off on migration until next sprint.",
            "--json",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let revised: Value = serde_json::from_slice(&revised_bytes).unwrap();
    assert_eq!(revised["revision"], 2);
    assert_eq!(
        revised["response"]["notes"],
        "Actually hold off on migration until next sprint."
    );

    // Prune history cleanly.
    run(&state).args(["prune"]).assert().failure();
    run(&state)
        .args(["prune", "--all", "--dry-run", "--json"])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"removed_count\":1"));
    run(&state)
        .args(["prune", "--all", "--json"])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"remaining_count\":0"));
}

fn watch_wait_picks_up_asynchronous_answer(backend: &'static str) {
    let run = commands_for(backend);
    let dir = TempDir::new().unwrap();
    let state = dir.path().join("state");

    let created_bytes = run(&state)
        .args([
            "ask",
            "--session-id",
            "sess-watch",
            "--question",
            "Proceed?",
            "--option",
            "yes=Yes",
            "--option",
            "no=No",
            "--json",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let created: Value = serde_json::from_slice(&created_bytes).unwrap();
    let id = created["id"].as_str().unwrap().to_string();

    let state_clone = state.clone();
    let id_clone = id.clone();
    let answerer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(120));
        run(&state_clone)
            .args(["answer", &id_clone, "--select", "yes", "--notes", "ship it"])
            .assert()
            .success();
    });

    let watched_bytes = run(&state)
        .args(["watch", "--id", &id, "--wait", "--poll-ms", "50", "--json"])
        .timeout(Duration::from_secs(5))
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    answerer.join().unwrap();

    let watched: Value = serde_json::from_slice(&watched_bytes).unwrap();
    assert_eq!(watched["id"], id);
    assert_eq!(watched["status"], "answered");
    assert_eq!(watched["revision"], 1);
    assert_eq!(
        watched["response"]["answers"][0]["selected"][0]["value"],
        "yes"
    );
    assert_eq!(watched["response"]["answers"][0]["notes"], "ship it");
}

fn dismiss_moves_pending_to_history(backend: &'static str) {
    let run = commands_for(backend);
    let dir = TempDir::new().unwrap();
    let state = dir.path().join("state");

    let id = String::from_utf8(
        run(&state)
            .args(["ask", "--question", "Dismiss me?"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap()
    .trim()
    .to_string();

    let dismissed_bytes = run(&state)
        .args(["dismiss", &id, "--reason", "No longer relevant", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let dismissed: Value = serde_json::from_slice(&dismissed_bytes).unwrap();
    assert_eq!(dismissed["status"], "dismissed");
    assert_eq!(dismissed["revision"], 1);
    assert_eq!(dismissed["response"]["notes"], "No longer relevant");

    run(&state)
        .args(["show", &id])
        .assert()
        .success()
        .stdout(predicate::str::contains("dismissed"))
        .stdout(predicate::str::contains("No longer relevant"));
}

#[test]
fn selection_is_explicit_and_backends_are_isolated() {
    let dir = TempDir::new().unwrap();
    let state = dir.path().join("queue");
    default_command(&state)
        .args(["list", "--backend", "http"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("HTTP backend not implemented"));
    assert!(!state.exists());
    default_command(&state)
        .args(["ask", "--question", "Default?"])
        .assert()
        .success();
    let original = fs::read(state.join("active.jsonl")).unwrap();
    commands_for("http")(&state)
        .args(["--backend", "sqlite", "list", "--json"])
        .assert()
        .success()
        .stdout("[]\n");
    let db = state.join("questions.sqlite3");
    assert!(db.is_file());
    assert_eq!(fs::read(state.join("active.jsonl")).unwrap(), original);
}

#[test]
fn sqlite_rejects_newer_schema_without_modifying_it() {
    let dir = TempDir::new().unwrap();
    let state = dir.path();
    let run = commands_for("sqlite");
    run(state).arg("list").assert().success();
    let conn = rusqlite::Connection::open(state.join("questions.sqlite3")).unwrap();
    conn.pragma_update(None, "user_version", 99).unwrap();
    run(state)
        .args(["ask", "--question", "Future?"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unsupported schema"));
    assert_eq!(
        conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        99
    );
}

fn local_backends_serialize_concurrent_edits(backend: &'static str) {
    let dir = TempDir::new().unwrap();
    let run = commands_for(backend);
    let out = run(dir.path())
        .args(["ask", "--question", "Ready?"])
        .assert()
        .success();
    let id = std::str::from_utf8(&out.get_output().stdout)
        .unwrap()
        .trim();
    let mut revisions = thread::scope(|scope| {
        let edits: Vec<_> = (0..6)
            .map(|index| {
                let dir = &dir;
                scope.spawn(move || {
                    let result = run(dir.path())
                        .args(if index % 2 == 0 {
                            ["answer", id, "--notes", "ready", "--json"]
                        } else {
                            ["dismiss", id, "--reason", "later", "--json"]
                        })
                        .assert()
                        .success();
                    serde_json::from_slice::<Value>(&result.get_output().stdout).unwrap()
                        ["revision"]
                        .as_u64()
                        .unwrap()
                })
            })
            .collect();
        edits
            .into_iter()
            .map(|edit| edit.join().unwrap())
            .collect::<Vec<_>>()
    });
    revisions.sort();
    assert_eq!(revisions, [1, 2, 3, 4, 5, 6]);
}
