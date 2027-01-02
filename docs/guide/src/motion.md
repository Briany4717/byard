# Motion

```byld
View Main() {
    var on = false

    Column #[p: 40, gap: 24, align: center, grow: 1] {
        Box #[width: 90, height: 90, radius: 20, origin: center,
              bg: on ? 0xEF5350 : 0x3B82F6 with anim.easeInOut(300ms),
              scale: on ? 1.3 : 1.0 with anim.spring(),
              rotate: on ? 45deg : 0deg with anim.spring(),
              tap => on = !on] {}
        Text("Tap the square") #[color: 0x9AA0AC]
    }
}
```

Add `with anim.something()` after a value, and when that value changes, the property
moves toward it instead of jumping. Nothing is scheduled and nothing is cancelled:
the value is the goal, and the curve is how to get there.

## Where `with` goes

`with` follows any value of a *paint* property: colours, opacity, shadows, blur, and
the transforms `translate`, `scale`, `rotate` and `origin`. Paint properties change
pixels inside a rectangle layout has already decided, so animating them costs no
layout and runs on the GPU.

It also follows the properties that size and space things: `width`, `height`, `gap`,
padding (`p`, `pt`, `pr`, `pb`, `pl`) and margin (`m`, `mt`, `mr`, `mb`, `ml`, `mx`,
`my`). These are real sizes, so what is laid out beside them moves too: a pressed
button can widen while its neighbours narrow. They cost a layout pass for as long as
they move, on the frames they move and for the part of the tree they reach; once they
settle they cost nothing. A paragraph whose width moves is re-wrapped every frame, so
for that, and for anything that should not push its neighbours, animate `scale`.

```byld
View Main() {
    var wide = false
    Box #[width: wide ? 200 : 80 with anim.spring(), height: 20, bg: 0x6750A4] {
        on pressed { height: 28 with anim.spring() }
    }
}
```

A layout property inside `on pressed`, `on hover` and the other states moves its box
like any other, and a held Space or Enter shows it as the pointer does. Mind that a
state that moves the box away from the pointer ends itself: `on hover` that shrinks the
box under the pointer's edge will flicker; `pressed` keeps until release.

The rest of the layout properties have no motion, and the checker says which and why:

```byld,fails
View Main() {
    var on = false
    Box #[grow: on ? 2 : 1 with anim.spring(), height: 20] {}
}
```

```diagnostic
error[LayoutPropNotAnimatable]: `grow` is a layout property and cannot be animated with `with`: it is a share of the free space among siblings; animate the `width` or `height` it divides instead
```

### Corners and spacing, slot by slot

A `radius`, `p` or `m` tuple takes any expression in each slot, a `?:` between a tuple
and a number (or two tuples), and `with`, after which each slot moves on the curve by
itself:

```byld
View Main() {
    var open = false
    var joined = false
    Column {
        Box #[radius: (open ? 4 : 20, 20, 20, open ? 4 : 20) with anim.spring(), width: 80, height: 40] {}
        Box #[radius: joined ? (4, 4, 0, 0) : 4, width: 80, height: 40] {}
        Row #[p: (8, open ? 16 : 8) with anim.spring()] {}
    }
}
```

`with` has the lowest precedence of the expression operators short of assignment, so
`on ? a : b with anim.spring()` animates the whole choice.

## Curves

| Curve | Reads as |
|-------|----------|
| `anim.spring()` | Physical: it overshoots and settles. The default for most things |
| `anim.linear(200ms)` | A steady rate for the time given |
| `anim.easeIn(200ms)` | Starts slow |
| `anim.easeOut(200ms)` | Ends slow |
| `anim.easeInOut(200ms)`, `anim.ease(200ms)` | Slow at both ends |

A spring takes `stiffness`, `damping_ratio` and `initial_velocity`, all optional:
`anim.spring(stiffness: 200, damping_ratio: 0.6)`. A higher stiffness is quicker. The
damping ratio is how much it bounces: 1.0 settles with no bounce, and the lower it is the
more it overshoots and rings. A spring has no fixed length: it settles when it
settles. A timed curve is for something that must take exactly so long.

`damping:` is the same thing written as the engine's own coefficient: `damping_ratio` is
that divided by twice the square root of the stiffness, so `stiffness: 200,
damping_ratio: 0.6` and `stiffness: 200, damping: 17` are one spring. A spring takes one
or the other, and both is an error. Mind the difference: `damping: 0.6` is a coefficient,
and rings for many seconds.

