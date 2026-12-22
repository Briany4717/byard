# RFC-0080: One typed contract for controllers

- **Status:** Accepted
- **Author(s):** Briany4717
- **Created:** 2026-12-21
- **Last updated:** 2026-12-21
- **Supersedes:** RFC-0015 (controllers in other languages).
- **Amends:** RFC-0028 and its erratum (the controller boundary), RFC-0070 (streams
  and cancellation).
- **Depends on:** RFC-0004 (the tick), RFC-0029 and its erratum (capabilities),
  RFC-0043 (`ByardError`), RFC-0065 (optional values), RFC-0077 (the inspect
  protocol, previews).

> **Placement:** `docs/rfcs/0080-controller-contract.md`

---

## Summary

A controller gets one description of itself, its **descriptor**: its methods, their
parameters, results and errors, its streams, the state it publishes and what it needs
from the system. The Rust macro writes it, a command saves it as a file in the project,
and `byard check`, the language server, previews, the strict native backend and a
controller in another process all read that same file. The app compares it with the
controller that is really there before it opens a window.

Around the descriptor this RFC fixes what a call means, once, for the interpreter, the
native backend and another process: which values cross and what happens to one that does
not fit, in which order calls run, what cancelling does, when an answer is late, what a
full stream does, and what a view sees when a controller panics or its process dies.

Byld gets no new syntax.

## Motivation

Two pieces of work are waiting for this. The strict native backend
(`crates/byard-compiler/src/aot/`) refuses `inject`, because it has no types for what a
controller takes and gives. A controller written in Python needs a protocol, and a
protocol needs to say exactly what the in-process boundary leaves to whatever Rust
happens to do.

The boundary also has gaps that apps meet today. Each of these was checked against the
code, by running it or by reading it:

- **Nothing about a call is checked.** `byard check` accepts this view with one warning
  about the `inject` and no other word, though the method is misspelt, `count` cannot be
  negative and `left` is text:

  ```byld
  View Main() {
      inject Stock as stock
      var left = ""
      Column #[gap: 8] {
          Button("Find") => stock.lsit("bolt")
          Button("Take") => stock.take("A-1", -1)
              ok n => { left = n }
          Text(left)
      }
  }
  ```

  The same is true of the engine's own capabilities: `http.gett("/x")` and
  `http.get(1, 2, 3, 4)` pass with no error, although the guide says a misspelt
  capability method is one.
- **A value that does not fit is changed, silently.** With `count: u32`, the call above
  asks the controller for 4,294,967,295 parts. A `u8` given 300 is 44. A call with no
  arguments runs with `""` and `0`.
- **A method that panics never answers.** The task ends, nothing is sent, and the `err`
  arm does not run. A view that shows a spinner shows it until it closes.
- **A write that fails can say nothing.** `room.save(x)` with no arms drops its error: the
  reply has no continuation and `resume` returns at once. The same call with only an `ok`
  arm does report it.
- **Two writes can land in the wrong order.** Calls leave the view in program order, but
  the body of a macro-made method starts on the pool, in whatever order the pool picks.
  In a probe of 200 rounds of 20 calls to a synchronous method, the bodies ran out of
  order in 147.
- **Errors have two shapes.** `Result<T, String>` reaches the view as a text, so
  `e.message` reads nothing; a capability's error is a record with `kind` and `message`.
  An unknown method is a text too.

Each of these is a small bug in Rust and a different small bug in every other language
that would speak the same boundary. The rules have to exist before a second
implementation does.

## Guide-level explanation

### The Rust half

```rust
#[derive(Clone, byard::IntoHostValue)]
struct Item {
    sku: String,
    name: String,
    qty: i64,
    note: Option<String>,
}

#[derive(byard::HostError)]                                  // new
enum StockError {
    #[host(message = "there is no part `{sku}`")]
    Missing { sku: String },
    #[host(message = "only {left} left")]
    Short { left: i64 },
}

#[byard::byard_controller]
#[derive(Clone)]
struct Stock { shelf: Arc<Shelf> }

#[byard::byard_controller(needs("files"))]                   // the argument is new
impl Stock {
    /// The parts whose name contains `query`.
    #[byard(read)]                                           // new
    async fn list(&self, query: String) -> Result<Vec<Item>, StockError> { … }

    /// Takes `count` of a part off the shelf and says how many are left.
    #[byard(complete)]
    async fn take(&self, sku: String, count: u32) -> Result<i64, StockError> { … }

    /// How many parts are below their minimum, now and whenever it changes.
    #[byard(state)]                                          // new
    fn low_stock(&self) -> impl byard::Stream<Item = i64> { … }
}
```

Without the lines marked new, and with the error as a struct of `kind`, `message` and
`left`, this controller compiles and runs against the view below today.

### The file

```sh
byard controllers          # new: writes controllers/Stock.json
byard controllers --check  # new: exit 1 if a file is missing or out of date, for CI
```

```json
{
  "format": [1, 0],
  "name": "Stock",
  "version": 1,
  "digest": "57035e038ad0401a0096f2aa67b55497",
  "needs": ["files"],
  "types": {
    "Item": { "record": { "sku": "Str", "name": "Str", "qty": "Int", "note": "Str?" } },
    "StockError": { "error": { "missing": { "sku": "Str" }, "short": { "left": "Int" } } }
  },
  "methods": {
    "list": {
      "doc": "The parts whose name contains `query`.",
      "params": [{ "name": "query", "type": "Str" }],
      "ok": "List<Item>", "err": "StockError", "mode": "read"
    },
    "take": {
      "doc": "Takes `count` of a part off the shelf and says how many are left.",
      "params": [
        { "name": "sku", "type": "Str" },
        { "name": "count", "type": "Int", "min": 0, "max": 4294967295 }
      ],
      "ok": "Int", "err": "StockError", "mode": "complete"
    },
    "lowStock": {
      "doc": "How many parts are below their minimum, now and whenever it changes.",
      "params": [], "each": "Int", "mode": "state"
    }
  }
}
```

The file is committed. A change to what views can call is then a change in a diff, and
the checker and the editor know the controller without building or running anything.

### The view

This is today's Byld. `byard check` accepts it now, with the `UncheckableInject` warning
that this RFC removes for a controller that has a file.

```byld
type Item = { sku: Str, name: Str, qty: Int, note: Str? }

View Main() {
    inject Stock as stock
    var items: List<Item> = []
    var low = 0
    var problem: Str? = none

    on mount => {
        stock.list("")
            ok rows => { items = rows }
            err e => { problem = e.message }
        stock.lowStock()
            each n => { low = n }
            err e => { problem = e.message }
    }

    Column #[p: 20, gap: 8] {
        Text("{low} items are running out")
        for item in items key item.sku {
            Row #[gap: 12] {
                Text("{item.name}: {item.qty}")
                Button("Take one") => stock.take(item.sku, 1)
                    ok left => { problem = none }
                    err e => { problem = e.kind == "short" ? "Only {e.left ?? 0} left" : e.message }
            }
        }
        when problem != none {
            Text(problem ?? "")
        }
    }
}
```

