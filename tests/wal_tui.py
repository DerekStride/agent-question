"""Run after cargo build with Python 3 and pexpect on Unix."""

import argparse
import os
from pathlib import Path
import signal
import sqlite3
import subprocess
import tempfile
import time

import pexpect


def exercise(backend, mode):
    with tempfile.TemporaryDirectory() as directory:
        os.environ["XDG_CONFIG_HOME"] = directory
        os.environ.pop("AGENT_QUESTION_SQLITE_PATH", None)
        os.environ.pop("AGENT_QUESTION_BACKEND", None)
        cli = ["target/debug/agent-question", "--dir", directory]
        path = Path(directory) / "active.jsonl"
        if backend == "sqlite":
            root = Path(directory)
            (root / "shared").mkdir()
            (root / "alias").symlink_to(root / "shared", target_is_directory=True)
            (root / "agent-question").mkdir()
            (root / "agent-question/config.toml").write_text(
                'backend="sqlite"\n[sqlite]\npath="../alias/tools.db"'
            )
            path = root / "shared/tools.db"
        subprocess.check_output(cli + ["list"])
        db = None
        if backend == "sqlite":
            assert path.is_file()
            db = sqlite3.connect(path)
            assert db.execute("PRAGMA journal_mode").fetchone() == ("wal",)
        ui = pexpect.spawn(cli[0], cli[1:] + ["answer"] + mode,
                           dimensions=(45, 150), timeout=5,
                           env=dict(os.environ, TERM="xterm-256color"))
        try:
            ui.expect("No pending")
            if db:
                db.execute("SELECT count(*) FROM agent_question_requests").fetchone()
                original = path.stat().st_mtime_ns
            request = subprocess.check_output(
                cli + ["ask", "--question", "Ready?"]
            ).decode().strip()
            ui.expect("Ready")
            subprocess.check_output(cli + ["answer", request, "--notes", "First"])
            ui.expect("No pending")
            subprocess.check_output(cli + ["answer", request, "--notes", "Second"])
            if db:
                assert path.stat().st_mtime_ns == original
                assert Path(str(path) + "-wal").stat().st_size > 0
            else:
                assert (Path(directory) / "history.jsonl").is_file()
            time.sleep(0.5)
            ui.send("H")
            ui.expect("rev 2")
            if db:
                db.execute("PRAGMA wal_checkpoint(TRUNCATE)").fetchone()
                db.close()
                assert not Path(str(path) + "-wal").exists()
            ui.send("H")
            pending = subprocess.check_output(
                cli + ["ask", "--question", "After checkpoint?"]
            ).decode().strip()
            ui.expect("After checkpoint")
            subprocess.check_output(cli + ["dismiss", pending])
            ui.expect("No pending")
            # Pause until the new request is visible but the store cannot be read.
            # chmod changes neither inode, mtime nor size, so recovery must retry
            # the same signature without a new write or keyboard event.
            if db:
                db = sqlite3.connect(path)
                db.execute("SELECT count(*) FROM agent_question_requests").fetchone()
            permissions = path.stat().st_mode & 0o777
            ui.kill(signal.SIGSTOP)
            os.waitpid(ui.pid, os.WUNTRACED)
            try:
                subprocess.check_output(cli + ["ask", "--question", "RecoverMe?"])
                path.chmod(0)
            finally:
                ui.kill(signal.SIGCONT)
            try:
                ui.expect("Failed to reload")
            finally:
                path.chmod(permissions)
            ui.expect("RecoverMe")
            ui.send("q")
            ui.expect(pexpect.EOF)
        finally:
            if db:
                db.close()
            ui.close(force=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--backend", choices=["filesystem", "sqlite"])
    selected = parser.parse_args().backend
    for backend in ([selected] if selected else ["filesystem", "sqlite"]):
        for mode in ([], ["--focused"]):
            print(backend, mode or ["inbox"], flush=True)
            exercise(backend, mode)
