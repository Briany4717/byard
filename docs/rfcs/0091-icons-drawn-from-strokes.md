# RFC-0091: Icons drawn from strokes

- **Status:** Draft
- **Author(s):** Briany4717
- **Created:** 2026-12-26
- **Last updated:** 2026-12-26
- **Depends on:** RFC-0009 (the vector pipeline, its atlas and its build),
  RFC-0010 (animated properties), RFC-0022 (the assets of a package), RFC-0034 (the
  `weight` axis of text).
- **Extends:** `VectorIcon`, `[assets]` in `byard.toml`, `VectorInstance`,
  `encoder/vector_msdf.wgsl`, `byard_compiler::vector`.
- **Closes:** `[assets.icons]`, which RFC-0022 named and nothing reads.
- **Used by:** RFC-0092, Estela, a studio these files are drawn in.

> **Placement:** `docs/rfcs/0091-icons-drawn-from-strokes.md`

---

## Summary

A family of icons is one TOML file that keeps the strokes each icon is made of,
not the outline they end as. `VectorIcon` draws an icon of it by name, at any
weight, and gives the icon's drop a colour of its own:

```toml
# byard.toml
[assets.icons]
ui = "assets/icons.toml"
```

```byld
VectorIcon("ui/bell") #[size: 18, weight: 600, color: t.ink, drop_color: t.azure]
```

Every weight and the drop come out of one 32 by 32 field, the size an icon takes in
the atlas today. Changing the weight or lighting the drop generates nothing and
uploads nothing, so both can be animated.

## Motivation

Byard Icons are written as strokes in `assets/icons/icons.txt` and drawn by
`draw.swift`. That was right for making a family and falls short in four places.

**The drawing is lost on the way.** An app gets an SVG file with the outline. The
width of the stroke, where the drop is and how far the lines stay from it are not in
it any more. An icon beside bold text is as thin as one beside regular text.

**A drop costs a second icon.** Iris lights the drop of an icon by drawing
`drops/bell.svg` over `bell.svg`: two files, two fields and two elements. It also
keeps a list by hand of the icons that have one (`withDrop` in `parts.byd`, more
than fifty names).

**Without a file, icons are drawn again.** The examples' kit has nine icons as
`Canvas` commands in `icon.byd`, 90 lines with the coordinates of each written out,
because that way they take a colour and a size with no asset.

**The tool runs on one system.** `draw.swift` uses CoreGraphics, so nobody on Linux
or Windows can add an icon to the family. It also gets two of them wrong. The inner
corner of `check` and the tip of `map-pin` have a bite taken out of the stroke, up to
0.4 and 0.7 units deep in a grid of 24, in the files the repository has now.

## Guide-level explanation

### A family

```toml
[set]
grid = 24        # the side of the square the coordinates are in
stroke = 1.75    # the width of a line at weight 400
melt = 0.7       # the radius lines join with where they meet
moat = 1.45      # how far a drop keeps the lines from it

[icon.bell]
group = "Signs"
lines = [
  { path = "M6.6 10.4A5.4 5.4 0 0 1 17.4 10.4C17.4 14 18.2 15 19.1 15.9 …Z" },
  { path = "M12 3V4.75" },
]
drop = [{ rect = [9.1, 19.4, 5.8, 2.3], radius = 1.15 }]

[icon.search]
lines = [{ circle = [10.6, 10.6, 6.9] }, { path = "M15.7 15.7L19 19" }]
drop = [{ path = "M17.6 17.6L19.6 19.6", stroke = 3.1 }]
joined = true

[icon.project]
same_as = "folder"
```

`lines` are strokes. `drop` is the one part that can take a light, and is filled. A
drop keeps clear of the lines unless it is `joined` to them.

### Using it

The name of a family in `[assets.icons]` is the first part of the icon's:
`"ui/bell"`. A package's family has the package's name before it, as its fonts do:
`"kit/ui/bell"`. A name that is not there is an error of `byard check` with the
nearest one, and the language server completes them.

