#!/usr/bin/env python3
"""Builds the website into a folder: the home page and, for the main branch and for
every version tag that has one, the guide as that version shipped it.

    python3 ci/site.py OUT

OUT/index.html            the home page (site/)
OUT/versions.json         the versions the home page and the guide's picker list
OUT/byld.js, live.js      the byld highlighter and what runs byld in a page, the
                          same files the guide loads
OUT/guide/dev/            the guide at the checked-out commit
OUT/guide/<version>/      the guide at tag v<version>
OUT/guide/*/play/         the engine and the compiler its examples run on, each
                          built from the revision of its guide (ci/playground.py)
OUT/guide/latest/         a copy of the newest release's guide

Needs `mdbook` and `wasm-bindgen` on the PATH, the wasm32-unknown-unknown target
and the tags in the clone (fetch-depth: 0). `PLAYGROUND` names a folder
ci/playground.py has written already, taken for the guide at the checked-out commit. A tag from
before the guide existed is left out; a guide that does not build fails the run, so
a version is never missing without anyone being told.
"""

import io
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TAG = re.compile(r"^v(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?$")


def git(*args):
    done = subprocess.run(["git", *args], cwd=ROOT, capture_output=True, check=False)
    if done.returncode != 0:
        sys.exit(f"git {' '.join(args)} failed: {done.stderr.decode().strip()}")
    return done.stdout


def order(version):
    """Semantic Versioning precedence: a pre-release sorts below its release."""
    major, minor, patch, pre = version
    if pre is None:
        return (major, minor, patch, 1, ())
    parts = tuple((0, int(p), "") if p.isdigit() else (1, 0, p) for p in pre.split("."))
    return (major, minor, patch, 0, parts)


def versions():
    found = []
    for tag in git("tag", "--list", "v[0-9]*").decode().split():
        m = TAG.match(tag)
        if not m:
            continue
        major, minor, patch, pre = int(m[1]), int(m[2]), int(m[3]), m[4]
        has_guide = subprocess.run(
            ["git", "cat-file", "-e", f"{tag}:docs/guide/book.toml"],
            cwd=ROOT,
            capture_output=True,
            check=False,
        )
        if has_guide.returncode != 0:
            print(f"{tag}: no guide at this tag, left out")
            continue
        found.append((order((major, minor, patch, pre)), tag[1:], tag, pre is not None))
    found.sort(reverse=True)
    return [(name, tag, pre) for _, name, tag, pre in found]


INCLUDE = re.compile(r"\{\{#include\s+([^}:\s]+)")


def build(rev, out):
    """Builds the guide as it is at `rev` into `out`."""
    with tempfile.TemporaryDirectory() as tmp:
        tree = Path(tmp)
        archive = git("archive", "--format=tar", rev, "docs/guide")
        with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
            tar.extractall(tree, filter="data")
        book = tree / "docs" / "guide"

        # Pages that include a file from elsewhere in the repository, such as the
        # list of errors, get it from the same revision.
        for page in (book / "src").rglob("*.md"):
            for target in INCLUDE.findall(page.read_text()):
                path = Path(os.path.normpath(page.parent / target)).relative_to(tree)
                (tree / path).parent.mkdir(parents=True, exist_ok=True)
                (tree / path).write_bytes(git("show", f"{rev}:{path.as_posix()}"))

        # The variable replaces the book's own additional-js, so the list is
        # what the book asks for plus the version picker.
        shutil.copy(ROOT / "site" / "versions.js", book / "versions.js")
        html = tomllib.loads((book / "book.toml").read_text()).get("output", {}).get("html", {})
        scripts = [*html.get("additional-js", []), "versions.js"]
        env = dict(os.environ, **{"MDBOOK_OUTPUT__HTML__ADDITIONAL_JS": json.dumps(scripts)})
        done = subprocess.run(
            ["mdbook", "build", str(book), "-d", str(out)],
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        sys.stderr.write(done.stderr)
        # mdbook builds the rest of the book when one include cannot be read, and
        # says so only in its log.
        failed = done.returncode != 0 or any(
            line.startswith("ERROR") for line in done.stderr.splitlines()
        )
        if failed:
            sys.exit(f"the guide at {rev} did not build")
        if not (out / "index.html").is_file():
            sys.exit(f"the guide at {rev} built without an index.html")


def playground(rev, out):
    """Builds what the examples of the guide at `rev` run on, if they run."""
    made = os.environ.get("PLAYGROUND")
    if rev == "HEAD" and made:
        shutil.copytree(made, out)
        return
    there = subprocess.run(
        ["git", "cat-file", "-e", f"{rev}:docs/guide/live.js"],
        cwd=ROOT,
        capture_output=True,
        check=False,
    )
    if there.returncode != 0:
        return
    # One target folder for all, so what did not change between them is built once.
    env = dict(os.environ)
    env.setdefault("CARGO_TARGET_DIR", str(ROOT / "target"))
    with tempfile.TemporaryDirectory() as tmp:
        with tarfile.open(fileobj=io.BytesIO(git("archive", "--format=tar", rev))) as tar:
            tar.extractall(tmp, filter="data")
        done = subprocess.run(
            [sys.executable, str(Path(tmp) / "ci" / "playground.py"), str(out)],
            env=env,
            check=False,
        )
    if done.returncode != 0:
        sys.exit(f"the playground at {rev} did not build")


def main():
    if len(sys.argv) != 2:
        sys.exit("usage: site.py OUT")
    out = Path(sys.argv[1]).resolve()
    if out.exists():
        sys.exit(f"{out} exists already; give a folder that does not")
    shutil.copytree(ROOT / "site", out)
    # The page highlights and runs its byld with the guide's own files.
    for name in ("byld.js", "live.js", "live.css"):
        shutil.copy(ROOT / "docs" / "guide" / name, out / name)
    shutil.copytree(ROOT / "assets" / "brand", out / "brand", ignore=shutil.ignore_patterns("*.py", "__pycache__"))
    shutil.copytree(ROOT / "assets" / "icons", out / "icons", ignore=shutil.ignore_patterns("*.swift", "*.txt", "drops"))
    for icon in ("favicon.svg", "favicon.png"):
        shutil.copy(ROOT / "docs" / "guide" / "theme" / icon, out / icon)
    (out / ".nojekyll").write_text("")

    listed = [{"name": "dev", "path": "guide/dev/", "prerelease": False}]
    build("HEAD", out / "guide" / "dev")
    playground("HEAD", out / "guide" / "dev" / "play")

    released = versions()
    for name, tag, pre in released:
        build(tag, out / "guide" / name)
        playground(tag, out / "guide" / name / "play")
        listed.append({"name": name, "path": f"guide/{name}/", "prerelease": pre})

    # The newest release, a pre-release only while there is no other.
    latest = released[0][0] if released else None
    shutil.copytree(out / "guide" / (latest or "dev"), out / "guide" / "latest")

    document = {"latest": latest, "versions": listed}
    (out / "versions.json").write_text(json.dumps(document, indent=2) + "\n")
    print(f"built {len(listed)} guides, latest is {latest or 'dev'}")


if __name__ == "__main__":
    main()