With the file, `rows` is a `List<Item>` and needs no `as`, and the view of the
Motivation gets three errors (new):

```text
main.byd:5:27: error[UnknownControllerMethod]: `Stock` has no method `lsit`: did you mean `list`?
main.byd:6:45: error[ArgumentTypeMismatch]: `take` wants `count` from 0 to 4294967295, and this is -1
main.byd:7:23: error[TypeMismatch]: `left` is a Str and `n` is an Int
```

### The same controller in Python

New, all of it. The view and the descriptor do not change.

```python
import byard

@byard.record
class Item:
    sku: str
    name: str
    qty: int
    note: str | None

class Missing(byard.Error):
    """there is no part `{sku}`"""
    sku: str

class Short(byard.Error):
    """only {left} left"""
    left: int

@byard.controller(needs=["files"])
class Stock:
    @byard.read(errors=[Missing, Short])
    async def list(self, query: str) -> list[Item]: ...

    @byard.complete(errors=[Missing, Short])
    async def take(self, sku: str, count: byard.U32) -> int: ...

    @byard.state
    async def low_stock(self): ...  # an async generator of int

byard.serve(Stock())
```

```toml
# byard.toml
[controllers.Stock]
run = ["python3", "controllers/stock.py"]
```

## Reference-level explanation

### §1 What exists today, and what is new

| Part | Today | Where | With this RFC |
|---|---|---|---|
| Values | `HostValue`: unit, bool, `i64`, `f64`, text, list, record, bytes | `crates/byard-core/src/bridge/mod.rs` | Same enum, with typed rules over it (§5) |
| Conversion | Total: a wrong shape becomes `0`, `""`, `[]` or `None`; integers are cut with `as` | same, `FromHostValue` | A value that does not fit is an error (§5) |
| The macro | Dispatch by name, streams found by their return type, `rename`, `latest`, `complete`. Arguments of the attribute itself are ignored | `crates/byard-macro/src/lib.rs` | Also writes the descriptor; `read`, `state`, `deadline`, `needs`, `version` |
| `BYARD_FIELDS` | Emitted on the struct; only the macro's own tests read it | same | Goes away: state is what a method publishes |
| Registry, dispatcher | By name; one task per call; 64 items per stream | `bridge/mod.rs` | Same, plus the checks of §9 to §12 |
| Continuations | One entry per call, by a `u64` that is never reused | `crates/byard-compiler/src/interp/eval/controller.rs` | Same rules, written down (§9) |
| Checker | The call, its arguments and what an arm receives have no type. `NotAStream` and `StreamNeedsEach` only for capabilities or with a registry | `crates/byard-compiler/src/infer.rs`, `interp/eval/controller.rs` | Typed from the file (§8) |
| A native view's commands | Declared in `byard.toml`, checked, and the app refuses to start when they differ | `interp/eval/commands.rs`, `crates/byard/src/app.rs` (`check_declared_views`) | The model for this RFC; unchanged |
| Language server | Knows the capabilities' method names after `answer` | `crates/byld-lsp/src/capabilities/` | Completion, hover and signatures of every controller (§8) |
| Previews | `answer` checks the controller, and the method for a capability | `crates/byard-compiler/src/resolve/previews.rs` | Also the method and value types of an app's controller |
| Native backend | Refuses `inject` | `crates/byard-compiler/src/aot/mod.rs` | §13 |
| Other languages | Nothing of RFC-0015 is built | none | §14 |

The native backend's answer to the view above, today, is
``main.byd:4:5: error[aot]: expected a native element, when, lifecycle, timer or for item
in [strings] key item``.

### §2 The descriptor

A descriptor has:

- **`format`**: the version of this file format, `[major, minor]`, with RFC-0077's rule:
  a minor only adds, and a reader ignores what it does not know.
- **`name`**: what `inject` names.
- **`version`**: one integer, 1 when nothing is written. The author raises it when a
  meaning changes and no type does (a price that was in units and is now in cents).
  Everything a type can show is found by comparing (§4), so nobody has to remember to
  raise it for that.
- **`digest`**: the first 32 hex digits of the SHA-256 of the canonical text, which is
  the same JSON with no `digest`, no `doc`, no spaces and every object's keys sorted. It
  says "the same interface" in a log or a handshake. It is not a signature.
- **`needs`**: what the controller asks of the system (§15), each once and in the order
  §15 lists them, so writing them in another order does not change the digest.
- **`types`**: its records, enums and errors, by name.
- **`methods`**: by Byld name (camelCase, or the `rename`), with `params` in order,
  either `ok` (a call) or `each` (a stream), `err` when it declares errors, a `mode`
  (§10), an optional `deadline_ms` (§12) and the first paragraph of the doc comment.

Types are written as Byld writes them, `List<Item>`, `Str?`, `Map<Str, Int>`, so the
parser that reads a `var`'s type reads them. An integer narrower than `i64` carries its
`min` and `max`.

State is not a separate list. A piece of state is a stream with `"mode": "state"`,
because a view reads it the way it reads any stream (Q9).

In Rust the descriptor is a static value:

```rust
pub trait FromHostValue: Sized {
    /// What this type is to a view. `IntoHostValue` has the same constant.
    const HOST_TYPE: TypeRef = TypeRef::Any;
    // …
}

pub trait Controller: Send + Sync {
    /// What this controller offers, when the macro wrote it. `None` for one
    /// written by hand, which stays untyped.
    fn descriptor(&self) -> Option<&'static Descriptor> { None }
    // …the methods it has today
}
```

The types that cross today say their `HOST_TYPE`, and so do the derives of
`FromHostValue`, `IntoHostValue`, `HostValue` and `HostError`. The macro names each parameter's and
result's type and lets rustc resolve it, so an alias or a type from another crate works;
reading the tokens, as `byard_field_type` does today, would not see through either. A
type with conversions written by hand keeps the default and is described as `Any`, so an
app that compiles today still compiles, and a `Vec` of that type is `List<Any>`. A record refers to its fields' types through a function, so a recursive
type does not need a constant that contains itself.

`Descriptor`, `TypeRef`, the comparison and the value check live in `byard-core`
(`bridge::contract`), which everyone involved already depends on. Reading and writing
the JSON is in `byard-project`, which has `sha2` already.

### §3 Where it is made and kept

One file per controller, `controllers/<Name>.json`, beside `byard.toml`. A package that
injects a controller carries the file of what it needs in its own `controllers/`.

`byard controllers` writes them:

