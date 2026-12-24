#!/usr/bin/env python3
"""Builds what a page needs to check and run byld sources written in it.

    python3 ci/playground.py OUT

writes into OUT `playground.js`, `byard.js`, and the web module with its
`playground` feature, once for WebGPU and once for WebGL2. A page imports
`playground.js`; its first lines say how. It needs the wasm32-unknown-unknown
target and the wasm-bindgen command, of the version in Cargo.lock.
"""

import os
import pathlib
import shutil
import subprocess
import sys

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


if __name__ == "__main__":
    main()
