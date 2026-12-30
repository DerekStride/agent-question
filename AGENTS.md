# agent-question repository guide

## Documentation boundaries

- `README.md` is for humans evaluating, installing, and operating `agent-question`.
- `AGENTS.md` owns architecture, schema invariants, contributor commands, and release mechanics.
- `src/skill.rs` (`agent-question --skill`) owns canonical agent-facing usage instructions. Keep it synchronized with CLI behavior; `skills/agent-question/SKILL.md` stays a thin redirect.
- Clap help is the source of truth for exact flag syntax.

## Code map

| Path | Responsibility |
|---|---|
| `src/schema.rs` | Strongly typed request/question/answer schema, flexible JSON input adapters, and strict response validation |
| `src/identity.rs` | Best-effort `agent-id` enrichment and session-ID fallback |
| `src/store/sqlite.rs` | SQLite request rows, schema checks and transactions |
| `src/store.rs` | Domain façade, `XDG_STATE_HOME` path resolution, `flock` serialization, atomic JSONL rewrites, revision transitions, and pruning |
| `src/cli.rs` | Clap command definitions and CLI subcommand handlers |
| `src/skill.rs` | Canonical usage manual printed by `agent-question --skill` |
| `src/tui/app.rs` | Shared TUI state and store-backed input handling (Active/History views, drafts, reload preservation) |
| `src/tui/ui.rs` | Ratatui rendering (empty state, two-pane workspace, notes editor, modals) |
| `src/tui/ui/{inbox,focused}.rs` | Inbox and single-request frontends using the shared editor |
| `tests/embedded.rs` | External host driving both frontends in a bounded Ratatui area |
| `src/tui/mod.rs` | Frontend interface, terminal lifecycle guard, `notify` watcher, and event loop |
| `extensions/agent-question.ts` | Pi/OMP `ask` tool registration and async answer / history-revision delivery |
| `extensions/lib/host.ts` | Pi/OMP capability detection, timers, status badge, and Bash identity injection |
| `tests/cli.rs` | End-to-end Rust CLI and storage integration tests |
| `scripts/generate-homebrew-formula.sh` | Release-time Homebrew formula generation (macOS & Linux) |
| `scripts/generate-release-notes.py` | Conventional-commit GitHub release note generation |

## Storage and concurrency invariants

State directory resolution order:

1. `--dir <PATH>` or `AGENT_QUESTION_DIR`
2. `$XDG_STATE_HOME/agent-question` (when non-empty)
3. `$HOME/.local/state/agent-question`

The CLI chooses `--backend` over `AGENT_QUESTION_BACKEND` over TOML `backend` over `filesystem`. Explicit `--sqlite-path`, `AGENT_QUESTION_SQLITE_PATH` or TOML `sqlite.path` selects the actual filename in that order. Both frontends and CLI handlers use `Store`. HTTP fails before storage access. Extensions inherit selection and watch the files reported by `path --json`.

### Question operation contract

- Create a validated pending request at revision zero. List pending in insertion order and history in first-answer or first-dismissal order. Edits retain their history position. A combined snapshot reads both views consistently, pending first. Filters preserve order and limits take the first matches.
- Find uses case-insensitive exact IDs first, then unique prefixes of at least four characters. Missing IDs return no match. Ambiguous prefixes and empty queries are errors. Mutating a missing request fails.
- Answer and dismiss each resolve the current request and apply one validated transition under the writer lock. They accept pending and historical requests. There is no expected-revision precondition. Concurrent successful edits serialize, each increments the latest revision once, and the last committed response wins. Preserve the first answer timestamp. Invalid responses leave the request unchanged.
- Prune only history. Apply the time cutoff before retaining the newest updates, breaking ties in favor of later history entries. Dry runs report the selection without deleting records. Preserve surviving order.
- SQLite commits each mutation atomically. Filesystem operations serialize cooperating processes and atomically replace individual files. A crash between history and active writes can leave a duplicate. A future remote adapter must execute domain mutations on the server and report errors without blindly replaying uncertain writes. HTTP remains unimplemented.

### Shared SQLite protocol

