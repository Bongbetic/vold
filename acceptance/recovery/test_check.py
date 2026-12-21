import io
import json
import math
import os
import py_compile
import socket
import stat
import subprocess
import sys
import tempfile
import threading
import time
import unittest
import xml.etree.ElementTree as ET
from contextlib import redirect_stdout
from pathlib import Path
from unittest.mock import patch

import bench
from bench import ROOT, batch, build_target, compositor, status
from check import (
    gate_report,
    junit_cases,
    run_python,
    rust_tests,
    validate_cases,
    write_junit,
)

IDLE_STATUS = b'{"ok":true,"state":"IDLE","utterance_id":null}'


class CheckTests(unittest.TestCase):
    def listen_private(self, server, path):
        server.bind(str(path))
        path.chmod(0o600)
        self.assertEqual(stat.S_IMODE(path.parent.stat().st_mode), 0o700)
        self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o600)
        server.listen(128)
        server.settimeout(2)

    def test_cases(self):
        validate_cases(["AC-1"], {"AC-1": "pass"})
        for result in (
            {},
            {"AC-1": "skip"},
            {"AC-1": "fail"},
            {"AC-1": "pass", "extra": "pass"},
        ):
            with self.assertRaises(ValueError):
                validate_cases(["AC-1"], result)
        with self.assertRaises(ValueError):
            validate_cases([], {})

    def test_junit(self):
        self.assertEqual(
            junit_cases('<testsuite><testcase name="a"/></testsuite>'), {"a": "pass"}
        )
        self.assertEqual(
            junit_cases(
                '<testsuite><testcase name="a"><skipped/></testcase></testsuite>'
            ),
            {"a": "skip"},
        )

    def test_build_target_free_space_boundary(self):

        with patch("bench.shutil.disk_usage") as usage:
            usage.return_value.free = 2 * 1024**3 - 1
            with self.assertRaisesRegex(OSError, "less than 2 GiB"):
                build_target(ROOT)
            usage.return_value.free += 1
            self.assertEqual(build_target(ROOT).parent, ROOT)

    def test_serial_server_blocks_only_under_partial_load(self):

        with tempfile.TemporaryDirectory(dir=ROOT) as directory:
            path = Path(directory) / "s"
            with socket.socket(socket.AF_UNIX) as server:
                self.listen_private(server, path)

                def serve():
                    for _ in range(4):
                        conn, _ = server.accept()
                        with conn:
                            conn.settimeout(2)
                            with conn.makefile("rb") as stream:
                                if stream.readline() == b'{"cmd":"status"}\n':
                                    conn.sendall(IDLE_STATUS + b"\n")

                thread = threading.Thread(target=serve)
                thread.start()
                try:
                    status(path, 1)
                    # One delayed sample keeps the serial fixture under a second.
                    with patch("bench.range", return_value=range(1), create=True):
                        (elapsed_ms,) = batch(path, 1)
                    self.assertTrue(300 <= elapsed_ms < 1000, elapsed_ms)
                    with self.assertRaises(TimeoutError):
                        batch(path, 0.1)
                finally:
                    thread.join()

    def test_python_selection_and_cli_failure(self):

        with tempfile.TemporaryDirectory(dir=ROOT) as directory:
            p = Path(directory)
            good = p / "good.py"
            empty = p / "empty.py"
            bad = p / "bad.py"
            good.write_text(
                "import unittest\nclass T(unittest.TestCase):\n def test_ok(self): pass\n"
            )
            empty.write_text("")
            bad.write_text(
                "import unittest\nclass T(unittest.TestCase):\n def test_bad(self): self.fail()\n"
            )
            command = [
                sys.executable,
                str(Path(__file__).with_name("check.py")),
                "junit",
                str(p / "out.xml"),
            ]
            self.assertEqual(
                subprocess.run(command + [str(good)], capture_output=True).returncode, 0
            )
            early = p / "early.py"
            early.write_text("raise SystemExit(0)")
            for files in ([good, empty], [bad], [early]):
                self.assertNotEqual(
                    subprocess.run(
                        command + list(map(str, files)), capture_output=True
                    ).returncode,
                    0,
                )

    def test_import_error_does_not_disclose_child_output(self):
        with tempfile.TemporaryDirectory(dir=ROOT) as directory:
            path = Path(directory) / "test_import.py"
            report = path.with_suffix(".xml")
            path.write_text('raise RuntimeError("private-marker")')
            result = subprocess.run(
                [
                    sys.executable,
                    Path(__file__).with_name("check.py"),
                    "junit",
                    report,
                    path,
                ],
                capture_output=True,
                timeout=10,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(result.stdout, b"")
            self.assertEqual(
                result.stderr, b"Python selection failed or exited prematurely\n"
            )
            self.assertEqual(report.read_bytes(), b"")

    def test_subtest_results_use_parent_names_and_redact_parameters(self):
        with tempfile.TemporaryDirectory(dir=ROOT) as directory:
            path = Path(directory) / "test_params.py"
            report = path.with_suffix(".xml")
            path.write_text("""
import sys
import unittest

class T(unittest.TestCase):
    def test_failure(self):
        print("private-marker stdout")
        print("private-marker stderr", file=sys.stderr)
        with self.subTest(transcript="private-marker"):
            self.fail("private-marker")

    def test_skip(self):
        with self.subTest(transcript="private-marker"):
            self.skipTest("private-marker")
""")
            result = subprocess.run(
                [
                    sys.executable,
                    Path(__file__).with_name("check.py"),
                    "junit",
                    report,
                    path,
                ],
                capture_output=True,
                timeout=10,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertNotIn(
                b"private-marker", report.read_bytes() + result.stdout + result.stderr
            )
            self.assertEqual(
                junit_cases(report.read_text()),
                {
                    "selected_0.T.test_failure": "fail",
                    "selected_0.T.test_skip": "skip",
                },
            )
            self.assertIsNotNone(
                ET.parse(report).find(
                    "testcase[@name='selected_0.T.test_failure']/failure"
                )
            )

    def test_mixed_subtests_keep_the_error(self):
        with tempfile.TemporaryDirectory(dir=ROOT) as directory:
            path = Path(directory) / "test_mixed.py"
            path.write_text("""
import unittest

class T(unittest.TestCase):
    def test_mixed(self):
        with self.subTest(transcript="private-marker"):
            raise RuntimeError("private-marker")
        with self.subTest(transcript="private-marker"):
            self.skipTest("private-marker")
        with self.subTest(transcript="private-marker"):
            pass
""")
            self.assertEqual(run_python([path]), {"selected_0.T.test_mixed": "fail"})

    def test_python_selection_ignores_stale_timestamp_bytecode(self):
        with tempfile.TemporaryDirectory(dir=ROOT) as directory:
            path = Path(directory) / "test_current.py"
            report = path.with_suffix(".xml")
            source = (
                "import unittest\nclass T(unittest.TestCase):\n"
                " def test_current(self): self.assertTrue(1)\n"
            )
            path.write_text(source)
            original = path.stat()
            py_compile.compile(
                str(path),
                doraise=True,
                invalidation_mode=py_compile.PycInvalidationMode.TIMESTAMP,
            )
            path.write_text(source.replace("True(1)", "True(0)"))
            os.utime(path, ns=(original.st_atime_ns, original.st_mtime_ns))

            result = subprocess.run(
                [
                    sys.executable,
                    Path(__file__).with_name("check.py"),
                    "junit",
                    report,
                    path,
                ],
                capture_output=True,
                timeout=10,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(
                junit_cases(report.read_text()), {"selected_0.T.test_current": "fail"}
            )

    def test_python_process_exit_cannot_reuse_a_pass(self):

        with tempfile.TemporaryDirectory(dir=ROOT) as directory:
            path = Path(directory) / "test_exit.py"
            report = path.with_suffix(".xml")
            command = [
                sys.executable,
                Path(__file__).with_name("check.py"),
                "junit",
                report,
                path,
            ]
            source = "import os, unittest\nclass T(unittest.TestCase):\n def test_exit(self): "
            path.write_text(source + "pass")
            subprocess.run(command, check=True)
            self.assertEqual(list(junit_cases(report.read_text()).values()), ["pass"])
            path.write_text(source + "os._exit(0)")
            result = subprocess.run(command, capture_output=True, timeout=10)
            self.assertNotEqual(result.returncode, 0)
            self.assertFalse(report.exists() and report.stat().st_size)

    def test_stalled_python_selection_invalidates_a_pass(self):
        with tempfile.TemporaryDirectory(dir=ROOT) as directory:
            path = Path(directory) / "test_stall.py"
            report = path.with_suffix(".xml")
            write_junit({"previous": "pass"}, report)
            path.write_text("""
import time, unittest
from pathlib import Path

class T(unittest.TestCase):
    def test_stall(self):
        Path(__file__).with_suffix(".started").touch()
        time.sleep(3)
""")
            result = subprocess.run(
                [
                    sys.executable,
                    "-c",
                    "import check; check.PYTHON_TIMEOUT = 0.5; check.cli()",
                    "junit",
                    report,
                    path,
                ],
                cwd=Path(__file__).parent,
                capture_output=True,
                timeout=5,
            )
            self.assertTrue(path.with_suffix(".started").exists())
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(b"timed out", result.stderr)
            self.assertNotIn(b"Traceback", result.stderr)
            self.assertEqual(report.read_bytes(), b"")

    def test_python_timeout_stops_only_the_selected_process_group(self):
        with tempfile.TemporaryDirectory(dir=ROOT) as directory:
            path = Path(directory) / "test_stall.py"
            path.write_text("""
import os, signal, subprocess, unittest
from pathlib import Path

class T(unittest.TestCase):
    def test_stall(self):
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        child = subprocess.Popen(["sleep", "3"])
        Path(__file__).with_suffix(".pids").write_text(f"{os.getpid()} {child.pid}")
        child.wait()
""")
            unrelated = subprocess.Popen(["sleep", "5"])
            try:
                start = time.monotonic()
                with (
                    patch("check.PYTHON_TIMEOUT", 0.5),
                    self.assertRaises(subprocess.TimeoutExpired),
                ):
                    run_python([path])
                parent, child = map(int, path.with_suffix(".pids").read_text().split())
                for pid in (parent, child):
                    deadline = time.monotonic() + 0.5
                    while True:
                        try:
                            os.kill(pid, 0)
                        except ProcessLookupError:
                            break
                        if time.monotonic() >= deadline:
                            self.fail(f"Python selection left process {pid} running")
                        time.sleep(0.01)
                self.assertLess(time.monotonic() - start, 2)
                self.assertIsNone(unrelated.poll())
            finally:
                unrelated.kill()
                unrelated.wait(timeout=2)

    def test_status_requires_a_complete_success_response(self):
        invalid = [
            b'{"ok":true,\n"state":"IDLE","utterance_id":null}',
            b'{"ok":true}',
            b'{"ok":true,"state":"IDLE"}',
            b'{"ok":true,"utterance_id":null}',
            b'{"ok":1,"state":"IDLE","utterance_id":null}',
            b'{"ok":true,"state":"UNKNOWN","utterance_id":null}',
            b'{"ok":true,"state":[],"utterance_id":null}',
            b'{"ok":true,"state":"IDLE","utterance_id":null,"extra":1}',
            b'{"ok":false,"ok":true,"state":"IDLE","utterance_id":null}',
            b'{"ok":true,"state":"IDLE","utterance_id":null,"data":NaN}',
            b"[]",
        ]
        for value in (True, "1", -1, 1.5, 2**64):
            invalid.append(
                json.dumps(
                    dict(ok=True, state="TRANSCRIBING", utterance_id=value)
                ).encode()
            )
        valid = b'{"ok":true,"state":"LISTENING_TOGGLE","utterance_id":42,"data":{}}'
        with tempfile.TemporaryDirectory(dir=ROOT) as directory:
            path = Path(directory) / "s"
            with socket.socket(socket.AF_UNIX) as server:
                self.listen_private(server, path)

                def serve():
                    for reply in [*invalid, valid, valid + b"\n{}"]:
                        conn, _ = server.accept()
                        with conn:
                            conn.settimeout(2)
                            conn.recv(100)
                            conn.sendall(reply + b"\n")

                thread = threading.Thread(target=serve)
                thread.start()
                try:
                    for i in range(len(invalid)):
                        with self.subTest(index=i), self.assertRaises(ValueError):
                            status(path, 1)
                    status(path, 1)
                    status(path, 1)  # A second record cannot change the first.
                finally:
                    thread.join()

    def test_status_deadline_covers_all_reads(self):

        with tempfile.TemporaryDirectory(dir=ROOT) as directory:
            path = Path(directory) / "s"
            with socket.socket(socket.AF_UNIX) as server:
                self.listen_private(server, path)

                def serve():
                    conn, _ = server.accept()
                    with conn:
                        conn.settimeout(2)
                        conn.recv(100)
                        try:
                            for byte in IDLE_STATUS + b"\n":
                                conn.sendall(bytes([byte]))
                                time.sleep(0.02)
                        except BrokenPipeError:
                            pass

                thread = threading.Thread(target=serve)
                thread.start()
                try:
                    with self.assertRaises(TimeoutError):
                        status(path, 0.1)
                finally:
                    thread.join()

    def test_rust_adapter_rejects_incomplete_and_ignored(self):

        with tempfile.TemporaryDirectory(dir=ROOT) as directory:
            p = Path(directory)
            cargo = p / "cargo"
            cargo.write_text(
                '#!/bin/sh\ncat "$FIXTURE"\necho private-marker >&2\nexit "$TOOL_EXIT"\n'
            )
            cargo.chmod(0o755)
            fixture = p / "output"
            env = dict(
                os.environ,
                PATH=str(p) + os.pathsep + os.defpath,
                FIXTURE=str(fixture),
                TOOL_EXIT="0",
            )
            command = [
                sys.executable,
                str(Path(__file__).with_name("check.py")),
                "junit",
                str(p / "out"),
                "target",
                "--rust",
            ]
            for output, code, success in [
                (
                    "running 1 test\ntest a ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;",
                    "0",
                    True,
                ),
                (
                    "running 1 test\ntest a ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1 filtered out;",
                    "0",
                    False,
                ),
                (
                    "running 1 test\ntest a ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored;",
                    "0",
                    False,
                ),
                (
                    "running 2 tests\ntest a ... ok\ntest result: ok. 1 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out;",
                    "0",
                    False,
                ),
                (
                    "running 2 tests\ntest a ... ok\ntest b ... ignored, needs hardware\ntest result: ok. 1 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out;",
                    "0",
                    False,
                ),
                (
                    "running 1 test\ntest a ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;",
                    "1",
                    False,
                ),
            ]:
                fixture.write_text(output)
                env["TOOL_EXIT"] = code
                self.assertEqual(
                    subprocess.run(command, env=env, capture_output=True).returncode
                    == 0,
                    success,
                )

            fixture.write_text(
                "running 1 test\ntest fault ... FAILED\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out;"
            )
            env["TOOL_EXIT"] = "101"
            command = command[:-2] + ["crates/vold/tests/ipc.rs"]
            result = subprocess.run(command, env=env, capture_output=True, timeout=10)
            self.assertNotEqual(result.returncode, 0)
            self.assertNotIn(
                b"private-marker",
                result.stdout + result.stderr + (p / "out").read_bytes(),
            )
            self.assertEqual(
                junit_cases((p / "out").read_text()),
                {"crates/vold/tests/ipc.rs::fault": "fail"},
            )

    def test_stalled_rust_selection_stops_cargo_and_test_child(self):
        with tempfile.TemporaryDirectory(dir=ROOT) as directory:
            cargo = Path(directory) / "cargo"
            report = Path(directory) / "out.xml"
            write_junit({"previous": "pass"}, report)
            cargo.write_text("""#!/bin/sh
trap '' TERM
echo private-marker
echo private-marker >&2
sleep 3 &
echo "$$ $!" > "$0.pids"
wait
""")
            cargo.chmod(0o700)
            start = time.monotonic()
            result = subprocess.run(
                [
                    sys.executable,
                    "-c",
                    "import check; check.RUST_TIMEOUT = 0.5; check.cli()",
                    "junit",
                    report,
                    "target",
                    "--rust",
                ],
                cwd=Path(__file__).parent,
                env=dict(os.environ, PATH=directory + os.pathsep + os.defpath),
                capture_output=True,
                timeout=5,
            )
            parent, child = map(int, cargo.with_suffix(".pids").read_text().split())
            self.assertLess(time.monotonic() - start, 2)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(b"timed out", result.stderr)
            self.assertNotIn(b"private-marker", result.stdout + result.stderr)
            self.assertEqual(report.read_bytes(), b"")
            for pid in (parent, child):
                deadline = time.monotonic() + 0.5
                while True:
                    try:
                        os.kill(pid, 0)
                    except ProcessLookupError:
                        break
                    if time.monotonic() >= deadline:
                        self.fail(f"Rust selection left process {pid} running")
                    time.sleep(0.01)

    def test_rust_junit_distinguishes_assertions_from_errors(self):

        with tempfile.TemporaryDirectory(dir=ROOT) as directory:
            path = Path(directory) / "out.xml"
            cargo = Path(directory) / "cargo"
            cargo.write_text("""#!/bin/sh
cat <<'RESULTS'
running 2 tests
test a ... FAILED
test b ... FAILED

failures:

---- a stdout ----

thread 'a' (123) panicked at tests/ipc.rs:1:5:
assertion `left == right` failed
  left: 1
 right: 2

---- b stdout ----

thread 'b' (124) panicked at tests/ipc.rs:2:5:
called `Result::unwrap()` on an `Err` value

failures:
    a
    b

test result: FAILED. 0 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s
RESULTS
exit 101
""")
            cargo.chmod(0o700)
            with patch.dict(os.environ, PATH=directory + os.pathsep + os.defpath):
                write_junit(rust_tests(["vold/ipc"]), path)
            root = ET.parse(path)
            self.assertEqual(
                root.find("testcase[@name='vold/ipc::a']/failure").get("type"),
                "AssertionError",
            )
            self.assertIsNotNone(root.find("testcase[@name='vold/ipc::b']/error"))
            self.assertNotIn("Result::unwrap", path.read_text())

    def test_oversized_status(self):

        with tempfile.TemporaryDirectory(dir=ROOT) as directory:
            path = Path(directory) / "s"
            with socket.socket(socket.AF_UNIX) as server:
                self.listen_private(server, path)

                def serve():
                    for length in (65536, 65537):
                        conn, _ = server.accept()
                        with conn:
                            conn.recv(100)
                            conn.sendall(IDLE_STATUS.ljust(length - 1) + b"\n")

                thread = threading.Thread(target=serve)
                thread.start()
                try:
                    status(path, 2)
                    with self.assertRaisesRegex(ValueError, "incomplete status"):
                        status(path, 2)
                finally:
                    thread.join()

    def test_private_compositor(self):

        with tempfile.TemporaryDirectory(dir=ROOT) as directory:
            with compositor(Path(directory)) as (runtime, display):
                self.assertEqual(runtime.parent, Path(directory))
                self.assertTrue((runtime / display).is_socket())

    def test_startup_deadlines_reap_children_that_ignore_termination(self):
        for name, error, message in (
            ("sway", RuntimeError, "private headless sway startup failed"),
            ("daemon", TimeoutError, "isolated daemon startup"),
        ):
            with (
                self.subTest(name=name),
                tempfile.TemporaryDirectory(dir=ROOT) as directory,
            ):
                root = Path(directory)
                child = root / name
                # Never create the socket. Exit on our own if a deadline regresses.
                child.write_text("""#!/usr/bin/python3
import os, signal, time
from pathlib import Path

def ignore_term(*args):
    Path(__file__).with_suffix(".term").write_text(str(os.getpid()))

signal.signal(signal.SIGTERM, ignore_term)
time.sleep(3)
""")
                child.chmod(0o700)
                with (
                    patch("bench.os.defpath", directory + os.pathsep + os.defpath),
                    patch.object(bench, "STARTUP_TIMEOUT", 0.5),
                    patch.object(bench, "TERMINATION_GRACE", 0.1),
                    self.assertRaisesRegex(error, message),
                ):
                    start = time.monotonic()
                    bench.measure(root / "daemon", root, timeout=1)
                self.assertLess(time.monotonic() - start, 2)
                pid = int(child.with_suffix(".term").read_text())
                with self.assertRaises(ProcessLookupError):
                    os.kill(pid, 0)

    def test_invalid_expected_documents(self):
        for expected in ("AB", {}, [], ["A", "A"], [""], [1], [["A"]]):
            with self.assertRaises(ValueError):
                validate_cases(expected, {"A": "pass", "B": "pass"})

    def test_module_fixtures(self):

        with tempfile.TemporaryDirectory(dir=ROOT) as directory:
            path = Path(directory) / "fixture.py"
            previous = sys.modules.get("selected_0")
            for statement in (
                "raise RuntimeError('failed')",
                "raise unittest.SkipTest('skip')",
            ):
                path.write_text(
                    "import unittest\ndef setUpModule():\n "
                    + statement
                    + "\nclass T(unittest.TestCase):\n def test_ok(self): pass\n"
                )
                with self.assertRaises(ValueError):
                    run_python([str(path)])
                self.assertIs(sys.modules.get("selected_0"), previous)

    def test_report_uses_rank_95_per_batch(self):

        batches = [list(range(top, top - 100, -1)) for top in (100, 200, 300, 400, 500)]
        with (
            patch("sys.argv", ["bench.py", "--daemon", "fixture"]),
            patch.object(bench, "measure", return_value=batches),
            redirect_stdout(io.StringIO()) as output,
        ):
            bench.main()
        report = json.loads(output.getvalue())
        self.assertEqual(report["metrics"]["p95"], [95, 195, 295, 395, 495])

    def test_daemon_startup_failure_does_not_disclose_output(self):
        with tempfile.TemporaryDirectory(dir=ROOT) as directory:
            daemon = Path(directory) / "daemon"
            daemon.write_text(
                "#!/bin/sh\necho private-marker\necho private-marker >&2\nexit 1\n"
            )
            daemon.chmod(0o700)
            result = subprocess.run(
                [
                    sys.executable,
                    Path(__file__).with_name("bench.py"),
                    "--root",
                    directory,
                    "--daemon",
                    daemon,
                ],
                capture_output=True,
                timeout=15,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(b"isolated daemon exited", result.stderr)
            self.assertNotIn(b"private-marker", result.stdout + result.stderr)

    def test_cli_rejects_invalid_timeout_before_daemon_startup(self):
        for value in ("0", "-1", "nan", "inf"):
            with (
                self.subTest(timeout=value),
                tempfile.TemporaryDirectory(dir=ROOT) as directory,
            ):
                daemon = Path(directory) / "daemon"
                daemon.write_text('#!/bin/sh\n: > "$0.started"\n')
                daemon.chmod(0o700)
                result = subprocess.run(
                    [
                        sys.executable,
                        Path(__file__).with_name("bench.py"),
                        "--root",
                        directory,
                        "--daemon",
                        daemon,
                        "--timeout",
                        value,
                    ],
                    capture_output=True,
                    timeout=15,
                )
                self.assertFalse(daemon.with_suffix(".started").exists())
                self.assertEqual(result.returncode, 2)
                self.assertIn(b"timeout must be positive and finite", result.stderr)
                self.assertEqual(result.stdout, b"")

    def test_five_isolated_batches(self):

        with tempfile.TemporaryDirectory(dir=ROOT) as directory:
            daemon = Path(directory) / "daemon"
            daemon.write_text(r"""#!/usr/bin/python3
import os, socket, sys, select, stat
from pathlib import Path
home = Path.home()
runtime = Path(sys.argv[sys.argv.index("--runtime-dir")+1])
assert runtime.parent == home
assert Path(os.environ["XDG_RUNTIME_DIR"]).parent == home
runtime.mkdir(mode=0o700)
control = runtime / "ctl.sock"
server = socket.socket(socket.AF_UNIX)
server.bind(str(control))
control.chmod(0o600)
assert stat.S_IMODE(runtime.stat().st_mode) == 0o700
assert stat.S_IMODE(control.stat().st_mode) == 0o600
server.listen(128)
with open(home.parent / "runs", "a") as log:
    print(home, file=log, flush=True)
    for _ in range(100):
        partial, _ = server.accept()
        with partial:
            assert partial.recv(100) == b"{"
            conn, _ = server.accept()
            with conn:
                assert conn.recv(100) == b'{"cmd":"status"}\n'
                assert not select.select([partial], [], [], 0)[0]
                print("status", file=log, flush=True)
                conn.sendall(b'{"ok":true,"state":"IDLE","utterance_id":null}\n')
server.accept()
""")
            daemon.chmod(0o700)
            output = subprocess.check_output(
                [
                    sys.executable,
                    str(Path(__file__).with_name("bench.py")),
                    "--root",
                    directory,
                    "--daemon",
                    str(daemon),
                    "--timeout",
                    "2",
                ],
                umask=0o022,
                timeout=30,
            )
            lines = (Path(directory) / "runs").read_text().splitlines()
            self.assertEqual(lines.count("status"), 500)
            self.assertEqual(len(set(lines) - {"status"}), 5)
            report = json.loads(output)
            self.assertEqual(set(report), {"metrics", "environment", "workload"})
            samples = report["metrics"]["p95"]
            self.assertEqual(len(samples), 5)
            self.assertTrue(all(math.isfinite(v) and v > 0 for v in samples))

    def test_gate_cli_requires_exact_unique_passing_cases(self):
        with tempfile.TemporaryDirectory(dir=ROOT) as directory:
            expected = Path(directory) / "expected.json"
            actual = Path(directory) / "actual.json"
            command = [
                sys.executable,
                Path(__file__).with_name("check.py"),
                "gate",
                expected,
                actual,
            ]
            expected.write_text('["a", "b"]')
            actual.write_text('{"b":"pass","a":"pass"}')
            self.assertEqual(
                json.loads(subprocess.check_output(command)),
                {"complete": True, "cases": {"a": "pass", "b": "pass"}},
            )
            for invalid in (
                '{"a":"pass"}',
                '{"a":"fail","a":"pass","b":"pass"}',
                '{"a":"pass","b":"skip"}',
            ):
                actual.write_text(invalid)
                result = subprocess.run(command, capture_output=True)
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(result.stdout, b"")

    def test_ac13_outer_timeout_stops_nested_journey_processes_only(self):
        import check
        import signal

        self.assertTrue(callable(getattr(check, "gate_command", None)))
        journey = Path(__file__).with_name("journey.py")
        self.assertTrue(journey.is_file())
        with tempfile.TemporaryDirectory(dir=ROOT) as directory:
            root = Path(directory)
            pids = root / "pids"
            marker = root / "marker"
            grandchild = (
                "import pathlib,sys,time; time.sleep(2.5); "
                "pathlib.Path(sys.argv[1]).write_text('alive'); time.sleep(10)"
            )
            child = (
                "import os,pathlib,subprocess,sys,time; "
                "p=subprocess.Popen([sys.executable,'-c',sys.argv[3],sys.argv[2]]); "
                "pathlib.Path(sys.argv[1]).write_text(f'{os.getpid()} {p.pid}'); "
                "time.sleep(10)"
            )
            runner = (
                "import sys; sys.path.insert(0,sys.argv[1]); import journey; "
                "journey.run([sys.executable,'-c',sys.argv[4],sys.argv[2],"
                "sys.argv[3],sys.argv[5]], timeout=10)"
            )
            unrelated = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(10)"])
            try:
                with self.assertRaises(subprocess.TimeoutExpired):
                    check.gate_command(
                        [sys.executable, "-c", runner, str(journey.parent), str(pids),
                         str(marker), child, grandchild], timeout=1.5,
                    )
                self.assertTrue(pids.exists(), "nested processes did not start before timeout")
                owned = [int(pid) for pid in pids.read_text().split()]
                self.assertEqual(len(owned), 2)
                time.sleep(1.5)
                self.assertFalse(marker.exists(), "nested grandchild survived outer timeout")
                for pid in owned:
                    proc_stat = Path(f"/proc/{pid}/stat")
                    self.assertTrue(
                        not proc_stat.exists() or proc_stat.read_text().split(") ", 1)[1][0] == "Z",
                        f"test-owned process {pid} survived outer timeout",
                    )
                self.assertIsNone(unrelated.poll(), "unrelated process was terminated")
            finally:
                if pids.exists():
                    try:
                        os.killpg(int(pids.read_text().split()[0]), signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                unrelated.kill()
                unrelated.wait(timeout=2)

    def test_ac13_early_child_exit_cleans_pipe_holding_worker(self):
        import check
        import signal

        self.assertTrue(callable(getattr(check, "gate_command", None)))
        journey = Path(__file__).with_name("journey.py")
        self.assertTrue(journey.is_file())
        for exit_code in (0, 1):
            with self.subTest(exit_code=exit_code), tempfile.TemporaryDirectory(dir=ROOT) as directory:
                root = Path(directory)
                pidfile, marker = root / "pid", root / "marker"
                worker = "import pathlib,sys,time; time.sleep(1); pathlib.Path(sys.argv[1]).touch()"
                child = ("import pathlib,subprocess,sys; "
                         "p=subprocess.Popen([sys.executable,'-c',sys.argv[3],sys.argv[2]]); "
                         "pathlib.Path(sys.argv[1]).write_text(str(p.pid)); sys.exit(int(sys.argv[4]))")
                runner = ("import subprocess,sys; sys.path.insert(0,sys.argv[1]); import journey; "
                          "journey.run([sys.executable,'-c',sys.argv[4],sys.argv[2],sys.argv[3],"
                          "sys.argv[5],sys.argv[6]], timeout=3, stdout=subprocess.PIPE, stderr=subprocess.PIPE)")
                unrelated = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(10)"])
                try:
                    try:
                        check.gate_command([sys.executable, "-c", runner, str(journey.parent),
                                            str(pidfile), str(marker), child, worker, str(exit_code)], timeout=0.5)
                    except (subprocess.TimeoutExpired, subprocess.CalledProcessError):
                        pass
                    self.assertTrue(pidfile.exists(), "worker did not start")
                    time.sleep(1.2)
                    self.assertFalse(marker.exists(), "worker survived early child exit")
                    proc = Path(f"/proc/{pidfile.read_text()}/stat")
                    self.assertTrue(not proc.exists() or proc.read_text().split(") ", 1)[1][0] == "Z")
                    self.assertIsNone(unrelated.poll(), "unrelated process was terminated")
                finally:
                    if pidfile.exists():
                        try:
                            os.kill(int(pidfile.read_text()), signal.SIGKILL)
                        except ProcessLookupError:
                            pass
                    unrelated.kill()
                    unrelated.wait(timeout=2)

    def test_ac13_journey_reports_complete_sanitized_recovery(self):
        journey = Path(__file__).with_name("journey.py")
        with tempfile.TemporaryDirectory(dir=ROOT) as directory:
            env = dict(os.environ, HOME=directory, XDG_RUNTIME_DIR=directory)
            command = [sys.executable, str(journey), "--cycles"]
            for count in ("0", "101"):
                result = subprocess.run(
                    command + [count], env=env, capture_output=True, timeout=5,
                )
                self.assertNotEqual(result.returncode, 0)
            result = subprocess.run(
                command + ["2"], env=env, capture_output=True, timeout=450,
            )
            self.assertEqual(result.returncode, 0, "journey failed")
            report = json.loads(result.stdout)
            self.assertEqual(report.get("complete"), True)
            self.assertEqual(report.get("cycles"), 2)
            self.assertEqual(report.get("deliveries"), 2)
            for key in ("leaked_children", "fd_growth", "duplicates", "disclosures"):
                self.assertEqual(report.get(key), 0, key)
            self.assertLessEqual(
                set(report),
                {"complete", "cycles", "deliveries", "leaked_children", "fd_growth",
                 "duplicates", "disclosures", "timings"},
            )
            self.assertEqual(result.stderr, b"")

    def test_declared_gate_commands_are_available(self):
        result = subprocess.run(
            [sys.executable, Path(__file__).with_name("check.py"), "--help"],
            capture_output=True, text=True, timeout=5,
        )
        self.assertEqual(result.returncode, 0)
        for gate in ("regression", "integration", "security", "e2e"):
            with self.subTest(gate=gate):
                self.assertIn(gate, result.stdout)

    def test_gate_report(self):

        self.assertEqual(
            gate_report("security", {"privacy": "pass"}),
            {"complete": True, "cases": {"privacy": "pass"}},
        )
        with self.assertRaises(ValueError):
            gate_report("integration", {"control": "pass"})
