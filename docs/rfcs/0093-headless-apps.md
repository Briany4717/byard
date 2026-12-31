# RFC-0093: Headless apps

- **Status:** Draft. Three things are still to be measured, and the status moves to
  Accepted only with their numbers written here:
  1. **An app with nothing to draw on (§3).** Release builds of `examples/inventory` and
     `examples/controller_demo` started with `--serve` in a container with no display
     server, no GPU and no graphics libraries, on x86-64 and on arm64: that they start,
     what they link, and their memory at rest.
  2. **The channel with real values (§4).** The process bench of RFC-0080 §18, one row and
     10,000 rows, over a pipe and over SSH. The numbers in "What was measured" are of the
     channel alone, with no Byard in it.
  3. **The other two systems (§9).** A Windows and a macOS machine as the one that serves,
     through the SSH server each of them ships.
- **Author(s):** Briany4717
- **Created:** 2026-12-24
- **Last updated:** 2026-12-24
- **Amends:** RFC-0080 (§14, a process that serves a whole app, and a link that can
  break), RFC-0073 (what `System` answers in an opened app), RFC-0076 (where the runtime
  directory is), RFC-0081 (what an executable carries). All in §13.
- **Depends on:** RFC-0008 and RFC-0056 (packages), RFC-0028 and RFC-0080 (the controller
  boundary and its contract), RFC-0029 (capabilities), RFC-0074 (image limits), RFC-0083
  (picture sources, `byard run`).

> **Placement:** `docs/rfcs/0093-headless-apps.md`

---

## Summary

A Byard app can run with no window on one machine and be used from another. The machine
that has the app runs its controllers: the Rust, the files, the network, the APIs of that
system. The machine with the screen runs the views, natively, with its own GPU, fonts and
input method.

```sh
byard open lab-arm stockroom
```

That starts `stockroom --serve` on `lab-arm` through the `ssh` already installed, fetches
the app's views, checks them here and opens its window. The app needs no port, no display
and no GPU there, and the person needs nothing installed here but `byard`.

What crosses is what crosses the controller boundary today: calls, answers and stream
items, in the messages of RFC-0080 §14. Every `var`, every hover, every keystroke and
every animation stays on the machine with the screen, so a slow link makes answers late
and never makes the interface slow. Byld gets no new syntax, and an app gets this from a
cargo feature with no change to its code.

## Motivation

An app and its data are often not on the machine with the screen. A dashboard for a
server, a tool for a board with no monitor, a library of music on the desktop PC opened
from a laptop, an app under test in a virtual machine of another system. Today each of
them needs one of these:

- **A remote desktop.** The machine there needs a session, a compositor and something to
  render with, and what arrives is pictures.
- **A second app.** A web front end, or a client and a server with a protocol designed
  for the occasion.
- **A terminal interface,** because a terminal is the one thing that already works over
  SSH.

Byard is closer to a fourth answer than it looks. RFC-0028 split every app in two: views
that own the screen and its state, and controllers that own everything else and are only
ever sent plain data. RFC-0080 gave that boundary a typed description and wrote down how
it works when the controller is another process, talking in lines over standard input and
output. SSH carries exactly that.

What is missing is what this RFC adds: serving a whole app and not one controller, bringing
its views to a machine that has never seen them, deciding on which side each capability
runs, not trusting what was downloaded, and living with a link that breaks.

It also answers a narrower question: how to see an app work on a system you are not
sitting at. §11 says how far that goes, because it is less than it seems.

## Guide-level explanation

### Serving

```toml
[dependencies]
byard = { version = "0.3", features = ["serve"] }
```

With the feature, the app's executable understands `--serve`. `main` does not change, unless
it refuses arguments it does not know, and then it has to let this one through.

```sh
stockroom --serve            # what `byard open` runs; ends when nobody uses it
stockroom --serve --stay     # runs until it is stopped, with or without anybody
stockroom --serve --list     # says what it would send, and ends
```

A project with no Rust is served by the program that runs it: `byard run shop --serve`.

`--stay` is an app that is always on, collecting while nobody looks. It is an ordinary
program for the system to keep:

```ini
# ~/.config/systemd/user/stockroom.service
[Service]
ExecStart=%h/.local/bin/stockroom --serve --stay
Restart=on-failure

[Install]
WantedBy=default.target
```

### Opening

```sh
byard open lab-arm stockroom
byard open ana@10.0.0.4 ./target/release/stockroom
byard open lab-arm byard run shop
byard open -- docker exec -i box stockroom --serve
byard open -- wsl.exe -d Ubuntu -- stockroom --serve
```

The first word is a host as `ssh` knows it, with the keys, ports and jumps of
`~/.ssh/config`. The rest is the command that runs the app there, and `--serve` is added to
it. After `--`, the whole line is yours: any program whose standard input and output reach
the app will do.

The window is titled `Stockroom (lab-arm)`. A second person, or a second window, that opens
the same app joins the one that is running, and sees what the first one changes if the app
publishes it with a `state` stream.

### When the link goes

The window stays, and so does everything in it: what was typed, what was selected, where a
list was scrolled. A strip says `Not connected to lab-arm. Trying again in 4 s`, with a
button to try now. Calls made meanwhile get `err` with the kind `disconnected`, as with any
controller whose process is gone. When the link is back, `state` streams bring their
current value and the strip goes.

