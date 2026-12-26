# RFC-0092: Estela, a studio for icons and drawings

- **Status:** Draft
- **Author(s):** Briany4717
- **Created:** 2026-12-26
- **Last updated:** 2026-12-26
- **Depends on:** RFC-0039 (views drawn in Rust), RFC-0020 and RFC-0037
  (`Canvas` and its filled paths), RFC-0091 (icons drawn from strokes) for the file of a
  family.
- **Extends:** `EventCtx` with `capture_pointer`; Iris's loader, which moves to
  `byard-tools`.

> **Placement:** `docs/rfcs/0092-estela-a-studio-for-icons-and-drawings.md`

---

## Summary

Estela is an app of its own, made with Byard, where what an interface draws is drawn: the
icons of a family, a logo, an illustration, and the motion from one shape to another. The
sheet is a real frame of the engine, so nothing is shown that an app can't show. What comes
out is byld, SVG or a picture.

In Spanish an *estela* is the wake of a ship, or the trail a light leaves in the air. It goes
with a mark made of five lights, and with drawings that move.

The first text of this RFC was for icons and nothing else, with motion left for later. This one
is for drawings in general, and says what of it is built and what is not (§9).

## Motivation

Byard draws an interface, byld describes it, and Iris looks into it. All three take the
pictures in it from somewhere else. A shape for a `Canvas` is worked out by typing numbers. A
`morph` needs two shapes that somebody drew in another app, exported and copied. Byard Icons
are made by typing coordinates in `icons.txt` and running `draw.swift` on a Mac.

The apps that draw well were not made for this. Their gradients, blurs and blends have no
equal in a frame of Byard, so what was drawn has to be drawn again. An icon's strokes are
turned to outlines on the way, and from then on its weight is fixed. Motion is lost, or needs a
player in the app.

If the sheet is the engine, there is nothing to translate.

## Guide-level explanation

The guide has it whole, in [Drawing with Estela](../guide/src/estela.md). In short:

You draw a star, press it twice, pull its points. You put a circle over it and press **Melt
together**: they become one drop, and both can still be moved. You add **A trail**, and nine
fainter ones follow it. You press **New pose**, turn it and paint it another colour, and
`Mod+Enter` goes from one to the other on a spring. `Mod+4` has the view that does that, in
byld, ready to be pasted into an app.

A board that is an icon has the numbers of its family, and the bar under the sheet has it at
the weights from 200 to 700, with its drop lit or not.

## Reference-level explanation

### 1. Two crates

`estela-core` is everything a drawing is: shapes, effects, joints, poses, icons, files and
undo. It has no window, no thread and no system call. It builds for `wasm32`.

`estela` is the app: its views in byld, one controller, and three native views, `Easel` (the
sheet), `Thumb` (a small picture of a board, a layer or a pose) and `LayerPress` (the ground
of a row that can be carried). It depends on `byard`, `byard-tools` and `estela-core`, and on no
part of the inspect protocol, the language server or the code editor.

`byard-tools` has the loader that Iris has, taken out of it. In Iris it starts from the eye. In
Estela it starts from Aurora, until Estela has a mark of its own.

### 2. The document

A document has a palette, the numbers its icons share, and boards. A board is a drawing or an
icon. A colour of the palette has a name and two values, for a light ground and a dark one.

A board has nodes: a shape (rectangle, ellipse, polygon, lobes, drop, path or text) or a group.
A shape stays what it was drawn as. A group may join what it holds: union, subtract, intersect,
exclude, melt, blend or mask. A node has a fill, a line, light round it, an opacity, a turn, and
a list of effects.

Nothing that is drawn is lost by how it is shown. Joints and effects are worked out from the
nodes each time, and **Flatten** is the only thing that makes their result the drawing.

Documents, boards and nodes are behind `Arc`s. A step of undo is the document as it was, which
shares with the next all that did not change.

### 3. Effects

Twelve, in a list on any node: mirror, around, trail, grid, round, grow, melt, trim, taper,
wobble, wave and twist. Each is a function from pieces to pieces, a piece being an outline with
its paint, so any of them follows any other. Curves stay curves. Where an effect has to go by
points, as melt and wobble do, curves are fitted to them again, at a tolerance that comes from
the size of the board.

### 4. Paint

Paint is Byard's own model and no more: a colour, or a ramp of up to eight stops, linear, radial
or conic; a line with ends, corners, dashes and a ramp along it; and light round the outline.
There is no blur, blend mode or picture inside a drawing, because a `Canvas` has none.

### 5. The file

An `.estela` file is TOML with one line for a node, in the order they are drawn, with short
numbers. What has its usual value is not written. Written, read and written again, it is the
same to the byte. A file of RFC-0091's is opened, edited and written as one, and Estela says
what of a drawing does not fit in it. An SVG is read as shapes: its strokes stay strokes, and
what has no equal is named and left out.

