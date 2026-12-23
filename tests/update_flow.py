"""Install a signed stage from loopback using an isolated, QA-only old viewer."""

import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import http.server as http
import psutil
import win32event
import win32process
import flow


def sha(path):
    return hashlib.sha256(path.read_bytes()).digest()


def run(client, stage, mode):
    name = "PDUpdate" + str(os.getpid())
    desk = flow.U.CreateDesktopW(name, None, None, 0, 0x01FF, None)
    assert desk and flow.U.SetThreadDesktop(desk)
    import win32gui
    import win32ui

    flow.win32gui = win32gui
    flow.win32ui = win32ui
    root = Path(tempfile.mkdtemp(prefix="pd-upgrade-", dir=os.environ["TMPDIR"]))
    print("evidence", root, flush=True)
    install = root / "試験 install"
    install.mkdir()
    exe = install / "pinterestDigger.exe"
    shutil.copy2(client, exe)
    old = sha(exe)
    expected = sha(stage / exe.name)
    seen = []

    class Origin(http.BaseHTTPRequestHandler):
        def log_message(self, format, *args):
            pass

        def do_GET(self):
            seen.append(self.path)
            prefix = "/shimodatami/pinterestDigger/releases/download/v1.1.0/"
            if self.path == "/repos/shimodatami/pinterestDigger/releases/latest":
                data = json.dumps(
                    dict(tag_name="v1.1.0", draft=False, prerelease=False)
                ).encode()
            elif self.path in [
                prefix + n for n in ("update.json", "update.sig", "pinterestDigger.exe")
            ]:
                data = (stage / self.path.split("/")[-1]).read_bytes()
                if mode == "bad" and self.path.endswith("update.sig"):
                    data = bytes(64)
            else:
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

    server = http.ThreadingHTTPServer(("127.0.0.1", 0), Origin)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    si = win32process.STARTUPINFO()
    si.lpDesktop = name
    env = dict(os.environ, LOCALAPPDATA=str(root), PD_TEST_PORT=str(server.server_port))
    env.pop("PINTERESTDIGGER_WEB_FIXTURE", None)
    args = subprocess.list2cmdline([str(exe), "--demo", "--offline"])
    proc, _, pid, _ = win32process.CreateProcess(
        str(exe), args, None, None, False, 0, env, str(install), si
    )
    hwnd = None
    try:
        hwnd = flow.wait(lambda: flow.window(pid, "pinterestDigger"), "own app")
        # Window creation can precede the first demo paint under GPU load.
        flow.wait(lambda: flow.center(hwnd)[0] > 80, "demo frame")
        for _ in range(2):
            flow.key(hwnd, chr(113))
            time.sleep(0.8)
            if flow.center(hwnd)[0] < 75:
                break
        assert flow.center(hwnd)[0] < 75, "F2 panel did not open"

        def snap(label):
            im = flow.center(hwnd, True)
            im.save(root / (label + ".png"))
            return im.size

        w, h = snap("settings")
        scale = flow.U.GetDpiForWindow(hwnd) / 96

        def click(x, y):
            pos = round(w / 2 + x * scale) | (round(h / 2 + y * scale) << 16)
            for msg, btn in [(0x200, 0), (0x201, 1), (0x202, 0)]:
                assert flow.U.PostMessageW(hwnd, msg, btn, pos)
                time.sleep(0.08)
            time.sleep(0.35)

        click(162, 82)
        flow.wait(lambda: flow.center(hwnd) == (26, 26, 26), "update panel")
        snap("update")
        if mode == "inspect":
            return
        if mode == "public":
            click(-144, -66)
            time.sleep(4)
            snap("public")
            assert not seen and sha(exe) == old
            print("PASS production ignored injected loopback")
            return
        click(-144, -66)
        snap("checked")
        assert len(seen) == 1, seen
        click(0, -66)
        time.sleep(2)
        snap("prepared")
        assert sha(exe) == old and win32event.WaitForSingleObject(proc, 0) == 258
        if mode == "bad":
            assert (
                len(seen) == 4
                and seen[-1].endswith(".sig")
                and not list(install.glob(".pd-update-*"))
            )
            print("PASS invalid signature rejected before EXE request")
            return
        assert len(seen) == 5 and seen[-1].endswith(".exe"), seen
        (work,) = install.glob(".pd-update-*")
        assert sha(work / exe.name) == expected
        if mode == "changed":
            with (work / exe.name).open("ab") as out:
                out.write(b"x")
            click(144, -66)
            time.sleep(1)
            snap("changed")
            assert sha(exe) == old and win32event.WaitForSingleObject(proc, 0) == 258
            assert not (work / "apply.exe").exists()
            print("PASS modified stage rejected")
            return
        # A Windows reader without FILE_SHARE_DELETE can outlast viewer exit.
        lock = exe.open("rb") if mode == "locked" else None
        try:
            click(144, -66)
            assert win32event.WaitForSingleObject(proc, 20000) == 0, (
                "old process failed to close"
            )
            if lock:
                flow.wait(lambda: (work / "previous.exe").exists(), "backup", 10)
                time.sleep(1)
                assert sha(exe) == old
        finally:
            if lock:
                lock.close()
        hwnd = None

        def replacement():
            for p in psutil.process_iter(["exe"]):
                if p.pid != pid and p.info["exe"] == str(exe):
                    found = flow.window(p.pid, "pinterestDigger")
                    if found:
                        return found, p

        hwnd, child = flow.wait(replacement, "replacement window", 22)
        observed = sha(exe)
        print(
            "first launch",
            child.pid,
            "updated",
            observed == expected,
            "original",
            observed == old,
            "transaction",
            [f.name for f in work.glob("*")],
            flush=True,
        )
        if mode == "rollback":
            # Exercise an early exit from the new viewer, not a mocked rename.
            assert observed == expected
            assert flow.U.PostMessageW(hwnd, 0x10, 0, 0)
            child.wait(6)
            hwnd = None
            hwnd, restored = flow.wait(replacement, "restored old window", 20)
            assert restored.pid not in [pid, child.pid] and sha(exe) == old
            print("PASS rollback", pid, child.pid, restored.pid)
            return
        time.sleep(2)
        snap("new")
        assert sha(exe) == sha(stage / exe.name) and child.is_running()
        flow.wait(lambda: not work.exists(), "applied and healthy", 12)
        print(
            "PASS signed replacement, process identity, health and cleanup",
            pid,
            child.pid,
            seen,
        )
    finally:
        if hwnd:
            flow.U.PostMessageW(hwnd, 0x10, 0, 0)
        server.shutdown()
        server.server_close()
        assert win32event.WaitForSingleObject(proc, 8000) == 0
        time.sleep(0.6)
        if not any(p.info["exe"] == str(exe) for p in psutil.process_iter(["exe"])):
            shutil.rmtree(install)


if __name__ == "__main__":
    run(Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve(), sys.argv[3])
