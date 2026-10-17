---
title: Themes and dark mode
description: Give an app a colour system, a type scale and shapes, derive them from one colour, and switch between light and dark.
---

A theme is the design system of an app: colours for both schemes, a type
scale, corner radii and breakpoints. Views read it by name, so changing the
theme restyles the whole app.

## Reading the theme

```byld
View Main() {
    inject Theme as t
    Column #[bg: t.background, p: 24, gap: 12, grow: 1] {
        Text("Settings") #[typo: t.headline, color: t.onBackground]
        Box #[bg: t.surfaceContainer, radius: t.cornerLg, p: 16] {
            Text("Every colour here comes from the theme") #[typo: t.body, color: t.onSurface]
        }
    }
}
```

The full list of tokens is in [Theme tokens](/reference/theme-tokens/).

## A palette from one colour

```toml
[theme]
seed = "#E11D48"
```

`seed` derives every colour token, for light and dark, from one colour: the
tones are computed in OKLCH, and each colour's contrast with its `on` pair is
checked. Any colour you also write under `[theme.color.light]` or
`[theme.color.dark]` wins over the derived one.

The seed can come from a picture instead, such as your logo or a photo:

```toml
[theme]
seed = { image = "brand.png" }
```

The seed is the picture's dominant colour: the most common colour, weighted
by how colourful it is, so a small orange logo on a large grey background
still gives an orange theme. The same image gives the same theme on every
machine. PNG and JPEG are read, relative to `byard.toml`, and a missing or
broken file is an error naming it. While `byard dev` runs, replacing the file
moves the palette at once.

## Your own values

```toml
[theme]
scheme = "dark"

[theme.color.dark]
background = "#0A0F1E"
primary    = "#7CC4FF"

[theme.typography]
headline = { size = 28, family = "Display", weight = "regular" }

[theme.shape]
cornerLg = 22
```

## Light and dark

`scheme` picks the starting scheme: `"light"`, `"dark"`, or `"system"` to
follow the operating system's appearance, as it is when the app opens and
whenever the user changes it. A view switches it by assigning `t.dark`:

```byld
View Main() {
    inject Theme as t
    Button(t.dark ? "Light mode" : "Dark mode") => t.dark = !t.dark
}
```

With `[theme] transition = 300`, every themed colour cross-fades over 300 ms
instead of switching at once.

## Sharing a theme

A package can ship a theme (and its fonts); a project adopts it with
`[theme] extends = "brand"`, then overrides what it needs. See
[Packages](/guides/packages/).

## Tints of a token

A translucent version of a theme colour follows the theme, where a hex of its
own would not:

```byld
Box #[bg: t.primary.alpha(0.16), border: t.primary, border_width: 1]
```
