# Controllers

You reach for Rust when byld does not do what you need: a database, a file the app
owns, a device, a library with no byld equivalent. A *controller* is a Rust struct a
view can call. This chapter builds one, calls it from a view, and covers what crosses
between them.

The `byard` crate is what an app depends on. Controllers are `async`, so an app that
sleeps or does I/O in one also wants `tokio`:

```toml
[package]
name = "greeter"
version = "0.1.0"
edition = "2024"

[dependencies]
byard = "0.1"
tokio = { version = "1", features = ["time"] }
```

## A controller

```rust,ignore,excerpt
use byard::bridge::HostValue;

/// A greeter that takes its time, standing in for a network round trip.
#[byard::byard_controller]
#[derive(Clone)]
struct Greeter {
    /// Prepended to every greeting, so the view can show that the *controller*
    /// produced the answer and not the view itself.
    prefix: String,
}

#[byard::byard_controller]
impl Greeter {
    /// Greets `name` after a deliberate delay.
    async fn greet(&self, name: String) -> Result<HostValue, HostValue> {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        if name.trim().is_empty() {
            return Err(HostValue::Record(vec![
                ("kind".into(), HostValue::Str("empty_name".into())),
                ("message".into(), HostValue::Str("type a name first".into())),
            ]));
        }
        Ok(HostValue::Record(vec![
            (
                "text".into(),
                HostValue::Str(format!("{}, {name}!", self.prefix)),
            ),
            (
                "length".into(),
                HostValue::Int(i64::try_from(name.chars().count()).unwrap_or(i64::MAX)),
            ),
        ]))
    }
}
```

That is the whole controller. Two things to notice.

`#[byard::byard_controller]` goes on the struct, and again on its `impl`. On the struct
it records the field names. On the `impl` it generates the glue that lets a view call
each `async fn` by name. The struct must be `Clone`, because each call runs on its own
copy.

Every method of that `impl` that takes `&self` becomes a method a view can call, whether
it is `async` or not. A synchronous one runs on the same pool when it is called, so keep it
short. A method that returns `Result<T, E>` has its two sides become the view's `ok` and
`err` arms, and one that returns anything else always succeeds.

What the macro does with the other functions of the block:

| In the `impl` | The macro |
|---------------|-----------|
| `fn f(&self, …)` or `async fn f(&self, …)` | exposes it |
| `fn new() -> Self`, `fn with(self, …)` | leaves it alone, it is ordinary Rust |
| `fn f(&mut self)` or `async fn f(&mut self)` | refuses, naming the reason |
| `async fn f()` or `async fn f(self)` | refuses, it cannot be called |
| a method with type parameters | refuses |

`&mut self` is refused because each call runs on a copy of the controller, so a change to it
would be lost. Keep state that must change behind an `Arc<Mutex<…>>`, or in a field that is
one. Helpers that take `&self` and are not meant for views go in a plain `impl` block,
because everything in this one is a method a view can call.

### Names

A method in byld is camelCase (`toLower`, `sortBy`, `formatDate`), and Rust spells functions
in snake_case, so the macro translates: `async fn export_csv(&self)` is `room.exportCsv(...)`
in a view. The Rust name is unchanged, and a name of one word (`greet`) is the same in
both. Calling the Rust spelling from a view is an error that names the camelCase one.

When the automatic name is wrong, give the method the one you want (here `dataPath` would
be the automatic one). It is then the only name:

```rust,ignore,excerpt
#[byard::byard_controller]
impl Notes {
    #[byard(rename = "where")]
    fn data_path(&self) -> String {
        byard::data_dir(APP_ID).display().to_string()
    }
}
```

## Registering it

The app gives its controllers to the engine when it starts:

```rust,ignore,excerpt
fn main() -> Result<(), byard::ByardError> {
    byard::App::new(env!("CARGO_MANIFEST_DIR"))
        .title("Byard, controller demo")
        .provide(Greeter {
            prefix: "Hello".to_string(),
        })
        .run()
}
```

`provide` registers one controller. The name a view uses is the struct's name. The rest
of `App` is in [the next chapters](rust-app.md).

## Calling it from a view

