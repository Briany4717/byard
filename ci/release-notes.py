#!/usr/bin/env python3
"""Checks a release tag against the workspace and writes that version's notes.

    python3 ci/release-notes.py v0.2.0-beta.1 > notes.md

Fails if the tag is not `v` followed by the version in Cargo.toml, or if
CHANGELOG.md has no section for it. Run from the repository's root.
"""

import sys
import tomllib


def workspace_version():
    with open("Cargo.toml", "rb") as manifest:
        return tomllib.load(manifest)["workspace"]["package"]["version"]


def section(changelog, version):
    """The lines under `## [version]`, up to the next version's heading."""
    taken = []
    inside = False
    for line in changelog.splitlines():
        if line.startswith("## ["):
            if inside:
                break
            inside = line.startswith(f"## [{version}]")
            continue
        # The links at the foot of the file belong to no version.
        if inside and line.startswith("[Unreleased]:"):
            break
        if inside:
            taken.append(line)
    return "\n".join(taken).strip()


def main():
    version = workspace_version()
    if len(sys.argv) > 1 and sys.argv[1] != f"v{version}":
        sys.exit(f"the tag {sys.argv[1]} is not v{version}, the version in Cargo.toml")
    with open("CHANGELOG.md", encoding="utf-8") as changelog:
        notes = section(changelog.read(), version)
    if not notes:
        sys.exit(f"CHANGELOG.md has no section for {version}")
    sys.stdout.reconfigure(encoding="utf-8")
    print(notes)


if __name__ == "__main__":
    main()
