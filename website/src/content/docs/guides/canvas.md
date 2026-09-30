---
title: Drawing with Canvas
description: Draw shapes, paths, arcs, gradients and text, and morph one shape into another.
---

A `Canvas` is an element you draw into with commands. It has a fixed size;
inside it, coordinates are logical pixels from its top-left corner.

```byld
View Main() {
    var percent = 62
    Canvas #[width: 120, height: 120] {
        arc(cx: 60, cy: 60, r: 48, start: 135deg, sweep: 270deg,
            stroke: 0xFF1D2947, stroke_width: 12, cap: round)
        arc(cx: 60, cy: 60, r: 48, start: 135deg, sweep: 270deg * percent / 100,
            stroke: 0xFF3B82F6, stroke_width: 12, cap: round)
        text("{percent}%", x: 60, y: 66, color: 0xFFE8EEF9, size: 22, align: center)
    }
}
```

## Commands

| Command | Draws |
|---|---|
| `rect(x:, y:, w:, h:, radius:)` | a rectangle, optionally rounded |
| `circle(cx:, cy:, r:)` | a circle |
| `arc(cx:, cy:, r:, start:, sweep:)` | part of a circle |
| `line(x1:, y1:, x2:, y2:)` | a straight line |
| `ngon(...)` | a regular polygon |
| `bezier(...)` | a cubic curve |
| `path { ... }` | any outline, from `move`, `line`, `cubic`, `quad` and `close` |
| `text("...", x:, y:)` | text |

Every shape takes paint parameters: `fill`, `stroke`, `stroke_width`, `cap`
(`butt`, `round`, `square`), `join` (`miter`, `round`, `bevel`), and
gradients (`stroke_gradient`, `fill_gradient`). A `path` also takes
`winding: nonzero` or `even_odd`.

## Filled paths

```byld
View Main() {
    Canvas #[width: 240, height: 120] {
        path(fill: 0xFF3B82F6) {
            move(0, 120)
            line(0, 80)
            cubic(60, 20, 120, 100, 180, 40)
            line(240, 60)
            line(240, 120)
            close()
        }
    }
}
```

This is how an area chart is drawn: a curve closed along the bottom edge,
filled with a gradient that fades downward.

## A canvas that fits its card

A canvas needs a size, and a card in a real layout does not know its own
until it is laid out. `on measure` hands the card its size, and the canvas is
drawn from it:

```byld
View Main() {
    var w = 0.0
    Column #[p: 16, grow: 1] {
        on measure => { w = it.w }
        Canvas #[width: w - 32.0, height: 80] {
            line(x1: 0, y1: 40, x2: w - 32.0, y2: 40, stroke: 0xFF3B82F6, stroke_width: 2)
        }
    }
}
```

`on measure` runs only when the size actually changes, so a still window is
still.

## Morphing and fusing shapes

A `Canvas` with `morph:` blends between two shapes written with the same
commands, and `fuse:` melts nearby shapes together like liquid. Both are
paint attributes and animate with `with`. The `shape_morph` and
`organic_fusion` examples in the repository show each.

## When to write a native widget instead

A canvas redraws its commands from byld. For thousands of data points, or
drawing that needs its own GPU pipeline, write a
[native widget](/guides/native-widgets/) in Rust.