```byld,ignore
// Until you generate the descriptor, expect a warning for Greeter.
View Main() {
    inject Greeter as greeter

    var name: Str = "world"
    var answer: Str = ""
    var detail: Str = ""

    Column #[bg: 0x14141C, p: 32, gap: 20, width: 640] {
        TextField #[bind: name, placeholder: "who to greet…", grow: 1]
        Button("Greet") #[bg: 0x477A96, radius: 10, color: 0xFFFFFF]
            => {
                answer = ""
                greeter.greet(name)
                    ok reply => {
                        answer = reply.text
                        detail = "the controller counted {reply.length} characters"
                    }
                    err e => {
                        answer = e.message
                        detail = "kind: {e.kind}"
                    }
            }
        Text("{answer}") #[color: 0xFFFFFF, size: 20]
        Text("{detail}") #[color: 0x9AA0AC, size: 13]
    }
}
```

`inject Greeter as greeter` resolves the controller the app registered, and
`greeter.greet(name)` calls it. The call does not block. It converts its arguments, hands
them to the thread pool and returns, so the window keeps drawing and dragging for the
half second the controller takes. The reply comes back on the logic thread and runs
`ok` or `err`, which write `var`s, and the screen follows.

This example has no controller file yet. What it does
is tell you so:

```byld,fails
View Main() {
    inject Greeter as greeter
    var answer = ""
    Button("Greet") => greeter.greet("Ada")
        ok reply => { answer = reply.text }
    Text(answer)
}
```

```diagnostic
warning[UncheckableInject]: `Greeter` is not an ambient value here
```

A warning does not fail the check. It says the calls through `greeter` could not be
verified, because they depend on Rust the checker has not linked. A call to a capability
the engine provides, `Http`, `Json`, `Store` and `System`, is checked, and a misspelt method or
the wrong number of arguments is an error:

```byld,fails
View Main() {
    inject Http as http
    Button("Load") => { http.gett("/items") }
}
```

```diagnostic
error[UnknownMethod]: `Http` has no method `gett` (did you mean `get`?)
```

Without a descriptor the app checks the call when it runs: a method it does not have, and
arguments that do not fit, answer the `err` arm.

## Streams

A call answers once. When Rust has values that keep coming (a download's bytes, a web
page's title, a socket's messages), the method returns a *stream* instead. It is written
like any other method, with a stream as its return type:

```rust,ignore,excerpt
    /// Counts down from `from` to zero, one value every 150 ms, as a stream.
    ///
    /// A stream is a method that produces values over time instead of one
    /// answer. The view writes `each n => …` for each value and `done => …`
    /// for the end; when the view goes away, this future is dropped and the
    /// `send` below fails.
    fn countdown(&self, from: i64) -> impl byard::Stream<Item = i64> {
        byard::feed(move |tx| async move {
            for n in (0..=from).rev() {
                if tx.send(n).await.is_err() {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            }
        })
    }
```

`byard::Stream` is the stream trait, re-exported so an app needs no dependency of its own,
and `byard::feed` builds one from a closure that pushes items. The closure gets a
`byard::Sender`; `send` waits while the queue is full, so a producer cannot run away with
memory, and returns an error once the view that was reading has gone, which is the signal
to stop. A method may also return any stream it likes, `impl byard::Stream<Item = T>`, and
`Result<impl Stream<…>, E>` to fail before the first item.

The view writes the call it would write for a one-shot method, with `each` and `done`
instead of `ok` and `err`:

```byld,fails
View Main() {
    inject Greeter as greeter
    var count = 0
    var message = ""
    on mount => {
        greeter.countdown(5)
            each n => { count = n }
            done => { count = 0 }
            err e => { message = "{e}" }
    }
    Text("{count} {message}")
}
```

```diagnostic
warning[UncheckableInject]: `Greeter` is not an ambient value here
```

`each n => …` runs once per item, in the order they were sent, with the item bound to `n`.
`done => …` runs once when the stream ends, and `err e => …` if it fails. All three are
optional. The subscription belongs to the block it is written in, as a timer does: when
that block unmounts, the stream is dropped and its producer sees the closed sender.

A stream that changes faster than the screen can show it needs only its newest value
(progress, a title, a cursor): mark the method `#[byard(latest)]` and the items of one
tick are coalesced to the last. Without it every item is kept, up to the queue bound, so
a log or a chat loses nothing.

