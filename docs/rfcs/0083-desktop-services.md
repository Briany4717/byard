# RFC-0083: Desktop services

- **Status:** Accepted
- **Author(s):** Briany4717
- **Created:** 2026-12-22
- **Last updated:** 2026-12-22
- **Amends:** RFC-0068 (what it leaves to "Mantle's RFC"), RFC-0018 and RFC-0063 (a
  control whose value belongs to somebody else), RFC-0071 (the arrows in a one-line
  field), RFC-0073 (the single instance socket), RFC-0074 (where a picture comes from),
  RFC-0058 and RFC-0077 (scenes), RFC-0080 (a secret parameter, a grant). All in §18.
- **Depends on:** RFC-0029 (capabilities), RFC-0068 (panels, popups, `screens`, the
  Wayland door of §8b), RFC-0070 (streams), RFC-0071 (shortcuts and menus), RFC-0072
  (memory budgets), RFC-0077 (previews and `answer`), RFC-0080 (the controller
  contract), RFC-0081 (the native backend).

> **Placement:** `docs/rfcs/0083-desktop-services.md`

---

## Summary

RFC-0068 lets a Byard program draw a desktop shell: a bar on every screen, menus that hang
from it, a launcher. What goes *in* the bar is still missing. This RFC adds it: nineteen
services, written in Rust, that tell a view what the computer is doing and let it act.

- **Reaching the system:** programs and their output, watched files, sockets, commands
  that reach the running shell, the clock, the installed applications, D-Bus.
- **What other programs show:** the tray with its menus, and a notification server.
- **The machine:** audio, media players, power, network and Bluetooth.
- **What is on the screen:** the windows of other programs, workspaces, idleness, and a
  door to Hyprland's and Sway's own sockets.

They are controllers with an RFC-0080 descriptor, so `byard check`, the language server,
previews and the native backend know them already. They live in a crate of their own,
`byard-desktop`, that an app without them does not link. A shell declares the ones it uses
in `byard.toml`, and a package gets none unless the shell gives it.

A whole shell (bar, tray menus, volume, launcher, pop-up notifications and a notification
centre) is 371 lines of Byld, in the appendix. The same shell for Quickshell is 726 lines
of QML, both counted after each language's own formatter.

Byld gets no new syntax. Four things that exist have to change first (§16), and two of
them are flaws every app has today.

## Motivation

People choose their desktop shell the way they choose an editor, and write one the way
they write a configuration. On Wayland the tool for that is Quickshell: QML, 144 types,
and a service for most of what a desktop has. RFC-0068 gave Byard the surfaces, and said
that "the system services" would be a separate RFC. Until they exist, a bar written in
Byld shows the time.

Today a shell author has two ways out, and neither is good. A controller in Rust can do
anything, and then every person who wants a volume slider writes a PulseAudio client. Or
the view runs commands on a timer. That is what a real shell does when its toolkit has no
service, and even when it has: one large Quickshell configuration I read, 589 QML files,
declares 90 `Process` objects and 59 timers, calls `execDetached` 143 times, and mentions
`hyprctl` 29 times and `nmcli` 14.

What Quickshell gets wrong is as useful as what it gets right. From its own documentation,
version 0.3.2:

- **Some values are not live.** A media player's `position` does not follow playback, and
  the page tells the author to emit its change signal by hand from a timer. An audio
  node's volume is not valid until the node has been put in a `PwObjectTracker`.
  Hyprland's lists have `refresh…()` functions, because some changes send no event.
- **It does not say what is wrong.** Nothing tells a view that another program already
  shows the notifications, or that UPower is not installed.
- **Lists lose their rows.** A `Repeater` over a filtered array destroys and creates every
  delegate, unless it is wrapped in a `ScriptModel`.
- **Objects die under the view.** A notification that closes while its card is fading out
  has to be held with a `RetainableLock`, and one that is never released is a leak.
- **Text from other programs is markup.** `Text` renders it unless every use says
  `PlainText`.

None of these is a mistake of the people who wrote it. They come from handing the view
live objects. RFC-0070 and RFC-0080 hand it values, and this RFC keeps to that.

## Guide-level explanation

### The smallest useful bar

```toml
[project]
name = "desk"
entry = "src/main.byd"
edition = "2027"

[desktop]
services = ["Audio", "Clock"]
```

```byld
type Device = { id: Str, name: Str, volume: Float }

View Main() {
    inject Audio as audio
    inject Clock as clock
    var output: Device? = none
    var time = ""
    on mount => {
        audio.output() each o => output = o
        clock.minute() each t => time = t
    }
    Panel #[edge: top, height: 32] {
        Row #[p: (0, 12), gap: 12, align: center] {
            Text(time.formatDate("ddd D MMM, HH:mm"))
            Spacer
            when let o = output {
                Text("{o.name} {(o.volume * 100).round()}%")
            }
        }
    }
}
```

There is no Rust in it and nothing to compile: `byard dev` runs it while it is being
written, and `byard run` (§2) when it is done.

Every service works like these two. A method that says how something *is* returns a
`state` stream (RFC-0080 §10): its first value is how it is now, and another comes when it
changes. A `var` holds it, and the view reads the `var`. A method that *does* something is
an ordinary call.

The view names only the fields it reads: `Device` here has three of the seven an audio
device has. The checker compares them with the service's descriptor, so `o.volum` is an
error in the editor and not an empty label.

### One state for every screen

A shell with a bar on two screens should not listen twice. A `store` holds what the
services say, `Main` opens the streams once, and every bar reads the store:

```byld
store Desk {
    tray: List<TrayItem> = []
    output: AudioDevice? = none
    popup: Str = ""
}

View Main() {
    inject Desk as desk
    inject Tray as tray
    inject Audio as audio
    on mount => {
        tray.items() each v => desk.tray = v
        audio.output() each v => desk.output = v
    }
    for s in screens key s.name {
        Bar(s: s)
    }
}
```

A list is drawn with `for … key x.id`. The `id` of every record here is stable for as long
as the thing exists (§4), so a window that moves to the front of the list keeps its row,
its hover and its animation.

### A control whose value belongs to the system

```byld
Slider #[value: out.volume, change(v) => audio.setVolume(out.id, v)]
```

The volume belongs to the audio server: a key on the keyboard changes it too. So the
slider does not bind a `var`; it is given a value and says what the person asked for.
While a finger holds it, it shows the finger. This line is the only one in this RFC that
`byard check` refuses today, with `BindNotAVar`, and §16 is what makes it right.

### A menu from the tray

A program's menu is a stream like the rest, open while the popup is:

```byld
View TrayMenu(id: Str) {
    inject Desk as desk
    inject Tray as tray
    var entries: List<MenuEntry> = []
    on mount => tray.menu(id) each v => entries = v
    Entries(entries: entries, choose: (entry: Int) => {
        tray.choose(id, entry)
        desk.popup = ""
    })
}
```

If the program changes its menu while it is open, the rows change. When the popup closes,
the view goes, the stream ends, and the program is told that its menu is no longer shown.

### Notifications

`Notifications` makes the shell the program that *receives* notifications. (Sending one is
`System.notify`, RFC-0073, and has not changed.) One list has them all, and each says
whether it is still `fresh`:

```byld
let fresh = notes.filter(n => n.fresh)
when desk.popup != "notes" && fresh.len > 0 {
    Panel #[anchor: (top, right), layer: overlay, width: 380, namespace: "toasts"] {
        Column #[gap: 8] {
            for n in fresh.take(4) key n.id { Card(note: n) }
        }
    }
}
```

The service decides when a notification stops being fresh, from what its sender asked, and
the pop-up goes with its `on leave` motion. The view has no timers. The notification
centre is the same list without the filter.

### Reaching the system

```byld
type Config = { height: Int, accent: Str }

View Main() {
    inject Files as files
    var config: Config = { height: 36, accent: "blue" }
    var problem = ""
    on mount => {
        files.json("~/.config/desk/bar.json") each f => {
            problem = f.problem ?? ""
            config = f.value as Config
        }
    }
    Panel #[edge: top, height: config.height] {
        Text(problem != "" ? problem : "accent {config.accent}")
    }
}
```

Saving the file changes the bar. A file saved with a comma missing leaves the last good
value where it is and says what is wrong.

A command reaches the shell that is running from a key binding or a script:

```byld
View Main() {
    inject Commands as commands
    inject Audio as audio
    inject Processes as processes
    var output: Str? = none
    var updates = 0
    on mount => {
        audio.output() each o => output = o?.id
        commands.on("volume") each c => {
            if let id = output { audio.changeVolume(id, c.args[0].toFloat() ?? 0) }
            commands.reply(c.id, "done")
        }
    }
    every 60min => {
        processes.run(["checkupdates"])
            ok r => updates = r.code == 0 ? r.stdout.split("\n").len - 1 : 0
    }
    Text("{updates} updates")
}
```

```sh
desk --call volume 0.05        # prints: done
```

```text
bind = , XF86AudioRaiseVolume, exec, desk --call volume 0.05
```

A command line is a list of words and never a text for a shell to split, so nothing that
comes from a file name or a notification can become a command.

### When something is not there

A service that depends on another program has a `status()`:

```byld
enum ServiceState { starting, ready, missing, taken, unsupported, denied }

View Main() {
    inject Notifications as server
    var state = ServiceState.starting
    var owner = ""
    on mount => server.status() each s => {
        state = s.state
        owner = s.owner ?? "another program"
    }
    Text(match state {
        .starting => ""
        .ready => "Nothing new"
        .taken => "{owner} is showing the notifications"
        .missing => "There is no session bus"
        .unsupported => "Not on this system"
        .denied => "The system refused"
    })
}
```

The streams of a service that is not there do not fail. They give nothing or an empty
list, and when the program comes back, so do the values. A view that ignores `status()` is
right all the same: it shows no battery on a computer without one.

### Writing a shell on a Mac

```sh
byard dev --desktop sample
byard shot --desktop sample --screens "DP-1:1280x720" -o bar.png
```

`--desktop` puts a *scene* where the desktop would be: a JSON file with what each service
says. `sample` comes with Byard. With it a shell can be written, drawn and tested on a
computer that has no Wayland, no tray and no battery. The pictures I checked this design
with were made on a Mac, with previews, which work today.

## Reference-level explanation

### §1 What exists today, and what is new

| Part | Today | Where | This RFC |
|---|---|---|---|
| Panels, popups, `screens` | Built, on Wayland compositors with layer shell | `crates/byard-platform/src/shell/` | Used as they are |
| A state stream, its cancelling, its descriptor | Built | `crates/byard-core/src/bridge/` | Used as they are |
| The Wayland door of RFC-0068 §8b (`byard::wayland`, `WaylandExtension`) | Accepted, not built | none | Built first; the window services stand on it |
| D-Bus | Three separate ways: a client written by hand for one portal, a `dbus-send` and a `dbus-monitor` started as programs, and zbus 5 through AccessKit in builds with `a11y` | `cap/linux_portal.rs`, `shell/scheme.rs`, `Cargo.lock` | One core (§10) that replaces the first two |
| Commands to a running program | One launch hands its arguments to the first (RFC-0073) | `single_instance.rs` | The same idea with an answer, and a check of who is calling (§5) |
| Pictures | PNG and JPEG files; `VectorIcon` for one-colour SVG | `imaging/`, `VectorIcon` | Themed icons and pictures that arrive as bytes (§9) |
| Processes | A controller in another process (RFC-0080 §14) | Accepted, not built | One supervisor ends both kinds; the first of the two PRs brings it |
| Testing | Previews with `answer`, `byard shot --screens`, `byard test` | built | Scenes for a whole program (§15) |

### §2 The crate, and what an app pays

The services live in `crates/byard-desktop`, a crate that depends on `byard`, as
`byard-webview` does (RFC-0075). Nothing in `byard`, `byard-core` or `byard-platform`
depends on it. An app that does not name it links none of it, so it cannot pay for it in
size, threads, wakes or memory. That is a property of the dependency graph, and a test
reads it from there.

