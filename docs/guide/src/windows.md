# Several windows

A program draws into one window unless it says otherwise. A `Window` element says
otherwise: the program then has the windows it writes, all of them sharing its state.

```byld
View Main() {
    var count = 0
    var inspecting = true

    Window #[title: "Counter", width: 360, height: 240] {
        Column #[p: 24, gap: 16, grow: 1] {
            Text("{count}") #[size: 48]
            Button("Add one") => count += 1
            Button("Inspector") => inspecting = !inspecting
        }
    }

    when inspecting {
        Window #[title: "Inspector", width: 300, height: 160, close => inspecting = false] {
            Column #[p: 24, gap: 8, grow: 1] {
                Text("The counter reads {count}")
                Text(count % 2 == 0 ? "That is even." : "That is odd.")
            }
        }
    }
}
```

The first window is always open. The second is open while `inspecting` is true, and it
closes when that becomes false. A press in one window writes `count`, and the other
shows it in the same tick: there is one program and one state, not one per window.

A program with no `Window` is a single window, as before: the entry view is its
content, and the project's title and size are its own. Nothing in this chapter costs
such a program anything.

## What a window takes

| Attribute | Type | Default | |
|-----------|------|---------|-|
| `title` | `Str` | the project's name | The title bar and the task list. Reactive. |
| `width`, `height` | `Float` | 1280 × 720 | The size it opens at, in logical pixels. |
| `min_width`, `min_height`, `max_width`, `max_height` | `Float` | none | The bounds a user can resize it within. Reactive. |
| `resizable` | `Bool` | `true` | Reactive. |
| `decorations` | `Bool` | `true` | The platform's title bar and borders. Reactive. |
| `transparent` | `Bool` | `false` | Undrawn pixels show what is behind the window. |
| `close =>` | action | ends the program | The close button, Alt+F4, Cmd+W, and Cmd+Q for every window. |

`width` and `height` are only the size the window opens at. After that the size is the
user's, and writing them again does not resize the window; the checker warns when they
read something that changes (`OpeningSizeIsStatic`). The window's content is laid out as
the one window's always was, on the theme's `surface`.

`Window ... as inspector` gives the window a name, which `byard shot --surface` finds
it by; without one, its title is the name.

## The title bar

| Attribute | Type | Default | |
|-----------|------|---------|-|
| `titlebar` | `.visible` or `.hidden` | `.visible` | `.hidden` draws the content under where the title bar was and keeps the platform's window buttons over it. It may be a condition, `framed ? visible : hidden`, and follows it. |
| `titlebar_buttons_offset` | pair | `(0, 0)` | Moves the platform's buttons from their default place. On macOS it moves the traffic lights, to centre them in a taller bar; positive `y` moves them down. |

`drag_region: true` on any element marks it as part of the window's title bar: a press
that starts there, and is not taken by an element inside it that handles presses (a
`Button`, a `TextField`, anything with a `tap`, a `drag` or a press state), moves the
window. A double press does what a double click on the title bar does on the platform:
macOS follows `AppleActionOnDoubleClick` (zoom or minimise), Windows maximises, and on
Linux Byard toggles maximised.

`window.safe_insets` is where the platform's buttons are, a record
`{ top, left, bottom, right }` of logical pixels, reactive. Use it to keep content out
from under them. It is all zero in full screen, where the buttons are gone.

```byld
View Main() {
    Window #[title: "Browser", titlebar: .hidden, width: 900, height: 600] {
        Column #[grow: 1] {
            Row #[
                drag_region: true,
                height: 40,
                gap: 4,
                p: (left: window.safe_insets.left),
            ] {
                Button("Docs")
                Button("Search")
            }
            Text("The page")
        }
    }
}
```

What the platform does with `.hidden`:

- **macOS**: the content fills the window and the traffic lights stay over it. They
  are moved by `titlebar_buttons_offset`, and `safe_insets.left` is their trailing edge
  plus the platform's margin.
- **Windows**: the caption buttons stay native, so Snap Layouts on the maximise button
  and Aero Snap keep working, and a drag region moves the window as the caption does.
  `safe_insets.right` is their width.
- **Linux**: on Wayland the title bar is Byard's own, so `.hidden` removes it and the app
  draws its buttons where it wants them; on X11 it is `decorations: false`. A drag
  region moves the window on both (`xdg_toplevel.move` on Wayland). `safe_insets` is
  zero, since the buttons are the app's.
- **`byard shot`**: a window with `.hidden` is drawn with the macOS traffic lights'
  area as a placeholder on every platform, and the Windows caption buttons, so a
  layout can be checked headless.

## In front or behind

`window.focused` is whether a window of the program has the keyboard. It turns `false` when the
person goes to another app, for one that saves then or that pales while it is behind:

```byld
View Main() {
    var draft = ""
    var kept = ""

    on change(window.focused) => {
        if !window.focused { kept = draft }
    }

    Column #[p: 24, gap: 12, opacity: window.focused ? 1.0 : 0.6 with anim.ease(150ms)] {
        TextField #[bind: draft, placeholder: "Write something"]
        Text("Kept: {kept}")
    }
}
```

It is `true` in `byard shot` and in a test, where there is no window to lose it.

## Closing

The platform's close request runs the window's `close =>`, which usually sets the
`when` that opened it to false. A window with no `close =>` ends the program when it is
closed, as the one window of a program does. The program also ends when its last window
closes.

