# Layout

```byld
View Main() {
    Column #[p: 20, gap: 16, grow: 1] {
        Row #[align: center] {
            Text("Inbox") #[size: 22, weight: bold]
            Spacer
            Button("Compose") #[bg: 0x3B82F6, color: 0xFFFFFF, radius: 8]
        }
        Box #[bg: 0x1E1E2A, radius: 12, p: 16, gap: 4] {
            Text("Ada Lovelace") #[color: 0xFFFFFF, size: 16]
            Text("The engine might compose elaborate music.") #[color: 0x9AA0AC, size: 13]
        }
        Spacer
        Text("2 unread") #[color: 0x9AA0AC, size: 12]
    }
}
```

Layout in Byard is flexbox. Every container lays its children out along one axis,
the *main axis*, and you say how they are spaced and aligned. The engine does the
arithmetic, and only containers whose inputs changed are laid out again.

## The containers

| Element | What it does |
|---------|--------------|
| `Column` | Children top to bottom |
| `Row` | Children left to right |
| `Box` | A container that is a column unless you say `direction: row` |
| `Grid` | Children in rows and columns of a template you write |
| `ZStack` | Children on top of each other |
| `ScrollView` | A window onto content that is taller or wider than it |
| `Overlay` | A layer above everything, such as a dialog or a menu |
| `Spacer` | Empty space that grows to fill what is left |

`Box`, `Column` and `Row` take the same attributes. Use `Column` and `Row` when
you mean a stack, and `Box` when the thing is a card or a surface with a
background. The names carry intent for the reader and cost nothing.

## Size

`width` and `height` are in logical pixels, so they mean the same on a dense
screen as on an ordinary one. Without them a container is as big as its content,
and a column fills the width it is given.

`grow` hands out whatever room is left on the main axis, in proportion. Two
children with `grow: 1` and `grow: 2` split it one to two. `Spacer` is a child
that does nothing but `grow`. The root of a screen usually says `grow: 1`, so it
fills the window instead of hugging its content.

`basis` is the size a child starts from on the main axis, its width in a `Row` and
its height in a `Column`, before `grow` hands out what is left. A `Box #[basis: 100,
grow: 1]` and another `Box #[basis: 200, grow: 1]` in a 500 wide row end up 200 and
300 wide: each gets its basis, and the 200 left over is shared equally. `Box`,
`Row`, `Column`, `Button`, `ScrollView`, `Grid`, `ZStack`, `Clip`, `Spacer` and `Text`
take it. An element that lays itself out from its own content or its own `width` and
`height` (`Image`, `Canvas`, `TextField`, `Toggle`, `Slider`, `Checkbox`,
`RadioButton`, `VectorIcon`) has nothing for it to set, and `basis` there is an
unknown attribute.

```byld
View Main() {
    Row #[width: 500, height: 40] {
        Box #[basis: 100, grow: 1, bg: 0x3B82F6] {}
        Box #[basis: 200, grow: 1, bg: 0x8FD19E] {}
    }
}
```

`shrink` is the other half of `grow`: what a child gives up when its siblings ask
for more than the row has. It is `1` by default, so a child with a `width` is a size
to start from and not a floor, as in CSS, and a 24 wide icon beside something wider than
the row is squeezed with it. `shrink: 0` keeps a child at its size and leaves the
squeezing to the others. A `Spacer`, and a `TextField` or `Slider` that has both a `width`
and a `grow`, never shrink below their size, as they always did. Every element in a `Row` or
`Column` takes `shrink`, and so does `Text`.

```byld
View Main() {
    Row #[width: 170, gap: 16, height: 40, align: center] {
        Box #[bg: 0xF2B8B5, width: 24, height: 24, radius: 12, shrink: 0] {}
        Clip #[grow: 1, width: 0, height: 10] { Box #[bg: 0x4F5B66, width: 220, height: 10] {} }
    }
}
```

Without `shrink: 0` the circle is squeezed to a sliver by the wide bar beside it.
A child never shrinks below what its content needs, so the bar must be told it may:
`width: 0` with `grow: 1` starts it from nothing and gives it what is left, and the
`Clip` cuts the bar to that. A `Clip` lays what is inside it out at its own size, at any
width of its own, and cuts the rest off; a child fills it only if it asks
(`align_self: stretch`). So an `on measure` there reads the content's width, also while a
label slides open. A one-line `Text` between two icons takes the same
`grow: 1, width: 0`, or it pushes the icon after it out of the row.

### Minimum and maximum