Inside it, each service is a cargo feature, and what several share (the D-Bus core, the
PulseAudio protocol, the SVG rasteriser) comes in with the first that needs it.

A Rust program takes them with one call:

```rust,ignore
byard::App::new("desk").with(byard_desktop::services()).run()
```

`App::with` takes a value that may register controllers, Wayland extensions and picture
sources. It is the only new method of `App`. Which services are made is decided by the
manifest (§3), not by this call.

A project with no Rust needs a program to run it. `byard run [PATH]` is that program: it
is `byard dev` without the tools. It opens no inspector and no channel to an editor, and
keeps one thing of `dev`, because it is what makes a configuration pleasant: a saved file
is loaded, and one that does not check leaves the running shell as it is and says so on
standard error. `byard build --aot` (RFC-0081) can also make a native program of the
project, linking only the declared services, once the program is inside the language it
covers.

**What it costs an app that does use them,** in bytes of the stripped release binary,
x86-64 Linux, measured as the difference from an otherwise equal program with a tokio
runtime:

| Part | Bytes | Alternative | Bytes |
|---|---:|---|---:|
| D-Bus core, written for this (§10) | 193,704 | zbus 5.19 | 2,512,792 |
| PulseAudio protocol, crate `pulseaudio` 0.3.2 | 230,912 | | |
| Icons as SVG, `resvg` 0.45 | up to 777,608 | | |

`resvg` stands on `usvg`, which every Byard program links already for `VectorIcon`, so its
real cost is lower; it was measured without that. For scale, the reference app is 25.4 MB.

### §3 Declaring and granting

```toml
[desktop]
services = ["Audio", "Files", "Notifications", "Processes", "Tray"]

[desktop.processes]
allow = ["checkupdates", "/usr/bin/grim"]

[desktop.files]
read = ["~/.config/desk/**"]
write = ["~/.config/desk/state.json"]

[desktop.sockets]
allow = ["$XDG_RUNTIME_DIR/my-daemon.sock"]

[desktop.bus]
session = ["org.mpris.*"]
system = ["org.freedesktop.login1"]

[desktop.notifications]
timeout = "5s"      # when the sender does not say
keep = 100

[dependencies]
weather = { git = "https://example.com/weather.git", tag = "v1.0.0", services = ["Clock"] }
```

`services` does three things at once. It says what is linked and started. It makes the
names resolve: `Audio` is not reserved in every Byard program, as `Http` is, because
plenty of apps have a controller called `Audio` or `Files`. And it says to whoever reads
the manifest what this shell can touch. Injecting a service that is not there is a new
error, `ServiceNotDeclared`, with the line to add. A project that declares a service and
also has a controller of its own with that name is `ServiceNameTaken`, told once, at the
manifest.

The tables narrow the services that can reach anything. A call outside them ends with an
error of kind `denied` before anything is started or opened. Without its table,
`Processes` runs nothing, `Files` reads and writes nothing, `Sockets` opens nothing and
`Bus` calls nobody. `allow = ["*"]` is there for a person's own shell, and it is a line
that can be seen. Paths are compared after links are resolved.

**A package gets nothing by default.** Its line in `[dependencies]` says which services
its views may inject, and only from those the project has. In RFC-0080 a controller's
`needs` is a statement, since Rust can do what it likes. Here it is more than that: a
package of `.byd` files has no way to act except through what it injects, and the checker
sees every `inject`. So a weather widget that was given `Clock` cannot read a file. QML
cannot promise this, as any imported file can start a `Process`. The tables of §3 are the
project's, and a package's own manifest cannot widen them.

`Notifications` is every message a person gets, so a package has it only when its line
names it. There is no way to write "all of them" there, as `allow = ["*"]` does in the
tables. And no other grant leads to it: `Bus` never watches what other programs send each
other (`BecomeMonitor`, `eavesdrop`), whatever its table allows.

What this is not is a sandbox. A program that is allowed can do anything its user can, and
`allow = ["sh"]` allows everything.

### §4 What every service promises

**A state stream never fails after it has started.** It may be refused at the start
(`denied`, `bad_argument`), which is the call's `err` arm. After that a problem is in its
value or in `status()`, and the stream goes on. So a view never has to open one again, and
there is no loop that reconnects in Byld.

**`status()` is the same everywhere:** a record with a `state`, a `message` for a person
and the `owner`, the program that has what this one wanted.

| `state` | Means | What the service does |
|---|---|---|
| `starting` | It has not heard yet | At most 2 s, then `missing` |
| `ready` | It works | |
| `missing` | The program behind it is not running | Waits for it, without polling |
| `taken` | Another program has the name | Waits in line for it |
| `unsupported` | This compositor or system has no such thing | Nothing more, ever |
| `denied` | The system refused | Tries again when the program behind it restarts |

**One source, however many readers.** Ten rows that ask `audio.output()` make ten
subscriptions to one value in the service, which listens to the audio server once. The
first reader starts it and the last one to go stops it, after 5 s, so a popup that is
opened twice does not start it twice. A service nobody reads holds no connection of its
own and no memory but its settings.

**A list arrives whole.** Every change gives the complete new list, not what was added. A
`state` stream keeps only the newest value (RFC-0070), so a hundred changes between two
frames are one list and one frame. The obvious worry is the cost, so I measured the worst
case this RFC allows: a notification centre open on 100 notifications, and 100 more
arriving 160 µs apart, each making a new list of 100 records. The whole burst took 180 ms
of CPU in one run and 240 in another, drawing included. The same hundred spread out, one
every 6 ms so that each has its own frame, took 640 ms (§17 has the conditions). Sending
differences would need a language for them, and the rows they save are rows that `key`
already keeps.

**`id` is stable while the thing exists.** A `for … key x.id` therefore keeps its rows:

| List | `id` | Survives |
|---|---|---|
| Windows | The compositor's own when an adapter knows it (Hyprland's address, Sway's `con_id`, niri's `id`), else a number the service gives when the window appears | Moves, renames, a change of screen |
| Workspaces | A number the service gives when the workspace appears | A new name, a new place, another screen |
| Tray items | The owner's unique bus name and the object's path | Changes of icon, title and menu |
| Notifications | A number the service gives, kept when the sender replaces the notification | Replacement |
| Audio devices | The device's name in the audio server, `output:` or `input:` first | A restart of the audio server, unplugging and plugging in again |
| Audio streams | The audio server's index | Being moved to another device |
| Players | The player's bus name | A new track, a pause of days |
| Applications | The desktop file's id | A reinstall |
| Networks, Bluetooth devices | The network's name and security; the address | Being out of reach for a while |

An `id` is made for `key`, not for saving. What a person's settings should name is `name`
for a tray item and a workspace, `app_id` for a window and `id` for an application and an
audio device, and each record's description says so.

The workspace row deserves its reason. `ext-workspace-v1` has an `id` event for exactly
this, and it is optional. I ran Hyprland 0.57.2 and niri 26.04 and neither sends it. niri
also announced workspace 2 before workspace 1, so the service sorts by `coordinates`.

**A write shows at once and the newest wins.** After `setVolume(id, 0.6)` the stream says
0.6 without waiting for the server. For each target there is one write on its way and at
most one waiting, always the newest. When a dragged slider asks for 1,000 volumes in a
second, the server gets as many as it can answer and always the last one: against PipeWire
1.6.12, 840 were written, the slowest answer took 13 ms, and the final volume was the
final one asked. `changeVolume` adds up steps instead, so no turn of a wheel is lost. If
the server refuses, the stream goes back to what the server says and the call ends with
`refused`.

**A thing that is gone** answers `gone`. A click on a tray icon whose program ended half a
second ago is an ordinary race, and a call without arms that ends with `gone` is not
reported.

**One type of error.** Besides RFC-0080's own kinds (`timed_out`, `bad_argument` and the
rest), a call ends with one of these:

| `kind` | Has | Means |
|---|---|---|
| `unavailable` | `service` | The program behind the service is not running |
| `unsupported` | `what` | Not on this compositor or this system |
| `denied` | `what` | The manifest does not allow it, or the system refused |
| `gone` | `id` | What it was about is no longer there |
| `refused` | `reason` | The other side said no, in its words |
| `exited` | `code`, `stderr` | A program of `lines` or `lastLine` ended badly |

**What comes from outside is limited** in number, length and size (§13).

### §5 Reaching the system

**`Processes`**

| Method | Gives | |
|---|---|---|
| `run(command: List<Str>, options: Run?)` | `Output` | Runs a program to its end and gives what it wrote. |
| `lines(command: List<Str>, options: Run?)` | `each Str`, stream | Every line a program writes, as it writes them. |
| `lastLine(command: List<Str>, options: Run?)` | `each Str`, latest | The newest line of a program that writes its state over and over. |
| `launch(command: List<Str>, options: Run?)` |  | Starts a program that lives on without the shell. |

```byld
type Run = { cwd: Str?, env: Map<Str, Str>?, stdin: Str? }
type Output = { code: Int, stdout: Str, stderr: Str, truncated: Bool }
```

A program that ends with a code other than 0 ends `lines` with `err` of kind `exited`,
which has the `code` and the last 4 KiB of `stderr`; `run` gives it as an `Output`,
because for a program such as `grep` a 1 is an answer. A program that could not be started
is `refused` in all four.

`run`, `lines` and `lastLine` belong to the view. When it goes, or its `latest` is asked
again, the program's process group gets `SIGTERM` and, two seconds later, `SIGKILL`, from
the supervisor that RFC-0080 §12 describes. The same happens when the shell quits. Output
is read as it comes, so a program that writes faster than the view reads is slowed by its
own pipe. A line stops at 64 KiB and `run` keeps 16 MiB of output, then says `truncated`.
`lastLine` is for the program that prints its state again and again: it reads everything
and gives the newest.

`launch` is for what must outlive the shell. Where systemd runs the session, it asks it
for a transient scope of its own (`app-<name>-<random>.scope`), since a program that stays
in the shell's cgroup is killed when the shell's service restarts. Elsewhere it is started
in a new session and forgotten.

**`Files`**

| Method | Gives | |
|---|---|---|
| `text(path: Str)` | `each Str?`, state | A file's text, now and whenever it changes; nothing while it does not exist. |
| `json(path: Str)` | `each JsonFile`, state | A JSON file's value, now and whenever it changes: the last one that could be read, and what is wrong with the file now. |
| `dir(path: Str)` | `each List<Entry>?`, state | What a directory holds, now and whenever it changes; nothing while it does not exist. |
| `write(path: Str, text: Str)` | complete | Replaces a file, whole or not at all. |

```byld
type Entry = { id: Str, name: Str, dir: Bool, size: Int, modified: Str }
```

`JsonFile` is `{ value: Any, problem: Str? }`. `Any` is a word of descriptors (RFC-0080
§5) that a view cannot write: it gives the value a type with `as`, as the example in the
guide does, and a file with another shape stops that arm, is reported, and leaves the
stream open.

A file is watched through its directory, with inotify on the shared pool, because editors
save by renaming a new file over the old one and a watch on the file would follow the old
one away. Changes within 50 ms are one. A file larger than 16 MiB is a `problem` and is
not read. `~` and `$XDG_…` at the start are expanded.

Quickshell's `FileView` can block the interface while it loads, on request, and has to be
told to `reload()` when its watch fires. Neither exists here.

**`Sockets`**

| Method | Gives | |
|---|---|---|
| `ask(path: Str, text: Str)` | `Str` | Sends `text` and gives everything answered. |
| `lines(path: Str, hello: Str?)` | `each Str`, stream | Every line a socket sends, after sending it `hello`. |

This is for the small daemons that shells collect, and for compositors with no adapter.
The socket is opened just before the text is written and closed as soon as the answer
ends. That order matters: Hyprland's documentation warns that it serves its request socket
synchronously, and that an open connection which says nothing freezes the compositor for
up to five seconds. A conversation in both directions is a controller's work and not a
view's.

**`Commands`**