### Working on an app over there

`byard run` loads a saved file, and an app with `hot_reload(true)` does too. Served, they
send the new views as they load them. So an editor open on the virtual machine and a window
on your own machine work as `byard dev` does on one: save there, and the window here
changes and keeps its state.

### An app that ships its own client

An app can carry its views and leave only its controllers on the server. Nothing is
downloaded, and the views can be compiled to native code (RFC-0081):

```rust
byard::App::new("src/main.byd")
    .connect(["ssh", "-T", "warehouse", "stockroom", "--serve"])
    .run()
```

### What to know before you write one

- **A call is a round trip.** `stock.list(query)` on each key is fine: the field never
  waits, `latest` drops the old answers, and the list arrives late by the distance. Four
  calls one inside the other are four round trips. One method that answers with everything
  is one.
- **A path belongs to a machine.** What a controller answers is a path over there.
- **`Store` and `Http` run over there.** The clock, the clipboard, the colour scheme and
  notifications are here (§6).

## Reference-level explanation

### 1. What exists today, and what is new

Checked in the source at `daab89f3`.

| Part | Today | Here |
|---|---|---|
| The boundary | Only `HostValue` crosses, by name, with descriptors, order, cancelling and limits (`byard_core::bridge`, `Dispatcher`) | The same, unchanged |
| A controller in another process (RFC-0080 §14) | Not built: there is no `[controllers]` table in the manifest and no adapter. It is step 6 of that RFC | Needed first. §4 adds to its messages |
| Learning an interface at run time | `Interface` can be read from a file. `Controller::type_name` and `descriptor` give `&'static` values, and the registry is keyed by them | A remote controller's name and descriptor arrive in the `hello`, so both take an owned form |
| The list of files an app is made of | `byard bundle` copies the whole project but Rust, build output and hidden files | A stricter list, by what the program uses (§5) |
| The checked program as bytes | `byard_compiler::wire`, for the web (RFC-0082 §7), private to one version | Not used (Q3) |
| An argument that makes an app do something else | `--call`, by `App::with` (RFC-0083 §5) | `--serve`, handled in the same place |
| Where a `Dispatcher` answers | An `IoSender`, which only a `Relay` gives out, and each `Relay` starts a Tokio runtime. Each `Dispatcher::new` has start orders of its own | A sender without a relay, and dispatchers that share their orders (§3) |
| A directory for sockets, and who may connect | `byard_shared::{paths, peer_cred}` (RFC-0076), used by the resource daemon | Used, with one more place to look (§9) |
| Pictures that are not in the project | `byard_core::imaging::source` (RFC-0083 §9) | One more source, the host, fetched before a decode thread is asked (§6) |
| Applying a changed program and keeping `var`s | `interp::reload`, under `byard dev` and `hot_reload` | Fed from the link (§8) |

Two words from here on: the **host** is the process with `--serve`, and the **client** is
the one with the window.

### 2. Where the app is cut

At the controller boundary. The host has the controllers and evaluates no Byld. The client
has the interpreter, or the compiled views, and everything a view does by itself.

The other places it could be cut are weighed in Q1. This one is chosen for what it does not
send:

| A person | Crosses |
|---|---|
| Moves the pointer, scrolls, opens a menu, types in a field, drags a slider | Nothing |
| Watches a spring settle or a page slide | Nothing |
| Presses a button that writes a `var` | Nothing |
| Presses one that calls a controller | One line there, one line back |
| Looks at a value the app publishes | One line each time it changes |

### 3. The host

`--serve` is read in `App::run` where `--call` is, before anything is loaded. The process
then:

1. Keeps the real standard output for the channel and points descriptor 1 (the handle, on
   Windows) at standard error, so a `println!` in a controller is a line in the log and not
   a broken message. This is what RFC-0080 §14 asks of an SDK.
2. Looks for a running host of the same app id and user on its local socket (§9). If one
   answers, this process copies bytes between the socket and its own standard streams until
   either ends, and does nothing else.
3. Otherwise it is the host. It loads and checks the project and compares the controllers
   with their files, as an app does before its window opens, and ends with the same errors.
   It builds the registry as `App::run` does (the defaults, `provide`, the extensions of
   `App::with`), listens on the socket, and serves its own standard streams as the first
   connection.

There is one process per app and user, however many clients there are. That is what keeps
`Store` right: it holds its file in memory and writes it whole, so two processes would undo
each other's writes.

**No engine.** The host makes no window, surface or graphics device and starts no logic
thread. A session is a task on the host's one Tokio pool, with a `Dispatcher` that answers
into that session. Calls therefore start in order, time out, panic and cancel as they do in
the app with a window, because it is the same code. The dispatchers of all sessions share
the start orders of the controllers, so `complete` calls of two clients run one at a time,
and the 1,024 calls a controller may have running are of all of them together. The
executable is the app's own and still links the engine it does not start (the first
measurement of the status block, and Q12).

**Its end.** A host ends when its last client says `bye`. When the last link goes without
one, it waits a minute first, so that a client that lost its network for ten seconds finds
the same process, with what its controllers had in memory. With `--stay` it ends when it is
told to. In every case it ends as RFC-0080 §12 says an app quits: `read` calls are dropped,
and the others get two seconds.

