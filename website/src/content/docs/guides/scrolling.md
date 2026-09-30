---
title: Scrolling
description: Scroll long content, snap to items or pages, pull to refresh, collapse headers and load more at the end.
---

```byld
View Main() {
    let rows = ["Mercury", "Venus", "Earth", "Mars", "Jupiter", "Saturn", "Uranus", "Neptune"]
    ScrollView #[height: 240] {
        Column #[gap: 8, p: 16] {
            for name in rows {
                Box #[bg: 0x1E1E2A, radius: 10, p: 14] { Text(name) }
            }
        }
    }
}
```

A `ScrollView` scrolls with the wheel, the trackpad and by dragging.
`axis: horizontal` (or `both`) changes the direction.

## Reading and setting the position

`offset: (x, y)` bound to a variable reports the position as it scrolls and
moves it when you assign it:

```byld
View Main() {
    var y = 0.0
    Column {
        Button("Back to top") => y = 0.0
        ScrollView #[height: 200, offset: (0, y)] {
            Column #[gap: 8] {
                Box #[height: 600, bg: 0x1E1E2A] {}
            }
        }
    }
}
```

## Snapping

| Attribute | Meaning |
|---|---|
| `snap: item` | settle on the nearest child |
| `snap: page` | settle on whole pages, like a carousel |
| `snap_align` | where an item settles: `start`, `center`, `end` |
| `snap_spring` | the spring it settles with |
| `page` | the current page, read and written |

A fling carries momentum before it settles. `page_change` fires on each new
page.

## Pull to refresh

`pull_refresh: true` lets the user pull past the top; `refresh` fires when
they let go far enough, and `refreshing: true` keeps the indicator spinning
until your data arrives.

## Collapsing header

`collapse_header: true` shrinks the first child as the content scrolls up, to
`collapse_min` pixels, with an optional `collapse_parallax`.

## Long lists

`end_reached` fires as the user nears the end (`end_threshold` sets how
near), which is where to load the next page. `windowed: true` with
`row_height` lays out only the rows on screen, for lists of thousands of
rows.