`min_width`, `max_width`, `min_height` and `max_height` bound the size layout settles
on, in logical pixels: a size under the minimum is raised to it, one over the maximum
is lowered to it, and when the two disagree the minimum wins, as in CSS. They work on
everything that takes `width` and `height`, so a card that is "at most 560 wide" and a
chip that is "at least 32 high" are one attribute each, and they hold when the content
or the window changes, which a `width` does not. Like every layout attribute they take
a value that may be computed but not animated.

What is in a `Row` is never made narrower than its longest word, so a name or a path that
is one long word pushes what comes after it out. `min_width: 0` on the element that takes
the room left (`grow: 1, basis: 0, min_width: 0`) lets it be narrower, and a text in it with
`max_lines: 1` ends in `…` there.

```byld,fragment
Box #[bg: 0x2B2930, radius: 12, p: 16, max_width: 560, min_height: 48] {}
```

A `Button` has a minimum already, the theme's touch size; writing `min_height` or
`min_width` on the button replaces it.

## Space

`gap` is the space between children. `p` is padding, inside the container, and
`m` is margin, outside it. Both take one number for all sides, or a pair or quad:

| Written | Means |
|---------|-------|
| `p: 12` | 12 on every side |
| `p: (8, 16)` | 8 above and below, 16 left and right (vertical, horizontal) |
| `p: (4, 8, 12, 16)` | top, right, bottom, left, in CSS order |
| `p: (top: 20, horizontal: 24)` | named sides, in any order |

Named sides are `top`, `right`, `bottom`, `left`, `horizontal` and `vertical`. A
named form cannot mix with a positional one, and naming a side twice, or `left`
beside `horizontal`, is an error. Single sides have short forms too: `pt`, `pr`,
`pb`, `pl`, and for margin `mt`, `mr`, `mb`, `ml`, `mx` and `my`.

Each slot of a tuple is an expression, and a `?:` may choose between a tuple and a
number: `p: wide ? (8, 24) : 12`. Sizes, gap, padding and margin move with `with`,
also inside `on pressed` and the other state blocks; see [Motion](motion.md).

A `let` written inside a `for` or `when` body is defined there, per row, and can feed
any value in it: `for i, x in xs { let q = i + 3  Box #[radius: q] {} }`.

### A row that wraps

A `Row` with `wrap: true` moves the children that do not fit to a new line, the way a
set of chips does in a narrow window. `gap` is the space between neighbours on a line and
`row_gap` the space between lines; `row_gap` is `gap` when it is not written.

```byld
View Chip(label: Str) {
    Text(label) #[bg: 0xD0BCFF, color: 0x1D1B20, radius: 8, p: (6, 12)]
}

View Main() {
    Row #[wrap: true, gap: 8, row_gap: 12, width: 220, p: 10] {
        Chip("Bluegrass")
        Chip("Jazz")
        Chip("Folk")
        Chip("Electronic")
    }
}
```

The row is as tall as its lines. `wrap` can be a value, so a row can wrap only on a
narrow window. `row_gap` without `wrap: true` is an error, since there are no lines to
put space between, and only `Row` wraps. See `crates/byard-cli/examples/layout`.

## Alignment

Two attributes position children, and they work on different axes.

- `justify` places them along the main axis: `start`, `center`, `end`,
  `between`, `around` or `evenly`.
- `align` places them across it: `start`, `center`, `end`, `stretch` or
  `justify`.

```byld
View Main() {
    Column #[p: 20, gap: 12, width: 320] {
        Row #[bg: 0x1E1E2A, p: 8, justify: between] {
            Text("left") #[color: 0xFFFFFF]
            Text("middle") #[color: 0xFFFFFF]
            Text("right") #[color: 0xFFFFFF]
        }
        Row #[bg: 0x1E1E2A, p: 8, height: 60, justify: center, align: center] {
            Text("centred both ways") #[color: 0xFFFFFF]
        }
        Row #[bg: 0x1E1E2A, p: 8, gap: 8] {
            Box #[bg: 0x3B82F6, height: 24, grow: 1] {}
            Box #[bg: 0x8FD19E, height: 24, grow: 2] {}
        }
    }
}
```

One child can ignore its parent's `align` with `align_self`, which takes the same words
(`start`, `center`, `end`, `stretch`). It places that child across the main axis and leaves
the others where `align` puts them. A bare `Column` child stretches to the column's width;
`align_self: center` makes it its own width and centres it. `Text`, `TextField` and the other
elements take it too, and so does a child of a `Grid`.

