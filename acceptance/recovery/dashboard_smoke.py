"""Exercise the real dashboard at several sizes, with no access to a user session."""
from pathlib import Path
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
SHELL = """
import QtQuick
import Quickshell

ShellRoot {
    FloatingWindow {
        id: win
        visible: true
        implicitWidth: 760
        implicitHeight: 520
        Loader {
            id: panel
            anchors.fill: parent
            sourceComponent: Component { VoldDashboardContent {} }
        }
        Timer {
            interval: 200
            running: true
            repeat: true
            property int step: 0
            onTriggered: {
                if (!panel.active) {
                    panel.active = true
                    return
                }
                if (panel.status !== Loader.Ready || !panel.item)
                    throw Error("failed to load dashboard")
                let i = step % 9
                if (step === 36) {
                    console.log("dashboard-smoke-complete")
                    Qt.quit()
                    return
                }
                win.implicitWidth = [760, 980, 1080, 1420][step % 4]
                win.implicitHeight = [520, 620, 680, 800][step % 4]
                panel.item.activeTab = panel.item.navItems[i].id
                if (step % 3 === 2)
                    panel.active = false
                step++
            }
        }
    }
}
"""


def exercise(scale):
    with tempfile.TemporaryDirectory(prefix="vold-panel-") as directory:
        home = Path(directory)
        ui = home / "ui"
        shutil.copytree(ROOT / "ui/VoldStatusBar", ui)
        entry = ui / "smoke.qml"
        entry.write_text(SHELL)
        # Deliberately fail queries, including ones in flight during teardown.
        cli = home / "voldctl"
        cli.write_text('#!/bin/sh\necho "$1" >> "$HOME/calls"\nsleep .3\nexit 1\n')
        cli.chmod(0o700)
        env = dict(HOME=directory, XDG_RUNTIME_DIR=directory,
                   XDG_CONFIG_HOME=directory, XDG_CACHE_HOME=directory,
                   QT_QPA_PLATFORM="offscreen", QT_QUICK_BACKEND="software",
                   QT_SCALE_FACTOR=scale, VOLD_REDUCED_MOTION="1",
                   PATH=directory + ":/usr/bin:/bin")
        run = subprocess.run(["qs", "--no-color", "-p", str(entry)],
                             cwd=home, env=env, text=True, timeout=30,
                             stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        calls = (home / "calls").read_text().splitlines()
        failures = [line for line in run.stdout.splitlines() if
                    any(s in line for s in ("Error:", "ERROR", "Binding loop",
                                            "Cannot assign", "Unable to assign"))]
        if run.returncode or "dashboard-smoke-complete" not in run.stdout or failures:
            raise RuntimeError(f"panel failed at {scale}x: {failures[:4]}")
        if not calls or "doctor" in calls:
            raise RuntimeError("missing refresh or unintended reset")
        print(f"Passed at {scale}x with 12 reopenings and 36 tab changes")


if __name__ == "__main__":
    for scale in ("1", "1.5"):
        exercise(scale)
