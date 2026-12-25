# Events and actions

```byld
View Main() {
    var count = 0
    var note = "nothing yet"

    Column #[p: 24, gap: 12, grow: 1] {
        Text("{count} taps, last was {note}") #[size: 18]

        Button("Add") #[bg: 0x3B82F6, color: 0xFFFFFF, radius: 8] => count++

        Box #[bg: 0x1E1E2A, radius: 12, p: 16,
              tap => note = "a tap",
              double_tap => note = "a double tap",
              long_press => note = "a long press"] {
            Text("Tap, double tap or hold me") #[color: 0xFFFFFF]
        }

        Button("Reset") => {
            count = 0
            note = "a reset"
        }
    }
}
```

An *event* is something the user does to an element. An *action* is what you run in
answer. You attach one to the other with `=>`.

## Writing a handler

There are two spellings, and they mean the same:

```byld,fragment
var count = 0
Button("Add") => count++
Button("Add") #[tap => count++]
Text("{count}")
```

The first, `=>` after the element, is a shorthand for `tap`. The second names any
event inside the attributes. Use the shorthand for the one thing a button does, and
the named form for everything else, or when an element has more than one handler.

An action is one statement, or several in braces. It runs when the event fires, on
the logic thread, and everything it changes shows on the next frame.

## What an action can do

- **Assign**: `x = 1`, `x += 2`, `x -= 2`, and the shorthands `x++` and `x--`.
- **Write a list or record**: `todos = todos.push(item)`. See
  [expressions](expressions.md).
- **Run a named action**: `add(2)`, where `let add = (by: Int) => { … }`.
- **Branch** with `if`, `else if` and `else`.
- **Name a value** with `let`, which holds for the statements after it.
- **Call a controller or the network**, and handle the answer. See
  [data and I/O](data-and-io.md).
- **Navigate**: `back(path)`, `replace(path, "/x")`, or write a path variable. See
  [navigation](navigation.md).

```byld
View Main() {
    var count = 0
    var message = ""

    Column #[p: 24, gap: 12] {
        Text("{count} {message}") #[size: 18]
        Button("Add, up to 5") => {
            let next = count + 1
            if next > 5 {
                message = "that is the limit"
            } else {
                count = next
                message = ""
            }
        }
    }
}
```