| Method | Gives | |
|---|---|---|
| `status()` | `each ServiceStatus`, state | Whether it can be used, and if not, why. |
| `on(name: Str)` | `each Command`, stream | Each call of `name` from outside the program. |
| `reply(id: Str, text: Str)` |  | What the caller of a command prints. |

```byld
type Command = { id: Str, args: List<Str> }
```

The program listens on `$XDG_RUNTIME_DIR/byard/<app id>.sock`, in a directory only its
user can enter, and checks with `SO_PEERCRED` that the caller is the same user, as the
resource daemon does (`byard_shared::peer_cred`). `--call` as the first argument of the
program, or `byard call <app id>`, is the other end:

```sh
desk --call                       # lists the commands somebody is listening to
desk --call launcher              # exit code 0
desk --call volume 0.05           # prints what reply() says
desk --call nosuch                # exit code 1, and the nearest name
```

It is handled before anything else is loaded. On the test machine, the 27 MB release
binary starts and ends 2.7 ms after `/bin/true` would (medians of 60, 6.2 and 3.5 ms), so
a key binding that runs it is quick enough for a volume key held down. The caller waits
for `reply`, or for the `each` arm to end if there is none, and at most 2 s, after which
the exit code is 3. With no instance running it is 2. A command that several views listen
to reaches all of them, and the first `reply` counts.

A shell without key bindings of the compositor would need `hyprland_global_shortcuts_v1`
or the portal, which RFC-0071 left for later and so does this.

**`Clock`**

| Method | Gives | |
|---|---|---|
| `second()` | `each Str`, state | The local time, on every new second. |
| `minute()` | `each Str`, state | The local time, on every new minute. |
| `hour()` | `each Str`, state | The local time, on every new hour. |
| `day()` | `each Str`, state | The local time, on every new day. |

`every 1s => time = now()` works and wakes the program 86,400 times a day to change a
label that shows minutes. `every 60s` wakes it less and changes the label up to a minute
late, and after a suspend, which stops its count, it shows an old time until its next
turn. `Clock` waits on a `timerfd` on the real-time clock set to the next whole minute,
with `TFD_TIMER_CANCEL_ON_SET`, so it is told when the clock is set or the computer wakes,
and it changes when the minute does.

**`Apps`**

| Method | Gives | |
|---|---|---|
| `list()` | `each List<App>`, state | Every application a person can start, by name. |
| `search(query: Str, limit: Int?)` | `List<App>`, read | The best matches for what was typed, most used first among equals. |
| `find(app_id: Str)` | `App?`, read | The application a window or a notification belongs to. |
| `launch(id: Str, action: Str?)` |  | Starts an application, or one of its actions. |

```byld
type App = {
    id: Str, name: Str, generic: Str, comment: Str, icon: Str, categories: List<Str>,
    actions: List<AppAction>,
}
type AppAction = { id: Str, name: Str, icon: Str }
```

The list follows the desktop entry specification: the directories of `XDG_DATA_DIRS`, the
user's first, `NoDisplay`, `Hidden`, `OnlyShowIn` and `TryExec` obeyed, names in the
user's language. It is read on the pool when first asked for, kept, and read again for the
directories inotify says changed.

`search` ranks in Rust, because it runs on every key: a name that starts with the text,
then a word that does, then letters in order, then generic names and keywords. Between
equals, what this shell has started most, with older launches counting less. The counts
are kept in the app's own data directory. Quickshell has no search and no counts.

`launch` expands the field codes of `Exec` as the specification says and quotes nothing by
hand. It uses D-Bus activation when the entry allows it, opens a terminal program with
`xdg-terminal-exec` (without it, `unsupported`), and passes an activation token so that
the new window may take the focus. It then behaves as `Processes.launch`. Quickshell's
`DesktopEntry.execute()` ignores both field codes and `Terminal`, by its documentation.

**`Bus`**

| Method | Gives | |
|---|---|---|
| `status()` | `each ServiceStatus`, state | Whether it can be used, and if not, why. |
| `owned(name: Str)` | `each Bool`, state | Whether somebody owns a name. |
| `call(object: Str, method: Str, args: List<Any>?, signature: Str?)` | `Any` | Calls a method: `name/path`, `interface.Method` and its arguments. A `signature` only for an object that does not describe itself. |
| `property(object: Str, property: Str)` | `each Any?`, state | A property, now and whenever it changes. |
| `signals(object: Str, signal: Str)` | `each List<Any>`, stream | Each signal, as the list of its arguments. |

For what this RFC has no service for. An object is written `name/path`, with `system:` in
front for the system bus:

```byld
View Main() {
    inject Bus as bus
    var sleeping = false
    on mount => {
        bus.signals(
            "system:org.freedesktop.login1/org/freedesktop/login1",
            "org.freedesktop.login1.Manager.PrepareForSleep",
        )
        each args => sleeping = args[0] as Bool
    }
    Text("{sleeping}")
}
```

Byld has one `Int` and D-Bus has seven, so the service asks the object for its
introspection data once and converts each argument to the type the method takes. An object
without that data needs the `signature`. A dictionary with text keys arrives as a record,
a variant as what is inside it. File descriptors do not cross. Quickshell's modules have
nothing like it.

### §6 What other programs show

**`Tray`**

| Method | Gives | |
|---|---|---|
| `status()` | `each ServiceStatus`, state | Whether it can be used, and if not, why. |
| `items()` | `each List<TrayItem>`, state | The programs in the tray. |
| `menu(id: Str)` | `each List<MenuEntry>`, state | A program's menu while this is open. |
| `choose(id: Str, entry: Int)` |  | Chooses an entry of a menu. |
| `activate(id: Str)` |  | The primary click. |
| `alternate(id: Str)` |  | The middle click. |
| `scroll(id: Str, dx: Float, dy: Float)` |  | The wheel over an icon. |

```byld
type TrayItem = {
    id: Str, name: Str, title: Str, icon: Str, overlay: Str?, attention: Bool,
    passive: Bool, tooltip: Str, only_menu: Bool,
}
type MenuEntry = {
    id: Int, kind: MenuKind, label: Str, icon: Str?, enabled: Bool, checked: Bool,
    children: List<MenuEntry>,
}
enum MenuKind { item, separator, check, radio, submenu }
```

The tray protocol has two roles, and it matters which one is missing. A *watcher* keeps
the list of items and a *host* shows them. If nobody owns `org.kde.StatusNotifierWatcher`
the service is both. If somebody does, as on Plasma, it registers as a host with them and
works the same, with their name as `owner`. When that watcher ends, the service, which was
waiting in line for the name, gets it and asks every item to register again. (The
specification on freedesktop.org names the interfaces `org.freedesktop.…`; programs use
`org.kde.…`, and both are served.)

An item has no change signal that carries its value, only `NewIcon`, `NewTitle` and the
like, so each is answered by reading that property again; several within 20 ms are one
read. An item that animates its icon by sending a new one each frame is read at most 10
times a second.

A menu (`com.canonical.dbusmenu`) is read when somebody opens `menu(id)`. The service
sends `AboutToShow` and `opened` first, and gives the menu when the program answers or
after 200 ms with what it had. It follows `LayoutUpdated` and `ItemsPropertiesUpdated`
while open, and sends `closed` at the end. That is the acceptance test of this group: an
icon whose menu changes while a person looks at it. A shortcut the entry announces is not
shown, since nothing would bind it.

**`Notifications`**

| Method | Gives | |
|---|---|---|
| `status()` | `each ServiceStatus`, state | Whether it can be used, and if not, why. |
| `list()` | `each List<Notification>`, state | Every notification that has not been dismissed, newest first. |
| `dismiss(id: Str)` |  | Puts one away, as the person who read it. |
| `dismissAll()` |  | Puts them all away. |
| `invoke(id: Str, action: Str)` |  | Runs one of its actions. |
| `reply(id: Str, text: Str)` |  | Answers a message where it is. |
| `hold(id: Str, on: Bool)` |  | Keeps one fresh while the pointer is on it. |

```byld
type Notification = {
    id: Str, app: Str, app_id: Str?, icon: Str, image: Str?, summary: Str, body: Str,
    urgency: Urgency, category: Str, actions: List<NotificationAction>, at: Str,
    fresh: Bool, progress: Float?, reply: Str?,
}
type NotificationAction = { id: Str, label: Str, icon: Str? }
enum Urgency { low, normal, critical }
```

`reply` is what a field for an answer should say when it is empty, and nothing when the
sender takes no answer.

*Receiving and sending are different things.* `System.notify` (RFC-0073) asks the desktop
to show a notification, through the portal. This service is the desktop. A shell may use
both, and its own notifications then arrive in its own list.

*The name.* The service asks the bus for `org.freedesktop.Notifications` without replacing
its owner and without refusing to wait. If another program has the name, the bus puts the
service in its queue, `status()` says `taken` with that program's name, and when it ends
the bus gives the name to the service and the status becomes `ready`. Nobody polls. A
shell that wants to push the other out says `replace = true` in the manifest, which works
only if the other one allowed it.

*What it announces:* `actions`, `body`, `icon-static`, `persistence` and `inline-reply`.
It does not announce `body-markup`, so a program that asks sends plain text. For the many
that do not ask, §13.

*How long.* `fresh` ends after the time the sender asked, or the manifest's `timeout` when
it left the choice to the server; a critical one stays fresh, as the specification asks.
`hold(id, true)` stops the count. The clock is one that stands still while the computer
sleeps, so a notification that arrived as the lid closed is still fresh when it opens.
When it ends, a `transient` one is dropped, and any other stays in the list. This is where
the service does more than the specification: for the sender, a notification that is kept
is still open, so its actions work from the centre an hour later, and `NotificationClosed`
is sent when it is dismissed (reason 2), withdrawn by its program (3), or pushed out by
newer ones (1).

*Order and replacement.* Newest first. One that replaces another (`replaces_id`) keeps its
`id` and its place, and is fresh again. The hints programs use for a volume or a download,
`value` and `x-canonical-private-synchronous`, give `progress` and a replacement by name.

*Actions.* The one called `default` is what a click on the card means. It is left out of
`actions`, which are the buttons, and `invoke(id, "default")` runs it, or does nothing
when the sender gave none. `invoke` sends an activation token first (`ActivationToken`),
so that the program's window comes forward instead of blinking.

*How many.* The newest `keep`, 100 when not said, and at most 20 of one program, so a
program in a loop cannot push out what the others said.

They are not kept when the shell restarts. A list on disk of everything a person was told
is a decision for them, and is left to a later RFC.

### §7 The machine

**`Audio`**

| Method | Gives | |
|---|---|---|
| `status()` | `each ServiceStatus`, state | Whether it can be used, and if not, why. |
| `output()` | `each AudioDevice?`, state | The output programs play to, or nothing. |
| `input()` | `each AudioDevice?`, state | The input programs record from, or nothing. |
| `outputs()` | `each List<AudioDevice>`, state | Every output. |
| `inputs()` | `each List<AudioDevice>`, state | Every input. |
| `playing()` | `each List<AudioStream>`, state | What is playing. |
| `recording()` | `each List<AudioStream>`, state | What is recording. |
| `setVolume(id: Str, volume: Float)` |  | Sets a volume, 1.0 being the loudest without distortion. |
| `changeVolume(id: Str, by: Float)` |  | Turns a volume up or down by a step, from wherever it is now. |
| `setMuted(id: Str, muted: Bool)` |  | Mutes or unmutes. |
| `setDefault(id: Str)` |  | Makes a device the one programs use. |
| `route(stream: Str, device: Str)` |  | Moves what a program plays or records to another device. |

```byld
type AudioDevice = {
    id: Str, name: Str, kind: Str, volume: Float, muted: Bool, default: Bool,
}
type AudioStream = {
    id: Str, app: Str, title: Str, icon: Str, volume: Float, muted: Bool, device: Str,
}
```

