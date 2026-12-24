"""End-to-end, isolated Win32 desktop, real GPUI/WebView2, loopback Eagle only."""

import ctypes as C
from ctypes import wintypes as W
import http.server as http
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time
import urllib.parse as url
from PIL import Image
import win32process
import win32event
import win32api

ROOT = Path(__file__).resolve().parents[1]
U = C.WinDLL("user32", use_last_error=True)
K = C.WinDLL("kernel32", use_last_error=True)
U.CreateDesktopW.restype = W.HANDLE
U.CreateDesktopW.argtypes = [W.LPCWSTR, W.LPCWSTR, W.LPVOID, W.DWORD, W.DWORD, W.LPVOID]
U.SetThreadDesktop.argtypes = [W.HANDLE]
U.GetThreadDesktop.restype = W.HANDLE
U.GetWindowThreadProcessId.argtypes = [W.HWND, C.POINTER(W.DWORD)]
U.PostMessageW.argtypes = [W.HWND, W.UINT, W.WPARAM, W.LPARAM]
U.GetWindowTextW.argtypes = [W.HWND, W.LPWSTR, C.c_int]
U.IsWindowVisible.argtypes = [W.HWND]
Enum = C.WINFUNCTYPE(W.BOOL, W.HWND, W.LPARAM)
U.SetProcessDPIAware()
PIN = "https://www.pinterest.com/pin/"
RED, BLUE, GREEN = (205, 43, 40), (32, 80, 220), (32, 166, 71)


def wait(fn, label, timeout=12):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        v = fn()
        if v:
            return v
        time.sleep(0.045)
    raise AssertionError("timeout: " + label)


def window(pid, title):
    found = []

    @Enum
    def inspect(hwnd, _):
        owner = W.DWORD()
        U.GetWindowThreadProcessId(hwnd, C.byref(owner))
        if owner.value == pid and U.IsWindowVisible(hwnd):
            text = C.create_unicode_buffer(128)
            U.GetWindowTextW(hwnd, text, len(text))
            if text.value.startswith(title):
                found.append(hwnd)
        return True

    U.EnumWindows(inspect, 0)
    return next(iter(found), None)


def key(hwnd, ch):
    vk = ord(ch)
    scan = U.MapVirtualKeyW(vk, 0)
    assert U.PostMessageW(hwnd, 0x100, vk, (scan << 16) | 1)
    assert U.PostMessageW(hwnd, 0x101, vk, (scan << 16) | 1 | (3 << 30))