Any of these numbers, and a length of time, can be worked out while the program runs, for
a setting of how things move. What is already moving takes the new number at once:

```byld
View Main() {
    var open = false
    var bounce = 0.4
    var ms = 250

    Column #[p: 32, gap: 16, width: 320] {
        Slider #[bind: bounce, min: 0.0, max: 0.9]
        Button("Toggle") #[tap => open = !open]
        Box #[width: 60, height: 60, bg: 0x3B82F6, radius: 12,
              translate.x: open ? 120 : 0 with anim.spring(stiffness: 300, damping_ratio: 1.0 - bounce),
              opacity: open ? 1.0 : 0.5 with anim.ease(ms)] {}
    }
}
```

A spring worked out this way never has a damping ratio under 0.05, which would ring for
minutes, and one with nothing to pull it gets the softest pull there is.

A mistake in a curve is reported with the name you probably meant, whether it is the
curve (`anim.sping`), an argument, or a modifier.

## Named motion

An app that moves things the same way everywhere should say how once. The theme can
name springs and durations, and `with` reads them like any other token:

```byld
View Main() {
    inject Theme as t
    var open = false

    Column #[bg: t.surface, p: 32, gap: 16, grow: 1] {
        Button("Toggle") => open = !open
        Box #[bg: t.primary, width: 80, height: 80, radius: t.cornerLgIncreased,
              scale: open ? 1.3 : 1.0 with t.springSpatialFast,
              opacity: open ? 1.0 : 0.5 with anim.ease(t.durationShort2)] {}
    }
}
```

`byard-base` has Material 3 Expressive's six springs. *Spatial* ones are for things
that move or change size, and may overshoot. *Effects* ones are for opacity and colour,
and settle without overshoot.

| Token | Stiffness | Damping ratio |
|-------|-----------|---------------|
| `springSpatialFast` | 800 | 0.6 |
| `springSpatialDefault` | 380 | 0.8 |
| `springSpatialSlow` | 200 | 0.8 |
| `springEffectsFast` | 3800 | 1.0 |
| `springEffectsDefault` | 1600 | 1.0 |
| `springEffectsSlow` | 800 | 1.0 |

and Material's durations, for `anim.ease`, `anim.linear` and the like: `durationShort1`
to `durationShort4` (50, 100, 150, 200 ms), `durationMedium1` to `durationMedium4`
(250 to 400), `durationLong1` to `durationLong4` (450 to 600) and `durationExtraLong1` to
`durationExtraLong4` (700 to 1000). A duration also reads as a plain number of
milliseconds, so `delay: t.durationShort2` works.

A theme declares its own under `[theme.motion]`, or retunes these, and a package's are
brought in by `extends` like its colours:

```toml
[theme.motion]
# A spring: stiffness, and the damping as a ratio (1.0 settles without overshoot).
spatial_fast = { stiffness = 800, damping_ratio = 0.6 }
bouncy = { stiffness = 300, damping_ratio = 0.4 }
# Or the damping coefficient `anim.spring` takes, with `damping`.
snappy = { stiffness = 300, damping = 24 }
# A duration is a whole number of milliseconds.
short_2 = 100
```

A key is named for its kind: `spatial_fast` is `t.springSpatialFast`, `short_2` is
`t.durationShort2`. A table with `stiffness` is a spring and a whole number is a
duration. `damping_ratio` is the same number `anim.spring(damping_ratio:)` takes; `damping` is the
coefficient `anim.spring(damping:)` takes, and a spring declares one or the other.

A token is the whole curve, so it takes no modifiers: a loop, a delay or a `from:` is
written out with `anim.spring(...)`, which can still use a duration token
(`anim.linear(t.durationLong2, repeat: infinite)`). A duration token goes anywhere a
duration does, `anim.keyframes(duration: t.durationLong2)` included. A token costs nothing until a
`with` uses it. A mistake in one is an error that says what is wrong:

```byld,fails
View Main() {
    inject Theme as t
    Box #[bg: t.primary, width: 40, height: 40, scale: 1.0 with t.springSpatialFat] {}
}
```

```diagnostic
error[UnknownThemeToken]: theme `byard-base` declares no token `springSpatialFat`
```

A colour, type or shape token there is `is a colour, not a motion token`, a duration
where a curve goes says to write `anim.ease(t.durationShort2)`, and a spring where a
duration goes is `is a spring, not a duration`. Changing one spring for one use, as in
`t.springSpatialFast.with(damping: 1.0)`, is not there yet: declare the variant in the
theme.

## Modifiers