```byld
View Main() {
    Row #[width: 360, height: 80, gap: 12, align: start, p: 8] {
        Box #[bg: 0x3B82F6, width: 60, height: 24] {}
        Box #[bg: 0x3B82F6, width: 60, height: 24, align_self: center] {}
        Box #[bg: 0x3B82F6, width: 60, height: 24, align_self: end] {}
        Box #[bg: 0xE4A11B, width: 60, align_self: stretch] {}
    }
}
```

## Grid

A `Grid` takes a template for its columns, and optionally its rows, as text.

```byld
View Main() {
    Grid #[columns: "1fr 1fr 1fr", gap: 12, width: 400, height: 240, p: 12] {
        Box #[bg: 0x381E72, radius: 12, col_span: 2, p: 12] { Text("Revenue") #[color: 0xFFFFFF] }
        Box #[bg: 0x4A4458, radius: 12, p: 12] { Text("Users") #[color: 0xFFFFFF] }
        Box #[bg: 0x633B48, radius: 12, p: 12] { Text("Orders") #[color: 0xFFFFFF] }
        Box #[bg: 0x1F3A34, radius: 12, col_span: 2, p: 12] { Text("Latency") #[color: 0xFFFFFF] }
        Box #[bg: 0x2A2A3A, radius: 12, row: 3, col_span: 3, p: 12] {
            Text("Notes, placed in row 3") #[color: 0xFFFFFF]
        }
    }
}
```

In a template, `1fr` is a share of the free space, a bare number is a width in
pixels, and `auto` fits the content. `repeat(3, 1fr)` is three equal columns.
Children fill the cells in order, left to right and then down. `col_span` and
`row_span` make one cover several cells, and `col` and `row` put one in a cell of
your choosing, counting from 1. `gap` spaces both directions, and `col_gap` and
`row_gap` set each on its own. A template that does not parse is an error that
says so.

## ZStack

A `ZStack` puts its children in the same rectangle, the last one on top. A child
smaller than the stack is placed by `alignment`, which defaults to `center`:

```byld
View Main() {
    ZStack #[width: 260, height: 150, alignment: bottom_end] {
        Box #[bg: 0x1F3A34, radius: 16, width: 260, height: 150] {}
        Box #[bg: 0xF2B8B5, radius: 12, width: 44, height: 26, m: 8] {}
    }
}
```

The values are `center`, `top`, `bottom`, `start`, `end`, and the corners
`top_start`, `top_end`, `bottom_start` and `bottom_end`. They place a child along both axes,
whether the stack is wider than its children or not.

A child that should fill the stack says `grow: 1` or `align_self: stretch`. It then takes the
stack's whole width and height, unless it has a `width` or a `height` of its own, which it
keeps, and along that axis it sits where `alignment` puts it (a `Box #[height: 1, align_self:
stretch]` in a `bottom_start` stack is a rule across the bottom). This is how an overlay or a background layer is written:

```byld
View Main() {
    ZStack #[width: 200, height: 80] {
        Box #[bg: 0x1F3A34, radius: 12, grow: 1] {}
        Text("On top") #[color: 0xFFFFFF, size: 16]
    }
}
```

## ScrollView

A `ScrollView` holds content larger than itself and scrolls it with the wheel, a
trackpad or a drag. It keeps where it is by itself: give its `offset` a `var` when you
want to read it or set it. What it needs is a size: a `height` and `width`, `grow`
inside a parent that has room to give (a screen whose root says `grow: 1` does), or a
parent's own size. A `ScrollView` that grows takes what its siblings leave, however
long its content is:

```byld
View Main() {
    var y = 0.0

    Column #[p: 20, gap: 12, width: 340] {
        ScrollView #[width: 300, height: 180, offset: (0, y), bg: 0x1E1E2A, radius: 12] {
            Column #[p: 12, gap: 8] {
                for i in [1, 2, 3, 4, 5, 6, 7, 8, 9, 10] {
                    Text("Row {i}") #[color: 0xFFFFFF, size: 16]
                }
            }
        }
        Slider #[bind: y, min: 0.0, max: 300.0, step: 1.0, width: 300]
    }
}
```

`radius` rounds what it holds along with its `bg`.