- `weight` takes what `Text` takes, a word or a number from 100 to 900. An icon beside
  a text has the weight of the text written on it.
- `drop_color` is the colour of the drop. Without it the icon is one colour.

Both follow a `var` and take `with`:

```byld
VectorIcon("ui/folder") #[
    size: 18,
    color: t.ink,
    weight: open ? 600 : 400 with t.spring,
    drop_color: open ? t.azure : t.ink with t.springPress,
]
```

An SVG file is used as before, by its path. It has no strokes and no drop, so `weight`
and `drop_color` on one are an error that says so.

### Files for elsewhere

```text
byard icons assets/icons.toml --svg out/              every icon, one file each
byard icons assets/icons.toml --svg out/ --weight 600
byard icons assets/icons.toml --svg out/ --drops      the drops alone
```

## Reference-level explanation

### 1. The file

`[set]` has `grid`, `stroke`, `melt` and `moat`. All are numbers over zero but the
last two, which may be zero. `[icon.<name>]` has `lines`, `drop`, `joined` and
`group`, or `same_as` alone. A name is lower case letters, digits and hyphens.
`same_as` names an icon and not another `same_as`. `group` is for whoever lists them.

A shape is a table with one of these keys:

| Key | Value | Also takes |
| --- | --- | --- |
| `path` | SVG path text, with `M L H V C Q A Z` and their relative forms | |
| `line` | Points, joined by straight lines | `radius` |
| `polygon` | Points, closed | `radius` |
| `rect` | `[x, y, w, h]`, with continuous corners | `radius` |
| `circle` | `[cx, cy, r]` | |
| `lobes` | `[cx, cy, r]`, the form of Byard's mark | `n`, `depth`, `turn` |
| `star` | `[cx, cy, outer, inner]` | `n`, `radius` |
| `tear` | `[cx, cy, r]`, a round with one tight corner | `turn` |
| `inside` | A shape: the part of the first line's body that is inside of it | |

`circle`, `rect` and `path` mean what they mean on a `Canvas`. `radius` is one number,
or one for each corner. `turn` is in degrees. In `lines` a shape is outlined, or
filled with `fill = true`. In `drop` it is filled, or outlined with `stroke`. `stroke`
is a width of its own, in either list. `inside` is for a drop that is `joined`.
Ends and corners of a stroke are round.

An unknown key is an error with its line and the nearest known one, as in
`byard.toml`. An icon has at most 64 shapes and, in all, the 500 segments RFC-0009
allows an SVG.

The order of the shapes and the direction each is written in are kept by everything
that reads or writes the file. Nothing here uses them. An icon that draws itself will.

### 2. From strokes to a shape

A new crate, `byard-icon`, reads the file and does this for one icon, with no engine
in it:

1. Outline each shape of `lines` at the family's `stroke`, or its own, and unite
   them. A `joined` drop is united too.
2. Melt: grow the result by `melt` and shrink it by as much, so a corner between two
   lines fills with that radius. This is the **ink**.
3. Unite the shapes of `drop`. This is the **drop**.

And for a weight `w`:

4. Move the outline of both by `g`, outwards or inwards, where a hundred of weight is
   0.19 of the stroke's width and `w` is held between 200 and 700:

   ```text
   g = stroke * 0.19 * (w - 400) / 100 / 2
   ```

5. If the drop is not `joined`, take from the ink the drop grown by `moat`, and add
   the drop.

The order matters. Melting comes before the weight, and the moat after it, so a
heavier icon has thicker lines, corners as open as they were and the same moat. Doing
all of it again with a wider stroke is what one would write first. It closes any gap
narrower than twice `melt`, and at 2.5 it filled a counter or joined two parts in
about one icon of eight. See "What was measured".

