#!/usr/bin/env bash
set -euo pipefail
case "${1:-}" in
  filesystem|sqlite) backend=$1 ;;
  *) echo "usage: $0 filesystem|sqlite" >&2; exit 2 ;;
esac

cargo build --locked
cargo test --all --locked "${backend}::"
export AGENT_QUESTION_TEST_BIN_DIR="$PWD/target/debug"
test -x "$AGENT_QUESTION_TEST_BIN_DIR/agent-question"
bun test --test-name-pattern "^${backend}::" extensions/agent-question.test.ts
node --test --test-name-pattern="^${backend}::" extensions/agent-question.pi.test.ts
python3 tests/wal_tui.py --backend "$backend"
python3 tests/status_tui.py --backend "$backend"
python3 tests/tui_reload.py "$AGENT_QUESTION_TEST_BIN_DIR/agent-question" "$backend"