A window whose `when` becomes false is closed, and one that opens again is a new window
with its content as new: the views inside it start from their first values, as any view
under a `when` does. What has to outlive the window goes in a `var` of the view that opens
it, or in a [store](state.md).

A window can give way to another: with one in each branch of a `when`, the one that opens is up
before the other goes, so the program does not end between them. A small window to choose a
project in, and a large one for the project, are written so.

## `window` is the window's own

Inside a window, `window.width` and `window.height` are that window's size, so
the same view used in two windows reads each one's own:

```byld
View Main() {
    Window #[title: "Narrow", width: 300, height: 200] {
        Page()
    }
    Window #[title: "Wide", width: 900, height: 200] {
        Page()
    }
}

View Page() {
    when window.width >= 600 {
        Text("wide layout")
    } else {
        Text("narrow layout")
    }
}
```

It is the same in an attribute: `pt: window.safe_insets.top` in a view used by two windows is
each one's own, so the one with a [title bar of its own](#the-title-bar) makes room and the
other does not.

## A window for every item

A `for` can make a window per item. Give it a `key`, so that an item that is still in the
list keeps its window, and the state in it, when the list changes
([state](state.md#rows-that-keep-their-state-key)):

```byld
type Doc = { id: Int, name: Str }

View Main() {
    var docs: List<Doc> = [{ id: 1, name: "Notes" }, { id: 2, name: "Plan" }]
    for d in docs key d.id {
        Window #[title: d.name, width: 480, height: 320] {
            Text("Editing {d.name}") #[p: 24]
        }
    }
}
```

Reorder `docs` and no window closes or opens; remove an item and exactly its window
closes. A `for` of windows with no `key` is the warning `SurfaceForNeedsKey`, because a
change to its list would hand each window to another item.

## Where a window may be written

A `Window` goes at the top of the program: in the entry view's body, in the body of a
`when` or a `for` there, or at the root of a view that is called there. Anywhere else
is `MisplacedSurface`:

```byld,fails
View Main() {
    Window #[title: "Notes"] {
        Column {
            Window #[title: "Settings"] {
                Text("x")
            }
        }
    }
}
```

```diagnostic
error[MisplacedSurface]: a `Window` goes at the top of the program, not inside another element
```

A program that writes `Window` says where every window is, so everything else at its top
has to be one too. A `Text` between two windows would have no window to be drawn in:

```byld,fails
View Main() {
    Text("loose")
    Window #[title: "Notes"] {
        Text("x")
    }
}
```

```diagnostic
error[ContentOutsideSurface]: this `Text` is outside every window
```

State is not content: a `var`, a `let`, a `fn`, a `provide` or an `inject` at the top is
shared by every window, which is the point.

## Input and focus

Every pointer event goes to the window it happened in, and is hit-tested in that
window's own coordinates: a press is captured by its window until it is released, and
hover is a window's own. Keyboard focus is one for the whole program, wherever the
platform put it. Tab and Shift+Tab move within the window that has it, and never
cross to another, the way two apps' windows behave.

## A window nobody can see

A window that is covered, minimised, on another workspace or space, or in a hidden app
stops drawing: its animations do not advance and, after two seconds, it lets go of the
redraw target it can recreate, and a minimised window shrinks its swapchain to 1x1 (an
occluded one keeps its swapchain, for the window switcher). Timers keep their wall-clock
meaning while hidden, so a seconds counter reads true when the window comes back, and
the first frame after reveal is the current state, drawn whole. Native views in the
window hear it through `on_visibility`.

A window that can be seen and has drawn nothing for five seconds lets go of its redraw target
too. What it shows does not change, and the next change makes it again.

How the host knows differs by platform. macOS, Windows and X11 report occlusion and
minimising directly. On Wayland, programs run on Byard's own Wayland shell backend, which
owns its Wayland queue and reads the `xdg_toplevel` `suspended` state directly (reported
for a window on another workspace) as well as pacing redraws on `wl_surface.frame`
callbacks: a fully covered window sends no `suspended` at all, and a callback that does not
return within the two second grace marks the window hidden.

## Drawing and testing without a window

A window is drawn only when something in it changed, or it was resized. A program that is
still draws nothing, and one that changes a `var` only one window reads draws that window
alone.

`byard shot` draws one window at its own size. With several, name the one to draw
(the taps and keys of the shot are for it too), and without a name the command lists them:

```sh
byard shot crates/byard-cli/examples/windows --surface main -o main.png
```

`byard test` sees every window. Its accessibility dump starts each window with a
`Window "title"` line, with the window's tree indented below it, and a step that names an
element finds it on whichever window it is and taps it there:

```toml
[[test]]
name = "a press in one window changes the other"
steps = [{ tap = 'Button "Add one"' }]
expect = ['Window "Inspector"', 'Label "The counter reads 1"']
```

`byard dev` and a built app open each window on the desktop. In a Wayland session they run on
Byard's own Wayland shell backend, one `xdg_toplevel` each over a single connection; elsewhere
they run on winit, one native window each, from one event loop: a press in one window changes
what another shows, closing a window with a `close =>` runs it, and a window whose `when` goes
false closes. While `byard dev` runs, an edit keeps the windows that are still written open,
where they were; the error overlay, the HUD and the reload flash appear over the window that has
the keyboard (the first one, when none does). An edit that adds the program's first `Window`,
or removes the last, needs `byard dev` to be started again. A program with a `Panel` runs on the
same shell backend in a Wayland session and stops at startup with `PanelsUnsupported` on any
other platform or session.