With a stroke of 1.75 the widths are 1.08 at 200, 1.42 at 300, 1.75, 2.08, 2.42 and
2.75 at 700. The 0.19 comes from text: at Iris's own sizes, an icon of 18 beside a
label of 14, the icon's line and the stem of an `l` in Mona Sans are this many pixels
wide:

| Weight | 400 | 500 | 600 | 700 |
| --- | --- | --- | --- | --- |
| Icon | 1.31 | 1.56 | 1.81 | 2.06 |
| Mona Sans | 1.13 | 1.44 | 1.75 | 2.06 |

Outlines are flattened to a tolerance of 0.004 units and united as polygons by
`i_overlay` (MIT or Apache-2.0), which works on integers. The sines and roots before it
come from the `libm` crate and not from the system, so one file gives the same bytes
everywhere. For an SVG file the polygons are fitted with curves again, as
`draw.swift` does. A field needs no curves and skips that.

### 3. One field for every weight

An icon of a family is one cell of the atlas, 32 by 32, RGBA8, as an SVG icon is. What
is in it differs:

- **R, G and B** have the distance to the outline of the ink of step 2, the same in the
  three, over the range fields have now: 4 texels, or 1.5 units each way.
- **A** has the distance to the outline of the drop, over 8 texels, or 3 units each
  way. The alpha of a field is 255 everywhere today and nothing reads it.

Three equal channels are a plain distance field. Three different ones keep sharp
corners, which a stroke with round ends does not have, and they disturb the field away
from the outline, which is where a weight reads it.

`VectorInstance` gains three fields, and goes from 60 to 84 bytes:

```rust
/// How far the outline moves, as a share of the field's range. 0 for an SVG.
pub grow: f32,
/// The gap round the drop, in the same unit. 0 when there is none to keep.
pub moat: f32,
/// The drop's colour, linear. The icon's own when none was written.
pub drop_color: [f32; 4],
```

Steps 4 and 5 are done by the fragment shader:

```wgsl
let field = textureSample(t_msdf, s_msdf, in.uv, i32(in.layer));
let ink = median3(field.r, field.g, field.b) - 0.5 + in.grow;
// The drop's range is twice the ink's.
let drop = 2.0 * (field.a - 0.5) + in.grow;
let cut = max(drop, min(ink, -(drop + in.moat)));
let sd = select(ink, cut, in.moat > 0.0);
let coverage = clamp(screen_px_range * sd + 0.5, 0.0, 1.0);
let lit = clamp(screen_px_range * drop + 0.5, 0.0, 1.0);
let color = mix(in.color, in.drop_color, lit);
```

For an SVG icon `grow` and `moat` are 0 and `drop_color` is `color`, so what it draws
does not change. There is no second pipeline and no second draw. The drop is lit
within one coverage, so its edge has no fringe of the colour under it, as two icons
drawn one over the other have.

`weight` and `drop_color` are paint properties. Neither moves the layout: an icon has
its `size` at every weight.

### 4. In the program

`[assets.icons]` maps a name to a file inside of the project or package. A handle with
no extension whose first part is a declared family is an icon of it. Any other is a
path, as now.

`byard check` reports, at the place in the view:

- `UnknownIcon`, with the nearest name in that family;
- `UnknownIconSet`, when a handle has no extension and names no family;
- `NeedsIconSet`, for `weight` or `drop_color` on an icon known to be an SVG file;
- a mistake in the family's file, with its own line.

A `drop_color` on an icon that has no drop does nothing and is not reported. A row of
buttons may give one to all of them, and that is what Iris's list was for.

Under `byard dev` the worker that makes a field from an SVG file makes one from an
icon. The key of the cache on disk is the hash of the icon's own shapes and `[set]`,
so saving one icon of a family makes one field again. Until it lands the old one stays,
as when an SVG is saved.

