#!/usr/bin/env python3
"""Builds what a page needs to check and run byld sources written in it.

    python3 ci/playground.py OUT

writes into OUT `playground.js`, `byard.js`, and the web module with its
`playground` feature, once for WebGPU and once for WebGL2. A page imports
`playground.js`; its first lines say how. `guide.byweb` is the program in
docs/guide/playground, which the guide and the home page give to `check` as
`like`, so what runs in them wears their theme and their fonts. It needs the wasm32-unknown-unknown
target and the wasm-bindgen command, of the version in Cargo.lock.
"""

import os
import pathlib
import shutil
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
SITE = ROOT / "crates/byard-web/site"
WASM = "wasm32-unknown-unknown"


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    out = pathlib.Path(sys.argv[1]).resolve()
    out.mkdir(parents=True, exist_ok=True)
    target = pathlib.Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
    for name, features in [("byard_web", "playground"), ("byard_web_gl", "playground,webgl")]:
        subprocess.run(
            ["cargo", "rustc", "--locked", "-p", "byard-web", "--lib", "--crate-type", "cdylib",
             "--profile", "web", "--target", WASM, "--features", features],
            cwd=ROOT, check=True,
        )
        subprocess.run(
            ["wasm-bindgen", "--target", "web", "--no-typescript", "--out-name", name,
             "--out-dir", out, ROOT / target / WASM / "web/byard_web.wasm"],
            check=True,
        )
    for name in ["byard.js", "playground.js"]:
        shutil.copy(SITE / name, out / name)
    with tempfile.TemporaryDirectory() as tmp:
        subprocess.run(
            ["cargo", "run", "--locked", "-p", "byard", "--", "build", "--web",
             ROOT / "docs/guide/playground", "--engine", out, "-o", tmp],
            cwd=ROOT, check=True,
        )
        shutil.copy(pathlib.Path(tmp) / "app.byweb", out / "guide.byweb")


if __name__ == "__main__":
    main()
