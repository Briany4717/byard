---
title: Byard compared
description: How Byard relates to Flutter, SwiftUI, Jetpack Compose, Qt, React Native and .NET MAUI.
---

Every framework here is a good choice for something. This page says plainly
where Byard is different, and where it is not yet ready.

| | Byard | Flutter | SwiftUI | Qt (QML) | React Native | .NET MAUI |
|---|---|---|---|---|---|---|
| Views written in | byld | Dart | Swift | QML + JS | JSX / TSX | XAML or C# |
| App logic in | Rust | Dart | Swift | C++ / JS | JS / TS | C# |
| Draws | itself, on the GPU | itself (Skia / Impeller) | platform | itself | platform widgets | platform widgets |
| Reactivity | fine-grained signals | rebuild + diff | attribute graph | property bindings | re-render + diff | bindings |
| Live reload keeps state | yes | yes | previews | partly | yes (Fast Refresh) | yes (Hot Reload) |
| Desktop | macOS, Windows, Linux | all three | macOS | all three | via community ports | Windows, macOS |
| Mobile | not yet | yes | iOS | yes | yes | yes |
| Web | no | yes | no | via WebAssembly | via React | no |
| Maturity | pre-alpha | stable | stable | stable | stable | stable |

## Where Byard is different

**A language made for views.** byld does one thing, so it can be checked
completely before it runs (every attribute, every type, every theme token)
and reloaded in place while the app keeps its state. The rest of the app is
Rust, with its performance and its ecosystem.

**Cost you can see.** Every attribute is either layout or paint, and the
reference says which. Paint changes never move anything, so animating them
is cheap; a still screen draws zero frames.

**Design as data.** Themes are declared in `byard.toml`: a colour system
derived from one seed colour (in OKLCH, contrast-checked), a type scale,
shapes, breakpoints, and fonts, shareable as a package.

**Networking without a backend layer.** HTTP, JSON, timers and storage are
built in and called from views, with results in `ok`/`err` arms; Rust
controllers use the same syntax.

## Where it is not ready

- No mobile or web targets yet.
- No accessibility tree yet (screen readers). This is required before 1.0.
- A small ecosystem: few packages, early editor support.
- The language and APIs will change before 0.1.

## Coming from…

- **Flutter:** a `Column` is a `Column`; `setState` becomes a plain assignment
  to a `var`; a `StatelessWidget` is a `View` with parameters; `Theme.of` is
  `inject Theme as t`.
- **SwiftUI / Compose:** `@State` / `remember { mutableStateOf() }` is `var`;
  `.padding()` and `Modifier.padding()` are `p:`; `withAnimation` / `animate*AsState`
  is `with anim.spring()` on the attribute itself.
- **React:** a component is a `View`; props are parameters; `useState` is
  `var`; `useMemo` is `let`, with dependencies tracked for you.
- **QML:** bindings work the same way (an attribute that reads a `var`
  updates with it); JavaScript handlers become byld actions, and C++ backends
  become Rust controllers.
