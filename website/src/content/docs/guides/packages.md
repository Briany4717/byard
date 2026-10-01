---
title: Packages
description: Share views, fonts and a theme between projects, from a folder, a git repository or a registry.
---

A package is a project whose manifest says `[package]` instead of
`[project]`. It can hold views, fonts and a theme: a whole design system.

```toml
# brand/byard.toml
[package]
name = "brand"
version = "0.1.0"

[assets.fonts]
Display = "fonts/Display.ttf"

[theme]
name = "brand"

[theme.color.light]
primary = "#123456"

[theme.typography]
headline = { size = 30, family = "Display", weight = "bold" }
```

## Using one

```toml
# app/byard.toml
[dependencies]
brand = { path = "../brand" }

[theme]
extends = "brand"
```

```byld nocheck
use brand as b

View Main() {
    inject Theme as t
    Column {
        Text("Themed") #[typo: t.headline, color: t.primary]
        b.Badge()
        Text("In the package's font") #[font: "brand/Display"]
    }
}
```

- `use brand as b` imports the package's views, called as `b.Badge()`.
- `extends = "brand"` starts the app's theme from the package's; anything the
  app declares on top overrides it.
- A package's fonts resolve relative to the package, and are addressed as
  `"brand/Display"`. The app ships no copy.

## Sources

| Source | Manifest |
|---|---|
| A folder | `brand = { path = "../brand" }` |
| Git | `brand = { git = "https://…", tag = "v1.0.0" }` (or `rev = "…"`) |
| A registry | `brand = { registry = "https://registry.example", version = "0.1" }` |

A git source must be pinned to a tag or a commit. `byard get` fetches every
dependency and writes `byard.lock` with a checksum of each; `byard add`
adds one and locks it.

## Versions

A registry dependency names a version requirement, not a version: `"0.1"`
accepts any `0.1.x`, following Cargo's rules (see the
[manifest reference](/reference/manifest/#dependencies)). `byard get` picks
the highest version that satisfies every requirement in the project and its
packages, and pins it in `byard.lock`.

- **The lock is kept while it still fits.** Running `byard get` again with
  nothing changed contacts no registry. Adding a dependency keeps the others
  at the versions they were locked to.
- **When nothing fits, it says why.** Two packages asking for incompatible
  versions of a third is an error that names both requirements, followed by
  the versions published:

  ```text
  no set of versions satisfies every requirement:
  Because there is no version of forecast in >1.0.0, <2.0.0 and forecast 1.0.0
  depends on units >=0.3.0, <0.4.0, forecast >=1.0.0, <2.0.0 depends on
  units >=0.3.0, <0.4.0.
  And because app 0.0.0 depends on forecast >=1.0.0, <2.0.0 and app 0.0.0
  depends on units >=0.2.0, <0.3.0, app 0.0.0 is forbidden.
  forecast: published 1.0.0
  units: published 0.2.0, 0.3.0
  ```

- **One name, one package.** A project has one version of each package, and
  one source for it.

`byard add weather --registry https://registry.example` adds the dependency
with `^` the newest version published, then locks it.

## Publishing

```sh
byard publish ./brand --registry ../registry
```

Publishing writes a deterministic archive: the same package always produces
the same bytes, and the lock pins the same checksum whether the package came
from a folder or the registry. A version, once published, cannot change.

A registry is a directory: `index.toml` and the archives it names. Any static
file server over that directory is a registry over HTTP. To try one locally:

```sh
byard publish ./brand --registry /tmp/registry
python3 -m http.server 8765 --directory /tmp/registry
```

then depend on `{ registry = "http://127.0.0.1:8765", version = "0.1" }`.

A published package can depend only on other registry packages: a path or a
git checkout means nothing to whoever installs it.