See the [shared-file design](https://chatgpt.com/space/page_f3293ebc374c8191ac2efd9f22193a8b). The private default is `questions.sqlite3`. Use the canonical parent and exact filename, reject final symlinks, and watch the database plus its WAL. Only new or zero-byte untagged databases with no schema or version can be claimed. Validate the agent-tools application ID `0x4147544C` and global `user_version=0`. Under an immediate transaction, recheck ownership and initialize `agent_question_requests` and the `agent-question` version 1 row in `agent_tools_schema_versions` together. Never migrate peer rows or tables. Enable and verify WAL after commit. Use a 15-second busy timeout and foreign keys on every connection. Revalidate the component version inside each operation snapshot, after obtaining the immediate lock for writes.

Default filesystem layout
- `active.jsonl` — pending `QuestionRequest` records (`status: "pending"`, `revision: 0`).
- `history.jsonl` — answered or dismissed records (`revision >= 1`).
- `.lock` — advisory `flock` lock serializing cross-file transitions.

The filesystem backend writes a sibling temporary file, calls `sync_all`, and atomically renames the file into place. Answering a pending question writes `history.jsonl` before removing the record from `active.jsonl` so answers are never lost on interruption.

## Schema & revision contract

- `QuestionKind`: `single_select`, `multi_select`, `free_text`.
- `single_select` rejects >1 selected option and unknown option values.
- `multi_select` rejects unknown or duplicate option values.
- `free_text` rejects any predefined option selection.
- Free-form `notes` are **always allowed** on any question kind—either alongside selected options or instead of them—and top-level `response.notes` can override the entire request.
- Every recorded answer or history edit increments `revision` monotonically (`0 -> 1 -> 2 -> ...`) and updates `updated_at`. Watchers and host extensions rely on `revision` to detect both initial answers and history modifications without duplicate delivery.

## Pi and OMP extension contract

- Keep the Rust CLI host-independent; never read `PI_*` or `OMP_*` variables in Rust.
- The extension invokes `agent-question` asynchronously (never blocking the host event loop) and passes `--session-id`, `--session-file`, and `--cwd`.
- New answers and history revisions are delivered immediately via `pi.sendMessage(..., { deliverAs: "steer", triggerTurn: true })` (batched into one message when multiple arrive in the same check).
- Delivered revisions are persisted via `pi.appendEntry("dev.derekstride.agent-question.delivered", { id, revision })` and restored on `session_start` / `session_tree` / `session_switch` / `session_branch`.
- Watch the state directory with `fs.watch` plus a 2-second unreferenced poll fallback; serialize checks so rapid file events never double-deliver.
- Keep both host suites synchronized: `extensions/agent-question.pi.test.ts` (Node) and `extensions/agent-question.test.ts` (Bun).

## Development

Run the same behavior specs as CI from the repo root with stable Rust, Node 24, Bun 1.3.14 and Python 3 with pexpect on Unix. Run as an ordinary user so the terminal read-failure test can deny access to its temporary files.

```bash
python3 -m pip install pexpect==4.9.0
scripts/test-backend.sh filesystem
scripts/test-backend.sh sqlite
```

Each command builds the locked CLI and selects named specs for the store, CLI, editor, embedded frontends, both host adapters and both standalone terminal modes. The Rust `backend_specs!` macro injects a constructor or CLI selector into each case. The real Pi and OMP tests share `tests/support/delivery.ts`. Every case uses a fresh queue. Only SQLite fixtures open WAL connections and exercise checkpoints. The filesystem fixtures check JSONL artifacts.

CI runs the following once for formatting, linting, pure logic, default paths, selector precedence, isolation, schema rejection and host mocks. Leave `AGENT_QUESTION_TEST_BIN_DIR` unset for mocks alone.

```bash
cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --all --locked -- --skip filesystem:: --skip sqlite::
bun run test:omp
bun run test:pi
```

Unfiltered `cargo test --all --locked` still runs both Rust spec sets and all standalone tests.

Smoke-test the CLI manual and local extension:

```bash
cargo run -- --skill
pi install "$PWD"
```

## Release reference

`.github/workflows/publish.yml` runs on `v*` tag pushes. It verifies the tag matches both `Cargo.toml` and `package.json`, generates release notes, builds pre-compiled archives for macOS (`aarch64`, `x86_64`) and Linux (`x86_64`, `aarch64`), uploads them to GitHub Releases, publishes the crate using `CARGO_REGISTRY_TOKEN`, and updates `DerekStride/homebrew-tap` when `HOMEBREW_TAP_TOKEN` is configured.