The service speaks the PulseAudio native protocol on its socket, which `pipewire-pulse`
serves on systems with PipeWire and PulseAudio itself on the others. The protocol has the
ideas a person has: a default output, a stream that can be moved, one volume with its
balance. PipeWire's own protocol has nodes, ports and links, and leaves it to the client
to find a default output and a volume among them; Quickshell, which speaks it, asks for a
tracker object before a volume can be read. `libpipewire` would also mean a C library and
a second event loop beside Byard's. Here there is neither: the crate `pulseaudio` has the
messages, and they travel on a socket of the shared pool. I ran it against PipeWire 1.6.12
with two virtual outputs: 49 ms from nothing to a list and a subscription, no thread
added, and five context switches in the ten seconds after, the probe's own timer among
them.

Volumes are on the scale everyone else shows, 1.0 being 100%, and may be up to 1.5.
Setting one keeps the balance between channels. When the default output is unplugged,
`output()` gives the new one the server chose, or nothing. A device that comes back has
the `id` it had, so a remembered choice still means something.

**`Media`**

| Method | Gives | |
|---|---|---|
| `status()` | `each ServiceStatus`, state | Whether it can be used, and if not, why. |
| `player()` | `each Player?`, state | The player to control: the one that played last. |
| `players()` | `each List<Player>`, state | Every player. |
| `position(id: Str)` | `each Duration`, state | Where a player is in its track, each second while it plays. |
| `toggle(id: Str)` |  | Plays or pauses. |
| `next(id: Str)` |  | The next track. |
| `previous(id: Str)` |  | The previous track. |
| `seek(id: Str, to: Duration)` |  | Goes to a place in the track. |
| `raise(id: Str)` |  | Brings the player's window forward. |

```byld
type Player = {
    id: Str, name: Str, icon: Str, playback: Playback, title: Str, artist: Str,
    album: Str, art: Str?, length: Duration?, volume: Float?, can_seek: Bool,
    can_next: Bool, can_previous: Bool,
}
enum Playback { playing, paused, stopped }
```

Every program on the session bus with a name under `org.mpris.MediaPlayer2.`, except
`playerctld`, which repeats another. `player()` is the one that started playing last, and
while none plays the last one that did.

A player does not say where it is as it plays. The MPRIS specification says so plainly:
the property changes without a signal, and a client works it out from the rate until
`Seeked`. `position(id)` does that for everybody. It gives a value on each whole second of
the track while it plays and while somebody is reading, and nothing otherwise, and it
sends no message to the player to do it. After a seek, a pause, a new track or a suspend
it asks again.

`art` is a picture source (§9). Many players give an `https` address. It is not fetched
unless the manifest says `[desktop.media] remote_art = true`, because fetching it tells a
server what is being listened to; then only `https` is, up to 1 MiB, and never an address
on the local network.

**`Power`**

| Method | Gives | |
|---|---|---|
| `status()` | `each ServiceStatus`, state | Whether it can be used, and if not, why. |
| `battery()` | `each Battery?`, state | The computer's own battery, or nothing. |
| `devices()` | `each List<Battery>`, state | The batteries of mice, headsets and the like. |
| `profiles()` | `each Profiles?`, state | The power profiles, or nothing. |
| `setProfile(name: Str)` |  | Changes the profile. |
| `backlights()` | `each List<Backlight>`, state | The screens whose light can be changed. |
| `setBacklight(id: Str, level: Float)` |  | Sets a screen's light, from 0 to 1. |
| `lock()` |  | Asks the session's lock screen to lock. |
| `logOut()` |  | Ends the session. |
| `suspend()` |  | Suspends the computer. |
| `hibernate()` |  | Hibernates it. |
| `restart()` |  | Restarts it. |
| `powerOff()` |  | Turns it off. |

```byld
type Battery = {
    id: Str, name: Str, kind: Str, level: Float, charge: Charge, left: Duration?,
}
enum Charge { charging, discharging, full, holding, unknown }
type Profiles = { active: Str, all: List<Str>, held_back: Str? }
type Backlight = { id: Str, screen: Str?, level: Float }
```

Batteries come from UPower, profiles from `power-profiles-daemon` or whatever serves its
interface, and the rest from logind. `battery()` is UPower's display device, which is
already the sum of two batteries where there are two.

A backlight is a directory in `/sys/class/backlight`. Reading it needs no polling: the
kernel notifies `actual_brightness` when it changes, by key or by program
(`backlight_generate_event`), and a file under `/sys` can be waited on. Writing it needs
no privilege through logind's `SetBrightness`. The light of external monitors (DDC) is not
here.

`lock()` sends the signal that lock screens listen to. It cannot know whether there is
one, and says so in its description. The lock screen itself is not in this RFC.

**`Network`** and **`Bluetooth`**

| Method | Gives | |
|---|---|---|
| `status()` | `each ServiceStatus`, state | Whether it can be used, and if not, why. |
| `connection()` | `each Connection?`, state | How the computer is connected, or nothing. |
| `wifi()` | `each List<WifiNetwork>`, state | The Wi-Fi networks in reach, looked for while this is open. |
| `join(id: Str, password: Str?)` |  | Joins a network. |
| `leave(id: Str)` |  | Leaves it. |
| `radio()` | `each Bool?`, state | Whether the Wi-Fi radio is on. |
| `setRadio(on: Bool)` |  | Turns the Wi-Fi radio on or off. |

| Method | Gives | |
|---|---|---|
| `status()` | `each ServiceStatus`, state | Whether it can be used, and if not, why. |
| `radio()` | `each Bool?`, state | Whether the radio is on; nothing without one. |
| `setRadio(on: Bool)` |  | Turns the radio on or off. |
| `devices()` | `each List<BluetoothDevice>`, state | The devices that are paired or in reach. |
| `connect(id: Str)` |  | Connects a device that is paired. |
| `disconnect(id: Str)` |  | Disconnects it. |

```byld
type Connection = { kind: Str, name: Str, bars: Int, reach: Reach, vpn: Bool }
enum Reach { none, local, portal, internet }
type WifiNetwork = {
    id: Str, name: Str, bars: Int, secure: Bool, known: Bool, active: Bool,
}
type BluetoothDevice = {
    id: Str, name: Str, icon: Str, connected: Bool, paired: Bool, level: Float?,
}
```

Whether these belong here is a fair question, since a complete network manager is an
application. The answer is the part that lives in a bar: is there a connection, how good
is it, turn it off, join a network that is known or has a password, connect the headset.
Editing a connection, a company's network with certificates, a VPN, sharing, and pairing a
Bluetooth device, which needs an agent that answers for its user, stay out. They want a
window and a design of their own. `Network` speaks to NetworkManager, as Quickshell does,
and `Bluetooth` to BlueZ. On a system with something else they are `missing`.

`wifi()` asks for a scan when it is opened and every 30 s while it is, since a person
looking at the list wants it to be of now. It is the only question in this RFC that is
asked again on a timer, and it ends with the popup. A password goes to NetworkManager and
is kept nowhere else. The parameter is marked `secret` in the descriptor, a new key, so
that the inspector of RFC-0077 records a call to `join` without it, and no error repeats
it.

### §8 What is on the screen

**`OpenWindows`**

| Method | Gives | |
|---|---|---|
| `status()` | `each ServiceStatus`, state | Whether it can be used, and if not, why. |
| `list()` | `each List<OpenWindow>`, state | Every window of every program. |
| `active()` | `each OpenWindow?`, state | The window that has the keyboard, or nothing. |
| `activate(id: Str)` |  | Brings a window forward. |
| `close(id: Str)` |  | Asks a window to close. |
| `minimize(id: Str, on: Bool)` |  | Minimises a window, or brings it back. |
| `maximize(id: Str, on: Bool)` |  | Maximises a window, or restores it. |
| `fullscreen(id: Str, on: Bool)` |  | Makes a window full screen, or stops. |

**`Workspaces`**

| Method | Gives | |
|---|---|---|
| `status()` | `each ServiceStatus`, state | Whether it can be used, and if not, why. |
| `list()` | `each List<Workspace>`, state | Every workspace, in the compositor's order. |
| `activate(id: Str)` |  | Goes to one. |
| `send(window: Str, id: Str)` |  | Moves a window to one. |

```byld
type OpenWindow = {
    id: Str, app_id: Str, title: Str, screens: List<Str>, workspace: Str?,
    active: Bool, minimized: Bool, maximized: Bool, fullscreen: Bool, urgent: Bool,
}
type Workspace = {
    id: Str, name: Str, screen: Str?, active: Bool, focused: Bool?, urgent: Bool,
    hidden: Bool, windows: Int?,
}
```

They stand on the protocols first, and on a compositor's own socket for what no protocol
says. What each one offers, from running Hyprland, niri and KWin under this RFC's test
bench and, for the rest, from the tables of wayland.app on 2026-12-22:

| Compositor | `ext-workspace` | `wlr-foreign-toplevel` | Adapter adds |
|---|---|---|---|
| Hyprland 0.57 | yes | v3 | Which workspace a window is on, urgent windows, `send` |
| niri 26.04 | yes | v3 | The same |
| Sway 1.11 | no | v3 | Workspaces themselves, and the same |
| labwc 0.20 | yes | v3 | |
| COSMIC 1.11 | yes | no | Windows are `unsupported` |
| river 0.5, Wayfire 0.9 | no | v3 | Workspaces are `unsupported` |
| KWin 6.8 (Plasma) | no | no | Both are `unsupported` |
| Mutter (GNOME) | no | no | No layer shell either, so no panel |

A field that a compositor does not tell is an optional and is nothing: `workspace` of a
window, `focused` and `windows` of a workspace. The view that wants to show it has to say
what it shows without it, and that is the checker's doing. The three adapters are chosen
by the environment (`HYPRLAND_INSTANCE_SIGNATURE`, `SWAYSOCK`, `NIRI_SOCKET`) and the
socket behind it. They read events and never ask on a timer.

Hyprland's adapter came first. Its socket says the workspaces whole, with the windows and
the focus that `ext-workspace` leaves out, so `Workspaces` reads only that there and does
not join two accounts of the same thing by name. Sway's and niri's are still to be written:
until then Sway's workspaces are `unsupported` and niri's are what the protocol says.

`ext-foreign-toplevel-list` is offered by most of these too, and has a stable identifier,
but says nothing about state and accepts no commands. It is used only to join a window
with an adapter's address where the compositor maps one to the other, as Hyprland does. Hyprland
also maps the windows of `wlr-foreign-toplevel` (`hyprland-toplevel-mapping-v1`), and that
is what its adapter asks, so nothing reads the second list.

`i3` speaks Sway's protocol, and is X11, where Byard has no panels. The adapter would work
and there would be nothing to show it in.

**`Idle`**

| Method | Gives | |
|---|---|---|
| `status()` | `each ServiceStatus`, state | Whether it can be used, and if not, why. |
| `after(time: Duration)` | `each Bool`, state | Whether nobody has touched anything for that long. |
| `prevent()` | `each Bool`, state | Keeps the screen on while this is open. |

`ext-idle-notify-v1` for `after`, so nothing counts time in the program, and an idle
inhibitor on the panel for `prevent`, which lasts as long as its stream.

**`Hyprland`** and **`Sway`**

| Method | Gives | |
|---|---|---|
| `status()` | `each ServiceStatus`, state | Whether it can be used, and if not, why. |
| `dispatch(command: Str)` |  | Runs a dispatcher. |
| `get(what: Str)` | `Any`, read | Asks for one of its lists, as JSON. |
| `events()` | `each CompositorEvent`, stream | Every event of its event socket. |

| Method | Gives | |
|---|---|---|
| `status()` | `each ServiceStatus`, state | Whether it can be used, and if not, why. |
| `command(command: Str)` |  | Runs a command. |
| `get(what: Str)` | `Any`, read | Asks for one of its lists, as JSON. |
| `events(kinds: List<Str>)` | `each CompositorEvent`, stream | Every event of the kinds asked for. |

