# RFC-0077: Glowjar and the inspect protocol

- **Status:** Draft. Two measurements this RFC names are still to be made, and its
  status moves to Accepted only with their numbers written into it:
  1. **The socket spike (§9).** Send Stockroom's element tree (`examples/inventory`)
     over the local socket of §1, from a running app to a client, and measure the
     cost per frame on the logic thread with a client attached and with none. It
     decides whether §1's JSON lines stay the only encoding (see Q1).
  2. **The preview redraw (§7).** Saving a `.byd` file redraws every preview that
     uses it in under 50 ms on the CI reference machine (G09), measured and written
     into §7. *Measured (G09):* 38 to 41 ms, the median of nine saves, in the debug
     build the test suite uses; see §7, "Redraw on edit".
- **Author(s):** Briany4717
- **Created:** 2026-12-17
- **Last updated:** 2026-12-19
- **Depends on:** RFC-0002 (the interpreter), RFC-0006 (the CLI and the dev runner),
  RFC-0007 (user view instances), RFC-0013 (telemetry), RFC-0028 (the controller
  boundary), RFC-0030 (the HUD and owner attribution), RFC-0042 (the accessibility
  tree), RFC-0044 (the formatter), RFC-0046 (resource budgets), RFC-0058 (`shot
  --view` and scenario files), RFC-0068 (keyed `for`), RFC-0069 (persistent
  textures, headless placeholders, promoted overlays), RFC-0072 (memory budgets).
- **Issues:** the Glowjar milestone, G01 to G17 (G02, G03, G05 to G09, G13 to G17
  are specified here; G04 and G10 to G12 in RFC-0078).

> **Placement:** `docs/rfcs/0077-glowjar-and-the-inspect-protocol.md`

---

## Summary

Glowjar is a Byard app that sits beside the editor and shows what a running Byard app
is doing: its element tree, where each element was written, the layout and the style
each one resolved to, the state of each view instance, the calls to controllers, the
frame times, the reloads and the faults. It also draws previews of single views, with
their controllers answered by the preview, so a view can be looked at without running
the app.

It talks to the app over an inspect protocol: JSON lines over a local socket that only
the same user can open, with a handshake that names a major and a minor version. The
app's side of it is a server on a thread of its own. It is always in `byard dev`, and
behind a `byard` feature, `inspect`, in an app's own binary. With the feature off, the
server is not linked, and the interpreter's side of it (a record built in the paint
walk, like the accessibility tree of RFC-0042) is never switched on: it costs one
relaxed load a frame and nothing else, whether the feature is on or off, until a client
attaches.

This RFC also says how Glowjar and the editor share one picture of the code (the
language server opens a second channel for Glowjar), how much each part may cost, and
the `ci/budgets.toml` keys that hold it there. RFC-0078 builds the design canvas on top
of it.

## Motivation

Byard's dev loop is fast and tells the developer little about what is on screen:

- **Nothing maps a pixel to a line.** The interpreter knows the span of every element
  it lowers, and RFC-0007's `Instances` table knows every view instance by its call
  site, but nothing outside the interpreter can ask "what drew the button at 412,80,
  and where is it written?". The developer reads the code and guesses.
- **Layout and style are invisible.** A `Column` that is 8 px too wide got there
  through four tiers of style resolution (RFC-0016) and taffy's layout. Today the only
  way to see either is a `Text` that prints the value.
- **State is invisible.** A view's `var`s and `let`s, and which controller call is in
  flight, are only visible through `trace` (RFC-0030 §V5), after the fact, in a file.
- **The HUD is in the app's window.** RFC-0030's HUD draws in the window it measures,
  attributed to `Owner::DevTools`, which was right for frame times and is the wrong
  place for a tree of 170 elements.
- **A view cannot be seen alone with its real data shape.** `byard shot --view Name`
  (RFC-0058) draws a view with no parameters, and a view that injects the app's own
  controller draws in its not-yet-loaded state, because nothing answers.
- **The design notes call for a design canvas** (RFC-0078) that edits the source. It
  needs every one of the above: spans, a tree, resolved values, and a preview to draw
  on.

Each of these needs the same thing from the running app: a way to ask it questions
that costs nothing when nobody asks.

## Guide-level explanation

### Opening Glowjar

```
$ byard dev
$ byard jar          # in another terminal, or from the editor
```

`byard jar` finds the `glowjar` binary next to `byard` or on `PATH`, checks that its
version speaks the same protocol major, and starts it in the current project. Glowjar
lists the Byard apps of this user that are running with inspect on, and attaches to the
one in this project. If there is none, it shows the project's previews and waits for
one.

Glowjar has four panes:

1. **Tree.** The running app's elements, as written: `Column`, then `Card`, then
   `Tile("Low stock", "12")`, with each user view instance folded under its call.
2. **Canvas.** The app's window as Glowjar last received it, or a preview, with the
   picked element outlined. RFC-0078 makes this pane edit the source.
3. **Inspector.** For the picked element: where it is written, its layout box, its
   resolved style with the tier each value came from, and its view instance's `var`s,
   `let`s, parameters and controller calls.
4. **Timeline.** Frame times as the HUD shows them, reloads, faults, and controller
   calls as bars from dispatch to result.

### Picking

Press the pick button in Glowjar, then hover in the app's window. The element under the
pointer is outlined in the app, and the tree, the inspector and the editor follow it.
Click, and Glowjar keeps it. **Open in editor** moves the editor's cursor to the
element's span. Moving the editor's cursor into an element's span picks it in Glowjar.

### Writing a `var`

In the inspector, a view instance's `var`s are editable. Typing `true` into `lowOnly`
does what the app's own action would have done: the value is set, everything that reads
it recomputes, and `on change` runs. A `let`, a parameter or a controller field is shown
and cannot be written (Q3).

### Previews

```
preview "empty" { ProductList(products: []) }

preview "sample, dark" #[size: (420, 800), scheme: dark] {
    ProductList(products: sampleProducts())
}

preview "export fails" {
    answer Stockroom.exportCsv(_) => err("The disk is full")
    Settings(products: sampleProducts(), min_default: 5)
}
```

A `preview` sits in any `.byd` file, usually next to the view it draws. Glowjar shows
every preview of the views in the open file, redrawn as the file is edited. `answer`
gives a controller method's result; a call nothing answers stays pending, as a slow
network would leave it, and Glowjar lists it under the preview. `byard shot --preview
"ProductList/sample, dark"` draws the same picture headlessly, and a scenario file can
name a preview instead of a view.

### In an app's own binary

```toml
[dependencies]
byard = { version = "0.1", features = ["inspect"] }
```

```rust
let dev = cfg!(debug_assertions);
byard::App::new("src/main.byd").hot_reload(dev).inspect(dev).run()
```

`byard dev` has inspect always. A release build has it only if the app asks, and a
shipped build should not (§10).

## Reference-level explanation

### 1. Transport, handshake, versioning and security

Issues: G06 (the server), G07 (the client in Glowjar).

**Who listens.** The app is the server. It listens on one endpoint per process, made
when inspect is enabled and removed when the process exits. Glowjar, tests and any
script are clients. One app accepts up to four clients at once (Glowjar, and three
more for scripts and tests); a fifth is refused with a `refused` message naming the
limit.

**Where.** The endpoint is created in a directory that only the user can open:

| Platform | Directory | Endpoint |
|---|---|---|
| Linux, BSD | `$XDG_RUNTIME_DIR/byard/` | Unix socket `<app>-<pid>.sock`, mode `0600` |
| Linux without `XDG_RUNTIME_DIR` | `/tmp/byard-<uid>/` | same |
| macOS | `$TMPDIR/byard/` (per user, from `confstr(_CS_DARWIN_USER_TEMP_DIR)`) | same |
| Windows | `%LOCALAPPDATA%\byard\run\` for discovery only | named pipe `\\.\pipe\byard-inspect-<pid>-<16 hex>` |

The directory is created `0700`. If it exists, the server checks with `lstat` that it
is a directory and not a link to one, that the user owns it and that its mode grants
nothing to group or others, and refuses to listen otherwise (a directory in `/tmp` that
someone else made first is how a socket gets hijacked). The user's uid comes from
`rustix`, which is already in the lock file. A socket file left by an app that did not
exit cleanly is replaced; one that still answers belongs to a running server, and the
new one refuses to start rather than take it over.

On Unix the server also checks the peer of every connection: `SO_PEERCRED` on Linux,
`getpeereid` on macOS and the BSDs, both through tokio's `peer_cred`. A peer with
another uid is closed before a byte is read. The mode of the socket already keeps other users out;
the peer check is what keeps it true on a file system that ignores socket modes.

On Windows the pipe is created with `FILE_FLAG_FIRST_PIPE_INSTANCE`, so a process that
made the name first makes the server refuse rather than share it,
`PIPE_REJECT_REMOTE_CLIENTS`, and a security descriptor whose DACL grants access to the
current user's SID only (`D:P(A;;GA;;;<SID>)`). The random suffix keeps the name from
being guessed ahead of time. The client checks `GetNamedPipeServerProcessId` against
the pid of the discovery file before it sends its hello, and waits up to two seconds
for an instance while every instance is busy (the server makes the next one as soon as a
client takes one). The server's code sits in `byard-inspect/src/transport/windows.rs`
and the client's in `byard-inspect-protocol/src/sys.rs`, each behind
`#[allow(unsafe_code)]`, through the `windows` crate that `byard-platform` already uses.

Abstract Unix sockets (which `byard-platform/src/single_instance.rs` uses for the
second-launch handoff) are not used here: they have no file mode, so any process of
any user in the same network namespace can connect. TCP on localhost is not used for
the same reason. See Q2.

**Discovery.** Beside each endpoint the server writes `<app>-<pid>.json`:

```json
{"protocol":[1,0],"byard":"0.9.0","app":"stockroom","pid":48211,
 "project":"/home/ana/stockroom","entry":"src/main.byd",
 "endpoint":"/run/user/1000/byard/stockroom-48211.sock"}
```

It is written to a temporary name (`.<app>-<pid>.json.partial`, which no reader lists)
and renamed, so a reader never sees half of it, and removed on a clean exit. A client
that finds a file whose pid is not alive removes it, and the socket beside it
(`discovery::list` in the protocol crate does both).
Glowjar watches the directory (`notify`, already in the tree) and lists apps as they
come and go.

**Framing.** UTF-8 JSON, one object per line, `\n` terminated. No line is longer than
1 MiB; a longer line closes the connection with a `refused` naming the limit. Every
object has a `t` field naming its message.

**Handshake.** The server speaks first:

```json
{"t":"hello","protocol":[1,0],"byard":"0.9.0","app":"stockroom","pid":48211,
 "project":"/home/ana/stockroom","entry":"src/main.byd",
 "encodings":["json"],"features":["tree","state","calls","telemetry","write","pick"]}
```

