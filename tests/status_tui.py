"""Exercise standalone terminal status reports with an isolated queue."""

import argparse
import base64
import os
import subprocess
import tempfile

import pexpect


def status(count):
    if count == 0:
        return b"\x1b]7501;state=clear:id=agent-question\x1b\\"
    noun = "request" if count == 1 else "requests"
    message = base64.b64encode(f"{count} pending question {noun}".encode())
    return (
        b"\x1b]7501;state=blocked:kind=question:id=agent-question:"
        b"app=agent-question:msg=" + message + b"\x1b\\"
    )


def exercise(backend, mode):
    with tempfile.TemporaryDirectory() as directory:
        env = dict(os.environ, TERM="xterm-256color", XDG_CONFIG_HOME=directory,
                   AGENT_QUESTION_BACKEND=backend)
        env.pop("AGENT_QUESTION_SQLITE_PATH", None)
        cli = ["target/debug/agent-question", "--dir", directory]
        ui = pexpect.spawn(cli[0], cli[1:] + ["answer"] + mode,
                           dimensions=(45, 150), timeout=10, env=env)
        try:
            ui.expect_exact(status(0))
            first = subprocess.check_output(cli + ["ask", "--question", "First?"], env=env).decode().strip()
            ui.expect_exact(status(1))
            second = subprocess.check_output(cli + ["ask", "--question", "Second?"], env=env).decode().strip()
            ui.expect_exact(status(2))
            subprocess.check_output(cli + ["answer", first, "--notes", "yes"], env=env)
            ui.expect_exact(status(1))
            subprocess.check_output(cli + ["dismiss", second], env=env)
            ui.expect_exact(status(0))
            subprocess.check_output(cli + ["ask", "--question", "Still pending?"], env=env)
            ui.expect_exact(status(1))
            ui.send("q")
            ui.expect_exact(status(0))
            ui.expect(pexpect.EOF)
        finally:
            ui.close(force=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--backend", required=True, choices=["filesystem", "sqlite"])
    args = parser.parse_args()
    for mode in ([], ["--focused"]):
        exercise(args.backend, mode)
