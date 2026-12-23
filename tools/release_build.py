"""Use a separate release target with no local source paths in the executable."""

import os
from pathlib import Path
import subprocess
import sys

root = Path(__file__).resolve().parents[1]
target = root / "target" / "distribution"
paths = [
    (Path.home(), "home"),
    (root, "src"),
    (Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo")), "cargo"),
]
flags = [
    "--remap-path-prefix=" + spelling + "=" + alias
    for path, alias in paths
    for spelling in sorted({str(path), path.as_posix()})
]
env = dict(
    os.environ,
    CARGO_TARGET_DIR=str(target),
    CARGO_BUILD_BUILD_DIR=str(target / "build-cache"),
    CARGO_ENCODED_RUSTFLAGS="\x1f".join(flags),
)
subprocess.run(
    [
        "cargo",
        "+1.100.1",
        sys.argv[1] if len(sys.argv) > 1 else "build",
        "--release",
        "--locked",
        "--offline",
        "-j",
        "4",
        "--bin",
        "pinterest-digger",
        *sys.argv[2:],
    ],
    cwd=root,
    env=env,
    check=True,
)
