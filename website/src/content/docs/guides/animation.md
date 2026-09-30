---
title: Animation
description: Animate any paint property with springs and curves, loop animations, run keyframes and stagger lists.
---

## Animate a change

Write `with` after a value, and the element moves to its new value instead of
jumping:

```byld
View Main() {
    var on = false
    Box #[width: 120, height: 120, radius: 20,
          bg: on ? 0x3B82F6 : 0x1E1E2A with anim.spring(),
          scale: on ? 1.1 : 1.0 with anim.spring(stiffness: 260, damping: 16),
          tap => on = !on] {}
}
```

Any **paint** attribute animates: colours (blended in OKLab, so a blue to
orange does not pass through grey), `opacity`, `translate`, `scale`,
`rotate`, `radius`, gradient offsets. Paint attributes never move layout, so
an animation redraws one element and nothing else.

## Curves

| Curve | Feels like |
|---|---|
| `anim.spring()` | physical and interruptible; the default choice |
| `anim.spring(stiffness: 260, damping: 16)` | a tuned spring |
| `anim.linear(300ms)` | constant speed |
| `anim.ease_in_out(500ms)` | slow, fast, slow |

A spring keeps its velocity when the target changes mid-flight, so tapping
twice quickly reverses smoothly instead of restarting.

## Loops

```byld
View Main() {
    Canvas #[width: 40, height: 40] {
        arc(cx: 20, cy: 20, r: 16, start: 0deg,
            sweep: 300deg with anim.linear(900ms, repeat: infinite),
            stroke: 0x3B82F6, stroke_width: 4)
    }
}
```

| Option | Meaning |
|---|---|
| `from:` | the value an animation starts from each time |
| `repeat: 3` / `repeat: infinite` | how many times it plays |
| `reverse: true` | play back and forth |

## Staggered lists

`anim.stagger(curve, delay, index)` starts each item a little after the one
before it:

```byld
View Main() {
    let items = ["Inbox", "Starred", "Sent"]
    Column #[gap: 8, p: 24] {
        for i, name in items {
            Box #[opacity: 1.0 with anim.stagger(anim.linear(320ms, from: 0.0), 80ms, i)] {
                Text(name)
            }
        }
    }
}
```

`restart:` names a value; when it changes, the stagger plays again.

## Transitions between screens

Navigation containers take `transition: slide`, `slide_up`, `fade` or `none`.
See [Navigation](/guides/navigation/).

## What it costs

Animations run on the logic thread and only while something is moving; a
settled screen draws zero frames. The performance HUD (`Mod+Shift+D` in
`byard dev`) shows what each frame spends.
