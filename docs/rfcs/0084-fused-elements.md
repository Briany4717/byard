# RFC-0084: Fused elements

- **Status:** Draft
- **Author(s):** Briany4717
- **Created:** 2026-12-23
- **Last updated:** 2026-12-23
- **Depends on:** RFC-0031 (the shape group, its record pool and its draw path),
  RFC-0011 (paint transforms), RFC-0016 (`radius` and `smooth` as style
  properties).
- **Extends:** `encoder/canvas_shape.wgsl`, `frame::{CanvasShape, ShapeRecord,
  RenderFrame}`, the container intrinsics' properties.

> **Placement:** `docs/rfcs/0084-fused-elements.md`

---

## Summary

A container written with `fuse: <px>` draws the backgrounds of its children as
one surface. Children of the same colour join where they come within reach of
each other, with a fillet whose radius is the number written. Children of
different colours never join. Everything else a child draws, its text, its own
children and its ripple, is drawn as before, over that surface.

```byld
Row #[fuse: 24, gap: 6] {
    Box #[bg: t.paper000, p: (8, 14)] { Text("Wi-Fi") }
    Box #[bg: t.paper000, p: (8, 14)] { Text("82 %") }
}
```

## Motivation

RFC-0031 lets a `Canvas` fuse the shapes drawn inside it. That is enough for a
loader or a blob, and it is not enough for an interface. A panel that grows out
of a bar is an element: it has a layout, text, buttons and children of its
own. Today the only way to draw it joined to the bar is to give up the element,
draw its outline on a `Canvas` from numbers copied out of the layout, and keep
the two in step by hand.

A desktop shell is made of exactly this. The frame around the screen, the bar
inside it and the drawers that slide out of its edges are one surface that
changes shape as they open. RFC-0068 gives Byard the surfaces to draw a shell
on and RFC-0083 gives it the services to fill one. This RFC gives it the shape.

It is not only for shells. A tab that grows out of its tab bar, a toolbar whose
buttons merge into one strip when they are close, and a notification that
buds off the card it came from are the same thing at a smaller size.

## Guide-level explanation

`fuse` goes on any container. Its value is a length:

```byld
Column #[fuse: 20] {
    Box #[bg: t.paper000, width: 260, height: 48] { Text("Now playing") }
    Box #[bg: t.paper000, width: 260, height: 120, translate: (0, drawer)] {
        Player()
    }
}
```

While `drawer` moves the second box under the first, the two backgrounds are
one shape. Where the boxes meet, the corner between them is not a corner but
an arc of radius 20. Where they are further apart than the arc can reach, each
box keeps its own edges, exactly where its layout puts them.

What joins is decided by colour:

- Children with the same `bg` are one body.
- Children with different `bg`s are different bodies. They never blend into each
  other. When they overlap, the one written later is drawn over the one written
  earlier, as any two boxes are.

A child's `border` outlines its body. When several children of one colour form
one body, the first of them gives the outline, and it goes around the joined
shape, not through the joins.

Only the container's own children take part. A grandchild draws its own
background, as it would anywhere else, and can write `fuse` on its own
container to join its siblings.

A few backgrounds cannot be drawn this way, and a child that has one draws it
unfused, as if the container had no `fuse`:

| The child has | Why it stands apart |
|---|---|
| A translucent `bg`, or `opacity` below 1 | A body is one opaque surface; two translucent children would show their overlap |
| A `gradient` | The ramp is measured across one box, and a body is not one box |
| A `shadow` | Each shadow is cast by its own box |
| A backdrop `blur` | The pane samples what is behind its own box |
| A `rotate` | A rotated box is no longer a box in the screen's axes |

A container fuses up to sixteen children. The rest draw unfused, and
`byard dev` says so.

## Reference-level explanation

### 1. The property

`fuse` is a paint-class `Float` on every container intrinsic, the same class as
`radius` and `smooth`. It changes no layout: the children are placed and sized
exactly as without it, and a `fuse` that animates never marks the layout tree.
`fuse: 0` joins only children that overlap, with no fillet. A missing `fuse`,
a negative one or one that is not finite draws every child as before.

### 2. Members

