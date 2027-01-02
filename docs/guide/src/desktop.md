# Desktop services

```toml
[project]
name = "desk"
entry = "src/main.byd"
edition = "2027"

[desktop]
services = ["Clock"]
```

```byld
View Main() {
    inject Clock as clock
    var time = ""
    on mount => clock.minute() each t => time = t
    Panel #[edge: top, height: 32] {
        Row #[p: (0, 12), align: center] {
            Text("Hello from the bar")
            Spacer
            Text(time.formatDate("ddd D MMM, HH:mm"))
        }
    }
}
```

That is a bar with a clock, and there is no Rust in it. `Clock` is a *service*: a controller that comes
with Byard, in the `byard-desktop` crate, and that a project turns on by naming it. These are the available services.

| Service | Gives a view |
|---------|--------------|
| [`Apps`](#apps) | Installed applications, search and launch |
| [`Clock`](#clock) | The local time, when it turns |
| [`Files`](#files) | Files and directories, now and whenever they change |
| [`Processes`](#processes) | Programs, and what they write |
| [`Sockets`](#sockets) | The answers of a daemon that listens on a socket |
| [`Commands`](#commands) | What other programs ask of yours |
| [`Notifications`](#notifications) | What every program tells the person, on Linux |
| [`Audio`](#audio) | What plays, what records, and how loud each is |
| [`Network`](#network) | The connection, Wi-Fi networks, and radio control |
| [`Bluetooth`](#bluetooth) | The adapter radio, paired or nearby devices, and battery |
| [`Login`](#login) | Whether a password is the one of the person who is here |
| [`Mail`](#mail) | The inbox of your accounts, and what arrives |
| [`Media`](#media) | What is playing, where it is, and play, pause and skip |
| [`Power`](#power) | Batteries, power profiles, screen brightness, and lock, sleep and shut down |
| [`OpenWindows`](#windows-and-workspaces) | The windows of every program, and what to do with one |
| [`Workspaces`](#windows-and-workspaces) | The workspaces of the compositor, and going to one |

The methods of a service are called as any [controller's](data-and-io.md) are. One that says how
something *is* works the same way in all of them: it is a stream whose first value is how the thing is
now, and another comes each time it changes. A `var` holds the value, and the view reads the `var`. A
view that is behind is given the newest value and not every one in between. Nothing is polled: while
nothing changes, nothing in the program wakes.

## Running it

```sh
byard dev            # while you write it: it reloads as you save
byard run            # when it is done
```

`byard run` runs a project that has no Rust as a finished app, with no HUD and nothing for a tool to
attach to. It still follows its files. An edit that does not check is told on the standard error, and the
program that was running stays. A change to `[desktop]` needs a new start, and it says so.

Only one instance of a project runs at a time, since two of them are two bars on the screen. The second
says so and exits with status 1, and `byard run --replace` asks the first to end and takes its place.

A compositor starts it as it starts any program:

```text
exec-once = byard run ~/desk
```

Nothing starts it again if it crashes. Where systemd runs the session, a unit of yours can, such as
`~/.config/systemd/user/desk.service`:

```ini
[Unit]
PartOf=graphical-session.target
After=graphical-session.target

[Service]
ExecStart=%h/.cargo/bin/byard run %h/desk
Restart=on-failure

[Install]
WantedBy=graphical-session.target
```

A `Panel` needs a Wayland session (see [panels and screens](panels.md)). A service does not: a window
on macOS or Windows can have them too, and [the last section](#on-each-system) says what differs.

## One state for every screen

A shell with a bar on two screens should not listen twice. A `store` holds what the services say, `Main`
opens the streams once, and every bar reads the store:

```byld
store Desk { time: Str = "" }

View Main() {
    inject Desk as desk
    inject Clock as clock
    on mount => clock.minute() each t => desk.time = t
    for s in screens key s.name {
        Bar(s: s)
    }
}

View Bar(s: Screen) {
    inject Desk as desk
    Panel #[screen: s, edge: top, height: 32] {
        Text(desk.time.formatDate("HH:mm"))
    }
}
```

When two views do ask for the same thing they share one source: ten views that follow a file read it once
for each change. The source is let go 5 seconds after the last of them stops, so closing a popup and
opening it again starts nothing.

## Apps

Add `"Apps"` to `[desktop] services` to build a launcher. This gives the project permission to
start any visible application and its advertised actions. Give that permission only to packages
you trust. The [launcher example](https://github.com/Briany4717/byard/tree/main/crates/byard-cli/examples/launcher)
shows the installed applications, filters them as you type and opens one on a tap.

```sh
byard run crates/byard-cli/examples/launcher
byard test crates/byard-cli/examples/launcher
```

`apps.list()` gives the whole list by name, then a new list after an install, edit or removal.
Keep rows by `app.id`, including the `.desktop` suffix. A file in the user's applications
directory overrides the same id in any system directory, even when it hides that application.
Byard reads `$XDG_DATA_HOME/applications` first and then `applications` under each entry of
`XDG_DATA_DIRS`. It uses the message locale for labels and `XDG_CURRENT_DESKTOP` for visibility.

Use `apps.search(query, 12)` on each edit. The first matches start with the query, then come
word prefixes, letters in order, and generic names and keywords. Ties favour applications this
shell has used recently and often. Its history lives in
`$XDG_DATA_HOME/byard/<project>/launches.json`, with a half-life of 30 days. Use
`apps.find(app_id)` to look up a window by id or startup class. The sender chooses that id.
A matching name and icon do not prove who sent a message claiming to be from your bank.

`apps.launch(app.id)` starts the app. Pass an action id as the second argument to start an
action. A missing row or action gives `gone`. The service uses D-Bus activation where available
and otherwise expands the installed entry's arguments. Terminal applications need
`xdg-terminal-exec`. In a systemd session the launcher uses `systemd-run --user --scope`.
A successful launch says the request was accepted. An application can still fail to open.
The Wayland host passes a recent input token when the compositor supplies one.

### Icons and pictures

Pass the source on the record directly to `Image`. You can also write
`Image("icon:network-wireless-symbolic") #[width: 24, height: 24, color: t.ink100]`.
The size is in logical pixels. On a double-density screen this requests 48 pixels.
The color tints the opaque parts of a symbolic icon. Byard looks up PNG and SVG files in
the selected theme, its parents and `hicolor`, then loose icons. Set `BYARD_ICON_THEME`
to override the KDE or GTK settings files.

The first request indexes the theme directories. Later requests, including misses, need no
directory scan. While Apps is active, changes in watched application and icon directories or
to the theme index or KDE and GTK settings files invalidate the cache. This includes newly
created settings files. For a change made while Apps was closed, restart the shell or call
`byard_desktop::clear_icons()` from Rust before the next frame. Size, scale and tint each
have their own texture. Idle textures share the normal image cache budget.

For pixels received from another program, keep a `byard_desktop::Picture` with the record
and give the view its `source()`. `Picture::new` takes width, height, row stride in bytes,
channel order and the bytes. It accepts RGB, RGBA and ARGB, up to 1,024 pixels per side and
16 MiB of live picture data across all records. A bad header or a full store gives `None`.
The last record releases the name. An image already being uploaded keeps its bytes until
the upload finishes.

## Clock

`second()`, `minute()`, `hour()` and `day()` give the local time as `now()` does, cut to the unit, now
and each time it turns. `minute()` at 9:41:26 gives `2026-12-22T09:41:00`.

It waits for the turn itself. `every 60s` counts from when it began, so its label is up to a minute late,
and shows an old time after the computer slept.

## Files

```byld
type Config = { height: Int?, accent: Str? }

View Main() {
    inject Files as files
    var config: Config? = none
    var problem: Str? = none
    on mount => files.json("~/.config/desk/bar.json") each file => {
        config = file.value as Config?
        problem = file.problem
    }
    let height = config?.height ?? 32
    let accent = config?.accent ?? "blue"
    Panel #[edge: top, height: height] {
        Text(problem ?? "accent {accent}")
    }
}
```

```toml
[desktop]
services = ["Files"]

[desktop.files]
read = ["~/.config/desk/**"]
write = ["~/.config/desk/state.json"]
```

| Method | Gives |
|--------|-------|
| `text(path)` | The file's text, or `none` while there is no such file |
| `json(path)` | `{ value, problem }`: the last value that could be read, and what is wrong with the file now, or `none` |
| `dir(path)` | A list of `{ id, name, dir, size, modified }` by name, or `none` while there is no such directory |
| `write(path, text)` | Nothing. The file is replaced whole or not at all, and the directories on the way to it are made |

Saving `bar.json` changes the bar. One saved with a comma missing leaves the last good value where it is
and says what is wrong, so a view that shows `problem` has all the error handling a configuration needs.
It does not matter whether an editor saves over the file or renames another onto it, nor whether the file
is there when the program starts.

A path starts from the project's directory unless it is absolute or starts with `~` or a variable, as in
`$XDG_RUNTIME_DIR/state`. A file larger than 16 MiB, or that is not UTF-8, has no value, and a directory
gives its first 10,000 entries.

## Processes

```byld
View Main() {
    inject Processes as processes
    var updates = 0
    var problem = ""
    every 60min => {
        processes.run(["checkupdates"])
            ok r => { updates = r.code == 0 ? r.stdout.split("\n").len - 1 : 0 }
            err e => problem = e.message
    }
    Text(problem != "" ? problem : "{updates} updates")
}
```

```toml
[desktop]
services = ["Processes"]

[desktop.processes]
allow = ["checkupdates", "/usr/bin/grim"]
```

| Method | Gives |
|--------|-------|
| `run(command)` | `{ code, stdout, stderr, truncated }`, when the program ends |
| `lines(command)` | Each line it writes, all of them, in order |
| `lastLine(command)` | The newest line, for a program that writes its state over and over |
| `launch(command)` | Nothing. The program is on its own, and lives on without yours |

A command is a list of words and never a text that a shell splits, so nothing that comes from a file name
or a message can become a command, and there is nothing to quote. Each method takes a second argument,
which may be left out: a record with any of `cwd`, `env` (a map) and `stdin` (a text).

```byld
View Main() {
    inject Processes as processes
    var words = ""
    on mount => processes.run(["wc", "-w"], { stdin: "one two three" }) ok r => words = r.stdout
    Text(words)
}
```

A program that a view started ends with it. When the view goes, or `latest` replaces the call, the
program and all it started are asked to end, and 2 seconds later they are made to. The same happens when
your own program is killed. `launch` is for the one that is meant to stay, an editor or a terminal. A
shell that systemd runs as a service cannot use it yet, and gets `unsupported`: systemd would end the
program with the shell.

`run` keeps the first 16 MiB a program writes and says `truncated` when there was more. `lines` leaves
nothing out: when a view is behind, the program waits at its pipe. When a program that is read by lines
ends with a code other than 0, the stream ends with `exited`, which has the `code` and the end of what it
wrote on `stderr`.

## Terminal

`TerminalView` is an element and not a service: it runs a program in a terminal and draws its
screen, so `vim`, `htop` or your shell run inside the view.

```byld
View Main() {
    var open = true
    var name = "Terminal"
    when open {
        Column #[width: 640, height: 400, bg: 0xFF15181E, p: 10] {
            Text(name) #[color: 0xFFFFFFFF]
            TerminalView #[grow: 1, size: 13, autofocus: true, title(t) => name = t, exited(code) => open = false] as term
            Button("Paste") => term.paste()
        }
    }
}
```

```toml
[desktop]
services = ["Processes"]

[desktop.processes]
allow = ["fish", "vim", "htop"]
```

With no `command` it runs your shell, the one `SHELL` names, and `command: ["vim", path]`
runs something else. Either has to be in the `allow` list of [Processes](#processes): a
terminal with a shell in it is every program there is. What is not allowed, or not installed,
says so on the screen and ends with the code a shell gives it, 126 or 127.

| Property | What it is |
|---|---|
| `command` | The program and its words. Another one ends what runs and starts it |
| `cwd` | The directory it starts in. Without it, your own |
| `size`, `font` | The height of the letters and their family, which should be one whose letters are all as wide. Without it, the one the system writes code in |
| `scrollback` | How many lines that went by can be gone back to, 1000 by default. They take memory once there are some: about 2 MB for a thousand of 80 letters |
| `color`, `background`, `cursor`, `selection` | The colours of text, of what is behind it, of the cursor and over what is selected. With no `background` what is behind the element shows |
| `black` to `white`, `bright_black` to `bright_white` | The sixteen colours programs call by name: `red`, `green`, `yellow`, `blue`, `magenta`, `cyan` and so on |
| `focusable` | `false` for one that only shows |

`title(t)` is told the title a program gives its window, `bell` that it rang, and `exited(code)`
that it ended. Its screen stays until the element goes or `term.restart()` runs it again.
`term.send(text)` types a text, `term.copy()` copies what is selected and says whether there
was any, and `term.paste()` types what was copied.

Every key is the program's while it has the keyboard, but `Ctrl+Shift+C` and `Ctrl+Shift+V`
(`Cmd+C` and `Cmd+V` on a Mac), which copy and paste, `Shift` with `PageUp`, `PageDown`,
`Home` or `End`, which go through what went by, and those with the `Super` key. The pointer
selects, by words with two presses and by lines with three, and is the program's when it
follows it, as `htop` does: with `Shift` it selects there too.

The program ends with the element, as it does when you close the window of a terminal. To keep
it while a panel is closed, keep the element and hide it. Each terminal waits for its program
without a thread of its own and draws only when it writes.

It is the terminal programs know as `xterm-256color`, with 24-bit colours. Letters in italics
are drawn upright, there are no pictures, and the cursor does not blink. On Windows it is not
there yet, and says so.

## Video

`Video` is an element too. It plays a film, or shows a camera as it happens.

```byld
View Main() {
    var going = true
    var at = 0.0
    var long = 0.0
    var problem = ""
    Column #[width: 640, gap: 8] {
        Video #[height: 360, src: "~/Videos/trip.mkv", playing: going, time(t) => at = t, duration(d) => long = d, ended => going = false, failed(why) => problem = why] as film
        Slider #[value: at, min: 0.0, max: long, change(v) => film.seek(v)]
        Row #[gap: 8] {
            Button("Play or stop") => going = !going
            Button("Save the picture") => film.save("~/Pictures/trip.png")
        }
        Text(problem)
    }
}
```

```toml
[desktop]
services = ["Files"]

[desktop.files]
read = ["~/Videos/**", "/dev/video*"]
write = ["~/Pictures/**"]
```

`src` is a file, a camera (`/dev/video0`) or an address that begins with `http://` or
`https://`. Files and cameras are the ones `[desktop.files] read` allows, and `save(path)`
writes where `write` does, as a PNG or a JPEG by its name.

| Property | What it is |
|---|---|
| `src` | What it plays. With nothing there is no player, and no decoder in memory |
| `playing`, `looping`, `speed` | Whether it goes, whether it begins again at its end, and how fast |
| `volume`, `muted` | How loud, from `0` to `1`, and whether it is heard at all |
| `fit` | `"contain"`, which is the whole picture, `"cover"`, which fills the box, or `"fill"`, which changes its shape |

`time(t)` is told where it is four times a second, `duration(d)` how long it is, `ended` that
it got to its end, where its last picture stays, and `failed(why)` what went wrong, in words.
`film.seek(seconds)` goes somewhere else, and back to the beginning after the end.

What plays it is the library of [mpv](https://mpv.io), `libmpv.so.2`, which comes with the
player. It is opened the first time there is something to play. On a system without it
`failed` says so. None of what you set up for mpv itself is read.

The graphics card decodes what it can. Each picture is then drawn no larger than its box, on
one thread of the pool, and not at all while nobody sees it. A panel of 640 by 360 costs a
few hundredths of a processor. A film over a whole 4K screen is better in a player with a
window of its own, which does not take its pictures back from the card.

## An app in a panel

`AppView` shows another Byard app where the element is. The app runs in a process of its own,
so one that fails or hangs leaves the rest as it is.

```byld
View Main() {
    var open = true
    var name = "Notes"
    when open {
        Column #[width: 420, height: 560, bg: 0xFF15181E, p: 10, gap: 8] {
            Text(name) #[color: 0xFFFFFFFF]
            AppView #[grow: 1, src: "apps/notes", autofocus: true, title(t) => name = t, ended(code) => open = false] as notes
            Button("Start it again") => notes.restart()
        }
    }
}
```

```toml
[desktop]
services = ["Processes"]
```

`src` is the folder of a project, from the one of yours. One inside your project needs no
more. One from elsewhere has to be in the `allow` list of [Processes](#processes), and so has
an app that was built: `src` is its program then, and it needs the feature `inside` of
`byard`.

The app is written as any other and runs by itself too, with `byard run apps/notes`. Here its
first window is as large as the element, whatever size it asks for, and the others are not
shown. It looks dark when yours does.

`title(t)` is told the title of its window, and `ended(code)` that it closed it, with 0, or
ended some other way. What it drew last stays until the element goes. `failed(why)` says why
it cannot be shown. Another `src` ends the app and starts that one, and `restart()` the same
one, which is also the way out of one that hangs.

It has the keyboard while the element does, except for the keys with `Super`, and copies and
pastes as if it were yours. `focusable: false` keeps the keyboard from it.

It costs much less than a window of its own, because your program draws for it: an app in a
panel has no graphics card to talk to. It ends with the element. To keep it while a panel is
closed, keep the element and hide it.

A web view, a view with a shader of its own and a menu that leaves the window are not shown
in a panel yet, and a screen reader is told only the title. It works on Linux and macOS.

## Sockets

```byld
View Main() {
    inject Sockets as sockets
    var song = ""
    on mount => sockets.lines("$XDG_RUNTIME_DIR/player.sock", "subscribe\n")
        each line => song = line
        err e => song = e.message
    Text(song)
}
```

```toml
[desktop]
services = ["Sockets"]

[desktop.sockets]
allow = ["$XDG_RUNTIME_DIR/player.sock"]
```

`ask(path, text)` sends a text and gives all of the answer. `lines(path, hello)` gives each line a daemon
sends after `hello`, which may be left out. A daemon that is not running is `unavailable`. `ask` has 2
seconds, and its connection is closed as soon as the answer is there.

## Commands

```byld
View Main() {
    inject Commands as commands
    var level = 50
    on mount => commands.on("volume") each c => {
        level = (level + (c.args[0].toInt() ?? 0)).max(0).min(100)
        commands.reply(c.id, "{level}")
    }
    Text("volume {level}")
}
```

```sh
byard call desk volume 5      # prints: 55
byard call desk               # lists the commands: volume
```

```text
bind = , XF86AudioRaiseVolume, exec, byard call desk volume 5
```

`byard call` names the project, waits up to 2 seconds for the `reply`, and prints it. A command that is
not replied to is over when the block that took it ends, and prints nothing. The exit status is 1 when
there is no such command, 2 when the program is not running and 3 when it took too long. Only programs of
your own user can call, which the system is asked about and the caller is not.

## Notifications

```byld
type Note = { id: Str, app: Str, icon: Str, image: Str?, summary: Str, body: Str, fresh: Bool }

View Main() {
    inject Notifications as server
    var notes: List<Note> = []
    on mount => server.list() each all => notes = all
    let fresh = notes.filter(n => n.fresh)
    when fresh.len > 0 {
        Panel #[anchor: (top, right), layer: overlay, width: 360, namespace: "toasts"] {
            Column #[gap: 8] {
                for n in fresh.take(4) key n.id { Card(note: n) }
            }
        }
    }
}

View Card(note: Note) {
    inject Notifications as server
    on unmount => server.hold(note.id, false)
    Row #[
        p: 12,
        gap: 12,
        a11y_role: button,
        a11y_label: note.summary,
        tap => server.invoke(note.id, "default"),
        pointer_enter => server.hold(note.id, true),
        pointer_exit => server.hold(note.id, false),
    ] {
        Image(note.image ?? note.icon) #[width: 40, height: 40]
        Column {
            Text(note.summary)
            Text(note.body) #[max_lines: 4]
        }
    }
}
```

```toml
[desktop]
services = ["Notifications"]
```

`Notifications` makes your shell the program that *receives* them, as `dunst` and `mako` are. Sending one
is [`System.notify`](data-and-io.md#system), which has nothing to do with this: a shell can use both, and then
what it sends arrives in its own list. The
[`notifications` example](https://github.com/Briany4717/byard/tree/main/crates/byard-cli/examples/notifications)
has the pop-ups, a centre and an answer to a message.

`list()` has every notification that has not been put away, the newest first. They come only while
somebody reads it, so open it in `Main` and keep it: a centre that opens it by itself gets none of what
was said before.

| Field | |
|-------|-|
| `id` | Its number, for `key` and for the calls. One that replaces another keeps the number and the place |
| `app`, `app_id` | What its sender calls itself, and its desktop file without `.desktop` if it says one |
| `icon`, `image` | The program's icon and the message's own picture, for `Image`. `icon` is `""` when there is none, and `image` is `none` |
| `summary`, `body` | One line, and several, as plain text |
| `urgency` | `low`, `normal` or `critical` |
| `category` | What kind it is, as `email.arrived` |
| `actions` | Its buttons, each with an `id`, a `label` and maybe an `icon` |
| `at` | When it came, as `now()` writes it |
| `fresh` | Whether it is new enough to pop up |
| `progress` | From 0 to 1, for a download or the volume |
| `reply` | What a field for an answer says while it is empty, when it takes one |

The service counts the time, so a view has no timer. One stops being `fresh` after the time its sender
asked for, or `timeout` when it left that to you, and then it stays in the list. Its sender still has it
open, so its buttons work an hour later. Two are different: a `critical` one is fresh until it is put
away, and one its sender calls transient goes when its time ends. `hold(id, true)` stops the count while
the pointer is on it. Let go of it `on unmount` too, since a card that goes does not hear the pointer
leave.

| Call | |
|------|-|
| `dismiss(id)`, `dismissAll()` | Puts one away, or all |
| `invoke(id, action)` | Runs one of its actions. `"default"` is a click on the card, and does nothing when there is none |
| `reply(id, text)` | Answers a message where it is |
| `hold(id, on)` | Keeps one fresh |

An action goes back to the program that sent the notification, and nothing runs in yours. On Wayland the
program is given the token of the press, so its window comes to the front. After it the notification is
put away, unless its sender asks for it to stay. `gone` means that the notification or its program is no
longer there.

### When another program shows them

Only one program of a session can. If another has them already, `status()` says `taken` with its name in
`owner`, and your shell waits in line: when the other ends, the notifications come to yours and it says
`ready`. `missing` is a session with no bus, and it is waited for too.

```toml
[desktop.notifications]
timeout = "5s"
keep = 100
replace = false
```

These are what it does when you do not write them. `keep` is from 1 to 100, the newest, and at most 20 of
one program. With `replace = true` it takes the place of the other program instead of waiting, if that one
allows it.

They are not kept when the shell ends. The programs that sent them are told that they are closed.

### What they say is not proof

Any program of the session can send one, a web page in your browser too, and call itself what it likes.
`app` and `app_id` are its words. A shell that writes "your bank says" over a body because `app` is the
name of your bank says more than it knows. Show the name as a name.

The text is made safe to show and that is all: markup goes, with a link's words kept, and so do control
characters and those that reverse the order of the letters after them. A summary has at most 512
characters and a body 4,096, there are at most 16 buttons, and a picture has at most 1,024 pixels a side.
A picture named by a path is opened only when it is a file with a PNG, a JPEG or an SVG in it.

A [package](packages.md) gets this service only when its own line names it, whatever the project has, since
with it a package reads all a person is told:

```toml
[dependencies]
toasts = { path = "../toasts", services = ["Notifications"] }
```

## Audio

```byld,edition2027
type AudioDevice = { id: Str, name: Str, volume: Float, muted: Bool }

View Main() {
    inject Audio as audio
    var output: AudioDevice? = none
    on mount => audio.output() each now => output = now
    when let now = output {
        for out in [now] key out.id { Volume(out: out) }
    }
}

View Volume(out: AudioDevice) {
    inject Audio as audio
    Row #[gap: 8, align: center, wheel(e) => audio.changeVolume(out.id, -e.dy / 1000)] {
        Button(out.muted ? "Unmute" : "Mute") => audio.setMuted(out.id, !out.muted)
        Slider #[
            value: out.volume,
            change(v) => audio.setVolume(out.id, v),
            width: 200,
            height: 24,
            a11y_label: "Volume of {out.name}",
        ]
        Text("{(out.volume * 100).round()}%")
    }
}
```

```toml
[desktop]
services = ["Audio"]
```

| Method | Gives |
|--------|-------|
| `output()`, `input()` | The device programs play to, and the one they record from, or `none` |
| `outputs()`, `inputs()` | Every one there is |
| `playing()`, `recording()` | The programs that play, and those that record |
| `status()` | `{ state, message, owner }`: whether the sound can be reached, and if not, why |
| `setVolume(id, volume)` | Nothing. 1.0 is the loudest without distortion, and 1.5 the most there is |
| `changeVolume(id, by)` | Nothing. A step up or down from wherever it is, for a key or a wheel |
| `setMuted(id, muted)` | Nothing |
| `setDefault(id)` | Nothing. The device becomes the one programs use |
| `route(stream, device)` | Nothing. What a program plays or records goes to another device |

A device is `{ id, name, kind, volume, muted, default }`, and `kind` is `speakers`, `headphones`,
`headset`, `microphone`, `camera`, `screen`, `line`, `digital`, `phone`, `car`, `network` or `virtual`. A
program that plays or records is `{ id, app, title, icon, volume, muted, paused, device }`, where `device`
is the `id` of the one it uses. Their volumes and mutes are set by their `id` too.

A volume belongs to the system, where a key or another program changes it as well, so the slider is given
a value and says what the finger asks for. Call `setVolume` as often as it moves. What was asked is shown
at once, the server gets the newest as fast as it takes them, and nothing older is shown after it. When
the server refuses, the call ends with `refused` and the volume goes back to what it is.

`key out.id` makes the slider that of one device. When headphones are pulled out while a finger holds it,
the slider goes with them, and the one that comes for the speakers waits to be pressed. Without the key it
would be the same slider, and the finger would go on to set the speakers. A device that is plugged in
again has the `id` it had, so a project can keep one as the person's choice.

The sound is that of PipeWire, which has to run `pipewire-pulse` as desktops do, or of PulseAudio. While
it is not running `status()` says `missing`, the lists are empty and the calls end with `unavailable`, and
all of it comes back with the server. One on another computer, as `PULSE_SERVER` can name, is
`unsupported`.

## Network

```byld
type Connection = { kind: Str, name: Str, bars: Int, vpn: Bool }
type WifiNetwork = { id: Str, name: Str, bars: Int, secure: Bool, known: Bool, active: Bool }

View Main() {
    inject Network as network
    var current: Connection? = none
    var networks: List<WifiNetwork> = []
    on mount => {
        network.connection() each c => current = c
        network.wifi() each list => networks = list
    }
    Column {
        Text(current?.name ?? "Offline")
        for n in networks key n.id {
            Button(n.name) => network.join(n.id)
        }
    }
}
```

```toml
[desktop]
services = ["Network"]
```

| Method | Gives |
|--------|-------|
| `status()` | `ServiceStatus` stream (`starting`, `ready`, `missing`, `unsupported`, `denied`) |
| `connection()` | `Connection?` (`{ kind, name, bars, reach, vpn }`), or `none` when offline |
| `wifi()` | `List<WifiNetwork>` (`{ id, name, bars, secure, known, active }`); asks NetworkManager to scan when opened and every 30 s while open, stopping as soon as the last reader closes |
| `join(id, password?)` | Nothing. Joins a network (25 s deadline; enterprise Wi-Fi is `unsupported`). `password` is marked `secret`, so the inspector and scene call log leave it out and errors never repeat it |
| `leave(id)` | Nothing. Disconnects an active connection |
| `radio()` | `Bool?`, or `none` without a Wi-Fi device |
| `setRadio(on)` | Nothing. Turns the Wi-Fi radio on or off |

`Network` speaks to NetworkManager on the system bus. When it is missing or stops, `status()` says
`missing` and the streams give `none` or an empty list until it returns.

## Bluetooth

```byld
type BluetoothDevice = { id: Str, name: Str, icon: Str, connected: Bool, paired: Bool, level: Float? }

View Main() {
    inject Bluetooth as bluetooth
    var devices: List<BluetoothDevice> = []
    on mount => bluetooth.devices() each d => devices = d
    Column {
        for d in devices key d.id {
            Button(d.name) => bluetooth.connect(d.id)
        }
    }
}
```

```toml
[desktop]
services = ["Bluetooth"]
```

| Method | Gives |
|--------|-------|
| `status()` | `ServiceStatus` stream (`starting`, `ready`, `missing`, `unsupported`, `denied`) |
| `radio()` | `Bool?`, or `none` without an adapter |
| `setRadio(on)` | Nothing. Turns the Bluetooth radio on or off |
| `devices()` | `List<BluetoothDevice>` (`{ id, name, icon, connected, paired, level }`), ordered connected, then paired, then by name; `level` is `0.0..=1.0` when BlueZ reports `Battery1` |
| `connect(id)` | Nothing. Connects a paired device (25 s deadline; pairing stays out, so an unpaired device is `refused`) |
| `disconnect(id)` | Nothing. Disconnects a device |

`Bluetooth` speaks to BlueZ on the system bus, and resets cleanly when BlueZ stops and returns.

## Login

```byld
View Main() {
    inject Login as login
    var locked = false
    var word = ""
    var wrong = ""
    Panel #[edge: top] {
        Button("Lock") => locked = true
    }
    when locked {
        for s in screens key s.name {
            Panel #[screen: s, layer: lock, close => locked = false] {
                Column #[grow: 1, align: center, justify: center, gap: 12, bg: 0xFF101218] {
                    TextField #[bind: word, secret: true, autofocus: true, color: 0xFFFFFFFF, submit(text) => {
                        login.check(text)
                            ok _ => { locked = false }
                            err e => { wrong = e.message }
                        word = ""
                    }]
                    Text(wrong) #[color: 0xFFFFB4AB]
                }
            }
        }
    }
}
```

```toml
[desktop]
services = ["Login"]
```

| Method | Gives |
|--------|-------|
| `check(password)` | Nothing, when it is the password of the person whose session this is. `denied` when it is wrong, with the system's words if it has any, as when there were too many tries; `refused` or `unavailable` when it could not be checked |

`Login` asks PAM, with the rules in `/etc/pam.d/byard` if that file is there and otherwise with the ones
of `login`, which every system has. Write the first to ask for something else, such as a fingerprint. The
answer to a wrong password comes late, a couple of seconds on most systems: it is PAM that waits, so that
nobody tries many. The panel that locks the session is in [panels](panels.md#locking-the-session).

## Mail

```byld
type MailItem = { id: Str, from: Str, subject: Str, unread: Bool }

View Main() {
    inject Mail as mail
    var letters: List<MailItem> = []
    var words = ""
    var notice = ""
    on mount => mail.inbox() each now => letters = now
    on mount => mail.arrivals() each m => notice = "{m.from}: {m.subject}"
    Column #[gap: 6] {
        Text(notice)
        for m in letters key m.id {
            Row #[gap: 8] {
                Text(m.from) #[width: 120, color: if m.unread { 0xFFFFFF } else { 0x8A93A3 }]
                Button(m.subject) => mail.read(m.id)
                    ok letter => { words = letter.text mail.markRead(m.id, true) }
                    err e => { words = e.message }
            }
        }
        Text(words) #[selectable: true]
    }
}
```

```toml
[desktop]
services = ["Mail"]
```

The accounts are yours and not the project's. They are in `~/.config/byard/mail.toml`, where every
Byard program that has `Mail` finds them:

```toml
[[account]]
name = "Home"
address = "ana@example.com"
server = "imap.example.com"
password = ["pass", "mail/home"]

[[account]]
name = "Work"
address = "ana@work.example"
server = "imap.work.example"
password = ["secret-tool", "lookup", "mail", "work"]
```

`password` is a program that writes it, so it is never in the file. `user` is who you are to the
server when it is not the address, and `port` another than 993. With `oauth = true` what the program
writes is a token. Gmail and others that ask for two steps want either a token or a password made for
one app. `tls = false` is only for a server on your computer.

| Method | Gives |
|--------|-------|
| `status()` | `ServiceStatus` stream: `missing` while there is no file of accounts, `denied` and why when it cannot be read |
| `accounts()` | `List<MailAccount>` (`{ name, address, unread, status }`), with the `status` of each server |
| `inbox()` | `List<MailItem>` (`{ id, account, from, address, subject, date, unread, starred, files }`): the newest hundred of each account, the newest first. `files` says that it seems to have some |
| `arrivals()` | Each letter that arrives from then on, in the same shape |
| `read(id)` | `{ id, from, address, to, cc, subject, date, text, files }`. Of a letter that is a page, the text |
| `markRead(id, on)`, `star(id, on)` | Nothing. The list says what came of it |
| `archive(id)`, `trash(id)` | Nothing. The letter goes to the folder the server has for it |
| `save(id, file)` | The path. Saves a file of the letter, by its `id` in `files`, with what you download |
| `retry()` | Nothing. Tries the servers that are not there, now |

The server tells of each letter as it arrives, and nothing is asked again and again. A letter is read
without its pictures and nothing in it is fetched, so who sent it is not told. The name in `from` is the
one its sender wrote, and anyone can write any: show `address` beside it where it matters.

`Mail` does not write letters, and knows only the inbox.

## Media

```byld
type Track = { id: Str, title: Str, artist: Str }

View Main() {
    inject Media as media
    var track: Track? = none
    var pos = 0s
    on mount => media.player() each p => {
        if let p = p {
            track = { id: p.id, title: p.title, artist: p.artist }
            media.position(p.id) each t => pos = t
        } else {
            track = none
            pos = 0s
        }
    }
    when let p = track {
        Row #[gap: 12, align: center] {
            Button("Play / Pause") => media.toggle(p.id)
            Text("{p.title} — {p.artist} ({pos})")
        }
    }
}
```

```toml
[desktop]
services = ["Media"]

[desktop.media]
remote_art = true
```

| Method | Gives |
|--------|-------|
| `status()` | `{ state, message, owner }`: whether the session bus is ready, or why not |
| `player()` | The active player (`{ id, name, icon, playback, title, artist, album, art, length, volume, can_seek, can_next, can_previous }`), or `none` while none is running |
| `players()` | All running MPRIS players, in the same shape |
| `position(id)` | Where player `id` is in the track, updated on whole seconds while it plays |
| `toggle(id)` | Nothing. Plays or pauses player `id` |
| `next(id)` | Nothing. Moves to the next track |
| `previous(id)` | Nothing. Moves to the previous track |
| `seek(id, to)` | Nothing. Jumps to `to` in the track |
| `raise(id)` | Nothing. Asks the player to bring its window forward |

`Media` follows MPRIS players on the session bus and ignores `playerctld`, which mirrors another player.
`player()` picks the player that started playing most recently, or the one that played most recently, or
the first one seen.

`position(id)` tracks playback locally from monotonic time with no polling, waking only on whole seconds
while the player is playing. It asks the player again on a seek, pause, track change, rate change, or wake
from suspend.

`art` follows the picture rules: `file://` URLs are accepted only for regular files, and remote cover art
is off by default because fetching it tells a server what is being listened to. With `[desktop.media]
remote_art = true`, only `https://` URLs are fetched, up to 1 MiB, never to local network addresses, and
cached in a private directory.

## Windows and workspaces

```byld
type Workspace = { id: Str, name: Str, active: Bool, urgent: Bool, hidden: Bool, windows: Int? }
type OpenWindow = { id: Str, title: Str }

View Main() {
    inject Workspaces as spaces
    inject OpenWindows as windows
    var all: List<Workspace> = []
    var active: OpenWindow? = none
    on mount => spaces.list() each now => all = now
    on mount => windows.active() each now => active = now
    Row #[gap: 6, align: center] {
        for s in all.filter(s => !s.hidden) key s.id {
            Button(s.name) => spaces.activate(s.id)
        }
        when let w = active {
            Text(w.title) #[max_lines: 1]
            Button("Close") => windows.close(w.id)
        }
    }
}
```

```toml
[desktop]
services = ["OpenWindows", "Workspaces"]
```

| Method of `OpenWindows` | Gives |
|--------|-------|
| `status()` | `{ state, message, owner }`: `unsupported` on a compositor that does not tell |
| `list()` | Every window (`{ id, app_id, title, screens, workspace, active, minimized, maximized, fullscreen, urgent }`), in the order they were opened |
| `active()` | The window that has the keyboard, or `none` |
| `activate(id)` | Nothing. Brings a window forward |
| `close(id)` | Nothing. Asks a window to close |
| `minimize(id, on)` | Nothing. Minimises a window, or brings it back |
| `maximize(id, on)` | Nothing. Maximises a window, or restores it |
| `fullscreen(id, on)` | Nothing. Makes a window full screen, or stops |

| Method of `Workspaces` | Gives |
|--------|-------|
| `status()` | As above |
| `list()` | Every workspace (`{ id, name, screen, active, focused, urgent, hidden, windows }`), in the compositor's order |
| `activate(id)` | Nothing. Goes to one |
| `send(window, id)` | Nothing. Moves a window to one and stays where you are |

`id` is for `key` and for the calls: it is another one the next time the compositor starts. What to keep
in a person's settings is `app_id`, which [`Apps`](#apps) knows a program by, or `name`.

Both read the protocols a compositor has for this, `wlr-foreign-toplevel-management` and
`ext-workspace`. What no protocol says is optional, and `none` where nothing tells it: the `workspace` of
a window, and whether a workspace is `focused` and how many `windows` it has. On Hyprland its own sockets
say these too, with which windows are `urgent`, and only there `send` works. There the `id` of a workspace
is its number, and going to one that is not made yet makes it, for a bar that always shows ten.

A workspace is `active` when its screen shows it, and `focused` when that is the screen in use. One that
is `hidden` is not for a list: a scratchpad, or a special workspace of Hyprland.

## Power

```byld
type Light = { id: Str, level: Float }

View Main() {
    inject Power as power
    var level: Float? = none
    var profile = ""
    var light: Light? = none
    on mount => {
        power.battery() each b => level = b?.level
        power.profiles() each p => profile = p?.active ?? ""
        power.backlights() each bs => {
            if bs.len > 0 {
                light = { id: bs[0].id, level: bs[0].level }
            } else {
                light = none
            }
        }
    }
    Row #[gap: 12, align: center] {
        when let l = level {
            Text("{l * 100.0:.0}%")
        }
        when profile != "" {
            Text(profile)
        }
        when let b = light {
            Button("Dim") => power.setBacklight(b.id, b.level > 0.1 ? b.level - 0.1 : 0.0)
        }
    }
}
```

| Method | Gives |
|--------|-------|
| `status()` | `{ state, message, owner }`: whether the system bus is ready, or why not |
| `battery()` | The computer's battery (`{ id, name, kind, level, charge, left }`), or `none` |
| `devices()` | Peripheral batteries such as mice and headsets, in the same shape |
| `profiles()` | `{ active, all, held_back }` from `power-profiles-daemon`, or `none` |
| `setProfile(name)` | Nothing. Switches the active power profile |
| `backlights()` | Display backlights as `{ id, screen, level }`, with `level` from `0.0` to `1.0` |
| `setBacklight(id, level)` | Nothing. Sets a backlight's brightness (`0.0` to `1.0`) |
| `lock()` | Nothing. Sends the session lock signal |
| `logOut()` | Nothing. Ends the current user session |
| `suspend()` | Nothing. Suspends the computer |
| `hibernate()` | Nothing. Hibernates the computer |
| `restart()` | Nothing. Restarts the computer |
| `powerOff()` | Nothing. Powers off the computer |

Batteries come from UPower on the system bus: `battery()` is UPower's display device, which combines
multiple system batteries when present, and `devices()` lists the rest while excluding AC adapters and the
display device itself. Profiles come from `power-profiles-daemon` on `org.freedesktop.UPower.PowerProfiles`
or the older `net.hadess.PowerProfiles`.

Backlights are read from `/sys/class/backlight` without polling and written through logind's
`SetBrightness`. Session and machine actions (`lock`, `logOut`, `suspend`, `hibernate`, `restart`,
`powerOff`) go through logind. `lock()` sends the signal that lock screens listen to and cannot know
whether one is running.

## What a program may reach

`services` is the list a view can `inject` from. Any other service is an error of the check, which gives
the line that would add it:

```text
error[ServiceNotDeclared]: … under `[desktop]` in byard.toml, write `services = ["Clock", "Files"]`
```

What a program reads, writes and runs has a table of its own. A list that is not there allows nothing, and
a call outside it ends with `denied` before anything is started or opened, saying what to add.

| Table | Holds |
|-------|-------|
| `[desktop.files] read`, `write` | Paths. `*` is any text in a name, `?` one character, `**` any number of directories |
| `[desktop.sockets] allow` | Paths, written the same way |
| `[desktop.processes] allow` | Programs, by name (looked for in `PATH`) or by path |

`["*"]` in any of them allows everything. A path is compared after its links are resolved, so a link
inside an allowed directory that leads out of it is not allowed, and one put there between the check and
the opening is not followed.

These tables are what your project says about itself, for a reader of its `byard.toml` and for you when a
view does more than you meant. They are not a sandbox: a program you allow can do what programs do.

A [package](packages.md) has no services unless the line that brings it in gives it some, and never more
than the project has:

```toml
[desktop]
services = ["Clock", "Processes"]

[dependencies]
bar_kit = { path = "../bar_kit", services = ["Clock"] }
```

## When a call fails

Besides [the kinds any call can end with](data-and-io.md), a service has these:

| `e.kind` | Means | Has also |
|----------|-------|----------|
| `unavailable` | What is behind it is not running | `service` |
| `unsupported` | This system has no such thing | `what` |
| `denied` | `byard.toml` does not allow it, or the system refused | `what` |
| `gone` | What it was about is no longer there | `id` |
| `refused` | The other side said no | `reason` |
| `exited` | A program that was read by lines ended badly | `code`, `stderr` |

A call with no `err` arm that ends with `gone` is not reported as others are: replying to a caller that
left is nobody's mistake.

## Without a desktop

```sh
byard dev --desktop sample
byard shot --desktop scenes/day.json --screens "DP-1:1280x720" -o bar.png
```

`--desktop` puts a *scene* where the desktop would be: a JSON file with what each service says. No
service is started, so a shell can be written, drawn and tested on a computer that has none of it, and it
looks the same on all of them. `dev`, `run`, `shot` and `test` take it. `sample` is one that comes with
Byard.

```json
{
  "Clock": { "minute": "2026-12-22T09:41:00" },
  "Files": {
    "json": { "bar.json": { "value": { "height": 44 } } }
  },
  "Processes": {
    "run": { "git branch --show-current": { "stdout": "main\n" } }
  },
  "Commands": { "on": { "volume": [{ "id": "1", "args": ["5"] }] } }
}
```

A service holds its methods, and a method what it gives. One that takes arguments holds an object by the
first of them, a command with its words joined by spaces. A stream that says how something is has its one
value, and any other stream the list of its items. What is left out of a record takes the value of its
type (`""`, `0`, `none`), so a scene says only what matters, and a stream that is left out altogether says
nothing. An app's own [described](rust-controllers.md) controllers can be in a scene too.

`byard dev` and `byard run` follow the file: save it, and the program hears what changed. Calls that act
succeed, and are written on the standard error.

In a [scenario](dev-loop.md#byard-test) `desktop` names the scene, a step can change what it says, and
another asks what was called:

```toml
desktop = "scenes/day.json"

[[test]]
name = "a taller bar is kept for the next run"
steps = [
    { tap = "Make the bar taller" },
    { expect_calls = ['Files.write("state.json", _)'] },
    { desktop = { Files = { json = { "state.json" = { value = { tall = true } } } } } },
]
expect = "Make the bar shorter"
```

`byard check` compares the scenes that scenarios name with what the services are, so a method spelled
wrong is an error there. A scene has no way to say that a call fails. For that, write a
[preview](language-reference.md#previews), whose `answer` is taken before what the scene says.

## In a program with a Rust half

`byard run` cannot link your Rust, so a shell with [controllers](rust-controllers.md) of its own is a
program of its own, and takes the services with one call:

```rust,ignore,excerpt
app.with(byard_desktop::services()).run()
```

```toml
[dependencies]
byard = "0.2"
byard-desktop = "0.2"
```

Which ones it gets is still what `[desktop]` declares. Each service is a feature of the crate, all on by
default, so `default-features = false, features = ["clock"]` carries only one. An app that does not depend
on `byard-desktop` links none of it. Such a program answers commands itself, as `desk --call volume 5`.

## On each system

| | Linux | macOS | Windows |
|-|-------|-------|---------|
| `Apps` | Yes | Scenes only | Scenes only |
| `Clock` | Hears that the clock was set and that the computer woke | Late after either, by what was left to wait | As macOS |
| `Files`, `Processes` | Yes | Yes | Yes |
| `Notifications` | Yes | `unsupported`: the system shows them itself | As macOS |
| `Sockets` | Yes | Yes | `unsupported` |
| `Commands`, `byard call` | Yes | Yes | Yes |
| `Audio` | Yes | `unsupported` | `unsupported` |
| `Network` | Yes | `unsupported` | `unsupported` |
| `Bluetooth` | Yes | `unsupported` | `unsupported` |
| `Mail` | Yes | Yes | Yes |
| `Login`, `Media`, `Power` | Yes | `unsupported` | `unsupported` |
| `OpenWindows`, `Workspaces` | Where the compositor tells | `unsupported` | `unsupported` |
| `byard run --replace` | Yes | Yes | No |

The [`desk_bar` example](https://github.com/Briany4717/byard/tree/main/crates/byard-cli/examples/desk_bar)
is a bar that uses four services, with its scene and its tests.