def center(hwnd, screenshot=None):
    _, _, w, h = win32gui.GetClientRect(hwnd)
    dc = win32gui.GetDC(hwnd)
    src = win32ui.CreateDCFromHandle(dc)
    mem = src.CreateCompatibleDC()
    bmp = win32ui.CreateBitmap()
    bmp.CreateCompatibleBitmap(src, w, h)
    old = mem.SelectObject(bmp)
    try:
        assert U.PrintWindow(W.HWND(hwnd), W.HDC(mem.GetSafeHdc()), 3)
        if screenshot is True:
            return Image.frombytes(
                "RGB", (w, h), bmp.GetBitmapBits(True), "raw", "BGRX", 0, 1
            )
        if screenshot:
            raw = bmp.GetBitmapBits(True)
            Image.frombytes("RGB", (w, h), raw, "raw", "BGRX", 0, 1).crop(
                (w // 2 - 210, 0, w // 2 + 210, min(300, h))
            ).save(screenshot)
        v = win32gui.GetPixel(mem.GetSafeHdc(), w // 2, h // 2)
        return (v & 255, (v >> 8) & 255, (v >> 16) & 255)
    finally:
        mem.SelectObject(old)
        mem.DeleteDC()
        win32gui.DeleteObject(bmp.GetHandle())
        win32gui.ReleaseDC(hwnd, dc)


def cached_fixture(root, pin, data):
    def key(data):
        h = 0xCBF29CE484222325
        for b in data:
            h = ((h ^ b) * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
        return f"{h:016x}"

    base = root / "pinterestDigger"
    for sub in ("cache-hd", "cache-sources"):
        (base / sub).mkdir(parents=True, exist_ok=True)
    stem = key((PIN + str(pin) + "/").encode()) + "-" + key(data)
    (base / "cache-hd" / (stem + ".png")).write_bytes(data)
    (base / "cache-sources" / (stem + ".pin")).write_text(str(pin))
    return int(stem.split("-")[1], 16)


def run(exe, root, scenario):
    manual = scenario.startswith("jump-") or scenario == "avoid-live"
    switch = scenario.startswith("balanced-")
    colors = {"210": (232, 170, 26), "220": (175, 55, 190), "230": (29, 185, 192)}
    if switch or manual or scenario in ("slow-feed", "roam-lanes", "warm"):
        for pin, color in colors.items():
            Image.new("RGB", (1440, 960), color).save(root / (pin + ".png"))
    library = root / "flow.library"
    seed = library / "images" / "START.info" / "seed.png"
    seed.parent.mkdir(
        parents=True,
        exist_ok=scenario
        in (
            "warm",
            "next-cache",
            "cache-age",
            "history",
            "history-eagle",
            "avoid-restart",
            "avoid-seed",
            "avoid-queued",
        ),
    )
    start = Image.new("RGB", (1100, 700), RED)
    if scenario in ("avoid-cache", "avoid-queued"):
        # Use a sailboat rather than a solid color: solid red and blue are
        # near neighbors to CLIP. Keep the center red for the frame probe.
        from PIL import ImageDraw

        start = Image.new("RGB", (1100, 700), (65, 140, 210))
        d = ImageDraw.Draw(start)
        d.ellipse((580, 70, 700, 190), fill="gold")
        d.polygon(
            [
                (0, 520),
                (355, 105),
                (550, 395),
                (695, 280),
                (1100, 510),
                (1100, 700),
                (0, 700),
            ],
            fill=(39, 83, 64),
        )
        d.polygon([(255, 222), (355, 105), (430, 216), (365, 189)], fill="white")
        d.rectangle((0, 500, 1100, 700), fill=(63, 154, 178))
        d.polygon([(400, 475), (550, 225), (550, 475)], fill="white")
        d.polygon([(560, 255), (680, 475), (560, 475)], fill="orange")
        d.polygon([(362, 490), (715, 490), (655, 550), (430, 550)], fill="brown")
        start.paste(RED, (520, 320, 580, 380))
    start.save(seed)
    for i, color in [("200", BLUE), ("300", GREEN)]:
        dims = (650, 420) if scenario == "small-off" else (1440, 960)
        Image.new("RGB", dims, color).save(root / (i + ".png"))
    Image.new("RGB", (236, 157), (255, 160, 0)).save(root / "thumb.png")
    Image.new("RGB", (1280, 410), (200, 0, 200)).save(root / "tiny.png")
    rows = [
        dict(
            id="START",
            name="start",
            url=PIN + "100/",
            ext="png",
            width=1100,
            height=700,
        )
    ]
    if (
        switch
        or manual
        or scenario
        in (
            "roam",
            "roam-lanes",
            "shuffle-repeat",
            "history-eagle",
            "history-first",
            "shuffle-group",
            "balanced",
            "rescue",
            "bound",
            "stop-branch",
            "sibling",
        )
    ):
        second = library / "images" / "SECOND.info" / "second.png"
        second.parent.mkdir(parents=True, exist_ok=scenario == "history-eagle")
        Image.new("RGB", (1100, 700), RED).save(second)
        rows.append(
            dict(
                id="SECOND",
                name="second",
                url=PIN + "400/",
                ext="png",
                width=1100,
                height=700,
            )
        )
    if scenario in (
        "bound",
        "balanced-rescue",
        "balanced-denied",
        "shuffle-group",
        "history-eagle",
        "history-first",
    ):
        for index in (
            (5, 6)
            if scenario in ("bound", "shuffle-group", "history-eagle", "history-first")
            else (5,)
        ):
            item = f"EXTRA{index}"
            path = library / "images" / (item + ".info") / "extra.png"
            path.parent.mkdir(parents=True, exist_ok=scenario == "history-eagle")
            Image.new("RGB", (1100, 700), RED).save(path)
            rows.append(
                dict(
                    id=item,
                    name="extra",
                    url=PIN + str(index * 100) + "/",
                    ext="png",
                    width=1100,
                    height=700,
                )
            )
    if scenario == "known-pin":
        rows.append(
            dict(
                id="EXISTING",
                name="existing",
                url="https://jp.pinterest.com/pin/test--200/",
                ext="png",
                width=320,
                height=240,
            )
        )
    if scenario == "shuffle-group":
        for i, row in enumerate(rows):
            row["folders"] = ["cars" if i < 2 else "trees"]
    if scenario in ("avoid-first", "avoid-restart"):
        rows[0]["tags"] = ["photograph", "beach", "swimsuit", "bikini"]
    if scenario == "avoid-restart":
        rows.append(
            dict(
                rows[0],
                id="SECOND",
                name="second",
                url=PIN + "400/",
                tags=["photograph", "architecture"],
            )
        )
        second = library / "images" / "SECOND.info" / "second.png"
        second.parent.mkdir(parents=True)
        Image.new("RGB", (1100, 700), RED).save(second)
    saved, posts, reads, pages = {}, [], [], []
    feeds = []
    login_seen = []

    class Handler(http.BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def send(self, b, kind="text/html", status=200):
            self.send_response(status)
            self.send_header("Content-Type", kind)
            self.send_header("Content-Length", str(len(b)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(b)

        def respond(self, data):
            self.send(
                json.dumps(dict(status="success", data=data)).encode(),
                "application/json",
            )

        def do_GET(self):
            uri = url.urlsplit(self.path)
            p = uri.path
            if p == "/":
                feeds.append(time.monotonic())
                if scenario in ("feed-limited", "avoid-seed"):
                    self.send(b"limited", status=429)
                    return
                if scenario == "slow-feed":
                    time.sleep(9)
                choice = {
                    "no-seeds": "200",
                    "avoid-first": "300",
                    "empty": "200" if len(feeds) == 2 else None,
                    "rescue": "200",
                    "balanced-rescue": "300",
                    "slow-feed": "210",
                    "feed-roam": "200",
                    "feed-balanced": "200",
                }.get(scenario)
                if not choice:
                    self.send(b"no recommendations")
                    return
                cards = "".join(
                    f'<article><a href="{PIN}{n}/"><img src="/img/thumb.png" alt="item {n}"></a></article>'
                    for n in ([pages[0]] if pages else []) + [choice, choice]
                )
                self.send(f"<main>{cards}</main>".encode())
            elif p == "/api/item/list":
                if scenario in ("save-eagle4", "save-descending"):
                    query = url.parse_qs(uri.query)
                    newest_first = query["orderBy"][0] == (
                        "CREATEDATE" if scenario == "save-eagle4" else "-CREATEDATE"
                    )
                    items = rows + [
                        dict(id=f"OLDER{i}", name="older") for i in range(180)
                    ]
                    items.extend(saved.values())
                    if newest_first:
                        items.reverse()
                    offset = int(query["offset"][0])
                    self.respond(items[offset : offset + int(query["limit"][0])])
                    return
                self.respond(
                    [] if scenario == "no-seeds" else list(saved.values()) + rows
                )
            elif p == "/api/library/info":
                self.respond({"library": {"path": str(library)}})
            elif p == "/api/item/info":
                id = url.parse_qs(uri.query)["id"][0]
                reads.append(id)
                self.respond(
                    saved[id]
                    if id in saved
                    else next(row for row in rows if row["id"] == id)
                )
            elif p == "/pending":
                time.sleep(2)
                self.close_connection = True
            elif p.startswith("/pin/"):
                id = p.split("/")[2]
                pages.append(id)
                if scenario == "avoid-first" and id == "100":
                    self.send(b"no related")
                    return
                if scenario in (
                    "history",
                    "history-start",
                    "upgrade",
                    "avoid-tier",
                    "avoid-subject",
                    "avoid-spacing",
                    "avoid-reserve",
                ):
                    self.send(b"denied", status=403)
                    return
                if scenario in ("jump-late", "jump-limit") and id == "210":
                    time.sleep(4)
                    if scenario == "jump-limit":
                        self.send(b"limited", status=429)
                        return
                if (
                    scenario == "jump-reserved"
                    and id in ("100", "400")
                    and id != pages[0]
                ):
                    time.sleep(3)
                if (
                    scenario in ("next-cache", "next-wait", "shuffle-repeat")
                    and len(pages) == 1
                ):
                    time.sleep(
                        {"next-cache": 7, "next-wait": 2, "shuffle-repeat": 6}[scenario]
                    )
                if (
                    scenario in ("shuffle-group", "history-eagle", "history-first")
                    and len(pages) == 1
                ):
                    time.sleep(6)
                if scenario.startswith("cache-") and id == "100":
                    time.sleep(6)
                if scenario == "history-live" and id == "100":
                    time.sleep(3)
                if scenario == "warm" and id == "100":
                    time.sleep(7)
                if (
                    scenario == "recover-network"
                    and id == "200"
                    and pages.count(id) <= 2
                ):
                    self.send(b"gateway", status=502)
                    return
                if switch and len(pages) == 6:
                    if scenario == "balanced-rescue":
                        self.send(b"gone", status=404)
                        return
                    if scenario == "balanced-denied":
                        self.send(b"denied", status=403)
                        return
                if scenario == "bound":
                    self.send(b"gone", status=404)
                    return
                if (
                    scenario in ("rescue", "feed-balanced", "feed-roam", "feed-limited")
                    and len(pages) == 1
                ):
                    self.send(b"gone", status=404)
                    return
                if scenario == "stop-branch" and id == "300":
                    self.send(b"denied", status=403)
                    return
                if len(pages) == 2 and scenario == "replaced":
                    self.send(
                        b'<img src="/pending"><script>setTimeout(()=>location.replace("/pin/200/?final=1"),150)</script>'
                    )
                    return
                if len(pages) == 3 and scenario == "second-error":
                    self.send(b"unavailable", status=503)
                    return
                if id == "200" and (
                    scenario == "outage"
                    or (scenario == "transient" and pages.count(id) == 1)
                ):
                    self.send(b"gateway", status=502)
                    return
                if len(pages) == 1 and scenario in (
                    "slug",
                    "settle",
                    "wrong-pin",
                    "home",
                ):
                    location = {
                        "slug": "/pin/mountain--100/",
                        "settle": "/",
                        "wrong-pin": "/pin/999/",
                        "home": "/",
                    }[scenario]
                    restore = (
                        "setTimeout(()=>history.replaceState(null,'','/pin/100/'),700)"
                        if scenario == "settle"
                        else ""
                    )
                    card = '<article><a href="https://jp.pinterest.com/pin/sky--200/"><img src="/img/thumb.png" alt="item 200"></a></article>'
                    self.send(
                        f"<body><script>history.replaceState(null,'','{location}');{restore}</script>{card}</body>".encode()
                    )
                    return
                if len(pages) == 1 and scenario == "modal":
                    self.send(
                        b'<div role="dialog" data-test-id="login-modal-redesign">Please sign in</div>'
                    )
                    return
                if (len(pages) == 1 and scenario == "login") or (
                    len(pages) == 3 and scenario == "ahead-login"
                ):
                    self.send_response(302)
                    self.send_header("Location", "/login/")
                    self.end_headers()
                    return
                if len(pages) == 1 and scenario in ("denied", "limited", "network"):
                    self.send(
                        b"refused",
                        status={"denied": 403, "limited": 429, "network": 503}[
                            scenario
                        ],
                    )
                    return
                if len(pages) == 1 and scenario == "empty":
                    self.send(b"No cards")
                    return
                nxt = {"100": "200", "400": "200", "200": "300"}.get(id)
                if manual:
                    if id in ("100", "400"):
                        nxt = "200" if id == pages[0] else "300"
                    elif id == "200":
                        nxt = "210"
                    elif id == "300":
                        nxt = "220"
                    elif id in ("210", "220") and scenario == "jump-click":
                        nxt = "230"
                    else:
                        nxt = id
                if scenario == "roam-lanes":
                    nxt = (
                        ("200" if id == pages[0] else "300")
                        if id in ("100", "400")
                        else {"200": "210", "300": "220", "210": "230"}.get(id)
                    )
                if scenario == "roam" and id in ("100", "400") and id != pages[0]:
                    nxt = "300"
                if scenario == "warm" and id in ("300", "210"):
                    nxt = "210" if id == "300" else "220"
                if scenario == "slow-feed" and id in ("300", "210"):
                    nxt = "200"
                if switch:
                    if id in ("100", "400", "500"):
                        nxt = "200" if id == pages[0] else "300"
                    else:
                        nxt = {
                            "200": "210",
                            "210": "220",
                            "220": "230",
                            "230": "200",
                            "300": "210",
                        }.get(id)

                def link(n):
                    return f'<article><a href="{PIN}{n}/"><img src="/img/thumb.png" alt="item {n}"></a></article>'

                cards = link(nxt) if nxt else ""
                if scenario in ("sibling", "stop-branch"):
                    if id in ("100", "400"):
                        cards = link("200") + link("300") + link("300")
                    elif id == "200":
                        cards = link(pages[0])
                    else:
                        cards = link("200")
                if scenario == "lazy" and id == "100":
                    cards = f'<div data-test-id="relatedPins"><a href="{PIN}200/" aria-label="item 200"></a></div>'
                if scenario == "ahead" and id == "300":
                    cards = link("500")
                if scenario == "small-skip" and id == "100":
                    cards = link("150") + cards
                if scenario == "small-only" and id == "100":
                    cards = link("150")
                if scenario == "small-bridge":
                    if id == "100":
                        cards = link("150")
                    elif id == "150":
                        cards = link("100") + link("151")
                    elif id == "151":
                        cards = link("150") + link("200")
                if scenario == "more-small":
                    if id == "100":
                        cards = link("150") + link("151") + link("152") + cards
                    elif id in ("150", "151", "152"):
                        cards = link("100")
                if scenario == "image-limited" and id == "100":
                    cards = link("200") + link("300")
                main = ""
                if (
                    switch or manual or scenario in ("slow-feed", "roam-lanes", "warm")
                ) and id in colors:
                    main = f'<img data-test-id="pin-closeup-image" src="/img/{id}.png">'
                if id in ("150", "151", "152", "200", "300"):
                    photo = "tiny" if id.startswith("15") else id
                    img = f'<img src="/img/{photo}.png">'
                    if scenario == "responsive" and id == "200":
                        img = '<img sizes="236px" src="/img/thumb.png" srcset="/img/thumb.png 236w, /img/200.png 1440w">'
                    main = f'<div data-test-id="CloseupMainPin"><img src="/img/thumb.png"><div data-test-id="pin-closeup-image">{img}</div></div>'
                    if scenario == "closeup":
                        main = f'<div data-test-id="relatedPins"><div data-test-id="closeup-visual-container"><div data-test-id="closeup-image"><img src="/img/thumb.png"><div data-test-id="closeup-image-main">{img}</div></div></div></div>'
                    if scenario == "busy" and id == "200":
                        thumbs = "".join(
                            f'<img src="/img/thumb.png?n={i}">' for i in range(52)
                        )
                        main = (
                            thumbs
                            + '<div data-test-id="pin-closeup-image"><img src="/img/thumb.png" sizes="236px" srcset="/img/thumb.png 236w, /img/200.png 1440w"></div>'
                        )
                self.send(
                    f"<body>{main}<div id='cards'></div><script>setTimeout(()=>document.querySelector('#cards').innerHTML={json.dumps(cards)},300)</script></body>".encode()
                )
            elif p == "/login/":
                login_seen.append(p)
                self.send(
                    b'<body style="background:#315eea">Fixture: close window</body>'
                )
            elif p in (
                "/img/210.png",
                "/img/220.png",
                "/img/230.png",
                "/img/200.png",
                "/img/300.png",
                "/img/thumb.png",
                "/img/tiny.png",
            ):
                print("image requested", p, flush=True)
                if scenario == "image-limited" and p == "/img/200.png":
                    self.send(b"rate limited", status=429)
                    return
                self.send((root / Path(p).name).read_bytes(), "image/png")
            else:
                self.send(b"", status=404)

        def do_POST(self):
            data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            posts.append((self.path, data))
            path = Path(data["path"])
            assert path.is_relative_to(root)
            saved["SAVED"] = dict(
                id="SAVED",
                name=data["name"],
                url=data["website"],
                ext="png",
                size=path.stat().st_size,
            )
            self.respond({})

    server = http.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    port = str(server.server_port)
    prefs = root / "settings.json"
    prefs.write_text('{"seconds":3,"direction":"Deep"}')
    if scenario.startswith("avoid-"):
        prefs.write_text('{"seconds":15,"direction":"Deep"}')
    if scenario in ("roam", "balanced"):
        prefs.write_text(json.dumps(dict(seconds=3, direction=scenario.title())))
    if switch:
        prefs.write_text(json.dumps(dict(seconds=3, direction="Balanced")))
    if scenario in ("feed-roam", "feed-balanced"):
        prefs.write_text(
            json.dumps(dict(seconds=3, direction=scenario.split("-")[1].title()))
        )
    if manual:
        direction = "Roam" if scenario in ("jump-ready", "jump-reserved") else "Deep"
        prefs.write_text(json.dumps(dict(seconds=15, direction=direction)))
    if scenario in ("next-cache", "next-wait", "shuffle-repeat", "next-hover"):
        prefs.write_text(json.dumps(dict(seconds=15, direction="Deep")))
    if scenario == "ahead":
        prefs.write_text(json.dumps(dict(seconds=6, direction="Deep")))
    if scenario == "small-off":
        prefs.write_text(
            json.dumps(dict(seconds=3, direction="Deep", skip_small=False))
        )
    if scenario == "roam-lanes":
        prefs.write_text(json.dumps(dict(seconds=15, direction="Roam")))
    if scenario in ("avoid-seed", "avoid-queued"):
        profile = root / "pinterestDigger"
        log = profile / "avoid.json"
        if scenario == "avoid-seed":
            sample = json.loads(log.read_bytes())["clip_v1"]["100"]
        else:
            sample = json.loads(log.read_bytes())["clip_v1"]["8310"]
        entries = [dict(pin=str(i), image=None, root=None) for i in range(901, 904)]
        log.write_text(
            json.dumps(
                dict(
                    entries=entries,
                    clip_v1={row["pin"]: sample for row in entries},
                    paused_directions=["901"] if scenario == "avoid-queued" else [],
                )
            )
        )
        (profile / "view-history.jsonl").write_bytes(b"")
    if scenario in ("avoid-tier", "avoid-reserve", "avoid-subject", "avoid-spacing"):
        import struct

        profile = root / "pinterestDigger"
        samples = {str(i): [10000] + [0] * 511 for i in range(901, 904)}
        entries = [dict(pin=p, image=None, root=None) for p in samples]
        # Blue is new, green has already played. Only the visual vote separates
        # a strong block from a reserve; neither pin was explicitly avoided.
        blue = [8000, 6000]
        if scenario in ("avoid-subject", "avoid-spacing"):
            # Distinct appearance groups vote for cars. The held-out racing
            # vector shares a subject but not their image neighborhoods.
            anchors = json.loads((ROOT / "assets" / "subjects.json").read_bytes())

            def example(index, axis):
                vector = [round(x * 0.55) for x in anchors[index][3]]
                vector[axis] += 8350
                return vector

            blue = example(3, 70)
            if scenario == "avoid-subject":
                samples = {str(901 + i): example(i % 2, 50 + i % 2) for i in range(6)}
                entries = [dict(pin=p, image=None, root=None) for p in samples]
        pool = [(200, blue), (300, [0, 10000])]
        if scenario == "avoid-spacing":
            Image.new("RGB", (1444, 960), BLUE).save(root / "201.png")
            pool.insert(1, (201, example(4, 71)))
        for pin, vector in pool:
            digest = cached_fixture(root, pin, (root / f"{pin}.png").read_bytes())
            meta = next((profile / "cache-sources").glob(f"*-{digest:016x}.pin"))
            meta.with_suffix(".clip1").write_bytes(
                struct.pack("<512h", *vector, *([0] * (512 - len(vector))))
            )
        if scenario == "avoid-reserve":
            entries.pop()
            samples.pop("903")
        (profile / "avoid.json").write_text(
            json.dumps(dict(entries=entries, clip_v1=samples))
        )
        (profile / "view-history.jsonl").write_text(
            json.dumps(["300", digest, False]) + "\n"
        )
    if scenario == "avoid-cache":
        import io

        entries = []
        for idx in range(6):
            data = io.BytesIO()
            image = Image.new("RGB", (1050, 720), BLUE)
            image.putpixel((0, 0), (idx, 0, 0))
            image.save(data, format="PNG")
            pin = str(8310 + idx)
            digest = cached_fixture(root, pin, data.getvalue())
            if idx < 3:
                entries.append(dict(pin=pin, image=digest, root=None))
        (root / "pinterestDigger" / "avoid.json").write_text(
            json.dumps(dict(entries=entries))
        )
    if scenario.startswith("cache-"):
        base = root / "pinterestDigger"
        hd = base / "cache-hd"
        hd.mkdir(parents=True, exist_ok=True)
        unrelated = hd / "leave-me.png"
        unrelated.write_bytes((root / "thumb.png").read_bytes())
        old_time = time.time() - 10 * 86400
        os.utime(unrelated, (old_time, old_time))
        if scenario == "cache-age":
            stale, fresh = sorted(hd.glob("????????????????-????????????????.png"))
            sidecar = base / "cache-sources" / (stale.stem + ".pin")
            assert sidecar.exists()
            os.utime(stale, (old_time, old_time))
            prefs.write_text(json.dumps(dict(seconds=15, cache_days=7)))
        if scenario == "cache-size":
            # Sparse fixture: exercise capacity with no real cache or library writes.
            for i in range(9):
                path = hd / f"{i:016x}-{i:016x}.jpg"
                with path.open("wb") as out:
                    out.truncate(16_000_000)
                os.utime(path, (old_time + i, old_time + i))
                if i == 0:
                    stale = path
            fresh = path
            prefs.write_text(json.dumps(dict(seconds=15, cache_mib=128)))
    if scenario == "history-live":
        prefs.write_text(json.dumps(dict(seconds=15, direction="Deep")))
        cached_fixture(root, 200, (root / "200.png").read_bytes())
        import io

        data = io.BytesIO()
        Image.new("RGB", (1040, 550), colors["210"]).save(data, "PNG")
        cached_fixture(root, 7100, data.getvalue())
    if scenario in ("history-start", "history"):
        palette = [
            (35 + i % 4 * 52, 50 + i // 4 % 3 * 63, 45 + i // 12 * 76)
            for i in range(36)
        ]
        if scenario == "history-start":
            import io

            for i, color in enumerate(palette):
                data = io.BytesIO()
                Image.new("RGB", (1040, 550), color).save(data, "PNG")
                cached_fixture(root, 7000 + i, data.getvalue())
                if i < 12:
                    cached_fixture(root, 9000 + i, data.getvalue())
        prefs.write_text(
            json.dumps(
                dict(seconds=3 if scenario == "history-start" else 15, direction="Deep")
            )
        )
    env = dict(os.environ, LOCALAPPDATA=str(root), PINTERESTDIGGER_WEB_FIXTURE=port)
    si = win32process.STARTUPINFO()
    si.lpDesktop = name
    args = subprocess.list2cmdline(
        [str(exe), "--test-eagle-port", port, "--test-settings", str(prefs)]
    )
    if scenario in ("upgrade", "fresh"):
        # Don't override settings: exercise the actual profile selector, including
        # a pre-v13 installation alongside v13. No real WebView data is used.
        old = root / "pinterestDigger-isolated"
        normal = root / "pinterestDigger"
        profile = old if scenario == "upgrade" else normal
        if scenario == "upgrade":
            normal.mkdir()
            (normal / "settings.json").write_text('{"seconds":15}')
            (normal / "browser").mkdir()
            cached_fixture(root, 7311, (root / "200.png").read_bytes())
            old.mkdir()
            for folder in ("cache-hd", "cache-sources"):
                (normal / folder).rename(old / folder)
            (old / "settings.json").write_text('{"seconds":3}')
            (old / "view-history.jsonl").write_bytes(b'["7310",null,false]\n')
        args = subprocess.list2cmdline([str(exe), "--test-eagle-port", port])
    if scenario == "public-login":
        # Opt-in smoke only: new profile, demo mode (no Eagle), no submitted information.
        env.pop("PINTERESTDIGGER_WEB_FIXTURE")
        args = subprocess.list2cmdline(
            [str(exe), "--demo", "--test-settings", str(prefs)]
        )
    proc, thread, pid, tid = win32process.CreateProcess(
        str(exe), args, None, None, False, 0, env, str(root), si
    )
    hwnd = None
    try:
        hwnd = wait(lambda: window(pid, "pinterestDigger"), "own window")
        assert win32gui.GetWindowText(hwnd) == "pinterestDigger", "wrong release title"
        assert Path(win32process.GetModuleFileNameEx(proc, 0)).samefile(exe)
        if scenario == "public-login":
            time.sleep(1)
            key(hwnd, "L")
            pane = wait(lambda: window(pid, "Pinterest "), "public login pane", 10)
            try:
                time.sleep(7)
                target = ROOT / "out" / "login-smoke.png"
                center(pane, target)
                print("Public pane capture (inspect before accepting):", target)
            finally:
                U.PostMessageW(pane, 0x10, 0, 0)
            return
        samples = []

        def matches(goal):
            rgb = center(hwnd)
            samples.append(rgb)
            return all(abs(a - b) < 10 for a, b in zip(goal, rgb))

        if scenario == "no-seeds":
            wait(lambda: matches(BLUE), "home without Eagle seeds")
            wait(lambda: matches(GREEN), "related pin after home")
            assert (
                pages == ["200", "300"] and len(feeds) == 1 and not reads and not posts
            )
            print("PASS no-seeds", pages)
            return
        wait(lambda: reads, "Eagle seed")
        if scenario == "avoid-seed":
            wait(lambda: feeds or pages, "filtered Eagle handoff")
            time.sleep(0.5)
            assert not pages and len(feeds) == 1 and not posts, (pages, feeds)
            assert not (profile / "view-history.jsonl").read_bytes()
            print("PASS", scenario)
            return
        wait(lambda: matches(RED), "red Eagle frame")
        print("seed rendered", samples[-1], flush=True)
        wait(lambda: pages, "normal Eagle launch navigates to seed")
        if scenario.startswith("avoid-"):
            log = root / "pinterestDigger" / "avoid.json"

            def open_subjects():
                key(hwnd, chr(113))
                time.sleep(0.4)
                w, h = center(hwnd, True).size
                scale = U.GetDpiForWindow(hwnd) / 96

                def click(x, y):
                    pos = round(w / 2 + x * scale) | (round(h / 2 + y * scale) << 16)
                    assert U.PostMessageW(hwnd, 0x200, 0, pos)
                    time.sleep(0.15)
                    assert U.PostMessageW(hwnd, 0x201, 1, pos)
                    assert U.PostMessageW(hwnd, 0x202, 0, pos)
                    time.sleep(0.35)

                click(-122, -172)
                print("Avoid panel", root, flush=True)
                center(hwnd, True).save(root / "avoid-panel.png")
                return click

            def excluded():
                return (
                    [r["pin"] for r in json.loads(log.read_bytes())["entries"]]
                    if log.exists()
                    else []
                )

            if scenario in (
                "avoid-tier",
                "avoid-reserve",
                "avoid-subject",
                "avoid-spacing",
            ):
                time.sleep(1.2)
                key(hwnd, chr(39))
                wait(lambda: not matches(RED), "cache transition")
                time.sleep(0.65)
                if scenario == "avoid-spacing":
                    assert matches(BLUE)
                    key(hwnd, chr(39))
                    time.sleep(1.1)
                    assert matches(GREEN), "same subject beat an available alternative"
                    key(hwnd, chr(39))
                    wait(lambda: matches(BLUE), "return to car after alternate subject")
                    assert not posts
                    print("PASS", scenario)
                    return
                assert matches(GREEN), (
                    "suppressed unread beat clean replay",
                    samples[-1],
                )
                key(hwnd, chr(39))
                time.sleep(1.0)
                if scenario == "avoid-reserve":
                    assert matches(BLUE), "reserve unavailable when only option left"
                else:
                    assert matches(GREEN), "strong match escaped via fallback"
                if scenario == "avoid-subject":
                    click = open_subjects()
                    click(228, -70)
                    assert json.loads(log.read_bytes())["paused_directions"] == [
                        "subject:auto"
                    ]
                    key(hwnd, chr(113))
                    time.sleep(0.6)
                    key(hwnd, chr(39))
                    wait(
                        lambda: matches(BLUE), "disabled subject restores held-out car"
                    )
                assert pages == ["100"] and not posts
                print("PASS", scenario)
                return
            if scenario == "avoid-cache":
                wait(
                    lambda: len(json.loads(log.read_bytes()).get("clip_v1", {})) == 3,
                    "indexed past Avoid samples",
                    8,
                )
                source = log.parent / "cache-sources"
                wait(
                    lambda: len(list(source.glob("*.clip1"))) >= 6,
                    "indexed prior files",
                    8,
                )
                assert all(
                    p.with_suffix(".clip1").stat().st_size == 1024
                    for p in source.glob("*.pin")
                    if p.read_text().startswith("831")
                )
                assert excluded() == ["8310", "8311", "8312"] and not posts
                print("PASS", scenario)
                return
            if scenario == "avoid-first":
                key(hwnd, "A")
                wait(
                    lambda: excluded() == ["100"],
                    "Avoid recorded for displayed seed",
                    3,
                )
                wait(lambda: matches(GREEN), "recommendation after leaving only seed")
                assert not posts and reads == ["START"] and len(feeds) == 1
                return
            if scenario in ("avoid-restart", "avoid-queued"):
                if scenario == "avoid-restart":
                    assert (
                        reads == ["SECOND"]
                        and pages[0] == "400"
                        and excluded() == ["100"]
                    )
                    key(hwnd, "E")
                    time.sleep(0.6)
                    assert reads == ["SECOND"] and not posts
                else:
                    wait(lambda: "200" in pages, "live blue pin fetched")
                    time.sleep(1.2)
                # Let the new WebView finish mounting and the first live image
                # reach the visual index before driving the settings panel.
                source = log.parent / "cache-sources"
                wait(
                    lambda: any(
                        p.read_text() == "200" and p.with_suffix(".clip1").exists()
                        for p in source.glob("*.pin")
                    ),
                    "first indexed image after restart",
                )
                click = open_subjects()
                if scenario == "avoid-queued":
                    click(228, -70)
                    assert not json.loads(log.read_bytes()).get("paused_directions")
                    center(hwnd, True).save(root / "active-filter.png")
                    key(hwnd, chr(113))
                    time.sleep(0.6)
                    key(hwnd, chr(39))
                    time.sleep(1.5)
                    frames = [
                        json.loads(line)[0]
                        for line in (profile / "view-history.jsonl")
                        .read_bytes()
                        .splitlines()
                    ]
                    assert "200" not in frames and not matches(BLUE) and not posts, (
                        frames
                    )
                    print("PASS", scenario)
                    return
                assert len(json.loads(log.read_bytes())["clip_v1"]["100"]) == 512
                click(228, -70)
                paused = json.loads(log.read_bytes())
                assert paused["paused_directions"] == ["100"] and excluded() == ["100"]
                click(0, -145)
                click(228, -70)
                paused = json.loads(log.read_bytes())
                assert len(paused["exempt_tags"]) == 1 and paused[
                    "paused_directions"
                ] == ["100"]
                click(228, -70)
                assert not json.loads(log.read_bytes()).get("exempt_tags")
                click(-176, -145)
                click(228, -70)
                assert not json.loads(log.read_bytes()).get(
                    "paused_directions"
                ) and excluded() == ["100"]
                click(176, -145)
                center(hwnd, True).save(root / "avoid-individual.png")
                click(228, -70)
                wait(lambda: not excluded(), "restore from history", 2)
                assert not json.loads(log.read_bytes()).get("clip_v1")
                assert not posts
                print("PASS", scenario)
                return
            wait(
                lambda: len(list((root / "pinterestDigger" / "cache-hd").glob("*.png")))
                >= 2,
                "ready prefetch",
            )
            key(hwnd, chr(39))
            wait(lambda: matches(BLUE), "first related")
            time.sleep(0.55)
            assert not excluded()
            w, h = center(hwnd, True).size
            scale = U.GetDpiForWindow(hwnd) / 96
            pos = round(w / 2 - 200 * scale) | (round(h - 42 * scale) << 16)
            assert U.PostMessageW(hwnd, 0x200, 0, pos)
            time.sleep(0.25)
            assert U.PostMessageW(hwnd, 0x201, 1, pos)
            assert U.PostMessageW(hwnd, 0x202, 0, pos)
            wait(
                lambda: excluded() == ["200"],
                "Avoid records displayed pin, not prefetch",
                2,
            )
            wait(lambda: matches(RED) and len(reads) == 2, "Avoid changes branch", 3)
            assert json.loads(log.read_bytes())["entries"][0]["root"] == pages[0]
            wait(lambda: "300" in pages, "next branch explored")
            time.sleep(0.55)
            key(hwnd, chr(39))
            wait(lambda: matches(GREEN), "discarded previous prefetch")
            key(hwnd, "U")
            wait(lambda: not excluded(), "Undo removes Avoid")
            assert not posts
            print("PASS", scenario)
            return
        if scenario in ("fresh", "upgrade"):
            history = profile / "view-history.jsonl"
            if scenario == "upgrade":
                wait(lambda: matches(BLUE), "automatic replay from v13 cache", 6)
                assert [
                    json.loads(line)[0] for line in history.read_text().splitlines()
                ] == ["7310", "100", "7311"]
                assert list(normal.iterdir()) and {
                    p.name for p in normal.iterdir()
                } == {"settings.json", "browser"}
                assert (normal / "settings.json").read_text() == '{"seconds":15}'
            else:
                wait(lambda: (profile / "cache-hd").is_dir(), "official cache")
                assert history.is_file() and not old.exists()
            assert (profile / "browser").is_dir() and not posts
            print("PASS", scenario, "official title and profile")
            return
        if scenario == "history-live":
            for i in range(2):
                key(hwnd, chr(39))
                time.sleep(0.72)
                assert matches(BLUE) or matches(colors["210"])
            if matches(BLUE):
                key(hwnd, chr(39))
                wait(lambda: matches(colors["210"]), "return to other pin", 1.2)
            assert matches(colors["210"]) and pages == ["100"]
            # A previously shown pin arrives after a different frame is visible.
            # It remains a valid route to a new image but not a new slide.
            wait(lambda: "300" in pages, "continue past cached pin", 9)
            wait(
                lambda: len(list((root / "pinterestDigger" / "cache-hd").glob("*.png")))
                == 3,
                "unseen live pin available",
            )
            time.sleep(0.25)
            key(hwnd, chr(39))
            wait(lambda: matches(GREEN), "new live pin after history", 2)
            assert not posts
            print("PASS", scenario, pages)
            return
        if scenario in ("history-start", "history"):
            record = root / "fixture-colors.json"
            shown = (
                [] if scenario == "history-start" else json.loads(record.read_text())
            )

            def next_color(automatic=False):
                before = center(hwnd)
                if not automatic:
                    key(hwnd, chr(39))
                wait(
                    lambda: center(hwnd) != before,
                    "started changing",
                    5 if automatic else 2,
                )
                time.sleep(0.54)
                rgb = center(hwnd)
                assert rgb in palette, (rgb, len(shown))
                return palette.index(rgb)

            goal = 18 if scenario == "history-start" else len(palette)
            while len(shown) < goal:
                index = next_color(not shown)
                assert index not in shown, (
                    "repeat before completing cache",
                    index,
                    shown,
                )
                shown.append(index)
            if scenario == "history-start":
                record.write_text(json.dumps(shown))
            else:
                assert set(shown) == set(range(len(palette)))
                assert next_color() not in shown[-8:], (
                    "cycle boundary repeated a recent image"
                )
                print("PASS", scenario, len(shown), "distinct images across restart")
            assert pages == ["100"] and not posts and not feeds
            return
        if scenario in ("next-cache", "next-wait", "next-hover", "shuffle-repeat"):
            _, _, width, height = win32gui.GetClientRect(hwnd)
            scale = U.GetDpiForWindow(hwnd) / 96
            pos = round(width / 2 + 100 * scale) | (round(height - 42 * scale) << 16)
            assert U.PostMessageW(hwnd, 0x200, 0, pos)
            time.sleep(0.25)

            def next_click():
                assert U.PostMessageW(hwnd, 0x200, 0, pos)
                time.sleep(0.12)
                assert U.PostMessageW(hwnd, 0x201, 1, pos)
                assert U.PostMessageW(hwnd, 0x202, 0, pos)

            if scenario == "shuffle-repeat":
                for turn in range(1, 6):
                    key(hwnd, "E")
                    wait(
                        lambda: len(reads) > turn, "shuffle after exhausting seeds", 1.5
                    )
                    assert reads[turn] != reads[turn - 1]
                    time.sleep(0.6)
                assert not posts and pages == [pages[0]]
            elif scenario == "next-cache":
                next_click()
                wait(
                    lambda: matches(BLUE) or matches(GREEN), "instant cached next", 1.7
                )
                first, second = (BLUE, GREEN) if matches(BLUE) else (GREEN, BLUE)
                key(hwnd, chr(39))
                wait(lambda: matches(second), "right key from fallback", 1.7)
                key(hwnd, chr(37))
                wait(lambda: matches(first), "previous exact fallback", 1.7)
                next_click()
                wait(lambda: matches(second), "return to fallback", 1.7)
                next_click()
                wait(lambda: matches(first), "repeat while fetching", 1.7)
                assert pages == ["100"] and reads == ["START"]
                time.sleep(0.45)
                key(hwnd, "S")
                wait(lambda: "SAVED" in reads, "save fallback")
                assert len(posts) == 1 and posts[0][1]["website"] == PIN + (
                    "200/" if first == BLUE else "300/"
                )
                wait(
                    lambda: pages[:3] == ["100", "200", "300"],
                    "original traversal continues under hover",
                    11,
                )
            elif scenario == "next-wait":
                next_click()
                wait(lambda: matches(BLUE), "single press waits for first pin", 6)
                time.sleep(1)
                assert matches(BLUE) and not posts
            else:
                wait(
                    lambda: pages[:3] == ["100", "200", "300"],
                    "hover does not stall prefetch",
                    7,
                )
                assert matches(RED)
                next_click()
                wait(lambda: matches(BLUE), "forward from hover", 2)
                next_click()
                wait(lambda: matches(GREEN), "forward to next under hover", 3)
                assert not posts
            print("PASS", scenario, pages)
            return
        if scenario in ("cache-age", "cache-size"):
            wait(lambda: not stale.exists(), "oldest managed image evicted", 4)
            assert fresh.exists() and unrelated.exists() and seed.exists() and not posts
            if scenario == "cache-age":
                assert not sidecar.exists()
            else:
                assert len(list(hd.glob("*.jpg"))) == 8
            print("PASS", scenario, pages)
            return
        if scenario == "cache-panel":
            key(hwnd, chr(113))
            time.sleep(0.45)
            frame = center(hwnd, True)
            width, height = frame.size
            scale = U.GetDpiForWindow(hwnd) / 96
            frame.save(root / "main-panel.png")
            print("cache panel", root, flush=True)

            def click(x, y):
                pos = round(width / 2 + x * scale) | round(height / 2 + y * scale) << 16
                assert U.PostMessageW(hwnd, 0x200, 0, pos)
                time.sleep(0.15)
                assert U.PostMessageW(hwnd, 0x201, 1, pos)
                time.sleep(0.05)
                assert U.PostMessageW(hwnd, 0x202, 0, pos)
                time.sleep(0.3)

            click(105, -159)
            center(hwnd, True).save(root / "limits.png")
            click(-54, -50)
            click(-38, 30)
            assert "cache_days" not in json.loads(prefs.read_text())
            click(96, 117)
            result = json.loads(prefs.read_text())
            assert result.get("cache_days") == 7 and result.get("cache_mib") == 512, (
                result
            )
            assert unrelated.exists() and not posts
            print("PASS", scenario, pages)
            return
        if scenario in ("history-first", "history-eagle"):
            path = root / "seen-seeds.json"
            key(hwnd, "E")
            wait(lambda: len(reads) == 2, "alternate seed")
            time.sleep(0.65)
            assert len(set(reads)) == 2 and not posts
            if scenario == "history-first":
                path.write_text(json.dumps(reads))
            else:
                assert len(set(reads + json.loads(path.read_text()))) == 4, reads
                print("PASS", scenario)
            return
        if scenario == "shuffle-group":
            key(hwnd, "E")
            wait(lambda: len(reads) == 2, "alternate folder", 2)
            assert (
                reads[0].startswith("EXTRA") != reads[1].startswith("EXTRA")
                and not posts
            ), reads
            print("PASS", scenario)
            return
        if scenario == "roam-lanes":
            wait(lambda: len(pages) >= 4, "two roots prepared")
            assert pages[1] == "200" and pages[2] != pages[0] and pages[3] == "300", (
                pages
            )
            for color in [BLUE, RED, GREEN, colors["210"], colors["220"]]:
                if color in (colors["210"], colors["220"]):
                    count = 3 if color == colors["210"] else 4
                    wait(
                        lambda: len(
                            list((root / "pinterestDigger" / "cache-hd").glob("*.png"))
                        )
                        >= count,
                        "next route cached",
                        6,
                    )
                    time.sleep(0.25)
                key(hwnd, chr(39))
                wait(lambda: matches(color), "rotating source", 5)
                time.sleep(0.4)
            assert pages[4:6] == ["210", "220"] and not posts, pages
            print("PASS", scenario, pages)
            return
        if scenario == "known-pin":
            wait(lambda: matches(BLUE), "already registered pin")
            time.sleep(0.55)
            key(hwnd, "S")
            time.sleep(0.65)
            assert not posts and reads == ["START"], "same pin must not be saved twice"
            print("PASS known-pin", pages)
            return
        if manual:
            other = "400" if pages[0] == "100" else "100"
            _, _, width, height = win32gui.GetClientRect(hwnd)
            scale = U.GetDpiForWindow(hwnd) / 96

            def capture_bar(tag, saved):
                # Stay on the rail between controls; leaving it resumes autoplay.
                gap = round(width / 2 + 75 * scale) | (round(height - 42 * scale) << 16)
                assert U.PostMessageW(hwnd, 0x200, 0, gap)
                time.sleep(0.32)
                frame = center(hwnd, True)
                frame.save(root / (tag + "-bar.png"))
                x = round(width / 2 - 56 * scale)
                y = height - round(57 * scale)
                assert frame.getpixel((x, y)) == (
                    (35, 60, 50) if saved else (240, 223, 199)
                )
                # The external-link glyph is present at the same location on both sources.
                region = frame.crop(
                    (
                        round(width / 2 - 162 * scale),
                        height - round(54 * scale),
                        round(width / 2 - 138 * scale),
                        height - round(30 * scale),
                    )
                )
                assert (
                    sum(
                        n
                        for n, c in region.getcolors(region.width * region.height)
                        if min(c) > 150
                    )
                    > 12
                )

            def click_slot(dx):
                pos = round(width / 2 + dx * scale) | (round(height - 42 * scale) << 16)

                def hot():
                    assert U.PostMessageW(hwnd, 0x200, 0, pos)
                    time.sleep(0.06)
                    im = center(hwnd, True)
                    x = round(width / 2 + (dx - 17) * scale)
                    y = height - round(56 * scale)
                    return im.getpixel((x, y)) in ((66, 68, 74), (255, 236, 211))

                wait(hot, f"ready button {dx}", 7)
                assert U.PostMessageW(hwnd, 0x201, 1, pos)
                time.sleep(0.05)
                assert U.PostMessageW(hwnd, 0x202, 0, pos)

            wait(lambda: len(pages) >= 3, "prefetched branch")
            if scenario in ("jump-click", "jump-ready"):
                wait(
                    lambda: pages[-1] == ("300" if scenario == "jump-ready" else "210"),
                    "preloaded detail",
                )
                wait(
                    lambda: len(list((root / "pinterestDigger" / "cache-hd").glob("*")))
                    == 2,
                    "both details cached",
                )
                time.sleep(0.25)
            if scenario == "jump-click":
                assert U.PostMessageW(hwnd, 0x200, 0, 480 | (270 << 16))
                time.sleep(0.3)
                click_slot(100)
                wait(lambda: matches(BLUE), "forward goes to first pin")
                time.sleep(0.35)
                capture_bar("pin", False)
                print("bar fixture", root, flush=True)
                click_slot(150)
            else:
                key(hwnd, "E")
            wait(
                lambda: len(reads) == 2 and matches(RED),
                "immediate alternate Eagle seed",
                2.4,
            )
            assert set(reads) == {"START", "SECOND"} and not posts
            if scenario == "jump-limit":
                time.sleep(5)
                key(hwnd, "E")
                key(hwnd, "R")
                time.sleep(0.6)
                assert pages[1:] == ["200", "210"] and not feeds and not posts
                print("PASS", scenario, pages)
                return
            wait(lambda: "300" in pages, "new branch despite hover", 9)
            time.sleep(0.3)
            assert pages.count(other) == 1 and pages.count("300") == 1 and not posts
            if scenario == "jump-click":
                wait(
                    lambda: len(list((root / "pinterestDigger" / "cache-hd").glob("*")))
                    >= 3,
                    "new pin cached",
                )
                time.sleep(0.3)
                capture_bar("seed", True)
                click_slot(-100)
                wait(lambda: matches(BLUE), "back returns to last displayed pin")
                click_slot(100)
                wait(lambda: matches(RED), "forward returns to selected seed")
            click_slot(100)
            wait(lambda: matches(GREEN), "new related pin, never stale result")
            assert not posts and not feeds and pages.count("300") == 1
            if scenario == "jump-click":
                time.sleep(0.45)
                click_slot(0)
                wait(lambda: "SAVED" in reads, "save current pin by clicking")
                time.sleep(0.35)
                capture_bar("saved", True)
                assert posts[0][1]["website"] == PIN + "300/"
                pos = round(width / 2) | (round(height - 42 * scale) << 16)
                assert U.PostMessageW(hwnd, 0x201, 1, pos)
                assert U.PostMessageW(hwnd, 0x202, 0, pos)
                key(hwnd, "S")
                time.sleep(0.45)
                assert len(posts) == 1
            print("PASS", scenario, pages)
            return
        if scenario == "prime":
            wait(lambda: matches(BLUE), "first sourced pin")
            wait(lambda: matches(GREEN), "second sourced pin")
            assert not posts
            return
        if scenario == "warm":
            wait(
                lambda: matches(BLUE) or matches(GREEN),
                "last session pin during slow start",
                5,
            )
            time.sleep(0.55)
            assert pages == ["100"] and not posts and reads == ["START"]
            shown = "200" if matches(BLUE) else "300"
            key(hwnd, "S")
            wait(lambda: "SAVED" in reads, "warm pin save readback")
            assert len(posts) == 1 and posts[0][1]["website"] == PIN + shown + "/"
            assert (
                Path(posts[0][1]["path"]).read_bytes()
                == (root / (shown + ".png")).read_bytes()
            )
            wait(
                lambda: pages[:3] == ["100", "200", "300"],
                "live traversal unaffected by replay",
            )
            # 200/300 were displayed during prime. Only fresh descendants
            # prove traversal resumed; the earlier colors can be cache replays.
            wait(lambda: matches(colors["210"]), "first unseen descendant")
            wait(lambda: matches(colors["220"]), "second unseen descendant")
            assert pages[:5] == ["100", "200", "300", "210", "220"]
            print("PASS warm", pages)
            return
        if scenario == "recover-network":
            wait(lambda: pages.count("200") == 2, "retry gateway")
            time.sleep(6)
            assert pages == ["100", "200", "200"] and matches(RED) and not feeds
            wait(lambda: matches(BLUE), "unattended same-page recovery", 49)
            assert pages[:4] == ["100", "200", "200", "200"] and not posts and not feeds
            print("PASS recover-network", pages)
            return
        if scenario == "slow-feed":
            wait(lambda: matches(BLUE), "first pin")
            wait(lambda: matches(GREEN), "second pin")
            wait(lambda: matches(BLUE), "Pinterest-only bridge during slow feed", 5)
            wait(lambda: matches(colors["210"]), "fresh pin displaces replay", 10)
            assert (
                pages == ["100", "200", "300", "210"]
                and len(feeds) == 1
                and len(reads) == 1
                and not posts
            ), (pages, feeds, reads)
            print("PASS slow-feed", pages)
            return
        if scenario == "feed-limited":
            wait(lambda: feeds, "home feed")
            time.sleep(1)
            key(hwnd, "R")
            time.sleep(2)
            assert len(feeds) == 1 and pages == ["100"] and matches(RED) and not posts
            print("PASS feed-limited", pages)
            return
        if scenario in ("rescue", "feed-roam", "feed-balanced"):
            wait(lambda: feeds, "Pinterest home, not another Eagle")
            wait(lambda: matches(BLUE), "recommended pin")
            wait(lambda: matches(GREEN), "child of recommendation")
            assert (
                len(feeds) == 1
                and pages[1:] == ["200", "300"]
                and len(reads) == 1
                and not posts
            ), (pages, reads, feeds)
            print("PASS", scenario, pages)
            return
        if switch:
            wait(lambda: matches(BLUE), "first branch frame")
            wait(lambda: matches(colors["210"]), "second branch frame")
            wait(
                lambda: len(pages) >= 6,
                "next Eagle queried during buffered playback",
                2.6,
            )
            assert (
                pages[1:5] == ["200", "210", "220", "230"] and pages[5] != pages[0]
            ), pages
            assert matches(colors["210"]) and len(reads) == 1, (pages, reads)
            wait(lambda: matches(colors["220"]), "third branch frame")
            wait(lambda: matches(colors["230"]), "fourth branch frame")
            if scenario == "balanced-denied":
                key(hwnd, "R")
                time.sleep(3.5)
                assert len(pages) == 6 and len(reads) == 1 and not feeds and not posts
            else:
                assert pages[-1] == "300" and pages.count("300") == 1, pages
                assert len(pages) == 7, pages
                cached = root / "pinterestDigger" / "cache-hd"
                assert any(
                    p.read_bytes() == (root / "300.png").read_bytes()
                    for p in cached.glob("*.png")
                )
                if scenario == "balanced-rescue":
                    assert len(feeds) == 1 and len(reads) == 1
                else:
                    wait(lambda: matches(RED), "next Eagle shown after all four frames")
                    items = {"100": "START", "400": "SECOND", "500": "EXTRA5"}
                    assert reads == [items[pages[0]], items[pages[-2]]], (pages, reads)
                wait(lambda: matches(GREEN), "preloaded related frame")
                if scenario == "balanced-rescue":
                    assert len(reads) == 1
                assert pages.count("300") == 1 and not posts, pages
            print("PASS", scenario, pages, reads)
            return
        if scenario == "outage":
            wait(lambda: pages.count("200") == 2, "single delayed retry", 9)
            time.sleep(5)
            assert pages == ["100", "200", "200"] and matches(RED) and not posts, pages
            print("PASS outage", pages)
            return
        if scenario == "bound":
            wait(lambda: feeds, "bounded feed fallback", 10)
            time.sleep(9)
            assert (
                len(feeds) == len(pages) == len(reads) == 1
                and not posts
                and matches(RED)
            ), pages
            print("PASS bound", pages)
            return
        if scenario in ("sibling", "ahead", "stop-branch"):
            if scenario == "ahead":
                wait(lambda: "300" in pages, "second lookahead during first frame", 5)
                time.sleep(0.75)
                assert pages == ["100", "200", "300"] and matches(RED) and not posts, (
                    pages
                )
                assert (
                    len(list((root / "pinterestDigger" / "cache-hd").glob("*.png")))
                    == 2
                )
                print("PASS ahead", pages)
                return
            wait(lambda: matches(BLUE), "first related frame", 15)
            if scenario == "stop-branch":
                wait(lambda: "300" in pages, "denied alternative")
                key(hwnd, "R")
                time.sleep(2.5)
                assert (
                    pages == [pages[0], "200", "300"] and matches(BLUE) and not posts
                ), pages
                print("PASS stop-branch", pages)
                return
            wait(lambda: matches(GREEN), "recovered green frame", 10)
            assert pages == [pages[0], "200", "300"] and len(reads) == 1, (pages, reads)
            assert not posts
            print("PASS", scenario, pages)
            return
        if scenario in ("small-only", "image-limited"):
            wait(lambda: len(pages) >= 2, "detail page")
            time.sleep(3.6 if scenario == "small-only" else 7.8)
            if scenario == "image-limited":
                key(hwnd, "R")
                time.sleep(0.6)
            assert pages == ["100", "150" if scenario == "small-only" else "200"], pages
            assert not list((root / "pinterestDigger" / "cache-hd").glob("*"))
            assert not posts and matches(RED)
            assert U.PostMessageW(hwnd, 0x200, 0, 480 | (270 << 16))
            time.sleep(0.35)
            center(hwnd, True).save(root / "reason.png")
            print("PASS", scenario, "kept seed; cache empty", root, flush=True)
            return
        if scenario in ("wrong-pin", "home"):
            time.sleep(3.8)
            assert pages == ["100"] and not posts and matches(RED)
            assert not list((root / "pinterestDigger" / "cache-hd").glob("*"))
            assert U.PostMessageW(hwnd, 0x200, 0, 480 | (270 << 16))
            time.sleep(0.4)
            center(hwnd, True).save(root / "reason.png")
            print("PASS", scenario, "no unrelated images, no retry", root, flush=True)
            return
        if scenario == "badge":
            wait(
                lambda: list((root / "pinterestDigger" / "cache-hd").glob("*.png")),
                "cache saved",
            )
            time.sleep(0.3)

            def capture(tag):
                time.sleep(0.25)
                im = center(hwnd, True)
                im.save(root / (tag + ".png"))
                print(tag, im.size, root, flush=True)
                return im

            before = capture("before")
            w, h = before.size
            scale = U.GetDpiForWindow(hwnd) / 96

            def mouse(x, y, click=False):
                pos = int(x) + (int(y) << 16)
                assert U.PostMessageW(hwnd, 0x200, 0, pos)
                if click:
                    time.sleep(0.12)
                    assert U.PostMessageW(hwnd, 0x201, 1, pos)
                    assert U.PostMessageW(hwnd, 0x202, 0, pos)

            def visible(im):
                region = im.crop(
                    (
                        round(12 * scale),
                        h - round(104 * scale),
                        round(205 * scale),
                        h - round(76 * scale),
                    )
                )
                return (
                    sum(
                        n
                        for n, c in region.getcolors(region.width * region.height)
                        if min(c) > 135
                    )
                    > 30
                )

            assert not visible(before)
            mouse(w // 2, h // 2)
            shown = capture("shown")
            assert visible(shown) and matches(RED)
            key(hwnd, chr(113))
            capture("settings")
            mouse(w // 2 - 10 * scale, h // 2 - 172 * scale, True)
            capture("after-click")
            assert json.loads(prefs.read_text()).get("show_cache") is False
            key(hwnd, chr(113))
            mouse(w // 2 + 10, h // 2)
            hidden = capture("hidden")
            assert not visible(hidden) and matches(RED) and not posts
            print("PASS badge hover + F2 toggle + persistence")
            return
        if scenario == "ahead-login":
            pane = wait(
                lambda: window(pid, "Pinterest "), "login while a frame is buffered"
            )
            wait(lambda: len(login_seen) >= 2, "sign-in pane ready")
            assert U.PostMessageW(pane, 0x10, 0, 0)
            wait(lambda: not window(pid, "Pinterest "), "pane closed")
            time.sleep(3.5)
            assert pages == ["100", "200", "300"] and matches(RED) and not posts, pages
            key(hwnd, "R")
            wait(lambda: matches(BLUE), "resume buffered image", 8)
            wait(lambda: matches(GREEN), "resume exact failed branch", 9)
            assert pages == ["100", "200", "300", "300"] and not posts, pages
            print("PASS ahead-login", pages)
            return
        if scenario in ("login", "modal"):
            pane = wait(lambda: window(pid, "Pinterest "), "visible login pane")
            wait(
                lambda: len(login_seen) >= (1 if scenario == "modal" else 2),
                "pane loaded sign-in page",
            )
            assert U.PostMessageW(pane, 0x10, 0, 0)
            wait(lambda: not window(pid, "Pinterest "), "pane close")
            time.sleep(0.6)
            assert pages == ["100"] and matches(RED)
            key(hwnd, "R")
        if scenario in ("denied", "limited", "network", "empty"):
            if scenario == "empty":
                wait(lambda: feeds, "empty branch triggers feed")
                time.sleep(8)
                assert len(feeds) == 1
            else:
                time.sleep(2)
            assert pages == ["100"] and matches(RED)
            key(hwnd, "R")
            if scenario in ("denied", "limited"):
                time.sleep(2)
                assert pages == ["100"] and not feeds and not posts and matches(RED), (
                    pages
                )
                print("PASS", scenario, "no automatic retry or blind R")
                return
        wait(lambda: matches(BLUE), "first related frame", 18)
        assert any(48 < r < 190 and 54 < b < 205 for r, g, b in samples), (
            "no intermediate fade color"
        )
        assert not posts
        time.sleep(0.6)
        key(hwnd, "S")
        if scenario in ("save-eagle4", "save-descending"):
            wait(lambda: len(posts) == 1, "one import accepted")
            wait(lambda: "SAVED" in reads, "new record verified in large library", 4)
            time.sleep(0.25)
            assert U.PostMessageW(hwnd, 0x200, 0, 480 | (270 << 16))
            time.sleep(0.3)
            frame = center(hwnd, True)
            scale = U.GetDpiForWindow(hwnd) / 96
            assert frame.getpixel(
                (round(frame.width / 2 - 56 * scale), frame.height - round(57 * scale))
            ) == (35, 60, 50)
        else:
            wait(lambda: "SAVED" in reads, "Eagle save readback")
        endpoint, body = posts[0]
        image = Path(body["path"])
        assert endpoint == "/api/item/addFromPath" and body == dict(
            name="item 200", website=PIN + "200/", path=str(image)
        ), body
        assert image.read_bytes() == (root / "200.png").read_bytes()
        assert Image.open(image).size == (
            (650, 420) if scenario == "small-off" else (1440, 960)
        )
        assert all(
            p.read_bytes()
            in ((root / "200.png").read_bytes(), (root / "300.png").read_bytes())
            for p in image.parent.glob("*")
        )
        if scenario == "flow":
            feedback = root / "pinterestDigger" / "avoid.json"
            wait(lambda: feedback.exists(), "confirmed save recorded", 3)
            assert json.loads(feedback.read_bytes()) == {
                "entries": [],
                "saved": ["200"],
            }
            frame = center(hwnd, True)
            assert all(
                abs(a - b) < 10
                for a, b in zip(
                    frame.getpixel((frame.width // 2 + 335, frame.height // 2)), BLUE
                )
            )
        key(hwnd, "S")
        if scenario in ("roam", "balanced"):
            if scenario == "roam":
                wait(lambda: matches(RED), "alternate Eagle branch")
                assert set(pages) == {"100", "400", "200", "300"}, pages
            else:
                wait(lambda: matches(GREEN), "second related card")
                wait(lambda: "300" in pages, "continued from second card")
            assert len(posts) == 1
            print("PASS", scenario, pages)
            return
        if scenario == "second-error":
            time.sleep(3.1)
            assert pages == ["100", "200", "300"] and matches(BLUE)
            assert len(list((root / "pinterestDigger" / "cache-hd").glob("*.png"))) == 1
            assert U.PostMessageW(hwnd, 0x200, 0, 480 | (270 << 16))
            time.sleep(0.3)
            center(hwnd, True).save(root / "error.png")
            print("second pin HTTP error", root, flush=True)
            key(hwnd, "R")
        wait(lambda: matches(GREEN), "next page frame", 12)
        if scenario in ("replaced", "second-error"):
            assert (
                pages[:4]
                == (
                    ["100", "200", "200", "300"]
                    if scenario == "replaced"
                    else ["100", "200", "300", "300"]
                )
                and len(posts) == 1
            )
            print("PASS", scenario, pages)
            return
        expected = ["100", "200", "300"]
        if scenario == "empty":
            assert len(feeds) == 2
        if scenario in ("network", "modal", "login"):
            expected.insert(1, "100")
        if scenario == "small-skip":
            expected.insert(1, "150")
        if scenario == "more-small":
            assert pages == ["100", "150", "151", "152", "200", "300"], pages
            print("PASS more-small", pages)
            return
        if scenario == "small-bridge":
            assert pages == ["100", "150", "151", "200", "300"], pages
            print("PASS small-bridge", pages)
            return
        if scenario == "transient":
            assert pages == ["100", "200", "200", "300"], pages
            print("PASS transient", pages)
            return
        assert len(posts) == 1 and pages[: len(expected)] == expected, pages
        print(
            "PASS",
            scenario,
            "fade + exact single Save/readback + next page",
            pages,
            flush=True,
        )
    finally:
        print("pages", pages, "reads", reads, "writes", len(posts), flush=True)
        if hwnd:
            U.PostMessageW(hwnd, 0x10, 0, 0)
        server.shutdown()
        server.server_close()
        if win32event.WaitForSingleObject(proc, 6000) != 0:
            win32api.TerminateProcess(proc, 1)
            raise AssertionError("owned process did not close")
        assert win32process.GetExitCodeProcess(proc) == 0, (
            win32process.GetExitCodeProcess(proc)
        )


if __name__ == "__main__":
    # Never switch the interactive desktop, move the pointer, or synthesize global input.
    name = "PDIso" + str(os.getpid())
    desk = U.CreateDesktopW(name, None, None, 0, 0x01FF, None)
    assert desk and U.SetThreadDesktop(desk), C.get_last_error()
    import win32gui
    import win32ui

    exe = Path(sys.argv[1]).resolve()
    for mode in sys.argv[2:] or ["flow"]:
        folder = Path(tempfile.mkdtemp(prefix="pd-qa-", dir=os.environ["TMPDIR"]))
        if mode in ("warm", "next-cache", "cache-age"):
            run(exe, folder, "prime")
        if mode == "history":
            run(exe, folder, "history-start")
        if mode == "history-eagle":
            run(exe, folder, "history-first")
        if mode == "avoid-queued":
            run(exe, folder, "avoid-cache")
        if mode in ("avoid-restart", "avoid-seed"):
            run(exe, folder, "avoid-first")
        run(exe, folder, mode)
