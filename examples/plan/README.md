# Plan

A floor plan you can furnish: five rooms of a flat, drawn in ink on paper, and
the furniture in them. All of it is Byld; the Rust half only opens the window.

```bash
cargo run -p plan
```

Drag a piece of furniture to move it. It snaps to 5 cm and stays inside the
outer walls, and its measurements follow it. The buttons on the right make it
wider or deeper by 10 cm, or turn it a quarter about its centre; the figure
that changed prints in amber and dries back to ink. The rail's second tool
adds more furniture. Ctrl+Z (Cmd+Z on a Mac) undoes, and Save keeps the plan
for the next run in the app's `Store`.

Or draw it to a PNG without opening a window, just after the sofa is made
10 cm wider:

```bash
cargo run -p plan -- --shot plan.png
```

Or follow the view while editing it:

```bash
cargo run -p plan -- --dev
```

## What it is made of

- `src/main.byd`, in four parts:
  - the flat as data: rooms as rectangles in centimetres, from which the
    areas and "which room is this in" are worked out;
  - the plan: walls, windows, doors and fittings on one canvas, the furniture
    as boxes placed with `translate`, and the selection's brackets and
    dimension lines on a canvas of their own;
  - the measurement tags, each a canvas shape whose fill prints fresh when
    its figure changes;
  - the panel and the rail.
- `src/lib.rs` and `src/main.rs`: the window, a shot and `--dev`.
