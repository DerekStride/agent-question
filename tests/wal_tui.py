"""Run after cargo build with Python 3 and pexpect on Unix."""

import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import time

import pexpect


def exercise(mode):
    with tempfile.TemporaryDirectory() as directory:
        cli = ["target/debug/agent-question", "--dir", directory, "--backend", "sqlite"]
        subprocess.check_output(cli + ["list"])
        path = Path(directory) / "questions.sqlite3"
        db = sqlite3.connect(path)
        db.execute("PRAGMA journal_mode=WAL")
        ui = pexpect.spawn(cli[0], cli[1:] + ["answer"] + mode,
                           dimensions=(45, 150), timeout=5,
                           env=dict(os.environ, TERM="xterm-256color"))
        try:
            ui.expect("No pending")
            db.execute("SELECT count(*) FROM requests").fetchone()
            original = path.stat().st_mtime_ns
            request = subprocess.check_output(
                cli + ["ask", "--question", "Ready?"]
            ).decode().strip()
            ui.expect("Ready")
            subprocess.check_output(cli + ["answer", request, "--notes", "First"])
            ui.expect("No pending")
            subprocess.check_output(cli + ["answer", request, "--notes", "Second"])
            assert path.stat().st_mtime_ns == original
            assert Path(str(path) + "-wal").stat().st_size > 0
            time.sleep(0.5)
            ui.send("H")
            ui.expect("rev 2")
            db.execute("PRAGMA wal_checkpoint(TRUNCATE)").fetchone()
            db.close()
            assert not Path(str(path) + "-wal").exists()
            ui.send("H")
            subprocess.check_output(cli + ["ask", "--question", "After checkpoint?"])
            ui.expect("After checkpoint")
            ui.send("q")
            ui.expect(pexpect.EOF)
        finally:
            db.close()
            ui.close(force=True)


if __name__ == "__main__":
    exercise([])
    exercise(["--focused"])