- For the app's Rust controllers it runs `cargo run` with `BYARD_DESCRIBE` set to the
  directory. `App::run` and `App::shot` look at that variable first, write the
  descriptor of everything `provide`d and return before the engine, the window or any
  controller method starts. Only a debug build looks at it.
- For each `[controllers.Name]` with a `run`, it starts the process, reads the
  descriptor from its `hello` (§14) and closes it.

The command is the only thing that runs the project. Completion, hover and `byard check`
read files and never build or start anything.

An out-of-date file cannot be found by reading it, so there are two places that say so:
`byard controllers --check` in CI, and the app itself when it starts (§4).

The engine's capabilities have descriptors too, written in Rust next to each one in
`crates/byard-core/src/cap/`, in place of the lists of names there now. `Json.parse`,
`Store.get` and the `json` of an `Http` answer are `Any` in them.

### §4 Comparing

The comparison is by structure, between what the views **need** and what the controller
**offers**. What the views need is the file, cut to the methods the program calls. A
method no view calls is not compared, so a package keeps working when a controller drops
something it never used. The views of a package are held to the package's own file.

| Difference | Fits? |
|---|---|
| Equal digests | Yes, and nothing else is looked at |
| `version` differs | No |
| A method the views call is missing, or changed between call and stream | No |
| A new method | Yes |
| A new last parameter that is `T?` | Yes: it receives nothing |
| Any other added, removed, moved or renamed parameter | No |
| A parameter's range got narrower | No |
| A parameter's type `T` became `T?` | Yes |
| A result's type `T?` became `T` | Yes |
| Any other change of type | No |
| A record in a **result** has a new field | Yes: it is dropped at the boundary |
| A record in a **result** lost a field, or a field became `T?` | No |
| A record in a **parameter** has a new field that is `T?` | Yes |
| A record in a **parameter** has another new field, or lost one | No |
| An enum has a new case, in a **parameter** | Yes |
| An enum has a new case, in a **result** | No: no arm was written for it |
| An enum lost a case, in a **parameter** | No |
| An enum lost a case, in a **result** | Yes |
| New, removed or changed error kinds | Yes: an `err` arm already handles any kind |
| A plain stream became `latest` or `state` | No: the views may count on every item |
| A `complete` or a `state` method became anything else | No: the views may count on its promise (§10) |
| Any other change of mode | Yes |

A field of an error kind that is already `T?` is compared as `T?` with a view that takes the
error as a record, never as `T??`, which does not exist (§5).

A parameter's name counts because it is the one change types do not show:
`move(from, to)` and `move(to, from)` have the same types.

It happens in `App::run`, after the program is resolved and the controllers are
provided, where `check_declared_views` runs for native views today. It is before the
engine exists, so there is no window and no controller method has run. All differences
are told together, with where the views call:

```text
error: the controller `Stock` is not the one the views were written for
  take: parameter 2, `count`, is Int in controllers/Stock.json and Str in the app
        called at src/main.byd:23:39
  list: the app's `Stock` has no `list`
        called at src/main.byd:10:9
help: run `byard controllers`, then `byard check`
```

The error is `ByardError::Registration` with a new `RegistrationError::Mismatch`. A
controller with no file is not compared and behaves as it does today. An app compiled to
native carries what it needs inside (§13) and compares it the same way.

### §5 The values that cross

| Byld | Rust | In `HostValue` | As JSON |
|---|---|---|---|
| nothing | `()`, `None` | `Unit` | `null` |
| `Bool` | `bool` | `Bool` | `true`, `false` |
| `Int` | `i8` to `i64`, `u8` to `u32`; new: `u64`, `usize` | `Int` | a number, or a string past ±2^53 |
| `Float` | `f64`, `f32` | `Float` | a number, or `"NaN"`, `"Infinity"`, `"-Infinity"` |
| `Str` | `String` | `Str` | a string |
| `Duration` | new: `std::time::Duration` | `Int`, milliseconds | a number |
| `T?` | `Option<T>` | the value or `Unit` | the value or `null` |
| `List<T>` | `Vec<T>` | `List` | an array |
| `Set<T>` | new: `BTreeSet`, `HashSet` | `List` | an array |
| `Map<K, V>` | new: `BTreeMap`, `HashMap` | `List` of `{ key, value }` | an array of `[key, value]` |
| a record | a struct that derives it | `Record` | an object |
| an enum | new: an enum that derives it | `Str`, or a `Record` with `case` | a string, or an object with `case` |
| `Any` | `HostValue` | itself | any JSON |

The rules:

- **Integers are exact.** An `Int` is an `i64`. One outside a parameter's range is
  refused and the method does not run. A `u64` or `usize` result past `i64::MAX` is
  refused too. Nothing wraps and nothing is cut. Arithmetic in Byld keeps its own rule
  (it saturates from edition 2027); this is about a value that crosses.
- **`Int` goes where a `Float` is wanted**, as it does in Byld, and rounds past 2^53 as
  it does there. A `Float` never goes where an `Int` is wanted, not even `3.0`.
- **`f32` rounds.** A finite number that would become infinite is refused.
- **NaN is one value.** Every NaN becomes `f64::NAN` as it crosses, because the native
  backend compares floats by their bits, and two NaNs that differ would redraw a view for
  nothing and in one adapter only. `-0.0` stays as it is.
- **Text is UTF-8**, not normalised. It may be empty and may hold a NUL.
- **Nothing is not empty.** `none` is only a value of `T?`. A field that is missing, or
  is nothing, where the type is not `T?` is an error; `""`, `0` and `[]` are never made
  up. `T??` does not exist, and a type that needs it does not compile.
- **Fields are matched by name**, and an extra one is ignored. A list keeps its order. A
  set drops repeats. A map keeps the order it is sent in, and a `HashMap` or `HashSet` is
  sent sorted so that two runs draw the same screen; its keys are `Str`, `Int` or an enum
  with no fields.
- **An enum's case** is the variant in camelCase, `InTransit` as `inTransit`, since that
  is how Byld writes one. `#[host(rename = "…")]` replaces it. A case with fields is a
  record with `case`, which is what it is in the interpreter now.
- **A `Color`** crosses as the `Int` it can still be used as. An `Angle` and a tuple do
  not cross: a record says what each number is.
- **`Bytes`** is not in the table. Byld has no value for it (`host_to_value` gives
  nothing), so a method that takes or gives bytes is for native views, and calling one
  from a view with a descriptor is an error that says so.
- **`Any`** fits every method written today with `HostValue`. A view reads into it with
  `as Type`, as it does with a JSON answer, and a wrong shape runs `err` with `kind`
  `shape`, which exists.

The check is one function over a value and a `TypeRef`, in the dispatcher and not in the
macro, so that Rust, Python and the native host cannot disagree. For arguments it runs on
the logic thread before the controller is called. For answers, Rust's types are already
the proof and only the integer range and NaN are looked at; an answer from another
process is checked whole.

### §6 Limits