`offset: (x, y)` is two-way. Dragging writes the `var`, and writing the `var`
moves the content. `axis` is `vertical` (the default), `horizontal` or `both`.
What scrolls sideways is not stretched to the width of the view, unless you write its
`align`. A strip (`axis: horizontal`) with `align_self: stretch` is as wide as its column,
however long its content is.
Each axis can be written on its own, in `offset: (y: y)` or as `offset.y: y`. The pointer
moves an axis written as a `var`, and one `axis` names that `offset` leaves out. An axis
written as any other value is where the program puts it.
What it holds may get shorter, as a list does when it is filtered: a view that was further
down is then at the new end, and its `var` says so. A number past the end is the end too.
A wheel or a drag moves what is on top under the pointer, and at its end the `ScrollView`
around that. What an `Overlay` with a scrim covers does not move.

For a long list, add `windowed: true` (and optionally `row_height`, which defaults to
`44` logical pixels as an initial estimate). Byard lays out and paints the visible rows
plus a few on either side, and refines measured heights as rows enter view so rows may
have variable heights (margins included). Put spacing in each row's own height or margin,
not the container's `gap`. The list fills whatever size the view ends up with, so `grow: 1`
works as well as a `height`. Windowing is for a list that scrolls up and down: a
`ScrollView` with `axis: horizontal` or `both` builds all of its content.

For a vertical `ScrollView` containing a single `Column` with one stateless `for` (keyed
or unkeyed), Byard can also reuse mounted rows as they scroll into view. Use a single
stateless root per item, such as a `Row` of labels. In `for i, item in items`, `i` always
refers to the full list. Stateful rows and rows with local state, focusable controls or
animations keep their own instances. When filtering the list, reset the offset to return
to the top.

The keyboard reaches everything in a `ScrollView`, in view or not: Tab and Shift+Tab
go through the controls in order, and the view scrolls to show the one that takes focus.
An element that asks for focus, with `autofocus` or by writing `true` to the `var` bound to
`focused:`, is shown the same way.
In a `windowed` list the rows near the view are the ones within reach, and moving to the last
of them builds the next; Shift+Tab from the first control wraps to the last row built.

A `ScrollView` also snaps to pages or items (`snap: page`, `snap: item`, with
`snap_align`), reports `page` and `page_count`, calls `end_reached =>` near the
end for infinite lists, and can pull to refresh (`pull_refresh: true` with
`refresh =>`). A header that shrinks as you scroll is `collapse_header: true`
with `collapse_min`; the header is its first child, and keeps the `height` it is given
whatever the content below measures; the children of that header read the engine's
`scroll_fraction`, from 0 to 1. The header is the first thing the `ScrollView` draws: a
box, a `when` arm or a view you wrote, which may take `scroll_fraction` as an argument
(`TopBar(fraction: scroll_fraction)`). `collapse_header` may be a value as well as `true`
(`collapse_header: top != none`); when it is `false` nothing is pinned and `scroll_fraction`
stays 0. The `scrolling` example shows each one working.

## Overlay

An `Overlay` is drawn above everything else, in the window's own space and not in
its parent's flow. It takes no room where it is written. Use it for dialogs,
sheets, menus and tooltips.

```byld
View Main() {
    var open = true

    Column #[p: 20, gap: 12, grow: 1] {
        Text("The page")
        Button("Open the sheet") => open = true
    }

    when open {
        Overlay #[dismiss => open = false] {
            Box #[anchor: bottom, bg: 0x333344, radius: 16, p: 20, gap: 8] {
                Text("A sheet") #[color: 0xFFFFFF, size: 18]
                Button("Close") #[color: 0xFFFFFF] => open = false
            }
        }
    }
}
```

