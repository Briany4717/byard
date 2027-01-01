#!/usr/bin/env python3
"""Builds the website into a folder: the home page and, for the main branch and for
every version tag that has one, the guide as that version shipped it.

    python3 ci/site.py OUT

OUT/index.html            the home page (site/)
OUT/es/index.html         the Spanish home page, from site/i18n/es.toml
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
from html.parser import HTMLParser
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


# The languages the home page is made in besides English, each in a folder of its own.
LANGUAGES = ["es"]

# What the reader sees: text, and these attributes. A data- attribute is shown by the
# page's script in place of the text it starts with.
SHOWN = ("alt", "title", "aria-label", "placeholder", "data-desc", "data-alt")
# Text inside these is never translated: code, and what marks itself as not to be.
KEPT = {"script", "style", "pre", "code"}
# Elements that sit inside a sentence. A run of text with only these in it is
# translated whole, so a language can put them where its sentence needs them.
INLINE = {"a", "abbr", "b", "br", "code", "em", "i", "img", "kbd", "mark", "small",
          "span", "strong", "sub", "sup", "time"}
VOID = {"area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta",
        "source", "track", "wbr"}
LETTER = re.compile(r"[^\W\d_]")
URL_ATTRIBUTE = re.compile(r'(\s(?:src|href|data-src|data-dark)=")([^"]*)"')


class Element:
    def __init__(self, tag, attrs, start, inner):
        self.tag, self.attrs, self.start, self.inner = tag, dict(attrs), start, inner
        self.close = inner
        self.children = []

    def words(self, html):
        """Whether the element shows any text."""
        return any(
            LETTER.search(html[c[0]:c[1]]) if isinstance(c, tuple) else c.words(html)
            for c in self.children
        )


class Page(HTMLParser):
    """The page as a tree of elements that know where they are in its text."""

    def __init__(self, html):
        super().__init__(convert_charrefs=False)
        self.html = html
        self.lines = [0]
        for line in html.splitlines(keepends=True):
            self.lines.append(self.lines[-1] + len(line))
        self.root = Element("", (), 0, 0)
        self.open = [self.root]
        self.feed(html)
        self.close()

    def here(self):
        line, column = self.getpos()
        return self.lines[line - 1] + column

    def handle_starttag(self, tag, attrs):
        start = self.here()
        element = Element(tag, attrs, start, start + len(self.get_starttag_text()))
        self.open[-1].children.append(element)
        if tag not in VOID:
            self.open.append(element)

    def handle_startendtag(self, tag, attrs):
        start = self.here()
        element = Element(tag, attrs, start, start + len(self.get_starttag_text()))
        self.open[-1].children.append(element)

    def handle_endtag(self, tag):
        while len(self.open) > 1:
            element = self.open.pop()
            element.close = self.here()
            if element.tag == tag:
                return

    def handle_data(self, data):
        start = self.here()
        self.open[-1].children.append((start, start + len(data)))

    def handle_entityref(self, name):
        start = self.here()
        self.open[-1].children.append((start, start + len(name) + 2))

    def handle_charref(self, name):
        start = self.here()
        self.open[-1].children.append((start, start + len(name) + 3))


def phrasing(element):
    return element.tag in INLINE and all(
        isinstance(c, tuple) or phrasing(c) for c in element.children
    )


def shown(element, html):
    """Where the reader sees words: (start, end) of each piece to translate."""
    if element.attrs.get("translate") == "no":
        return
    tag = html[element.start:element.inner]
    for name in SHOWN:
        if LETTER.search(element.attrs.get(name) or ""):
            m = re.search(rf'\s{name}="([^"]*)"', tag)
            yield element.start + m.start(1), element.start + m.end(1)
    if element.tag == "meta" and element.attrs.get("name") == "description":
        m = re.search(r'\scontent="([^"]*)"', tag)
        yield element.start + m.start(1), element.start + m.end(1)
    if element.tag in KEPT:
        return

    texts = [c for c in element.children if isinstance(c, tuple) and LETTER.search(html[c[0]:c[1]])]
    if texts and all(isinstance(c, tuple) or phrasing(c) for c in element.children):
        # The sentence, without the icons and pictures before and after it.
        said = [
            c for c in element.children
            if (isinstance(c, tuple) and html[c[0]:c[1]].strip()) or (not isinstance(c, tuple) and c.words(html))
        ]
        first, last = said[0], said[-1]
        start = first[0] if isinstance(first, tuple) else first.start
        end = last[1] if isinstance(last, tuple) else last.close + len(f"</{last.tag}>")
        start += len(html[start:end]) - len(html[start:end].lstrip())
        end -= len(html[start:end]) - len(html[start:end].rstrip())
        # Attributes inside the sentence go with it.
        yield start, end
        return
    for c in element.children:
        if isinstance(c, tuple):
            if c in texts:
                text = html[c[0]:c[1]]
                yield c[0] + len(text) - len(text.lstrip()), c[1] - len(text) + len(text.rstrip())
        else:
            yield from shown(c, html)


def key(text):
    return " ".join(text.split())


def translate(html, language, table):
    """The home page in `language`, for a folder one level below the English one."""
    data = tomllib.loads(table.read_text())
    entries = [(e["en"], e[language]) for e in data["text"]] + [(name, name) for name in data["same"]]
    said = {key(en): text for en, text in entries}
    if len(said) != len(entries):
        sys.exit(f"{table.relative_to(ROOT)}: an English text is in it twice")

    pieces = sorted(shown(Page(html).root, html))
    missing, used, out, at = [], set(), [], 0
    for start, end in pieces:
        text = key(html[start:end])
        if text not in said:
            missing.append(text)
            continue
        used.add(text)
        out += [html[at:start], said[text]]
        at = end
    out.append(html[at:])
    unused = [text for text in said if text not in used]
    if missing or unused:
        report = [f"{table.relative_to(ROOT)}: the page and the table do not match"]
        report += [f"  not in the table: {text}" for text in dict.fromkeys(missing)]
        report += [f"  no longer on the page: {text}" for text in unused]
        sys.exit("\n".join(report))
    page = "".join(out)

    page = page.replace('<html lang="en">', f'<html lang="{language}">', 1)

    # The language links: the one for this page is the current one.
    def current(m):
        link = m[0].replace(' aria-current="true"', "")
        if m[1] == language:
            link = link[:-1] + ' aria-current="true">'
        return link

    page = re.sub(r'<a href="[^"]*" hreflang="(\w+)" lang="\w+"[^>]*>', current, page)

    # One folder down: what the English page reaches beside it is one level up.
    # The guide is in English for now, and the links into it say so.
    def down(m):
        url = m[2]
        if url.startswith(("#", "/", "../")) or re.match(r"[a-z][a-z0-9+.-]*:", url):
            return m[0]
        url = "../" + (url[2:] if url.startswith("./") else url)
        english = ' hreflang="en"' if url.startswith("../guide/") else ""
        return f'{m[1]}{url}"{english}'

    # Not inside a script, but in the tag that loads one.
    parts = re.split(r"(<script>.*?</script>)", page, flags=re.S)
    return "".join(p if p.startswith("<script>") else URL_ATTRIBUTE.sub(down, p) for p in parts)


def home(out):
    """The home page in every language."""
    shutil.copytree(ROOT / "site", out, ignore=shutil.ignore_patterns("i18n"))
    english = (ROOT / "site" / "index.html").read_text()
    for language in LANGUAGES:
        (out / language).mkdir()
        page = translate(english, language, ROOT / "site" / "i18n" / f"{language}.toml")
        (out / language / "index.html").write_text(page)


def main():
    if len(sys.argv) != 2:
        sys.exit("usage: site.py OUT")
    out = Path(sys.argv[1]).resolve()
    if out.exists():
        sys.exit(f"{out} exists already; give a folder that does not")
    home(out)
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
