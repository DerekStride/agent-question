# agent-question

`agent-question` is a local, asynchronous human-in-the-loop question queue for coding agents. Agents submit structured questions to a persistent JSONL queue, you answer (or later revise) them from a built-in TUI or CLI, and connected Pi/OMP sessions receive every answer—and history modification—asynchronously.

Everything stays on the local machine as ordinary JSONL files under `XDG_STATE_HOME`—no daemon, database, or network service required.

## Install

### Homebrew

```bash
brew install derekstride/tap/agent-question
```

### Release binary

Download the pre-compiled archive for macOS (Apple Silicon or Intel) or Linux (`x86_64` or `aarch64`) from [GitHub Releases](https://github.com/DerekStride/agent-question/releases/latest), extract it, and place `agent-question` on `PATH`.

### From source

```bash
cargo install --git https://github.com/DerekStride/agent-question
```

## Connect agent-question to Pi or OMP

Install the binary first, then install this repository as a package:

```bash
# Pi
pi install git:github.com/DerekStride/agent-question

# OMP
omp plugin install https://github.com/DerekStride/agent-question
```

For a local checkout, run `pi install /path/to/agent-question`. Reload your host after installing.

The extension registers an `ask` tool supporting single-select, multi-select, free-text, structured options (descriptions and recommended markers), top-level subject/context, and arbitrary metadata. Calling `ask` queues the question through `agent-question ask` and returns immediately; when you answer it—or edit the answer later in history—the extension injects the response into the session asynchronously.

[`agent-id`](https://github.com/DerekStride/agent-id) is optional. When installed, questions record the asking agent's canonical name and slug; without it, session IDs work directly.

## Answer questions in the TUI

Run:

```bash
agent-question answer
```

- Uses the Dracula **Alucard** (light) palette with Vim-first navigation: `j`/`k` move up and down, `Space` toggles options, `n` edits notes, `h`/`l` navigate across question tabs into the final **Submit** summary screen (where `Enter` submits), and `h` from the first question backs out to the queue list while preserving all draft progress.
- Watches the selected queue live and reloads external changes without discarding in-progress drafts.
- Reports pending request counts using the OSC 7501 program-status protocol. Supporting terminals such as Rex can indicate when answers are needed; their UI determines where the count appears. The count covers the selected queue across sessions, and the status clears when the queue is empty or the TUI exits.
- Displays a clean empty screen when all pending questions have been answered.
- Press `H` (or launch `agent-question answer --history`) to browse answered questions and modify any answer—saving bumps the revision so waiting agents receive the updated response automatically.
- On any single-select or multi-select question, you can choose predefined options, attach extra notes alongside them, or skip the options completely and supply free-form notes instead.

### Focus on one request

Run `agent-question answer --focused` to open the oldest pending request without a sidebar. Use `J` and `K` to cycle through requests without losing drafts. Within a request, `Tab` advances through individual questions to Submit. Press `Enter` there to save. Going back from the first question or pressing `Esc` in normal mode keeps you in the editor.

After submission the next pending request appears, or the screen waits for new questions. Press `H` to switch to History, or start with `agent-question answer --focused --history` for the most recently updated entry. Use the same controls to revise an answer. Press `?` for help or `q` to quit. Both interfaces use the same backend selection.

## Use it from the shell

Queue a question:

```bash
agent-question ask \
  --subject "Cache backend" \
  --question "Which cache backend should we target?" \
  --kind single_select \
  --option "redis=Redis" \
  --option "memory=In-memory" \
  --json
```

List pending questions, inspect one, and answer non-interactively:

```bash
agent-question list
agent-question show <ID>
agent-question answer <ID> --select redis --notes "Use a 5m TTL." --json
```

Override predefined options with pure free-form notes:

```bash
agent-question answer <ID> --notes "Skip caching for now; add a composite index instead." --json
```

Prune old history entries:

```bash
agent-question prune --older-than 30d --dry-run
agent-question prune --keep 100
```

## Agent manual

`agent-question --skill` prints the complete canonical workflow manual for coding agents without touching state. The bundled `skills/agent-question/SKILL.md` redirects agents to run that command.

## Storage location

Settings resolve independently, from left to right.

| Setting | Flag | Environment | TOML | Default |
| --- | --- | --- | --- | --- |
| Backend | `--backend` | `AGENT_QUESTION_BACKEND` | `backend` | `filesystem` |
| Database file | `--sqlite-path` | `AGENT_QUESTION_SQLITE_PATH` | `sqlite.path` | `questions.sqlite3` under the state directory |

Empty or relative XDG base paths are ignored. Fallback paths require an absolute `HOME`. The state directory comes from `--dir`, `AGENT_QUESTION_DIR`, `$XDG_STATE_HOME/agent-question`, or `$HOME/.local/state/agent-question`, in that order. An explicit database filename bypasses this directory for SQLite. Setting a filename alone leaves the backend unchanged.

The default filesystem layout is

```text
~/.local/state/agent-question/
├── active.jsonl    # pending questions awaiting attention
└── history.jsonl   # answered & dismissed log (editable and prunable)
```

To try SQLite, set the same environment in the shell launching Pi or OMP and in the shell running the TUI. Both extensions inherit these variables when they call the CLI. Restart the host when switching queues.

```bash
export AGENT_QUESTION_BACKEND=sqlite
agent-question path --json
agent-question ask --question "Which target?"
agent-question answer --focused
```

### Share a local SQLite file

The optional config lives at `$XDG_CONFIG_HOME/agent-question/config.toml` or `$HOME/.config/agent-question/config.toml`. Invalid TOML or unknown settings cause an error. For example, use the same absolute filename in each participating tool's config.

```toml
backend = "sqlite"
[sqlite]
path = "/absolute/path/agent-tools.sqlite3"
```

Relative config paths start at the config directory. Relative flags and environment paths start at the working directory. Use an absolute path when the extension and terminal run from different directories. Parent directories may be symlinks (including macOS `/var`). Use the actual database filename, as a symlink at the final component is rejected. The CLI reports the resolved parent so the frontends and extensions watch the same WAL as SQLite.

Agent Question can share the file with SQ, Agent Mail and Agent ID in any combination. Each tool owns its tables and migrations. The first queue operation initializes the Agent Question schema and enables WAL automatically. Use writable local storage on one machine, including room for SQLite’s `-wal` and `-shm` files. Network mounts and multi-machine sharing are unsupported.

The CLI adopts only new or zero-byte untagged files. It refuses foreign databases, allocated untagged files (even with no tables) and earlier experimental formats. Choose a new filename and keep the original for deliberate export and import. There is no automatic migration or synchronization with JSONL. Both stores are unencrypted. Use `agent-question --backend filesystem list` to see the original filesystem queue.

`agent-question path --json` returns `dir` plus `active` and `history` for filesystem or `database` for SQLite. Selecting `http` fails with `HTTP backend not implemented` before accessing the queue or making any network request.

The Pi and OMP adapters allow 20 seconds per CLI call, including SQLite’s 15-second busy wait. Cancellation remains available. If a call times out, check the queue before retrying to avoid a duplicate request.

Implementation details, schema invariants, test commands, and release notes are documented in [AGENTS.md](AGENTS.md).

## License

MIT. See [LICENSE.md](LICENSE.md).
