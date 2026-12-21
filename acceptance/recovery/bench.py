"""Measure isolated daemon status latency. Build the current checkout offline unless testing with a fixture."""

import argparse
import hashlib
import shutil
import contextlib
import json
import math
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import threading
import time

STARTUP_TIMEOUT = 10
TERMINATION_GRACE = 3

# Mirror vold-contract's State and ResponseCodec::Success in this standalone script.
STATES = {
    "IDLE",
    "LISTENING_PTT",
    "LISTENING_TOGGLE",
    "LISTENING_CMD_DRAFT",
    "LISTENING_CMD_CLIP",
    "TRANSCRIBING",
    "FORMATTING",
    "STAGING_DISPATCH",
    "TYPING_IN_PROGRESS",
    "COMMAND_COPIED",
}


def unique_pairs(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError("duplicate JSON key")
        result[key] = value
    return result


def invalid_constant(value):
    raise ValueError("invalid JSON number")


def validate_status(line):
    response = json.loads(
        line.decode("utf-8"),
        object_pairs_hook=unique_pairs,
        parse_constant=invalid_constant,
    )
    if (
        not isinstance(response, dict)
        or response.get("ok") is not True
        or not isinstance(response.get("state"), str)
        or response["state"] not in STATES
        or "utterance_id" not in response
        or response.keys() - {"ok", "state", "utterance_id", "data"}
    ):
        raise ValueError("invalid status response")
    uid = response["utterance_id"]
    if uid is not None and (type(uid) is not int or not 0 <= uid < 2**64):
        raise ValueError("invalid status utterance ID")


def status(path, timeout):
    deadline = time.monotonic() + timeout

    def remaining():
        seconds = deadline - time.monotonic()
        if seconds <= 0:
            raise TimeoutError("status deadline expired")
        return seconds

    with socket.socket(socket.AF_UNIX) as client:
        client.settimeout(remaining())
        client.connect(str(path))
        client.settimeout(remaining())
        client.sendall(b'{"cmd":"status"}\n')
        line = bytearray()
        while len(line) < 65536:
            client.settimeout(remaining())
            chunk = client.recv(65536 - len(line))
            if not chunk:
                break
            line.extend(chunk)
            if b"\n" in chunk:
                break
        remaining()
        record, newline, _ = line.partition(b"\n")
        if not newline:
            raise ValueError("incomplete status response")
        validate_status(record)
        remaining()


ROOT = Path("/media/Toto/Documents/bongbetic/vold/target/recovery")


def build_target(root=ROOT):
    # Sharing a Cargo target across clean checkouts can reuse stale binaries.
    if shutil.disk_usage(root).free < 2 * 1024**3:
        raise OSError("less than 2 GiB free for offline build")
    return root / hashlib.sha256(os.fsencode(Path.cwd())).hexdigest()[:16]


def batch(path, timeout):
    # Release each partial after 320 ms so even the serial baseline can
    # complete. A responsive daemon answers while the request is still open.
    samples = []
    for _ in range(100):
        with socket.socket(socket.AF_UNIX) as partial:
            partial.settimeout(timeout)
            partial.connect(str(path))
            partial.sendall(b"{")
            release = threading.Timer(0.320, partial.close)
            release.start()
            try:
                start = time.monotonic_ns()
                status(path, timeout)
                samples.append((time.monotonic_ns() - start) / 1_000_000)
            finally:
                release.cancel()
                release.join()
    return samples


@contextlib.contextmanager
def compositor(home):
    runtime = home / "w"
    runtime.mkdir(mode=0o700)
    config = home / "sway.conf"
    config.write_text("output * mode 800x600\n")
    env = {
        "PATH": os.defpath,
        "HOME": str(home),
        "XDG_RUNTIME_DIR": str(runtime),
        "WLR_BACKENDS": "headless",
        "WLR_RENDERER": "pixman",
        "XDG_CONFIG_HOME": str(home),
    }
    proc = subprocess.Popen(
        ["sway", "-c", str(config)],
        env=env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        deadline = time.monotonic() + STARTUP_TIMEOUT
        while True:
            displays = list(runtime.glob("wayland-*"))
            displays = [p for p in displays if p.is_socket()]
            if displays:
                break
            if proc.poll() is not None or time.monotonic() > deadline:
                raise RuntimeError("private headless sway startup failed")
            time.sleep(0.02)
        yield runtime, displays[0].name
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=TERMINATION_GRACE)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()


def measure(binary, root, timeout):
    batches = []
    for _ in range(5):
        with tempfile.TemporaryDirectory(prefix="b", dir=root) as directory:
            home = Path(directory)
            (home / "config.toml").write_text(
                '[general]\nptt_device_match = "vold-bench-unattached"\n'
            )
            runtime = home / "run"
            path = runtime / "ctl.sock"
            env = {
                "PATH": os.defpath,
                "HOME": str(home),
                "XDG_RUNTIME_DIR": str(home),
                "XDG_CONFIG_HOME": str(home),
                "XDG_DATA_HOME": str(home),
                "XDG_CACHE_HOME": str(home),
            }
            with compositor(home) as (display_dir, display):
                env["WAYLAND_DISPLAY"] = display
                env["XDG_RUNTIME_DIR"] = str(display_dir)
                proc = subprocess.Popen(
                    [
                        str(binary),
                        "--runtime-dir",
                        str(runtime),
                        "--data-dir",
                        str(home / "data"),
                        "--config",
                        str(home / "config.toml"),
                        "--no-pipeline",
                    ],
                    env=env,
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                )
                try:
                    deadline = time.monotonic() + STARTUP_TIMEOUT
                    while not path.exists():
                        if proc.poll() is not None:
                            raise RuntimeError("isolated daemon exited")
                        if time.monotonic() >= deadline:
                            raise TimeoutError("isolated daemon startup")
                        time.sleep(0.02)
                    batches.append(batch(path, timeout))
                finally:
                    proc.terminate()
                    try:
                        proc.wait(timeout=TERMINATION_GRACE)
                    except subprocess.TimeoutExpired:
                        proc.kill()
                        proc.wait()
    return batches


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--daemon", type=Path, help="explicit fixture binary")
    parser.add_argument("--root", type=Path, default=ROOT)
    parser.add_argument("--timeout", type=float, default=15.0)
    args = parser.parse_args()
    if not math.isfinite(args.timeout) or args.timeout <= 0:
        parser.error("timeout must be positive and finite")
    binary = args.daemon
    if binary is None:
        target = build_target(args.root)
        subprocess.run(
            [
                "cargo",
                "build",
                "--offline",
                "--locked",
                "-p",
                "vold",
                "--bin",
                "vold",
                "--features",
                "native-capture",
                "--target-dir",
                str(target),
            ],
            check=True,
            stdout=subprocess.DEVNULL,
        )
        binary = target / "debug/vold"
    batches = measure(binary.resolve(), args.root.resolve(), args.timeout)
    print(
        json.dumps(
            {
                "environment": f"{os.uname().machine} {os.uname().release} headless sway pixman no-pipeline",
                "workload": "5 isolated batches of 100 status requests each behind a 320 ms partial, p95 ms",
                "metrics": {"p95": [sorted(group)[94] for group in batches]},
            },
            allow_nan=False,
        )
    )


if __name__ == "__main__":
    main()