`CompositorEvent` is `{ name: Str, data: Str }`. These two are doors, for the keyboard
layout, the submap, a special workspace and everything else that is one compositor's own.
Their answers are what the compositor says, as JSON, with no type and no promise that the
next version says the same: Hyprland 0.57 already takes its dispatchers in Lua. A view
that uses one is a view for that compositor, and its `status()` is `unsupported` on any
other.

### §9 Icons and pictures

`Image` draws a file of the project. A shell needs two things more, a *themed icon* by
name and *a picture that arrived as bytes* in a message. Every `icon`, `image` and `art`
in this RFC is a text that `Image` understands, so a view writes `Image(item.icon)` and
never decides which it is:

| Source | Is |
|---|---|
| `icon:firefox` | The icon of that name in the user's theme, at the size the element has |
| `icon:network-wireless-symbolic` | A symbolic one, drawn in the element's `color` |
| `picture:4f2a…` | Bytes a service holds, by the digest of what is in them |
| `/usr/share/…/a.png` | A file outside the project, only as given by a service |

`byard-core` gains a small trait, a *picture source*: given the text after the colon and
the size in pixels, it gives a file or pixels, on the image threads of RFC-0074.
`byard-desktop` registers `icon` and `picture`. An app without it has neither and pays for
neither.

**Icons.** The lookup follows the icon theme specification, with what a real machine
taught me. On the test machine `hicolor` alone lists 649 directories. Looking for 151
applications' icons by trying names took 150,000 file checks, a thousand for each icon. So
the directories that exist are listed once per theme, and an answer is remembered, also
when it is *no icon*. The size picked is the nearest one that is not smaller, at the
screen's scale. Of the 125 icons found with the Breeze theme 89 were SVG, so SVG cannot be
left out: `resvg` draws one at 48 pixels in about 1 ms, on an image thread, once for each
size.

**Bytes.** A tray icon is an array of ARGB pixels and a notification's picture one of RGB
or RGBA. The service checks the sizes against the length, turns it into the engine's
format, and gives it a name made from its content, so the same icon sent again is the same
texture. It is kept while a record names it. All of them share the image budget of
RFC-0072 and never hold more than 16 MiB.

### §10 The D-Bus core

Seven of the nineteen services are D-Bus. The obvious choice is `zbus`, which is good, is
maintained, and is in the lock file already through AccessKit. It costs 2.5 MB of a
release binary, a tenth of the reference app, before a line of the services. To know what
that buys I wrote a throwaway core, 11 KB of source with every D-Bus type, calls, signals,
matches and one served interface, and ran both as notification servers on a private bus:

| | Own core | zbus 5.19, `tokio` |
|---|---:|---:|
| Added to the stripped binary | 193,704 B | 2,512,792 B |
| The same with LTO, one codegen unit and `panic = "abort"` | 113,880 B | 1,296,696 B |
| Private memory, connected and with ten subscriptions | +196 kB | +248 kB |
| 99 notifications sent, handled and answered | 5.9 ms | 16.4 ms |
| Threads it adds | 0 | 1 |
| Context switches in 10 s of silence, the probe's own included | 5 | 2 to 4 |

So the core is written, as a crate of the workspace, `byard-dbus`, on tokio's `UnixStream`
and nothing else. It has a value type, a reader and a writer for messages, one connection
task, calls with a deadline, matches that are counted so that two users of a signal are
one rule on the bus, names owned and names watched, and served interfaces as a function
from a call to a reply. It does not have proxies generated from XML, macros or a blocking
API, which is where the size of `zbus` goes. I expect about a thousand lines, with no
`unsafe`.

This is not a third way into D-Bus. It replaces the two there are:

- the portal client in `cap/linux_portal.rs`, 1,220 lines with its tests, whose reader and
  writer are the start of this core;
- the desktop's light or dark setting, which every app on a Wayland session learns today
  by running `dbus-send` and then keeping a `dbus-monitor` running for as long as it
  lives, with a thread to read it (`crates/byard-platform/src/shell/scheme.rs`). It is a
  process per app, it needs `dbus-monitor` installed, and it was there, as a child, in
  every run of this RFC's probes.

For an app that uses no services, and besides the four fixes of §16, this RFC therefore
changes that second point and nothing else: one process and one thread less, and some code
more. The whole core weighs less than the 261 KB that the reference app has left under its
ceiling, and the PR that does it (§20) shows the numbers.

`zbus` stays where AccessKit brings it, in builds with `a11y`. It has a connection of its
own to the accessibility bus, which is a different bus.

The core reads what other programs wrote, so its reader has a fuzz target in `fuzz/` from
the first PR, and the specification's limits: 128 MiB for a message, 64 MiB for an array,
32 levels of arrays and 32 of structures. Any program can send those, so a service sets
its own long before (§13).

### §11 Threads, connections and wakes

**No service has a thread.** They are tasks on the pool that runs controllers already
(`byard-io-worker`). A file read, a directory listed or an icon drawn goes to the blocking
pool or to the image threads.

**Connections**, for a shell that uses all nineteen:

| | How many |
|---|---|
| Session bus | 1 |
| System bus | 1, when `Power`, `Network` or `Bluetooth` is read |
| Audio server | 1 |
| Hyprland, Sway or niri | 1 for events, and one more for the length of a request |
| Wayland | 0: an event queue on the connection the panels use |
| inotify | 1 descriptor |
| Commands | 1 socket |

The Wayland services are one `WaylandExtension` (RFC-0068 §8b) with its own queue,
dispatched on the main thread, which is asleep unless the compositor speaks. What it
learns goes to the services through a channel. This needs no change to that section, but
it needs the section to be built, which it is not.

**Wakes.** While nothing changes, nothing wakes. The three exceptions are asked for by
name: `Clock`, at the turn of what was asked; `Media.position`, each second of a track
that is playing and being read; and `Network.wifi`, every 30 s while a list of networks is
open.

That promise is not true of Byard itself today. A Byard program at rest wakes its logic
thread four times a second (`REST_PACE`, 250 ms, `crates/byard/src/app.rs`), and the
budget `logic_wakes_per_second = 0` does not see it, because it counts ticks and the
thread goes back to sleep without one. Under `strace`, the main thread of the shell of
this RFC slept for seven seconds without a single call while the logic thread woke 28
times. Quickshell, in the same place, does not wake at all. For an app that is closed at
the end of the day this is a detail, and for a program that runs from login to shutdown it
is 345,600 times a day. §16 removes it.

### §12 When something goes wrong

| What | What the service does | What the view sees |
|---|---|---|
| The program behind a service is not installed or not running | Watches its name on the bus, or the socket's directory | `missing`; `none` and empty lists |
| It ends and comes back | Forgets what it knew, subscribes again, reads it all, then speaks once | `missing`, then `ready` and one new list. Rows whose `id` came back keep their state |
| It answers nothing | Every call has a deadline: 2 s, and 25 s for one a person has to confirm, as joining a network | `err` of kind `timed_out`; streams go on |
| Another program has the tray or the notifications | Waits in line (§6) | `taken`, with its name |
| The compositor lacks a protocol | Nothing | `unsupported` |
| The session bus ends | Tries again after 250 ms, 1 s and 4 s, then when its socket appears again in its directory | `missing` |
| A screen goes while a popup hangs from it | The compositor takes the panel, `screens` loses it, the `for` drops the bar and all its streams (RFC-0068) | Nothing. The shell's own state must not name that screen any more: the bar in the appendix clears it `on unmount` |
| The computer sleeps | Nothing is lost: sockets survive it, `Clock` and `position` correct themselves on waking, notifications do not age | A right clock on the first frame |
| A burst | One list per frame (§4) | One frame |
| A file is replaced, removed, made again | The watch is on the directory | The new text, `none`, the new text |
| A device is unplugged while its slider is held | The write ends with `gone` | The row goes; the slider with it |
| The shell itself crashes | The bus frees its names and the compositor its panels at once. `byard run` does not start it again: that is systemd's work, and the guide has the unit | |
| It is started twice | `byard run` is a single instance (RFC-0073): the second says so and ends with code 1. `byard run --replace` asks the first to end and takes its place | No doubled bar |

The third row is a rule with no exception: no service call waits for ever, and no frame
ever waits for a service. The first frame of a bar is drawn before any service has spoken,
with what its variables start as.

### §13 What comes from other programs

A notification or a tray item is written by any program of the session, a web page
included. None of it is trusted.

**Text is text.** `Text` in Byld has no markup, so there is nothing to turn off. The
service still removes what senders write for servers that have it: the five tags of the
specification go, `<a>` keeps its words, `<img>` keeps its `alt`, entities are decoded,
and a `<` that opens no known tag stays a `<`. Control characters are removed, and so are
the invisible characters that reverse the order of what follows (U+202A to U+202E, U+2066
to U+2069), which can make a file name read as another. Line breaks survive in a body and
nowhere else.

**Sizes.**

| | At most |
|---|---|
| A title, a summary, a name | 512 characters |
| A body, a tooltip | 4,096 characters |
| Actions of a notification | 16 |
| Tray items | 256 |
| Entries of a menu, levels of it | 1,024 and 8 |
| Notifications kept, and of one program | 100 and 20 |
| A picture in a message | 1,024 pixels a side |
| All pictures held | 16 MiB |

What is over is cut, with an ellipsis if it is text. A picture whose sizes do not agree
with its length is dropped before anything is allocated for it.

**Pictures** are decoded by the same Rust decoders as everything else, with the limits of
RFC-0074. An SVG cannot load another file, reach the network, or have text or scripts. A
path is opened only if it is a regular file. Nothing in this RFC fetches an address unless
`remote_art` says so.

**Names are not proof.** `app` and `app_id` are what the sender says. A shell should not
say "your bank says" because of them, and the guide's chapter says it with that example.

**Nothing here runs a command.** A notification's action goes back to its sender.
`Apps.launch` takes an id from the installed list, never a line. `Processes` takes a list
of words from `allow`.

### §14 macOS and Windows

RFC-0068 has no panels there, so there is no shell to write. An app may still want some of
this, and the answer has to be clear before it is written:

| Service | macOS | Windows |
|---|---|---|
| `Processes`, `Files`, `Clock` | Yes | Yes |
| `Commands` | Yes, on a Unix socket | Yes, on a named pipe |
| `Sockets` | Yes | `unsupported` |
| `Bus`, `Tray`, `Notifications`, `Hyprland`, `Sway` | `unsupported`: the system has its own, and it is not for sale | the same |
| `OpenWindows`, `Workspaces`, `Idle` | `unsupported` | `unsupported` |
| `Apps`, `Audio`, `Power`, `Network`, `Bluetooth`, `Media` | `unsupported` in this RFC, possible later without changing a descriptor | the same |

The program builds and runs. `status()` says `unsupported`, streams give nothing, calls
end with `unsupported`. `byard check` says nothing about it, since the same project is
right on another system. `--desktop` works everywhere, so everything can be written and
tested there.

### §15 Without a desktop

**Previews** work today. `answer` stands in for a service, typed by its descriptor:

```byld
preview "somebody else has them" {
    answer Notifications.status() => items([
        { state: ServiceState.taken, message: "", owner: "dunst" },
    ])
    Notifications()
}
```

A preview draws one view and has to write every field. For a whole shell that is long.

**A scene** is what the desktop says, for a whole program, in one JSON file:

```json
{
  "Audio": {
    "status": { "state": "ready" },
    "output": { "id": "output:analog", "name": "Speakers", "volume": 0.42, "default": true }
  },
  "Notifications": { "list": [] }
}
```

Its keys are services and `state` methods, and `byard check` compares it with the
descriptors. A field left out takes the value of its type (`""`, `0`, `none`), so a scene
says only what matters. `byard dev`, `run`, `shot` and `test` take it with `--desktop
<file>`, or `desktop = "…"` in a scenario. `sample` is one that comes with Byard, with an
ordinary working day in it.

With a scene no service is started. Calls that act succeed and are written down. In a
scenario a step can change what a service says and a test can ask what was called:

```toml
[[test]]
name = "the slider moves the volume, and a key moves the slider"
desktop = "sample"
screens = "DP-1:1280x720"
steps = [
  { tap = "42%" },
  { drag = ["990,92", "1100,92"] },
  { expect_calls = ['Audio.setVolume("output:analog", _)'] },
  { desktop = { Audio = { output = { id = "output:analog", volume = 0.9 } } } },
]
expect = ["90%"]
```

`expect_calls` is for services what `expect_commands` is for a web view. There is one fake
for all the services and not nineteen. It knows nothing about audio: it serves what the
scene says for a method, which the descriptor describes. So a service added later has a
fake the day it has a descriptor, and so does an app's own controller, which can be in a
scene too.

**The services themselves** are tested against real programs, in private:

- D-Bus: a `dbus-daemon` of the test's own, on a socket in its directory, and a program at
  the other end: `python-dbusmock` 0.39 has UPower, NetworkManager, BlueZ, logind and
  power-profiles ready made. It is a tool of the job and not a dependency.
- Audio: `pipewire`, `wireplumber` and `pipewire-pulse` with two `null-audio-sink` outputs
  and its own `XDG_RUNTIME_DIR`.
- Windows and workspaces: a compositor without a screen. `sway` with
  `WLR_BACKENDS=headless WLR_RENDERER=pixman` needs no GPU. For Hyprland and niri, nested
  in `kwin_wayland --virtual`.

The private bus, the private PipeWire and the nested Hyprland and niri are how the numbers
of this RFC were taken, inside a `bubblewrap` with no `/dev/snd` and no display device, on
a machine whose own session was not touched. KWin was ready in about a second. Sway
without a screen and `python-dbusmock` come from their documentation, and I have not run
them. In CI it is one job on Arch Linux, in a container as the `WebView` job is, which
takes 1.4 minutes today; this one has 6 minutes as its limit. Sway, D-Bus and audio run on
every pull request that touches `byard-desktop`. Hyprland and niri, which want a GPU or a
software one, run each night and may fail without stopping anybody.

### §16 What has to change first

Four things a shell meets in its first hour are wrong today, or missing. Each is a small
PR, and each is good for every app.

1. **A program at rest sleeps** (§11). `at_rest` stops answering with a time when nothing
   needs one. What was found by looking (a resize, a saved file, a field made on another
   thread) signals the gate that input and answers use already. The budget counts returns
   from the wait, and not ticks.
2. **A control whose value is somebody else's.** From edition 2027, `Slider`, `Toggle` and
   `Checkbox` accept `value:` with any expression when they also have `change(v) => …`.
   (Without it `value:` stays what RFC-0018 made it, an older name for `bind:`.) The
   control shows `value` except while it is pressed, when it shows the finger, and until
   the next `value` after that. It writes nothing. `change` runs for the pointer, the keys
   and assistive technology alike. Today `value: out.volume` is `BindNotAVar`, and
   `change` on a `Slider` runs only for assistive technology: dragging it writes the `var`
   and calls nobody. With `bind` alone a volume slider cannot be written correctly. The
   two lines a person would write, `on change(out.volume) => level = out.volume` and `on
   change(level) => audio.setVolume(…)`, are a circle, and a finger that moves faster than
   the answer comes back is pulled to where it was.
3. **The arrows of a launcher.** Up and Down in a one-line `TextField` move the caret to
   the start or the end, and a `shortcut "Down"` beside a focused field is
   `ShortcutShadowedByTextEditing`. Every launcher keeps the text focused and moves the
   selection with those two keys. A one-line field gives them up when an enabled
   `shortcut` in its surface asks for them. The launcher in the appendix uses `ctrl+n` and
   `ctrl+p` until then.
4. **Who may speak to the running program.** The socket of RFC-0073 is in Linux's abstract
   namespace, which has no permissions, and nothing checks who connects: another user of
   the same computer can make a running app open an address or a file. It checks the
   caller with `verify_peer_uid`, as `Commands` does.

### §17 Budgets

**What was measured.** On 2026-12-22, on a machine with 12 cores and an RTX 4060 Ti,
inside Hyprland 0.57.2 nested in `kwin_wayland --virtual`, so with no real screen: the
shell of the appendix (its slider bound to a `var`, since §16 is not built), with the
delivery path of this RFC and *fake services behind it*, against the same shell written
for Quickshell 0.3.2 with its own services. The machine was building other things at the
time, so the times are worth their order of magnitude.

| | Byard, fake services | Quickshell 0.3.2 |
|---|---:|---:|
| Lines, each formatted by its own formatter | 371 | 726 |
| Characters without indentation | 9,241 | 14,199 |
| Private memory at rest (`RssAnon`) | 33 to 53 MB | 135 MB |
| Proportional memory (`Pss`), most of it the GPU driver in both | 162 to 224 MB | 188 MB |
| Threads | 23 | 8 |
| Context switches in 10 s at rest | 91: 43 of the logic thread, 43 of the driver, 5 others | 0 |
| CPU for 100 notifications, pop-ups on screen | 300 ms | 540 ms |
| CPU for 100 more with the centre open on 100 | 180 and 240 ms | 1,160 ms |

What this does not say: Byard's column has no D-Bus or audio in it, which §10 and §7
measured apart, and Quickshell's ends with 200 rows where Byard's keeps 100. The row where
Quickshell is plainly better is the one §16 is about. The driver's 43 are the driver's.

**What will be held,** in `ci/budgets.toml`, read by tests of the job in §15:

| Budget | Ceiling | How it is read |
|---|---:|---|
| `aura_weather_stripped_bytes` and the others that exist | unchanged | As today. That job also asks `cargo tree` that `byard` does not reach `byard-desktop` |
| `[desktop] services_stripped_bytes` | 2,000,000 | The appendix's shell with every service, minus the same shell with none |
| `[desktop] idle_wakes_per_minute` | 1 | Returns from a wait in every thread Byard starts, with all nineteen services open against the private bus, audio and compositor, over 60 s. The one is `Clock.minute()` |
| `[desktop] extra_threads` | 0 | Threads with all services, minus threads with none |
| `[desktop] bus_connections` | 2 | `ListNames` on each private bus |
| `[desktop] services_private_bytes` | 4,000,000 | `RssAnon` with all services and nothing in their lists, minus the same with none |
| `[desktop] burst_lists_per_frame` | 1 | 100 `Notify` in one go |
| `[desktop] burst_cpu_ms` | 500 | The same, centre open on 100. Twice what was measured, as CI has no GPU |
| `[desktop] pending_volume_writes` | 1 | 1,000 `setVolume` in a second; the last value has to arrive |
| `[desktop] ready_ms` | 1,000 | From the program's start to `status()` other than `starting` for all of them |

The numbers without a measurement behind them (the size of all services together, their
memory and the time until they are ready) are what the parts measured here lead me to
expect, with room. As with every row of that file, the PR that brings the service writes
what it measured and lowers the ceiling to it.

### §18 What this changes in the accepted text

**RFC-0068.** Summary: the services are in `byard-desktop` and there is no `mantle`
command; `byard run` does what it was for. The name stays free for a package of ready-made
bars and widgets in Byld. §8b, "Talking to Byld": values that arrive on their own reach a
view by a `state` stream (RFC-0070, RFC-0080), and the paragraph that leaves it to
Mantle's RFC goes. The same section gains `cx.activation_token(surface)`, which
`Apps.launch`, `Notifications.invoke` and `Media.raise` need. "Not in this RFC": foreign
toplevels and idle are here; screencopy and data control are still nowhere.

**RFC-0018.** `value:` beside a `change(v)` is the value shown and not a synonym of
`bind:`, from edition 2027.

**RFC-0063.** §3: `change` on a `Slider` runs for the pointer and the arrow keys too.

**RFC-0071.** §1 and Q1: Up and Down leave the table of text editing keys for a one-line
field when an enabled shortcut asks for them.

**RFC-0073.** §6 and Q3: the single instance socket checks the caller's user.

**RFC-0074.** §5: `Image` can take a picture from a registered source. §6 gains SVG for
that path only, in `byard-desktop`.

**RFC-0029.** §7 does not change: none of these names becomes reserved.

**RFC-0080.** §2: a parameter may have `"secret": true`, an addition within the format's
major. §15 does not change for controllers written by others. For the services of this
RFC, `needs` is joined by a grant that the checker enforces on packages (§3). §8: the
checker's table of the engine's own interfaces gains the services a project declares.

**RFC-0046.** §1 does not change: it says wakes. What is counted today is ticks, and §16
puts the measure right.

**RFC-0058.** A scenario may name a `desktop`, and has the steps `desktop` and
`expect_calls` (§15).

**RFC-0077.** §7: `--desktop` beside a preview's own `answer`, which wins. The inspector
leaves out `secret` arguments.

**RFC-0076.** Nothing: a shell is an ordinary guest of the daemon if it asks to be one.

### §19 How each rule is tested

| Rule | Test |
|---|---|
| §2: an app without it pays nothing | `cargo tree` in the budgets job, and the ceilings that exist |
| §3: declared and granted | Conformance files: a service not declared, a name taken, a package that injects what it was not given. A table of paths, links and commands against each allow-list |
| §4: a state never fails later | One test per service against its private counterpart: stop it, start it, and compare the items a view received |
| §4: one source | Ten readers, one subscription counted on the bus; the last one goes, and 5 s later it is none |
| §4: identity | Per row of its table, the change it survives, on a `for` whose rows count their own mounts |
| §4: writes | 1,000 volumes with a server that answers after 0, 5 and 50 ms: at most one waiting, the last one right, no older value shown after a newer |
| §5: programs end | A program that ignores `SIGTERM`, one with children, one that floods its output; after the view goes no process of the group is left |
| §5: files | Saved in place, renamed over, removed, made again, on a link, and 100 times in a second |
| §5: commands | Another user's connection (a container with two), a name nobody listens to, a reply that never comes |
| §5: the clock | A clock a test can set: the minute turns, the clock jumps back, a suspend of an hour |
| §6: the tray | An item that changes its icon, its status and an open menu; a watcher that is there first and then ends |
| §6: notifications | The specification, method by method; replaced, expired, held, transient; `dunst` started first |
| §7 | The null sinks: unplug the default one while it is dragged. Two MPRIS players of the test's own. The dbusmock templates |
| §8 | Sway headless with two outputs and three windows: remove an output with a popup open; restart the shell and count the reserved space |
| §9, §13 | Fuzz targets for the D-Bus reader, for markup and for a picture's header. A table of hostile texts and what is left of them |
| §11, §17 | The budgets |
| §12 | A row each, with a time limit on every one, as the rule is that nothing hangs |
| §15 | `sample` checks against the descriptors, and the appendix's shell is a scenario on the three systems |
| The examples of this RFC | They are extracted and checked, as the guide's are |

### §20 Order of work

Each is one pull request unless it says otherwise, is useful if the next never comes, and
is finished when the tests of its row in §19 pass and its budget is written.

1. **What is wrong today** (§16), four small ones in any order.
2. **`byard-dbus`** (§10), with the portal client and the colour scheme on it. Finished
   when no Byard program starts `dbus-send` or `dbus-monitor`, with its size in the PR.
3. **`byard::wayland`** (RFC-0068 §8b), as accepted, with the activation token.
4. **The crate, `[desktop]`, `App::with`, `byard run`, and scenes,** with the services
   that need no other program: `Processes`, `Files`, `Sockets`, `Commands`, `Clock`.
   Finished when a bar with no Rust reloads its configuration and survives a bad one, and
   the same bar runs from a scene on macOS and Windows.
5. **Icons, pictures and `Apps`,** and with them the launcher.
6. **`Tray` and `Bus`.** Finished when an icon's open menu changes.
7. **`Notifications`.** Finished when another server started first is named, and gives
   way.
8. **`Audio`.** Finished when the default output is pulled out with the slider held.
9. **`Media` and `Power`.**
10. **`OpenWindows`, `Workspaces` and `Idle`** on the protocols, then the three adapters
    and the two doors in a second one. Finished on Sway in CI, and Hyprland and niri at
    night.
