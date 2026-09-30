---
title: Introduction
description: What Byard is, what it is for, and what makes it different.
---

Byard is a framework for building native desktop applications. You describe
the interface in **byld**, a small typed language for views, styles and state,
and write everything else (networking, storage, business rules) in ordinary
Rust. The two halves meet through generated bindings, not a bridge or a
serializer.

```byld
View Greeting() {
    var name = "world"

    Column #[gap: 12, p: 24] {
        TextField #[bind: name, width: 240]
        Text("Hello, {name}") #[size: 22]
    }
}
```

Type in the field and the text below it follows. There is no event handler to
write and no state to push: `name` is a variable, and anything that reads it
updates when it changes.

## What it is good at

- **Interfaces that feel fast.** A logic thread runs your views and produces a
  description of the frame; a render thread draws the latest one. Input never
  waits for a frame, and a frame never waits for the network.
- **Interfaces that look designed.** Themes with a full colour system (or one
  derived from a single seed colour), variable fonts, corner smoothing, blur,
  gradients, shadows, and animation on any paint property with one word:
  `with anim.spring()`.
- **A short loop.** `byard dev` reloads the window on every save and keeps the
  app's state. `byard check` validates a project without opening a window,
  which is what CI runs.
- **Knowing what things cost.** Every attribute is classed as *layout* or
  *paint*. Changing a paint attribute repaints one element and moves nothing,
  so animating it is cheap; a still screen draws zero frames.

## How it compares

If you know **SwiftUI** or **Jetpack Compose**, byld will look familiar: views
are declarations, state is local and reactive. Unlike them, Byard renders
itself instead of wrapping platform widgets, so an app looks the same on
macOS, Windows and Linux.

If you know **Flutter**, the renderer will look familiar: Byard also draws
every pixel. Unlike Flutter, views are written in a language made only for
views, and the rest of the app is Rust rather than Dart.

The full comparison, including Qt, React Native and .NET MAUI, is in
[Byard compared](/concepts/comparison/).

## Status

Byard is **pre-alpha**. The engine, the language and the tools work, and the
repository builds a multi-screen reference app (Aura Weather). The language
and the Rust APIs will still change before 0.1, and nothing is published to
crates.io yet.

| Platform | Status |
|---|---|
| macOS | Supported |
| Windows | Supported |
| Linux (X11 and Wayland) | Supported |
| iOS, Android | Not yet |
