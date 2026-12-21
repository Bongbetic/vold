"""Offline test adapters. Gate results must enumerate every expected case."""

import argparse
from pathlib import Path
from bench import ROOT, TERMINATION_GRACE, build_target, unique_pairs
import json
import os
import re
import signal
import subprocess
import sys
import tempfile
import unittest
import xml.etree.ElementTree as ET

PYTHON_TIMEOUT = 570
RUST_TIMEOUT = 570


def validate_cases(expected, actual):
    if (
        not isinstance(expected, list)
        or not expected
        or any(not isinstance(x, str) or not x for x in expected)
        or not isinstance(actual, dict)
    ):
        raise ValueError("invalid case documents")
    if (
        not expected
        or len(set(expected)) != len(expected)
        or set(expected) != set(actual)
    ):
        raise ValueError("empty, duplicate or incomplete case set")
    if any(value != "pass" for value in actual.values()):
        raise ValueError("case did not pass")


def gate_report(gate, cases):
    expected = {
        "regression": ["adapter", "workspace"],
        "integration": ["control", "models", "gui", "learning"],
        "security": ["privacy"],
        "e2e": ["recovery"],
    }
    validate_cases(expected[gate], cases)
    return {"complete": True, "cases": cases}


def junit_cases(report):
    root = ET.fromstring(report)
    cases = {}
    for case in root.iter("testcase"):
        name = case.attrib["name"]
        if name in cases:
            raise ValueError("duplicate testcase")
        cases[name] = (
            "fail"
            if case.find("failure") is not None or case.find("error") is not None
            else "skip" if case.find("skipped") is not None else "pass"
        )
    return cases


