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
        .env("XDG_CONFIG_HOME", state_dir.join("config"))
        .env_remove("AGENT_QUESTION_SQLITE_PATH")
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
        .env_remove("AGENT_QUESTION_SQLITE_PATH")
        .env("XDG_CONFIG_HOME", dir.path())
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
    conn.execute(
        "UPDATE agent_tools_schema_versions SET version=99 WHERE tool='agent-question'",
        [],
    )
    .unwrap();
    run(state)
        .args(["ask", "--question", "Future?"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unsupported schema"));
    assert_eq!(
        conn.query_row(
            "SELECT version FROM agent_tools_schema_versions WHERE tool='agent-question'",
            [],
            |r| r.get::<_, i64>(0)
        )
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

#[test]
fn config_and_path_precedence_do_not_select_or_create_unwanted_storage() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let config = root.join("agent-question");
    fs::create_dir(&config).unwrap();
    let file = config.join("config.toml");
    let run = || {
        let mut c = default_command(&root.join("unused"));
        c.current_dir(root).env("XDG_CONFIG_HOME", root);
        c
    };
    fs::write(&file, "backend='sqlite'\n[sqlite]\npath='nested/shared.db'").unwrap();
    run()
        .args(["--backend", "http", "list"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("HTTP backend not implemented"));
    run()
        .args(["--backend", "filesystem", "list"])
        .assert()
        .success();
    assert!(!config.join("nested").exists());
    run()
        .env("AGENT_QUESTION_BACKEND", "http")
        .arg("list")
        .assert()
        .failure();
    run()
        .env("AGENT_QUESTION_BACKEND", "filesystem")
        .env("AGENT_QUESTION_SQLITE_PATH", "env.db")
        .args(["list", "--backend", "sqlite", "--sqlite-path", "flag.db"])
        .assert()
        .success();
    assert!(root.join("flag.db").is_file());
    assert!(!root.join("env.db").exists());
    run()
        .env("AGENT_QUESTION_SQLITE_PATH", "env.db")
        .arg("list")
        .assert()
        .success();
    assert!(root.join("env.db").is_file());
    assert!(!config.join("nested").exists());
    run()
        .args(["ask", "--question", "Shared?"])
        .assert()
        .success();
    let db = config.join("nested/shared.db");
    assert!(db.is_file());
    run()
        .args(["path", "--json"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            db.canonicalize().unwrap().to_str().unwrap(),
        ));
    assert!(!root.join("unused/questions.sqlite3").exists());
    fs::write(&file, "backend = [").unwrap();
    run()
        .arg("list")
        .assert()
        .failure()
        .stderr(predicate::str::contains("invalid config"));
    fs::write(&file, "[sqlite]\npath='ignored.db'").unwrap();
    run()
        .args(["ask", "--question", "Default?"])
        .assert()
        .success();
    assert!(root.join("unused/active.jsonl").is_file());
    assert!(!config.join("ignored.db").exists());
}

#[test]
fn rejects_foreign_untagged_and_experimental_databases_before_wal() {
    for setup in [
        "PRAGMA application_id=123",
        "CREATE TABLE other(x)",
        "PRAGMA application_id=1095848276; PRAGMA user_version=1",
    ] {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("questions.sqlite3");
        rusqlite::Connection::open(&db)
            .unwrap()
            .execute_batch(setup)
            .unwrap();
        let before = fs::read(&db).unwrap();
        commands_for("sqlite")(dir.path())
            .arg("list")
            .assert()
            .failure()
            .stderr(predicate::str::contains("choose a new --sqlite-path"));
        assert_eq!(fs::read(&db).unwrap(), before);
        assert!(!dir.path().join("questions.sqlite3-wal").exists());
    }
}

#[test]
fn shared_file_preserves_peer_rows_in_both_orders_and_concurrently() {
    for order in ["peer-first", "question-first", "concurrent"] {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("shared.db");
        let peer = || {
            let mut conn = rusqlite::Connection::open(&db).unwrap();
            conn.busy_timeout(Duration::from_secs(15)).unwrap();
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .unwrap();
            let id: i64 = tx
                .query_row("PRAGMA application_id", [], |r| r.get(0))
                .unwrap();
            if id == 0 {
                tx.execute_batch("PRAGMA application_id=0x4147544C")
                    .unwrap();
            } else {
                assert_eq!(id, 0x4147544C);
            }
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS agent_tools_schema_versions (
                tool TEXT PRIMARY KEY NOT NULL,version INTEGER NOT NULL CHECK(version>=1));
                INSERT INTO agent_tools_schema_versions VALUES ('sq',777);
                CREATE TABLE sq_fixture(value TEXT);
                INSERT INTO sq_fixture VALUES ('unchanged');",
            )
            .unwrap();
            tx.commit().unwrap();
        };
        let ask = || {
            commands_for("sqlite")(dir.path())
                .env("AGENT_QUESTION_SQLITE_PATH", &db)
                .args(["ask", "--question", "Ready?"])
                .assert()
                .success();
        };
        match order {
            "peer-first" => {
                peer();
                ask();
            }
            "question-first" => {
                ask();
                peer();
            }
            _ => thread::scope(|scope| {
                scope.spawn(peer);
                scope.spawn(ask);
            }),
        }
        ask();
        let conn = rusqlite::Connection::open(db).unwrap();
        let ok: bool = conn
            .query_row(
                "SELECT application_id=0x4147544C AND user_version=0
            AND journal_mode='wal' AND (SELECT count(*) FROM agent_question_requests)=2
            AND (SELECT value FROM sq_fixture)='unchanged'
            AND (SELECT version FROM agent_tools_schema_versions WHERE tool='sq')=777
            AND (SELECT version FROM agent_tools_schema_versions WHERE tool='agent-question')=1
            FROM pragma_application_id,pragma_user_version,pragma_journal_mode",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(ok, "{order}");
    }
}

#[test]
fn sqlite_accepts_only_zero_byte_untagged_files() {
    let dir = TempDir::new().unwrap();
    let db = dir.path().join("questions.sqlite3");
    let run = commands_for("sqlite");
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch("CREATE TABLE tmp(x); DROP TABLE tmp;")
        .unwrap();
    let allocated = fs::read(&db).unwrap();
    assert!(!allocated.is_empty());
    run(dir.path())
        .arg("list")
        .assert()
        .failure()
        .stderr(predicate::str::contains("allocated untagged"));
    assert_eq!(fs::read(&db).unwrap(), allocated);

    let empty = dir.path().join("empty");
    fs::write(&empty, []).unwrap();
    run(dir.path())
        .arg("--sqlite-path")
        .arg(&empty)
        .arg("list")
        .assert()
        .success();
    assert!(fs::metadata(empty).unwrap().len() > 0);
}

#[test]
fn sqlite_resolves_linked_parents_and_rejects_file_links() {
    use std::os::unix::fs::symlink;
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let actual = root.join("real");
    fs::create_dir(&actual).unwrap();
    symlink(&actual, root.join("alias")).unwrap();
    let run = commands_for("sqlite");
    let file = root.join("alias/exact.db");
    run(root)
        .arg("--sqlite-path")
        .arg(&file)
        .arg("list")
        .assert()
        .success();
    run(root)
        .arg("--sqlite-path")
        .arg(&file)
        .args(["path", "--json"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            file.canonicalize().unwrap().to_str().unwrap(),
        ));
    let before = fs::read(&file).unwrap();
    symlink(&file, root.join("questions.sqlite3")).unwrap();
    run(root)
        .args(["ask", "--question", "No?"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("symlink"));
    assert_eq!(fs::read(file).unwrap(), before);
    symlink(root.join("missing"), root.join("dangling")).unwrap();
    run(root)
        .arg("--sqlite-path")
        .arg(root.join("dangling"))
        .arg("list")
        .assert()
        .failure()
        .stderr(predicate::str::contains("symlink"));
    assert!(!root.join("missing").exists());
}

#[test]
fn sqlite_waiting_ask_rechecks_version_after_writer_lock() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    commands_for("sqlite")(root).arg("list").assert().success();
    let db = rusqlite::Connection::open(root.join("questions.sqlite3")).unwrap();
    db.execute_batch("BEGIN IMMEDIATE; UPDATE agent_tools_schema_versions SET version=2 WHERE tool='agent-question'").unwrap();
    let mut ask = std::process::Command::new(env!("CARGO_BIN_EXE_agent-question"))
        .env("XDG_CONFIG_HOME", root)
        .env_remove("AGENT_QUESTION_SQLITE_PATH")
        .arg("--dir")
        .arg(root)
        .args(["--backend", "sqlite", "ask", "--question", "Blocked?"])
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    thread::sleep(Duration::from_millis(400));
    assert!(ask.try_wait().unwrap().is_none());
    db.execute_batch("COMMIT").unwrap();
    let result = ask.wait_with_output().unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("unsupported schema version 2"));
    assert_eq!(
        db.query_row("SELECT count(*) FROM agent_question_requests", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap(),
        0
    );
}

#[test]
fn sqlite_xdg_defaults_and_home_fallback() {
    for base in ["", "relative", "absolute"] {
        let dir = TempDir::new().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let xdg = if base == "absolute" {
            home.join("xdg")
        } else {
            base.into()
        };
        let config = if xdg.is_absolute() {
            xdg.clone()
        } else {
            home.join(".config")
        }
        .join("agent-question");
        let state = if xdg.is_absolute() {
            xdg.clone()
        } else {
            home.join(".local/state")
        }
        .join("agent-question");
        fs::create_dir_all(&config).unwrap();
        fs::write(config.join("config.toml"), "backend='sqlite'").unwrap();
        default_command(&home)
            .current_dir(&home)
            .env_remove("AGENT_QUESTION_DIR")
            .env("HOME", &home)
            .env("XDG_STATE_HOME", &xdg)
            .env("XDG_CONFIG_HOME", &xdg)
            .arg("list")
            .assert()
            .success();
        assert!(state.join("questions.sqlite3").is_file(), "{base}");
        assert!(!home.join("relative").exists());
    }
}
