# RFC-0086: Colours over a theme

- **Status:** Draft
- **Author(s):** Briany4717
- **Created:** 2026-12-24
- **Last updated:** 2026-12-24
- **Depends on:** RFC-0022 (the theme at run time), RFC-0016 (animated token
  transitions).
- **Extends:** the injected `Theme`, and the built-in `window`.

> **Placement:** `docs/rfcs/0086-colours-over-a-theme.md`

---

## Summary

A program can put colours over those of its theme while it runs, one map for
each scheme:

```byld
t.darkColors = ["surface": "#2E3440", "primary": 0x88C0D0]
```

Every token follows, with the cross-fade the theme has for a change of scheme.
`[:]` puts them away. `window.system_dark` says what the system asks for.

## Motivation

An app whose theme is chosen by whoever uses it cannot be written. The colours of
`byard.toml` are read when the app is built, and all it can change while it runs
is `t.dark`. An editor with themes in files, or an app that lets you choose its
accent, would have to pass every colour by hand to every view and lose what the
theme gives for nothing: the controls that read it, the fade, and the checks.

## Reference-level explanation

### 1. The two maps

`lightColors` and `darkColors` are members of the injected `Theme`. Both are
`Map<Str, _>`, they are `[:]` until the program writes one, and both can be read
and bound.

- A key is a token's name, as `byard.toml` writes it (`on_surface`) or as a view
  does (`onSurface`).
- A value is text, `"#RRGGBB"` or `"#RGB"`, or a whole number, `0xRRGGBB`. It has
  no alpha, since a token has none.
- Writing a map replaces the one before it, whole.
- A token that is not in the map is the theme's own, of that scheme.
- A name the theme does not declare, and a value that is no colour, are left
  out. The maps come from files, and a file written for a later version of an
  app has names this one does not know.

There are two and not one because the scheme may change on its own, when the
theme follows the system. What is to be shown then is already there.

What the engine draws by itself in a colour of the theme takes these too: a
window's background, text with no `color`, the controls, the scrim of an
`Overlay` and the lights of RFC-0085.

### 2. The change

A write is seen in the next frame. If the theme has a `transition`, all the
tokens go from what they look like to their new colours in that time. A second
write half way through starts from the picture, and so does a flip of `t.dark`.
A write and a flip in one action are one change.

What a program writes before its first window is drawn, as its views appear or while
it has none yet, is no change: the window opens in those colours, and nothing fades.

The maps are kept when the theme is loaded again in `byard dev`.

### 3. The system's scheme

`window.system_dark` is a `Bool` that follows the system's appearance, whether
the theme does (`scheme = "system"`) or not. An app that lets you choose among
light, dark and the system's writes it to `t.dark` when that is the choice.

### 4. The cost

A program that writes no colours looks up an empty map for each token it reads.
One that does pays for the tokens in the map once for each write. No element is
made again and no layout is computed twice.

## Drawbacks

- A map is checked by its type and not by its names. A name with a mistake in a
  literal does nothing, and nothing says so.
- Only colours. A type style or a shape cannot be changed while an app runs.

## Rationale and alternatives

**Palettes in `byard.toml`**, chosen by name. They would be checked, and an app
could not take one from who uses it.

**One write for the whole theme**, colours, type and shapes. A type style changes
layout, and nobody has asked for it. The maps leave room for it.

**A function, `t.setColors(…)`.** The theme has no functions, and a value can be
read back and bound.

## Prior art

- **CSS custom properties**, set on the root element: the same idea, with no
  fade unless each property asks for one.
- **Flutter's `AnimatedTheme`** goes from one `ThemeData` to another. It builds
  every widget below it again for each frame.