Three limits, the same in both adapters, so that moving a controller to another process
does not make a call that worked fail:

- **32 levels** of nesting, the depth `interp/shape.rs` already stops at.
- **16 MiB** per message: all the arguments of a call, one answer or one item. A number
  or a truth counts 8 bytes, a text its bytes plus 8, a list, record, map or case 8 plus
  what is in it. It is a count over the value and not the length of its JSON, so it does
  not depend on how it is sent.
- **1,024 calls** of one controller running for one app. The next is refused.

A message over a limit is `too_large` and is not sent; one call too many is `busy`. A
stream with an item that is too large ends with that error. Something larger than 16 MiB
is a file, and what crosses is its path.

### §7 Errors

What an `err` arm receives is always a record with `kind` and `message`:

- **The controller's own.** `#[derive(HostError)]` on an enum gives each variant a kind,
  its name in snake_case, and a message. To the checker, `e` has `kind: Str`,
  `message: Str` and every field any of the kinds declares, as `T?`, which is why the view
  above writes `e.left ?? 0`. Two kinds with one field name and two types do not compile,
  and `kind` and `message` cannot be fields.
- **A `String`** (`Result<T, String>`, common today) becomes `{ kind: "failed", message }`.
- **The boundary's.** These kinds are reserved, and any call may get one:

| `kind` | When | Today |
|---|---|---|
| `unregistered` | No controller is behind the handle | exists |
| `not_a_stream`, `not_a_future` | The arms do not match the method, on an untyped controller | exist |
| `shape` | `as Type` did not fit; has `path` | exists |
| `unknown_method` | An untyped controller has no such method | a text |
| `bad_argument` | An argument does not fit its type; has `path` | converted anyway |
| `bad_reply` | An answer does not fit its type; has `path` | converted anyway |
| `too_large`, `busy` | §6 | no limit |
| `panicked` | The method panicked, or raised in Python | no answer at all |
| `timed_out` | Its `deadline` passed | no deadlines |
| `disconnected` | Its process is gone | no processes |
| `incompatible` | A `lazy` process started and does not fit (§14) | no processes |

A call that fails with no `err` arm is told as `ControllerCallFailed`, where it is
written. Today that needs another arm to be there; from now on a call with no arms at all
has a place to fail too.

### §8 The checker and the tools

With a file for the controller:

- **The method** exists, or it is `UnknownControllerMethod` with the nearest name. That
  diagnostic exists and is raised today only for arms on something that is no
  controller.
- **The arguments** have the right number (`ArityMismatch`; a last `T?` may be left out)
  and types (`ArgumentTypeMismatch`), and a written number is in range. A record argument
  is checked field by field.
- **The arms** match the method (`NotAStream`, `StreamNeedsEach`), and what they receive
  has a type: `rows` is a list of a record with those fields. It has a shape, not a name,
  and it fits the view's own `type Item` when every field of `Item` is there with its
  type. So a descriptor puts no name in the program's scope, and RFC-0028's
  `ControllerArmTypeMismatch`, which was never written, is not needed: a wrong use is the
  `TypeMismatch` or `UnknownField` it would be anywhere.
- **`as Type`** on a typed answer that cannot fit is an error where it is written.
- **An error kind** compared with a text that is no kind of that method,
  `e.kind == "shrt"`, is a new warning, `UnknownErrorKind`.
- **A preview's `answer`** is checked the same way: the method, the patterns and the
  value it answers.

With no file, everything stays as it is, and `UncheckableInject` gains the help "run
`byard controllers`".

The language server watches `controllers/` and offers controllers after `inject`,
methods with their signature and doc after `stock.`, and the parameter being written. It
uses the checker's own tables, so the two cannot disagree. Glowjar gets this through
`byld-lsp`, as it gets the rest.

The inspect protocol's `call` events (RFC-0077 §5) gain two phases, `cancelled` and
`late`, in a minor version. Its §5 already notes that a cancelled call is not recorded.

### §9 A call, from start to end

**Identity.** Each call has an id, a `u64` that counts up and is never used twice while
the app runs, not after a reload and not after a process restarts. An id is all it takes
to know whether an answer is still wanted.

**Owner.** A call belongs to the scope whose action made it: the view instance, the `when`
or route, or the row (RFC-0070 §2). One made in `on unmount` belongs to the scope that
stays (RFC-0070 Q3).

**Start.** An action's arguments are read when it runs. The calls of a tick start in the
order the views made them, after the action, on the logic thread, streams included.

**What that order promises.** For `complete` methods, everything: they run one at a time
in that order (§10). For the rest, that what a method does before it first waits is done
before the next call to the same controller begins, as the erratum on calls that fail and
start order to RFC-0028 says. From there on they overlap. A method that blocks its thread
holds the next one for 50 ms at most, and two controllers never wait for each other. A
`complete` call that is waiting for its turn takes its place among the others when the one
before it ends, so calls made after it may start first. In a controller written by hand,
`invoke` is still called on the logic thread as each call is made, and what runs one at a
time is the futures it returns. A
process begins calls in the order the lines arrive (§14), which promises no more than that.

**The end.** A call that is still wanted ends exactly once, in `ok` or `err`. A stream
gives zero or more `each` and then exactly one `done` or `err`. Items of one stream
arrive in the order they were sent. Between two calls, or two streams, the order is that
of arrival.

**Applying.** Answers are applied at tick step 0 (RFC-0028 §6). All that are waiting are
one batch: their arms run in arrival order, each seeing what the ones before it wrote,
and the graph is pulled once after the last. A scope that a write will remove is removed
by that pull, so an answer later in the same batch still runs its arm. One answer is
applied whole, so a controller that has to change three things together sends one record.

**Cancelling.** A call is cancelled when its owner unmounts, when `latest` at the call
starts it again, on a reload in development, and when the app quits (§12). In process the
future is dropped at its next `await`; another process is sent `cancel`. Cancelling is a
request to stop working. It does not undo what was done, and no arm runs after it.

**A late answer** is one whose id nobody waits for. It is dropped with no diagnostic,
since it is the normal end of a call whose view has closed. The one exception stays: after
a reload in development, `DiscardedControllerReply` says why nothing happened. RFC-0028's
"discarded with a diagnostic" describes only that case.

**A call with no arms** is not cancelled when its scope goes, unless it was made with
`latest`. RFC-0070 §2 says every call is; the code detaches it. This RFC keeps the code's
behaviour (Q10). Its id is kept until it ends, so
that a failure is told (§7).

### §10 What a method promises: `mode`

One word per method, so two that contradict cannot be written:

| `mode` | On | When its scope unmounts | When the app quits | Order |
|---|---|---|---|---|
| `read` (new) | a call | cancelled | dropped at once | none |
| none | a call | cancelled | waited for, up to 2 s | none |
| `complete` | a call | runs to its end, the answer is dropped | waited for, up to 2 s | one at a time |
| none | a stream | cancelled | dropped | every item |
| `latest` | a stream | cancelled | dropped | the newest item of each tick |
| `state` (new) | a stream | cancelled | dropped | as `latest`, and see below |