A file is written beside itself first and then put in its place. What has not been saved is kept
in the app's own folder every few seconds, and offered at the next start.

### 6. Motion

A pose is what is different from the drawing: for each node, the values that changed. The way
through the poses is a list of steps, each with a time and a curve, or a spring. Two paths with
different numbers of points can be a pose of one another: each gets a point where only the other
has one, and both start from the ones that keep the way short.

### 7. As byld

A board comes out as a view with a `Canvas`. What an effect or a joint makes comes out as the
paths it makes, and what is a ramp along a line as the parts of that line.

A node that only moves, turns, grows or fades from a pose to the next is moved whole, with one
number `with` a spring or a curve, which costs the app no new mesh. One whose shape changes is
a canvas with both shapes and one number that says how far it is.

The tests put this byld through the real compiler and engine and compare the frame with the
sheet's, at rest and in a pose.

### 8. What it needed of the engine

- **`EventCtx::capture_pointer`.** A view drawn in Rust got no moves once the pointer left it,
  so a drag that ended over a panel never ended.
- **A native view is drawn where it was scrolled to.** Inside a `ScrollView` it was drawn where
  it had been laid out. The pictures of a long list were not there.

Two more were found and are not changed here. `stroke_gradient` on a path is said by the guide
to go along the line and goes across its box. A hit target inside a `ScrollView` that is itself
inside something with a `translate` is cut at the wrong place.

### 9. What is built

All of the above, for Linux, macOS and Windows, with `estela export` to do without a window what
**Export** does. Not built:

- An icon of its own, and with it a place in the release archives and a `byard estela` command.
- The picker of icons in Iris, and the way from Iris to here.
- What RFC-0091 adds to the engine: `VectorIcon` with a weight and a drop from one field.
  Estela reads and writes the file, works out every weight and exports each as SVG, so a family
  can be drawn in it before that.
- A picture under the sheet to trace.
- Reading a file again when something else changes it.
- **Estela in a page.** `byard build --web` refuses an app with a controller or a native view of
  its own, and Estela is both. `estela-core` builds for it. The `byard` crate does not, and it is
  what an app's Rust is written against, so this is a change to RFC-0082 and not to Estela.

## Drawbacks

- A third app to keep: its texts, its chapter and its tests.
- Drawing tools are judged against Figma's and Illustrator's. This one has no pictures, no
  blend modes, no shared documents and no plugins.
- The byld of a drawing with many effects is long. It is a drawing, as an SVG is, and is not
  meant to be edited by hand.

## Rationale and alternatives

**A mode of Iris.** Iris opens a project and is about its code. Its window has a tree, problems,
a debugger, a language server and a question about trusting the folder. None of that is for
somebody who draws, and a drawing may have no project at all.

**A plugin of Iris.** RFC-0088 gives a panel no Rust and no key that has `Mod`. Melting outlines
would be a program run anew for each step of a drag.

**Icons only.** It was the first idea here. The tools, the snapping, the undo and the files are
the same for a drawing, and what is only of icons, weights and a drop, is a small part of the
whole. A studio for icons alone would be left the first time somebody needs an empty state or a
logo that moves.

**A format of its own for motion, with a player.** It is what Rive and Lottie do. Here the player
is the app, which has springs, themes and reactivity already, and a drawing can follow any `var`.

## Prior art

- **SF Symbols** previews an icon at every weight and leaves the drawing to another app.
- **Rive** draws and animates in one place, which this learns from.
- **Figma** has the shortcuts and the snapping that hands know, and Estela keeps to them.
- **Cavalry** and **Illustrator** have effects as a list on a layer.

## Resolved questions

### Q1, what is drawn on the sheet

**Options.** (a) A renderer for drawing, and an export that comes near. (b) The engine.

**Resolution: (b).** What it can't draw can't be drawn, and that is shown while there is time to do
something about it.

### Q2, does it write on its own or when saved

**Options.** (a) `Mod+S`. (b) Each edit, when the hand lets go.

**Resolution: (a).** A drawing is tried in ways nobody wants in a file, and a commit is for when
it is right. Nothing is lost in between, since what is not saved is kept apart. The folder that
follows a drawing is written with it.

### Q3, do effects change the drawing

**Options.** (a) They are done once, as in most apps. (b) They stay a list.

**Resolution: (b).** The number of a trail or the radius of a melt is found by trying. **Flatten**
does (a) for whoever wants it.

### Q4, how much of a pose is kept

**Options.** (a) A whole copy of the drawing. (b) What is different.

**Resolution: (b).** A colour changed in the drawing changes in the poses that did not say
another.

## Future possibilities

- `VectorIcon` with the weights and the drop of RFC-0091.
- Poses that follow a state: hover, pressed, on. The byld is a `match` away from it.
- Opening the `Canvas` of a view from Iris, for those with no loops and no state.
- Families and drawings to share, as packages.
