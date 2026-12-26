"""Exercise the real event loop against a private compositor and disposable Niri socket."""
import argparse
import json
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import threading
import time
from bench import compositor, status


def exercise(binary):
    with tempfile.TemporaryDirectory(prefix="vs-") as root:
        home = Path(root)
        (home/"config").write_text('[general]\nptt_device_match="vold-no-such-fixture"\n')
        path = home / "niri"
        with compositor(home) as (runtime, display), socket.socket(socket.AF_UNIX) as peer:
            peer.bind(str(path))
            peer.listen(8)
            peer.settimeout(0.1)
            stop = threading.Event()
            connected = threading.Event()
            sockets = []
            def serve():
                while not stop.is_set():
                    try:
                        client, _ = peer.accept()
                    except TimeoutError:
                        continue
                    client.settimeout(1)
                    with client.makefile("rb") as src:
                        request = json.loads(src.readline())
                    value = {"Workspaces": [], "Windows": [], "FocusedWindow": None,
                             "FocusedOutput": None, "Layers": [], "EventStream": "Handled"}[request]
                    client.sendall(json.dumps({"Ok": {request: value}}).encode() + b"\n")
                    if request == "EventStream":
                        sockets.append(client)
                        connected.set()
                    else:
                        client.close()

            server = threading.Thread(target=serve, daemon=True)
            server.start()
            daemon = subprocess.Popen([str(binary), "--no-pipeline", "--config", str(home/"config"),
                "--runtime-dir", str(home/"run"), "--data-dir", str(home/"data")],
                env={"HOME": root, "PATH": os.defpath, "NIRI_SOCKET": str(path),
                     "XDG_RUNTIME_DIR": str(runtime), "WAYLAND_DISPLAY": display},
                stderr=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
            try:
                assert connected.wait(4), "initial connection failed"
                for index in range(3):
                    status(home / "run/ctl.sock", 1)
                    connected.clear()
                    sockets[index].close()
                    assert connected.wait(4), "daemon never renewed a closed Niri stream"
                time.sleep(.3)
                assert len(sockets) == 4
                status(home / "run/ctl.sock", 1)
            finally:
                stop.set()
                daemon.terminate()
                try:
                    daemon.wait(3)
                except subprocess.TimeoutExpired:
                    daemon.kill()
                    daemon.wait()
                    raise
                server.join(1)
                for stream in sockets:
                    stream.close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("binary", type=Path)
    exercise(parser.parse_args().binary.resolve())
    print("Three desktop reconnects passed")