Any curve accepts these after its own arguments:

| Modifier | Does |
|----------|------|
| `from: v` | Starts at `v` instead of the current value |
| `repeat: 3` or `repeat: infinite` | Plays that many times |
| `reverse: true` | Alternate plays run backwards |
| `delay: 200ms` | Waits first |
| `duration: 300ms` | The length, for a curve that takes one |
| `restart: v` | Plays again whenever `v` changes |

```byld,fragment
Box #[width: 56, height: 56, radius: 28, bg: 0x2B2930, origin: center,
      scale: 1.4 with anim.spring(from: 1.0, stiffness: 90, damping: 9,
                                  repeat: infinite, reverse: true)] {}
```

## Looping

An endless animation is `repeat: infinite`. It has no start and stop calls. It runs
as long as its element is on screen, and removing the element stops it:

```byld
View Main() {
    var loading = true

    Column #[p: 28, gap: 20, width: 360] {
        Button(loading ? "Stop" : "Start") #[bg: 0x4A4458, color: 0xE6E1E5, radius: 20, p: (8, 16)]
            => loading = !loading

        when loading {
            Box #[width: 56, height: 56, origin: center,
                  rotate: 360deg with anim.linear(1s, from: 0deg, repeat: infinite)] {
                Canvas #[width: 56, height: 56] {
                    arc(cx: 28, cy: 28, r: 22, stroke: 0x36323C, stroke_width: 5)
                    arc(cx: 28, cy: 28, r: 22, start: -90, sweep: 250,
                        stroke: 0xD0BCFF, stroke_width: 5, cap: round)
                }
            }
        }
    }
}
```

Press Stop, and the spinner leaves the tree, its animation goes with it, and the
app stops drawing frames. That is how an app with a loader still idles at zero cost
when the load is done. A finite `repeat: 3` ends by itself and needs no `when`.

A looping gradient offset makes a shimmer, the skeleton of a loading list. The
ramp is part of each bar, so it is clipped to the bar's rounded corners:

```byld
View Main() {
    let bar = style {
        bg: 0x2B2930, radius: 4, height: 18
        gradient: (angle: 180deg, from: 0x00FFFFFF, mid: 0x26FFFFFF, to: 0x00FFFFFF, mid_pos: 0.5)
        gradient_offset: 1.0 with anim.linear(1.4s, from: 0.0, repeat: infinite)
    }

    Column #[p: 28, gap: 10, width: 360] {
        Box #[..bar, width: 300] {}
        Box #[..bar, width: 220] {}
        Box #[..bar, width: 140] {}
    }
}
```

## Colours and gradients

`with` follows every colour: `bg`, `color`, `border`, `ripple`, `backdrop_tint`,
`selection` and `scrim`, the `fill`, `stroke` and text `color` of a canvas shape, and
the `color` of a shadow. Colours are mixed in OKLab, a space built on linear light, with
their alpha premultiplied, so a fade to or from a translucent colour keeps the other end's
hue and has no grey fringe. What lands on screen is then blended in sRGB, like a design
tool does. That is what a state layer is:

```byld
View Main() {
    var on = false

    Column #[p: 24, gap: 16, width: 360] {
        ZStack #[width: 168, height: 48, radius: 12, tap => on = !on,
                 bg: on ? 0xFF4A4458 : 0x00000000 with anim.spring()] {
            Box #[width: 168, height: 48, radius: 12,
                  bg: on ? 0x1FE8DEF8 : 0x00E8DEF8 with anim.easeInOut(150ms)] {}
        }
    }
}
```

`color.alpha(x with anim.spring())` animates the alpha of a colour that stays what it is,
a theme colour for one.

A whole gradient animates too, stop by stop, and a choice between two gradients is a
gradient:

```byld
View Main() {
    var on = false

    Box #[width: 200, height: 48, radius: 24, bg: 0x000000, tap => on = !on,
          gradient: on ? (angle: 90deg, from: 0xFFEF5350, to: 0xFFFFCA28)
                       : (angle: 90deg, from: 0xFF3B82F6, to: 0xFF22D3EE)
                         with anim.easeInOut(300ms)] {}
}
```

The stops, `angle`, `center`, `radius` and `mid_pos` move; `gradient_offset` has its own
`with`. The two gradients have to be the same shape, the same `kind` and as many colours.
`byard check` says when they are not (`GradientShapeMismatch`), and if the
shape ever changes under a running animation, the gradient jumps to the new one instead of
blending. A gradient takes a curve alone: `repeat`, `delay`, `from`, `restart` and
`reverse` are for numbers and colours, and a looping ramp is a `gradient_offset`. Animate
a gradient as a whole or its stops one by one (`from: x with ..`), not both: `byard check`
refuses the mix. A
colour or gradient that is not written with `with` costs nothing for the feature, and a
running one does not allocate per frame.

