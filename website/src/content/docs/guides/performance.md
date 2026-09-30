---
title: Performance and the dev loop
description: Read what a frame costs, find what is slow, and write views that stay fast.
---

## The status line

`byard dev` prints one line per frame that did work:

```
.    frame 8.2ms · work 3.1ms · idle 5.1ms · 42 boxes · layout retained
```

`work` is what the frame cost, `idle` what was left of the frame budget, and
`layout retained` means layout was reused rather than recomputed. `--profile`
(or `Mod+Shift+P`) expands it into a per-scope breakdown.

## The HUD

`Mod+Shift+D` opens an in-window overlay with frame times against the
budget, split by what spent them: your app, or the dev tools themselves. The
budget is the display's refresh rate unless `[dev] frame_budget` says
otherwise.

## Traces

```sh
byard dev --trace app.json
```

writes a Chrome trace of every frame; open it in [Perfetto](https://ui.perfetto.dev)
or `chrome://tracing` for a flame chart of layout, text shaping, encoding and
GPU time.

## Writing fast views

- **Prefer paint attributes for anything that moves.** `translate`, `scale`,
  `rotate`, `opacity` and colours repaint one element and move nothing.
  Animating `width` or `p` relays out.
- **Keep state close to where it is read.** A write recomputes what reads it,
  and nothing else.
- **A still screen costs nothing.** Byard draws when something changed and
  otherwise sleeps: no frames, no CPU. A timer or an infinite animation keeps
  frames coming, so stop them when their screen goes away (a view's timers
  stop on their own).
- **Long lists:** `ScrollView #[windowed: true, row_height: 48]` lays out only
  the rows on screen.
- **Many shapes:** a [native widget](/guides/native-widgets/) draws thousands
  of items in one batch.

The [element reference](/reference/elements/) marks every attribute as
*layout* or *paint*.
