# RFC-0085: Edge light

- **Status:** Draft
- **Author(s):** Briany4717
- **Created:** 2026-12-23
- **Last updated:** 2026-12-23
- **Depends on:** RFC-0011 (paint transforms and the decorated pass), RFC-0016
  (`radius` and `smooth`), RFC-0023 (the paint effects it sits beside).
- **Extends:** `encoder/light.wgsl`, `frame::{DecoratedBox, RenderFrame}`, the
  properties of the containers.

> **Placement:** `docs/rfcs/0085-edge-light.md`

---

## Summary

An element's edge can be made of light. `light: <colour>` makes it glow: a
bright rim, light inwards and a halo outwards. `hand_light: true` makes it
answer whoever is using it: five colours show on the edge near the pointer, on
the whole edge of what has the keyboard's focus, and run round it from where it
is pressed.

```byld
Box #[bg: 0x193959, radius: 28, light: 0x2E9BFF, hand_light: true, tap => save()] {
    Text("Save") #[color: 0xFFFFFF]
}
```

## Motivation

Byard's identity is an edge that knows where the light is. None of it can be
written today. `border` is one flat colour, `shadow` only goes outwards,
`ripple` is one colour that grows inside, and no material is told where the
pointer is. A native view could draw it, and `byard dev` cannot link one, so a
package written in byld could never carry the look.

Making it out of the parts that exist is worse than not having it: a gradient
border, two shadows and an inner glow are five layers for each button, and none
of them moves with the pointer.

## Reference-level explanation

### 1. The properties

On `Box`, `Row`, `Column` and the other containers. All of them are paint: they
change no layout and take no clicks.

| Property | Type | Meaning |
|----------|------|---------|
| `light` | colour | The light the edge holds. An alpha of 0 is off, so it moves with `with` |
| `light_halo` | colour | The colour of the halo. The light's own when left out |
| `light_look` | `lit`, `clear` | `lit` is a lit piece. `clear` is glass: a thin grey edge with the light at two corners |
| `light_rest` | `0` to `1` | How much of the light a `clear` edge shows |
| `light_at` | `(x, y)` | Gathers the light at a place, as fractions of the element. For a selector |
| `light_reach` | `(x, y)` | How far a gathered light goes, in pixels |
| `hand_light` | `Bool` | Whether the edge answers the pointer, the focus and a press |

The five colours of a hand are the theme's `light_1` to `light_5`, and Byard's
own when a theme names none.

### 2. The hand

The answer to the pointer is full at the edge and falls to 15% at 44 pixels
from the element. It follows in 240 ms. A press runs for 820 ms and runs once,
however long it is held. Focus from the keyboard lights the whole edge.

A window at rest costs nothing: a held light asks for no frames, and neither
does a pointer that has stopped. An element is remembered only while it
answers.

For someone who asked their system for less motion, a press lights its edge and
the light does not run.

### 3. The aurora

`aurora: true` on a container is light for the whole of it, while something works.
A soft field falls from the top edge, with a fifth of it left at 40% of the height
and nothing at 60%. Its lower edge drifts, and its colour crosses it on the
diagonal through five colours. Turned off, it goes back to its first colour and out.

| Property | Type | Meaning |
|----------|------|---------|
| `aurora` | `Bool` | Whether it is up |
| `aurora_light` | `1` to `5` | Which of the five it starts at and goes back to |

The colours are the theme's `aurora_1` to `aurora_5`, and Byard's own when a theme
names none. It is drawn by the same pipeline as an edge, as another kind of light,
and asks for frames only while it shows.

### 4. How it is drawn

A light is an entry of the decorated pass with its own pipeline. It takes the
place its element has in the paint order, with its clips, its opacity groups
and its transform, and one instance draws all of its parts. Its record has the
size of a decorated box's, so both share a buffer. A frame with no lights makes
no draw call and binds no pipeline more than before.

Colours are mixed in sRGB, as CSS mixes them, so a value copied from a design
looks as it did there.

The halo reaches 39 pixels out of the element. An ancestor's `Clip` cuts it, as
it cuts a `shadow`.

## Drawbacks

- A seventh way to paint an edge, after `border`, `outline`, `shadow`,
  `overlay`, `ripple` and `gradient`.
- The proportions of the rim and the halo are fixed. A design that wants others
  has `shadow` and `outline`.

## Rationale and alternatives

**A shader written in byld.** It would cover this and much more, and it needs a
language, a validator and a sandbox. This does not stand in its way.

**More fields on the decorated box.** It already takes every vertex attribute a
portable GPU has, and every box with a shadow would pay for a light it does not
have.

**A layer after the scene.** Lights would then be drawn over what covers their
element.

## Prior art

- **CSS:** `box-shadow` with `inset`, several layers and a `mask` for the
  border. The reference drawings do it that way, with a layer for each part.
- **Windows' Reveal highlight:** an edge that lights up near the pointer, in one
  colour.
- **Material's ripple:** a press that starts where the finger is.

## Future possibilities

- An aurora whose shape an app chooses, where its lower edge is and how fast it
  drifts.