**`read`** says the method changes nothing. It is `Controller::abandoned_on_exit`, which
exists and which the macro has no way to set, so every quit waits for a macro
controller's reads today.

**`complete`** says the method is a write that has to finish:

- Unmounting, a reload and `latest` drop its answer and leave it running, or waiting for
  its turn.
- The `complete` methods of one controller run one at a time, in the order the views
  called them. The dispatcher keeps the queue, since the pool would lose the order. A
  method that may not be cut and may overlap with itself is a file written by two hands.
  This part is new.
- It is not a promise that the write happened. The app may be killed, the process may
  die, and after the two seconds a quit goes on without it. A view that has to know
  reads `ok`.
- It cannot be put on a stream. The macro accepts that today and the result is a stream
  that nothing can stop.

**`state`** is a `latest` stream that sends its current value first, every time it is
opened. That one promise is what lets it be opened again after a process restarts (§12)
with nothing lost: whatever changed meanwhile is in the first value.

### §11 A stream that is faster than the view

- A plain stream has 64 places. The producer waits when 64 items are sent and not
  applied, and nothing is dropped. This is `STREAM_QUEUE`, unchanged.
- A `latest` or `state` stream keeps one item, the newest. The producer never waits.
- Another process is told how many it may send. `start` carries `credit` (64, or 1), each
  item uses one, and the app gives them back as it applies them. A `latest` stream with
  no credit left keeps its newest value on its own side, so what the view would skip is
  never sent.
- There is no mode that drops items and says nothing. A stream that must not wait and
  must not lose is a log: the controller writes it down and sends where it is.

### §12 When something goes wrong

**A panic.** The dispatcher catches it, in the call into the controller and in every poll
of its future or stream, and the call ends with `panicked` and the panic's message. The
controller stays. A lock the panic poisoned is the controller's to handle, as in any Rust
program. An app built with `panic = "abort"` ends, and nothing here can change that.

**A deadline.** None by default, because some work is long. A method may declare one,
`#[byard(deadline = "30s")]`, and the boundary keeps it in both adapters: the call ends
with `timed_out` and is cancelled, or left running if it is `complete`. The time counts
from when it starts to run and not from when it joined a queue.

**A process that dies,** by itself or because its output cannot be read:

1. Every call and plain stream waiting on it ends with `disconnected`.
2. A call made while it is down gets `disconnected` at once. Calls are not kept for later.
3. It is started again after 250 ms, then 1 s, then 4 s. After a fourth end within a
   minute it stays down until the app restarts or, in development, one of its files
   changes.
4. When it is back it is compared again (§4) and every open `state` stream is started
   again under its own id. The view sees the current value arrive as one more item.
5. **No call is ever sent twice,** not even a `read`. The app cannot know whether the
   write happened before the end, and the view that asked can: it has the `err` arm.

**A process that is slow** is not dead. The frame never waits for it, and a method that
should not take long has a deadline. There is no ping: a Python process inside a long
native call cannot answer one, and killing it for that would be wrong.

**Quitting.** No view makes a new call. Calls that are not `read` get two seconds between
them, as today, and a `complete` call that was waiting for its turn may take it in that
time. A `read` is dropped at its next `await`, one with no arms included. Then a process is sent `bye` and its input is closed, and one that is still
there a second later is killed.

**A reload in development** drops every continuation, as now. `complete` calls run on. A
`.byd` that changes does not restart a process; a process whose files change is restarted
alone and the views keep their `var`s (RFC-0015 X5). The new program is compared again
(§4), and one that does not fit is not loaded, as one that does not compile is not.

### §13 The strict native view

The generated module uses only `std` and stays that way. It cannot call a controller, so
it asks its host to, with types of its own made from the descriptor. For the view of the
guide it has, besides what it has today:

```rust
/// What this view needs of each controller, for the host to compare (§4).
pub const CONTRACTS: &[Contract] = &[Contract { name: "Stock", digest: "…", text: "…" }];

pub enum Order {
    Start { id: u64, call: Call },
    Cancel { id: u64 },
}

pub enum Call {
    StockList { query: String },
    StockLowStock,
    StockTake { sku: String, count: i64 },
}

pub enum Answer {
    StockList(Result<Vec<StockItem>, StockError>),
    StockLowStock(Step<i64>),
    StockTake(Result<i64, StockError>),
    /// The boundary's own failure, for any call: `disconnected`, `panicked`…
    Failed(Failure),
}

pub enum Step<T> { Item(T), Done }

impl View {
    /// The calls to start and to cancel since the last time, in order.
    pub fn take_orders(&mut self) -> Vec<Order>;

    /// Applies answers in order, then mounts and unmounts once. `None` when the
    /// view was waiting for none of them.
    pub fn answer(&mut self, answers: Vec<(u64, Answer)>) -> Option<Update>;
}
```

Written by hand for the guide's view, this interface compiles with `rustc` alone and does
what the next paragraphs say.

**What the host does.** After anything that can run an action (making the view, `tap`,
`input`, `advance`, `answer`) it takes the orders and carries them out in order. When
answers come it hands them over in one `answer` per frame. That is all: ids, owners,
captured values and what is late are the module's.

**The result is an exact `Update`,** the one `tap` returns:

- `changed` is true when a slot an arm wrote holds another value than before, compared as
  the module compares now (floats by bits, lists and records by content). An answer equal
  to what is on screen is `changed: false`, and the host draws nothing.
- `overflow` is the source range of the first arithmetic that saturated in an arm.
- `unhandled`, a new field, is the source range of the first call that failed with no
  `err` arm. The host has the error, since it brought it, and tells the two together.
- A late answer changes nothing. If all of them were late the result is `None`.
- The whole batch is applied before the scopes settle, so `on mount` and `on unmount` run
  once for the batch, as in the interpreter (§9).

**Inside,** each call written in the view is one variant of a private enum holding what
its arms captured when it was made. A waiting call is that, its id and the token of its
scope, the tokens the backend already gives to rows and branches and never reuses. When
a scope is retired its calls leave the list, with a `Cancel` for each that is not
`complete`; a call with no arms has no scope and stays until it ends. Ids only grow, so
finding one is a binary search. A view with no calls has none of this code, and `take_orders` on a view that has
nothing to ask allocates nothing.

**Types.** A record of a descriptor is a struct with owned fields; the arm copies the
fields that the view's own `type` has. What `Kind` in `aot/types.rs` does not hold yet
(maps, sets, a list of lists, recursive records) is refused at the call, naming the
method and the type. `Any` is accepted in one place, directly under `as Type`: the module
then has a small `Data` enum and a decoder for that type, and a wrong shape runs `err`
with `shape`. That is what `res.json as Forecast` needs. Anywhere else `Any` is refused.

