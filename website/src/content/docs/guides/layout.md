---
title: Layout
description: Arrange elements with Column, Row, Grid and ZStack, and control their size, spacing and alignment.
---

Byard lays out with flexbox and grid. A `Column` stacks its children
vertically, a `Row` horizontally; both take the same attributes.

```byld
View Main() {
    Column #[p: 24, gap: 12] {
        Text("Title") #[size: 24]
        Row #[gap: 8, align: center] {
            Box #[bg: 0x3B82F6, width: 40, height: 40, radius: 8] {}
            Text("A row, vertically centred")
        }
    }
}
```

## Size

| Attribute | Meaning |
|---|---|
| `width`, `height` | A fixed size in logical pixels. |
| `grow` | How much of the leftover space this child takes, relative to its siblings. `grow: 1` fills. |
| `basis` | The size a child starts from before growing or shrinking. |

Without a size, an element is as big as its content. `Spacer #[grow: 1]`
pushes its siblings apart:

```byld
View Main() {
    Row #[p: 16] {
        Text("Left")
        Spacer #[grow: 1]
        Text("Right")
    }
}
```

## Spacing

`gap` spaces children. `p` pads inside an element and `m` spaces outside it.
Both take one value, a pair, or named sides:

```byld
View Main() {
    Column #[gap: 8] {
        Box #[p: 16] { Text("16 on every side") }
        Box #[p: (vertical: 8, horizontal: 20)] { Text("8 and 20") }
        Box #[p: (top: 4, bottom: 12)] { Text("top and bottom only") }
        Box #[pt: 4, pl: 12] { Text("one side at a time") }
    }
}
```

## Alignment

`align` places children across the main axis (horizontally in a `Column`,
vertically in a `Row`): `start`, `center`, `end`, `stretch`. `justify`
distributes them along it: `start`, `center`, `end`, `between`, `around`,
`evenly`.

## Grid

```byld
View Main() {
    Grid #[columns: "1fr 1fr 1fr", gap: 8, p: 16] {
        Box #[bg: 0x1E293B, height: 60] {}
        Box #[bg: 0x1E293B, height: 60, col_span: 2] {}
        Box #[bg: 0x1E293B, height: 60] {}
    }
}
```

`columns` and `rows` take track lists: fixed pixels, `fr` fractions and
`auto`. A child picks its cell with `col`, `row`, and spans with `col_span`,
`row_span`.

## Layers

`ZStack` draws its children on top of each other, in order; the last is on
top. For content above everything else (dialogs, menus, tooltips), use an
[Overlay](/guides/overlays/).

## Responsive layout

A style block can change layout above a width. See
[Styling and states](/guides/styling/#responsive-styles).

## Moving without relayout

`translate`, `scale`, `rotate` and `opacity` are paint attributes: they move
or fade an element without moving anything else, and they animate cheaply.

A transform carries everything inside the element with it: a rotated card
turns its labels, and a button inside it is pressed where it is drawn.
`Text` takes the same attributes. Scaled text is shaped at the size it is
drawn, so it stays sharp; rotated text is drawn upright and the picture
turned, which costs one offscreen pass for that frame.

```byld
View Main() {
    var angle = 0
    Column #[p: 40, gap: 30] {
        Button("Tilt") => angle = angle + 15
        Box #[width: 220, height: 90, bg: 0x1C2430, radius: 14, p: 16,
              rotate: angle * 1deg, origin: center] {
            Text("Turns with its card") #[color: 0xE7ECF2]
        }
        Text("Turned on its own") #[width: 160, rotate: -8deg, origin: center]
    }
}
```

`origin: center` is the middle of the element's box. A `Text` is as wide as
its parent offers, so give it a `width` when it should turn about the middle
of its words.