**What cannot be served.** A controller with no descriptor, since nothing could check it on
the other side. `--serve` names each and says to put `#[byard_controller]` on it.

### 4. The channel

RFC-0080 §14's: UTF-8 JSON, one object per line, at most 64 MiB each, and a value of at
most 16 MiB. This RFC is protocol 1.1 of that channel. A client that asks for an app from a
process that serves one controller is told so by its `hello`, and the other way round.

**Hello.** The client speaks first:

```json
{"t":"hello","protocol":[1,1],"byard":"0.3.0","open":true}
```

and the host answers with everything the client needs to decide:

```json
{"t":"hello","protocol":[1,1],"byard":"0.3.0",
 "app":{"id":"dev.byard.stockroom","name":"Stockroom","run":"9f2c41d07b6e"},
 "system":{"os":"linux","arch":"aarch64","name":"lab-arm"},
 "interface":{"digest":"57035e038ad0401a0096f2aa67b55497",
  "files":[["byard.toml",212,"b1946ac9"],["src/main.byd",11866,"3b5d5c37"]]},
 "controllers":[{"format":[1,0],"name":"Stockroom","version":1,"methods":{}}]}
```

(on one line; the hashes, the files and the methods are cut here). `run` is random and
names this run of the process, so that a client that comes back knows whether it is the
same one. A file is its path, its length and its SHA-256.

**What a login shell says first.** A shell that prints a greeting prints it on this
channel: with `echo Welcome` in `.bashrc`, the first line a client read was `Welcome to the
lab` and the second was the `hello`. So lines before the first one that reads as a `hello`
are kept aside, up to 64 KiB, and shown only if no `hello` ever comes.

**Messages** beyond those of RFC-0080 §14:

| From | `t` | Fields | |
|---|---|---|---|
| client | `start` | gains `on` | The controller, since one channel carries them all |
| client | `get` | `file`, `at`, `n` | Asks for `n` bytes of a file by its hash |
| host | `part` | `file`, `at`, `data` | Those bytes, in base64 |
| client | `picture` | `id`, `src`, `size` | Asks for a picture of the host's (§6). Answered by `ok` with its hash and length, and then `get` |
| client | `over` | `id`, `n` | The view is done with `n` items that were sent with `held` (below) |
| host | `interface` | as in the `hello` | The views changed (§8) |
| both | `alive` | | §7 |
| both | `bye` | `why`, from the host | The end was meant |

`credit` works as it is: the client gives one back when the logic thread has applied an
item. A few streams also need to know when the arm of an item and the calls it made have
ended (`Controller::follow_item`, which `Commands` uses to know that nobody replied). Their
items carry `"held":true`, and `over` is what drops the guard on the host.

**Priority.** Files share the channel with calls, so a typeface could hold up an answer.
The client asks for parts of 32 KiB and never has more than four on the way. On a link of
10 Mbit/s with a 40 ms round trip, that took as long for 600 kB as asking for all of it at
once, and a call made meanwhile took 145 ms; with parts of 64 KiB it took 283 ms.

### 5. The interface

**What it is.** The files a client needs to draw the app, by what the program uses and not
by what is in the directory:

- the `.byd` files the resolver reads, the project's and its packages', with previews taken
  out as `byard bundle` does;
- `controllers/*.json`, the project's and the packages';
- the faces of `[assets.fonts]`, with icon fonts cut down as in a bundle;
- the icon, and the pictures and vectors the program names. A name made at run time,
  `"art/{id}.png"`, brings every `.png` of `art/`, which is the rule of RFC-0082;
- a `byard.toml` with only `[project]`, `[package]`, `[theme]`, `[assets]` and the
  dependencies, pointing inside the interface, and the names in `[native_views]` and
  `[platform_views]`, so that the client can say what it cannot draw.

`byard bundle` packs the rest of the directory too, because it goes to a person who gets
the whole app. This does not: a `prices.csv` beside the views stays where it is, and so do
`[http]` and `[system]`, which name things of the host. `--serve --list` prints the list.

At most 4,096 files and 64 MiB. An app over that has to publish its pictures through a
controller, and `--serve` says so.

**Getting it.** The client keeps files by hash in its cache directory and asks for the ones
it lacks. It hashes what arrives. The files of one digest make a directory, and the client
opens that directory as `byard run` opens a project, with a registry that sends calls to the
host. A second opening of the same app fetches nothing.

**Checking it.** The client resolves and checks the program with its own compiler, before a
window exists. It is the same check as `byard check`, against the descriptors of the
`hello`, by the comparison of RFC-0080 §4. A problem is told as always, with its file and
line, and the host's name in front.

**Two versions of Byard.** The interface is source, and what an old source means is what
editions promise. So a client may be newer than the host by any distance. A client that is
older works until the program uses something it does not know, and then says which version
to install, from the `byard` of the `hello`:

```text
error: Stockroom on lab-arm was written for Byard 0.4.0 and this is 0.3.0
  src/dashboard.byd:41:9: `fuse` is not a property of `Row`
help: cargo install byard --version 0.4.0
```

**What cannot be opened.** Views drawn in Rust (`[native_views]`, `[platform_views]`) and
`Panel`s. The first are not in the interface, and the second belong to the desktop of the
person who wrote them (§10). `byard open` refuses the program and names each place, as
`byard build --web` does. `App::connect` has both, since the client is the app.