## Reads and writes

By default a call with arms is cancelled when its block unmounts, when `latest` at the
same call site replaces it, or when the view reloads. Cancellation drops the future at
its next suspension point. A call without arms keeps running when its block goes away,
unless you used `latest`.

For a method that answers once, you can make one of two promises.

- Mark a lookup `#[byard(read)]` if it changes nothing. It follows the same cancellation
  rules, and the app drops it on quit without waiting for the answer.
- Mark a write `#[byard(complete)]` if it needs to finish. All such writes on one
  controller run one at a time in the order the views called them, even across different
  methods. If you save a note twice, the second save starts after the first finishes.
  Unmounting, `latest` and reloading discard the answer but leave the write running or
  waiting for its turn. Other calls and other controllers can still run.

Both marks work in every edition. Neither applies to a stream. To know whether a write
succeeded, read its `ok` arm. A write can still fail or run out of time on quit.

## What crosses

Arguments and replies cross as a `HostValue`, which owns only plain data and can be sent
between threads:

```rust,ignore,excerpt
pub enum HostValue {
    Unit,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    List(Vec<HostValue>),
    Record(Vec<(String, HostValue)>),
    Bytes(Bytes),
}
```

A byld number becomes `Int` or `Float`, text becomes `Str`, a list becomes `List`, a record
becomes `Record`. Only legacy calls turn a tuple into a `List`. A `Record` arrives in a view as a record,
so `reply.text` reads its `text` field. `Bytes` is for pictures and file contents given to
a native view, and byld reads it as nothing.

A method's parameters are converted for you. The types that convert are `bool`,
`String`, `f64`, `f32`, `i8`, `i16`, `i32`, `i64`, `u8`, `u16`, `u32`, `u64`, `usize`,
`std::time::Duration`, `(f32, f32)`, `Vec<T>`, `BTreeSet<T>`, `HashSet<T>`, `BTreeMap<String, V>`,
`HashMap<String, V>` and `Option<T>` of any of them, `()`, and `HostValue` itself, which takes
whatever was sent. Nested optionals (`Option<Option<T>>`, or `T??`) are a compile error, because
byld has one `none` and cannot tell `Some(None)` from `None`.
The same types convert back out as return values.

### Which conversions apply

A call uses the edition of the file that contains it, including inside a dependency.
Through 2026, or without a controller file, conversion is lenient about shape. A value of
the wrong shape gives the type's empty value (`0`, `""`, an empty list, `None`) and never a
panic, because the arguments are user data.

Even a legacy call refuses two mistakes before running the method.

- **A number its type cannot hold**: 300 for a `u8`, or -1 for a `u32`. A fraction is cut off
  first, so 255.9 is a `u8`.
- **The wrong number of arguments.** The last parameters may be left out when they are an
  `Option`, and are then `None`. Every other one has to be given.

The call answers its `err` arm with a record whose `kind` is `"bad_argument"`. Its `message`
names the method and the argument (`` `setVolume` cannot take its argument `level`: 300 is not
a `u8`, which goes from 0 to 255 ``), and its `path` says where the value is: `level`,
`size.width` inside a record, `levels[2]` inside a list.

From edition 2027, calls with a controller file and calls to built-in capabilities check
arguments before the method runs and replies before the view reads them. Use a record
for a tuple or an angle. A color crosses as an integer. An integer can become a float,
rounding past 2^53, but even `3.0` cannot become an integer. Finite numbers must stay
finite when rounded to `f32`. NaNs share one representation and negative zero survives.
A `u64` or `usize` reply must fit a signed 64-bit integer. Text keeps its UTF-8 bytes,
including embedded NULs.

Each call can send up to 16 MiB of arguments together. Each reply or stream item gets
its own 16 MiB. Count eight bytes per value including containers, plus the bytes of text.
Nesting stops at 32 levels. One controller can have 1,024 calls in flight per app.

In these calls `err e` always has `e.kind` and `e.message`. A string failure has kind
`failed`. When moving to 2027, `byard fix` rewrites `"{e}"` to `"{e.message}"` for
methods declared to fail with text.

