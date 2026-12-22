# RFC-0070: Streams from Rust, cancellation, waking the app, and commands on an element

- **Status:** Accepted, amended by RFC-0080 (calls with no arms, `complete`)
- **Author(s):** Briany4717
- **Created:** 2026-12-07
- **Last updated:** 2026-12-07
- **Depends on:** RFC-0004 (the tick, structural effects), RFC-0028 (controller
  calls, the continuation table, the io-result drain), RFC-0029 (the frame waker,
  wait mode), RFC-0039 (native views), RFC-0046 (idle wakes budget).
- **Amended by:** [erratum `0028-erratum-calls-that-fail-and-start-order.md`](0028-erratum-calls-that-fail-and-start-order.md)
  (streams start in order with the calls around them, `complete` is not for a stream, and a
  call with no arms is not cancelled).
- **Issues:** #579, #580, #581.

> **Placement:** `docs/rfcs/0070-streams-wake-and-commands.md`

---

## Summary

Three missing pieces of the boundary between byld and Rust, all needed the moment
Rust holds something that changes on its own (a web page, a download, a socket):

1. **Streams.** A controller method can return a stream, and a view handles each item
   in an `each` arm on the logic thread. A stream belongs to the block that started it
   and ends with it.
2. **Cancellation.** A call or a stream whose block unmounts is cancelled: its future
   is dropped. A call marked `latest` cancels the previous call from the same place.
3. **Waking.** `byard::Wake`, a `Send` handle that asks for a frame, or for one native
   view to render again, from any thread.
4. **Commands.** Methods on a native or platform view that byld calls through the
   element's name: `page.goBack()`.

## Motivation

RFC-0028 made a call one request and one answer. That is right for a fetch and wrong
for everything that keeps producing values:

- A web view's title, URL, load progress and favicon change while the user reads.
  With one-shot calls the view polls them with `every 200ms`, which wakes the logic
  thread five times a second forever (RFC-0046 holds idle wakes at 0) and still
  shows the change late.
- A download, a file watcher, a WebSocket, a sensor, a long computation reporting
  progress: the same.
- A call nobody is waiting for keeps running. The guide teaches a guard in the arm
  for searches ("Late answers"), which drops the stale answer but still pays for the
  request; a screen that unmounts with ten requests in flight pays for all ten.
- `RenderCtx::request_repaint` is the only way a native view asks for a frame, and it
  is only reachable inside `render`. A decoder thread that finished a frame cannot
  say so. The primitive exists (`relay::FrameWaker`), internal.
- A native view is driven by props and reports through events. "Go back", "reload",
  "find this text", "seek to 1:20" are neither; writing them as a counter prop
  (`reload_count: n`) is the workaround every app would invent.

## Guide-level explanation

### A stream

```rust
#[byard::byard_controller]
impl Downloads {
    /// Bytes received so far, as they arrive; ends when the file is complete.
    fn progress(&self, id: i64) -> impl byard::Stream<Item = Progress> {
        byard::feed(move |tx| async move {
            while let Some(p) = next_chunk(id).await {
                if tx.send(p).await.is_err() { return }   // the view went away
            }
        })
    }
}
```

```
View Download(id: Int) {
    inject Downloads as downloads
    var received = 0
    var done = false

    on mount => downloads.progress(id)
        each p => { received = p.bytes }
        done => { done = true }
        err e => { done = true }

    Text(done ? "done" : "{received} bytes")
}
```

`each` runs once per item, `done` once when the stream ends, `err` once if it fails;
all three are optional. When `Download` unmounts, the stream is cancelled: the
`feed` closure's `tx.send` returns an error and its future is dropped.

### A call that replaces the previous one

```
TextField #[bind: query, input(q) => latest places.search(q) ok r => { found = r }]
```

`latest` before a call means: if a call from this same place is still running, cancel
it. Typing "berlin" starts six searches and keeps one.

### Waking from another thread

```rust
fn attach(&mut self, cx: &AttachCtx<'_>) {
    let wake = cx.wake();
    std::thread::spawn(move || loop {
        decode_next_frame();
        wake.view();            // render this view again in the next frame
    });
}
```

### Commands

```rust
#[byard::commands]
impl WebView {
    #[command] fn go_back(&mut self) -> bool { /* … */ }
    #[command] fn find(&mut self, text: String) -> Result<i64, String> { /* … */ }
}
```

```toml
[platform_views.WebView.commands]
goBack = { returns = "bool" }
find = { args = ["str"], returns = "int" }
```

```
WebView #[url: address] as page
Button("Back") => page.goBack()
Button("Find") => page.find(query) ok n => { matches = n } err e => { matches = 0 }
```

## Reference-level explanation

### 1. Streams