## Keyframes

When there are several stops, write them in the value itself, with `anim.keyframes`.
Each stop is a percentage of the `duration`, a value, and optionally the easing into
it:

```byld
View Main() {
    Column #[p: 28, width: 360] {
        Box #[bg: 0x36323C, radius: 3, width: 300, height: 6] {
            Box #[bg: 0xD0BCFF, radius: 3, width: 100, height: 6, origin: center,
                  translate: anim.keyframes(
                      0%: (-100, 0),
                      60%: (120, 0) easeInOut,
                      100%: (300, 0) easeOut,
                      duration: 2s, loop: true),
                  scale: anim.keyframes(
                      0%: (0.3, 1),
                      60%: (1.6, 1) easeInOut,
                      100%: (0.3, 1) easeIn,
                      duration: 2s, loop: true)] {}
        }
    }
}
```

That is Material's indeterminate progress bar: two tracks of keyframes that loop.
There must be at least two stops and at most eight, in order, and `duration` is required.
More than eight is `TooManyKeyframes`, wherever the sequence is written, a coordinate in a
path body included. `loop: true` repeats it. Keyframes replace the value, so they are not written after `with`.

## Lists that arrive in turn

Give every row of a list the same animation, and a delay that grows with its
position, and they cascade in. `anim.stagger(curve, step, index)` does it:

```byld
View Main() {
    var entrance = 0
    let rows = ["Inbox", "Starred", "Snoozed", "Sent"]

    Column #[p: 28, gap: 8, width: 360] {
        Button("Replay") => entrance++
        for i, row in rows {
            Row #[bg: 0x211F26, radius: 8, p: (10, 14),
                  opacity: 1.0 with anim.stagger(linear(320ms, from: 0.0), 90ms, i,
                                                 restart: entrance),
                  translate: (0, 0) with anim.stagger(spring(from: (0, 18)), 90ms, i,
                                                      restart: entrance)] {
                Text(row) #[color: 0xE6E1E5, size: 14]
            }
        }
    }
}
```

`for i, row in rows` gives each row its position `i`. Row `i` starts `i * 90ms`
after the first. The rows are written once and each has its own timeline, so they
can run at different points. `restart: entrance` replays the cascade each time the
button changes `entrance`, which is how you run a start-up animation again without
reloading.

## Coming and going

`on enter` and `on leave` are state blocks for how an element arrives and how it goes.
They take paint attributes and `translate`, `scale`, `rotate` and `opacity`; a layout
attribute is `LayoutInStateBlock`, and an element has one block of each.

<!-- ignore: a piece of a larger view, with names it does not declare -->
```byld,ignore
when open {
    Column #[opacity: 1.0 with t.springEffectsFast,
             translate: (0, 0) with t.springSpatialFast] {
        on enter { opacity: 0.0, translate: (0, 24) }
        on leave { opacity: 0.0, translate: (0, 24) }
        Text("Saved")
    }
}
```