**With a window.** `--emit-window` also writes the few lines that turn a `Call` into a
method name and `HostValue`s and back, for `byard_platform::aot`. The `View` trait there
gets three methods with defaults (`contracts`, `take_orders`, `answer`), so a module
generated before still builds, and `run` takes a `ControllerRegistry`. The dispatcher is
the one the interpreter uses. A host that wants no `HostValue` at all matches on `Call`
and calls its Rust directly; the types already agree.

`byard build --aot` makes a program with no Rust of the app's in it, so it takes the
engine's capabilities and `[controllers]` processes. For a view that injects a Rust
controller it says so and points to the build script route of `examples/aot_counter`.

A controller with no file is an error of the native backend: ``error[aot]: `Stock` has no
descriptor: run `byard controllers` ``. `SCHEMA` goes up by one.

This replaces RFC-0028 §8, which had the generated code call the controller directly from
inside the view.

### §14 A controller in another process

**Starting it.** `[controllers.Name]` in `byard.toml`:

| Key | |
|---|---|
| `run` | The program and its arguments. Started in the project's directory, with no shell. |
| `start` | `"first"`, the default: the window opens after it has said hello. `"lazy"`: at the first call. |
| `watch` | In development, the paths whose change starts it again. The directory of its program when it is in the project, if not written. |

A name both here and in `provide` is an error. A process belongs to one app and dies with
it. `byard dev` starts it too, so a project with no Rust can have a controller. A preview
never does: its `answer`s take the controller's place (RFC-0077 Q5).

**The channel** is the process's standard input and output, UTF-8 JSON, one object per
line, as the inspect protocol frames it. Its standard error is copied to the app's log.
An SDK keeps the real standard output for itself and points `print` at standard error
before the user's code loads. A line has at most 64 MiB; one that is longer, or is not
JSON, ends the connection, because nothing after it can be trusted.

**Hello.** The app speaks first:

```json
{"t":"hello","protocol":[1,0],"byard":"0.3.0","controller":"Stock","digest":"57035e038ad0401a0096f2aa67b55497"}
```

and the process answers with its whole descriptor:

```json
{"t":"hello","protocol":[1,0],"sdk":"byard-python 0.1.0","descriptor":{"format":[1,0],"name":"Stock","version":1,"methods":{}}}
```

(the methods are left out here). Versions are agreed as in RFC-0077 §1: majors match or
it ends, and both use the lower minor. The app does the comparison of §4, so there is one
implementation of it and an old SDK cannot get it wrong. With `"first"` the process
is started before the engine and the graphics device, so its start overlaps theirs, and
the window waits up to 5 seconds for this; a process that does not come, or does not
fit, is an error of `App::run` with the end of its standard error. With `"lazy"` the views are compared with
the file before the window opens, and the process at its first call, which gets
`incompatible` if it does not fit.

**Messages:**

| From | `t` | Fields |
|---|---|---|
| app | `start` | `id`, `method`, `args`; `credit` for a stream |
| app | `credit` | `id`, `n` |
| app | `cancel` | `id` |
| app | `bye` | |
| process | `ok` | `id`, `value` |
| process | `item` | `id`, `value` |
| process | `done` | `id` |
| process | `err` | `id`, `error` (with `kind` and `message`) |
| both | `unknown` | `of`: a message this side does not know |

```json
{"t":"start","id":41,"method":"take","args":["A-1",1]}
{"t":"ok","id":41,"value":11}
{"t":"start","id":42,"method":"lowStock","args":[],"credit":1}
{"t":"item","id":42,"value":3}
{"t":"credit","id":42,"n":1}
```

**What an SDK has to do beyond an in-process controller:**

1. Describe itself with nothing started: `hello` comes before the controller opens a file
   or a connection.
2. Begin calls in the order the lines arrive, and run `complete` ones one at a time.
3. Keep to its credit, and keep only the newest value of a `latest` or `state` stream.
4. Stop on `cancel` when it can. It sends no reply to it, and a reply that was already on
   its way is late and harmless.
5. Turn an exception into `err`: a declared one with its kind, any other as `panicked`,
   with its text in `message` and its trace on standard error.
6. Check nothing twice. The app has checked the arguments, and it checks the answers.
7. End when its input closes.

**What the app does** is on the pool: a task that writes, a task that reads, and a
restart timer. The logic thread puts a message in a bounded queue and goes on, and a full
queue is `busy`. An app with no `[controllers]` table links this behind a feature it does
not turn on and pays nothing for it.

**In a bundle** a Python controller brings its interpreter and its packages: `byard bundle`
puts both beside the app, so it starts on a machine with no Python and never on a version
nobody tested. `python = "system"` in `[bundle]` leaves the interpreter out, for a
distribution that packages it. In development it is the project's virtual environment, or
the `python3` that is found. An app with no Python controller carries none of this.

**What a process isolates.** It keeps a crash, a leak or a held lock away
from the frame. It runs as the same user with the same permissions as the app. Running a
controller nobody trusts needs the system's own sandbox, and this RFC does not provide one.