**Rust.** A controller method may return any `impl futures_core::Stream<Item = T> +
Send + 'static` where `T: IntoHostValue`, or `Result<impl Stream<…>, E>` to fail before
the first item. `byard::Stream` re-exports `futures_core::Stream` (already in the build
through `reqwest` and `hyper`, which the `Http` capability uses, so no new crate enters it). `byard::feed(|tx| async move { … })`
builds one from a closure and a bounded sender for code that pushes rather than yields.
An item of `Result<T, E>` is a stream that may fail: the first `Err` runs `err` and ends
it.

**Grammar.** RFC-0028's `result_arms` gains two arms, valid after a call in action
position:

```
result_arms := ( "each" IDENT action )? ( "done" action )? ( "ok" IDENT action )? ( "err" IDENT action )?
```

`each` and `done` are contextual words, like `ok` and `err` (no new keyword). A call
with `each` or `done` must name a method that returns a stream; the macro records
which methods do in the controller's descriptor, and the engine's own capabilities
declare theirs, so `byard check` reports `NotAStream` for a one-shot method given
`each`, and `StreamNeedsEach` for a stream method given `ok` (a stream has no single
answer). For a controller the checker cannot see, the run time reports the same error
as an `err` reply.

**Dispatch.** RFC-0028's continuation table entry becomes multi-shot for a stream:
`Continuation::Stream { each, done, err, owner }`. The pool task polls the stream and
sends `StreamItem { id, value }`, then `StreamEnd { id }` or `StreamError { id, error }`,
on the same io-result channel the logic thread drains at tick step 0.

**Batching.** All items that arrived since the last tick are applied in that tick, in
order, each running `each`; the reactive graph re-evaluates once after all of them, and
at most one frame is produced. A thousand items in one burst are one tick and one frame.

**Back-pressure.** The pool task stops polling the stream while that subscription has
64 items queued and not yet applied, and resumes when the logic thread drains them, so
a fast producer cannot fill memory. A method marked `#[byard(latest)]` is coalesced
instead: only the newest item per tick is kept, which is what progress, a title or a
cursor position want.

**Idle cost.** A stream that sends nothing has a parked pool task and no logic-thread
wake (the logic thread is woken by the io-result send, as for a reply).

### 2. Cancellation

**Ownership.** Every call and stream records the **structural scope** whose action
started it: the view instance, or the `when`/`for` body or route it belongs to (RFC-0004
structural effects, the same owner a timer has). When that scope unmounts, every call and
stream it owns is cancelled in the unmount pass.

**What cancelling does.** The pool task's `tokio::task::AbortHandle` is aborted, which
drops the future at its next await point; a `feed`'s sender sees `send` fail; the
continuation is removed, so a reply already in the channel is discarded at the drain,
silently (an answer for a gone view is the expected end of it, as RFC-0039 says of
native view requests).

**Quitting** keeps RFC-0028's rule: calls running at exit get two seconds, because a
`save` must finish. Cancellation on unmount does not apply to a call marked
`#[byard(complete)]` on the Rust side, for writes that must not be cut short.

**`latest`.** A contextual word before a call in an action: `latest http.get(u) ok …`.
The call site (the span of the call in its view) keys the previous call from the same
instance; starting a new one cancels it. It applies to one-shot calls and streams.

### 3. `Wake`

```rust
#[derive(Clone)]
pub struct Wake { /* Arc of the frame waker and the view's dirty flag */ }
impl Wake {
    pub fn frame(&self);        // one frame for the whole program
    pub fn view(&self);         // re-render this native view (implies a frame)
}
```

- A native view receives it through a new trait method, `fn attach(&mut self, cx:
  &AttachCtx<'_>)` (default no-op, so existing views compile), called once after mount
  on the logic thread. `AttachCtx` also carries the window context (RFC-0069 section 1)
  for views that need it at mount. A platform view gets it from `Host::wake()`.
- `view()` sets an atomic flag on the view's slot and calls the frame waker; the next
  tick renders every flagged view, then clears the flags. Any number of wakes between
  two frames make one frame (the waker already coalesces; the flag makes `view` cheap).
- After the view unmounts, its slot is gone; the `Wake` holds a `Weak`, so `view()` is a
  no-op and `frame()` still only asks for a frame the program may skip. After the program
  exits, both are no-ops: the waker's proxy reports a closed loop and the call returns.
- Controllers do not get a `Wake`: their way to change the screen is a reply or a stream
  item, which already wakes the logic thread and carries the data.

### 4. Commands

