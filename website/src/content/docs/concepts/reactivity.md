---
title: Reactivity
description: How a change to one variable updates exactly what depends on it, and nothing else.
---

Byard's reactivity is **fine-grained**: there is no virtual tree to diff. Each
`var` is a signal, each `let` a memo, and each element attribute a
computation that remembers which signals it read.

## Mark and pull

When a `var` is written:

1. **Mark.** Everything that read it (memos, attributes, `when` conditions,
   `for` lists) is marked dirty, transitively. Nothing is recomputed yet.
2. **Pull.** At the next frame, only marked computations run, each at most
   once. Memos recompute lazily, when something reads them, against a fully
   settled set of marks, so a value that depends on two changed inputs is
   never computed from one old and one new.
3. **Write.** A recomputed attribute is written to the frame only if its
   value actually changed; an identical result writes nothing and repaints
   nothing.

```byld
View Main() {
    var first = "Ada"
    var last = "Lovelace"
    var shout = false
    let full = "{first} {last}"

    Column #[gap: 8, p: 24] {
        Text(shout ? "HELLO {full}" : full)
        Text("Initials: {first.slice(0, 1)}{last.slice(0, 1)}")
        Button("Shout") => shout = !shout
    }
}
```

Pressing **Shout** reruns only the first `Text`: `full` did not change, and
the second `Text` does not read `shout`.

## Consistency

All writes in one tick (an input, a reply, a timer) are applied before the
pull, so a frame never shows some of them and not others. Replies from the
network arrive between ticks, never during one.

## Structure

`when` and `for` are reactive too. A `when` that flips mounts or unmounts its
branch, running its `on mount` / `on unmount`. A `for` over a list keeps the
elements whose items did not change.

## Why not a virtual tree

A virtual tree rebuilds a description of the view and diffs it against the
last one, on every change. Fine-grained tracking skips both: the work a
change causes is proportional to what depends on it, not to the size of the
view.
