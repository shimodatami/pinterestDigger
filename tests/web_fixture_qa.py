"""Run the isolated regression suite, never the user's cache or real Eagle."""

from pathlib import Path
import subprocess
import sys

if __name__ == "__main__":
    root = Path(__file__).resolve().parents[1]
    if len(sys.argv) > 2:
        raise SystemExit("usage: web_fixture_qa.py [player.exe]")
    exe = (
        Path(sys.argv[1]).resolve(strict=True)
        if len(sys.argv) == 2
        else root / "out" / "pinterestDigger.exe"
    )
    subprocess.run(
        [
            sys.executable,
            "-B",
            str(root / "tests" / "flow.py"),
            str(exe),
            "fresh",
            "upgrade",
            "flow",
            "closeup",
            "busy",
            "transient",
            "outage",
            "sibling",
            "rescue",
            "ahead",
            "lazy",
            "bound",
            "stop-branch",
            "responsive",
            "small-skip",
            "more-small",
            "small-bridge",
            "small-only",
            "image-limited",
            "small-off",
            "slug",
            "settle",
            "wrong-pin",
            "home",
            "replaced",
            "second-error",
            "login",
            "ahead-login",
            "modal",
            "badge",
            "network",
            "empty",
            "denied",
            "limited",
            "roam",
            "balanced",
            "balanced-ahead",
            "balanced-denied",
            "balanced-rescue",
            "feed-roam",
            "feed-balanced",
            "feed-limited",
            "slow-feed",
            "no-seeds",
            "warm",
            "recover-network",
            "jump-click",
            "jump-ready",
            "jump-reserved",
            "jump-late",
            "jump-limit",
            "known-pin",
            "cache-age",
            "cache-size",
            "cache-panel",
            "roam-lanes",
            "shuffle-group",
            "avoid-live",
            "avoid-restart",
            "avoid-cache",
            "history",
            "history-live",
            "history-eagle",
            "next-cache",
            "next-wait",
            "next-hover",
            "shuffle-repeat",
            "save-eagle4",
            "save-descending",
        ],
        check=True,
    )
