# Releasing

What it takes to publish a version of Byard. The steps that need a crates.io
token or push a tag are done by hand.

## Pre-releases

A pre-release is a numbered build for people to try, such as a beta. It goes to a GitHub
release only, not to crates.io, where a version can be yanked and never removed.

1. In a pull request, set the version in `Cargo.toml` (`[workspace.package]` and the internal
   crates in `[workspace.dependencies]`) to one with a suffix, such as `0.2.0-beta.2`. Run
   `cargo update --workspace` here and in `fuzz/`, and give the version a section in
   `CHANGELOG.md` under `[Unreleased]`, with its link at the foot.
2. Merge, then tag the merge on `main` and push the tag:

   ```sh
   git tag -a v0.2.0-beta.2 -m "Byard 0.2.0-beta.2"
   git push origin v0.2.0-beta.2
   ```

The `Release` workflow refuses a tag that is not the workspace's version or a version with no
notes. It builds the module for the web first, then `byard`, which carries that archive's
checksum, `byld-lsp` and Iris for Linux, macOS and Windows, Iris's `.deb` (`ci/deb.sh`) and its
Windows installer (`ci/iris.iss`), the VS Code extension and the
guide, and publishes them with their checksums as a pre-release whose text is
the version's notes followed by `ci/release-readme.md`, what a person trying it is told. The
binaries are not signed. A pull request that changes the workflow, and a run started by hand
from the Actions tab, build all of it and publish nothing.

A published pre-release is not replaced: a fix is the next number. A tag whose run failed
before the release was created published nothing, so it can be deleted and pushed again on the
commit that fixes it:

```sh
git tag -d v0.2.0-beta.2
git push origin :refs/tags/v0.2.0-beta.2
```

## Before

- `main` is green on all three platforms.
- Nothing waits on swash. Its variation-coordinate leak (dfrg/swash#149) is
  worked around in Byard's own code, so a published `byard` draws variable
  fonts correctly with whatever swash crates.io resolves. Watch the canary,
  `cargo test -p byard-core swash_still_leaks_variation_coordinates`. The
  `swash canary` workflow runs it every Monday against the newest swash on
  crates.io: when it fails, swash has fixed the leak, and its message says what
  to remove.
- The workspace version in `Cargo.toml` (`[workspace.package]` and the
  internal crates in `[workspace.dependencies]`) is the one being released.
- `CHANGELOG.md` has the version and its date under `[Unreleased]`, and the
  links at the bottom point at the new tag.
- Every crate packages and builds from its archive:

  ```sh
  cargo package --locked -p byard-macro -p byard-shared -p byard-dbus -p byard-core -p byard-compiler -p byard-web -p byard-project -p byard-platform -p byard-inspect-protocol -p byard-inspect -p byard-desktop -p byard-cli -p byard -p byld-channel -p byld-lsp
  ```

  CI runs the same with `--no-verify`.

## Resource budgets

`ci/budgets.toml` holds the ceilings CI enforces (idle wakes, first frame,
binary size, benchmarks, Stockroom, `byard check`, and `[memory]`). Lowering a
ceiling needs no ceremony. Raising a ceiling is only done on purpose, in a
pull request whose description states the old value, the new value, and why the
regression is worth it, and updates the comment and date in `ci/budgets.toml`.

## Publish

A version published to crates.io has no suffix. Its tag also runs the `Release` workflow, which
makes the GitHub release.

Dependencies first. Each one has to be on crates.io before the next can
resolve it:

```sh
cargo login
cargo publish -p byard-macro
cargo publish -p byard-shared
cargo publish -p byard-dbus
cargo publish -p byard-core
cargo publish -p byard-compiler
cargo publish -p byard-web
cargo publish -p byard-project
cargo publish -p byard-platform
cargo publish -p byard-inspect-protocol
cargo publish -p byard-inspect
cargo publish -p byard-desktop
cargo publish -p byard-cli
cargo publish -p byard
cargo publish -p byld-channel
cargo publish -p byld-lsp
```

Then tag and push:

```sh
git tag -a v0.1.0 -m "Byard 0.1.0"
git push origin v0.1.0
```

The workflow makes the GitHub release from the tag, with that version's CHANGELOG section as
its notes.

## After

`cargo install byard` on a clean machine, `byard new hello`, `cd hello`,
`byard dev`. That is the path the README promises, so it is the one to try.

## The website

`site/` is the home page and `ci/site.py` builds the whole site: the home page, the guide of the
main branch under `guide/dev/`, and the guide of every `v<version>` tag under `guide/<version>/`,
each built from its own tag, so a release keeps the documentation it shipped with. `guide/latest/`
is a copy of the newest release, a pre-release only while there is no other. The version picker in
the guide and the list on the home page read `versions.json`, which the build writes. Nothing here
needs editing when a release is made.

The Site workflow publishes it to GitHub Pages when `main` changes and after a Release run that
published a tag. A tag cannot deploy to Pages itself, which is why it waits for the Release run.
On a pull request it only builds. To build it by hand, install `mdbook` 0.5.4, fetch the tags and
run `python3 ci/site.py <a folder that does not exist yet>`.

One time, by hand: in the repository's Settings, Pages, set the source to GitHub Actions. A custom
domain is set there too and needs no change to the site, whose links are all relative. A tag whose
guide does not build fails the run and the site is not replaced.

## VS Code extension

The extension in `editors/vscode` is published on its own tag, `vscode-v<version>`,
to the VS Code Marketplace and to Open VSX, as the publisher `byard`. CI builds
and packages it, so no one needs npm to release.

One time, by hand:

1. Create the publisher `byard` at marketplace.visualstudio.com/manage, and an
   Azure DevOps personal access token with the scope Marketplace, Manage
   (organization: all accessible organizations). Add it to the repository
   secrets as `VSCE_PAT`.
2. Sign in at open-vsx.org, create an access token and run
   `npx ovsx create-namespace byard -p <token>`. Add the token as `OVSX_PAT`.

A step whose secret is missing is skipped with a warning, so the workflow can
be tried with one registry first.

A release:

1. Set `version` in `editors/vscode/package.json` (and in its
   `package-lock.json`) and add the version to `editors/vscode/CHANGELOG.md`.
2. Merge, then tag and push: `git tag vscode-v0.1.0 && git push origin vscode-v0.1.0`.

The workflow refuses a tag that does not match `package.json`, packages one
`.vsix`, and publishes that file to both registries. The `.vsix` is also kept as
a workflow artifact.
