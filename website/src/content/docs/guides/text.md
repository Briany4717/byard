---
title: Text and fonts
description: Set text with type styles, weights, your own fonts and wrapping.
---

```byld
View Main() {
    Column #[gap: 8, p: 24, width: 320] {
        Text("Heading") #[size: 28, weight: bold]
        Text("A long paragraph wraps at the width of its parent, and lines: 2 cuts it after two lines.")
            #[size: 15, color: 0x9AA8C2, lines: 2]
        Text("Centred") #[align: center]
    }
}
```

| Attribute | Meaning |
|---|---|
| `size` | Size in logical pixels. |
| `weight` | `thin`, `regular`, `medium`, `bold`, or a number from `100` to `900`. |
| `color` | Text colour. |
| `font` | A family declared in `byard.toml`. |
| `typo` | A theme type style, which sets size, weight, tracking and family at once. |
| `lines` | The most lines to show. |
| `wrap` | `false` keeps the text on one line. |
| `align` | Alignment inside the text's box. |

## Type styles

Prefer theme type styles to loose sizes: `Text("Title") #[typo: t.titleLarge]`
keeps every screen on one scale, and the scale can change in one place. See
[Themes](/guides/themes/).

## Your own fonts

Declare families in `byard.toml` and use them by name:

```toml
[assets.fonts]
Display = "fonts/SpaceGrotesk-Variable.ttf"
Body    = "fonts/Manrope-Variable.ttf"
```

```byld nocheck
View Main() {
    Column #[gap: 4, p: 24] {
        Text("72°") #[font: "Display", size: 96, weight: 700]
        Text("Partly cloudy") #[font: "Body", size: 16]
    }
}
```

A variable font answers to every weight on its axis, so `weight: 650` is a
real weight, not the nearest of four. The same font is used to measure and to
draw text, so a line is never laid out at one width and drawn at another.

## Numbers in text

`{value:.N}` shows a number with `N` decimals: `"{temp:.0}°"` reads `21°`,
`"{price:.2}"` reads `3.50`.