def _run_cargo(args):
    # Cargo's test binaries can outlive Cargo and hold its stdout pipe open.
    proc = subprocess.Popen(
        args,
        start_new_session=True,
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
    )
    try:
        stdout, _ = proc.communicate(timeout=RUST_TIMEOUT)
        return subprocess.CompletedProcess(args, proc.returncode, stdout)
    finally:
        proc.stdout.close()
        if proc.returncode is None:
            try:
                os.killpg(proc.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            proc.wait(timeout=TERMINATION_GRACE)


def rust_tests(files):
    cases = {}
    for selector in files:
        # Selectors are Cargo integration test targets, optionally package/target.
        package, sep, target = selector.partition("/")
        args = [
            "cargo",
            "test",
            "--offline",
            "--locked",
            "--target-dir",
            str(build_target()),
        ]
        if selector.endswith(".rs"):
            path = Path(selector).resolve().relative_to(Path.cwd())
            if (
                len(path.parts) != 4
                or path.parts[0] != "crates"
                or path.parts[2] != "tests"
            ):
                raise ValueError("expected a Rust integration test file")
            package, sep, target = path.parts[1], "/", path.stem
        if package == "vold" and sep:
            args += ["--features", "native-capture"]
        if sep:
            args += ["-p", package]
        else:
            target = package
        args += ["--test", target, "--", "--format=pretty", "--test-threads=1"]
        run = _run_cargo(args)
        rows = re.findall(
            r"^test (.+?) \.\.\. (ok|FAILED|ignored)(?: .*)?$", run.stdout, re.M
        )
        counts = re.findall(r"^running (\d+) tests?$", run.stdout, re.M)
        summaries = re.findall(
            r"^test result: (?:ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored;"
            r" 0 measured; 0 filtered out(?:;|$)",
            run.stdout,
            re.M,
        )
        if len(counts) != 1 or len(summaries) != 1 or int(counts[0]) != len(rows):
            raise ValueError("incomplete Rust results")
        passed, failed, ignored = map(int, summaries[0])
        states = [state for _, state in rows]
        if ("test result: FAILED." in run.stdout) != bool(failed):
            raise ValueError("Rust outcome disagrees with summary")
        if not rows or (passed, failed, ignored) != tuple(
            states.count(k) for k in ("ok", "FAILED", "ignored")
        ):
            raise ValueError("Rust summary disagrees with results")
        if run.returncode and not failed:
            run.check_returncode()
        # The controller only accepts assertion failures as red TDD evidence.
        # Keep panic details out of the report, especially the actual values.
        assertions = set(
            re.findall(
                r"^---- (.+?) stdout ----\n+thread '[^'\n]+' (?:\(\d+\) )?panicked at [^\n]+:\n"
                r"assertion (?:failed:|`left (?:==|!=) right` failed)",
                run.stdout,
                re.M,
            )
        )
        for name, state in rows:
            key = selector + "::" + name
            if key in cases:
                raise ValueError("duplicate Rust test")
            if state == "FAILED" and name in assertions:
                cases[key] = "assertion"
            else:
                cases[key] = {"ok": "pass", "FAILED": "fail", "ignored": "skip"}[state]
    return cases


def run_python(files):
    # A selected module can exit with code zero before unittest completes.
    # Only accept a fresh document written after the entire suite returned.
    with tempfile.TemporaryDirectory(dir=ROOT) as directory:
        results = Path(directory) / "results.json"
        child = subprocess.Popen(
            [sys.executable, __file__, "_python", results, *files],
            # Imports and tests can print private data before results are recorded.
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        )
        try:
            child.wait(timeout=PYTHON_TIMEOUT)
        finally:
            # A stalled suite can leave daemons running after its interpreter exits.
            if child.returncode is None:
                try:
                    os.killpg(child.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                child.wait(timeout=TERMINATION_GRACE)
        if child.returncode or not results.is_file():
            raise ValueError("Python selection failed or exited prematurely")
        return json.loads(results.read_text(), object_pairs_hook=unique_pairs)


def _run_python(files):
    import importlib.util

    suite = unittest.TestSuite()
    for i, file in enumerate(files):
        spec = importlib.util.spec_from_file_location("selected_" + str(i), file)
        module = importlib.util.module_from_spec(spec)
        sys.modules[spec.name] = module
        # A same-size edit can leave timestamp-based bytecode looking current.
        code = compile(Path(file).read_bytes(), spec.origin, "exec", optimize=0)
        exec(code, module.__dict__)
        selected = unittest.defaultTestLoader.loadTestsFromModule(module)
        if not selected.countTestCases():
            raise ValueError("empty Python selection")
        suite.addTests(selected)

    class Result(unittest.TestResult):
        def __init__(self):
            super().__init__()
            self.cases = {}
            self.parent = None

        def startTest(self, test):
            super().startTest(test)
            self.parent = test.id()
            if self.parent in self.cases:
                raise ValueError("duplicate Python test")

        def stopTest(self, test):
            self.parent = None
            super().stopTest(test)

        def record(self, state):
            # addSkip may receive a subtest whose ID contains private parameters.
            # Keep only the strongest outcome for the current parent.
            if self.parent is None:
                raise ValueError("Python fixture failed or skipped")
            priority = {"pass": 0, "skip": 1, "assertion": 2, "fail": 3}
            previous = self.cases.get(self.parent)
            if previous is None or priority[state] > priority[previous]:
                self.cases[self.parent] = state

        def addSuccess(self, test):
            self.record("pass")

        def addFailure(self, test, err):
            self.record("assertion")

        def addError(self, test, err):
            self.record("fail")

        def addSkip(self, test, reason):
            self.record("skip")

        def addExpectedFailure(self, test, err):
            self.record("skip")

        def addUnexpectedSuccess(self, test):
            self.record("fail")

        def addSubTest(self, test, subtest, err):
            if err is not None:
                self.record(
                    "assertion" if issubclass(err[0], test.failureException) else "fail"
                )

    result = Result()
    expected_count = suite.countTestCases()
    suite.run(result)
    if len(result.cases) != expected_count or result.testsRun != expected_count:
        raise ValueError("incomplete Python results")
    return result.cases


def write_junit(cases, path):
    root = ET.Element("testsuite", tests=str(len(cases)))
    for name, state in cases.items():
        case = ET.SubElement(root, "testcase", name=name)
        if state != "pass":
            if state == "assertion":
                ET.SubElement(case, "failure", type="AssertionError")
            else:
                ET.SubElement(case, "skipped" if state == "skip" else "error")
    ET.ElementTree(root).write(path, encoding="utf-8", xml_declaration=True)


def main():
    parser = argparse.ArgumentParser()
    sub = parser.add_subparsers(dest="command", required=True)
    junit = sub.add_parser("junit")
    junit.add_argument("report")
    junit.add_argument("files", nargs="+")
    junit.add_argument("--rust", action="store_true")
    child = sub.add_parser("_python")
    child.add_argument("results", type=Path)
    child.add_argument("files", nargs="+")
    gate = sub.add_parser("gate")
    gate.add_argument("expected")
    gate.add_argument("actual")
    args = parser.parse_args()
    if args.command == "_python":
        cases = _run_python(args.files)
        args.results.write_text(json.dumps(cases))
    elif args.command == "junit":
        # Invalidate any previous green report before starting either tool.
        Path(args.report).write_bytes(b"")
        rust = [f for f in args.files if args.rust or f.endswith(".rs")]
        python = [f for f in args.files if f not in rust]
        cases = rust_tests(rust)
        if python:
            cases.update(run_python(python))
        write_junit(cases, args.report)
        validate_cases(list(cases), cases)
    else:
        with open(args.expected) as f:
            expected = json.load(f)
        with open(args.actual) as f:
            actual = json.load(f, object_pairs_hook=unique_pairs)
        validate_cases(expected, actual)
        print(json.dumps({"complete": True, "cases": actual}))


def cli():
    try:
        main()
    except (ValueError, OSError, ET.ParseError, subprocess.SubprocessError) as exc:
        sys.exit(str(exc))


if __name__ == "__main__":
    cli()