`if` works in any action: a button's, a lifecycle one, a reply arm. It needs braces
around each branch. `for item in items { … }` runs a block for each item of a
list, and `return` ends the action early; see [actions](language-reference.md#actions).
To change a list, write it back with `map` and `filter`.

## The events

Every element except `Spacer` takes the pointer events:

| Event | Fires |
|-------|-------|
| `tap` (also `click`) | A press and release in the same place, quickly |
| `double_tap` | Two taps close together |
| `long_press` | A press held without moving, about half a second: it fires while held, not on release. Over a child that takes the press, the nearest `long_press` above it fires |
| `secondary` | A right click, or a two-finger tap |
| `pointer_down`, `pointer_up` | The raw press and release |
| `pointer_move` | The pointer moves over the element |
| `pointer_enter`, `pointer_leave` (or `pointer_exit`), `hover` | The pointer comes, goes, is over |
| `focus_in`, `focus_out` | Focus arrives in the element or anything inside it, and leaves all of it. A press that focuses it counts, as `focusin` does in a browser; what only the keyboard sets is the state `focus_visible` |
| `wheel` | A mouse wheel or trackpad scroll: `e.dx`, `e.dy`, `e.phase` and `e.precise` |
| `pinch`, `rotate` | A trackpad pinch or twist: `e.scale` (since the last event), `e.angle` (degrees), `e.phase` |
| `swipe` | A two-finger swipe: `e.direction` (`"left"`, `"right"`, `"up"`, `"down"`), `e.progress` (0 to 1), `e.phase` |
| `smart_zoom` | A two-finger double tap: `e.at` is `{ x, y }` |
| `drag_start`, `drag`, `drag_end` | A held press moves past a few pixels; moves on; is released |
| `focus`, `blur` | The element gains or loses keyboard focus |

`pointer_enter`, `pointer_leave`, `focus_in` and `focus_out` are about the element and
everything inside it, once per crossing and not for a move between its children, so a
wrapper around a slot hears them for whatever the slot holds. They do not make an element
focusable. `interactive: false` lets the pointer through an element.

A wheel's `e.phase` is `"began"`, `"changed"`, `"ended"`, `"cancelled"` or
`"momentum"` (the platform's own inertia after the fingers lift), and `e.precise` is
true when its deltas are pixels (a trackpad) rather than lines (a mouse wheel). A
gesture's phase is the same words without momentum. Pinch, rotate, swipe and smart
zoom are how a trackpad drives a canvas, a document or a stack:

```byld
View Main() {
    var zoom = 1.0
    var last = "nothing yet"
    Column #[grow: 1, p: 16, gap: 12] {
        Text("zoom {zoom}, last {last}")
        ZStack #[grow: 1, bg: 0x1E1E2A,
                pinch(e) => zoom = zoom * e.scale,
                rotate(e) => last = "rotated {e.angle}",
                swipe(e) => last = "swiped {e.direction} at {e.progress}",
                smart_zoom(e) => last = "smart zoom at {e.at.x},{e.at.y}"] {}
    }
}
```

`NavStack #[gestures: true]` uses a rightward two-finger swipe for its interactive
back, as `swipe_back` does for the pointer edge: see [navigation](navigation.md).

Some elements add their own:

| Element | Events |
|---------|--------|
| `Button`, `TextField`, `Toggle`, `Slider`, `Checkbox`, `RadioButton`, and any element the keyboard can reach | `key_down`, `key_up`, `chord` |
| `TextField` | `input`, `change`, `submit`, `text_input` |
| `Toggle`, `Slider`, `Checkbox`, `RadioButton` | `change` |
| `ScrollView` | `scroll`, `end_reached`, `page_change`, `scroll_end`, `refresh` |
| An overlay or its anchored child | `dismiss` (its action reads and writes the state of the view it is written in) |
| `NavStack` | `route_change` |

An event the element does not have is an error, with the nearest name suggested. A
`Box` takes `key_down` and `key_up` when the keyboard can reach it: it has a `focus` or
`blur` handler or a `focused:`, or a `tap` and an `a11y_role` that takes focus (`button`,
`switch`, `checkbox`, `radio`, `tab`, `menu_item`, `link`). On one it cannot reach, the error
says so and says how to fix it. Space and Enter press such a control as its role says and
do not reach `key_down`; every other key does.

A press on something that only taps, inside a `ScrollView`, still scrolls it: once the
pointer moves past a few pixels the view takes the drag and the `tap` is cancelled. An
element with its own `drag`, `pointer_drag` or `change` keeps its drag. A focusable element
around the `ScrollView` (a list that takes the arrow keys) does not change that; one that is itself
the tapping element keeps its press.

Three things are worth knowing:

- **The topmost element that listens gets the event.** A press does not bubble to
  the elements under it, so a `tap` on a panel does not run when a field inside it
  is pressed. To close a menu on a click outside it, use `dismiss`.
- **Small targets are still tappable.** Anything with a handler gets a hit area of
  at least 44 by 44 pixels, so a small icon is easy to hit.
- **A double tap is only a double tap where someone listens.** Without a
  `double_tap` handler under the pointer, two quick taps are two taps.

### Where the pointer is, and dragging

A pointer handler can name an event value and read where the pointer is, in the element's
own space, from its top-left corner:

```byld
View Main() {
    var value = 0.3

    Box #[
        a11y_role: slider, a11y_label: "Level", width: 240, height: 40,
        pointer_down(e) => value = (e.x / e.width).max(0).min(1),
        drag(e) => value = (e.x / e.width).max(0).min(1),
    ] {
        Box #[width: 240 * value, height: 40, bg: 0x6750A4]
    }
}
```

`pointer_down`, `pointer_up`, `pointer_move`, `pointer_enter`, `pointer_exit` and `hover`
give `e.x`, `e.y`, `e.width` and `e.height`. `drag_start` fires once when a held press
has moved more than a few pixels, `drag` on every move after, and `drag_end` on the
release; they add `e.dx` and `e.dy`, how far the pointer has travelled since the press, and
set the `dragging` state. The element the press began on gets all three wherever the pointer
goes, so `e.x` can be negative or past `e.width`: clamp it. A press that does not move
past the slop is a tap and fires none of them.

Any other field, `e.z` or `e.dx` on a `pointer_down`, is an error with the nearest name, and
so is naming a value on an event that has none: `tap` can come from a key, so `tap(e)` is an
error that points to `pointer_down(e)`. A `pointer_down`, `key_down` or `change` written on a
built-in `Slider` runs before the slider's own handling.

A drag that is released outside the window says so: `drag_end(e)` has `e.outside`, and
`e.screen`, the pointer in screen coordinates (`e.screen.x`, `e.screen.y`), so an app can
open a new window where something was dropped.

### Drag and drop

An element takes a drop when it lists the kinds it accepts: files, URLs, text or an image.
`drop(d)` runs when the drop is released on it, `drag_over(d)` while it hovers, and
`drag_leave` when it goes. `d` is `{ files, urls, text, image, at }`: the file paths and
URLs as lists of text, the text or image if there was one, and the pointer relative to the
element. The style state `drop_target` is on while an accepted drop hovers, so
`on drop_target { … }` can highlight it.

```byld
View Main() {
    var status = "Nothing dropped"

    Column #[p: 16, gap: 12] {
        Box #[
            width: 240, height: 120, radius: 12, bg: 0xE8DEF8,
            drop_accept: [.files, .urls, .text],
            drag_over(d) => status = "Over {d.at.x}, {d.at.y}",
            drag_leave => status = "Nothing dropped",
            drop(d) => status = d.files[0] ?? d.urls[0] ?? d.text ?? "Something else",
        ] {
            Text(status)
        }
    }
}
```

What arrives depends on the platform. On X11 a drop is always files: an image file dragged
in is one of `d.files`, not `d.image`, so an element that accepts only `.image` never lights
up for it. The drop lands under the pointer the X server reports, which is exact for an X11
source. Under XWayland a drag from a Wayland app moves a pointer the X server never sees,
so the drop lands where the pointer was before the drag began.

An element with `drag_out: { kind: .file, value: path }` (or `.url` or `.text`) offers that
item to another app when a drag on it leaves the window; inside the window it is an
ordinary drag, so a tab strip can still reorder. When a drag ends outside every window,
`drag_end(e)` reports `e.outside` and `e.screen`, which a `Window #[position: (e.screen.x, e.screen.y)]`
can open at (Wayland ignores `position`, since the compositor places windows).

```byld
View Main() {
    Box #[width: 160, height: 40, bg: 0x6750A4,
          drag_out: { kind: .text, value: "a tab" }] {
        Text("Drag me out") #[color: 0xFFFFFF]
    }
}
```

For a window per tear-off, keep the drops in a list and make the windows with a keyed `for`
([windows](windows.md)): each `drag_end` that is `outside` appends a record, so tearing off
again opens another window instead of moving the first. The `windows` example in `crates/byard-cli/examples` does this.

### Handlers that take a value

A handler can name what it is told. On a `TextField`, `input` and `change` run after
each edit and see the text as it is now:

```byld
View Main() {
    var query = ""
    var searches = 0

    Column #[p: 24, gap: 12, grow: 1] {
        TextField #[bind: query, placeholder: "Search",
                    input(text) => searches++, submit => query = ""]
        Text("{searches} edits so far, typed \"{query}\"")
    }
}
```

`input(text) => …` names the value `text` for that handler. `submit` runs on Enter.
The edits of a composition, such as an input method building a character, count
once the character is committed.

`text_input(typed) => …` is for what was typed, and is given only that: the characters of a
key press, or what an input method committed, after the value has them. A paste, a deletion
and an undo do not run it, since nothing was typed; `input` runs for those too.

## Two-way attributes

Controls whose value the user changes take `bind:`, which is the short way to say
"show this `var` and write it when the user changes it":

```byld,fragment
var name = ""
TextField #[bind: name]
```

[Controls](controls.md) covers them. `offset:` on a `ScrollView` and `path:` on a
navigation stack work the same way.

## Events of a view

Views have a life: they appear and they go. Four lines tie an action to it.

```byld
View Main() {
    var shown = true
    var city = "Tokyo"

    Column #[p: 24, gap: 12, grow: 1] {
        Row #[gap: 8] {
            Button("Tokyo") => city = "Tokyo"
            Button("Lima") => city = "Lima"
            Button(shown ? "Hide" : "Show") => shown = !shown
        }
        when shown {
            Loader(place: city)
        }
    }
}

View Loader(place: Str) {
    var loaded = ""
    var loads = 0
    let load = () => {
        loaded = place
        loads++
    }

    on mount => load()
    on change(place) => load()

    Text("{loaded}: loaded {loads} times since it appeared") #[color: 0xFFFFFF]
}
```

| Write | Runs |
|-------|------|
| `on mount => …` | Once, when the view appears |
| `on unmount => …` | Once, when it goes |
| `on open(item) => …` | When the system opens a URL or file into the app |
| `on notification_click(id) => …` | When the user clicks a notification the app posted |
| `on change(a, b) => …` | When `a` or `b` changes. Not on mount |
| `on measure => …` | When the element it is in changes size |
| `on memory_pressure(level) => …` | When the system signals `MemoryPressure.moderate` or `MemoryPressure.critical` |
| `every 5min => …` | Repeatedly, while the view is up |
| `after 2s => …` | Once, a while after it appears |

`on change` runs once per change. It does not run when a value is written to what it
already was, and not while the view is off screen. Coming back on screen is a mount,
not a change. In the sample, `Loader` loads once when it mounts and again each time
`place` changes, and pressing the city already selected does nothing.

These lines can sit inside a `when` too. They are tied to whatever they are
written in: a timer inside a `when` stops when the `when` turns
false and starts fresh when it comes back. That is the point of writing them in the
tree, and why there is nothing to remember to stop.

`on measure => …` runs when the element it is in has been laid out. See
[layout](layout.md#knowing-your-own-size).

### Memory pressure

When the operating system reports low memory, the engine trims what it can rebuild before
any view handler runs:

- On **`MemoryPressure.moderate`**: the engine evicts decoded images not on screen down to
  the image-cache budget, halves the text-measurement cache, shrinks the GPU staging belt
  and clip/instance-arena slack above the last 60 frames' high-water mark, and trims the
  glyph cache.
- On **`MemoryPressure.critical`**: all of `moderate`, plus evicts all off-screen decoded
  images, compacts the glyph and vector atlases to the last frame's working set, and
  releases incremental redraw targets of hidden surfaces immediately instead of waiting
  for the grace period.

After the engine trims its own caches, mounted `on memory_pressure(level)` handlers run
in mount order, followed by [`App::on_memory_pressure`](rust-app.md#on_memory_pressure)
and [`NativeView::on_memory_pressure`](rust-native-views.md#drawing-it). Use them to drop
what only your app knows is expendable: decoded thumbnails, fetched page caches, or
off-screen tab state. Keep anything the user would notice missing on screen right away.

```byld
View Main() {
    var thumbnails: List<Str> = ["thumb-1", "thumb-2"]
    var note = "ready"

    on memory_pressure(level) => {
        match level {
            MemoryPressure.moderate => note = "trimmed non-essential state"
            MemoryPressure.critical => {
                thumbnails = []
                note = "cleared cache"
            }
        }
    }

    Column #[p: 24, gap: 8] {
        Text(note)
        Text("cached: {thumbnails.len}") #[color: 0x94A3B8]
    }
}
```

## Shortcuts

A `shortcut` is a key chord for the whole app, not for one element. It works
wherever focus is, in every window, as long as the view that declares it is up.

```byld
View Main() {
    var count = 0

    shortcut "mod+t" => count++
    shortcut "mod+shift+t" => count = 0

    Column #[p: 24, gap: 12, grow: 1] {
        Text("count {count}")
    }
}
```

`mod` is Cmd on macOS and Ctrl elsewhere; `ctrl` and `cmd` (also `meta`,
`super` and `win`) name one modifier on every platform. A chord is modifiers
joined by `+`, then one key: a character, or a named key such as `Left`,
`Escape` or `Tab`. `byard check` refuses a chord it cannot read, and says
what the nearest key is.

A key press goes to the focused element first. A focused text field keeps its
editing keys (`mod+a`, `mod+c`, the arrows, and the rest of its table), but not
an arrow with `mod+alt`, which programs go back and forward with; any
other element with a `key_down` handler keeps every key it is sent. Only a key
nothing took reaches the shortcut table, where the innermost mounted shortcut
for the chord runs, if it is enabled.

A single-line field yields plain Up and Down to an enabled shortcut.
A multiline field or an active IME composition keeps both keys.

Three attributes tune one:

```byld,fragment
var zoom = 0
var busy = false
var findKeys = "mod+j"
var finding = false
shortcut "mod+=" #[enabled: !busy] => zoom++
shortcut "mod+-" #[repeat: true] => zoom--
shortcut "mod+f" #[keys: findKeys] => finding = true
Text(finding ? "Finding" : "{zoom}")
```

`enabled:` is read on every press, so it follows a `var`. `repeat:` is false by
default: holding the chord fires once. It is true for zoom and navigation,
where holding the key should keep going.

`keys:` is the chord it answers to instead of the one it is written with, for an app
that lets you choose its keys. It follows a `var` too. With `""` the shortcut has no
keys, and with a text that is no chord, as in a settings file with a mistake, it has
the one it is written with.

`chord(c) =>` is where those keys are pressed. It is told of a whole chord as a
`shortcut` writes it (`"mod+shift+k"`, the same on every computer), once a key that is
no modifier goes down, and while its element has the focus no shortcut has the keys. An
element has a `chord` or a `key_down`, and is one the keyboard can reach, as for
`key_down`:

```byld
View Main() {
    var saveKeys = "mod+s"
    var choosing = false
    var saved = 0

    shortcut "mod+s" #[keys: saveKeys] => saved++

    Column #[p: 24, gap: 12] {
        Text("Saved {saved} times with {saveKeys}")
        Box #[
            a11y_role: group, a11y_label: "Keys of Save", p: 8, bg: 0x262634, radius: 8,
            focused: choosing,
            pointer_down => choosing = true,
            chord(c) => { saveKeys = c  choosing = false },
        ] {
            Text(choosing ? "Press the keys" : "Change them") #[color: 0xFFFFFF]
        }
    }
}
```

## Pointer cursor

Every element takes `cursor:` to choose the pointer shape while hovering it:

```byld
View Main() {
    var busy = false

    Column #[p: 24, gap: 12, grow: 1] {
        Text("byard.dev") #[cursor: pointer, color: 0x3B82F6, tap => busy = !busy]
        Box #[width: 160, height: 40, bg: 0x262634, cursor: busy ? wait : grab] {
            on pressed { cursor: grabbing }
            Text(busy ? "Working..." : "Drag me") #[color: 0xFFFFFF]
        }
        TextField #[width: 220, placeholder: "Shows text cursor by default"]
    }
}
```

`cursor:` accepts `default`, `pointer`, `text`, `vertical_text`, `crosshair`, `move`,
`grab`, `grabbing`, `not_allowed`, `wait`, `progress`, `help`, `copy`, `alias`, `zoom_in`,
`zoom_out`, the resize cursors (`resize_n`, `resize_s`, `resize_e`, `resize_w`, `resize_ne`,
`resize_nw`, `resize_se`, `resize_sw`, `resize_ew`, `resize_ns`, `resize_nesw`,
`resize_nwse`, `resize_col`, `resize_row`) and `none`.

`TextField` defaults to `text`, and everything else defaults to `default`. A `disabled`
element shows its own `cursor:` if it sets one and `default` otherwise. An element that sets
no `cursor:` inherits from its nearest ancestor that does, and a pressed element keeps its
cursor until release.
