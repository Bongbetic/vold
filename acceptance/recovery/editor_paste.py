"""Private Niri paste check. GTK and Xvfb are test tools only."""
from contextlib import ExitStack
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]


def editor(version):
    import gi
    gi.require_version("Gtk", version)
    from gi.repository import GLib, Gtk
    # A standalone Python GTK 4 window otherwise has an empty WM_CLASS.
    GLib.set_prgname("vold-paste-fixture")
    win = Gtk.Window(title="VoldPasteFixture")
    view = Gtk.TextView()
    if version == "3.0":
        win.add(view)
        win.show_all()
    else:
        win.set_child(view)
    win.present()
    view.grab_focus()
    buf = view.get_buffer()

    def changed(buffer):
        one = buffer.get_text(*buffer.get_bounds(), True) == "Paste check ✓"
        Path("result").write_text("ok" if one else "wrong")

    buf.connect("changed", changed)
    GLib.MainLoop().run()


def build(directory):
    output = subprocess.check_output(
        ["cargo", "build", "--offline", "--locked", "-p", "vold", "--lib",
         "--message-format=json"], cwd=ROOT, text=True)
    lib, = [Path(f) for obj in map(json.loads, output.splitlines())
            if obj.get("target", {}).get("name") == "vold"
            for f in obj.get("filenames", []) if f.endswith(".rlib")]
    driver = directory / "paste"
    subprocess.run(["rustc", "--edition=2021", str(Path(__file__).with_suffix(".rs")),
                    "--extern", f"vold={lib}", "-L", f"dependency={lib.parent / 'deps'}",
                    "-o", str(driver)], check=True)
    return driver


def wait_for(check):
    deadline = time.monotonic() + 8
    while time.monotonic() < deadline:
        if value := check():
            return value
        time.sleep(.05)
    raise RuntimeError("editor fixture did not start")


def exercise(driver, version, backend):
    with tempfile.TemporaryDirectory(prefix="vold-edit-") as name, ExitStack() as stack:
        home = Path(name)
        env = dict(HOME=name, XDG_RUNTIME_DIR=name, PATH="/usr/bin:/bin",
                   LIBGL_ALWAYS_SOFTWARE="true", GSK_RENDERER="cairo", GDK_BACKEND=backend,
                   __EGL_VENDOR_LIBRARY_FILENAMES="/usr/share/glvnd/egl_vendor.d/50_mesa.json")

        def launch(*args, **kwargs):
            proc = stack.enter_context(subprocess.Popen(
                args, env=env, cwd=home, stderr=subprocess.DEVNULL, **kwargs))
            stack.callback(proc.terminate)
            return proc

        xvfb = launch("Xvfb", "-displayfd", "1", "-screen", "0", "1024x768x24",
                      "-nolisten", "tcp", stdout=subprocess.PIPE)
        number = xvfb.stdout.readline().decode().strip()
        if not number.isdigit() or xvfb.poll() is not None:
            raise RuntimeError("private X server unavailable")
        env["DISPLAY"] = ":" + number
        log = home / "compositor"
        with log.open("w") as stream:
            cfg = home / "config.kdl"
            cfg.write_text("input { keyboard {}; }\n")
            proc = stack.enter_context(subprocess.Popen(
                ["niri", "-c", str(cfg)], env=env, cwd=home, stdout=stream, stderr=stream))
            stack.callback(proc.terminate)
        env["NIRI_SOCKET"] = str(wait_for(lambda: next(home.glob("niri.*.sock"), None)))
        env["WAYLAND_DISPLAY"] = wait_for(lambda: next(
            (p.name for p in home.glob("wayland-*") if p.is_socket()), None))
        if backend == "x11":
            match = wait_for(lambda: re.search(r"listening on X11 socket: (:[0-9]+)",
                                                log.read_text()))
            env["DISPLAY"] = match.group(1)
        else:
            env.pop("DISPLAY")
        launch(sys.executable, str(Path(__file__).resolve()), "--editor", version)
        wait_for(lambda: json.loads(subprocess.check_output(
            ["niri", "msg", "-j", "focused-window"], cwd=home, env=env, timeout=2)))
        time.sleep(.3)
        (home / "wtype").symlink_to("/usr/bin/wtype")
        if backend == "wayland":
            env["PATH"] = name  # No X11 helper can handle this paste.
        subprocess.run([str(driver)], cwd=home, env=env, timeout=5, check=True)
        result = home / "result"
        if not result.exists() or result.read_text() != "ok":
            raise RuntimeError(f"GTK {version} {backend} did not receive exactly one paste")
        print(f"GTK {version} {backend} passed", flush=True)


if __name__ == "__main__":
    if sys.argv[1:2] == ["--editor"]:
        editor(sys.argv[2])
    else:
        with tempfile.TemporaryDirectory(prefix="vold-paste-") as output:
            binary = build(Path(output))
            for backend in ("wayland", "x11"):
                for version in ("3.0", "4.0"):
                    exercise(binary, version, backend)