`byard build` and `byard build --web` bake the icons the views name. With
`"ui/{name}"` the family is known and the icon is not, so the whole family is baked,
and the build says how many that was. A handle with no known family is still
`VectorAssetNotStatic`; `[assets.vectors] include` takes `"ui/*"` besides single
names. Byard's 175 icons are 700 KB of texels. Weights add nothing to bake, so a weight
worked out at run time needs no declaration. Beside the place of each icon, the table a
build writes gains its stroke and its moat, in the field's unit. `grow` and `moat` are
worked out from those.

`byard-icon` reaches the compiler where `usvg` does. A page has neither, since its
fields are baked.

### 5. What was measured

With a program apart from the repository that does §2 on `icons.txt` as it is on
`main`, on one core of a 2.1 GHz Xeon.

**The drawing is the same.** Against the 175 SVG files in `assets/icons`, the outline
is at most 0.02 units away in half of the icons and 0.05 in 95 of 100. The two over
0.11 are `check` and `map-pin`, where the files have the bites told above. In a grid of
24 shown at 24 pixels a unit is a pixel.

**The weights hold.** Icons that gain or lose a counter or a separate part when the
stroke changes, of 175:

| Stroke | 1.0 | 1.25 | 1.5 | 2.0 | 2.25 | 2.5 | 2.75 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Drawn again, wider | 7 | 5 | 3 | 4 | 11 | 21 | 33 |
| This RFC | 1 | 0 | 0 | 0 | 0 | 0 | 0 |

The one is `link`, which comes in two at 200. At 700, seven icons have a gap under
half a unit (`jar`, `copy`, `duplicate`, `delete`, `window`, `design`, `chat`) and
three at 600. They are open, and they look closed below 32 pixels.

**One field is enough.** Reading each weight from a field of the regular one, rounded
to 8 bits and sampled between texels as a GPU does, the edge is off by this many units:

| Stroke | 1.0 | 1.25 | 1.75 | 2.25 | 2.75 |
| --- | --- | --- | --- | --- | --- |
| 95 of 100 places | 0.06 | 0.06 | 0.05 | 0.05 | 0.05 |
| 99 of 100 places | 0.13 | 0.10 | 0.08 | 0.08 | 0.13 |

A weight is read as well as the regular is. Without the moat in the shader the same
field is off by half of the change all round every drop, 0.4 at 1.0.

**It is quick.** Steps 1 to 3 take 4.5 ms for half of the icons, 13 ms for 95 of 100 and
25 ms at worst. The two fields take 3.4, 5.6 and 10.3 ms, with every texel compared to
every edge.

**The file holds the family.** All of `icons.txt` was written as this TOML and read
back with no difference: 199 lines became 1,674, and 16 KB became 36.

Not measured: the shader on a GPU, its cost beside today's, and fields made by the
engine's own code. The first two come with step 2 below and are written here before the
status moves to Accepted.

### 6. Order of work

1. `byard-icon` and `byard icons`. `icons.txt` becomes `assets/icons/family.toml`, the
   SVG files are written from it on any system, and `draw.swift` goes. A test compares
   the new files with the old ones before they are replaced.
2. The field and the shader, with shots of the 175 at five weights and the measures
   above.
3. `[assets.icons]`, the handles, `weight` and `drop_color`, their checks and their
   completion.
4. The builds: native, web and ahead of time.
5. Iris takes its icons from the family. `withDrop`, its `drops` folder and the second
   `VectorIcon` go. The kit's `Icon` takes them too, and its `Canvas` goes.

Each is of use without the ones after it.

## Drawbacks

- The file is eight times as many lines as `icons.txt`. It is read more often than it
  is typed, and Estela (RFC-0092) is there to write it.
- `i_overlay` is one more dependency of the compiler.
- Every icon in a frame is 24 bytes larger, SVG icons too.
- Icons with sharp corners are not for this. A plain distance rounds a corner by about
  half a texel. They stay SVG files, with no weights.

## Rationale and alternatives

**An SVG file with its strokes in it.** Every tool opens one. SVG has no word for a
moat, a melt or a drop, and attributes of our own are dropped by the first tool that
saves the file.

