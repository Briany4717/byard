---
title: byard.toml
description: Every key a project manifest accepts.
---

`byard.toml` describes a project or a package. Unknown top-level tables are
ignored with a warning, so a manifest written for a newer Byard still loads.
Inside `[dependencies]`, `[http]`, `[dev]` and a typography token, an unknown
key is an error, so a typo there is never silently ignored.

## `[project]`

| Key | Type | Default | Meaning |
|---|---|---|---|
| `name` | string | the folder's name | The project's name. It also decides where persistent storage lives. |
| `entry` | string | `"main.byd"` | The `.byd` file the program starts from, relative to `byard.toml`. |
| `icon` | string | none | A picture for the window, the taskbar and, once bundled, the Dock: `"assets/icon.png"`. It has to exist. |

## `[bundle]`

How the app is named once packaged with [`byard bundle`](/reference/cli/#byard-bundle).
Every key is optional; an unknown key is an error.

| Key | Type | Default | Meaning |
|---|---|---|---|
| `name` | string | the project's name | The name the system shows for the app. |
| `id` | string | `local.byard.<name>` | The reverse-DNS identifier the system keeps the app's settings under, like `"com.example.sky"`. Set it before shipping. |
| `version` | string | `"0.1.0"` | The version the package reports. |

## `[package]`

A package (a library of views, fonts and a theme for other projects) has
`[package]` instead of `[project]`.

| Key | Type | Meaning |
|---|---|---|
| `name` | string | The name dependents use: `use brand as b`. |
| `version` | string | The version published to a registry, like `"0.1.0"`. |

## `[dependencies]`

Each entry is one package, from one of three sources:

```toml
[dependencies]
brand   = { path = "../brand" }
widgets = { git = "https://example.com/widgets.git", tag = "v1.2.0" }
charts  = { registry = "https://registry.example", version = "0.3" }
```

| Source | Keys |
|---|---|
| Local folder | `path` |
| Git | `git`, and exactly one of `tag` or `rev` (an unpinned git source is an error) |
| Registry | `registry` (a directory, or an `http://` or `https://` URL), `version` (a requirement) |

A registry `version` is a requirement, with Cargo's rules:

| Requirement | Accepts |
|---|---|
| `"0.3"`, `"^0.3"`, `"0.3.0"` | any `0.3.x` |
| `"^1.2"` | `1.2.0` up to, not including, `2.0.0` |
| `"~1.2"` | any `1.2.x` |
| `"=1.2.3"` | only `1.2.3` |
| `">=1.2, <1.5"` | comparators, combined |

`byard get` picks the highest versions that satisfy every requirement and
writes `byard.lock`; `byard add` does both for one dependency. `byard check`
and `byard dev` build from the lock and never contact a registry.

## `[assets.fonts]`

Font families the project ships, by name:

```toml
[assets.fonts]
Display = "fonts/SpaceGrotesk-Variable.ttf"
Body    = "fonts/Manrope-Variable.ttf"
```

The name is what `font:` and typography tokens use. Variable fonts answer to
every weight on their axis. A package's fonts are addressed as
`"package/Family"`.

## `[assets.vectors]`

| Key | Type | Meaning |
|---|---|---|
| `include` | list of strings | SVG files `byard build` must bake even though no `VectorIcon("literal")` names them (for icons chosen at runtime). |

## `[theme]`

| Key | Type | Meaning |
|---|---|---|
| `name` | string | The theme's name. |
| `extends` | string | A dependency whose theme this one starts from, or `"byard-base"` (the built-in theme, the default). |
| `scheme` | `"light"`, `"dark"` or `"system"` | The scheme the app starts in; `"system"` follows the operating system's appearance. |
| `transition` | number (ms) | How long a scheme change cross-fades. `0` switches instantly. |
| `seed` | `"#RRGGBB"`, or `{ image = "path" }` | Derives the full light and dark colour systems from one colour, or from the dominant colour of a PNG or JPEG (relative to `byard.toml`). Explicit `[theme.color.*]` values still win. |

### `[theme.color.light]`, `[theme.color.dark]`

Colour tokens, `name = "#RRGGBB"`. Names may be written in `snake_case`
(`on_surface`) or `camelCase`; views read them in `camelCase`
(`t.onSurface`). See [Theme tokens](/reference/theme-tokens/).

### `[theme.typography]`

Type styles, each an inline table:

```toml
[theme.typography]
display  = { size = 88, family = "Display", weight = "light" }
body     = { size = 15, family = "Body" }
caption  = { size = 12, weight = 500, tracking = 0.4, line_height = 16 }
```

| Field | Type | Meaning |
|---|---|---|
| `size` | number | Required. Logical pixels. |
| `family` | string | A family from `[assets.fonts]`. |
| `weight` | string or number | `thin`, `regular`, `medium`, `bold`, or `100` to `900`. |
| `tracking` | number | Letter spacing. |
| `line_height` | number | Line height in logical pixels. |

### `[theme.shape]`

Corner radii by name, `cornerMd = 12`.

### `[theme.breakpoints]`

Widths, in logical pixels, that `on width >= name` compares against:

```toml
[theme.breakpoints]
md = 640
lg = 1024
```

There are no built-in breakpoints: a design system declares its own.

## `[http]`

| Key | Type | Meaning |
|---|---|---|
| `base_url` | string | What `http.get("/path")` resolves against. Must start with `http://` or `https://`. |
| `hosts` | table | Named origins: `http.get("air:/path")` goes to the one named `air`. |

```toml
[http]
base_url = "https://api.open-meteo.com"

[http.hosts]
air = "https://air-quality-api.open-meteo.com"
```

A request to a name that is not declared fails with `unknown_host` in the
view's `err` arm, rather than going anywhere.

## `[native_views]`

The elements the app draws in Rust (see [Native widgets](/guides/native-widgets/)).
`byard check`, `byard dev` and the editor cannot link the app's Rust, so the
manifest tells them what each element takes:

```toml
[native_views.Map]
lat = "float"
lon = "float"
zoom = { type = "float", layout = true }
pin = "color"
```

Types: `int`, `float`, `bool`, `str`, `color`, `vec2`, `floats`. `layout = true`
marks a property that can change the element's size. The tools check the
properties and draw a faint panel where the element would be; the app refuses
to start if a declaration stops matching the view it registers.

## `[dev]`

Settings for `byard dev` only; a shipped app ignores them.

| Key | Type | Default | Meaning |
|---|---|---|---|
| `frame_budget` | duration string | the display's refresh | The frame time the statusline and HUD measure against: `"8ms"`, `"16.7ms"`, `"8300us"`. |
| `hud` | bool | `false` | Start with the in-window performance HUD open. |
| `statusline` | bool | `true` | Print the one-line frame summary in the terminal. |
