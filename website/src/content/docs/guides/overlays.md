---
title: Overlays
description: Dialogs, dropdowns, tooltips and menus above everything else, anchored to the element they belong to.
---

An `Overlay` draws above the rest of the view. Show one with `when`:

```byld
View Main() {
    var open = false

    Column #[p: 24] {
        Button("Delete") => open = true
    }

    when open {
        Overlay #[modal: true] {
            Box #[at: (40, 120), bg: 0x1E1E2A, radius: 16, p: 20, width: 280] {
                Column #[gap: 12] {
                    Text("Delete this item?") #[size: 18]
                    Row #[gap: 8] {
                        Button("Cancel") => open = false
                        Button("Delete") => open = false
                    }
                }
            }
        }
    }
}
```

`modal: true` blocks input to what is behind it. `dismiss_on_outside` closes
it when the user clicks elsewhere.

## Anchored to an element

A dropdown belongs next to its field, and should follow it when the window
resizes. Name the anchor with `as`, and place the overlay against it:

```byld
View Main() {
    var query = "bu"

    Column #[p: 24] {
        TextField #[value: query, placeholder: "Search…", width: 220]
            as searchField => query = it
    }

    when query != "" {
        Overlay #[modal: false] {
            Box #[anchor_to: "searchField", anchor_edge: below, anchor_align: start,
                  anchor_gap: 6, width: match(searchField),
                  bg: 0x1C2430, radius: 10, p: 10,
                  dismiss => query = ""] {
                Text("Budapest")
            }
        }
    }
}
```

| Attribute | Meaning |
|---|---|
| `anchor_to` | the name given with `as` |
| `anchor_edge` | `above`, `below`, `before`, `after` |
| `anchor_align` | `start`, `center`, `end` along that edge |
| `anchor_gap` | the space between them |
| `anchor_flip` | flip to the other edge when there is no room (on by default) |
| `width: match(name)` | the anchor's own width |

`dismiss` fires when the user clicks outside the overlay (except on its
anchor) or presses Escape.

For a fixed position, `at: (x, y)` places the overlay in window coordinates.