`on enter` gives the values the element has on its first frame; from there it moves to its
own with their `with`. A token, or `anim.stagger(t.springSpatialFast, 40ms, i)`, needs no
`from:`: the start is written once, in the block. A `delay:` is waited out too, so
`opacity: 1.0 with anim.ease(150ms, delay: 2s)` with `on enter { opacity: 0.0 }` stays
hidden for two seconds. The way in takes the curve of the attribute, the way out the one
written in `on leave` (`on leave { opacity: 0.0 with anim.ease(80ms) }`), so the two may
have different speeds. `on leave` gives the values it goes to
when a `when` turns false, a `for` loses a row or an overlay closes. It stays drawn until
those motions end, and meanwhile takes no input, is out of the Tab order and is not in
the accessibility tree. Shown again before it has gone, it turns round from where it is.
A branch that has an `on leave` anywhere in it is kept whole; the rest of it stays as it
was. Rows of a `for` are positional, so it is the last rows of the list that leave; with `for … key` ([state](state.md#rows-that-keep-their-state-key)) it is the rows whose keys are gone.
Nothing is kept for an element that has neither block, and a loop that never ends does
not keep a leaving element drawn.

A test or a `byard shot` that expects the element gone must wait for its motion
(`--wait`).

## A view you call more than once

An animation belongs to the element it runs on, not to the line that wrote it. A view
with motion in it can be called as often as you like, and each call moves on its own:

```byld
View Main() {
    Column #[gap: 4] {
        Pill(round: true)
        Pill(round: false)
        Pill(round: true)
    }
}

View Pill(round: Bool) {
    Box #[bg: 0x3355CC, radius: round ? 28 : 2 with anim.spring(), width: 80, height: 40] {}
}
```

The middle `Pill` is square, whatever the other two are doing. Springs, timed curves,
keyframes, `stagger`, loops, a style's `on hover` and `on pressed` changes and a canvas's
`morph:` all work this way, in a `when`, behind another view, or inside an `Overlay`. A
call that goes away (its `when` turns false) starts over when it comes back, as its
`var`s do, and a hot reload keeps the motion of the calls it keeps.

## Transforms

`translate`, `scale`, `rotate` and `origin` move how an element is *drawn*, never
where layout put it. A transformed element keeps its place in its parent, takes the
same room, and nothing around it shifts.

| Attribute | Takes | Example |
|-----------|-------|---------|
| `translate` | a pair of pixels | `translate: (40, 0)` |
| `scale` | one number or a pair | `scale: 1.2`, `scale: (1.5, 1)` |
| `rotate` | an angle | `rotate: 45deg` |
| `origin` | the point they pivot on | `origin: center` |

One axis can be set alone: `translate.y: 4`. To pivot on the middle of the element, as a
spin wants, say `origin: center`.

Transforms compose down the tree. A button inside a rotated card turns with it, and
a tap on it lands where it is drawn. So does a `translate` of the element
itself: a box moved 100 to the right is pressed 100 to the right. Its own `scale` and
`rotate` leave its own target where it was laid out, so a hover that scales it does not
move the edge it is hovered by. They apply to text too, and a rotated label
turns with its card. A `Clip` inside a rotated card is cut along the card's turned
edges.

```byld
View Main() {
    var angle = 0

    let grows = style {
        on hover { scale: 1.08 }
    }

    Column #[p: 28, gap: 18, width: 420, height: 360] {
        Button("tilt") #[bg: 0x2A3442, color: 0xE7ECF2, radius: 8] => angle = angle + 30
        Box #[m: (left: 60, top: 20), width: 240, height: 180, bg: 0x1C2430, radius: 16,
              p: 20, rotate: angle * 1deg, origin: center] {
            Box #[..grows, width: 90, height: 44, bg: 0x4A6FD0, radius: 10, origin: center,
                  justify: center, align: center] {
                Text("+1") #[color: 0xFFFFFF, size: 18]
            }
        }
        Text("tilted {angle}°") #[color: 0xF2B705, width: 110, rotate: angle * -0.5deg, origin: center]
    }
}
```

`angle * 1deg` turns a number into an angle, so a `var` of whole degrees can drive a
rotation. Note that the text gets a `width`: its box is as wide as its column
offers, so `origin: center` is only the middle of the words when the box is as wide
as the words.

Style states can animate too. Put the `with` on the attribute in the style's own
attributes, and the `on hover` block only changes the target:

```byld,fragment
let grows = style {
    scale: 1.0 with anim.spring()
    on hover { scale: 1.08 }
}
Box #[..grows, width: 50, height: 50, bg: 0x3B82F6] {}
```

The frosted-glass example does the same with `blur: 0 with anim.spring()` beside
`on hover { blur: 16 }`.

## Someone who asked for less motion

Every system has a setting for less motion, and Byard follows it, also when it changes while
the app runs. You write nothing for it. What would travel, grow or turn is at its goal at once,
and what repeats without end stays still. Colours and opacity still fade, since they move
nothing, and a press lights its edge without running round it.

`window.reduced_motion` says whether it is on, for a screen that wants another picture then:

```byld
View Main() {
    when window.reduced_motion {
        Text("Loading")
    } else {
        Box #[width: 24, height: 24, radius: 12, bg: 0x2E9BFF, m: 20,
              scale: 1.4 with anim.spring(from: 1.0, repeat: infinite, reverse: true)] {}
    }
}
```

`byard shot --reduced-motion` draws the app as that person sees it, and a scenario of
`byard test` says `reduced_motion = true`.

## Why this is cheap

An animation is an ordinary value that changes over time, so it goes through the same
path as any other change to a paint property, with no layout. While at least one animation is
running the app ticks once for each frame the display shows. When none is, the app waits for the next input.
