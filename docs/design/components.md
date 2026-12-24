# Byard's components

How [identity.md](identity.md) becomes a UI framework's components: what each
one looks like at rest, and what a hand changes.

The approved design is a page you can use, in [`reference`](reference). It has
44 components to press and drag, six example windows, their measures and what the
engine can draw of them. **It is what the engine has to match, one to one.**
Where this page and the reference disagree, the reference wins and this page is
a bug. To open it, serve the repository's root and visit the folder:

```sh
python3 -m http.server 8000
# http://localhost:8000/docs/design/reference/
```

The reference is drawn by a browser. The engine draws all it needs, see
[What the engine has](#what-the-engine-has), and the examples' kit, in
`crates/byard-cli/examples/assets`, has the components they use written in byld.

## The rule of the light

- **At rest a piece has one light**, its theme's, and only if it is lit: the
  main action, what is chosen, a value, work going on. Everything else is an
  opaque surface.
- **The five lights answer a hand.** They show on the edge near the pointer, on
  the edge of what has the keyboard's focus, and on a press. They go when the
  hand goes.
- **They stay in two places only**, the loader and the aurora, because both mean
  that something is working.
- **Glass is for what frames or floats:** the stage of an example, a menu, a
  dialog, a sheet, a toolbar, a message.
- **No monospace**, and no figure of the mark as a thumb, a handle or a tick.
  A control is an instrument, not a toy.

## How a lit piece glows

A flat coloured line looks painted. Light is four things together:

| Part | Value |
|------|-------|
| Edge | 1.5 px, from almost white on the two corners that face the light (top left, bottom right) to 42% of the light between them |
| Body | 27% of the light over `surface-1` in dark, 26% in light |
| Inwards | 14 px of blur, the light at 40% |
| Outwards | 7 px of blur at 34%, and 26 px of its more saturated halo at 38% |

A line of light (a slider's value, a switch, the place in a bar) is 22% of the
light in white, with three halos of 4, 12 and 30 px.

## The press

The piece gives to 96.5% of its size, and its corners do not change. Light
enters where the finger is, in the theme's colour, and the five lights run
round the edge from there, in 820 ms. From the keyboard it starts in the middle.
Reduced motion leaves out the light and keeps the state.

## Actions

- **Button:** a pill 44 tall, 36 small and 56 large. Lit for the main action, one
  per screen; tinted, plain, outlined and bare for the rest.
- **IconButton:** 44 round. One that stays on is lit while it is on.
- **SplitButton, Fab:** the usual action, and the others out of it.
- **Stepper:** less, the value, more, in one piece. Less and more are actions,
  never a choice, and holding one repeats it faster and faster.
- **ButtonGroup:** one piece 46 tall with options of one width. There is no second
  capsule inside: the light of the body and of its edge gathers at the chosen
  one and travels to the next in 460 ms.
- **Toolbar:** glass, radius 28 with 6 of padding, so its buttons are 22.

## Selection and values

- **Checkbox:** 24, radius 8. On, it fills with its light and glows.
- **RadioButton:** 24 round, with a lit point.
- **Switch:** a slot 52 by 30, radius 10, with a light 4 by 14. Off, the light is
  grey and on the left. On, it crosses 26 px and lights the glass.
- **Slider, RangeSlider, TimePicker:** a strip of glass 40 tall (52 for the
  time), radius 12, with a line of light 3 wide at the value. The line lights
  what is behind it and the edge beside it. While it is held it grows to 4 and
  the ticks appear.
- **DatePicker:** the chosen day is a lit cell, radius 12.
- **Chip:** 36 tall, lit while it is on.

## Fields

Opaque, 52 tall, radius 16 and 22 with the focus, which also brings the five
lights to the edge. The name stays outside, above. An error is a coral edge and a
sentence that says how to fix it.

## Navigation

A bar's place is a line of light 44 by 2 on the edge the bar sits on, with a
soft light over it. It travels to the next place in 460 ms. The bar for a phone
has it below, the rail on the left. The drawer lights the whole row.

## Containers

- **Card:** `surface-2`, radius 26. One that can be pressed rises 4 px on hover.
- **List and Accordion:** separate pieces 6 px apart, radius 18. The chosen row
  goes to 30 and lights up. Rows never join or bend.
- **Dialog:** glass, 304 wide, radius 36 with 14 of padding, so its buttons are 22.
  The button that opens it becomes it, on one spring of 175 / 0.84: place, size,
  corners, tint and words move together. Closing takes it back to that button.
- **Sheets:** glass, radius 30 below and 24 at the side.

## Feedback

- **Aurora:** something works on the whole screen. A soft field falls from the
  top edge: a fifth is left at 40% of the height and nothing at 60%. Its lower
  edge drifts, and its colour crosses on the diagonal, from the theme's light
  through the other four and back, and then it goes out. No rays and no lines.
  Text sits low, where the light has ended.
- **Loader:** one light runs round the outline of the mark in 1.9 s and leaves its
  five colours behind it.
- **ProgressBar, ProgressRing:** a line of light with a hot head. The ring has its
  figure inside.
- **Snackbar:** glass. The light on its edge is the time left to undo.
- **Banner, Badge, Skeleton:** opaque, in one colour.

## What the engine has

Effect by effect, and what writes it.

| Effect | Written with | Who needs it |
|--------|--------------|--------------|
| An edge that is light: a ramp, hot on two corners, or gathered at a point | `light`, `light_look`, `light_at` | Every lit piece, glass, the selector, the value strip |
| Light inwards | Part of `light` | Every lit piece |
| Light on the edge near the pointer | `hand_light` | Every piece |
| A press that runs round the edge | `hand_light` | Every action |
| The aurora | `aurora`, `aurora_light` | Aurora |
| The halo of an outline | `halo` on a `Canvas` shape | Loader, ProgressRing |
| A button that becomes a dialog | One spring over its place, its size and its corners, as in the `modal_dialog` example | Dialog |
| Reduced motion | Nothing to write. `window.reduced_motion` reads it | Everything that moves |
| Five colours in one gradient | `stops`, up to eight, in every kind and along a stroke | The edge, the loader |
| Frosted glass that follows a shape while it changes | `blur`, `backdrop_tint`, `blur_saturation` | Dialog |
| A path's soft edge, at any size | Nothing to write | The mark, every line and area of a chart |
| Halos, springs, colour, scheme, type | `shadow`, `with`, the theme | |

The lights are one material, [RFC-0085](../rfcs/0085-edge-light.md): an edge that
knows where the light is. It is in the engine's core, because `byard dev` cannot
link a shader from a package.
