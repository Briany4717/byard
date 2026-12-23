# Data and I/O

```byld
type Now = { temperature_2m: Float }
type Forecast = { current: Now }

View Main() {
    inject Http as http

    var state: Str = "idle"
    var temp: Float = 0.0
    var message: Str = ""

    let load = () => {
        state = "loading"
        http.get("https://api.open-meteo.com/v1/forecast?latitude=35.68&longitude=139.69&current=temperature_2m")
            ok res => {
                let forecast = res.json as Forecast
                temp = forecast.current.temperature_2m
                state = "ok"
            }
            err e => {
                message = e.message
                state = "error"
            }
    }

    on mount => load()
    every 5min => load()

    Column #[bg: 0x14141C, p: 28, gap: 12, grow: 1] {
        when state == "loading" {
            Text("Asking about Tokyo") #[color: 0x9AA0AC]
        }
        when state == "ok" {
            Text("{temp}°C in Tokyo") #[color: 0xFFFFFF, size: 32]
        }
        when state == "error" {
            Text("Could not reach the forecast: {message}") #[color: 0xC08080]
        }
        Button("Refresh") => load()
    }
}
```

A real weather screen, and no Rust. byld reaches the network, JSON and storage
through *capabilities*: Rust services the engine provides, that a view calls the
same way it would call a controller of its own. This chapter covers the four that
come with Byard, then the two things that are part of the language and need no
capability: timers and the clock.

## Asking, and being answered

A view never waits. A call to a capability, or to your own Rust, starts the work on a
thread pool and returns at once, and the window keeps drawing. When the answer comes,
it is delivered back on the logic thread and runs the arm you wrote:

```text
call ok name => action err name => action
```

The `ok` arm runs on success and binds the result to `name`. The `err` arm runs on
failure and binds the error. Both are optional, both are ordinary actions, and the
usual way to finish is to write a `var`. The screen then repaints by itself, as it does
for any `var`.

The call sits in an action: a button, `on mount`, a timer, or a named `let`. Before any
of those can use a capability, the view says it wants it:

```byld,fragment
inject Http as http
```

