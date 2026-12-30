"""Bound compositor stalls and check supervisor replacement without a real session."""
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import time
import unittest

ROOT = Path(__file__).resolve().parents[2]


class Faults(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory(prefix="vold-desktop-")
        self.addCleanup(scratch.cleanup)
        self.home = Path(scratch.name)
        self.env = dict(HOME=scratch.name, XDG_RUNTIME_DIR=scratch.name,
                        PATH=scratch.name + ":/usr/bin:/bin", WAYLAND_DISPLAY="test-0",
                        NIRI_SOCKET=str(self.home / "niri.sock"))

    def test_wayland_timeout(self):
        with socket.socket(socket.AF_UNIX) as peer:
            peer.bind(str(self.home / "test-0"))
            peer.listen()
            result = subprocess.run([sys.argv[1], "--no-pipeline"], env=self.env,
                                    capture_output=True, timeout=2)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(b"DATA_CONTROL_UNAVAILABLE", result.stderr)

    def test_wayland_peer_stalls_handshake_bounded(self):
        # Clipboard/data-control owner accepts then never speaks: the
        # daemon must fail bounded, not hang.
        import threading
        held = []
        with socket.socket(socket.AF_UNIX) as peer:
            peer.bind(str(self.home / "test-0"))
            peer.listen()
            def stall():
                try:
                    conn, _ = peer.accept()
                    held.append(conn)
                    time.sleep(8)
                except OSError:
                    pass
            thread = threading.Thread(target=stall, daemon=True)
            thread.start()
            try:
                result = subprocess.run([sys.argv[1], "--no-pipeline"], env=self.env,
                                        capture_output=True, timeout=6)
            except subprocess.TimeoutExpired:
                self.fail("daemon hung on stalled Wayland handshake")
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(b"DATA_CONTROL_UNAVAILABLE", result.stderr)
            for conn in held:
                conn.close()

    def test_external_supervisor(self):
        service = self.home / ".local/service/vold"
        supervise = service / "supervise"
        supervise.mkdir(parents=True)
        (supervise / "ok").touch()
        for path, body in ((service / "run", "exit 1"), (self.home / "sv", "exit 0"),
                           (self.home / "voldctl", 'echo "$1" >> "$HOME/calls"')):
            path.write_text("#!/bin/sh\n" + body + "\n")
            path.chmod(0o700)
        pid = supervise / "pid"
        pid.write_text("123\n")
        calls = self.home / "calls"
        with socket.socket(socket.AF_UNIX) as peer:
            peer.bind(self.env["NIRI_SOCKET"])
            with subprocess.Popen(["sh", ROOT / "packaging/void/vold-session"], env=self.env) as proc:
                try:
                    for expected in (1, 2):
                        deadline = time.monotonic() + 3
                        while not calls.exists() or len(calls.read_text().splitlines()) < expected:
                            self.assertLess(time.monotonic(), deadline)
                            time.sleep(.05)
                        self.assertEqual(calls.read_text().splitlines(), ["attach-session"] * expected)
                        pid.write_text("456\n")
                    time.sleep(1.2)
                    self.assertEqual(len(calls.read_text().splitlines()), 2)
                finally:
                    proc.terminate()


if __name__ == "__main__":
    unittest.main(argv=[sys.argv[0]])
