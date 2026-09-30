---
title: Navigation
description: Move between screens with stacks and tabs, pass parameters in paths, and handle deep links.
---

Navigation in Byard is state. A stack's path is a variable: setting it
pushes a screen, and setting it back pops one. There is no navigator object
to hold and no route table to register.

## A stack of screens

```byld
View Main() {
    var path = "/"

    NavStack(path: path) #[grow: 1, transition: slide, swipe_back: true] {
        route "/" {
            Column #[p: 24, gap: 12] {
                Text("Library") #[size: 24]
                Button("Open book 1") => path = "/book/1"
            }
        }
        route "/book/:id" {|params|
            Column #[p: 24, gap: 12] {
                Text("Book #{params.id}") #[size: 24]
                Button("Back") => back(path)
            }
        }
    }
}
```

- `route "/book/:id"` matches a pattern; `{|params|` names the parsed
  segments, so `params.id` is `"1"`.
- `back(path)` pops one screen. `swipe_back: true` lets the user drag from the
  window's left edge to go back, following the pointer.
- The screen underneath stays alive: its state is where the user left it.

| Attribute | Meaning |
|---|---|
| `transition` | `slide`, `slide_up`, `fade` or `none` |
| `swipe_back` | the edge-drag gesture |
| `deep_link` | whether an incoming link may navigate this stack |
| `max_depth` | the deepest the stack may grow |

`route_change` fires with the new path whenever it changes.

## Tabs

```byld
View Main() {
    var tab = "home"

    Column #[grow: 1] {
        NavHost(active: tab) #[grow: 1, transition: fade] {
            tab "home" { Text("Home") }
            tab "settings" { Text("Settings") }
        }
        Row #[gap: 8, p: 12] {
            Button("Home") #[selected: tab == "home"] => tab = "home"
            Button("Settings") #[selected: tab == "settings"] => tab = "settings"
        }
    }
}
```

Each tab keeps its own state, and a tab can hold its own `NavStack`, so every
tab has independent history.

## Deep links

`byard dev --deep-link byard://book/42` delivers a link at startup, as the
operating system would. A stack with `deep_link: true` navigates to the
matching route; from there it is an ordinary push, with its transition.