By default an overlay is *modal*: a scrim covers the page and takes its input.
The scrim is the theme's `scrim` colour at 32%, which is black unless the theme says
otherwise; `scrim: 0x80000000` gives the overlay another colour,
and a fully transparent one draws none. A child that fills the whole window is
taken for a scrim you wrote yourself, and then no other is drawn. A non-modal
overlay has no scrim. The scrim fades with the overlay's first element: when that element's
`opacity` is animated (an `on enter { opacity: 0.0 }` and `on leave`), the scrim arrives
and goes with it. `dismiss =>` runs when the scrim is tapped (a press outside
the overlay's content, not on a panel, its padding or a field in it) or Escape is
pressed. A child places
itself with `anchor`: `center`, `top`, `bottom`, `start` or `end`.
`at: (x, y)` puts a child at an exact offset from the window's top-left instead.

### Anchored to an element

A dropdown or a tooltip belongs next to the thing that opened it. Name that
element with `as name` after its attributes, and point the overlay's child at it
with `anchor_to`:

```byld
View Main() {
    var query = "bu"

    Column #[p: 24, gap: 16, grow: 1] {
        TextField #[bind: query, placeholder: "Search locations", width: 240] as searchField
    }

    when query != "" {
        Overlay #[modal: false] {
            Box #[anchor_to: searchField, anchor_edge: below, anchor_align: start,
                  anchor_gap: 6, width: match(searchField), bg: 0x1C2430, radius: 10, p: 10,
                  dismiss => query = ""] {
                Text("Bucharest") #[color: 0xE7ECF2]
                Text("Budapest") #[color: 0xE7ECF2]
            }
        }
    }
}
```

`modal: false` keeps the page live under the overlay. The panel hangs below the
field (`anchor_edge` is `above`, `below`, `before` or `after`), lines up with its
start (`anchor_align` is `start`, `center` or `end`), sits 6 pixels off
(`anchor_gap`) and is as wide as the field (`width: match(searchField)`). If there
is no room below, it flips above. `dismiss =>` here runs on a press outside both
the panel and its anchor, and it needs an `anchor_to` on the same element.

`anchor_to` takes the name itself, not a text. The name is looked up in the view the
overlay is written in, so a view called a hundred times, a tooltip, anchors each copy to
its own element and needs no name of its own. A text, `anchor_to: "searchField"`, still
works and is looked up in the whole window; it is a warning, which points at the name
form. A name no element is tagged with is `UnknownStateTarget`.

The name may be on a view of yours, `SaveButton() as save`, and is then that view's root. It may
be inside a `when`, and `anchor_to: small ? few : more` picks between two of them.

### Where focus goes

An overlay that is modal, or whose first element with a role is a `dialog` or a `menu`,
is a focus scope. When it appears focus moves into it: to the element marked
`autofocus: true`, else to the first one Tab would reach, else nowhere, so the keys go to
the overlay and not to the page. Tab cycles inside it. When it goes, or starts to leave,
focus goes back to the element that had it; if that is gone, to the nearest focusable
element around where it was. A focus that moved by itself shows its ring only if the
overlay was opened by a key. A tooltip, or a list of suggestions, is not a scope and
leaves focus where it is.

The same rule holds after it has opened: an element with `autofocus: true` drawn into an
overlay that is already open (the next page of a dialog replacing the last) takes focus the
first time it is drawn, if nothing in that overlay has focus then. Focus that is on another
element of the overlay stays where it is. Only the topmost overlay does this.

`Escape` dismisses the topmost overlay that has a `dismiss`, and only that one, so a
submenu closes before its menu. `focused: v` goes both ways: writing `v = true` moves
focus to the element, `v = false` takes it away.

### Menus

<!-- ignore: a piece of a larger view, with names it does not declare -->
```byld,ignore
Column #[a11y_role: menu] {
    Button("Copy") #[a11y_role: menu_item] => copy()
    Button("Share") #[a11y_role: menu_item, a11y_expanded: sub] as share => { sub = true }
}
```

A `menu` is one Tab stop, entered at its selected item (`a11y_selected`), else the first.
Up and Down move between its `menu_item`s and wrap, Home and End go to the ends, Enter and
Space press. A menu written as a `Row` runs along Left and Right. A menu item that writes
`a11y_expanded: false` opens a submenu with Right (or Enter); the submenu is an overlay
with a `menu` in it, takes focus, and closes with Left or Escape, returning focus to the
item.

### Passing the pointer through

`interactive: false` takes an element and what is in it out of hit-testing: presses,
hover and the wheel go to what is under it. It is still drawn and still in the
accessibility tree. A tooltip is one.

A `ScrollView` takes the pointer in all of its rectangle, which a list over something else
may not want. With `input: content` it takes it only where something it holds is, and the
room around its pieces and between them belongs to what is under it. A piece is anything that
draws or listens, however deep in the columns and rows that arrange it. The wheel and a drag
scroll the list from a piece. In a [panel](panels.md#the-input-region) the presses between
them reach the window underneath:

```byld,fragment
var notes = ["The build is done", "Lunch at two"]
ScrollView #[width: 360, grow: 1, input: content] {
    Column #[gap: 12] {
        for note in notes { Box #[p: 12, radius: 8] { Text(note) } }
    }
}
```

## Images and icons

```byld,fragment
Image("assets/photo.png") #[width: 120, height: 80, fit: cover, radius: 12]
```

`Image` shows a picture from a path. A relative path, here and in `VectorIcon`, is looked for
in the project's directory, the one with `byard.toml` (for a lone `.byd` file, the file's
own), wherever the program is started from. That includes a path written in a package's view:
a package ships fonts and theme, not pictures. `fit` is `fill`, `contain` (the default),
`cover` or `none`. It takes `radius`, `smooth` and `opacity`, and the layout
attributes. A changed file reloads under `byard dev`. `VectorIcon("path.svg")` shows
a single-colour vector icon, tinted with `color` and sized with `size`.

## Knowing your own size

For the window's size, not an element's, there is `window.width` and `window.height`, which a
`when` can read to choose between a bar and a rail
([styling](styling.md#the-window-as-a-value)). In a program with several windows it is the
size of the window the element is in ([several windows](windows.md)).

Sometimes a child needs to know how wide its parent turned out. `on measure` runs
an action whenever the element it is written in has been laid out, with the
result as `it`:

```byld
View Main() {
    var w: Float = 0.0

    Column #[p: 20, grow: 1] {
        on measure => { w = it.w }

        Text("This card is {w:.0} wide")
        Canvas #[width: w - 40.0, height: 40, bg: 0x1E1E2A] {
            line(x1: 8, y1: 20, x2: w - 48.0, y2: 20, stroke: 0x3B82F6, stroke_width: 3)
        }
    }
}
```

`it.w` and `it.h` are the element's width and height, and `it.x` and `it.y` its
position in its parent, in points, as laid out (before `translate` and `scale`). A
sliding tab indicator keeps the selected tab's `it.x` and `it.w` and moves to them with
`translate.x: ix with …`. A change of position alone fires `on measure` too. The first
measurement of an element is not a change: a value it writes is drawn at once (an animation whose value reads it starts there; nothing else on that frame is affected), where an
indicator would otherwise grow from 0 to its place on the first frame; every later one
moves with its `with`. The line is drawn to the
measured width and not to a number written in the file, so it stays right as the
window resizes. Use the measurement downward: a parent measures, its children
read the number. The other way round never settles: a parent that is as wide as its
content, whose child is as wide as the parent, grows by the padding on every frame.
A card with a fixed or filled width, whose field takes `w - 32`, is the downward case and
is stable.

## Text

`Text` is the one element that shows words. Its content may be any text, with
[interpolation](expressions.md#text-and-interpolation), and it wraps to the width
its parent offers. `wrap: false` keeps it on one line. The look of text is covered under [styling](styling.md).

A `Text` takes the attributes that place a child in a `Row` or `Column`: `width`,
`height`, `grow`, `shrink`, `basis`, `align_self`, and `p` and `m` with their sides. It
can also have a background, `bg` and `radius`, drawn behind the words over the whole box,
`p` included (see [styling](styling.md#text)). `Text("Title")
#[grow: 1]` takes the room left in its row after its own size, as a `Box` does, so
two `grow: 1` texts of different lengths are not equal halves. `basis: 0` makes
them start from nothing, and a column of such cells lines up from row to row.
`p` insets the words inside the text's own box, `m`
leaves room around it. A `Text` has no children, so `gap`, `align` and `justify`
do not apply (its `align` positions the words, see [styling](styling.md)).

`max_lines: 2` stops the text after two lines: the `Text` is at most that tall and the
last line ends in `…` where words were left out. `overflow: clip` cuts without the mark,
and `overflow: ellipsis` is what `max_lines` does without it. It is how a list item or
a card keeps its supporting text to a line or two. `overflow` without `max_lines`, and
`max_lines` on a `wrap: false` text, are errors; `max_lines` must be 1 or more.

`selectable: true` lets a person select in a text with the pointer and copy it, for an address,
an error or what a command printed. A double press takes a word and a third one its line, `Shift`
with the arrows, Home and End changes how far it goes, and `Mod`+A and `Mod`+C select it all and
copy it. The selection is in one `Text` at a time and goes when you press anywhere else. One that
grows at its end, such as a log, keeps what was selected. Tab does not stop at it, and `selection`
is the colour behind what is selected:

```byld,fragment
var output = "error: could not find `main`"
Text(output) #[selectable: true, size: 13]
```

```byld,fragment
Text("A long supporting line") #[max_lines: 2, size: 14]
```

`wrap: false` with a `width` makes a cell of exactly that width, whatever the text
measures. Words that do not fit are clipped at the cell's edge, not drawn over the
next cell, which is what a table column needs. Without a `width` a one-line text is
as wide as its words and overflows its parent. Spaces in a text are text: leading
and trailing ones are drawn and take room, `Text("   {error}")` is indented.

Next, [styling](styling.md) makes all of this look like something.
