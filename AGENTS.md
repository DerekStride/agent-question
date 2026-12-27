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
| `src/store.rs` | `XDG_STATE_HOME` path resolution, `flock` serialization, atomic JSONL rewrites, revision transitions, and pruning |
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

Files:
- `active.jsonl` — pending `QuestionRequest` records (`status: "pending"`, `revision: 0`).
- `history.jsonl` — answered or dismissed records (`revision >= 1`).
- `.lock` — advisory `flock` lock serializing cross-file transitions.

All writes write to a sibling temporary file, call `sync_all`, and atomically `rename` into place. Answering a pending question writes `history.jsonl` before removing the record from `active.jsonl` so answers are never lost on interruption.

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

CI runs:

```bash
cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --all --locked --verbose
bun run test:omp
bun run test:pi
```

Smoke-test the CLI manual and local extension:

```bash
cargo run -- --skill
pi install "$PWD"
```

## Release reference

`.github/workflows/publish.yml` runs on `v*` tag pushes. It verifies the tag matches both `Cargo.toml` and `package.json`, generates release notes, builds pre-compiled archives for macOS (`aarch64`, `x86_64`) and Linux (`x86_64`, `aarch64`), uploads them to GitHub Releases, and updates `DerekStride/homebrew-tap` when `HOMEBREW_TAP_TOKEN` is configured.