`inject Name as handle` makes the capability's methods callable as `handle.method(…)`. The
same word reads a [context](views-and-parameters.md#context-values-for-everything-a-view-draws)
that a view above provides.

### The error record

Every capability fails the same way. The `err` arm gets a record with a `kind`, for a
program to branch on, and a `message`, for a person to read. A failed HTTP request
adds `status` and `body` when there was an answer. Turn the wi-fi off and press the
button, and the `err` arm runs: the failure has a name, and the screen is not left
with a spinner that never stops.

### A reply with a type

What a server sends is only what it sent. `reply as Type` compares it with a `type` where it
arrives, and from there it is a value of that type:

```text
type Now = { temperature_2m: Float }
type Forecast = { current: Now, daily: List<Day> }

http.get(url)
    ok res => {
        let forecast = res.json as Forecast
        temp = forecast.current.temperature_2m
    }
    err e => { message = "{e.kind}: {e.message}" }     // kind: "shape", path: "daily[3].max"
```

A reply of another shape stops the `ok` arm where the `as` is, and goes to the call's `err`
arm as an error of kind `shape`, with the `path` of the first field that does not fit
(`daily[3].max`) and a `message` that says what is wrong with it. A call with no `err` arm
reports it instead, since nothing else would. After the `as`, `forecast.curent` is a check
error. JSON has records and lists and no maps or sets: `res.json as Map<Str, Int>` takes an
object, checks each value, and from there it is a `Map` of its keys, and `as Set<Str>` takes a
list and is a `Set` of its items, each once. A field of a `type` written `Map` or `Set` is read
the same way. A field whose type is an `enum` takes the name of one of its cases, as JSON writes a
case (`"status": "open"`). A case that carries values is a record naming the case in `case`,
with every declared field of its type (`{ "case": "failed", "message": "timeout" }`). Any other
value, or a missing or mistyped field, does not fit, and an unknown case lists the enum's cases. An
optional type (`T?`) accepts `none` (JSON `null`) or a value that fits `T`. Reading a field of a
reply that was not given a type, `res.json.current.temperature_2m`, is the warning `untyped-reply`,
which says to write the type; `[lints]` in `byard.toml` switches it off.

### Late answers

Answers can arrive in any order. If a view asks for each keystroke of a search, a slow
answer to an old word may land after the answer to the new one. The arms see the
arguments of the call they belong to, as they were when it was made, so a guard is
enough to drop the stale one:

```byld
type Place = { name: Str, country: Str?, latitude: Float, longitude: Float }
type GeoReply = { results: List<Place>? }

View Main() {
    inject Http as http

    var query: Str = ""
    var found: List<Place> = []

    let search = (asked: Str) => {
        if asked.len < 2 {
            found = []
        } else {
            http.get("https://geocoding-api.open-meteo.com/v1/search?name={asked.urlEncoded()}&count=5")
                ok res => {
                    if asked == query {
                        let reply = res.json as GeoReply
                        found = reply.results ?? []
                    }
                }
                err e => {
                    if asked == query {
                        found = []
                    }
                }
        }
    }

    on change(query) => search(query)

    Column #[bg: 0x14141C, p: 24, gap: 8, grow: 1] {
        TextField #[bind: query, placeholder: "Search for a city", height: 40, bg: 0x1E1E2A,
                    color: 0xFFFFFF, radius: 8, p: (horizontal: 12)]
        for hit in found {
            Text("{hit.name}, {hit.country ?? "at sea"}") #[color: 0xFFFFFF]
        }
    }
}
```

Three things here are worth copying. `on change(query)` asks again whenever the field
changes. `"{asked.urlEncoded()}"` keeps a `&` or `#` typed into the field from cutting
the request short. And `res.json as GeoReply` gives the reply a type, so
`reply.resluts` is a check error and not an empty list, and what the server sent is
compared with `GeoReply` when it arrives.

### Streams: values that keep coming

A request answers once. A web page's title, a download's bytes, a file watcher or a socket
changes many times, and asking again with `every` both wakes the logic thread for nothing
and shows each change late. A controller method that owns such a source returns a stream
instead, and the view subscribes to it with `each`:

```byld,fails
View Main() {
    inject Page as page
    var title = ""
    var loading = true
    on mount => {
        page.events()
            each e => { title = e }
            done => { loading = false }
            err e => { loading = false }
    }
    Text(loading ? "loading" : title)
}
```

```diagnostic
warning[UncheckableInject]: `Page` is not an ambient value here
```

`each e => …` runs once per value, `done => …` when the stream ends and `err e => …` if it
fails. The subscription is owned by the block, so leaving the screen cancels the Rust side:
the stream is dropped and a producer's next send fails. Nothing polls while the stream is
quiet, so a silent subscription costs no logic wake.

Items are applied in the tick they arrive in, all of them before the screen re-evaluates:
a thousand values from one burst are one frame. A stream faster than the screen is held at
a queue bound (64 items not yet applied) rather than growing without limit, and a method
marked `#[byard(latest)]` keeps only the newest value per tick, which is what a title or a
progress bar wants. The Rust half is in
[controllers](rust-controllers.md#streams).

## Http

```byld,fragment
inject Http as http
var status = 0
var sent = ""
let go = () => {
    http.get("https://example.com/items")
        ok res => { status = res.status }
    http.post("https://example.com/items", { name: "Ada" })
        ok res => { sent = res.body }
    http.request({ url: "https://example.com/items/1", method: "PUT",
                   headers: { authorization: "Bearer abc" }, body: { name: "Grace" },
                   timeout_ms: 5000 })
        err e => { sent = "{e.kind}: {e.message}" }
}
Button("load") => go()
Text("{status} {sent}")
```

- `http.get(url)` fetches.
- `http.post(url, body)` sends a body. A record or a list is sent as JSON, and text is
  sent as it is.
- `http.request(record)` takes a `url` and optionally `method`, `headers`, `body` and
  `timeout_ms`.

An answer is a record: `status`, `ok`, `body` (the text) and `json`. `json` is the body
parsed, a record or list, and `res.json as Forecast` is how a program reads into it as it
reads into a record it wrote. If the server says the body is JSON and it is not,
`json` is empty and `body` is intact. Answers with a status outside 200 to 299 go to
`err`, with `status` and `body` still on it, so `e.status` is there if you want to
branch on a 404.

An error's `kind` is `timeout`, `connect`, `decode`, `bad_request`, `http_status` or
`transport`. A request takes at most 30 seconds unless `timeout_ms` says otherwise, and
follows up to 10 redirects.

### Naming hosts once

A request that names only a path goes to the host named in `byard.toml`, so views do not
repeat it. A second host gets a name:

```toml
[http]
base_url = "https://api.open-meteo.com"

[http.hosts]
air = "https://air-quality-api.open-meteo.com"
geo = "https://geocoding-api.open-meteo.com"
```

Now `http.get("/v1/forecast?…")` goes to the first, and `http.get("air:/v1/air-quality?…")`
to the second. Pointing the whole app at a local mock server is one edit to the
manifest. Host names are lowercase letters, digits, `_` and `-`, starting with a letter.
A name that is not declared is an `unknown_host` error.

## Json

`Http` parses what it receives. `Json` is for JSON that came some other way:

```byld
type Pair = { a: Int }

View Main() {
    inject Json as json
    var parsed = 0
    var text = ""
    let go = () => {
        json.parse("\{\"a\": 1\}")
            ok v => { parsed = (v as Pair).a }
            err e => { text = e.message }
        json.stringify({ a: 1 })
            ok s => { text = s }
    }
    Button("parse") => go()
    Text("{parsed} {text}")
}
```

`json.parse(text)` gives a record or list, and fails with `invalid_json` on text that
is not JSON. `json.stringify(value)` gives the text.

## Timers

A timer is not a call. It is a line in a view, and it lives as long as the view does:

```byld
View Main() {
    var seconds = 0
    var revealed = false
    var beats = 0
    var live = true

    every 1s => { seconds = seconds + 1 }
    after 3s => { revealed = true }

    Column #[bg: 0x14141C, p: 28, gap: 16, width: 420] {
        Text("open for {seconds}s") #[color: 0xFFFFFF, size: 22]

        when revealed {
            Text("`after 3s` fired, and will not fire again") #[color: 0x8FD19E]
        }

        Button(live ? "Stop the scoped timer" : "Start it again") => live = !live

        when live {
            Column #[bg: 0x1E1E2A, radius: 12, p: 16, gap: 4] {
                every 500ms => { beats = beats + 1 }
                Text("scoped timer running: {beats}") #[color: 0xFFFFFF]
            }
        } else {
            Text("cancelled, `beats` is frozen at {beats}") #[color: 0x9AA0AC]
        }
    }
}
```

`every 1s => …` repeats, and `after 3s => …` runs once. Durations are `ms`, `s` and
`min`: `500ms`, `30s`, `5min`. The first `every` fires after its interval, and an
interval of zero is refused. The duration may be any expression that is a number of
milliseconds, read when the timer starts: `after wait * 1ms => …`. In `byard shot` and
`byard test` timers follow the app clock, so a `--wait 1000` or a `wait = 1000` step runs
an `after 300ms` timer, and nothing in them waits in real time.

Where you write a timer decides when it runs. At the top of a view, it runs while the
view is up. Inside a `when`, it runs while that `when` is true, stops the moment it turns
false, and starts again from nothing when it returns. There is no handle to hold and no
`stop` to forget.

A reply and a tick arrive the same way, so a timer is how a screen refreshes itself: the
forecast above asks again every five minutes, and closing the window ends it.

## The clock

`now()` is the time, as text, read at the moment it is called:

```byld
View Main() {
    var time = ""
    var log: List<Str> = []

    on mount => time = now()
    every 1s => time = now()

    Column #[gap: 8] {
        Text(time.formatDate("dddd D MMMM, HH:mm:ss"))
        Button("Note it") => log = log.push(now())
        Text(log.join("\n"))
    }
}
```

`now()` is the local date and time, `2026-11-05T14:03:12`: seconds, and no zone.
`nowUtc()` is the same instant in UTC, with a `Z`: `2026-11-05T12:03:12Z`. Both are
the text `formatDate` reads, they sort as text, and they compare with `<`, so
`now() < deadline` works. `now().slice(0, 10)` is today's date and
`now().slice(11, 16)` is `14:03`. Two values from `now()` compare with each other;
do not compare one with a value from `nowUtc()`, which is in another zone.

It answers at once. There is no `ok` arm to write and nothing to wait for, which is
why it is not a capability: a capability is for work that takes time or can fail,
and reading the clock does neither. It costs nothing until it is called, and starts
no timer.

**`now()` reads the clock once, when an action runs.** It is not a value that stays
current, so it may be called only where an action runs: a button's handler, `on mount`,
`every` and `after`, the `ok` and `err` arms of a call, and a named action
(`let stamp = () => { at = now() }`). A `let`, an attribute, a text, a `var`'s first
value and a `fn` cannot call it, and `byard check` says so:

```text
ClockOutsideAction: `now()` reads the clock once, when an action runs; to show the
time, write it to a `var` in an action, such as `every 1s => time = now()`
```

To show a time that moves, write it to a `var` from an `every`, as above. To stamp
something, call `now()` in the handler that makes it:
`Button("Receive") => movements = movements.push({ at: now(), qty: 1 })`.

### Fixing the time

A test or a picture should not depend on when it runs. `byard shot --now` fixes the
clock:

```text
byard shot --now 2026-11-05T09:00:00 -o clock.png
```

The shot then starts at that time, and `--at` advances it: the clock is the fixed time
plus the app time that has passed. A fixed clock has no zone, so `nowUtc()` is the
same time with a `Z`. Without `--now` a shot reads the real clock. In a Rust test,
`Interpreter::set_wall_clock("2026-11-05T09:00:00")` does the same, and
`set_now_ms`, which a test already calls to move animations, moves it.

## Store

The `Store` capability keeps values between runs. It is one JSON file, in the data directory your
platform gives the app, and you can open it and read it:

```byld
View Main() {
    inject Store as store

    var todos: List = []
    var draft: Str = ""
    var nextId = 0

    on mount => {
        store.get("todos", [])
            ok saved => {
                todos = saved
                nextId = saved.len
            }
    }

    Column #[bg: 0x14141C, p: 28, gap: 12, width: 480] {
        Row #[gap: 8] {
            TextField #[bind: draft, placeholder: "New task", grow: 1, height: 40, bg: 0x1E1E2A,
                        color: 0xFFFFFF, radius: 8, p: (horizontal: 12)]
            Button("Add") => {
                todos = todos.push({ id: nextId, text: draft, done: false })
                nextId = nextId + 1
                draft = ""
                store.set("todos", todos)
            }
        }
        for t in todos {
            Row #[gap: 12, align: center] {
                Text(t.text) #[color: 0xFFFFFF, grow: 1]
                Button("Remove") => {
                    todos = todos.filter(x => x.id != t.id)
                    store.set("todos", todos)
                }
            }
        }
    }
}
```

- `store.get(key, fallback)` reads a value. The second argument is what a missing key
  gives, which is what every first run of every app is. Without it you would assign
  nothing to a list.
- `store.set(key, value)` writes any value.
- `store.remove(key)` deletes one.
- `store.keys()` lists them.

Writes are atomic: a crash halfway through leaves the old file or the new one, not half
of each. A file that has been damaged loads empty, the failure is reported, and the next
write replaces it. Quitting waits for a write that is still running, so one asked for as
the app closes is kept.

A [`store` declaration](language-reference.md#stores) with `persist` keeps its fields in
this same file, under the key it names, and needs no `get` or `set`.

The file belongs to the app by its *identity*. Under `byard dev` that is the project's
name. In a shipped app it is the executable's name, or the `app_id` you set in Rust, never
the name of the entry file. See [the Rust half](rust-app.md).

## System

`System` is the window's way out: open a link, show a file where the file manager is,
and ask for a file or a folder with the platform's own panel.

`System` is opt-in, so an app that never uses it carries none of its code. Add the feature to
the app's `Cargo.toml`:

```toml
byard = { version = "0.1", features = ["system"] }
```

Without it, `openUrl` and `reveal` still work, and every method that needs the platform's
panels, notifications, dock or taskbar or the single-instance forwarding of `on open` answers
`err` with kind `unsupported`. The `byard` command always has the feature, so `byard run`
and `byard dev` work with every app.

```byld
View Main() {
    inject System as system
    var picked = "none"

    Column #[gap: 8] {
        Text(picked)
        Button("Open the guide") => system.openUrl("https://byard.dev")
        Button("Show in the file manager") => system.reveal("/tmp")
        Button("Pick a file") => {
            system.openFile({ title: "Open", multiple: true })
                ok paths => { picked = paths.join(", ") }
                err e => { picked = e.kind }
        }
        Button("Save as") => {
            system.saveFile({ name: "note.txt", types: ["txt"] })
                ok path => { picked = path ?? "cancelled" }
        }
        Button("Pick a folder") => {
            system.pickFolder()
                ok folder => { picked = folder ?? "cancelled" }
        }
        Button("Download done") => {
            system.notify({ title: "Download complete", body: "report.pdf", id: "dl-1" })
        }
        Button("Half way") => system.progress(0.5)
    }

    on notification_click(id) => { picked = "clicked {id}" }
}
```

- `system.openUrl(url)` opens `http` and `https` with the platform's handler. Any other
  scheme is refused unless `byard.toml` lists it:

  ```toml
  [system]
  open_schemes = ["mailto", "myapp"]
  ```

  That is what keeps a page or a message the app shows from making it open `file:` or a
  custom scheme the app never agreed to.
- `system.reveal(path)` selects the file in the file manager. On Linux, where none answers,
  it opens the folder the file is in.
- `system.openFile(opts)` answers with a `List<Str>`, empty when the panel was cancelled.
- `system.saveFile(opts)` and `system.pickFolder(opts)` answer with a `Str?`, none when
  cancelled.

`opts` is a record: `title`, `directory`, `name`, `types` (extensions) and `multiple`.
The panels are the native ones, and they never block the view: the answer arrives in the
`ok` arm like any other capability reply. An app built without the `system`
feature answers `err` with kind `unsupported`.

- `system.notify(n)` posts a notification, `n` being `{ title, body?, id? }`. The first one
  asks the user for permission; a refusal answers `err` with kind `denied`. Clicking the
  notification brings the app forward and runs every mounted `on notification_click(id)`
  with the `id` it was posted with, also when the click is what started the app again.
  Notifications need a bundle identity: on macOS a bundled app, on Windows the application
  id `byard bundle` registers. Under `byard dev` they are written to standard error with a
  note saying why instead.
- `system.badge(text)` sets the dock badge on macOS or the taskbar badge on Windows; an
  empty string or none clears it.
- `system.progress(fraction?)` sets a progress indicator from 0 to 1 on the same dock or
  taskbar; none clears it.

A dock or taskbar badge and progress have no equivalent on the free desktop: on Linux they
answer `err` with kind `unsupported`.

In `byard test`, a panel is answered by a script instead of a person:

```toml
[[test]]
name = "picking a file fills the field"
steps = [
  { answer_dialog = ["/tmp/a.txt", "/tmp/b.txt"] },
  { tap = "Button \"Pick a file\"" },
]
expect = "/tmp/a.txt, /tmp/b.txt"
```

`answer_dialog` takes the paths the next panel picks; an empty list is a cancel.

## Your own capabilities

`Http`, `Json`, `Store`, `System` and `Timer` are reserved names. An app cannot provide a Rust
controller under one of them, so `inject Http as http` means the same in every project.
`Timer` is reserved and is not a capability: timers are the `every` and `after` lines,
and there is nothing to inject.
For anything else, such as a database, auth, a device, write a controller. The next
chapters show how.