The interpreter draws an element's background where it reads it, in the paint
walk. A child of a fusing container whose background qualifies (the table above)
does not push it. It hands the container one member instead:

```
ShapeRecord::fused_box(rect, radii, smooth, fill, border_color, border_width)
```

`rect` and `radii` are the box after the child's paint transform, so a child
moved by `translate` or grown by `scale` joins where it is drawn. A transform
here is a translation and a scale about a pivot, so the box stays a box; the
corners scale by the smaller axis. The record's kind is the new
`CANVAS_SHAPE_BOX`, whose eight params are the rect and its four corners, and
whose `misc` carries `[kind, 0, border_width, smooth]`.

A child knows it is one of the container's children by the depth of the paint
walk. The container records the depth of its children when it opens its group,
and an element drawn at any other depth ignores the group. This is why `for`,
`when`, a user view and a state block need nothing of their own: a member is
whatever the child would have drawn, decided where it would have drawn it.

### 3. Combining

The members are drawn by the `CanvasShape` pipeline as one instance, in a new
combine mode, `GROUP_FUSE_ALIKE` (3). For each fragment:

1. Each member's field is evaluated once.
2. A colour's body is the first member of that colour, joined with every later
   member of the same colour by a circular smooth minimum of radius `k`.
3. The bodies are composited over one another in the order of each colour's
   first member.
4. A body's outline is the border of its first member, drawn inside the body's
   edge as an element's border is drawn inside its box.

The circular smooth minimum is

```wgsl
max(k, min(a, b)) - length(max(vec2(k) - vec2(a, b), vec2(0.0)))
```

Where both fields are within `k` of zero, the boundary of the union is an arc
of radius exactly `k`, tangent to both surfaces. Everywhere else it is the plain
minimum. Two things follow, and both are why this RFC uses it rather than the
polynomial one RFC-0031 uses on a `Canvas`. The number written is a
measurement, the radius of the crease, so `fuse: 24` between two panels looks
the same as `radius: 24` on one. And an edge further than `k` from any other
member is exactly where its box puts it, so a panel's straight sides do not
bow toward a neighbour across the screen.

Colours are compared exactly, up to rounding. Two colours that are nearly the
same are different on purpose, or are one animating into the other, and in
neither case should they merge.

### 4. The cap and its cost

`MAX_FUSED_ELEMENTS = 16`. A shell's frame alone is four boxes, and its drawers
and popups are most of the rest. Past sixteen, a container's later children
draw unfused, and the frame reports `PerfWarning::TooManyFusedElements`, which
`byard dev` prints. Nothing is dropped.

The group is one quad: the union of its members, grown by `k` and by the widest
border, which is as far as a fillet reaches. Each fragment of it evaluates
every member once and, to find each colour's first member, compares colours
against the members before it. At sixteen box fields that is a few hundred
arithmetic operations per fragment, over one quad, where the same backgrounds
unfused would have been sixteen quads. The loops have literal bounds, so they
unroll.

### 5. Draw order

The group has to be drawn where the children's own backgrounds would have
been: behind everything those children draw. Its members are only known once
the children have been walked. So the container reserves the group's place in
the frame just before the walk, and fills it just after:

```rust
let slot = frame.reserve_fusion();   // depth, clip and layer stamped here
// … children are walked; their text and their own children are pushed …
frame.fill_fusion(slot, k, &members);
```

`reserve_fusion` pushes an empty group head, which draws nothing, so a
container whose children turn out to have no background to give costs one
empty quad. `fill_fusion` sets the head's quad, its radius and its member
range, and folds a hash of the members into the head, by the
digest-completeness rule of RFC-0031: a member that moves changes the head. A
slot from another frame, or one already filled, changes nothing.

### 6. What changes elsewhere

- **The checker.** `fuse` joins the container properties. Nothing else in the
  language changes.
- **The production backend (RFC-0081).** The interpreter remains the
  definition. A native view that paints containers has to give the same frame,
  which is this RFC's §2 and §5 written in its host.
- **Hit testing and accessibility.** Unchanged. A joined body is a picture; each
  child keeps its own rect for presses, focus and the accessible tree.

## Drawbacks