### 6. Which side

A program that runs in two places needs one answer to where each thing happens, the same in
every app:

| | Runs on | Why |
|---|---|---|
| The app's controllers | host | They are the app |
| Desktop services (RFC-0083) | host | `Audio` of the machine that was opened. One with no session answers `missing`, as it does today |
| `Store` | host | It is the app's data, and the same from every client |
| `Http` | host | The app was written to reach `http://localhost:8080` from there. On the client, a downloaded program could reach *your* network (§10) |
| `Json` | client | It only converts |
| `every`, `after`, `now()` | client | They are the view's. A time a controller gives is the host's |
| `Theme` and the system's scheme | client | It is the client's screen |
| Clipboard, input methods, accessibility, focus, shortcuts | client | The person is there |
| `System.openUrl` | client, `http` and `https` only | The browser is there. `[system] open_schemes` is not carried over |
| `System.notify` | client, with the host's name | |
| `System.badge`, `progress` | client | |
| `System.openFile`, `saveFile`, `pickFolder`, `reveal` | neither: `unsupported` | See below |
| Files dropped on the window | neither | The same |

**Files.** A panel here gives a path here, and the controller that receives it is there. It
would open another file with the same name, or none. So these answer `unsupported`, the
kind they already give on a system without them, with a message that says why. Views have
to handle that kind now. Carrying a file across is a design of its own, with progress and a
place to put it, and is left to Future possibilities.

**Pictures.** `Image("art/logo.png")` is in the interface. Any other source, a path or a
`picture:` name a controller answered with, is asked of the host with `picture`, and cached
by hash. The client never looks for it on its own disk. A picture source answers on one of
the two decode threads today, and a round trip there would hold up every other image, so
the bytes are fetched on the pool first. The limits of RFC-0074 apply on both sides: the
host reads the header before it reads the file.

### 7. The link

**Is it there?** A connection that is closed is noticed at once. One that vanishes, a
laptop that changes network or a router that restarts, is not: with the network cut in the
middle, `ssh` with its default settings had said nothing after 40 s, and the process on the
other side was still there too. So both sides check, for any carrier and with no settings:

- A client that has heard nothing for 10 s sends `alive`, and the host answers it from the
  task that reads, whatever its controllers are doing. After 10 s more without a word the
  link is gone, and the client ends its `ssh`.
- A host that has heard nothing for 45 s ends that session.
- A client that wakes from sleep sends one at once.

This wakes one pool thread every 10 s on each side, only while a client is connected, and
never the logic thread. RFC-0080 §12 has no ping, because a Python process inside a long
call could not answer it. That stays true for a controller's process. A host answers from
Byard's own runtime.

**Coming back.** What is known when a connection ends is less than it seems. `ssh` ends
with 255 when it could not connect, when the link was lost *and* when the program there was
killed by a signal (seen with `SIGABRT` and `SIGKILL`). So the client goes by what it saw:

| The connection | The client |
|---|---|
| Ended with `bye` | Says why, and does not try again |
| Never got to `hello`, and the code is not 255 (127, no such program) | Stops, with the last 4 KiB of standard error |
| Never got to `hello`, 255, with a window already open | Tries after 250 ms, 1 s, 4 s and 10 s, and then every 30 s while a window can be seen |
| Got to `hello` and ended | The same, from the start |
| Got to `hello` and ended within a minute, three times running | Stops: the app there is crashing. What it wrote to standard error is shown |

Standard error belongs to the connection that started the host. A client that joined it
learns of a crash only by the end of the link.

The first connection is made in the terminal, where `ssh` asks for a passphrase or about a
new host key as it always does. If it fails, `byard open` ends there with what `ssh` said,
since there is no window to keep. An installed client (`App::connect`) has its views and
opens its window at once, disconnected, and goes by the table. Later connections are made
with `BatchMode=yes`, since nobody may be looking at the terminal; when that is refused,
the strip's button connects without it.

**What the views see** is RFC-0080 §12 with nothing added: `disconnected` for each call and
plain stream that was open, once, `disconnected` at once for a call made meanwhile, no call
ever sent twice, and `state` streams opened again. The strip is the client's, drawn over
the program after the link has been gone for one second, so an app has nothing to write for
it.

### 8. When the views change

A host that follows its files (`byard run`, `hot_reload(true)`) checks the program first,
as it does now. When it is good, it sends `interface`. The client fetches what is new,
checks it and applies it with `interp::reload`, which keeps the `var`s of a view whose
state has the same shape. One that does not check here leaves the old program running and
says so in the strip.

A client that comes back and finds another digest, because the app was updated while it was
away, does the same. If the new controllers do not fit the old views and the new views do
not check, the program stops with both reasons.

### 9. Finding the host that is running