**Rust.** `#[byard::commands]` on an `impl` block of a native view or platform view
exposes every method marked `#[command]`. A command takes `&mut self` (it runs on the
view's own thread, where the view is owned), arguments of the controller conversion types
(RFC-0028), and returns `T`, `Result<T, E>` or `()`. Names follow controllers: snake_case
in Rust, camelCase in byld, `#[byard(rename = "…")]` to override.

**Which thread.**
- A native view's command runs on the **logic thread**, between ticks, never inside
  `render`, at tick step 0 after io results. Its reply is applied in the same tick.
- A platform view's command is sent to the **main thread** through the relay
  (`PlatformViewChange::Command`, RFC-0069 section 2); its reply comes back on the
  io-result channel and runs the arm in a later tick.

**byld.** `name.method(args)` where `name` is an element's `as` name and the element is a
native or platform view. It is an action-position call with `ok`/`err` arms, like a
controller call; `each` is not allowed (`CommandIsNotAStream`). The checker resolves
`name` to the element's declaration in `byard.toml` (`commands` table) and checks the
method, the argument count and types (`UnknownCommand`, `ArityMismatch`,
`ArgumentTypeMismatch`, with the nearest suggestion). An `as` name on an element that
is not a native or platform view is `NotACommandTarget`.

**Not mounted.** A command to an element that is not mounted at the time it runs (its
`when` turned false the same tick) is an `err` reply with `kind: "not_mounted"`.

**Declaration.** `[native_views.Name.commands]` and `[platform_views.Name.commands]`
map each byld name to `{ args = [types], returns = type }`, using the prop types of
RFC-0039 plus `unit`. The app refuses to start when a declared command does not match
the registered type's, as it does for props.

## Cost

- Streams: one enum variant in the continuation table and two message kinds. A
  program that uses none pays nothing per tick.
- Cancellation: an `AbortHandle` (one pointer) per running call, stored with its
  continuation; unmount already walks the scope's effects.
- `Wake`: an `Arc` and an atomic per native view that asks for one.
- Commands: generated dispatch, as controllers have. Nothing for views without
  `#[byard::commands]`.

None of it raises a ceiling in `ci/budgets.toml`; the idle-wakes test gains a case with a
silent stream.

## Drawbacks

- Cancelling on unmount changes behaviour: a fire-and-forget call in `on unmount` (to
  save) would be cancelled by its own unmount. Resolved in Q3.
- Two more arm words in the grammar. They are contextual and only meaningful after a
  call, as `ok` and `err` are.

## Rationale and alternatives

- **Streams as repeated calls (polling).** Simple and wasteful; it is what apps do
  today and what RFC-0046 forbids for idle apps.
- **Streams as a `var` the controller writes (`inject` gives a reactive value).**
  Reads well, but hides when work starts and stops and who owns it; a block-owned
  subscription makes the lifetime as visible as a timer's.
- **Commands as props with counters.** The workaround this RFC removes.
- **Commands as controller methods taking an element id.** Moves the element lookup
  into every controller and loses the check against the element's declaration.

## Prior art

- Elm subscriptions and SwiftUI's `.task` / `.onReceive`: work tied to a view's
  lifetime, cancelled when it goes. `each` is `onReceive` written as an arm.
- Kotlin `Flow` collection in a lifecycle scope, Rx `switchMap` (which `latest` is).
- Flutter `StreamBuilder`; React's effect cleanup for subscriptions.
- Imperative handles on a declarative element: React refs with `useImperativeHandle`,
  Compose's state holders (`LazyListState.scrollToItem`).

## Resolved questions

### Q1, does a stream deliver every item or the latest

**Options.** (a) Every item, unbounded. (b) Every item, bounded with back-pressure. (c)
Latest only. (d) (b) by default, (c) by opt-in.

**Resolution: (d).** A log, a list of search results arriving in pages or a chat needs
every item; a title or a progress value needs only the last. Unbounded queues are a
memory leak waiting for a fast producer. Back-pressure through not polling is free with
pull-based streams. The opt-in is on the Rust method, where the author knows the data.

### Q2, where the arms for a stream are written

**Options.** (a) New arms on the call. (b) A new member, `on each stream(x) => …`. (c) A
reactive value from `inject`.

**Resolution: (a).** It reuses RFC-0028's call form, so a stream is started exactly where a
call is, in any action, with arguments from that action, and it reads as one statement.

### Q3, does unmount cancel a call started in `on unmount`

**Resolution: no.** A call started by `on unmount` is owned by the scope's parent (the
scope that is staying), so it runs to its end. Calls started earlier by the unmounting
scope are cancelled. A save on unmount therefore completes, and a fetch nobody will read
does not.

### Q4, who calls a native view's commands, and where

**Options.** (a) On the render thread during `render`. (b) On the logic thread between
ticks. (c) On a pool thread.

**Resolution: (b).** The view is owned by the logic thread; (a) would mutate it while it
draws, (c) would need it to be `Send` and shared. Between ticks it is idle and owned, so
`&mut self` is sound without a lock.

## Future possibilities

- Streams from byld to Rust (a controller consuming a stream of values a view produces,
  such as text typed into an editor backed by Rust).
- `latest` with a debounce, `latest(200ms)`, which search fields want.
- Commands that return streams (a platform view's `find` reporting matches as they are
  found).
