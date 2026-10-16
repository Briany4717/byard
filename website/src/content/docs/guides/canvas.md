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

### A path from data

`for` and `when` work inside a `path` body, so a chart's curve comes straight
from a list:

```byld
View Main() {
    var temps: List<Float> = [20.0, 60.0, 35.0, 80.0, 10.0]
    Canvas #[width: 200, height: 100] {
        path(fill: 0xFF5B8DEF) {
            move(0, 100)
            for i, t in temps { line(i * 50, 100 - t) }
            line(200, 100)
            close()
        }
    }
}
```

The commands inside are checked like written ones, and the mesh is rebuilt
only when the numbers change.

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

Two paths drawn differently (a heart of curves and a star of straight
lines) morph too, when the canvas says `morph_mode: resample`: both outlines
are spaced with the same number of points and lined up, so one shape turns
into the other instead of twisting through itself.

```byld
View Main() {
    Canvas #[width: 120, height: 120, morph_mode: resample,
             morph: 1.0 with anim.ease_in_out(900ms, from: 0.0, repeat: infinite, reverse: true)] {
        path(fill: 0xE8546A) {
            move(60, 100) cubic(20, 72, 12, 40, 36, 30) cubic(48, 25, 58, 32, 60, 42)
            cubic(62, 32, 72, 25, 84, 30) cubic(108, 40, 100, 72, 60, 100) close()
        }
        path(fill: 0xE8B54A) {
            move(60, 18) line(71.2, 46.6) line(101.8, 48.4) line(78.1, 67.9) line(85.9, 97.6)
            line(60, 81) line(34.1, 97.6) line(41.9, 67.9) line(18.2, 48.4) line(48.8, 46.6) close()
        }
    }
}
```

Without `morph_mode`, paths that differ are a `byard check` error naming the
first command that disagrees. With it, both paths still need the same number
of subpaths (a shape with a hole cannot morph into one without).

## When to write a native widget instead

A canvas redraws its commands from byld. For thousands of data points, or
drawing that needs its own GPU pipeline, write a
[native widget](/guides/native-widgets/) in Rust.
