/// Canonical agent-facing usage manual printed by `agent-question --skill`.
pub const MANUAL: &str = r#"# agent-question — Asynchronous human-in-the-loop question queue

Use `agent-question` when a coding agent needs a decision, clarification, or preference from a human. Questions persist locally. Answering through the TUI or CLI moves a request to history. Connected Pi/OMP sessions receive answers and later revisions asynchronously.

## Workflow

1. **Prefer the `ask` tool when the Pi/OMP extension is loaded.** It writes through `agent-question ask`, attaches your session identity automatically, and delivers answers (and history edits) into your conversation asynchronously.
2. **If calling the CLI directly**, submit structured questions with `agent-question ask --input - --json` (or quick flags for a single question).
3. **Do not poll in a tight loop.** After queueing a question, stop and wait if you are blocked on the answer, or continue only with independent work that does not depend on the decision.
4. **Inspect or wait only when explicitly needed.** Use `agent-question show <ID> --json` to read a specific record or `agent-question watch --id <ID> --wait --json` in non-extension scripts.

## Commands

| Command | Purpose |
|---|---|
| `agent-question ask` | Queue a new pending question request |
| `agent-question answer` | Launch the interactive TUI over the active queue and history (add `--history` to open History, `--focused` to hide the sidebar, or both) |
| `agent-question answer <ID>` | Answer a pending request or revise an answered history entry non-interactively |
| `agent-question list` | List pending requests (`--history` for history, `--all` for both) |
| `agent-question show <ID>` | Show one request by full ID or unambiguous prefix (4+ chars) |
| `agent-question dismiss <ID>` | Dismiss a pending request without answering (moves to history) |
| `agent-question watch` | Stream NDJSON updates (`--wait` exits after one matching update) |
| `agent-question prune` | Remove old entries from history (`--older-than`, `--before`, `--keep`, `--all`, `--dry-run`) |
| `agent-question path` | Print resolved state directory and backend paths |
| `agent-question --skill` | Print this manual without touching state |

Use `agent-question <command> --help` for full option details.

## Question schema

Each request has a top-level `subject`, optional `context`, arbitrary JSON object `metadata`, `agent` identity metadata, and one or more `questions`.

| `kind` | Accepted answer |
|---|---|
| `single_select` | At most 1 predefined option value, and/or free-form `notes` (or `skipped: true`) |
| `multi_select` | 0 or more unique predefined option values, and/or free-form `notes` (or `skipped: true`) |
| `free_text` | Free-form `notes` only (predefined options are rejected) or `skipped: true` |

**Free-form override rule:** Even on `single_select` or `multi_select` questions, the human never has to pick a predefined option—they can always supply `notes` instead of (or in addition to) selecting option(s), or supply top-level `response.notes` to override the entire request.

## Examples

Queue a multi-question request via JSON stdin (recommended for agents):

```bash
agent-question ask --input - --json <<'EOF'
{
  "subject": "Rollout strategy for v2",
  "context": "Migration is ready in branch feat/v2.",
  "metadata": { "pr": 412 },
  "questions": [
    {
      "id": "strategy",
      "label": "Strategy",
      "prompt": "Which deployment strategy should we use?",
      "kind": "single_select",
      "options": [
        { "value": "canary", "label": "Canary", "description": "5% traffic first", "recommended": true },
        { "value": "direct", "label": "Direct", "description": "Full cutover" }
      ]
    },
    {
      "id": "checks",
      "label": "Checks",
      "prompt": "Which checks should block rollout?",
      "kind": "multi_select",
      "options": ["lint", "unit", "e2e"]
    },
    {
      "id": "notes",
      "label": "Notes",
      "prompt": "Any extra rollout notes?",
      "kind": "free_text"
    }
  ]
}
EOF
```

Quick single-question CLI form:

```bash
agent-question ask \
  --subject "Cache backend" \
  --question "Which cache backend should we target?" \
  --kind single_select \
  --option "redis=Redis" \
  --option "memory=In-memory" \
  --json
```

Answer non-interactively (selecting options and/or passing notes):

```bash
# Single-question request: select an option AND add notes
agent-question answer <ID> --select redis --notes "Use a 5m TTL." --json

# Override options completely with free-form notes
agent-question answer <ID> --notes "Skip caching for now; optimize the query first." --json

# Multi-question request using JSON response
agent-question answer <ID> --response - --json <<'EOF'
{
  "answers": [
    { "question_id": "strategy", "selected": ["canary"], "notes": "Start at 1%" },
    { "question_id": "checks", "selected": ["unit", "e2e"] },
    { "question_id": "notes", "skipped": true }
  ]
}
EOF
```

Revise an already-answered entry in history (increments `revision`):

```bash
agent-question answer <ID> --select direct --notes "Changed my mind—full cutover is fine." --json
```

Prune history safely:

```bash
agent-question prune --older-than 30d --dry-run --json
agent-question prune --keep 100 --json
```

## Storage, identity, and configuration

- **State directory:** `$AGENT_QUESTION_DIR` → `$XDG_STATE_HOME/agent-question` → `~/.local/state/agent-question` (overridable per invocation with `--dir <PATH>`).
- **Backend:** `--backend` overrides `AGENT_QUESTION_BACKEND`, then TOML `backend` (default `filesystem`). SQLite (`sqlite`) uses `questions.sqlite3` in the state directory unless `--sqlite-path`, `AGENT_QUESTION_SQLITE_PATH` or TOML `sqlite.path` selects a file, in that order. Config lives under `$XDG_CONFIG_HOME/agent-question/config.toml` (fallback `~/.config/agent-question/config.toml`). Use an absolute filename to share a local WAL database with other agent tools. No data is imported automatically. Use matching environment settings for Pi/OMP and the TUI. Selecting `http` fails with `HTTP backend not implemented`.
- **Filesystem:** `active.jsonl` (pending questions) and `history.jsonl` (answered/dismissed log). Writes are flock-serialized and atomically replaced.
- **Identity:** Uses `--session-id` / `AGENT_QUESTION_SESSION_ID` (falling back to `AGENT_ID_SESSION_ID`) and enriches with `agent-id lookup <ID> --json` when `agent-id` is installed. If `agent-id` is absent or the session is unregistered, falls back directly to the session ID.
- **Revisions:** Pending entries have `revision: 0`. First answer sets `revision: 1`; every subsequent edit in history increments `revision` and updates `updated_at`, allowing watchers and extensions to deliver revisions without duplicates.

## Limits and recovery

- Local single-machine plaintext storage without authentication or encryption—do not put secrets in questions or notes.
- Non-zero exit code with an error on stderr indicates invalid schema/selection, unknown or ambiguous ID, or I/O failure.
- Corrupt JSONL lines are skipped with a stderr warning rather than crashing reads.
- `prune` requires an explicit selector (`--before`, `--older-than`, `--keep`, or `--all`) and never removes pending questions.
"#;

pub fn print() {
    print!("{MANUAL}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_covers_key_commands_and_rules() {
        assert!(MANUAL.contains("agent-question ask"));
        assert!(MANUAL.contains("agent-question answer"));
        assert!(MANUAL.contains("agent-question list"));
        assert!(MANUAL.contains("agent-question show"));
        assert!(MANUAL.contains("agent-question dismiss"));
        assert!(MANUAL.contains("agent-question watch"));
        assert!(MANUAL.contains("agent-question prune"));
        assert!(MANUAL.contains("agent-question --skill"));
        assert!(MANUAL.contains("XDG_STATE_HOME"));
        assert!(MANUAL.contains("active.jsonl"));
        assert!(MANUAL.contains("history.jsonl"));
        assert!(MANUAL.contains("agent-id"));
    }
}
