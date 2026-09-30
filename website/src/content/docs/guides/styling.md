---
title: Styling and states
description: Reusable styles, looks that change on hover, press, focus and selection, and styles that adapt to the window width.
---

## Attributes

Every visual property is an attribute: `bg`, `color`, `radius`, `border`,
`border_width`, `opacity`, `shadow`, `gradient`, `blur`. The
[element reference](/reference/elements/) lists them per element.

```byld
View Main() {
    Box #[bg: 0x1E1E2A, radius: 16, border: 0x3C3C52, border_width: 1,
          shadow: "md", p: 20] {
        Text("A card") #[color: 0xE5E7EB]
    }
}
```

`smooth: 1.0` turns rounded corners into continuous curves (a squircle), the
shape iOS uses for app icons.

## Reusable styles

A `style` value is a named set of attributes. `..name` spreads it into an
element; attributes written after the spread override it.

```byld
View Main() {
    let card = style { bg: 0x1E1E2A, radius: 16, p: 20 }
    let highlighted = card merge style { border: 0x3B82F6, border_width: 2 }

    Column #[gap: 12, p: 24] {
        Box #[..card] { Text("Plain") }
        Box #[..highlighted] { Text("Highlighted") }
        Box #[..card, bg: 0x2A1E1E] { Text("Overridden") }
    }
}
```

`merge` combines two styles into a new one; the right side wins.

## Interaction states

A style can change while its element is hovered, pressed, focused and so on,
with no variable to track and no handler to write:

```byld
View Main() {
    let button = style {
        bg: 0x3B82F6, radius: 10, p: (vertical: 10, horizontal: 18)
        on hover   { bg: 0x2563EB }
        on pressed { bg: 0x1D4ED8, scale: 0.97 }
        on disabled { opacity: 0.4 }
    }

    Button("Continue") #[..button, color: 0xFFFFFF] => {}
}
```

| State | When |
|---|---|
| `on hover` | the pointer is over the element |
| `on pressed` | it is being pressed |
| `on focused` | it has keyboard focus |
| `on disabled` | `disabled: true` |
| `on selected` | `selected: true` |
| `on checked` | a checkbox, toggle or radio button is on |
| `on invalid` | `invalid: true` |

States combine with `+`: `on selected+hover { ... }` applies only when both
hold.

## Responsive styles

`on width >= <breakpoint>` applies while the window is at least that wide.
Breakpoints are declared by the project, not built in:

```toml
# byard.toml
[theme.breakpoints]
md = 640
lg = 1024
```

```byld
View Main() {
    let page = style {
        p: 16, direction: column
        on width >= 640 { p: 32, direction: row }
    }
    Box #[..page, gap: 16] {
        Text("Side by side on wide windows, stacked on narrow ones")
    }
}
```

With the breakpoints above, `on width >= md` reads the same as
`on width >= 640`.

## Gradients, shadows and glass

```byld
View Main() {
    Column #[gap: 16, p: 24] {
        Box #[width: 240, height: 80, radius: 16,
              gradient: (angle: 60deg, from: 0xFF5B8DEF, to: 0xFF9B5BEF)] {}
        Box #[width: 240, height: 80, radius: 16, bg: 0x0A140F,
              gradient: (kind: radial, center: (0.5, 0.0), radius: 1.1,
                         from: 0xFF34D399, to: 0x000E3D2F)] {}
        Box #[width: 240, height: 80, radius: 16, bg: 0xFFFFFF,
              shadow: (y: 10, blur: 24, spread: -2, color: 0x33000000)] {}
    }
}
```

Gradients are linear (the default), `radial` or `conic`. `blur` on an element
blurs whatever is behind it (frosted glass); `backdrop_tint` washes it with a
colour.