**The text of `icons.txt`.** It is the shortest, and `q 5 3 14 18 3.8,8,3.8,3.8 | | &
q 12 0 12 9.6 1.4` has to be learnt. TOML has a reader with positions, a writer that
keeps comments and order, and colours in every editor, and Byard uses it already for
projects, plugins, themes and languages.

**Icons written in byld.** The kit does this. A `Canvas` per icon costs its shapes in
every frame, and byld would need a kind of declaration that no other program wants.

**An icon font (RFC-0054).** It has weight and fill. Each glyph is a bitmap for one
size and one set of axes, so an animated weight rasterises on every frame, and a glyph
has one colour.

**Two or three drawings with a blend between them**, as SF Symbols and variable fonts
have. It lets a designer correct each end, and each icon is drawn three times with the
same points in the same order. The table above says that Byard's icons do not need it.

**Filling a field per weight.** It has nothing to gain over reading one: the error is
that of the regular. It would take a cell for each weight and could not be animated.

### What not doing this costs

Icons keep one weight, a lit drop keeps costing a second icon, and the family can
only grow on a Mac.

## Prior art

- **SF Symbols** matches symbols to the weight of text and gives layers colours of their
  own. A symbol that has every weight is three drawings with the same number of paths
  and points, made in another vector app from an exported template.
- **Material Symbols** is a variable font with axes for fill, weight, grade and optical
  size.
- **Lucide** keeps its icons as SVG strokes, two wide, and changes the width when they
  are drawn. It is the closest to this. Its strokes cross and overlap: there is no melt
  and no moat to keep.

## Resolved questions

### Q1, one RFC for the format and the app, or two

**Question.** RFC-0092 is an app that writes these files. RFC-0077 has a protocol and
its app in one text.

**Options.** (a) One RFC. (b) Two.

**Resolution: (b).** The format is of use with a text editor and no app, and Iris and
the kit gain from it the day it lands. The app can be argued about, changed or dropped
and leave this one as it is. A status of its own for each says which is built. Nobody
speaks the inspect protocol but tools, so there one text was right.

### Q2, one drop or any number of layers

**Question.** SF Symbols has up to three levels and a multicolour mode.

**Options.** (a) One drop. (b) A list of named layers, each with a colour.

**Resolution: (a).** The identity allows an icon one drop with one light, and never all
five. One drop fits in the channel that is free. A second one would need a second cell
or a second draw for every icon, to do what the family's own rules forbid. A picture
with more colours is an `Image` or a `Canvas`.

### Q3, is `drop_color` called `drop` or `light`

**Question.** The part is a drop, and what it takes is a light.

**Options.** (a) `drop`. (b) `light`. (c) `drop_color`.

**Resolution: (c).** `drop(d) =>` is already the event of drag and drop, and `light` is
the edge of light of RFC-0085. `placeholder_color` is the precedent.

### Q4, does the drop get heavier

**Question.** A drop is a filled shape, with no stroke that a weight could widen.

**Options.** (a) It stays as drawn. (b) Its outline moves as the lines' do.

**Resolution: (b).** The dot of `info` is the dot of an i, and in a bold text that is
larger. With (a) the drops of a bold icon look small.

### Q5, what is below 200 and over 700

**Question.** Text goes from 100 to 900 and an icon does not hold that far.

**Options.** (a) An error. (b) The nearest that holds.

**Resolution: (b).** It is what a font does with a weight past the end of its axis, and
an icon may be given the weight of a text it does not know.

## Future possibilities

- An icon that draws itself, stroke after stroke, or becomes another. The file keeps
  the order and the direction for it. It needs an RFC of its own.
- A stroke of so many pixels at any size, for an icon shown at 64 beside one at 16. It
  is a `grow` worked out from `size`.
- A second drawing for a weight, for the seven icons with narrow gaps.