The `features` list is what this server serves, not every feature the protocol names:
each is listed once the issue that serves it lands (G06 serves `tree`). The client
answers with its own `hello` (`protocol`, `client` name and version, `encodings` it
reads, `features` it wants) within 30 seconds, or is refused with reason `handshake`
and closed. Then:

- **Majors differ.** The server sends
  `{"t":"refused","reason":"protocol","server":[1,0],"client":[2,0]}` and closes.
  Glowjar shows both versions and the command that installs the matching Glowjar.
- **Majors match.** Both use the lower minor. A minor adds fields and messages; it
  never changes what an existing field means. A reader ignores fields it does not know
  and answers a message it does not know with `{"t":"unknown","of":"<t>"}`.
- **Encodings.** A client whose list does not have `json` is refused with reason
  `encoding`.
- **Features.** The session has the intersection of both lists. A client that does
  not list `write` cannot send `write_var`, so a script or a test that only reads
  cannot change the app by mistake.

**Messages.** Client to server:

| `t` | Fields | Answer |
|---|---|---|
| `watch` | `what`: `tree`, `element`, `state`, `calls`, `telemetry`; `key` for `element` and `state` | a snapshot, then changes |
| `unwatch` | same | none |
| `pick` | `on`: bool | `picked` as the pointer moves, until `on: false` |
| `highlight` | `keys`: list, may be empty | none; the app outlines them |
| `write_var` | `instance`, `name`, `value` | `wrote` or `refused` (§5) |
| `trace` | `on`: bool | starts or stops RFC-0030's trace file |
| `more` | `of`, `from` | the next page of a long list (§5) |

Server to client: `hello`, `refused`, `tree` (a snapshot), `ops` (changes to it, §3),
`dropped` (below), `element`, `state`, `calls`, `telemetry`, `reload`, `fault`,
`pressure` (§6), `picked`, `wrote`, `files` (§2), `bye` (sent when the app is
closing).

Every request carries an `id` chosen by the client, and the answer echoes it. Pushes
carry none.