The socket is `serve/<app id>.sock` in the runtime directory of `byard-shared`, which only
the user can open, and each side checks the other's uid (`byard_shared::peer_cred`).
Nothing listens on the network. On Windows it is a named pipe with the security of
RFC-0077 §1, found through a file in `%LOCALAPPDATA%\byard\run\serve\`. Both ends of it are
processes of that machine, so refusing remote clients costs nothing.

**One more place to look.** The runtime directory is `$XDG_RUNTIME_DIR/byard`, or a
directory in the temporary one when that is unset. A service of the user's session has the
variable and an SSH session may not, and the two would then never meet. On Linux, when it
is unset, `/run/user/<uid>` is used if it exists and belongs to the user, for everything
that uses that directory.

**After the connection ends.** On Linux with OpenSSH 9.6, a process started by
`ssh host command` that does not stop when its input closes goes on after the client is
killed, which the minute of §3 needs. Where logind is set to end a user's processes with
their session (`KillUserProcesses=yes`), or where Windows ends them, the minute is lost and
nothing else: the client finds no host and starts one.

### 10. Trust

SSH decides who may start the app and proves which machine answered. What is left is each
side's trust in the other.

**The host in the client.** `byard open` gives the client nothing that `ssh` did not. It
could run any command there.

**The client in the host.** Here it matters. Opening an app runs a program that somebody
else wrote, perhaps on a machine that somebody else controls. Byld makes this easier than
it usually is: a view can only reach what is injected, and here everything injected is on
the host except the rows of §6. So an opened program:

- reads and writes no file, starts no program and opens no connection of the client's;
- does not read the clipboard: a paste is the person's;
- opens only `http` and `https`, through the browser, where it can do what a link in any
  page can;
- cannot ask for a picture of the client's disk, whose size a view could measure and send
  back;
- draws only in its own windows, which always carry the host's name in the title. It has
  no `Panel`, because a layer over the whole desktop could imitate a password dialogue, and
  `decorations`, `titlebar` and `transparent` keep their defaults;
- runs in a process of its own, so one that loops or eats memory takes down its own window.

It is resolved and checked here, from source, so there are no bytes of a compiled program
to craft. What is left is Byard's own code reading what the host sent: the parser, the
font reader, the image decoders and the JSON reader. The fuzz targets of `fuzz/` gain the
`hello` and the file list.

A path in the file list is relative, with `/` between its parts. The client refuses the
whole list if one is absolute, has `..`, an empty part, a control character, `:` or `\`, a
name Windows reserves or that ends in a dot or a space, or if two differ only in case. The
rule is the same on every system, so an app that opens on Linux opens on Windows.

What comes from standard error is shown with its control characters removed. A host name
that starts with `-` is refused, since `ssh` would read it as an option. SSH joins the words
of a command with spaces and the shell of the other machine reads them again, and it may be
`cmd.exe`. So `byard open HOST …` takes words of letters, digits and `_@%+=:,./\~-`, and for
anything else says to write the line after `--`.

`App::connect` trusts more, because the views are the app's own and only the answers come
from the host. Those are checked whole, as RFC-0080 §5 does with any process.

### 11. What this tells you about the other system

Opening an app that runs in a virtual machine shows how **its controllers** behave there.
It does not show how the app looks there.

| Shown, because it runs there | Not shown, because it runs here |
|---|---|
| The Rust, compiled for that system and architecture | Every line of Byld: views, `fn`s, `let`s, `on change` |
| Its files, paths, permissions and line endings | Fonts and how text wraps |
| Its processes, services and system calls | Windows, menus, title bars, panels, notifications |
| `Store`'s place on that disk, `Http` from that network | Input methods, shortcuts, clipboard, screen readers |
| Speed of the controllers on that machine | GPU, driver, frame times |

How much that is depends on the app. Stockroom has 66 KB of Byld and one controller method,
`exportCsv`. Opened from Windows, it tests a CSV file, `Store` and nothing else. A system
monitor is the other way round: almost all of it is the part that would run there.

For the right-hand column the app has to run whole on that machine. `byard test` (RFC-0058)
does that today with no window and no GPU, on any runner, and `byard shot` draws it with
what the machine has.

So this is not WSL. Nothing is virtualised, the other system has to exist, and only Byard
apps can be opened. It does feel like it, because the window is a window of your own
system.

### 12. Budgets

**What was measured.** A stand-in for a host in a few dozen lines of Rust with only `std`, and a
client in Python, speaking the messages of §4 through OpenSSH 9.6 on one x86-64 Linux
machine. The distance was added by a proxy that holds each direction. There is no Byard in
it, so this is the cost of the channel and not of the engine or of `HostValue`.

| | |
|---|---:|
| A call and its answer over a pipe, median of 2,000 | 0.03 ms |
| The same over SSH, same machine | 0.11 ms |
| 40 ms round trip added | 41.1 ms |
| 80 ms round trip added | 81.2 ms |
| From starting `ssh` to `hello`, with a key: same machine, 80 ms | 0.19 s, 0.85 s |
| A stream with a credit of 1 (`latest`, `state`), 80 ms | 12.5 items a second |
| A stream with a credit of 64, 80 ms | 772 items a second |
| 600 kB of files at 10 Mbit/s and 40 ms | 0.71 s |

An arm64 build of the stand-in, run by QEMU behind the same SSH, answered the same client,
which shows that the lines do not depend on the architecture and little more. Nothing here
has been run through Docker or WSL, or against a Windows or macOS host. The status block
waits for the last two.

Three things follow. The channel adds a tenth of a millisecond to the distance, so JSON is
not what to improve. A `state` stream shows one value per round trip, which is a dozen a
second across an ocean and enough for something a person reads. And Stockroom, which reads
its `Store` with four calls inside one another when it opens, would wait 0.3 s for its data
at 80 ms: the guide's chapter uses it as the example of what to put in one call.

**What will be held,** in `ci/budgets.toml`:

| Key | Ceiling | How it is read |
|---|---:|---|
| `[serve] binary_symbols` | 0 | Symbols of `byard_serve` in `aura-weather`, built without the feature |
| `[serve] stripped_bytes` | set by the first PR | `controller-demo` with the feature, minus without |
| `[serve] idle_wakes_per_minute` | 0 | Every thread Byard starts in a host with `--stay` and no client |
| `[serve] open_idle_logic_wakes` | 0 | The client's logic thread, connected and at rest, over 60 s |
| `[serve] idle_rss_bytes.linux` | set by the first PR | A host at rest |
| `[serve] call_overhead_us` | set by the first PR | A call through the host over a pipe, minus the same call in process |

The client's side is in the `byard` command, and in an app only with `App::connect`, whose
feature is `connect`.

### 13. What this changes in the accepted text

**RFC-0080.** §14: the `hello` of an app, the messages of §4 and protocol 1.1. "A process
belongs to one app and dies with it" is about a controller's process and not a host. §12:
a link that breaks is tried again for longer than a process that crashes, by the table of
§7, and "there is no ping" keeps its reason and gains the exception of §7. `Controller`
gives its name and descriptor in a form that can be made at run time, which step 6 of that
RFC needs by itself.

A single controller on another machine, `run = ["ssh", "lab-arm", "stock"]`, is RFC-0080 as
it stands and does not need this one. It suits an app that lives here and wants one thing
from there.

**RFC-0073.** §5: what `System` answers in an opened app is the table of §6.

**RFC-0076.** The runtime directory looks at `/run/user/<uid>` before the temporary one.

**RFC-0081.** §2 keeps Byld sources out of a native executable. `byard build --aot --serve`
puts the interface in it as data, for clients to fetch. Without it the executable can still
be served to its own `App::connect` clients, and tells `byard open` that it brings no
interface. A host evaluates no view, so nothing else of that RFC is touched on that side. On
the client's, the generated view gives its orders to a registry (§7 there), and a registry
that sends them to a host is one.

### 14. How each rule is tested

| Rule | Test |
|---|---|
| §3 same behaviour | The table of RFC-0080 §18 for values, order, cancelling, `complete` and streams, run through a host over a pipe as one more adapter |
| §3 no engine | `controller-demo --serve` in a container with no display variables and no graphics libraries, on x86-64 and arm64 |
| §3 standard output | A controller that prints, and a `main` that prints before `run`: the channel is whole and the text is on standard error |
| §3 one process | Twenty connections at once: one host, twenty sessions. Two clients that write different keys of `Store`: both are in the file |
| §3 its end | `bye` ends it, a killed client leaves it for a minute, a new client within it finds the same `run` |
| §4 greeting | A shell that prints before the `hello`, one that prints 65 KiB, one that prints and never says `hello` |
| §4 priority | A call answered while a 4 MiB face is on its way, counting the parts between |
| §5 the list | A project with a `.env`, a `prices.csv` and a picture that no view names: none of the three is in it. A snapshot of Stockroom's |
| §5 versions | The last released client against this host and this client against the last released host, in CI |
| §6 | A row of the table each, with a host and a client that have different `HOME`, working directory, time zone and data directory |
| §7 | A proxy in the test that can delay, cut and swallow. Virtual time for the waits. Every row of the table of coming back |
| §7 the view | A `var`, a scroll offset and a half-written field survive a cut. A write that was waiting gets one `disconnected` and is not sent again |
| §8 | A save on the host changes the client's tree and keeps its `var`. A bad one changes nothing |
| §10 paths | A table of names that are refused, and the fuzz target of the file list |
| §10 reach | A program that tries each row of §6 that is closed to it, with a file and a local server on the client's side that must see nothing |
| Real SSH | One CI job on Linux with `sshd` on a local port, a key of its own and a greeting in the shell |

### 15. Order of work

Each step is useful if the next never comes:

1. **The adapter of RFC-0080 §14,** its step 6 without the Python SDK. It brings the
   owned names, the JSON of `HostValue` and the client's half of the channel.
2. **`--serve` over standard streams,** one connection, and `App::connect`. Finished when
   `controller-demo` runs with its controllers in a container.
3. **The interface and `byard open`,** with §6 and §10. Finished when Stockroom opens from
   a machine that has only `byard`.
4. **The socket:** several clients, `--stay` and the minute.
5. **Coming back,** `alive` and the strip.
6. **Views that change** (§8).
7. **Windows and macOS as hosts,** a chapter of the guide, and the system monitor example
   opened on a server.

## Drawbacks

- **Two machines to think about.** A path that is right there and wrong here is a new kind
  of bug. §6 closes the ways Byard itself would create one, and a controller can still
  answer with a path for a view to show.
- **An app written for one machine may be chatty.** Nothing told its author that a call
  could take 80 ms. The timeline of Glowjar shows each call as a bar, which is where to
  look, and the fix is in the app.
- **File panels do not work,** and an app built around opening files is not much use
  opened from afar until they do.
- **The host links an engine it never starts.** Aura Weather is 21 MB with it.
- **More promises.** The channel becomes something two versions of Byard speak to each
  other, and the interface something an old host sends to a new client. Editions carry the
  second. The first is ours to keep, with a CI job that never ends.
- **It downloads and runs a program.** §10 is the argument that this one can do little, and
  it rests on Byard's parsers and decoders being sound.

## Rationale and alternatives

- **Not doing it.** `run = ["ssh", …]` of RFC-0080 already reaches one controller from an
  app installed here. Each app would still be installed on every client, updated with its
  host, and start one connection per controller.
- **Streaming pictures.** It works for any app and shows exactly what that system draws. It
  needs a GPU or a slow substitute there, bandwidth that grows with the screen, and a round
  trip for every hover. Waypipe, WSLg and remote desktops do it well already.
- **A server on a TCP port,** with a token or TLS. It would reach a browser or a phone. It
  also makes every served app a network service, with certificates, accounts and an open
  port to defend. SSH has solved that and is installed. A bridge for a browser can be a
  client of the local socket, as a separate program.
- **A Byard daemon on the host,** as editors install. It would start apps, list them and
  update itself, and be one more thing to install and to trust. The app's own executable is
  enough, and for a project with no Rust `byard` is there anyway.
- **An SSH library in the client.** No dependence on the system's `ssh`, and none of its
  configuration, agents, hardware keys or jump hosts either.

## Prior art

- **[Plushie](https://plushie-gleam.hexdocs.pm/0.5.0/running.html)** is the closest: native
  windows for programs on the BEAM, in Python and others, with the renderer here and the
  program on a server over SSH. The model lives in the program, and [each event goes
  there](https://plushie.hexdocs.pm/wire-protocol.html) and comes back as a patch of the
  tree, with hover and focus left to the renderer. Its documentation gives 20 to 150 ms for
  SSH over a wide area and says that interactions there have "a visible round-trip delay".
  In exchange its state survives the renderer, a new one gets a snapshot, and nothing of
  the program is ever downloaded. Byard can keep the view's state here because Byld already
  separates it from the program's.
- **[Zed](https://zed.dev/docs/remote-development)** runs its interface locally and a
  headless server over the system's `ssh`, started by a proxy that joins a daemon if there
  is one. The single process and joining it come from there. Its two halves must be the same
  version, so it installs the server itself; here the interface is source.
- **[VS Code](https://code.visualstudio.com/api/advanced-topics/remote-extensions.md)**
  has the longest experience with which side a thing runs on. Its rules that the clipboard
  and opening a link are always local, and its warning that a `file:` address names a file
  of the other machine, are rows of §6.
- **[Qt](https://doc.qt.io/qt-6/qtqml-documents-networktransparency.html)** can load QML
  from an address, and warns to do it only from trusted places, because the engine will not
  stop a document from loading others. That is the difference that not having files, network
  or processes in the language makes.
- **[Waypipe](https://man.archlinux.org/man/waypipe.1.en)** forwards the Wayland protocol
  over SSH, for any program and with the buffers it draws.
  **[WSLg](https://devblogs.microsoft.com/commandline/wslg-architecture)** runs a compositor
  beside the program and sends its windows to the Windows desktop. Both show the other
  system's own drawing, which this does not.
- **The Language Server Protocol**, for a program on standard streams, and **Mosh**, for a
  client that keeps working while its network does not.

## Resolved questions

### Q1, where to cut the app

**Question.** "Headless" can mean that the app has no screen, or that it has no interface.
What runs on the machine without one?

**Options.** (a) The controllers; the views run on the client. (b) The controllers and the
interpreter; the client is sent the tree of elements and sends back events. (c) Everything
but the display; the client is sent pictures.

| | (a) | (b) | (c) |
|---|---|---|---|
| Hover, press, typing, scrolling | Here | A round trip, or a copy of the rules here | A round trip |
| Animation | Here | Here, if the tree describes it | A stream of pictures |
| Layout and text | With the fonts and size of the screen that shows it | There, with the client's fonts and size sent over, or here | There |
| Needs there | Nothing | The interpreter and shaping | A renderer |
| The link breaks | The view's state stays here | It stays there, out of reach until the link is back | The same |
| The client disappears | The view's state goes, the app's stays | Both stay | Both stay |
| Two people | Each has a view, and the app is shared | One view shared, or one interpreter each | One view shared |
| Verifies on that system | Controllers | Controllers and Byld | All but the last cable |
| Runs on the client | A downloaded program | A tree | Pictures |

**Resolution: (a).** What a person feels is the first two rows. With (b) a toggle at 80 ms
answers after 81, which is what Plushie's documentation warns of, and hiding it means
running some of the program here after all. (b) has two real advantages, a view that
outlives its client and a client that runs nothing. The first matters for a terminal and
less for an app, whose lasting state is in its controllers. The second is what §10 is for.
(b) would show how Byld behaves on the other system, but Byld is one interpreter whose
tests run on all three, and where that is in doubt `byard test` runs there whole.

### Q2, whether the views are fetched or installed

**Options.** (a) Fetched on opening. (b) Installed with a client. (c) Both.

**Resolution: (c).** Fetching is what makes `byard open` one command, and it cannot give two
versions that disagree. An app that ships has its own window, icon and native views, and
wants `App::connect`. Both are the same channel, and the second skips one step.

### Q3, sources or the checked program

**Options.** (a) The `.byd` files. (b) The bytes RFC-0082 sends to a page.

**Resolution: (a).** (b) is private to one version of Byard, on purpose, so a client and a
host of two versions could never meet. A page takes it because it has no compiler, and
`byard` is one. (a) also means that what runs was checked here, and that nobody has to
defend a reader of compiled programs against a machine that lies. It shows the sources to
whoever may open the app. They are the views, a bundle has them in plain sight already, and
a person with a shell on that machine could read them.

### Q4, `Store` and `Http` on which side

**Options.** (a) Both on the host. (b) Both on the client. (c) The app says.

**Resolution: (a).** `Store` is where apps keep their data and not only their settings:
Stockroom's whole catalogue is in it, and with (b) each client would open an empty shop.
`Http` on the client would ask the wrong machine for `localhost` and would let a downloaded
program reach the person's network. With (c) a reader of the program could not tell. What it
costs is that a preference such as a collapsed sidebar is shared by every client of that
user.

### Q5, how an app is made servable

**Options.** (a) Always. (b) A cargo feature and an argument. (c) A method, `app.serve()`,
that `main` calls. (d) An environment variable, as `BYARD_DESCRIBE`.

**Resolution: (b).** (a) puts it in every app. (c) asks each author to parse an argument,
and `byard open` could not count on its name. (d) does not cross SSH, which passes no
variables unless the server is configured to. `--call` is the precedent, an argument read
before anything is loaded.

### Q6, one process per connection or one per app

**Options.** (a) Each connection starts its own. (b) The first starts it and the rest join.
(c) A service that has to be running.

**Resolution: (b), with `--stay` for (c).** With (a) two clients are two apps with one data
directory, and `Store` would lose writes. (b) costs a socket and gives sharing and a
reconnection that finds the same process.

### Q7, whose keepalive

**Options.** (a) `ServerAliveInterval`, given to `ssh`. (b) A message of our own.

**Resolution: (b).** With an interval of 5 s and three tries, `ssh` noticed in 18.9 s. The
process on the other side did not notice at all, since that is a setting of the server. And
`docker exec` has neither.

### Q8, what survives a broken link

**Options.** (a) Everything: messages are numbered, kept and sent again. (b) The view here
and the process there, and what was on its way is told as lost.

**Resolution: (b).** With (a) a call made before a tunnel is answered after it, with
nothing lost, and both sides keep buffers for as long as they are willing to wait. When the
process has died in between, the client still cannot know whether a write happened, so every
view needs the `disconnected` arm anyway. RFC-0080 §12 decided that for processes, and one
rule is easier to write views for than two.

### Q9, whether to ask before opening

**Options.** (a) A question the first time an app is opened from a host. (b) None.

**Resolution: (b).** A question is worth asking when the answer could be no for a reason a
person can see. An opened program can draw in its window and call its own host. Naming the
host in the title says more than a dialogue that everybody accepts. If a later RFC lets
opened programs do more, that is what to ask about, by name and at that moment.

### Q10, controllers with no descriptor

**Options.** (a) Refuse. (b) Send them as `Any`.

**Resolution: (a).** The client could not check the call, know a stream from a call, or keep
a `secret` parameter out of the inspector. RFC-0080 already asks this of a process.

### Q11, whether a window and clients can share one running app

**Options.** (a) `--serve` joins an app that is open there with a window. (b) It does not.

**Resolution: (b), for now.** A single instance app would give its place to whichever came
first. Letting an app with a window answer the socket too is a small step once §9 exists,
and has to say whether closing the window ends the clients. Until then a second start does
what it does today, and an app that is `single_instance` and has its window open there
refuses `--serve` and says so.

### Q12, a smaller executable for the host

**Options.** (a) The app's own. (b) A build of `byard` without the engine.

**Resolution: (a).** `byard-core` holds the bridge and the engine together, and an app's
crate names both. Splitting them is worth it if the first measurement of the status block
shows that a host needs graphics libraries to start, or if somebody has a board where the
size matters. The channel does not change with it.

### Q13, the names

**Options.** `serve` and `open`; `headless` and `attach`; `host` and `connect`.

**Resolution: `--serve` and `byard open`.** "Headless" says what an app lacks, and is the
name of the idea and of this RFC. A person opens an app, wherever it is. `connect` is left
for the method, where what follows it is a command and not an app.

## Future possibilities

- **Files across the link.** A panel here whose file is sent there as it is chosen, and a
  save that brings one back, so that `openFile` answers with a path the controller can open.
- **A browser or a phone as the client.** A bridge on the host, a client of the socket that
  speaks WebSocket, for the target of RFC-0082, with the authentication it needs.
- **An app with its window open there** that also answers clients (Q11).
- **Glowjar on an opened app.** The interpreter is here, so it attaches as to any other.
  Seeing how an app draws on another system is a different matter, RFC-0077's "Remote
  inspect".
- **One app on several hosts,** a tab for each machine.
- **What a view can read of the link,** its state and its delay, which RFC-0080 left open
  for processes.
- **A host without the engine** (Q12).