- A child that loses its background to the group no longer has a `BoxInstance`
  of its own, so a tool that counts a frame's boxes counts fewer.
- The outline is drawn as a band of the body's field. Where two members are at
  the very edge of the fillet's reach, the bridge between them is thin and so is
  its field, and the band can reach across it. It only shows with a border, at a
  gap just under `0.59 k`, and goes as the members come closer.
- Sixteen is a limit someone will reach. The warning says so.

## Rationale and alternatives

- **Reuse the `Canvas` group.** A `Canvas` fuses shapes it is told the numbers
  of. An element's rect comes from layout, its corners from its style and its
  position from its transform, all of which the interpreter already has at the
  place it draws a background. Collecting there is less code than asking the
  author to copy them, and it cannot fall out of step.
- **Draw the fields into a texture and resolve them in a second pass.** It
  lifts the cap. It also costs a render target and a pass per group and gives
  up the analytic, resolution-independent edge every other box has. RFC-0031
  §S6 rejected it for the same reasons.
- **Blur and threshold**, the CSS "gooey" filter. It joins anything, text
  included, blurs the edges it is meant to keep, and the result depends on the
  display's scale.
- **The polynomial smooth minimum of RFC-0031.** It bends every edge within
  `k` of another member, so two panels a fillet apart bow toward each other
  along their whole length, and its `k` is a strength rather than a size.
- **Blending colours across a join, as RFC-0031 does.** On a `Canvas` that is
  the effect. In an interface it is a third colour no one chose: an amber
  button pressed against a paper panel would grow a brown neck.

## Prior art

- **RFC-0031**, Byard's own fused `Canvas` shapes, whose record pool and draw
  path this RFC reuses.
- **caelestia shell** (Quickshell, GPL-3.0) draws its screen frame and drawers
  as rectangles fused by a circular smooth minimum in one shader, with pairs it
  can exclude and a deformation from each drawer's velocity. It is the closest
  thing to this RFC and the reason for its §3. It is a plugin of one shell and
  not a property of a toolkit, and none of its code is used here.
- **SwiftUI** joins Liquid Glass views placed in a `GlassEffectContainer` when
  they are within its `spacing`, and `glassEffectUnion` joins chosen ones.
  Only glass takes part.
- **Flutter** has no built-in form. `liquid_glass_renderer` blends shapes in a
  `LiquidGlassLayer`, again only as glass.
- **CSS** has the blur-and-threshold filter above. Qt Quick, Slint, GPUI, iced
  and Jetpack Compose have no built-in way to join two elements' backgrounds;
  each can do it with a custom shader written for one case.

## Resolved questions

### Q1, why only the container's own children?

Because the container is where the author says what joins. A descendant two
levels down is inside another element's layout, often inside a view that
someone else wrote, and joining it would make that view's look depend on where
it is used. A grandchild that should join writes `fuse` on its own parent.

### Q2, why do different colours not join?

Because in an interface a colour is a decision. Paper panels are one surface;
an amber control on them is a different thing, and joining the two would say
they are one. Different colours that touch are drawn over one another, and
what the author does when they meet, a squash or a bounce, is an animation of
the children, not the engine's.

### Q3, why does the first member of a colour give its outline?

A body has one outline, and there is no property of a group to write it in.
The first member is the one the author writes first and the one the others
join, so it is the natural owner. It is the same choice RFC-0031 §S8 made for a
fused `Canvas`.

### Q4, why sixteen?

Eight, the `Canvas` cap, is a frame and four drawers. Sixteen is a frame, a bar,
the drawers of caelestia's layout and room for two popups. Past that the loop
stops being cheap and a layout is better split into two fusing containers.

## Future possibilities

- **A frame that is a hole.** A shell's frame is four boxes today. A member
  that is the outside of a rounded rectangle would be one, and its inner
  corners would be the screen's.
- **Deformation from motion.** caelestia stretches a drawer along the way it
  moves and squeezes it across. Done in the engine, from the velocity of a
  member's transform, it would need no animation from the author.
- **Fusion across surfaces.** A popup is a surface of its own (RFC-0068 §7), so
  it cannot join the bar it hangs from. A popup drawn into the bar's surface
  while it opens would.
