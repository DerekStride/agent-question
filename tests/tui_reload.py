"""Exercise the real terminal loop using only the Python standard library."""
import fcntl
import os
import pty
import select
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import time
import unittest


def expect(fd, marker):
    deadline = time.monotonic() + 3
    output = bytearray()
    while marker not in output:
        if not select.select([fd], [], [], max(0, deadline - time.monotonic()))[0]:
            raise AssertionError(f"terminal never displayed {marker!r}")
        output.extend(os.read(fd, 65536))


class TerminalReload(unittest.TestCase):
    def test_external_ask_during_input(self):
        for flags in ([], ["--focused"]):
            with self.subTest(flags=flags), tempfile.TemporaryDirectory() as state:
                os.environ["XDG_CONFIG_HOME"] = state
                os.environ.pop("AGENT_QUESTION_SQLITE_PATH", None)
                command = [binary, "--dir", state, "--backend", backend]
                master, slave = pty.openpty()
                try:
                    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 140, 0, 0))
                    with subprocess.Popen(command + ["answer", *flags], stdin=slave,
                                          stdout=slave, stderr=slave) as ui:
                        try:
                            expect(master, b"All caught up")
                            # Queue the key and the external change in the same poll cycle.
                            ui.send_signal(signal.SIGSTOP)
                            os.waitpid(ui.pid, os.WUNTRACED)
                            subprocess.run(command + ["ask", "--question", "Incoming prompt"],
                                           check=True, stdout=subprocess.DEVNULL, timeout=5)
                            os.write(master, b"j")
                            ui.send_signal(signal.SIGCONT)
                            expect(master, b"Incoming prompt")
                            os.write(master, b"q")
                            # Keep draining the PTY while the TUI restores the terminal;
                            # an unread full output buffer can block process exit.
                            deadline = time.monotonic() + 3
                            while ui.poll() is None and time.monotonic() < deadline:
                                if select.select([master], [], [], 0.1)[0]:
                                    os.read(master, 65536)
                            self.assertEqual(ui.wait(timeout=1), 0)
                        finally:
                            if ui.poll() is None:
                                ui.kill()
                finally:
                    os.close(master)
                    os.close(slave)


if __name__ == "__main__":
    binary = sys.argv.pop(1)
    backend = sys.argv.pop(1) if len(sys.argv) > 1 else "filesystem"
    unittest.main()
