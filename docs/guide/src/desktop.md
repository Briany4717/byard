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
with Byard, in the `byard-desktop` crate, and that a project turns on by naming it. There are five:

| Service | Gives a view |
|---------|--------------|
| [`Clock`](#clock) | The local time, when it turns |
| [`Files`](#files) | Files and directories, now and whenever they change |
| [`Processes`](#processes) | Programs, and what they write |
| [`Sockets`](#sockets) | The answers of a daemon that listens on a socket |
| [`Commands`](#commands) | What other programs ask of yours |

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
| `Clock` | Hears that the clock was set and that the computer woke | Late after either, by what was left to wait | As macOS |
| `Files`, `Processes` | Yes | Yes | Yes |
| `Sockets` | Yes | Yes | `unsupported` |
| `Commands`, `byard call` | Yes | Yes | Yes |
| `byard run --replace` | Yes | Yes | No |

The [`desk_bar` example](https://github.com/Briany4717/byard/tree/main/crates/byard-cli/examples/desk_bar)
is a bar that uses four of the five, with its scene and its tests.