**Speed.** JSON is where this starts, because it can be read in a log and every language
has it. The bench of §18 measures it. Shared memory (RFC-0015's rings) comes back if a
real app shows JSON to be the cost, and then for bulk numbers only.

### §15 What a controller needs

`needs` names, from a closed list, what the controller touches: `network`, `files`,
`processes`, `devices`. It is in the file, so a package that starts to use the network
shows it in a diff. Adding one changes the digest and still fits. It is a statement:
nothing in this RFC stops a controller that did not make it, in Rust or in Python.

### §16 Editions and existing apps

Nothing changes for a controller that has no file, in any edition. A Rust controller
written by hand has no descriptor and stays as it is.

With a file, what depends on the edition is what an accepted program would lose:

| | Up to edition 2026 | From edition 2027 |
|---|---|---|
| The errors of §8 | warnings with the same names | errors |
| An argument that does not fit at run time | converted, as today | `bad_argument`, and the method does not run |
| The limits of §6, in process | none, as today | `too_large` and `busy` |
| A `String` error in `err e` | the text | `{ kind: "failed", message }` |

The edition is that of the file the call is written in (`EditionMap`), so a package of an
older edition keeps its behaviour inside a newer app. `byard fix` rewrites `"{e}"` to
`"{e.message}"` in the `err` arms of methods whose descriptor says `String`; that is the
one rewrite that keeps a meaning. The native backend takes typed calls only from
edition 2027, so it has one behaviour to compile.

These are not tied to an edition, because no program can count on them: a panic answers,
a failure with no arms is told, `complete` calls of one controller queue, a stream starts in order, and quitting does not
wait for `read`. One change breaks Rust code: `complete` on a stream stops compiling.

For an app the steps are: run `byard controllers`, commit the files, read the warnings,
move to the edition with `byard fix`. `HostValue` results stay valid as `Any`, and
giving them types can be done one method at a time.

The guide's chapter on controllers and its table of errors change with it.

### §17 What this changes in the accepted text

**RFC-0015.** Kept: a controller in another language is injected as any other; the frame
never waits for it; a failure is told, never swallowed (X4); it reloads alone and views
keep their `var`s (X5); one description shared by both sides. Replaced: in-process
runtimes by default (X1), `GuestValue` and the shared rings (X2), "latest wins" towards
the guest (X3, since a call is not state), and capabilities as something enforced (X6,
now §15). Its example, `weather.temp` read in a view as if it were a variable, is left for
later (Q9). Its two unresolved questions are answered by §15 and §4.

**RFC-0028.** §2: the macro also writes the descriptor. §5: a late reply is told only
after a reload. §8: replaced by §13. §9: `UnknownControllerMethod` as it was meant,
`ControllerArmTypeMismatch` dropped, and an unknown method's error is a record. The
erratum's §2 keeps its names; "the checker cannot see Rust" stops being true for a
controller with a file.

**RFC-0070.** §1: `NotAStream` and `StreamNeedsEach` for every described controller.
§2: a call with no arms is not cancelled; `complete` as in §10, and never on a stream.
Its status line still says Draft, and it is built.

### §18 How each rule is tested

| Rule | Test |
|---|---|
| The descriptor says what the Rust says | Macro snapshots beside the ones in `crates/byard-macro/tests/snapshots`: every type of §5, an alias, a renamed method, a hand-written conversion giving `Any`, a recursive record. |
| One interface, one digest | The Rust `Stock` and the Python `Stock` of this RFC produce the same digest. Reordering methods and fields does not change it; reordering parameters does. |
| §3: nothing runs | The language server and `byard check` on a project whose `main` and Python file write a marker: no marker. `BYARD_DESCRIBE` writes the files with no window and no method called, and a release build ignores it. |
| §4, each row | A table test per row, in both directions. An app test that a mismatch is returned before any controller call and with every difference in it. |
| §5 and §6 | A table of value, type and outcome run against the in-process dispatcher, a Python echo process and a native module, asserting equal results: 300 to `u8`, -1 to `u32`, 2^53 + 1, `u64::MAX`, `3.0` to `Int`, NaN with a payload, `-0.0`, a missing field, `none` in a field, 33 levels, 16 MiB and one byte more. A fuzz target over the JSON reader in `fuzz/`. |
| §7 | Each reserved kind reaches the `err` arm with `kind` and `message`. A call with no arms that fails is told at its span. A derive test that a clash of fields does not compile. |
| §8 | A conformance file in `crates/byard-cli/tests/conformance/` with a `controllers/` directory: a case per diagnostic, and the guide's view clean. An entry in the error index for each new name. |
| §9 order | A synchronous method that records its argument, called 20 times from one action, 200 rounds: always in order, `complete` or not, and so are streams. A blocked method of one controller does not hold up another. |
| §9 batches, late, cancel | The cases of `crates/byard-compiler/tests/it/streams.rs` and `controller_boundary.rs` as they are, plus: a scope removed by the first answer of a batch still runs the second; an answer after `cancel` runs nothing. |
| §10 | Each cell of the table: unmount, `latest`, reload and quit against each mode. Two `complete` calls never overlap. |
| §11 | `a_fast_stream_is_held_at_the_queue_bound_and_resumes_after_a_drain`, run also against the Python process, where the number of `item` lines sent is counted. |
| §12 | A method that panics before and after its first `await`, and a stream that panics at its third item: one `err` each, and the next call works. A process killed while a write waits: `disconnected` once, no second `start` for that id, `state` opened again. |
| §13 same behaviour | Every controller fixture runs in the interpreter and in the native module with the same scripted answers, taken from a preview's `answer` clauses, and the texts, the `changed` flags and the orders are compared after each step. |
| §13 std only | The generated module is compiled with `rustc` and no dependencies, as the existing native tests do. |
| §14 | A process that says nothing, another major, a wrong digest, half a line, a line over the limit, an id nobody gave, a field and a message it does not know. The last released Python SDK against the current app, and the current SDK against the last released app, in CI. |
| Cost | `crates/byard-core/benches/bridge.rs` gains a typed call and a call to a process, 1 row and 10,000 rows. The numbers set the budgets when this is accepted. Idle wakes with an open `state` stream stay 0. |

### §19 Order of work

Each step is useful alone and is its own change:

1. The descriptor, the macro, `byard controllers` and the comparison at start.
2. The checker, the language server and previews; descriptors for the capabilities.
3. `read`, `complete` one at a time, and deadlines. `deadline` is refused by the macro until
   something keeps it, so nobody writes one that does nothing. The rest of this step is built: panics answered,
   failures with no arms told, calls and streams started in order, `complete` never on a
   stream.
4. The rules of edition 2027: strict values and one error shape.
5. The native backend.
6. The process adapter and the Python SDK.

Step 3 does not need the others. A method that never answers is a bug now.

## Drawbacks

- A generated file that has to be kept up to date. `--check` and the comparison at start
  find a stale one, and a stale one still costs somebody a minute.
- `byard controllers` runs the app's `main` up to `App::run`. An app that opens a
  database before that will open it.
- `complete` methods queue. A controller with one slow write holds its next one.
- The same rules in two adapters and a native module is more to test than one lenient
  conversion. The shared table of §18 exists because of that.
- JSON costs more than a pointer. A controller that answers 100,000 rows to a view should
  stay in Rust, or not answer 100,000 rows.
- `needs` can be wrong, and someone will read it as a guarantee.

## Rationale and alternatives

- **Do nothing and let the native backend read `HostValue`.** It would compile today's
  lenience into a backend whose point is to be strict, and Python would then have to copy
  it, `as u32` included.
- **Declare the interface in Byld,** with an `extern controller Stock { … }`. It reads
  well and needs no generated file. It is new syntax, it has to be kept equal to the Rust
  by hand or by the same comparison, and the author of a controller works in Rust or
  Python, where the types already are.
- **Declare it by hand in `byard.toml`,** as native views do. It works for a view with
  four props. A controller has records inside lists inside results, and TOML is a poor
  place for them.
- **An existing schema language** (Protocol Buffers, JSON Schema, WIT). Each brings a
  compiler or a type system that is not Byld's: no `Int` with saturation next door, other
  rules for what is optional, other names. The descriptor says only what Byld can say.
- **One package of all controllers in one file.** One file per controller makes smaller
  diffs and lets a package carry only its own.

## Prior art

- Tauri's typed bindings (`tauri-specta`) and UniFFI: the interface is taken from the
  Rust and written out for the other side. Here it is also compared at run time.
- The Language Server Protocol: a child process, its standard streams, JSON and a
  handshake with capabilities. Its rule that a cancelled request is still answered is not
  followed: the app keeps no memory of a cancelled id.
- Reactive Streams and HTTP/2: credit given by the reader.
- Erlang's supervisors: a few restarts in a time, then stay down.
- GraphQL and Protocol Buffers for the direction of a compatible change: parameters may
  widen, results may grow.
- RFC-0070's commands on a native view, for refusing to start on a mismatch.

## Resolved questions

### Q1, where the checker reads the interface from

**Options.** (a) From a file the project keeps, written by a command. (b) From the Rust
source, parsed by `byard check`. (c) By running the app when the editor needs it. (d)
From a section of the compiled binary.

**Resolution: (a).** (b) sees tokens and not types: an alias, a `use … as`, a type from
another crate or a macro defeats it, and it says nothing about Python. (c) runs a
half-written program on every pause in typing. (d) needs the text built in constants and
an attribute the project's lints refuse, and an editor would still wait for a build. A
file is also what a reviewer reads and what a package can carry.

### Q2, how two interfaces are compared

**Options.** (a) A version number the author raises. (b) Equal digests. (c) Structure,
with the digest as a short cut and a number for changes of meaning.

**Resolution: (c).** A number alone (a) is wrong the first time someone forgets it.
Equality (b) refuses a controller that only gained a method, and would tie every package
to one exact build. The structure is there on both sides, so the app can look at it.

### Q3, what happens to a value that does not fit

**Options.** (a) It is converted, as today. (b) It is an error and the method does not
run. (c) It is converted and a warning is told.

**Resolution: (b), from edition 2027.** The arguments are user data, which was the
reason for (a) and is the reason against it: a controller asked to take 4,294,967,295
parts has no way to know that the view said -1. The error goes where errors go, the `err`
arm. (c) tells the developer and still sends the wrong number.

### Q4, one shape of error

**Options.** (a) Whatever the method returned. (b) Always a record with `kind` and
`message`. (c) A typed enum the view has to match.

**Resolution: (b).** The boundary adds failures no method declared (its process died), so
an arm can never list them all, which rules out (c). With (a) an arm that shows
`e.message` works or not depending on a type the view cannot see. (b) is what the
capabilities and native views do now.

### Q5, what `complete` means

**Options.** (a) Only that unmounting does not cancel it. (b) (a), and those of one
controller run one at a time. (c) (a), and a second word for the order.

**Resolution: (b).** RFC-0070 gave it "for writes that must not be cut short". The writes
that must not be cut are the ones whose order matters: a note saved twice has to end with
the second text, and today that is up to the pool. With (c) every such method needs both
words and the bug is forgetting one. The cost is that slow writes queue behind each
other; a controller for which that is wrong can answer early and work in a task of its
own.

### Q6, how a native view gets its answers

**Options.** (a) The view takes a trait object it calls. (b) It gives out typed orders and
is given typed answers. (c) As (b), with one general value type in place of an enum per
method.

**Resolution: (b).** With (a) the module needs futures, an executor and a way to wake up,
and could no longer be tested by calling it. (c) is less generated code, and moves every
type error from the build of the host to the run of the app. With (b) a host that answers
`take` with a list does not compile. The interpreter already works this way inside: a
queue of calls and a table of who waits.

### Q7, in the process or outside it

**Options.** (a) CPython or QuickJS inside the app (RFC-0015 X1). (b) A child process on
its standard streams. (c) A child process on a socket. (d) Shared memory from the start.

**Resolution: (b).** (a) puts a second runtime, its memory and its crashes in an app that
promises to be small, and needs a build of Python per platform. (c) has a name somebody
else can connect to, and permissions to get right on three systems; the inspect protocol
needs that because tools attach to an app that is already running, and this does not.
(d) optimises something not yet measured. Every language can read lines.

### Q8, what is done again after a restart

**Options.** (a) Everything that was waiting. (b) What is marked `read`. (c) Only `state`
streams. (d) Nothing.

**Resolution: (c).** (a) takes money from a card twice. (b) is safe and hides the
restart from the view that has to decide whether the answer still matters. A `state`
stream is different: opening it is how a view asks what is true now, and it says so by
its mode.

### Q9, how a view reads a controller's state

**Options.** (a) A `state` stream, read with `each` into a `var`. (b) `stock.lowStock`
read in an expression, with the subscription implied.

**Resolution: (a) in this RFC.** It works with today's Byld, it is clear who owns the
subscription, and before the first value the view shows what its `var` says. (b) reads
better, and needs an answer to what the expression is before there is a value and to how
many subscriptions ten rows make. The descriptor already marks `state`, so (b) can be
added without changing any file. It gets an RFC of its own, which has to answer those two.

### Q10, whether a call with no arms stops when its scope goes

**Options.** (a) It is cancelled like the rest, and `complete` is the only way to
survive. (b) It runs to its end.

**Resolution: (b).** `room.save(x)` works today, and (a) would lose writes in apps that
never asked for that. The cost is that adding an `err` arm makes the call cancellable. A
write that matters says `complete`, and then neither the arms nor the scope count.

### Q11, which edition

**Resolution: 2027,** before it is frozen, so that strict calls and strict integers
arrive together and an app moves once.

### Q12, whether `complete` methods queue in every app

**Resolution: yes, with no edition.** Their order was never promised, so no program can
count on two of them overlapping, and two writes landing in the wrong order lose data.

### Q13, whether the window waits for a process

**Options.** (a) It waits, up to 5 seconds. (b) It opens at once.

**Resolution: (a) by default,** and `"lazy"` for (b). An interface that opens and then says
it cannot work is what the comparison is for. The process starts first and in parallel with
the engine, so what is left to wait is the time it takes beyond that. No frame ever waits.

### Q14, the numbers of §6 and §12

**Resolution: as written, as defaults:** 16 MiB, 1,024 calls, three restarts. None is
measured yet. The bench of §18 and the first Python app measure them, and an erratum fixes
what turns out wrong.

### Q15, what becomes of RFC-0015

**Resolution: superseded.** Its runtimes inside the app cost memory in every app that
links them, and a fault in one takes the frame with it. Nothing in it was built.

### Q16, who ships Python

**Options.** (a) The system. (b) The bundle.

**Resolution: (b),** with `python = "system"` for (a). An app that works only where the
right Python is already installed is not finished. It costs disk, and only in the bundles
that use it.

## Open questions

None.

## Future possibilities

- SDKs for other languages. Nothing in §14 is about Python.
- Controllers in a shared library, behind a C interface.
- Bulk numbers in shared memory, with the descriptor saying which results may use it.
- The status of a process as something a view can read, to show "reconnecting".
- `needs` turned into the permissions of a sandboxed bundle.
- Native views' commands described by the same file in place of a table in `byard.toml`.