*As built (1.1 and 1.2):* version 1.1 adds `window` (the window's logical size) to
`tree` and to the `ops` that change it, the `for` row an element was drawn in (an
optional eighth field of an element, `[span, slot]`, and the `row` op), `layout` on
`highlight`, the `element` and `picked` answers of §3 and §4, and a client's `bye`, which
the server answers with `bye` and then closes, so a client that leaves does not wait for
a read to time out. Version 1.2 adds `state`, `wrote`, `page` and `call` (§5). A write
the app cannot take is answered with `wrote` naming why in `refused` rather than with a
`refused` message, since `refused` has no field for a free-form reason; `more` that
names no binding is `refused` with `not_found`. The server offers `tree`, `state`,
`calls`, `write` and `pick`; `telemetry` and `trace` are not served yet.

*As built (1.3):* version 1.3 adds `telemetry`, `reload`, `fault`, `pressure` and
`traced` (§6), and the server offers `telemetry`. It also adds, all optional so a 1.2
client reads them as before: `ran` on a `call` (when the pool started and finished it,
§5), `fields` on a controller's value (Q4), and two values, `{"locked": true}` for one
the app holds a lock on and `{"opaque": name}` for one Byard cannot show.

**Refusals.** A `refused` names its `reason` and what it was about: `protocol` (with
`server` and `client`, then the connection closes), `clients` and `line` (with `limit`,
then the connection closes), `handshake` (a first line that is not a `hello`, one that
did not come in time, or a second `hello`), `encoding`, `malformed` (a line that is not
a message, or a known message that does not read; `of` names it when it had a `t`; the
session goes on), `feature` (with `feature`: the session does not have it), `not_found`,
and `unsupported` (a request this server knows and does not serve yet, or a `watch` of
something it does not know). A refusal of a request echoes its `id` and names it in
`of`.

**A client that stops reading.** Each client has its own outgoing buffer of at most
4 MiB. The server never blocks on a client: when a write would overflow its buffer, the
server stops queueing `ops` for that client, sends it nothing more until the buffer has
drained, then sends one `dropped` message with the number of frames it skipped and a
fresh `files` and `tree`, and goes on with `ops`. Other clients and the app are not
slowed. A client that has not read for 30 seconds is closed. An empty buffer takes one
message whatever its size, so a message larger than a buffer set below the default is
still sent once the client has read everything before it. A tree whose line would pass
1 MiB cannot be sent at all: the client is sent `refused` with reason `line` and `of`
`tree`, and stops watching.

**Closing.** When the app exits, every client is sent `bye`, including one still in its
handshake. The server then reads what a client still sends until the client closes,
for at most 100 ms, because a socket closed with unread bytes in it resets the
connection and the client would lose that `bye`.

### 2. The source map

Issue: G05.

Every element and every view instance in the protocol names where it is written.

**Files.** Spans in the interpreter are program-wide byte offsets
(`diagnostics::Span { start: u32, end: u32 }`), rebased when the resolver joins the
files of a project and its packages (`resolve::SourceMap`, one `MapEntry` per file).
The server sends the file table once, after the handshake and after every reload that
changes it:

```json
{"t":"files","files":[["src/main.byd","project"],["src/parts.byd","project"],
 ["material/src/button.byd","package:material"]]}
```

and every span on the wire is `[file index, start, end]` in bytes of that file,
computed from the file table's bounds. A project file's path is relative to the project
root: the resolver names it from the entry's directory (`main.byd`), so the host gives
the interpreter that directory (`Manifest::source_dir`, `src`) to put in front.
A package file keeps the resolver's name (`material/src/button.byd`) and is marked
`package:<name>`; the source map knows the package's name, not its version, which a
client that wants it reads from the project's lockfile. Bytes, not lines, because a line and column depend on
an encoding (LSP counts UTF-16 units) and the client that needs a position can compute
it from the file it has. A span in a package file is shown in Glowjar and never offered
for editing (RFC-0078 §3).

**Elements.** Lowering already gives every box a `uid` (`Interpreter::fresh_elem_uid`,
stored in `RenderNode::Box` and `RenderNode::Overlay`) and every node an `inst`. The
drawn leaves lack an id today: `RenderNode::Text` has `uid: Option<u32>` (set only when
a text needs one), and `Spacer`, `Image`, `Vector`, `Canvas`, `Native` and `Platform`
have none, though lowering computes one for each of them and drops it. With inspect
enabled, every text is given one, and the other six variants gain a `uid: u32`, the one
lowering already computed. (The first draft of this section named `Spacer` alone; the
other five are drawn elements a developer can click on in Glowjar just the same, and
leaving them out would make an image unpickable.) A button's label, a `Text` the
interpreter makes from the button's string, is given one too, noted as a `Text` at the
button's span one step below the button's path. `RenderNode`'s size does not grow,
because it is set by `Box`, far larger than any leaf with one more `u32`; a `const`
assertion on `size_of::<RenderNode>()` (312 bytes on 64-bit targets) is added beside the
enum so that stays true.

The record of §3 is kept beside the frame, never inside `RenderNode`; the `uid` above is
the one field added to it, and only to the variants that lacked an id.

With inspect enabled, lowering also fills an `InspectTable` on the interpreter, one
entry per uid: the element's span, its kind, and its key (below). It is filled where
`fresh_elem_uid` is called, once per lowered element, not once per frame. With inspect
not enabled, the table is never allocated and the push is one branch at lowering.

**View instances.** `Instances` (`interp/eval/animation.rs`) interns `(parent inst,
call span)` to a `u32`, so every instance already has an id and a chain of call sites
back to the root. The protocol sends an instance as its id, the view's name, the span
of its call and the id of its parent.

**Keys.** A `uid` lives as long as its node: a reload or a `when` that turns false and
true again gives new ones. Glowjar needs a name for an element that survives both, so
that the picked element stays picked across a save. `ElementKey` is a `u64` hash of the
element's structural path:

1. For each instance from the root to the element's own: the caller's view name and the
   member path of the call inside the caller's body.
2. The member path of the element inside its own view's body: for each step, the
   element's name and its index among its parent's members, or its `as name` anchor
   when it has one (an anchor survives a sibling inserted above it; an index does not).
3. For each `for` on the way: the item's key under a keyed `for` (RFC-0068 §4b), its
   position under an unkeyed one (that is where an unkeyed `for`'s state follows it).
   A windowed list that recycles its rows' bodies as it scrolls mounts an unkeyed row
   in a slot and moves the data through it, so there the position is the slot's, and
   the element keeps its key while the row it shows changes; a list whose rows must
   keep their identity as it scrolls is keyed.
4. For each `when` on the way: the branch taken.

Spans are not part of the key, so an edit above an element does not change it. An edit
that inserts a sibling above an element with no anchor does, and §4 says what Glowjar
does then.

The table from `(instance, var name)` to `SignalId` is the server's own. The
interpreter's `var_sigs` is keyed by name only, because reload only needs names, and
two instances of one view both have a `query`.

### 3. The tree, layout and resolved style

Issue: G13.

**Recording a frame.** The record is built in the paint walk, behind a flag on the
frame, exactly as the accessibility tree is:

- `Relay` gains an `InspectChannel` (`byard_core::inspect`, `Relay::inspect_channel`),
  which holds the `active` flag and the slots of "Handing it over" below. The server
  calls `InspectChannel::set_active` when the first client watches `tree` or turns
  `pick` on, and when the last stops. It wakes the logic thread with `idle.signal()`,
  as `set_access_active` does. The flag lives on the channel rather than on `Relay`
  because the server holds the channel, not the relay. A program with windows draws
  only the surfaces that changed (RFC-0068 §5), so the interpreter also sees the flag
  turn on and draws its windows once, or a tool attaching to a still app would wait
  for its first tree until something moved.
- `Relay::acquire_recycled` copies it into the frame with
  `RenderFrame::set_inspect_wanted`, beside `set_access_wanted`. That relaxed load is
  what an app with inspect on and nobody watching pays per frame.
- A new `interp/eval/inspect.rs`, beside `access.rs`, appends one `RecordedElement` per
  box, text and spacer as the paint walk reaches it, when the frame wants it:

```rust
pub struct RecordedElement {
    pub key: ElementKey,   // §2, copied from the InspectTable entry of the uid
    pub uid: u32,
    pub parent: u32,       // uid of the enclosing recorded element, u32::MAX at the root
    pub inst: u32,
    pub kind: u16,         // an index into Dictionary::names
    pub span: FileSpan,    // file index and bytes, §2
    pub rect: [f32; 4],    // logical px, window space, after transforms
    pub text: TextRef,     // a range into FrameRecord::text, empty for boxes
}

pub struct FrameRecord {
    pub frame: u64,
    pub elements: Vec<RecordedElement>,
    pub text: String,
    pub dictionary: Option<Arc<Dictionary>>,  // what the indices refer to, below
}
```

`FrameRecord`, `ElementKey` and `FileSpan` live in `byard_core::inspect`, not in the
compiler: the server reads them, and `byard-inspect` depends on `byard-core` only. Each
element carries its key and span, copied from the `InspectTable` entry of its uid, so
the server never needs the interpreter's tables; at about 60 bytes an element, the
largest Stockroom screen records 10 KB, in buffers that are reused. (The name
`SourceMap` is taken by `resolve::SourceMap`, which is why the per-frame thing is a
record, not a map.)

Every frame that asks for a record records the whole drawn tree. The paint walk visits
every node on every frame, the scissored path of RFC-0032 included (it limits what is
encoded, not what is walked), so recording only the dirty texts would save the
appends of a walk that runs anyway, and would make the record depend on the
retained-layout state. The server diffs records by key and sends only what changed, so
the wire is the same. A tick with nothing to draw publishes no frame and records
nothing.

The kinds, view names, files and instances an element's indices refer to are kept in a
`Dictionary` that the record carries as an `Arc`. It is rebuilt only when lowering met
something new (a reload, a view called for the first time), so a steady frame shares
the dictionary of the frame before it and the server re-sends names only when its
generation changes. Only the main surface is recorded.

**Handing it over.** The logic thread owns two `FrameRecord`s and the server one. At
the end of a recorded frame the logic thread swaps its filled record into a
latest-wins slot and takes back the spare, so the vectors and the string keep their
capacity and a steady frame allocates nothing (§9). The server thread is woken through
the same slot and never blocks the logic thread.

**Diffing on the server.** The server compares the new record with the one it last
sent, by `ElementKey`, once for all clients, and sends `ops`:

```json
{"t":"ops","frame":1832,"names":["Image"],
 "ops":[["remove",63],["add",64,17,3,4,[2,1834,1912],[28,120,90,18],"Low"],
 ["rect",17,[28,96.5,120,18]],["text",22,"58 of 60"],["order",17,[64,22,23]]]}
```

Elements are named on the wire by a handle, a small integer the server assigns to each
`ElementKey` the first time it sends it, so a full `u64` is never repeated; two
elements of one frame whose keys collide are told apart by their order. An element is
`[handle, parent, kind, inst, span, rect, text]`, its parent's handle `0` at the root.
Kinds and view names are indices into a names table: a `tree` carries the whole table,
and an `ops` appends the names a frame met first in `names`, left out when there are
none. A view instance is `[id, parent, view, call]`; a `tree` carries every one, and an
`ops` carries `instances`, every one again, only when they changed. The operations come
in this order, and a client applies them in it: `remove` (that element only; a child
still drawn is moved by a `parent`), `add` (appended to its parent's children, a parent
before its children), `parent` (moved to the end of another parent's children), the
field changes `rect`, `text`, `span` and `inst`, then `order` for each parent whose
children the operations before do not leave in drawing order. A frame that changes
nothing sends nothing. Every `tree` comes right after a `files`, so a client that starts
over has everything it needs; `files` is also sent alone when a reload changes the
table. The protocol crate's `Mirror` is a client's copy of the tree kept by these rules,
and refuses a batch that leaves an element under a parent it does not have.

**Pacing.** A client that starts watching is sent the tree as soon as the server has a
record: at once when another client keeps the tree current, otherwise with the record
the first watch asks for. After that the server sends at most one frame of changes per
frame that reached the screen: a record that arrives with no frame presented since the
last one sent is held, the next record replaces it, and the next present sends it. An app
that is covered or on another workspace presents nothing, so a record is held for 250 ms
at most.

**Layout and resolved style.** Neither is in the record. Both are answered on request
for one element at a time (`watch element`), which is what the inspector shows:

- **Layout**: the taffy style the element was laid out with and the computed layout
  (`size`, `location`, `padding`, `border`, `content_size`), read from the layout tree
  by the element's layout index (`elem_uids` already maps uid to it for this frame).
- **Resolved style**: each property's final value and the tier it came from, in
  RFC-0016's order: theme default, spread style, an active state block (`disabled`,
  `pressed`, `focused`, `hover`, by RFC-0016's precedence) or inline. The interpreter
  resolves styles without keeping the tier, so for a watched element the style
  resolver runs once more with a recorder that notes which tier set each property. It
  runs only for the watched element, on the frame after it is watched and when it is
  marked dirty, never for the rest of the tree.

A watched element is sent again when its layout or style changes, and not otherwise.

*As built (G13):* the style is gathered where the frame's walk reaches the watched
element, from the attributes it was lowered with, not by running the resolver again.
An active state block wins over a value written on the element, as the resolver applies
them, so the tiers read theme, spread style, inline, then state. A value is sent as it
reads (`#RRGGBB` for a colour, `(horizontal: 12)` for a tuple) with the span of the
attribute that set it.

### 4. Pick, highlight and open in editor

Issues: G13; the editor's side in G16.

**Pick.** While a client has `pick` on, the platform thread hands pointer moves over
the app's window to the server instead of only to the app, and the server answers
`picked` with the topmost element whose rect contains the point, found in the last
record by walking it backwards (paint order). A click while picking is not delivered to
the app. `Escape` ends picking. Picking is a mode the user turns on, so there is
nothing to cost while it is off.

**Highlight.** The app draws the outline itself, so it lines up with what is on screen.
The outline is a layer of RFC-0017's z-layer system above every layer the app uses,
drawn after the app's own content: a 2 px border in the theme's accent and a 12 % fill,
with the element's name and size on a label. Over a platform view, it is promoted to a
child surface above it as RFC-0069 §6 does for overlays, so it is never hidden under a
web view. The layer is built from the last record by the server's request; the app's
own interpreter does not lower anything for it, and the layer is dropped in the frame
after the last client detaches or sends an empty `highlight`.

**Layout overlays.** `highlight` takes `layout: true` to also tint the picked element's
padding, margin and gaps, as browsers' developer tools do, from the computed layout of
§3. It is off unless asked for.

**Searching the tree.** Glowjar searches the tree it holds, by view name, element name
or text, without asking the app. Groups the user opened stay open across a reload,
because they are remembered by key.

**Open in editor.** Glowjar sends the element's span to the language server (§8),
which asks the editor to show it with `window/showDocument` and a selection, or, when
the client does not support that request, sends `byld/reveal`, which the VS Code and
JetBrains plugins handle. With no language server attached, Glowjar runs the
`editor_command` setting, a template such as `code --goto {file}:{line}:{column}` or
`idea --line {line} {file}`, with the line and column computed from the file.

**Cursor to element.** The plugins send `byld/cursor` (a document and a position) to
the language server when the cursor moves, at most every 50 ms. The language server
forwards it to Glowjar, which picks the innermost element whose span contains the
position, preferring one that is on screen.

**When a key goes away.** After a reload, if the picked element's key is not in the new
tree, Glowjar picks the element at the old span mapped through the edit, when the edit
was its own (RFC-0078 knows it), and otherwise the nearest ancestor whose key is still
there. It never picks something unrelated.

### 5. View state and controller calls

Issue: G14.

**State.** `watch state` with an instance id sends that instance's bindings: its
parameters, `var`s, `let`s and injected names, with their values. They come from the
instance's environment snapshot (`Env::snapshot`, RFC-0019) and, for a `var`, from its
signal (`Interpreter::peek`) so the value is the current one. A `let` that is a memo is
read with `read_memo`, which pulls it if dirty, only for the watched instance.

Values are sent as JSON: `Int` as a number (a string past 2^53, with `"int"` beside
it), `Float` as a number (`NaN` and infinities as strings), `Str`, `Bool`, `List`,
`Map` (as pairs), `Record` and `Tuple` with their type name, an enum by its case, a
function by its name and span, a controller handle by its controller's name. A list
or map past 200 items, or a string past 4 KiB, is sent with its length and the first
part, and `more` pages the rest.

Injected values are shown by their type: a context (RFC-0065) by its value, a
controller by its name and fields (below), `Theme` by its name and scheme.

The watched instance is sent again on any frame in which one of its signals or memos
changed, which the reactive graph already knows; nothing is compared.

**Writing a var.** `write_var` names an instance and a `var`. The server queues it to
the logic thread, which applies it at step 0 of the next tick, before input, as an
action would: `write_var(sig, value)` (the method the interpreter already has for
controller results and test drivers), so `on change` runs and everything that reads it
is marked. The value is converted to the `var`'s declared type with the same rules a
literal has; a value that does not convert is refused with the type it needed. Only
`var`s can be written; Q3 says why and what reload does to a written value. A written
value shows in Glowjar's timeline as a mark at that frame.

**Controller fields.** A controller is Rust, and its fields are shown by value when the
app was built with `byard/inspect` (Q4).

**Calls.** `watch calls` turns on a call log on the logic thread: each call to a
controller method is recorded with the instance and span that made it, the controller,
the method, its arguments (as values, cut as above), and four times: dispatched (logic
thread), started and finished on the IO pool, and applied (logic thread). A stream
records each item it delivers. A call cancelled because its `when` turned false
(`Dispatcher::spawn_call`'s cancel handle) is recorded as cancelled. The log is an
`Option<CallLog>` that the dispatch path checks; with no client watching it is `None`
and the check is one branch. Records go to the server through a bounded channel of
4096 entries that drops the oldest when full, and Glowjar shows a gap where it did.
Glowjar's call timeline filters by controller and method, and draws a pending call as
a bar that grows until its result is applied.

*As built (G14):* each view instance's bindings (names and the ids of their signals
and memos, no values) are kept as lowering leaves them, while inspect is enabled: one
list per instance, written when the instance is lowered, nothing per frame. Their
values are read on a frame only while a client watches the instance, and the instance
is sent when what it read differs from what was last sent: comparing the few values of
one instance costs less than following the reactive graph's marks for it. A cut value
is paged with `more` whose `of` is `state.<instance>.<name>`. The call log records,
on the logic thread, the dispatch with its arguments, each stream item, and the answer
or the error, each timed from when the log was turned on; the pool's own start and
finish times are not recorded yet. Controller fields (Q4) are not shown yet.

*As built (G14, the rest):* while a client watches calls, the dispatcher times each
one-shot call on the pool (`Dispatcher::time_calls`): the task reads the telemetry
clock before and after the controller's future and sends its reply as a `TimedReply`
with both times, and the answer's `call` carries them as `ran`, in the log's
microseconds, so Glowjar shows how long a call waited for the pool and how long it ran
there. The log itself is now timed on the same clock. With no client watching calls,
the dispatcher spawns the same task it spawned before; `benches/bridge.rs` in
`byard-core` places a batch of calls and takes their replies, with and without a tool,
for the bench comparison to watch. A stream's items carry no pool times. A call
cancelled by its `when` is not recorded as cancelled yet. Controller fields: Q4's as
built.

### 6. Telemetry, reloads and faults

Issue: G15.

**Telemetry.** `watch telemetry` sends, four times a second, the fields of the HUD's
`HudTelemetry` (`crates/byard-cli/src/hud/mod.rs`): frame time, budget, interpreter,
layout, encode and GPU times, boxes, texts, vectors, retained elements and the
sparkline. The type moves to `byard_core::telemetry` so that an app's own binary can
fill it; the HUD keeps using it. Four times a second is the HUD's statusline rate, and
a slower rate than the frame rate on purpose: per-frame times go to the trace file
(RFC-0030 §V5), which `trace` turns on.

**Who pays.** The server thread, the record and the diff are attributed to a new
`Owner::Inspect = 2` in `byard_core::telemetry::Owner`, so that the app's frame times in
Glowjar do not include the work of measuring them. This is RFC-0030's erratum on owner
attribution applied to a third owner.

**Reloads.** On every reload the server sends `reload` with the files that changed, the
`ReloadKind` of each changed view (`ReactiveCompatible` or `StructureIncompatible`), the
time it took, and the instances whose state was kept or reset. Then a new `files`
table if it changed, and `ops` for the tree.

**Faults.** Every fault the interpreter reports (`take_faults`: a division by zero, an
index out of range, a read from nothing) is sent as `fault` with its message and span,
once per distinct fault as the interpreter already deduplicates them.

**Memory pressure.** Each pressure event the app hears (RFC-0072, moderate or critical)
is sent as `pressure` with what the engine trimmed, so a jump in the frame times can be
read against it.

**In Glowjar.** The timeline keeps the last ten minutes of telemetry, reloads, faults,
pressure events, `var` writes and calls, and a fault opens its line in the editor. The
**Trace** button sends `trace` and, when it is turned off, opens the file in the
system's handler for it, as `byard dev --trace` leaves it. The HUD in the app's window
stays as it is; either can be used, or both.

**When nobody is watching.** No `HudTelemetry` is filled for the server and no call is
logged unless a client watches `telemetry` or `calls`. The HUD's own measurement is
unchanged.

*As built (G15):* the HUD's record is `byard_core::telemetry::dev::DevTelemetry`, and
its per-scope figures come from one function, `dev::scopes`, which the HUD, the
statusline and the meter that feeds a tool all call, so the HUD and Glowjar show the same
numbers for the same frame. The server turns a flag on the channel on while a client
watches `telemetry` (`TelemetryTap::set_watched`); each place that could feed a tool reads
it with a relaxed load and does nothing while it is off:

- The thread that presents frames keeps a `TelemetryMeter` (`byard dev`'s render
  thread, and an app's own host with `inspect`), which sends a reading four times a
  second: the record for the last frame, and the work of every frame since the reading
  before (`frames`, in microseconds; up to 64 a reading, the rest counted in
  `skipped`), so a tool charts every frame and not one in fifteen. An app's own binary
  measures against 60 Hz, since it is not told its display's rate.
- The interpreter sends a `fault` for each place `take_faults` tells, with its headline,
  kind and span; a tool that starts watching is first sent the places told since the
  program was last replaced, which the interpreter keeps while inspect is enabled, so a
  fault on the first frame is not lost to a tool that attached later.
  `Interpreter::inspect_note_reload` sends a `reload` once a host has applied one:
  `reactive` or `remount` (some view's structure changed, or one was added or removed),
  whether it waited for a press, the views that changed and their files, and its time
  in microseconds. A view counts as changed as the reload compares it, as written and
  where: an edit that moves the views below it lists those too, since they were lowered
  again.
- `Engine::on_memory_pressure` sends `pressure` with the process's resident memory
  before and after the engine's own trim (the heap trim it asks for is asynchronous).
- `trace` is answered on the server's thread: it makes the file at once, in a
  directory of its own (`traces/`) inside the server's, which only the user can open,
  and the thread that presents frames adds each frame to it while it is open, as `byard
  dev --trace` does. `traced` names the file; the trace of a client that leaves is
  closed.

Times on the wire are on the engine's telemetry clock in milliseconds (`at`), so a
reading, a reload and a fault lie on one timeline. The meter, the trace writer and the
interpreter's work for a tool (the record, the server's requests, state, faults and
reloads) are timed under `Owner::Inspect` (`inspect.telemetry`, `inspect.trace`,
`inspect.logic`); `DevTelemetry::inspect_cost_ns` shows it beside the HUD's own cost,
and neither is in the app's figures. Measured (`crates/byard-inspect/tests/it/telemetry.rs`,
a second of frames with 120 and 80 samples each and a server sending every reading to a
client): 4.9 µs a frame, 0.03 % of a 60 Hz budget, in a release build; 38 µs, 0.23 %, in
the debug build the test suite uses. The ceiling is 1 % (`[inspect]
telemetry_frame_percent`).

Glowjar's Frames pane keeps the last ten minutes (every frame, every reading, up to 500
events) in the session and shows the chart ending now or, through its slider, any second
of them, with a bar for each second's worst frame above it.

### 7. Previews

Issues: G08 (the language), G09 (drawing them in Glowjar).

**Syntax.** A new top-level declaration, with `preview` a contextual keyword (it is not
reserved: `View`, `var` and the rest are the only keywords, and a program that names a
`fn preview` still parses):

```
preview "export fails, large" #[size: (420, 800), scheme: dark] {
    answer Stockroom.exportCsv(_) after 800 => err("The disk is full")
    Settings(products: sampleProducts(), min_default: 5)
}
```

- The string is the preview's name. A preview is addressed as `"<View>/<name>"`, where
  `<View>` is the view its last line calls. Two previews with the same address are an
  error that names both spans.
- `#[ ]` is optional. `size` defaults to 1280 by 720 (the scenario files' default,
  RFC-0058), and `scheme` to the manifest's. *As built (G08):* `locale` and `text_scale`,
  which this RFC first listed here, are not options yet, because the engine has neither a
  locale nor a text scale that a run can be given; until it has, they are
  `UnknownPreviewAttribute` like any other unknown option, and they are added when there
  is something for them to set.
- The body is zero or more `answer` clauses and exactly one view call, the same call
  that could be written inside a view, with the names a top-level `fn` or `const` can
  see.

`ParsedFile` gains `previews: Vec<PreviewDecl>`, and `ResolvedProgram` gains `previews:
Vec<Preview>` (`byard_compiler::preview`), checked by `byard check` like any view call: a
wrong argument, a view that does not exist, an `answer` for a controller no view injects
and that is no capability, and one for a method the controller does not have (when its
methods are known, as a capability's are) are errors with names of their own, each with a
conformance case. *As built (G08):* a `Preview` is the checked form, not the declaration:
its address, the view it draws, its size and scheme, its answers and a `root` view to
lower, the call alone, made by the same resolver passes as the program's views. The list
is filled even when the program has errors, so that `byard check` can say which preview
an error is in and hold back that preview alone. `App::run` drops the list right after
resolution, so a running app never lowers a preview, and the executable is the same with
or without previews: they are source, which an app reads at run time, not code linked
into it. `byard bundle` leaves them out of the copy it makes of each `.byd` file, putting
in their place as many empty lines as they took, so that a line in a shipped app's fault
report is still the line in the repository.

The language server gives a preview completion (view names after the attribute list, the
view's parameters inside the call, controller and method names after `answer`), hover, a
document symbol, and formatting; *as built (G08):* the options `size` and `scheme` are
offered inside `#[`, `answer` inside the body, and the view's parameters inside the call
come from signature help, as they do for any call; a preview folds, its words are
coloured as semantic tokens, and its call is a reference of the view it draws (`byld-lsp`
renames locals only, so a view's rename is not there to reach it yet); formatting a range
inside a preview prints that preview alone; `byard fmt` lays it out as it lays out a view
call, and the formatter's round-trip tests include previews. The guide's language
reference gains a section with a checked sample. The change follows
`docs/language/roadmap.md`'s rules: one step, its cases first, a named diagnostic for
each new error.

**Answers.** `answer Controller.method(patterns) => result` gives the result of a
controller call made while the preview runs. A pattern is `_` or a literal; the first
clause whose patterns all match answers. `result` is `ok(expr)` or `err(expr)`, the two
shapes a call's result already has (RFC-0028). A stream method is answered with
`items(list)` and, optionally, `every ms` (a call of an app's own controller is a stream
when its arms are `each` and `done`, since its Rust is not there to say so): the items
are delivered in order, one per interval or all on the first frame, and the stream then
stays open. `after ms` on any clause delays the answer, to show a loading state.

What is not answered (Q5):

- A call to a method no clause answers stays **pending**: it is dispatched, and no
  result ever arrives. The view shows its loading state, the same state
  `byard shot` already draws for a capability it has no host for.
- `Store` is given an empty in-memory store for each preview, so a view that reads and
  writes local data works and leaves nothing on disk.
- `Http` and `System` are never run in a preview unless answered: a preview that
  fetched from the network or opened a file panel on every save would be wrong.
- *As built (G08):* `Json` runs unanswered, as it does in the app. It reads and writes
  text and touches nothing outside the run, so there is nothing to keep it from, and a
  view that parses what an answer gives would otherwise need an answer for its parser too.
- Glowjar lists, under each preview, every call that was made and not answered, with
  its span, as "not run in preview".

**Drawing.** Previews are drawn in Glowjar's own process (Q6). Glowjar has one preview
thread. On it, each preview has its own `Interpreter`, with `use_virtual_timers` as
`byard shot` does, and its own `RenderFrame`. *As built (G08):* the answers are given by
the interpreter itself, not by a dispatcher with a `PreviewAnswers` controller in its
registry: `Interpreter::use_preview(&Preview)` declares the preview's controllers and
answers each call it parks, on the app clock, so an `after 800` arrives at 800 ms of a
shot's virtual time and not of the wall clock, the same in `byard shot`, `byard test` and
Glowjar; `Interpreter::not_run_in_preview()` lists the calls nothing answered. A
dispatcher is a thread and a channel, and its replies would land at whatever frame the
thread reached, so a picture of a loading state would not be the same picture twice. The
thread lowers, ticks and renders each preview whose sources changed, and hands the frames
to Glowjar's render thread, where a native view, `PreviewCanvas`, draws each one into a
persistent texture (RFC-0069 §10a) with a new `RenderCtx::draw_frame(key, &RenderFrame,
size)`. That method runs the same encoder the window uses, into the texture, on the
device Glowjar already has: no second device, no copy across processes, and no external
texture (RFC-0069 §10b is for textures from another device or API).

*As built (G09):* the method is `RenderCtx::draw_frame(key, frame, size, dest)`. `frame`
is an `Option<&Arc<RenderFrame>>`: the preview thread hands a frame once, when it rendered
a new one, and every frame after that draws the texture as it was left, which costs the
quad and nothing more. `size` is a `FrameSize`, the frame's logical size and the scale to
draw at relative to the window (the canvas's zoom; the encoder multiplies it by the
window's own scale, so a zoomed preview's text is drawn at the zoom rather than stretched;
a side past 4096 pixels lowers the scale). The encoder
gives each such texture a surface of its own among its targets, the state a second
window has, shares every pipeline and atlas with the window, encodes the frame into it
and submits it before the window's frame, in one round with it. The texture is kept in
the surface's format. A native view is made from `Default` by the registry, so it is
given the preview thread through `App::share` and takes it in `attach` with
`AttachCtx::shared`: a value shared per app, not per process, so two apps in one process
(two tests) do not see each other's.

*As built (G08):* what Glowjar calls to draw one is the same short path `byard shot
--preview` takes. `resolve_program` fills `ResolvedProgram::previews`; a preview is
picked by its address with `byard_compiler::preview::find`, which answers a
`PreviewNotFound` naming the closest addresses when there is none; then, on a fresh
`Interpreter` with the theme and the scheme set, `load_views(&program.views)`,
`use_preview(&preview)`, `lower_view(&preview.root, &known)`, and `tick` and `render` at
`preview.size`. `use_preview` works out each answer's value once, when the preview
starts, so a call answers by matching data, not by evaluating byld. The answers'
values may call the program's functions and read its constants, as a view's arguments
do.

A user's native view or platform view has no implementation in Glowjar (it is Rust in
the user's app) and is drawn as RFC-0069 §11's headless placeholder, with its name.

A preview's interpreter that panics is dropped, never reused: the call is made under
`catch_unwind`, and the preview shows "this preview stopped" with the panic message and
a button that starts it again. A fault is not a panic; it is shown on the preview with
its span, as in the app.

*As built (G09):* the "one preview thread" above became a planning thread and up to four
lanes, one for each core. The planning thread watches the files, resolves the program
and works out the cells; each cell's interpreter lives on one lane for as long as it
runs, since an `Interpreter` holds `Rc`s and stays on the thread that made it, and the
lanes reload their cells side by side. With one thread a save cost the sum of every
preview it reached (eight previews of `Tile` took 18 to 22 ms of a 45 ms redraw); with
lanes it costs the slowest lane's share. A lane waits on its channel while none of its
cells is busy, so an idle canvas wakes no thread. A cell's state (its fault, the calls
not run, whether it stopped) is kept beside its frame, and the canvas's list of cells is
made from those in the order the plan gave, under one lock, so a lane that changes a
cell while the plan is published loses nothing. The headless placeholder of a platform
view draws its name; a native view the project declares in `[native_views]` draws as
the registry's stand-in, a faint panel, since its Rust is in the app.

**The grid.** Glowjar shows the previews of the file in focus as a grid. Each can be
shown at other sizes (presets and a free size), in light and dark, in another locale and
at another text scale (once the engine has them, see the options above), like Xcode's
variants; a variant is Glowjar's setting, not an edit, and the preview's own attributes
are its first variant. A view with no preview is shown with arguments made from its
parameter types (a `Str` is its parameter's name, an `Int` 0, a list empty, a record with
each field made the same way, an optional `none`, a `Fn` that does nothing; a `Str` is
not left empty, because an empty text draws nothing and hides the layout being looked
at), with a button that writes them out as a `preview` block through RFC-0078's
`InsertPreview` edit, which `byard check` passes and `byard fmt` leaves unchanged.

*As built (G09):* the grid is the file's previews, each in the variants the canvas's
bar picks (its own size, three quarters and one and a half of its width, and the phone,
tablet and desktop presets, each light, dark or both; its own size and the wide one, in
both, by default), and no locale or text scale, which the engine does not have. Two
more things are Glowjar's settings, not edits. A preview can be shown as a matrix: every
size in both schemes, labelled, in place of its row. And a preview can be pinned: it
stays on the canvas, at its own size, above the file's previews, while another file is
in focus. The made-up values are worked out from the parsed file in focus, added to its
text for the resolver as a `preview "made up"` block, and drawn as any preview is; a
parameter with a default or that may be left out is left out, since the view's default
is a better sample, a `bind` parameter cannot be made up (there is no `var` to bind) and
says so in place of the cell, as a type that loops or that names a type parameter does.

**Interacting.** A click on a preview makes it live: pointer and key events go to its
interpreter, so a toggle can be toggled and a field typed into, until `Escape` or a
click elsewhere. Its `var`s are then the preview's own state, kept across edits as
below. *As built (G09):* a preview is made live with the play button above it, not a
click on it, because a click on a preview is RFC-0078's selection; `Escape` ends it.

**The running app.** With an app attached, the canvas can also show the app's own
window, from the frames the app already draws, at the app's state. That is the attached
app, not a preview, and nothing in it is answered.

**Redraw on edit.** The language server tells Glowjar when a document changes (§8), and
Glowjar's file watcher when a file is saved outside an editor. The preview thread
reparses only the changed file (`ParsedFile`), diffs it with `reload::diff_program` and
applies it with `Interpreter::reload` as the dev runner does, so a reactive-compatible
change keeps each preview's `var`s (a toggled toggle stays toggled), and redraws the
previews whose `affected_views` changed. The target is under 50 ms from save to redrawn
previews on the CI reference machine (G09); the number is measured and written here
before this RFC is accepted.

*As built (G09):* a save resolves the project again, every file, with a resolution that
leaves the lints out (`Resolution::program(edition).without_lints()`, since the canvas
shows none), not the changed file alone: a preview runs the program as the resolver
makes it, with the checks that say whether it may be drawn, and reparsing one file
would leave the cross-file passes to redo by hand. The change is worked out once,
`diff_program` and `affected_views` from the views the cells last ran to the new ones,
and handed to every lane; a cell whose preview the change does not reach is not
reloaded and keeps its frame. Keeping `var`s across the reload needed one change to the
interpreter: `Interpreter::reload` kept the root view's `var`s, and a preview's call is
the root, so the state of the views it calls was lost; `keep_instance_state(true)`
keeps each user view instance's `var`s too, by the view and its place among the
instances of that view, and drops them when the reload is not reactive-compatible.

Measured by `a_save_redraws_its_previews_within_budget`
(`crates/glowjar/tests/it/budgets.rs`): Stockroom's `parts.byd`, `Tile`'s padding
changed and saved, until all eight of its previews (two previews, four variants each)
drew again, nine saves, the median held to `[glowjar] preview_redraw_ms = 50`. On a
four-core Linux machine with llvmpipe, in the debug build the test suite uses, the
median was 38 to 41 ms over three runs. Of that, the resolution is about 24 ms (parsing
the ten files about 7, the type checks about 9), working out the change about 2, the
lanes about 10, and the file watcher and the step that hands the frames over the rest.
Drawing the new frames into their textures is the render thread's, in its next frame.

*As built (G08):* `App::run` drops the previews inside its program loading, so nothing an
app runs holds them, and `byard::Shot::preview("View/name")` draws one from an app's own
Rust, with the app's native views, and with the preview's answers in place of its
controllers, as everywhere else a preview is drawn.

**Recorded.** A preview's interpreter always records its frames as §3 does (with
`set_inspect_wanted(true)` on its own frames), because RFC-0078's canvas selects and
edits through the record.

**Elsewhere.** The same preview, with the same answers, is drawn by
`byard shot --preview "ProductList/sample, dark"`, and every preview of the project by
`byard shot --previews <DIR>` (one PNG each, named after its address). A scenario file
that `byard test` runs can write `preview = "ProductList/sample, dark"` in place of
`view = "..."` (RFC-0058) to start from it; a scenario's `size` and `scheme` override
the preview's own.

### 8. Editor integration

Issues: G02 and G03 (what the language server gains), G16 (Glowjar and the editors).

The editor and Glowjar have to agree on one thing: the text of a file that is open in
the editor and not yet saved. Glowjar reading the file from disk would show a preview of
what was last saved, and an edit from RFC-0078 written to disk under an open editor
would be lost or clash.

**The second channel.** When `byld-lsp` starts, after `initialize`, it opens a listening
endpoint of its own, in the same directory and with the same permissions as §1, and
writes `lsp-<pid>.json` with the workspace root beside it. Glowjar connects to the one
whose root contains its project. The channel speaks LSP's base protocol (headers and
JSON-RPC), through `lsp_server::Message::read` and `write`, which `byld-lsp` already
uses for stdio, so no second framing is written.

Over it:

- **Documents.** On connect, the server sends `byld/didOpen` for every open `.byd`
  document with its text and version, and from then on forwards every `didChange` as
  `byld/didChange` (with the changes as below) and every `didClose`. Glowjar's
  previews and RFC-0078's canvas read these texts in place of the files.
- **Edits.** Glowjar sends `byld/applyEdit` with a `WorkspaceEdit` of versioned text
  document edits. The server sends it on to the editor as `workspace/applyEdit`, and
  answers Glowjar with the editor's result. Because the edit is the editor's, it is one
  undo step there, and the document version check means an edit computed on a text the
  user has since typed into is refused by the editor rather than applied in the wrong
  place.
- **Reveal and cursor.** `byld/reveal` from Glowjar and `byld/cursor` to Glowjar, as §4
  says.

An editor whose client does not advertise `workspace.applyEdit` gets no edits to its
open documents: Glowjar shows the edit as refused and says why. When no language server
is attached at all, Glowjar edits files on disk itself (written to a temporary file and
renamed) and keeps its own undo list, and only for files no editor has open, which it
cannot know without the server, so it asks the first time.

*As built (G16, the server):* the channel's code is a crate of its own, `byld-channel`
(messages, framing, discovery, transport, positions), which `byld-lsp` and Glowjar both
depend on. Four things differ from the text above, each found on contact with the code:

- The files go in a folder of their own, `byard/lsp/` (made and checked by the same
  `prepare_dir`), as `lsp-<pid>.json` and `lsp-<pid>.sock`, not beside the apps':
  `discovery::scan` reads every `.json` of the apps' folder as an app's file and reports
  any other as a problem. The file names the channel version, the server's version, its
  pid, the workspace's folders (`roots`, from `workspaceFolders` or `rootUri`), the
  editor's name and the endpoint.
- The endpoint runs on a current-thread tokio runtime on a thread of its own, the same
  shape as the inspect server, with the same Unix and Windows rules (a socket of mode
  `0600` with every peer's uid checked; a named pipe `byld-lsp-<pid>-<16 hex>` made as the
  first instance, refusing remote clients, with a DACL for the user's SID, and checked by
  Glowjar with `GetNamedPipeServerProcessId`). So the framing is the base protocol's,
  written once more over tokio's streams in `byld_channel::frame`, with
  `lsp_server::Message` as the type: a named pipe takes a read and a write at once only
  with overlapped I/O, which `Message::read`'s blocking reader cannot give. The main loop
  waits on the editor and the channel with `select!` and never on a connection.
- Glowjar says `byld/hello` first (`channel`, `client`, `version`, and its `project`), and
  the answer carries every open document with its text and version, rather than a
  `byld/didOpen` for each after it: one answer, so no change can fall between the list
  and the first `byld/didChange`. A hello of another major is refused with code `-32100`
  and a message naming both versions; any other request before a hello with `-32101`.
  Changes are forwarded after the server applied them, the same ranges in the same
  order, and are not sent at all while no Glowjar has said hello.
- The editor's options come in `initializationOptions.glowjar` (`path`, `cursor`,
  `reveal`, and `channel: false` to keep the endpoint closed); a later
  `workspace/didChangeConfiguration` with `byld.glowjar.path` changes the path. The
  server serves "Open in Glowjar" itself, as the command `byld.glowjar.show` in its
  `executeCommandProvider`, so the lens works in an editor with no Byard plugin: it
  sends `byld/show` to the connected Glowjar whose project holds the file, or starts
  Glowjar on the file (`glowjar <file>`, in a process group of its own, with nothing on
  its standard streams) from the configured path, next to `byld-lsp`, on `PATH` or in
  cargo's `bin` folder, and sends it the `byld/show` once it says hello; or it fails
  with code `-32102` and a message naming `cargo install glowjar --version <version>`.

*As built (G16, Glowjar):* `glowjar::editor_link::EditorLink` keeps the one connection, on
a thread of its own parked on the folder's watch and the connection, so an idle Glowjar
wakes nothing. It follows the open project: of the servers whose `roots` hold it, the one
whose root is deepest, then the newest; a server that starts later is connected to when
its file appears, and one that stops hands every buffer back to the disk. What the editor
has open is what the canvas edits and draws: `LinkedSink` reads such a file from the
buffer and makes an edit there as `byld/applyEdit`, versioned, and the edit is done once
the editor's change of it has come back, so the next read is of the text after it; a
file the editor does not have open is read and written on disk with Glowjar's own undo,
as without a server (Glowjar knows which files are open, so it does not ask). Glowjar's
own undo of an edit made in the editor is the inverse edit, sent the same way: one more
step of the editor's undo. A change whose version is not the next makes Glowjar ask for
the whole text with `byld/documentText`. The previews draw the buffers through
`PreviewHost::draw_buffer`; a handle being dragged draws over them and gives the file
back to the buffer, not to the disk, when it lets go. The cursor selects, in the cell
selected now and else in the first that draws one, the innermost element whose span holds
it (its end included, where a cursor after `)` stands); that selection is marked as the
editor's (`Selected::by_editor`), so it is not shown back in the editor and the code
view's caret stays where the cursor is. In an attached app the cursor outlines the
innermost element of the Live tree written there (`highlight`, without changing what is
inspected). A selection made on the canvas, or an element inspected in the Live tool
window, is shown with `byld/reveal` and `takeFocus: false`; "Open in editor" asks with
`takeFocus: true`, and runs `editor_command` only when the answer is `unsupported`. A
`byld/show` opens the file at its line in Split mode. The status bar names the connected
editor, with what it can do.

**Plugins.** The VS Code extension and the JetBrains plugin each gain a command,
**Open in Glowjar** (it runs `byard jar` in the workspace), a setting for the Glowjar
executable next to `byld.lsp.serverPath` (`byld.glowjar.path`, empty for `byard jar`'s
own search), the `byld/cursor` notification and the `byld/reveal` handler. The server
adds a code lens, "Open in Glowjar", above each `View` and each `preview`, which runs
the same command with the view or preview selected. Both plugins still start
`byld-lsp` over stdio as they do today; nothing about how the editor talks to the server
changes. An editor with neither plugin loses cursor sync and keeps everything else:
edits arrive as `workspace/applyEdit`, which is standard, and open in editor uses
`window/showDocument` or, without it, `editor_command`.

**What the language server gains.** Two things the canvas reads from the server, and
three the editors use directly:

- `textDocument/references` (G02), for views, `type`s, `fn`s, `let`s, `var`s,
  parameters, style names and enum cases, over the project and its path dependencies,
  on the index `rename` (`capabilities/rename.rs`) already walks, and only for the
  symbol the name resolves to, never for another that shares its text.
- `textDocument/signatureHelp` (G02), triggered by `(`, `,` and `:`, for user view
  calls, `fn` calls and intrinsics (from the catalogue, RFC-0005), with the active
  parameter, its type, its default and its doc comment. The same signature data, sent to
  Glowjar as `byld/signature`, fills RFC-0078's property panel for a user view call.
- `textDocument/documentColor` and `colorPresentation` (G03), for colour literals and
  for theme tokens that resolve to a colour. A token's presentations offer the theme's
  tokens first, so picking in the editor does not turn a token into a literal; the
  canvas's colour picker (RFC-0078 §2) orders its choices by the same rule.
- `textDocument/foldingRange` (G03), for children blocks, `style { }`, attribute lists
  that span lines, `fn` bodies and runs of comments.
- `TextDocumentSyncKind::INCREMENTAL` (G03), in place of `FULL`: the server applies each
  range to its stored text and reparses. With it, the `byld/didChange` forwarded to
  Glowjar carries the same ranges, in the order the server applied them, with the
  document version. Glowjar applies them to its own copy; a version that is not the
  next one (a dropped message) makes it ask for the whole text with
  `byld/documentText`.

### 9. Cost

Issues: G06 (the server's cost), G17 (the budgets).

Inspect has three states, and each costs something different:

| State | What runs | Cost |
|---|---|---|
| Off (`inspect` feature off, or `App::inspect(false)`) | the interpreter's side, never switched on | one relaxed load per frame in `acquire_recycled`; no server, no symbol of `byard_inspect` in the binary |
| Enabled, nobody attached | the server thread, parked on its listener; one relaxed load per frame in `acquire_recycled`; one `InspectTable` push per lowered element | no allocation per frame, no wake |
| Attached | the record on frames that ran layout, the server's diff, watched elements and instances | under 1 % of the frame budget on Stockroom (to be measured, see the status) |

**Message sizes**, measured on this RFC's base commit with Stockroom in its test harness
at 1100 by 720, with the record of §3 encoded both as JSON lines and as a binary
encoding (LEB128 integers, `f32` rects) for comparison:

| Screen | Elements | JSON tree | Binary tree | JSON, every rect changed | Binary, same |
|---|---|---|---|---|---|
| Dashboard, 60 products | 117 (52 boxes, 65 texts) | 9,475 B (81 B each) | 3,496 B | 3,011 B | 1,989 B |
| Products, 60 products | 164 | 13,248 B | 4,781 B | 4,275 B | 2,825 B |
| Products, 2000 products | 169 | 13,610 B | 4,882 B | 4,415 B | 2,915 B |

The 2000-product list is windowed, so the tree is the size of the screen, not of the
data. The worst steady case, every rect on the screen changing every frame (a resize),
is 4.4 KB a frame in JSON, 265 KB a second at 60 frames: a local socket moves that in
well under a millisecond. Encoding runs on the server thread, not the logic thread. Q1
draws the conclusion.

**Steady frames.** With a client attached and the screen not changing, the logic thread
builds no record (no layout ran), the server sends nothing, and nothing is allocated.
With the screen changing, the record reuses its buffers (§3).

**The server thread.** Parked on `accept` (or the pipe's connect) while nobody is
attached, and on the record slot and its sockets while somebody is. It never wakes the
logic thread except to deliver a request.

**Budgets.** New keys in `ci/budgets.toml`. Each is read by the test named beside it,
which prints what it measured next to the ceiling, as the existing budget tests do:

| Key | Ceiling | Read by |
|---|---|---|
| `[inspect] binary_symbols` | `0` | the `Binary size` step of the `budgets` job in `.github/workflows/ci.yml`, which runs `nm` on the unstripped release `aura-weather` (built without `inspect`) and counts symbols from `byard_inspect` |
| `[inspect] idle_logic_wakes_per_second` | `0` | `examples/inventory/tests/it/budgets.rs`, `an_attached_idle_app_does_not_wake_the_logic_thread`: Stockroom with Glowjar's protocol client attached and watching the tree, state and telemetry |
| `[inspect] steady_frame_allocations` | `0` | `crates/byard-platform/tests/it/frame_budget.rs`, `an_attached_steady_frame_allocates_nothing_extra`, beside the accessibility flag's test |
| `[inspect] off_frame_allocations` | `0` | same file, `a_frame_with_inspect_off_records_nothing_and_allocates_nothing_extra` |
| `[inspect] attached_frame_overhead_percent` | `1` | `examples/inventory/tests/budgets.rs`, `an_attached_frame_costs_under_one_percent_more`, ignored in the main run and run by the budgets step on Linux, like the other times there |
| `[inspect] telemetry_frame_percent` | `1` | `crates/byard-inspect/tests/it/telemetry.rs`, `a_watched_frame_costs_under_one_percent_of_its_budget`: the meter's work a frame, as its own `Owner::Inspect` samples time it (added by G15) |
| `[inspect] tree_message_bytes` | `15_000` | `examples/inventory/tests/it/inspect.rs`, `the_products_tree_fits_its_message_budget`: the first `tree` message for the Products screen with 2000 products, 13,610 B today, plus 10 % |
| `[glowjar] idle_logic_wakes_per_second` | `0` | `crates/glowjar/tests/it/budgets.rs`, `an_idle_glowjar_does_not_wake` |
| `[glowjar] idle_rss_bytes.<os>` | measured when G17 lands | `crates/glowjar/tests/it/budgets.rs`, `glowjar_memory_stays_within_budget`, in the memory budgets step |
| `[glowjar] stripped_bytes` | measured when G17 lands | the `Binary size` step, on the stripped release `glowjar` |
| `[glowjar] preview_redraw_ms` | `50` | `crates/glowjar/tests/it/budgets.rs`, `a_save_redraws_its_previews_within_budget`, ignored in the main run and run alone by the budgets step on Linux, like the other times there |

`[binary] aura_weather_stripped_bytes` is not raised. What an app without `inspect`
links of this RFC is the compiler's side (§10), which the milestone's definition of
done holds to 0.5 % of the stripped `aura-weather`, checked against the base in each
change that adds to it; a percentage of growth only means something against a base,
so it is not a standing key. The server itself is held to nothing by
`binary_symbols`. The budget tests named above are added to the lists in the `budgets`
and `memory budgets` steps, whose counts of tests that ran go up by the same number.

A controller call costs what it costs today. There is no benchmark of the bridge yet;
`crates/byard-core/benches/bridge.rs` adds one (a call dispatched, run and applied, with
the call log off), and it is held by `[bench] regression_percent` like the others.

### 10. Packaging

Issue: G17.

**Crates.**

- `crates/byard-inspect-protocol`: the protocol types, the JSON codec, discovery, a
  blocking `Client` and the `Mirror` of §3, used by the server and by every client
  (Glowjar, tests, scripts). It depends on `serde`, `serde_json` and `rustix` (Unix) or
  `windows` (Windows), all in the tree already. It is a crate of its own rather than
  a `client` feature of the server, so a client never compiles the server, nor
  `byard-core` with the GPU stack behind it.
- `crates/byard-inspect`: the transport (§1) and the server. It depends on the
  protocol crate, `byard-core`, `tokio` (a current-thread runtime on the server's own
  thread) and `rustix` or `windows`.
- `byard_core::inspect`: `FrameRecord` and the slot (§3), with no dependency beyond
  `byard-core`'s own.
- `byard-compiler`: `InspectTable`, `interp/eval/inspect.rs`, the preview declaration,
  `answer`, and the recorder of style tiers. These are not behind a cargo feature, and
  cannot usefully be: `byard`'s default `cli` feature brings `byard-cli`, which always
  has inspect, into the same build as the app, and cargo unifies features across a
  build, so a compiler feature would be on in every app that keeps the defaults. They
  are switched off at run time instead, as `access.rs` is, and the frame budget tests
  of §9 hold that switched off they cost nothing per frame. `byard check` parses and
  checks previews in every build, which needs the declaration there anyway.
- `crates/glowjar`: the app, with a `byard.toml`, its views in byld, and one Rust
  controller that owns the project, the protocol and language server clients and the
  preview thread, plus the `PreviewCanvas` native view. `byard check` runs on its views
  in its tests. `glowjar [path]` opens a project (the start screen lists the running
  apps and recent projects when no path is given), and `glowjar --attach <pid>`
  attaches to a running app. When the app it is attached to exits, Glowjar goes back to
  the start screen with a line saying so.

**Features.** `byard` gains `inspect = ["dep:byard-inspect"]`. (The first draft also
turned on a `byard-macro/inspect`; nothing in the macros depends on inspect, so there
is no such feature.)
`byard-cli` depends on `byard-inspect` directly, so `byard dev` always has inspect.
`App::inspect(on: bool)` is a `const fn` beside `App::hot_reload`, and exists only with
the feature; without it, a call to it does not compile, which is what tells a developer
the feature is off.

**Releases.** `.github/workflows/release.yml` builds `glowjar` for the same four targets
as `byard` and `byld-lsp` and adds it to `SHA256SUMS`, and `glowjar` is published so
that `cargo install glowjar` works. `byard jar` looks for `glowjar` next to its own
executable, then on `PATH`; if it finds none, or one whose protocol major differs, it
prints the one command that installs the matching version
(`cargo install glowjar --version <byard's version>`) and exits 1. The VS Code and
JetBrains plugins look in `byld.glowjar.path`, then on `PATH`, and say the same command
when they find nothing. On Linux, `byard bundle --layout linux` (RFC-0045) packs Glowjar
with an icon and a menu entry, as it does an app.

*As built (G17):* the name is `byard jar`, with `byard glowjar` as an alias for
whoever types the whole name: it is short, and a jar is what Glowjar is named for.
It looks in `BYARD_GLOWJAR` when that is set, then next to its own executable, on
`PATH`, in cargo's `bin` folder and, on macOS, in `/Applications` and
`~/Applications`. It knows the protocol from `glowjar --version`, which prints
`glowjar <version> (inspect protocol <major>.<minor>, channel <major>.<minor>)` and
opens no window; a Glowjar that prints no protocol is older than the command and is
refused like one of another major. The path and `--attach <pid>` are passed on, and
Glowjar starts in a process group of its own, so closing the terminal does not close
it. The release does not put `glowjar` beside `byard` in one archive: Glowjar reads
its views beside itself, so it ships as `byard bundle` lays it out, the RFC-0045
prefix with its launcher entry and icon on Linux, `Glowjar.app` on macOS and a folder
on Windows, one archive per target in `SHA256SUMS`. Glowjar's icon is
`assets/brand/glowjar-icon.svg`. The plugins pass `byld.glowjar.path` to the server
(§8), which looks there and then where `byard jar` does. The guide's pictures are
taken by `crates/glowjar/tests/it/guide.rs` from the chapter's first sample and
written with `BYARD_BLESS=1`; without it they are taken again and compared with the
committed ones on Linux, where they were taken. Glowjar's own budgets are
`[glowjar] idle_rss_bytes.linux` (the program in a window under Xvfb, settled) and
`[binary] glowjar_stripped_bytes`.

**Documentation.** A guide chapter, "Designing and inspecting with Glowjar", whose
samples are checked like every chapter's and whose pictures are made by a test with
`App::shot` (the library side of `byard shot`, which also draws Glowjar's own native
views), so they never go stale.

**Shipped apps.** An app that turns `inspect` on for a release build ships a server any
process of the same user can attach to and write `var`s through. That is the same user's
own processes, which could already read its memory, but it is still not a thing to ship
by accident: `byard bundle` warns when the executable it packs contains the server,
which it finds by a marker string the server crate keeps in the binary (a `#[used]`
static).

## Drawbacks

- **A protocol is a promise.** Every field sent is one a script may come to read. The
  major version is the way out, and each major is a break for every client at once.
- **The record duplicates what the access tree builds.** Both walk the same paint walk
  and record a rect per element. They record different elements (the access tree skips
  what a screen reader should not hear) and different facts, and merging them would put
  one's cost on the other's users.
- **In-process previews share Glowjar's fate.** A stack overflow in the interpreter,
  which `catch_unwind` cannot catch, ends Glowjar with every preview in it. The app
  being inspected and the editor are other processes and are not affected; Glowjar
  restarts with its panes as they were. Q6 weighs this against a child process.
- **Two channels from the language server.** Glowjar's second channel is one more thing
  in `byld-lsp` to keep working. The alternative (a relay that sits between the editor
  and the server) breaks every editor that starts `byld-lsp` itself.
- **A written `var` is a state the code did not produce.** A developer can make an app
  show a state its own actions cannot reach. The timeline marks every write, and Q3
  limits writes to `var`s, whose values are the app's own input.

## Rationale and alternatives

- **An in-window inspector, like the HUD.** It would need no protocol and no socket.
  But a tree, an inspector and a timeline cover the app they inspect, are drawn by the
  interpreter they measure, and are attributed to `Owner::DevTools` inside the app's
  numbers. And the design canvas of RFC-0078 needs a window of its own anyway.
- **Glowjar runs the app's program itself.** Previews do (§7), with answered
  controllers. The live app cannot be: its controllers are the user's Rust, linked in
  the user's binary. Attaching is the only way to see the real thing.
- **The access tree as the protocol.** RFC-0058 asserts on it and it already has rects
  and roles. It has no spans, no instances, no style and deliberately leaves out
  elements a screen reader should not hear. Glowjar needs all of those.
- **Polling instead of a frame record.** Ask the logic thread for the tree on a timer.
  It wakes an idle app (`[idle] logic_wakes_per_second = 0` would fail), and it is late
  by up to the polling period.
- **Not doing this.** The design canvas (RFC-0078) is not possible without §2 and §3,
  and the questions in the motivation stay answered by `Text` and `trace`.

## Prior art

- **Flutter DevTools and the VM service protocol.** A JSON-RPC protocol over a
  WebSocket, with the widget tree, a layout explorer, and "select widget mode" that
  picks in the running app. Its widget tree maps to source through a
  `--track-widget-creation` transform, which is this RFC's `InspectTable`. Flutter's
  service listens on localhost TCP with an auth code in the URL; this RFC uses a socket
  the file system protects instead (Q2).
- **The Chrome DevTools Protocol.** Versioned domains, a client that subscribes to what
  it shows, and node ids that are local to a session (this RFC's handles). Also its
  lesson: a protocol that many tools read is hard to change, so fields are only ever
  added.
- **React DevTools.** A bridge with an operations array per commit (add, remove,
  reorder, update), sent only while the panel is open. §3's `ops` are the same shape.
- **SwiftUI previews and Jetpack Compose `@Preview`.** Previews declared next to the
  view in the same language, with parameters for size, scheme and locale. SwiftUI runs
  previews in a separate process; Compose renders them in the IDE with layoutlib, which
  stubs Android's services. §7's `answer` is Byard's version of the stub, written in the
  preview instead of injected by the tool.
- **Storybook.** Stories with mocked data, addressed as `Component/Story`. The address
  format of §7 is the same.
- **RFC-0042 in this repository.** Built in the paint walk, behind a frame flag set from
  an atomic in `Relay`, with the buffers recycled and a test that the flag off builds
  nothing. §3 copies it.

## Resolved questions

### Q1, what goes on the wire: JSON lines or a binary encoding

**Question.** The design notes left the encoding open. JSON is readable by anything; a
binary encoding is smaller. The tree is the largest thing sent, and it may change every
frame.

**Options.** (a) JSON lines; (b) a compact binary encoding (LEB128 integers, `f32`
rects, a string table), as measured; (c) MessagePack or CBOR, binary but
self-describing; (d) JSON for everything but the tree, binary for the tree.

**Resolution: (a), with the handshake able to add (d) as a minor version.** The numbers
in §9: the largest tree Stockroom has is 13.6 KB in JSON and 4.9 KB in binary; a frame
in which every rect on screen changes is 4.4 KB against 2.9 KB. Over a local socket
the difference is not measurable at 60 frames a second (265 KB/s against 175 KB/s).
The encoding runs on the server thread, so its cost is not on the frame either; in a
debug build, both encoders together took 172 to 289 µs per full tree, and the release
encoder writes into a reused buffer. What JSON buys is that every client can read it
with what it already has: the VS Code extension (TypeScript), the JetBrains plugin
(Kotlin), a test, and a developer with `socat` and `jq`. And a minor version can add a
field without either side changing its parser. MessagePack (c) loses the readability
and keeps most of the size. If the socket spike in the status block finds the attached
cost over `[inspect] attached_frame_overhead_percent`, the server adds `"binary"` to
`encodings` for the `tree` and `ops` messages only, which is (d), and clients that do
not list it keep getting JSON.

### Q2, which transport on each platform, where the socket lives, and who may open it

**Question.** The protocol needs a local transport that the same user can open, that
other users cannot, and that a client can find.

**Options.** (a) TCP on `127.0.0.1` with a token in the discovery file; (b) abstract
Unix sockets on Linux, as `single_instance.rs` uses; (c) Unix sockets in a per-user
directory on Unix, named pipes with a DACL on Windows; (d) a WebSocket on localhost, for
a browser client.

**Resolution: (c).** A socket file in a directory only the user can open is protected
by the file system, with no token to leak into a log, and the peer check
(`SO_PEERCRED`, `getpeereid`) confirms the uid of every connection. TCP (a) can be
opened by any local user and by a web page through DNS rebinding unless the token is
right, and a token in a file is protected by the same file permissions (c) uses
directly. An abstract socket (b) has no permissions at all: any process of any user in
the network namespace connects. On Windows, a named pipe with a DACL for the user's SID,
remote clients rejected and the first-instance flag, gives the same guarantee. The
directories are `$XDG_RUNTIME_DIR/byard/` (which the system makes per user and `0700`),
`/tmp/byard-<uid>/` created `0700` and checked when that is unset, `$TMPDIR/byard/` on
macOS (per user already), and discovery files in `%LOCALAPPDATA%\byard\run\` on Windows.
A browser client (d) is not a goal; if one becomes one, it can be a bridge process that
is a client of this protocol.

### Q3, may a tool write a value, which ones, and what does reload do to it

**Question.** Writing state from Glowjar is the fastest way to see a view in a state
that is hard to reach. Which bindings may be written, and what happens to a written
value when the file is saved and the program reloads?

**Options.** (a) No writes, read only; (b) `var`s only, applied as an action would be;
(c) any binding, `let`s and parameters included; (d) controller fields too.

**Resolution: (b).** A `var` is the program's own input: the app sets it from actions,
and every binding that reads it is derived from it, so a written `var` produces a state
the program can be in, computed by the program's own code. A `let` (c) is derived:
writing one would show a value its inputs do not give, and the next change to its
inputs would overwrite it silently. A parameter belongs to the caller and is
recomputed by it on every change. A controller's fields (d) are Rust state that the
controller's own code assumes it alone changes. The write is applied at step 0 of the
next tick through `write_var`, so `on change` runs and everything downstream is marked,
exactly as for a controller's result. On reload: `Interpreter::reload` keeps a `var`'s
signal by name across a reactive-compatible reload, so a written value is kept like any
other value the `var` had; a structure-incompatible reload resets every `var` of the
view to its initial value, the written one included, as it does for values set by the
app. A `var` whose type changed is a structure change, so a written value is never
reinterpreted as another type. The timeline marks each write so a state reached this way
is never mistaken for one the app reached.

### Q4, how a controller's fields are shown

**Question.** A controller is a Rust struct. Showing its fields by value means the
inspect server needs to read them, while the macro that defines the controller has no
dependency on `byard-core` and a field may be of any type.

**Options.** (a) Show the field names and types from `BYARD_FIELDS`, no values; (b)
require `Debug` on every controller and show its output; (c) a borrowed conversion
trait, implemented for the types that have a value Byard can show, with a fallback for
the rest; (d) only the values the controller chooses to expose with a method.

**Resolution: (c).** `byard_core::bridge` gains `InspectValue`, with `fn inspect(&self,
out: &mut ValueWriter)`, implemented for the types `IntoHostValue` covers but by
reference (`IntoHostValue::into_host` consumes its value, and inspection must not move
or clone it), and for `Arc<T>`, `Mutex<T>` and `RwLock<T>` (read with `try_lock`, shown
as "locked" when held, so the inspector never waits on the app), the atomics, `Option`,
`Vec`, `HashMap` and `BTreeMap`. With `byard-macro`'s `inspect` feature, which
`byard/inspect` turns on, the struct form of `#[byard_controller]` emits an
`InspectFields` impl that writes each field through `InspectValue` when the field's type
has it and its type name from `BYARD_FIELDS` when it does not (autoref specialization:
the macro sees each field's concrete type). The impl form overrides
`Controller::inspect_fields`, a new trait method whose default writes nothing, to call
that `InspectFields` impl when the type has one, by the same specialization, so a
controller written with the impl form alone still compiles and shows its methods' calls
with no fields. With the feature off,
the macro's output is the same as today, byte for byte, which a test in
`crates/byard-macro/tests/it/controller.rs` holds. `Debug` (b) would force a bound on
every controller for a tool, and its text is not a value Glowjar can page or compare.
Names only (a) answers "what is in it" with nothing. Lists are paged as values are (§5).

*As built (G14):* the trait method is `InspectFields::write_fields`, not
`inspect_fields`, so a type that is both a controller and has the struct's impl never
has two methods of one name in scope. A field without `InspectValue` is written by its
type's name from `std::any::type_name`, without paths (`Arc<Socket>`), rather than by
its `BYARD_FIELDS` entry, which names only the outer type (`Arc`). `#[derive(IntoHostValue)]`
and `#[derive(HostValue)]` also emit `InspectValue` for the record with the feature, under
the field names the record has, so a controller's list of its own records shows by
value. The output with the feature off is held token for token by `snapshots.rs` in
`byard-macro`'s sources (the expansion functions are private to the proc-macro crate)
against files in `crates/byard-macro/tests/snapshots`, and with the feature on against
files of its own; `--workspace` turns the feature on through `controller-demo`, so the
`test (byard-macro without inspect)` step of CI runs the crate on its own. A controller
value is shown as `Stockroom { products: [...], socket: <Arc<Socket>> }`, and Glowjar
lists its fields under the injected name as rows of their own.

### Q5, what a preview does with a controller it cannot run

**Question.** Glowjar does not have the app's Rust controllers, so a preview cannot run
them. What does a call to one do?

**Options.** (a) Fail the preview; (b) return an empty value of the result type; (c)
return `err`; (d) stay pending unless the preview answers it, and list it.

**Resolution: (d), with `answer` clauses for the answer.** Pending is a real state of
every view that calls a controller, the one it is in for the first frames of every run,
and the one `byard shot` already draws for a capability with no host, so a view
handles it already. An empty value (b) is a state the controller may never produce (an
empty product list says "you have no products", not "loading"), and would be shown as
if it were real. An `err` (c) shows the error path, which is only right when the preview
asks for it. Failing (a) makes every view that injects a controller impossible to
preview until someone writes answers. So: a preview states the answers it wants, in
byld, next to the view; what it does not answer stays pending and is listed under the
preview as "not run in preview" with the span of the call, so nobody mistakes a pending
call for a slow one. `Store` gets an empty in-memory store, because local state with no
disk is a real state too; `Http` and `System` are never run unanswered. The same rules
apply in Glowjar, `byard shot --preview` and scenario files, so a preview looks the same
everywhere.

### Q6, does a preview run in Glowjar's process or a child process

**Question.** Each preview runs an interpreter on code that is being edited. In-process
is cheaper; a child process isolates a crash.

**Options.** (a) In Glowjar's process, one interpreter per preview, on a preview thread;
(b) one child process per preview; (c) one child process for all previews, sending
frames back.

**Resolution: (a).** What runs in a preview is Byard's interpreter on byld code. None of
the user's Rust runs in Glowjar: controllers are answered and native views are
placeholders (§7). So the code that could crash Glowjar is Byard's own, and a panic in
it is a bug that `catch_unwind` isolates to that preview, whose interpreter is then
dropped rather than reused. Nor can a preview hang the thread on its own: byld has no
loop that does not end, by design (`docs/language/roadmap.md`: "a program always ends"),
and instance depth is bounded (RFC-0007 §4). A child process (b or c) needs its own GPU
device, about 40 MB of GPU memory idle by `[memory] gpu_idle_bytes`, per process, and a
way to get frames back: external textures (RFC-0069 §10b, a feature with code per
platform) or a readback, which on a 420 by 800 preview is 1.3 MB per frame and a GPU
stall. Either would make the 50 ms redraw target of G09 harder for every save, to
protect against a stack overflow that is itself a bug to fix. (G09 named RFC-0069 §10b's
external textures for drawing previews; they are the way to show a texture made by
another device or process, and with previews in Glowjar's process there is none, so
§10a's persistent texture is the path.) If one of the user's native views is ever drawn
in a preview (see Future possibilities), that is Rust Glowjar did not write, and that
preview moves to a child process; nothing else does.

### Q7, where the tree is recorded: the paint walk, layout, or lowering

**Question.** Rects are known after layout, spans at lowering, and paint order in the
paint walk. Where is the per-frame record built?

**Options.** (a) At lowering, with rects filled from layout; (b) after layout, from the
layout tree; (c) in the paint walk, as the access tree is.

**Resolution: (c), with spans kept from lowering.** The paint walk is the one place that
visits every element in paint order with its final rect after transforms, which is what
picking needs, and it already skips elements under a `when` that is false and rows a
windowed list does not draw. The layout tree (b) has no transforms and knows no
instances. Lowering (a) runs once per element, not once per frame, which is why it fills
the span table and nothing per frame. The access tree proved the flag-on-the-frame
approach costs one relaxed load when off.

### Q8, what keeps an element's identity across frames and reloads

**Question.** `uid`s change on reload and when a `when` remounts. Spans change when
anything above them is edited. What identifies "the same element"?

**Options.** (a) The `uid`; (b) the span; (c) a hash of the structural path, with
anchors and `for` keys; (d) an explicit `id` attribute.

**Resolution: (c).** The structural path (§2) is what a developer means by "the same
button": the third member of the `Card` in `Dashboard`'s second `Tile`. It survives an
edit to another element's text, a reload, and a `when` remount, which (a) and (b) do
not. An anchor (`as name`) replaces the index at its step, so an anchored element
survives a sibling inserted above it; a keyed `for` (RFC-0068 §4b) gives each item its
key, so a reordered list keeps its items. An explicit `id` (d) would be one more thing
to write for a tool. When a key does go away, §4 says what Glowjar picks instead.

### Q9, how Glowjar sees unsaved text in the editor

**Question.** Previews and the canvas must show the text the developer is editing, not
the last save, and an edit from Glowjar must not clash with typing in the editor.

**Options.** (a) Glowjar reads files from disk; (b) Glowjar sits between the editor and
`byld-lsp` and relays both ways; (c) `byld-lsp` opens a second channel for Glowjar and
forwards document changes and edits.

**Resolution: (c).** Reading disk (a) shows the last save and writes under an open
editor. A relay (b) changes how every editor starts the server: the VS Code extension's
`byld.lsp.serverPath` and the JetBrains plugin's server support provider both start
`byld-lsp` directly, and so do the editors with no Byard plugin at all. A second channel
changes nothing for the editor, reuses `lsp_server`'s framing, and makes Glowjar's edits
the editor's own (`workspace/applyEdit`), so they are one undo step and are refused on a
stale version.

### Q10, is a preview's `scheme` called `theme`

**Question.** G08 wrote the preview attribute as `theme: dark`. In byld, `theme` is the
theme value a view reads (`t.onSurface`), while light or dark is the manifest's and
`byard shot`'s scheme (RFC-0058's `scheme` key).

**Options.** (a) `theme: dark`; (b) `scheme: dark`, with `theme:` reserved for choosing
a theme.

**Resolution: (b).** The same word already means "light or dark" in `byard.toml`, `byard
shot` (`--dark` and `--light`, which pick it) and scenario files, and a preview that
picks another theme is a real future need (a package's gallery shows its components in
several themes) that would otherwise have no name left.

## Future possibilities

- **A binary encoding for the tree** (Q1), if the socket spike asks for it.
- **Native views in previews**, in a child process that links the app's Rust (Q6),
  started by `cargo` the way `byard dev` builds an app.
- **Remote inspect**, for an app on a phone or another machine (RFC-0030's "Remote
  HUD"), through a bridge that is a local client of this protocol and authenticates the
  remote side itself.
- **Record and replay**: the call log and the `var` writes are enough to replay a
  session's inputs into a preview.
- **Theme in previews**, `theme: Name` beside `scheme` (Q10).
- **Assertions on the inspect tree** in scenario files, next to RFC-0058's assertions on
  the access tree, for what a screen reader is not told (a colour, a size).
