---
title: How Byard works
description: The threads, the frame, layout, text and the renderer, and why each is where it is.
---

## Two threads and a pool

```
 input ──▶ logic thread ──▶ frame ──▶ render thread ──▶ GPU
               ▲
               └── replies ◀── async pool (HTTP, timers, controllers)
```

- The **logic thread** runs your views: it applies input and replies, updates
  state, lays out, and writes a description of the frame (boxes, text,
  shapes, clips) into a buffer.
- The **render thread** takes the latest finished frame and draws it. It
  never waits for the logic thread, and the logic thread never waits for it:
  if the logic thread is slow, the screen keeps the last frame instead of
  stuttering mid-update.
- The **async pool** runs HTTP, timers and your controllers' methods. Their
  results are applied at the start of a logic tick, so a frame never sees half
  an update.

A view's state never leaves the logic thread. Only plain data crosses between
threads, which is what makes the design free of locks on the hot path.

## From view to pixels

1. **Reactivity.** A write marks what reads it; only marked views and values
   are recomputed ([Reactivity](/concepts/reactivity/)).
2. **Layout.** [taffy](https://github.com/DioxusLabs/taffy) computes flexbox
   and grid. Unchanged subtrees keep their layout from the last frame.
3. **Text.** [cosmic-text](https://github.com/pop-os/cosmic-text) shapes text
   with the same fonts that paint it, so measured and drawn widths never
   disagree. Shaped runs are cached by content.
4. **Encoding.** The frame is sorted into batches by pipeline (solid boxes,
   decorated boxes, text, vectors, canvas shapes, blur), so a screen of
   hundreds of elements is a handful of draw calls.
5. **Rendering.** [wgpu](https://github.com/gfx-rs/wgpu) draws them: Metal on
   macOS, Direct3D 12 or Vulkan on Windows, Vulkan or OpenGL on Linux. Only
   the regions that changed are redrawn.

## Why it draws its own widgets

Wrapping platform widgets gives native look and native bugs, three times
over. Drawing everything gives one behaviour on every platform, full control
of animation and effects, and a renderer that can be measured and optimised
as a whole.

## The two languages

byld describes interfaces and nothing else, which is what lets it be checked
completely, reloaded while the app runs, and kept fast. Rust does everything
else. They meet at two typed boundaries: controllers (Rust methods a view
calls) and native widgets (Rust elements a view uses).