| Kind | Meaning |
| --- | --- |
| `bad_argument`, `bad_reply` | The value at `path` failed its declared type. |
| `shape` | An `as Type` check failed at `path`. |
| `too_large` | A message exceeded the depth or size limit. A stream ends on this error. |
| `busy` | The controller has no free call slot. |
| `unregistered`, `unknown_method` | The handle or method is missing. |
| `not_a_stream`, `not_a_future` | The arms require another kind of method. |
| `panicked`, `timed_out` | The method panicked or passed its deadline. |
| `disconnected`, `incompatible` | Reserved for controllers in another process. |

### A struct is a record

A struct with named fields crosses as a record, field for field, when it derives the two
conversions. `FromHostValue` reads one from a record, for an argument, `IntoHostValue`
writes one, for a reply, and `HostValue` derives both:

```rust,ignore,excerpt
#[derive(Debug, Clone, PartialEq, byard::FromHostValue, byard::IntoHostValue)]
struct Address {
    street: String,
    zip: Option<String>,
}

#[derive(Debug, Clone, PartialEq, byard::HostValue)]
struct Customer {
    name: String,
    age: i64,
    address: Address,
    tags: Vec<String>,
    #[host(rename = "isVip")]
    vip: bool,
}
```

A struct can hold another one, recursive records through `Option<Box<Self>>` or `Vec<Self>`,
and `Vec`, sets, maps and `Option` of them. A view sends it as a record
literal and reads a reply's fields by name, `reply.address.street`. In a checked 2027 call a missing required field,
`none` in its place, or the wrong field type fails the call. Extra fields are ignored.
Use `Option` for a field that may be absent. Legacy calls supply empty defaults. A number a field's type cannot hold refuses the call, as in an
argument. A field keeps the name it was given, because it is data: a
`unit_price` is `unit_price` in the record, the same as in the struct's JSON.
`#[host(rename = "…")]` gives it another name, used exactly as written, and a generic struct converts when its type
parameters do.

### Enums and errors

An `enum` with unit or named-field variants can also derive `FromHostValue`, `IntoHostValue`
and `HostValue`. Variant names convert to camelCase (`InProgress` becomes `inProgress`), and
`#[host(rename = "…")]` overrides a variant or field name:

```rust,ignore
#[derive(Debug, Clone, byard::HostValue)]
enum Status {
    Draft,
    InProgress { percent: u8 },
    #[host(rename = "done")]
    Finished,
}
```

A value that does not match any variant is refused by `try_from_host` with a `HostValueError`.
Hand-written implementations of `FromHostValue` or `IntoHostValue` (and `HostValue` itself)
record their type as `Any` in a controller's descriptor.

For the `Err` side of a `Result`, derive `HostError` on an enum. Each variant becomes an error
record with a snake_case `kind` (overridable with `#[host(rename = "…")]`), a formatted
`message` from `#[host(message = "…")]` (which can interpolate the variant's fields as `format!`
does), and any extra named fields:

```rust,ignore
#[derive(Debug, byard::HostError)]
enum NoteError {
    #[host(message = "note `{id}` was not found")]
    NotFound { id: String },
    #[host(message = "disk is full")]
    DiskFull,
}
```

`#[derive(HostError)]` enforces three rules at compile time:

- Variants may not declare fields named `kind` or `message`, because the derive supplies both.
- Variant kinds may not collide with the thirteen kinds Byard reserves for itself
  (`bad_argument`, `bad_reply`, `busy`, `disconnected`, `incompatible`, `not_a_future`,
  `not_a_stream`, `panicked`, `shape`, `timed_out`, `too_large`, `unknown_method` and
  `unregistered`).
- When two variants share a field name, both must give it the same type.

Reply with a record when a view needs several things, built from `HostValue::Record` or a
derived struct. The fields `kind` and `message` are what a view expects of an error, which is
what `HostError` and the engine's own capabilities send.

## Controller descriptors

`#[byard::byard_controller]` builds a static description of every controller it expands: its
methods, parameter, result and error types, `needs`, `version`, doc comments, `format` version
and a content `digest`. Writing that description to `controllers/<Name>.json` records the
contract between the Rust half and the views.

### Annotating a controller

On the `impl` block, `#[byard_controller]` accepts two optional arguments:

```rust,ignore
#[byard::byard_controller(needs("files", "network"), version = 2)]
impl Syncer {
    #[byard(read)]
    async fn status(&self) -> Status { /* … */ }

    #[byard(state)]
    fn progress(&self) -> impl byard::Stream<Item = u8> { /* … */ }
}
```

- `needs("…")` declares what the controller touches outside the app. The allowed names are
  `devices`, `files`, `network` and `processes`. It is a statement recorded in the descriptor,
  not a sandbox.
- `version = N` sets the controller's contract version (default `1`; `0` is refused). Bump it
  when a semantic change is not visible in the method signatures alone.
- The mode of a method is recorded too: [`read` or `complete`](#reads-and-writes) for one that
  answers once, `latest` or `state` for a stream. `state` is a `latest` stream that starts with
  its current value. Nothing checks yet that the first value arrives.
  Marking a stream `#[byard(complete)]` is a compile error.
- `#[byard(deadline = "30s")]` gives a method 30 seconds from its first poll. Use a
  positive whole number with `ms`, `s`, `m` or `h`. By default there is no deadline.
  The limit covers the whole stream. On expiry the call fails with `timed_out`.
  A `complete` write keeps running and holds its place in the queue. Its late reply
  is ignored. Other calls are cancelled. A synchronous poll cannot be interrupted.

### Generating and checking descriptors

Run [`byard controllers`](cli-reference.md#byard-controllers) to write or update
`controllers/<Name>.json` in the project directory, and `byard controllers --check` in CI to
fail without writing if any descriptor is missing or out of date.

Under the hood, the command builds and runs the project's Rust binary in debug mode with
`BYARD_DESCRIBE` set to a directory. In debug builds only, `App::run` and `App::shot` check
`BYARD_DESCRIBE`, write every described controller's JSON into that directory, and return `Ok(())`
before starting the engine, opening a window or running any controller method.

Commit the files alongside `byard.toml`. Each package uses its own directory. After
`inject Stock as stock`, type `stock.` for methods. Hover for the documentation,
open the definition to see the JSON, or type `(` for parameter help. Changes on disk
are picked up on the next check.

The checker reads the types of `ok` and `each` bindings. A reply with more fields
than your view needs can fill a local record if all its fields fit. Declare that
record in Byld yourself. A descriptor does not introduce names into your file.
An `Any` result can still be read with `as Type`.

An error record has `kind: Str`, `message: Str` and optional fields for the
different failures. For example, read the quantity with `e.left ?? 0`. A Rust
string error is text through 2026 and is checked as a record with kind `failed`
from 2027.

| Diagnostic | What to check |
| --- | --- |
| `UnknownControllerMethod` | Use the suggested method or regenerate the descriptor. |
| `ArityMismatch` | Only a final optional argument may be omitted. |
| `ArgumentTypeMismatch` | Check the argument, its record fields and integer range. |
| `NotAStream`, `StreamNeedsEach` | Use `ok` for one answer and `each` for a stream. |
| `TypeMismatch`, `UnknownField` | Check the reply's fields, assignment or cast. |
| `UnknownErrorKind` | Check the spelling in a comparison with `e.kind`. |
| `UncheckableInject` | Run `byard controllers` if the controller has a descriptor. |

Preview `answer` clauses use the same method, argument and reply types. A pattern
`_` matches any value in its position. Write `items([…])` for a stream.
The new checks warn through edition 2026 and become errors in 2027, using the
edition of the file containing the call. The last two rows always warn.

### Startup contract comparison

When a project (or one of its packages) has a `controllers/` directory, `App::run` and
`App::shot` compare each provided controller against its `controllers/<Name>.json` before the
views start. A project with no `controllers/` directory behaves as before.

- If the descriptor's `digest` matches the controller's own digest, the check passes immediately.
- Otherwise, Byard runs a structural comparison over `version` and every method the views
  actually call (uncalled methods are ignored): parameter counts, names, ranges and optionality,
  record fields, enum cases, method modes, and error kinds.
- If anything would break the views, startup fails with a registration error naming the
  controller, each incompatibility and the view call sites:

```text
the controller `Greeter` is not the one the views were written for
  greet: parameter `name` is no longer optional
         called at src/main.byd:14:9
help: run `byard controllers`, then `byard check`
```

Regenerate the descriptors with `byard controllers` after changing a Rust controller's
interface.

## Running a controller in another process

A controller does not have to be linked into the app. A program in any language can serve
the same controller boundary over standard input and output when declared under
`[controllers.<Name>]` in `byard.toml`:

```toml
[controllers.Search]
run = ["./bin/search-controller", "--index", "data/index"]
start = "first"
watch = ["bin/search-controller"]
```

- `run` is the program and its arguments, started in the project directory with no shell.
- `start` is `"first"` (the default) or `"lazy"`. With `"first"`, the window waits up to
  5 seconds for the process's `hello` and startup contract comparison before the views
  start. With `"lazy"`, the process starts on the first call to it, and that call answers
  with `incompatible` if its descriptor does not fit what the views expect.
- `watch` lists paths whose change restarts the process under `byard dev`. When omitted,
  it defaults to the directory of the program in `run` whenever that path lies inside the
  project.

A controller name cannot appear in both `[controllers]` and `App::provide`; registering the
same name in both places fails at startup.

### Descriptors and the `process-controllers` feature

[`byard controllers`](cli-reference.md#byard-controllers) starts each configured process,
reads its descriptor from `hello`, writes `controllers/<Name>.json`, and closes it. This
works even in a project with no `Cargo.toml`. `byard controllers --check` verifies that
the committed descriptor files match without writing.

A Rust app whose `byard.toml` declares `[controllers]` must enable the opt-in
`process-controllers` feature on `byard`:

```toml
[dependencies]
byard = { version = "0.1", features = ["process-controllers"] }
```

Apps with no `[controllers]` table do not enable the feature and link none of the process
runtime.

### Development loop and previews

`byard dev` starts configured process controllers alongside the app. When a watched path
changes, only that controller restarts: views keep their `var`s, and open `state` streams
reopen automatically. Editing a `.byd` file reloads the views without restarting the
controller process.

Previews (`byard shot --preview`, `byard test` and `App::shot` with a preview) never start
a process controller; preview `answer` clauses stand in for its calls as they do for an
in-process controller.

### Channel and lifecycle

The app and a process controller speak UTF-8 JSON lines on `stdin` and `stdout`, with a
64 MiB limit per line; the child's `stderr` is copied to the app's log.

- **Handshake.** Both sides exchange `hello` messages and negotiate a `[major, minor]`
  protocol version before any call runs.
- **Backpressure and limits.** Streams use credit-based backpressure: 64 credits for plain
  streams and 1 for `latest` and `state` streams. Values are limited to 32 levels of
  nesting and 16 MiB, with at most 1,024 calls and streams in flight at once. The outbound
  queue is bounded; a call placed while it is full fails with `busy`.
- **Shutdown.** When the app exits, it sends `bye`, closes the process's `stdin`, and
  kills the process if it has not exited after 1 second.
- **Crashes and restarts.** If a process exits unexpectedly, waiting calls and plain
  streams receive `disconnected`, and calls placed while it is down receive `disconnected`
  immediately. No call is ever sent twice. The host restarts the process after 250 ms,
  1 s, and 4 s; on a fourth exit within a minute it stays down until the app restarts (or
  a watched file changes in `byard dev`). Once the process is back, open `state` streams
  reopen automatically under their own id.

Per-method deadlines (`#[byard(deadline)]`) and edition 2027 strict in-process value rules
are separate changes; `#[byard(deadline)]` is not accepted by the macro yet.

## The app's data directory

An app keeps its saved data in one directory, the one `Store` writes its file in.
`byard::data_dir(app_id)` returns it, so a controller that writes a file of its own puts it
beside the store and the two cannot drift apart. It needs only the identity, not an `App`, so
a controller can call it before `App::run`. The identity is the one
[`app_id`](rust-app.md#app_id) sets, or the executable's name when none is set; under
`byard dev` it is the project's name.

```rust,ignore,excerpt
const APP_ID: &str = "dev.byard.controller-demo";

#[byard::byard_controller]
#[derive(Clone)]
struct Notes;

#[byard::byard_controller]
impl Notes {
    fn save_note(&self, text: String) -> Result<String, String> {
        let dir = byard::data_dir(APP_ID);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let path = dir.join("note.txt");
        std::fs::write(&path, text).map_err(|e| e.to_string())?;
        Ok(path.display().to_string())
    }
}
```

A view calls it as `notes.saveNote(text)`, and the app gives the same constant to
`.app_id(APP_ID)`.

The directory is not created for you; `Store` creates it on its first write. Pass the same
identity to `app_id` and to `data_dir`, a constant being the simplest way to do it.

## Rules of the boundary

- **Never block.** A controller runs on the async pool, a synchronous method included. Sleep
  with `tokio::time::sleep`, never `std::thread::sleep`, and keep long synchronous work out
  of it. Blocking a worker
  is a smaller version of the mistake of blocking the window.
- **An error nobody handles is told.** A call with no `err` arm that fails is reported as
  [`ControllerCallFailed`](errors.md) at the call, whether it has an
  `ok` arm or no arms at all. Write `err e => {}` on one that may fail and does not matter.
- **Calls ready to run on one controller start in order.** What a method does before its first
  `.await`, all of it for a synchronous one, is done before the next call's method begins,
  so `notes.add("a")` and `notes.add("b")` in one action add in that order. From its first
  `.await` on, a call overlaps with the others. So does a method that breaks the first rule
  and keeps its thread for more than 50 ms: the next call no longer waits for it. A queued
  `complete` call joins this order when the previous write finishes. A stream starts in order
  with its controller's calls, and what it does before its first `.await` or item counts. Two
  controllers do not wait for each other.
- **Quitting waits up to two seconds in total** for ordinary calls and `complete`
  writes, including queued ones. Reads and streams get no such wait. A hand-written
  controller can implement `abandoned_on_exit` for reads and `completes_on_unmount`
  for writes. Put the work inside the returned future. The dispatcher still calls
  `invoke` on the logic thread when the view places the call.
- **A reply belongs to the logic thread.** The `ok` and `err` arms run there, so they may
  write any `var` of the view that made the call.
- **Calling an unknown method is an error reply**, never a panic. Calling a method by its
  Rust name, `export_csv`, is one too, and it says to write `exportCsv`.
- **A method that panics is an error reply.** Its `err` arm gets a record whose `kind` is
  `"panicked"` and whose `message` names the method and says what the panic said, before or
  after an `.await`, and in a stream as well, after the items it had already sent. The pool
  and the other calls go on. (An app built with `panic = "abort"` ends at the panic, as any
  Rust program does.)
- **Five names are taken.** `Http`, `Json`, `Store`, `System` and `Timer` are reserved for the
  engine's own capabilities. `App::provide` rejects a controller named one of them and
  `run` fails saying so. Name yours something else.

## When a controller is the wrong tool

If the work is a request to a server that sends JSON, `Http` already does it, with no
Rust. Reach for a controller when you need a library, a secret that must not live in a
`.byd` file, or a result computed off the logic thread. The same boundary is how a
[native view](rust-native-views.md) asks for data.

## Reaching a window

A controller runs on the async pool, and the window it is drawn in belongs to the
platform's thread, so a controller that needs the window's handle does not have it. `byard::on_main`
hands a closure to the thread that owns the window, waits for it, and answers with a
future, so a call that asks for a handle is a call that gets one:

```rust,ignore,excerpt
let has_window = byard::on_main(|windows| {
    windows
        .get("settings")
        .and_then(|window| window.window_handle().ok())
        .is_some()
})
.await;
```

The closure gets the `Windows` a host builds for one call, and looks one up by the `as`
name a view gave its window, or by `"main"` for the one window a program with no `Window`
has. A panel is a surface too, so a program with panels finds each by its `as` name. The
context it finds borrows that window for the call, so it cannot be kept: use it inside the
closure, and hand back owned data about it.

A view registered with `App::window_view` is told its `WindowContext` when the window is
made, and told the window is going before it is dropped. It implements `byard::WindowView`
and takes the window's `raw_window_handle` and `raw_display_handle` through
`byard::WindowContext`, for the call it is used in.

The context is `!Send` and `!Sync`, so it cannot cross a thread, and it checks the thread
it was made on: a call answered from another thread gets `HandleError::Unavailable`. A view
is told of the window going while the window is still there, so a handle it held never
dangles.