11. **`Network` and `Bluetooth`.**
12. **The shell of the appendix** as `crates/byard-cli/examples/desktop_shell`, next to
    its Quickshell twin and the script that counted and measured both, and a chapter of
    the guide. Finished when it has run for a day on a real session with its memory, wakes
    and descriptors at the end what they were after an hour.

4 needs 2 only for `launch`, and 5 to 11 need 4 and not each other, except that 6, 7, 9
and 11 need 2, 10 needs 3, and 5, 7 and 9 need 3 for the activation token only. So two
people can work at once from 4 on.

### §21 What only a real session can say

CI has no monitor, no person and no sound. Before 12 is finished, on a laptop with
Hyprland:

- a monitor unplugged with a popup hanging from its bar, and plugged in again;
- the lid closed for an hour: the clock, the player's position, the bus, a notification
  that came as it closed;
- headphones pulled out while something plays, and a Bluetooth headset that connects;
- the backlight and volume keys, held down, through `--call`, with nothing dropped behind;
- the tray icons of the programs people have, Electron's above all, since no test item is
  as strange as they are;
- a password asked for by a network;
- Plasma, where another program has the tray and the notifications before the shell
  starts, which I have read about and not tried;
- a day of use, with `powertop` before and after.

## Drawbacks

- It is a lot: 19 services and 110 methods, each on a protocol that somebody else changes.
  Quickshell has had years at this. The order of §20 is chosen so that stopping after any
  step leaves something whole.
- A D-Bus implementation of our own is ours to maintain. The wire format is still version
  1 and the part needed is small, but a bug in it is a bug in seven services. The fuzz
  target and the private bus are the answer, and `zbus` behind the same few functions is
  the way back if I am wrong.
- PulseAudio's protocol is the compatible one and not the native one of PipeWire. A graph
  of nodes, or latency settings, will never be here.
- The adapters follow compositors that change quickly. The protocols cover most of what a
  bar shows, and what they do not say is optional in the records, so an adapter that
  breaks makes a bar poorer and not wrong.
- Whole lists cost more than differences for a list of thousands. None here is one.
- `byard-desktop` is almost all Linux in a project that runs on three systems.

## Rationale and alternatives

- **Controllers and streams, not objects.** Quickshell gives QML a live object for each
  window, node and notification. It is pleasant to write, `node.audio.volume = 0.5`, and
  it is where the trackers, the retainable locks and the delegates that reset come from.
  Values have none of those, cross a process boundary, can be written in a JSON file for a
  test, and are what Byld has. The price is a `var` and a line for each stream.
- **A line for each stream could be half a line.** The shell in the appendix opens eleven
  `state` streams, so it has eleven `var`s or fields and eleven lines that fill them.
  RFC-0080 (Q9) left reading a state in an expression to an RFC of its own, and asked what
  the value is before there is one. A member such as `live output = audio.output()`,
  `none` until the first value or with `?? []` its own default, would answer that, and
  would save eleven of the 371 lines. That is worth having and is not worth waiting for.
- **Let commands do it.** eww has `defpoll` and `deflisten` and Waybar has custom modules,
  and both show how far a program's output goes. `Processes.lines` is the same thing. As
  the only thing, it is a process per value and a format per process.
- **A library in Byld over a small Rust core** (a generic D-Bus service, and the tray
  written in Byld on top). It would make every shell pay for the tray's strangeness in the
  interpreter, and a record without a descriptor is not checked.
- **`playerctl`, `pactl`, `nmcli` as the back end.** Each needs the program installed,
  starts a process for each change and is parsed as text in the user's language.

**Where Quickshell is better,** and a person choosing between them should know it. It
exists. It has a session lock, PAM, a greeter, a polkit agent, live thumbnails of windows,
blur requests and a peak meter, and this RFC has none. It has years of other people's
configurations to copy. QML is a larger language, with a debugger. It uses a third of the
threads, and at rest it is quieter than Byard is until §16 is done.

**Where this is better.** Half the text for the same shell. A checker that knows every
service, in the editor and before a reload. A `status()` for everything. Values that are
live without being asked, and rows that stay because of `key`. A package that cannot run a
program unless it was allowed. A shell that can be drawn, tested and reviewed in a pull
request without a desktop. Two and a half to four times less private memory, and a quarter
of the time or less for a burst with the centre open, as far as fakes can say.

## Prior art

