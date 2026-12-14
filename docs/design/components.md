# Byard's components

How the shapes and motion in [identity.md](identity.md) become a UI
framework's components. Each entry says what it looks like at rest, what
changes with state, and which identity ideas it uses. The demo page these were
chosen from is where to see them move; this page is the rule.

Colours, type and spacing follow [identity.md](identity.md). "Ink" is
`ink-100`, "orange" is `signal-500`, "paper" is `paper-100`.

## Button

A body between two stems, one at each end, so the button is the same from
either side. The stems are 8 px wide, the body holds the label, all three 44 px
tall, 4 px apart.

- **Primary:** stems and body in ink, label in paper.
- **Secondary:** all three outlined in ink, 1.5 px.
- **Quiet:** no fill, the label underlined 4 px below its baseline.
- **Pressed and busy:** the stems turn orange. When the work ends they dry back
  to ink.
- **Focus:** crop marks.
- **Disabled:** a dashed outline in `line-200`, label in `ink-300`.

Uses: stem and body, crop marks, fresh ink, dashed outline.

## Button group: tone strip

A row of options in one frame. The chosen option is solid ink; its neighbours
fade toward paper by distance: 34%, 18%, then 9% of ink mixed into the ground.

- **Choosing:** the new option prints orange, then dries to ink, and the tones
  of the others move by steps.
- **Several choices:** each chosen option is solid ink, with no tones.

Uses: tone strip, fresh ink, steps.

## Navigation bar

An ink bar along the bottom with paper icons. Two variants:

- **Protractor:** a small protractor arc rises from the bar's top edge over the
  active tab, with tick marks. The active icon lifts into a paper disc. The arc
  moves to a new tab in 3 steps.
- **Dimension tag:** the active tab becomes a paper dimension tag that shows
  its label; the others are icons only.

Uses: protractor D, dimension tag, steps.

## Toolbar

A row of tools on paper.

- **Active tool:** set-square handles on its four corners.
- **Tooltip:** a dimension tag with the tool's name, on hover or focus.
- **Shortcuts:** hold Alt and each tool shows its key as a keycap.

Uses: set square, dimension tag, shortcut types.

## Text field

A square field (`radius_0`), 44 px tall, outlined in `line-200`, filled with
`paper-000`.

- **Focus:** crop marks.
- **Changed, not saved:** the top right corner folds over (a dog-ear) until it
  is saved.
- **Error:** a short note in the margin in `danger-500`, with a word, not only
  colour.

Uses: crop marks, dog-ear, notes in the margin.

## Switch and slider

Two switch variants:

- **Washer:** a ring that fills with ink when on.
- **Registration mark:** a circle with a cross that turns 90° when on, in 2
  steps.

The slider has an ink fill on a `paper-200` track, labelled stops (XS to XL),
and a live preview of what it changes ("Aa" for text size). While you drag, a
dimension tag above the thumb shows the value. The thumb moves to stops by
steps.

Uses: washer, registration mark, measure visible, detent.

## Snackbar

A message at the bottom. A struck-through line shows what was undone or
removed, and the snackbar's stem is fresh ink. Undo stays available for 5 ticks
that count down by steps.

Uses: stem and body, correction marks, fresh ink, steps.

## Progress

- **Bar:** a control bar of squares. Each new square prints orange and dries;
  while work runs the squares' tones pulse; when it is done the bar is solid
  ink.
- **Ring:** a washer that fills with the same squares and tones.
- **Indeterminate:** the moving bar with no figure.

Uses: tone strip, fresh ink, washer, steps.

## Menu

Unfolds from a crease at the edge nearest its button. Each item shows its
shortcut as a keycap. A destructive item sits last, below a dashed rule, in
`danger-500`.

Uses: crease, shortcut types, dashed outline.

## List

Rows with a stem that carries the row's state (ink, orange while busy, dashed
when not ready). Durations and sizes sit at the right as dimension tags, in
Space Mono. A list that adds up ends in a double rule and the total.

Uses: stem and body, dimension tag, double rule.

## Stem button (floating action)

Byard's floating action. Closed, it is a stem and body like a button, the stem
the same height as the body. Opened, a panel of actions unfolds from the stem's crease
in steps, uncovered by a clip that moves, never by animating the panel's height.
The body gives way to a 44 px disc that closes it: the disc scales in from the
body's centre while the body fades, so no box changes size.

Uses: stem and body, morphing by steps.

## Sheet island

Byard's live-activity surface, like a dynamic island. At rest it is a capsule
inside crop marks. When work starts it expands by steps; the plotter draws its
content, a dimension tag shows the time, and it offers Stop. When the work
ends its stem dries to ink and it closes.

Uses: crop marks, plotter, dimension tag, fresh ink, steps.

## Fine adjust

Press and hold a value to bring up a loupe (the cuentahilos, a printer's
magnifier) that shows the value enlarged. While it is up, dragging moves at a
quarter of the speed, for precise values.

Uses: loupe, measure visible.

## Not chosen

These were tried and left out, so do not reintroduce them without a new
decision: the folio navigation, a stem and body as the active nav shape (it is
already the button), the first button-group designs (a jumping piece, joined
toggles, a dimension tag over a ruler), and a stem as the switch's thumb.
