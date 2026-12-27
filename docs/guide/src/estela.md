# Drawing with Estela

Estela is Byard's studio for icons and drawings. You draw on a sheet that the engine itself
paints, so what you see is what an app shows, and what comes out is a byld view, an SVG or a
picture. It is a Byard app too.

![A drawing open in Estela, with one of its layers chosen](estela/window.png)

It is not in the release archives yet. Once `estela` is installed (or beside `byard`), start it
with `byard estela`:

```sh
byard estela                  # the start screen
byard estela logo.estela      # a drawing, a family of icons or an SVG
```

Or from a clone of the repository:

```sh
cargo run --release -p estela                  # the start screen
cargo run --release -p estela -- logo.estela   # a drawing, a family of icons or an SVG
```

A drawing is kept in an `.estela` file: TOML, with a line for each layer, always in the same
order, so a change to a drawing is a small diff. What you have not saved is kept too, and the
start screen offers it if the program ended before you did. When the open `.estela`, family or
SVG file changes on disk, Estela reloads it if nothing is unsaved (and `Mod+Z` goes back), or
asks which to keep when there are unsaved edits.

## Drawing

| Tool | Key | |
| --- | --- | --- |
| Select | `V` | Move, resize and turn. Twice on a group goes into it |
| Edit points | `A` | The points and curves of a path, or bend a side by pulling it |
| Pen | `P` | Point by point. Drag for a curve, press the first point to close it |
| Pencil | `B` | A line by hand, which comes out as few smooth curves |
| Line, Rectangle, Ellipse | `L` `R` `O` | |
| Polygon, Star, Lobes, Drop | `N` `S` `W` `D` | |
| Text | `T` | Press and write. Twice on a text writes it again |
| Pick a paint | `I` | Takes the paint of what you press |
| Move the sheet | `H` | Or hold the space bar with any tool |

A shape stays what it was drawn as: a rectangle has four corners to round, a star its points
and its depth. **Make it a path** turns it into one.

While you drag, things settle on the edges, middles and gaps of the others and a line says on
which. `Mod` held goes free, `Shift` keeps it straight or in proportion, and `Alt` draws from
the middle, or leaves a copy when you move.

Every number on the right can be typed, worked out (`120 / 3 + 4`) or changed by dragging its
name. `Mod+K` finds anything that can be done by its name.

An SVG file is placed on the board with **Place an SVG**, by letting go of it over the window,
or by pasting it.

To draw over a picture, open a PNG, JPEG or WebP with **Trace a picture**, or let go of it over
the window. It goes under the board, which covers it less the more **Seen** says, and it is locked
so it stays where it is while you draw. The board's panel has its place and its size, and
unlocks it to be dragged. The `.estela` file says only where the picture is, from its own
folder, so the two can be moved together. The picture is never in what comes out.

## Putting shapes together

Choose several and press **Combine**. The group they become keeps them as they were, and you can
go in and move them:

- **Union, Subtract, Intersect, Exclude** make one shape of them.
- **Melt together** joins those that touch and fills the corners between them, as drops do.
- **Blend** draws the steps from the first to the last.
- **Mask** shows them only inside the bottom one.

**Flatten** makes one path of a group when you no longer want to change it.

## Effects

An effect changes how a layer is drawn and never the layer. They go one after another, each can
be switched off, and any of them works on a group:

- **Copies:** mirror, around a point, in a grid, or a trail in which each is a little further,
  smaller or fainter.
- **Outlines:** round the corners, melt them, grow or shrink.
- **Lines:** trim a part, taper the ends, draw it as a hand would, make waves.
- **Twist** turns what is further out more.

**Symmetry**, in the bar, is for drawing with: what you draw is repeated round the middle as you
draw it, mirrored if you want, for a flake or a mandala.

## Colour

A drawing has colours with names, each with one for a light ground and one for a dark ground.
`Shift+D` changes the ground. Change a colour and everything painted with it changes.

A paint is a colour or a ramp of up to eight, linear, radial or conic, with its handles on the
sheet. A line can have a ramp along it, and any shape can have light round it.

## Icons

A board can be an icon. Icons of one document share a grid, the width of their line, how much
their corners melt and the air round a drop, as [Byard Icons](https://github.com/Briany4717/byard/tree/main/assets/icons)
do. You draw lines, and the bar under the sheet has the icon at every weight from 200 to 700.

![An icon of a family, with the points of its line](estela/icons.png)

**Make it the drop** sets a shape apart as the part that lights up, and the lines round it open to
give it room. At its corner, the sheet says when something goes wrong at the heaviest weight: a
gap that closes, or a line that goes past its square.

Start from **Byard's icons** for 186 to look into or change.

## Motion

Open **Motion** (`Mod+3`) and press **New pose**. In a pose you move, turn, resize, recolour or
redraw what you like, and the drawing stays as it was. The strip is the way through the poses:
how long each step takes, how it goes, or the pull of a spring. `Mod+Enter` plays it.

![The poses of a drawing and the way through them](estela/motion.png)

A path may turn into any other path, with another number of points.

## Taking it to an app

**Code** (`Mod+4`) has the board as byld, as an SVG, and the document's colours as a theme, and
follows each change. **Export** writes them to files:

- **byld:** a view with a `Canvas`, with its poses and springs. It has no picture and no library
  behind it, so it is sharp at any size and moves with the rest of the app.
- **SVG**, for icons and for any other program.
- **PNG** at any scale, and one that moves.
- **Theme** has the colours, and **Family** the icons as strokes.

With several boards, **All** writes them into a folder, a file for each. With **Write them again
each time it is saved**, that folder follows the drawing: when it is in a project under `byard
dev`, the app that is running changes each time you save.

The same without a window, for a script or a build:

```sh
estela export icons.estela --as svg --weight 500 --to assets/icons
estela export logo.estela --as byld --names --to src
```

`estela --help` lists the options.