- **[Quickshell](https://quickshell.org/docs/v0.3.2/types/)** 0.3.2: the list of what a
  shell needs, and the lessons in the motivation. `IpcHandler` is where `Commands` comes
  from; its typed functions are the better idea if commands ever need a signature.
- **[Astal and AGS](https://aylur.github.io/astal/)**: a library for each service, usable
  from any language with GObject. The split into libraries that a program picks from is
  the one §2 makes with features.
- **[eww](https://elkowar.github.io/eww/)**: `deflisten`, one line of output for one
  value, is `lastLine`, and `defpoll` is the timer that this RFC avoids.
- **[Waybar](https://github.com/Alexays/Waybar/wiki)**: 256 KiB as the limit for a
  script's line, and signals sent with `pkill` to refresh a module, which is the need
  `Commands` answers.
- **The specifications:**
  [D-Bus](https://dbus.freedesktop.org/doc/dbus-specification.html), [notifications
  1.3](https://specifications.freedesktop.org/notification-spec/latest/),
  [StatusNotifierItem](https://www.freedesktop.org/wiki/Specifications/StatusNotifierItem/),
  [MPRIS](https://specifications.freedesktop.org/mpris-spec/latest/), [desktop
  entries](https://specifications.freedesktop.org/desktop-entry-spec/latest/), [icon
  themes](https://specifications.freedesktop.org/icon-theme-spec/latest/),
  [UPower](https://upower.freedesktop.org/docs/), and
  [Hyprland's](https://wiki.hypr.land/IPC/) and Sway's (`sway-ipc(7)`) sockets.
- **[wayland.app](https://wayland.app/protocols/)** for which compositor has which
  protocol.

## Resolved questions

### Q1, where the services live

**Options.** (a) Capabilities of the engine, as `Http` is, behind features. (b) A crate
that an app adds. (c) A crate per service.

**Resolution: (b), with a feature per service.** (a) puts Linux's desktop into an engine
for three systems and reserves nineteen names in every program. (c) is what (b)'s features
give, with nineteen versions to keep together.

### Q2, how D-Bus is spoken

**Options.** (a) `zbus`. (b) The C library. (c) A core of our own. (d) Grow the client in
`linux_portal.rs` in place.

**Resolution: (c),** which begins as (d) moved to a crate. The table in §10 is the reason:
13 times smaller, no thread, and it replaces the two ways that Byard itself has now.

### Q3, how audio is controlled

**Options.** (a) PipeWire with `libpipewire`. (b) PipeWire's protocol in Rust. (c)
PulseAudio's protocol. (d) WirePlumber.

**Resolution: (c).** It runs on both servers, has the default output, the streams and the
volumes as a person thinks of them, needs no C library and no thread, and was tested here.
(b) exists as a crate, `pipewire-native` 0.2, and is young. If a node graph is ever
wanted, it is a service of its own.

### Q4, whole lists or differences

**Options.** (a) The whole list at each change. (b) Items added, changed and removed.

**Resolution: (a),** by the measurement in §4. With (b) a view that misses one is wrong
for ever, and `latest` could not exist.

### Q5, whether names are reserved

**Options.** (a) Reserved, as `Http`. (b) Resolved by the manifest. (c) A prefix,
`desktop.Audio`.

**Resolution: (b).** The line that resolves the name is the one that links the service and
grants it, so there is nothing to keep in step. (c) is a word in every `inject` for a
clash that few projects have.

### Q6, whether a grant is enforced

**Options.** (a) Stated, as `needs` is. (b) Enforced for packages, and by allow-lists for
what reaches the system. (c) A sandbox.

**Resolution: (b).** Byld can keep that promise, because a `.byd` file can only act
through `inject`. (c) would be a promise that Byard cannot keep about a program the shell
starts.

### Q7, network and Bluetooth

**Options.** (a) Left out. (b) What a bar shows and a person does from it. (c) Everything.

**Resolution: (b),** last in the order. Without it every shell has `nmcli` in it on the
first day.

### Q8, protocols or compositors' sockets

**Options.** (a) One service per compositor. (b) Protocols only. (c) One service on the
protocols, completed by adapters, and a door to each socket.

**Resolution: (c).** With (a) a bar works on one compositor. With (b) nobody can say which
workspace a window is on, as no protocol does, and Sway has no workspaces at all.

### Q9, how a notification's text is given

**Options.** (a) As sent. (b) As plain text. (c) As pieces with a style each.

**Resolution: (b).** (a) makes each view clean it, and one will forget. (c) can be added
as another field when a view can draw it.

### Q10, what runs a shell with no Rust

**Options.** (a) `byard dev`. (b) `byard run`. (c) A program of its own, the `mantle` of
RFC-0068.

**Resolution: (b).** (a) opens channels for tools on a program that runs all day. (c) is a
second program that does the same as the first.

### Q11, how a command reaches the running shell

**Options.** (a) Its own D-Bus name. (b) A socket and `--call`. (c) Signals.

**Resolution: (b).** (a) would make a shell that shows a clock connect to D-Bus, and the
caller start `busctl`. (c) carries nothing.

### Q12, one kind of fake or one for each service

**Options.** (a) A fake written for each. (b) One that serves a file and writes down
calls.

**Resolution: (b).** What a fake that imitates an audio server would prove is proved
better against PipeWire with null outputs, and the rest is values.

### Q13, the name

**Options.** (a) `byard-mantle`, as RFC-0068 called it. (b) `byard-desktop`.

**Resolution: (b).** It says what it is, an app that is not a shell can use it, and
`inject` never shows the name. Mantle stays free for a package of widgets.

### Q14, whether a package may read notifications

**Options.** (a) Never. (b) When the project's line for that package names
`Notifications`.

**Resolution: (b).** A notification centre is a package that people will want to share,
and (a) would make each of them copy its source into the project. The grant is explicit,
it is in the manifest, and §3 lets nothing else imply it.

## Future possibilities

- **A session lock, PAM and a greeter.** A bug there is a security bug, so they get a
  design and a review of their own, as RFC-0068 says. **Polkit's** agent belongs with
  them, since it asks for the same password.
- **Screen capture and live thumbnails,** which need an engine hook for a picture that
  changes, and an answer to who may see the screen.
- **The clipboard's history** (`ext-data-control`), for the same reason.
- **Global shortcuts** through the portal or `hyprland_global_shortcuts_v1`, as RFC-0071
  says.
- **`live`,** as above.
- **KDE's own window protocols** (`org_kde_plasma_window_management`), which KWin offered
  to an ordinary client in the test, and which would bring windows and desktops to a panel
  on Plasma.
- **A peak meter,** monitors' own brightness over DDC, notifications kept between runs,
  and a door for niri.
- **`Audio`, `Power` and `Media` on macOS and Windows,** with the descriptors they have.

## Appendix: the shell

Four files, as `byard fmt` writes them. `byard check`, in edition 2027 and with the
descriptors of this RFC in `controllers/`, accepts all of it except the one line of §16.

`src/main.byd`. The bar, the volume and the state they share.

```byld
type Workspace = { id: Str, name: Str, screen: Str?, active: Bool, urgent: Bool }
type OpenWindow = { id: Str, title: Str }
type TrayItem = { id: Str, title: Str, icon: Str, attention: Bool, passive: Bool, only_menu: Bool }
type AudioDevice = { id: Str, name: Str, volume: Float, muted: Bool }
type Player = { id: Str, title: Str, artist: Str }
type Battery = { level: Float }
type Connection = { name: Str, bars: Int }

// What the services say, held once for every screen's bar.
store Desk {
    workspaces: List<Workspace> = []
    window: OpenWindow? = none
    tray: List<TrayItem> = []
    output: AudioDevice? = none
    player: Player? = none
    battery: Battery? = none
    network: Connection? = none
    time: Str = ""
    popup: Str = ""
}

let INK = 0xE8E6F0
let DIM = 0x9A97A8
let SURFACE = 0xF01C1B22
let RAISED = 0x2B2930
let ACCENT = 0x8AB4F8

View Main() {
    inject Desk as desk
    inject Workspaces as workspaces
    inject OpenWindows as windows
    inject Tray as tray
    inject Audio as audio
    inject Media as media
    inject Power as power
    inject Network as network
    inject Clock as clock
    inject Commands as commands
    on mount => {
        workspaces.list() each v => desk.workspaces = v
        windows.active() each v => desk.window = v
        tray.items() each v => desk.tray = v
        audio.output() each v => desk.output = v
        media.player() each v => desk.player = v
        power.battery() each v => desk.battery = v
        network.connection() each v => desk.network = v
        clock.minute() each v => desk.time = v
        commands.on("launcher") each c => desk.popup = desk.popup == "launcher" ? "" : "launcher"
    }
    for s in screens key s.name {
        Bar(s: s)
    }
    Notifications()
    when desk.popup == "launcher" {
        Launcher()
    }
}

View Bar(s: Screen) {
    inject Desk as desk
    inject Workspaces as workspaces
    inject Media as media
    on unmount => { if desk.popup.endsWith("@{s.name}") { desk.popup = "" } }
    Panel #[screen: s, edge: top, height: 36, namespace: "bar"] as bar {
        Row #[bg: SURFACE, grow: 1, p: (0, 10), gap: 10, align: center] {
            for w in desk.workspaces.filter(w => (w.screen ?? s.name) == s.name) key w.id {
                Chip(
                    label: w.name,
                    lit: w.active,
                    hot: w.urgent,
                    press: { workspaces.activate(w.id) },
                )
            }
            Text(desk.window?.title ?? "") #[color: DIM, size: 13, max_lines: 1, grow: 1]
            when let p = desk.player {
                Chip(label: "{p.title}, {p.artist}", press: { media.toggle(p.id) })
            }
            for item in desk.tray.filter(i => !i.passive) key item.id {
                TrayIcon(item: item, at: s.name)
            }
            when let now = desk.output {
                for out in [now] key out.id { Volume(out: out, at: s.name) }
            }
            when let n = desk.network { Text("{n.name} {n.bars}/4") #[color: DIM, size: 13] }
            when let b = desk.battery { Text("{(b.level * 100).round()}%") #[color: INK, size: 13] }
            Chip(label: desk.time.formatDate("ddd D MMM, HH:mm"), press: { desk.popup = "notes" })
        }
    }
}

View Chip(label: Str, lit: Bool = false, hot: Bool = false, press: Fn() = {}) {
    Row #[
        height: 26,
        p: (0, 10),
        radius: 13,
        align: center,
        bg: lit ? ACCENT : hot ? 0xB3261E : RAISED,
        a11y_role: button,
        a11y_label: label,
        tap => press(),
    ] {
        on hover { overlay: 0x14FFFFFF }
        Text(label) #[color: lit ? 0x14141C : INK, size: 13, max_lines: 1]
    }
}

View Volume(out: AudioDevice, at: Str) {
    inject Desk as desk
    inject Audio as audio
    let me = "volume@{at}"
    Row #[wheel(e) => audio.changeVolume(out.id, -e.dy / 1000)] as button {
        Chip(
            label: out.muted ? "muted" : "{(out.volume * 100).round()}%",
            press: { desk.popup = me },
        )
    }
    when desk.popup == me {
        Overlay #[modal: false] {
            Column #[
                bg: SURFACE,
                radius: 14,
                p: 12,
                gap: 10,
                a11y_role: dialog,
                anchor_to: button,
                anchor_edge: below,
                anchor_gap: 8,
                dismiss => desk.popup = "",
            ] {
                Text(out.name) #[color: INK, size: 13]
                Slider #[
                    value: out.volume,
                    change(v) => audio.setVolume(out.id, v),
                    width: 220,
                    height: 26,
                    a11y_label: "Volume",
                ]
                Chip(
                    label: out.muted ? "Unmute" : "Mute",
                    press: { audio.setMuted(out.id, !out.muted) },
                )
            }
        }
    }
}
```

`src/tray.byd`. The tray and its menus.

```byld
enum MenuKind { item, separator, check, radio, submenu }
type MenuEntry = {
    id: Int,
    kind: MenuKind,
    label: Str,
    enabled: Bool,
    checked: Bool,
    children: List<MenuEntry>,
}

View TrayIcon(item: TrayItem, at: Str) {
    inject Desk as desk
    inject Tray as tray
    let me = "tray/{item.id}@{at}"
    let open = () => { desk.popup = me }
    ZStack #[
        width: 26,
        height: 26,
        alignment: top_end,
        a11y_role: button,
        a11y_label: item.title,
        tap => { if item.only_menu { open() } else { tray.activate(item.id) } },
        secondary => open(),
        wheel(e) => tray.scroll(item.id, e.dx, e.dy),
    ] as icon {
        Image(item.icon) #[width: 18, height: 18, m: 4]
        when item.attention { Box #[width: 6, height: 6, radius: 3, bg: ACCENT] {} }
    }
    when desk.popup == me {
        Overlay #[modal: false] {
            Column #[
                bg: SURFACE,
                radius: 14,
                p: 6,
                gap: 2,
                anchor_gap: 8,
                anchor_to: icon,
                anchor_edge: below,
                a11y_role: menu,
                dismiss => desk.popup = "",
            ] {
                TrayMenu(id: item.id)
            }
        }
    }
}

View TrayMenu(id: Str) {
    inject Desk as desk
    inject Tray as tray
    var entries: List<MenuEntry> = []
    on mount => tray.menu(id) each v => entries = v
    Entries(entries: entries, choose: (entry: Int) => {
        tray.choose(id, entry)
        desk.popup = ""
    })
}

View Entries(entries: List<MenuEntry>, choose: Fn(Int) = (_) => {}) {
    var open = -1
    for e in entries key e.id {
        when e.kind == MenuKind.separator {
            Box #[height: 1, bg: RAISED] {}
        } else {
            Row #[
                height: 28,
                p: (0, 8),
                gap: 8,
                radius: 6,
                align: center,
                opacity: e.enabled ? 1.0 : 0.5,
                a11y_role: menu_item,
                a11y_label: e.label,
                interactive: e.enabled,
                tap => {
                    if e.kind
                        == MenuKind.submenu { open = open == e.id ? -1 : e.id } else {
                            choose(e.id)
                        }
                },
            ] {
                on hover { bg: RAISED }
                Text(e.checked ? "✓" : "") #[width: 14, color: ACCENT, size: 13]
                Text(e.label) #[color: INK, size: 13, grow: 1]
                Text(e.kind == MenuKind.submenu ? "›" : "") #[color: DIM, size: 13]
            }
            when open == e.id {
                Column #[pl: 14] { Entries(entries: e.children, choose: choose) }
            }
        }
    }
}
```

`src/launcher.byd`. The launcher.

```byld
type App = { id: Str, name: Str, icon: Str }

View Launcher() {
    inject Desk as desk
    inject Apps as apps
    var query = ""
    var found: List<App> = []
    var at = 0
    let search = () => { latest apps.search(query, 8) ok v => { found = v
        at = 0 } }
    let start = (id: Str) => {
        apps.launch(id)
        desk.popup = ""
    }
    on mount => search()
    on change(query) => search()
    shortcut "Escape" => desk.popup = ""
    shortcut "ctrl+n" #[repeat: true] => at = (at + 1).min(found.len - 1)
    shortcut "ctrl+p" #[repeat: true] => at = (at - 1).max(0)
    Panel #[layer: overlay, keyboard: exclusive, width: 520, namespace: "launcher"] {
        Column #[bg: SURFACE, radius: 18, p: 14, gap: 6] {
            TextField #[
                bind: query,
                height: 40,
                autofocus: true,
                placeholder: "Search",
                submit => { if let a = found.get(at) { start(a.id) } },
            ]
            for i, a in found key a.id {
                Row #[
                    height: 40,
                    p: (0, 10),
                    gap: 10,
                    radius: 10,
                    align: center,
                    bg: i == at ? RAISED : 0x00000000,
                    a11y_role: button,
                    a11y_label: a.name,
                    tap => start(a.id),
                ] {
                    Image(a.icon) #[width: 24, height: 24]
                    Text(a.name) #[color: INK, size: 15]
                }
            }
        }
    }
}
```

`src/notifications.byd`. Pop-ups and the notification centre.

```byld
enum Urgency { low, normal, critical }
enum ServiceState { starting, ready, missing, taken, unsupported, denied }
type NoteAction = { id: Str, label: Str }
type Note = {
    id: Str, app: Str, icon: Str, image: Str?, summary: Str, body: Str,
    urgency: Urgency, actions: List<NoteAction>, at: Str, fresh: Bool,
}

View Notifications() {
    inject Desk as desk
    inject Notifications as server
    var notes: List<Note> = []
    var trouble = ""
    on mount => {
        server.list() each v => notes = v
        server.status() each s => trouble = s.state == ServiceState.taken
            ? "{s.owner ?? "Another program"} shows the notifications"
            : ""
    }
    let fresh = notes.filter(n => n.fresh)
    when desk.popup != "notes" && fresh.len > 0 {
        Panel #[
            anchor: (top, right),
            layer: overlay,
            width: 380,
            mt: 8,
            mr: 8,
            namespace: "toasts",
        ] {
            Column #[gap: 8] {
                for n in fresh.take(4) key n.id { Card(note: n) }
            }
        }
    }
    when desk.popup == "notes" {
        Panel #[
            anchor: (top, bottom, right),
            keyboard: on_demand,
            exclusive: false,
            width: 400,
            m: 8,
            namespace: "notes",
        ] {
            shortcut "Escape" => desk.popup = ""
            Column #[bg: SURFACE, radius: 18, p: 14, gap: 10, grow: 1] {
                Row #[align: center] {
                    Text("Notifications") #[color: INK, size: 17, grow: 1]
                    Chip(label: "Clear", press: { server.dismissAll() })
                    Chip(label: "Close", press: { desk.popup = "" })
                }
                Text(trouble != "" ? trouble : notes.len == 0 ? "Nothing new" : "") #[
                    color: DIM,
                    size: 13,
                ]
                ScrollView #[grow: 1] {
                    Column #[gap: 8] {
                        for app, theirs in notes.groupBy(n => n.app) {
                            Text(app) #[color: DIM, size: 13]
                            for n in theirs key n.id { Card(note: n) }
                        }
                    }
                }
            }
        }
    }
}

View Card(note: Note) {
    inject Notifications as server
    Row #[
        bg: RAISED,
        radius: 14,
        p: 12,
        gap: 12,
        border: note.urgency == Urgency.critical ? 0xF2B8B5 : RAISED,
        border_width: 1,
        a11y_role: button,
        a11y_label: note.summary,
        tap => server.invoke(note.id, "default"),
        pointer_enter => server.hold(note.id, true),
        pointer_exit => server.hold(note.id, false),
    ] {
        on enter { opacity: 0, translate: (40, 0) with anim.spring() }
        on leave { opacity: 0, translate: (40, 0) with anim.spring() }
        Image(note.image ?? note.icon) #[width: 40, height: 40, radius: 8]
        Column #[gap: 4, grow: 1] {
            Row #[gap: 8] {
                Text(note.summary) #[color: INK, size: 14, max_lines: 1, grow: 1]
                Text(note.at.slice(11, 16)) #[color: DIM, size: 12]
            }
            Text(note.body) #[color: DIM, size: 13, max_lines: 4]
            Row #[gap: 8] {
                for a in note.actions key a.id {
                    Chip(label: a.label, press: { server.invoke(note.id, a.id) })
                }
                Chip(label: "Dismiss", press: { server.dismiss(note.id) })
            }
        }
    }
}
```
