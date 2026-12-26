# RFC-0081: The production backend of Byld

- **Status:** Accepted
- **Author(s):** Briany4717
- **Created:** 2026-12-22
- **Last updated:** 2026-12-22
- **Amends:** RFC-0001 (sections 4 and 7), RFC-0002, RFC-0004, RFC-0006, RFC-0009 (what
  each says of the native build, in §1).
- **Depends on:** RFC-0080 (§13, controllers in a native view).

> **Placement:** `docs/rfcs/0081-production-backend.md`

---

## Summary

Compile one checked Byld application to a Rust view or refuse the build at
the construct we cannot reproduce. The view owns the program's state and
describes the tree to a host. The host owns the window and turns that tree
into the same frame, input targets and accessible document as the interpreter.
Keep the interpreter as the definition of what the program does and out of
the native distribution. This RFC specifies how to tell when a feature can
ship on that path.

## Motivation

Consider a button in a keyed row. I can get every label right and still
dispatch a click to the row that moved into its place. I can even get the
click right and deliver an answer to a new row with the old key. A screenshot
would miss both mistakes. Conversely, a test that prints the right labels
can pass with the last line clipped.

We have a compiler for part of the language, a window host and two ways
to ship the result. The early RFCs predict a different division of work.
In particular, deciding where a label wraps in each backend separately
means having to prove that both decisions agree for every font and width.
Putting that decision in one place reduces both the work to do and the
number of ways an app can change when its author ships it.

## Guide-level explanation

Use `byard dev` to edit and reload and `byard check` to check the program.
A clean check says nothing about native coverage. Try the shipping build
early, including in continuous integration. For example, from the checkout,

```sh
byard build --aot --source-map counter.map -o counter examples/aot_counter
byard bundle --aot examples/aot_counter
```

The second command builds again. Neither needs a preceding atlas build.
Keep the map with the symbols of the **first** build. Ship the executable
or the bundle. The checkout is needed to build today and can be absent at
launch. For a Rust app, see `examples/aot_counter/build.rs`. For a different
host, `byard build --emit-rust` gives the view alone. `--emit-window` adds a
matching platform adapter and entry point. Both write to standard output.

Today a navigation stack must explicitly choose `transition: none`. Leaving
it out asks for a slide. Until the host can do that slide the build fails,
even if the app never leaves its first screen in the author's tests. Keep
the slide and use the interpreted app, or deliberately change the program.
There is no switch to ignore the difference. The
[CLI reference](../guide/src/cli-reference.md) lists today's subset.

## Reference-level explanation

### 1. What changes in the accepted text

The following readings replace the indicated production claims on
acceptance. The phase numbers record the plans at the time.

- [RFC-0001 §7.3](0001-core-architecture.md) says “AOT: `byld` compiles to native Rust that generates GPU primitives directly”.
  Keep the Rust target. In `byard-compiler/src/aot/rust.rs`, `visit` sends
  nodes. The window implementation of `draw` feeds a `Column`.
  In `byard-platform/src/aot.rs`, `Scene::build` and `Painter` produce
  layout and a `RenderFrame`. The renderer remains in the engine.
- RFC-0001 §§4.1–4.2 say “The engine never computes box geometry itself.”
  and “retrieves the handler in amortised `O(1)`”. In the native window
  `aot/scene.rs` computes natural sizes and places boxes. `Runtime::hit`
  searches enabled items linearly. Require matching rectangles and
  routing, leaving the choice of index to measurement. Its guide also
  promises “a zero-cost, compile-time-generated boundary.” Replace that
  claim with §7. Captures, queues and conversion have to be accounted for.
- [RFC-0002](0002-byld-language-and-compiler-pipeline.md), Summary,
  says “Production transpilation (`byld` → native Rust, Phase 4) remains **out of scope**”. This RFC takes up
  that work. Its Future possibilities predict “the discovered subscription graph becomes static wiring”
  and “direct `BoxInstance`/`TextLine` construction, zero runtime reactivity cost”.
  Keep D9's typed boundaries and the semantics of reads, including
  `untrack`. The compiler works from a resolved program, never from a trace
  of one execution. It emits typed slots, expressions and actions.
  `sync_rows`, lifecycle settlement and visits do work at run time.
  A dependency seen only on one branch cannot justify freezing that branch.
- [RFC-0004 §§4–7](0004-reactive-interpreter.md) says “**the tick is the consistency
  boundary**” and predicts “neither over-marking nor over-rendering.”
  Keep the former. The native runtime can sleep, but on a dirty draw
  `evaluate_tick_inner` calls `frame.request_full_redraw();` and rebuilds
  the scene. Versioned memos and retained layout are optimizations subject
  to §6. The same RFC's “async controller results (RFC-0001 §5.1, step 3)”
  gives way to [RFC-0028 §6](0028-controller-boundary-and-async-bridge.md),
  “I/O results are applied at **tick step 0**”, as in `byard-core/src/relay.rs`.
- [RFC-0006](0006-cli-and-dev-runner.md), `byard build`, says
  “byard build is not yet available (Phase 3+).” and “Exits 0, so scripts do not fail”.
  Replace the stub with the modes in §2. Errors fail the command.
  Its §3.2 reload gate and dispatch before `interp.tick()` describe development.
- [RFC-0009 §4](0009-vector-and-icon-subsystem.md) says “inlined into the Phase-4 transpile target”
  and “Boot uploads exactly one texture”. Today `commands/build.rs` returns
  from the native branch before collecting vector references. Plain
  `byard build` writes `.byard/generated/vector_atlas.bin` and
  `vector_atlas.rs`. Neither command connects those files to the native
  window. Keep the closed set and packing algorithm. §5 specifies the missing
  consumer and makes upload conditional on there being icons.

The [surface correction](0001-erratum-byld-surface.md) applies to both
paths, including `var`, `let`, `Str` and attribute blocks. The
[memory correction](0001-erratum-memory-and-dirty-model.md) rules out
assuming an arena on the frame path or allocation freedom from dirty flags.
The [vector correction](0001-erratum-vector-pipeline.md) puts VectorMSDF
and its validation in the renderer. The [controller correction](0001-erratum-controller-boundary.md)
records what metadata alone could do before RFC-0028. It grants no native
dispatch. The [shared function correction](0004-erratum-shared-functions.md)
preserves caller reads, argument order, defaults and captures even where
the interpreter shares a body. Native code may specialize or share under
those same conditions. No grammar or shader change follows.

### 2. Compilation and the distribution

`aot/mod.rs::compile` borrows the `ResolvedProgram`. Preserve front-end
diagnostics. Lower the entry and its instantiated dependencies, including
all possible arms, to a `CompiledView` with numeric names for generated
slots and sites. Finish the checks before emitting any requested output.
A dynamic choice needs an exact implementation for every possible value.
Only a proof under the source edition can eliminate an unreachable case.
A failure of native lowering gives
`file:line:col: error[aot]: reason` on stderr at the offending span, with
a supported alternative where one exists. Use a project error when there
is no source site. Exit unsuccessfully with no partial module, map,
executable or bundle. Test with both absent and pre-existing destinations.

That refusal guarantee concerns unsupported programs today. Extend it to
publication failures by staging files beside their destinations, validating
the whole set before replacement and rolling back prior replacements on
error. Today `write_native` can copy the executable before writing the map.
A pipe can fail after a write and the shell can truncate a redirected file
before launch. Consumers must stage stdout themselves and check success.

| Request | Result |
|---|---|
| Plain build | RFC-0009 atlas pair only |
| `--emit-rust` | Standalone Rust module using only `std` |
| `--emit-window` | Same model plus platform implementation and `main` |
| `build --aot` | Release executable, by default under `.byard/bin/` |
| `bundle --aot` | Same window compilation in the requested package layout, including platform metadata and icon where applicable |
| `bundle --bin` | Package the caller's executable under the existing rules, with no native guarantee |
| `bundle --aot --bin` | Package the caller's executable without the project, on the caller's word that its view is native |

Today `compile_window` makes a temporary Cargo package against the local
`byard-platform` with `a11y` enabled. `bundle.rs::compile_native` uses the
same builder. The native payload is generated behavior, constants, runtime
state initializers, host, core and their linked dependencies. System
libraries and drivers remain platform requirements. Include reachable
resources by indexed content and declared runtime helpers as §5 and §7
land. Embed immutable application assets for the standalone executable.
List any necessary external processes and their resources in the package
manifest and refuse standalone delivery if it cannot supply them.

Exclude the project tree, Byld sources, AST, interpreter, development
bytecode, compiler, watcher, inspection server, build cache, maps and debug
symbols from the release payload. Literals and diagnostic ranges can of
course survive compilation. Audit the release dependency graph, link map
and package inventory, then launch from an empty directory with the project
and checkout unavailable. Exercise a control and load each resource class.
Omitting the source directory alone proves only one of these properties.

### 3. The generated interface

Schema **8** today is a Rust source contract. Recompile it with its host.
It promises neither Rust binary layout nor persistent state across builds.

- A `View` owns one mount, its fixed and dynamic state, row and branch
  lifetimes, navigation entries and timers. Construct with `Default`,
  `with_clock` or `with_wall_clock`. The corresponding setters replace the
  clock. `state()` borrows only the fixed integer slots in mount order.
- `visit(&self, send)` walks in display order. Balance `Open` and `Close`.
  Leaves are `Spacer`, `Text`, `Button`, `TextField`, `Toggle`, `Checkbox`
  and `Slider`. Consume borrowed `Props`, text and formatting arguments
  inside the callback. `Str` is `Cow<'static, str>` for literal or owned
  text. A repeated text node can carry a loop site and a borrowed string
  or integer `Key`. An action or control id belongs to this mount. Preserve
  identity on keyed moves and reject stale ids even after reinsertion.
- `tap`, `input` (text replacement, submit, toggle, slide) and monotonic
  `advance` in milliseconds return `Option<Update>`. Distinguish ignored
  input from an accepted write of the same value. `changed` reports a
  change and `overflow` the first overflowing source byte range, even
  when saturation leaves the value alone. `next_wake` returns the earliest
  absolute timer deadline or `None`.
- Increment `SCHEMA` in `aot/rust.rs` for **every** public interface change,
  including additive variants, lifetimes, required behavior, adapter or
  map format. Change emitter, examples, host, guide and assertions together.
  Keep it for private optimizations and added coverage expressed entirely
  in the existing contract. Require a compile-time assertion against a
  supported version in new adapters. Reject unknown map versions before
  decoding. Support old sources only through explicit tested adapters,
  otherwise diagnose the mismatch and regenerate. Never guess from fields.

`EDITION` records the entry edition. Use the edition at each original
operation's span through `EditionMap`, including imported functions,
callbacks and folded expressions. Integer overflow wraps in 2026 and
saturates in 2027. Run both directions of a mixed-package test at the
integer limit. Changing the compiler, schema or Rust edition cannot opt
a file into new semantics. Refuse an unsupported edition at resolution.

### 4. One turn

Match the interpreted host, including the grouping of inputs. Fix the
monotonic time and wall clock for replay. Start by comparing the mounted
frame before any input.

1. At the relay boundary take the pending result batch before input.
   Account for due timers at clock installation. In `byard/src/app.rs`
   both `apply_io_results` and `evaluate_tick` set the clock, and
   `interp/eval.rs::set_now_ms` fires due timers. A timer due at that
   first sample can therefore run before a reply. Advance the same clock
   at the same boundaries without firing a deadline twice. Deliver the
   ordered answers as one unit (§7). Queue arrivals during the turn for
   the next drain.
2. Dispatch the input batch in order against the last published hit and
   focus targets, respecting capture, consumption and retirement. Reads
   see earlier writes. Run callbacks synchronously with their lexical
   bindings. Drain commands before calls as in `Interpreter::tick` and
   the result drain. Preserve the order in which actions issue work.
3. Reconcile structure before pulling display values. Retain live keyed
   state across moves, unmount departing effects with their old state,
   disarm timers and retire owners before mounting replacements. A
   covered route retains state while its effects stop. Follow lifecycle
   writes to settlement with the interpreter's bound and failure behavior.
   Publish only the settled tree. Sample motion at the agreed time.
   Sleep until input, a reply, invalidation or the next wake.

Today `Runtime::evaluate_tick` advances timers before input. Generated
actions can call `settle` after **each** changed action. Waiting to draw
until the end does not prove equivalence. Test two inputs that hide and
restore one branch in a single batch against the same inputs on separate
ticks. Where required, generate an internal batch entry that defers
reconciliation to the interpreter's boundary. Keep a standalone action a
single turn. Never insert a pull between two answers. An optimization may
skip work only if all observations in §6 survive.

A full visit costs one traversal plus expression and formatting work.
The current timer minimum scans all timers. Removing due entries from a
vector can take quadratic work in their count. Settlement may repeat row
scans and sort effects. Measure these separately from layout. First reuse
scene buffers, then retain unchanged subtrees by mount and input versions
where measurements justify the extra live memory.

### 5. From nodes to a window

Extend the typed visit, keeping engine handles on the host side. Give
each retained node a site, enclosing instance path and mount generation.
The logic thread reconciles that identity into host records, borrowing
static data and retaining only what must survive the visit. Reuse one
layout result for paint, hit testing, focus and accessibility. Drop
retired records after their final effects and release render resources
through the engine's frame lifetime. Put shared operations below both
front ends in core or the platform layer. Never import the interpreter
into the window to get a missing operation.

| Concern | Path to the tree and condition for enabling it |
|---|---|
| Accessibility | Today the painter fills a requested access tree and the host routes actions. Carry explicit roles, names, descriptions, states, relationships, actions and announcements with node identity. Project through RFC-0042 and the platform bridge after clipping and layout. Route requests back through the same enabled and focus checks as keyboard input. Test attachment after an idle frame, reorder, focus loss and removal. |
| Text | Today `measure_text` estimates width by character count. Pass runs, font family and fallback, size, direction, wrapping and constraints to the shared shaper. Use its advances and clusters for intrinsic size, baselines, painting, selection, access runs and IME caret. Keep editing and preedit in the host keyed by mount. Test bidi, combining marks, fallback, resizing and retirement during composition. |
| Animation | Emit target values and typed motion specifications. Let the shared sampler retain start, target, velocity where applicable and monotonic start time per instance and property. Retarget from the sampled presentation value, honor reduced motion, invalidate layout or paint as appropriate and wake only while active. Retain an exiting visual without its input or effects. Compare interrupted and completed transitions before admitting them. |
| Images | Emit an asset index or supported request and fit, crop, placeholder and failure policy. Use the engine's bounded decoder and texture cache (RFC-0074). Return intrinsic size and readiness through a wake, invalidate layout when size changes and ignore completions for retired generations. Test a failed decode, replacement while loading and eviction. |
| Vectors | Share RFC-0009 collection, explicit includes, deduplication and MaxRects packing with plain build. Emit an index into the immutable coordinate table and ship its texels once. Upload on device initialization and restore on loss. Refuse an unclosed reference set. Compare with the interpreter after the development atlas is ready. |
| Platform views | Check declarations against registered factories before mounting (RFC-0069). Emit typed properties, commands and event sites. Send creation, geometry, scale, clip, stacking, focus and destruction to the main thread by generation. Return events through the host. Preserve child-surface overlays and native accessibility ownership. For texture presentation use the engine's external texture lifetime and input routing. Reject a missing factory or unsupported composition on the selected target. |

These are admission requirements. Schema 8's text, controls and basic
accessibility do not establish full-tree parity. For OS-owned pixels use
a deterministic registered test child for frame comparison and a separate
real-platform test for bounds, occlusion, focus, input and accessibility.
Never treat a blank rectangle as a passing platform view.

### 6. What it means to match

Run the same checked sources and package revisions through the interpreter
and generated code. Record a script of ticks with times, random inputs
where applicable, ordered OS events, controller completions, wakeups,
asset readiness and viewport changes. Fix fonts, locale, timezone, scale,
theme, motion settings, renderer, device and color space. Replay the same
script independently. Compare at mount, after each action or result for
effects and writes, and at each settled frame for display. Include idle
turns and teardown. Report the smallest failing prefix with edition,
schema, source site, owner and the first difference.

| Observation | Comparison |
|---|---|
| State | Test-only readers expose every live slot by declaration, instance path, key and lifetime, including hidden routes and row locals. Compare type, presence, integer and string values, float bits, ordered collections and record fields recursively. Check update flags, returned values and wake deadlines. |
| Order | Compare ordered targets, handler entry, writes, callback captures, focus, mount, unmount, timer fires, command and call arguments, answers and stream items. Map opaque ids bijectively on creation and preserve the mapping through retirement. Never sort the trace to make it agree. |
| Cancellation | Compare retirements and cancel orders, detached work, discarded replies and lack of subsequent writes, diagnostics or spurious redraws. Race a timer, answer and tap, replace a key and send its old input, then finish an old stream. |
| Tree | Compare node kind, parent and sibling order, content, bounds, clips and hit targets. Compare the full requested accessibility snapshot and ordered changes, including identity, role, name, value, state, selection, actions, relations, focus and announcements. Replay actions in both directions. |
| Diagnostics | Compare phase, severity, kind, message, order, multiplicity, file and byte range after mapping to the same source. Include first overflow, failed calls and diagnostics on unchanged state. For unsupported valid inputs assert the native refusal separately. For invalid inputs preserve the common checker error. |
| Pixels | Render both frames offscreen at identical physical dimensions on the same pinned backend. Read back tightly packed premultiplied RGBA8 in the same color space. Every channel at every pixel, including alpha, must differ by at most **1 of 255** (proposed, unmeasured). Save both images and a difference image. No ignored edges, average score or cross-device goldens. |

The tolerance permits one rounding step. Geometry, glyph positions and
semantic comparisons remain exact. Validate the limit with repeated
identical renders and seeded one-pixel displacements. A nondeterministic
runner fails qualification.

Today `crates/byard-cli/tests/it/aot.rs` runs `parity` and `parity_turns`
in 2026 and 2027. The direct harness invokes the second child of the root
Column, renders at 800 × 600 and compares the sequence of labels with
stdout from a host built with `rustc --edition=2024 -Dwarnings` after
removing the project inputs. Other cases exercise pointer input, controls,
effects, navigation, callbacks, overflow and refusal. The platform tests
cover focus, access actions, editing and sleep. The counter exercises a
generated window. The bundle layout test uses a stand-in executable.
Keep those tests. They cannot certify the table above.

**Release gate.** Maintain a versioned corpus by feature, combination,
edition and supported platform with expected success or located refusal.
Require both emitted forms to compile, replay the model and window, run
real packaged smoke tests, check maps and payloads and pass §9. Exercise
mixed editions, negative cases and seeded randomized schedules with
recorded seeds. Any mismatch, unexpected acceptance or refusal, partial
output, schema mismatch, missing required run or exceeded budget blocks
a native release. A newly supported feature must turn its refusal into
a passing comparison in the same change. Fix a discrepancy or restore
strict refusal before shipping. Removing advertised coverage requires
an explicit compatibility decision. Until the gates exist, label the
backend experimental.

### 7. Controllers

Adopt RFC-0080 §13, *The strict native view*, including its §9 ownership
and §16 edition rules. Today controller injection is outside native
coverage. This replaces RFC-0028 §8's direct call for generated views.

- Require a descriptor and a 2027 or later **call site**. Point a missing
  descriptor at `byard controllers`. Emit `CONTRACTS` with names, digests
  and canonical text. Check them against the registry before running
  mount actions. Reject mismatches with the differing method and type.
- Generate typed `Call`, `Answer` including `Failed`, stream `Step` (item
  or done), owned records and `Order` (start with id and call, or cancel
  by id). Use numeric identifiers for generated app-specific variants.
  Refuse maps, sets, nested lists and recursive records until representable,
  naming method and type. Accept `Any` only directly under `as Type` with
  a generated decoder and a `shape` failure through the error arm.
- After construction, `tap`, `input`, `advance` and `answer`, drain
  `take_orders()` in issue order, even on an unchanged update. Allocate
  nothing for an empty drain. Omit call machinery in a call-free view.
  Keep the captured arm values, owner token and increasing, never reused
  `u64` id in the module. Binary search the ordered pending vector in
  logarithmic time. Removal can move a linear suffix.
- Retiring an owner removes its continuations and cancels the work except
  for `complete`, which runs serially to completion and loses the reply.
  An armless call stays detached until it ends so failure can be reported,
  subject to explicit `latest` replacement. An unmount action belongs to
  the surviving scope. Keep the newest item per latest stream per batch.
- Pass one ordered `Vec<(u64, Answer)>` to `answer` per frame with replies.
  Earlier writes are visible to later arms. An owner removed by the
  resulting pull still receives its second answer in that batch. Settle
  once after the batch. Ignore late ids, returning `None` if none were
  awaited. Otherwise return `Some(Update)` with exact change detection,
  first overflow and new `unhandled` range for the first failure without
  an error arm. Associate that range with the host's error. An equal
  answer alone causes no draw. Increment the schema once for this change.
- Give the platform trait default `contracts`, `take_orders` and `answer`
  methods, retain an entry for older call-free windows and add registry
  support to `run`. Generate the `HostValue` conversions only in the window
  adapter. Reuse the interpreter's dispatcher below the interpreter.
  A typed Rust host can match directly. CLI builds supply engine
  capabilities and declared controller processes. For app Rust controllers
  require the build script route and a registered host, packaged with
  `bundle --bin`.

There is a boundary to test here. RFC-0080 §13 settles the answer
batch before returning to its caller. RFC-0028 §6 describes one pull
after input as well. Today `interp/eval/controller.rs::apply_io_results`
drains commands and calls without itself pulling the graph. Require the
reference implementation of §13 and the generated one to agree on the
owner seen by a same-tick tap after an answer hides its row. Adopt the
answer-batch settlement in both together, with one final frame after
input. Until the interpreter implements that contract, refuse the call
in native builds. Never advance the native semantics alone.

### 8. Finding a fault

Keep `--source-map` optional and external. Today's tab-separated header
contains `byard-aot`, schema and entry edition, followed by packages and
site records with kind, global byte bounds, quoted file, line and column.
Preserve original spans through expansion. Extend the map with a build
identifier shared with the binary and per-file editions under a schema
bump. Reject a mismatched pair. Record site and range in release faults
so an author can resolve them offline. Keep symbols and source privately
by build id. Replay the failing input prefix against the interpreter and
the exact native build before minimizing it.

Keep live edits, the last good program, gesture gate and diagnostics in
development. For native debugging rebuild and restart the process.
Never transplant slots, outstanding replies or OS handles across builds.

### 9. Budgets

Add a native section to `ci/budgets.toml` when the measurements land.
The existing Aura Weather startup test times a debug headless save and
the binary limits name other programs. Neither is a native baseline.
**Every number in this section is an unmeasured proposal**, including
sample counts and margins. These are ceilings to test, not results.

Use the release CLI build of `examples/aot_counter` at 480 × 360, scale
1, accessibility enabled, on a dedicated Linux x86-64 runner. Pin and
publish CPU, governor, memory, GPU, driver, backend, display refresh,
fonts, OS image, dependency lock and compiler flags. Repeat on each
shipping target with a separate baseline. Add a second fixture with
1,000 keyed rows, alternating reorder, edit, remove and restore. Gate
both independently. Report a matched release interpreted host without
watching files alongside each. Include launch and parsing in its startup.

| Budget | Measurement and proposed ceiling |
|---|---|
| Start | Parent's monotonic timestamp immediately before process creation to confirmation of the first presented application frame with input ready. Exclude build time. Over 30 launches each, p95 ≤ 500 ms cold and ≤ 250 ms warm. Reset filesystem and shader caches with a clean machine snapshot for each cold run. Prime once for warm runs. |
| Memory | Read process RSS from `smaps_rollup` after 5 s idle and again 5 s after 100 interaction cycles. Both ≤ 128 MiB. Peak RSS from the process high-water mark ≤ 192 MiB. Track engine GPU allocations separately, peak ≤ 64 MiB. Include child processes in separate and aggregate readings, enforce on aggregate. Repeat 10 times and gate the worst run. |
| Size | Count bytes of the stripped release executable including embedded assets, ≤ 25 MiB. Sum installed regular file lengths including required helpers and sidecars, ≤ 32 MiB. Record text, read-only data and asset bytes separately. Do not use compressed download size. |
| Frame | At 60 Hz, after 120 warm-up frames, drive 3,600 changing frames. Timestamp input dequeue through logic, layout, submission and GPU completion with calibrated timestamps, excluding display wait. p95 ≤ 8 ms and p99 ≤ 16.67 ms. Also log presentation intervals and dropped frames so skipping work cannot improve the score. Idle with no pending work must have zero periodic logic wakes. |

Use nearest-rank percentiles. Alternate candidate and last accepted build
on the same runner. In addition to the ceilings, block growth above 5%
in a gated statistic against its recorded baseline. Retest the baseline
on the same image to detect runner drift. If it fails its own margin,
invalidate the run and requalify the runner. Record raw samples and the
revision. Set the first baseline from a passing run. Ratchet down with
repeatable wins. Raising a ceiling needs the old and new measurements
and the reason in the change, as in RFC-0046. Keep any parity instrumentation
out of the timed binary.

### 10. Order of work

Each change leaves an executable or a check useful with the subset of
that day. Continue refusing everything beyond it.

1. Freeze schema 8 examples, mixed editions, refusal and existing-output
   tests. Stage publication and run the real executable from each layout.
   This catches distribution failures before adding any language feature.
2. Record the two budget fixtures and matched interpreter runs. Publish
   costs by phase so the next changes have a baseline.
3. Add state and ordered replay, including same-tick input and timers.
   Align settlement and preserve full updates across the adapter. Today
   `activate` and `input` forward only overflow. Make maps build-specific
   and test fault resolution. This gives a reproducer for logic errors.
4. Compare trees and pixels for the counter and controls. Share text
   measurement and layout, then project stable accessibility identities.
   Enable each passing property separately. This corrects existing windows.
5. Connect the atlas, then raster resources, each with inventory and
   device-loss tests. Static icons can ship before asynchronous images.
6. Add motion sampling and wake tests, then navigation transitions. An
   animated property can ship before a whole screen can slide.
7. Once RFC-0080 descriptors and the common dispatcher exist, test the
   order interface with a deterministic host, then enable registered
   controllers, streams and process packaging separately.
8. Add registered platform children one target at a time with real
   lifecycle tests. Keep unsupported targets strict.
9. Profile each stage. Admit retained layout, specialized memoization or
   code sharing individually against the same traces and budgets. Promote
   only the tested matrix to production status and publish it with the CLI.

## Drawbacks

An unsupported property deep in a dependency can hold up a native release.
Authors may have to keep two builds in continuous integration. A small
standalone module still needs a substantial host for a desktop window.
Specializing component bodies can increase compile time and executable
size. Sharing layout puts more code on a path where a regression affects
both backends, so keep independent expected-output tests as well as
differential tests.

## Rationale and alternatives

Use one language and one set of observations. A second specification
for a faster native dialect would let a program pass in development and
change on release. Optimize in order of evidence. First remove work
that serves no shipped behavior, then measure whether caching a result
pays for the memory it keeps. A speedup bought by skipping accessibility
or an error arm fails before timing begins.

## Prior art

The closest examples are in this tree. RFC-0009 separates making a field
from sampling it. RFC-0042 separates the accessible document from its OS
adapter. RFC-0028 separates completion from execution on the logic thread.
All three give the host data it can consume without evaluating Byld.
The counter's build script already exercises this split for a whole view.

## Resolved questions

### Q1, what happens when one part cannot compile?

**Options.** Drop the property, interpret the affected subtree, fall back
for the whole application or stop at its source.

**Resolution.** Stop. A missing transition changes observable behavior.
Whole-app fallback quietly changes the artifact and its costs. A located
failure lets the author decide whether to change the app or keep shipping
the interpreted build.

### Q2, can both evaluators live in one executable?

**Options.** Forbid linking them, allow separate roots, or mix them
inside one tree.

**Resolution.** A custom Rust host may link both for separate roots or
a comparison run. Keep each root's state, ids and scheduler ownership
separate. Exchange owned application messages at turn boundaries. Such
a binary carries both reachable code paths and needs interpreter input,
graph storage and initialization if used. Simultaneous roots retain
both sets of state. Measure stripped bytes, launch, RSS and crossing
time against each single-root build before choosing it. No fixed
penalty is known. Do not offer mixed subtrees or ship either form of
mixing under `--aot`. A cross-boundary binding would need one ordering
for reads, invalidation, retirement and callback capture in two runtimes.

### Q3, what should the compiler hand to the host?

**Options.** Emit GPU work, serialize a tree for a runtime loader or
compile a typed visitor and link only the required host.

**Resolution.** Take the visitor. A loader requires decoding and a
runtime representation. GPU work alone loses the structure needed for
focus, text and accessibility. A borrowed visit permits both a small
headless consumer and a window without retaining a second language tree.
Ship the resources the visit can name. Packing the whole project would
defeat reachability checks and make an accidental source dependency
hard to detect.

### Q4, which compatibility promise?

**Options.** A stable binary ABI, a schema per compiler release or a
version for the generated source contract.

**Resolution.** Version the source contract. Exhaustive matches can
break even on an added node. A compiler release can also change nothing
a host sees. Exact checked versions catch the former without forcing
regeneration for the latter. Rust references stay usable without an
ABI layer.

### Q5, which edition wins?

**Options.** Upgrade on native compilation, use the root throughout or
keep each file's edition.

**Resolution.** Keep the defining file's rules. Otherwise moving a
working dependency under a newer root could change overflow and output.
A feature requiring newer semantics gets a located refusal in older code.

### Q6, how much agreement is enough?

**Options.** Labels alone, screenshots alone, identical internal data
structures or the observations in §6.

**Resolution.** Require all observations. A future input can reveal
latent state. A screen reader can reveal a missing relationship without
changing any pixel. Internal layouts can differ without either effect.
Use one channel step instead of a percentage of bad pixels because the
latter can hide a missing caret. Block release on failure instead of
recording a known difference for users to discover.

### Q7, where do richer elements belong?

**Options.** Give each backend a painter and scheduler, embed platform
objects in generated state or pass typed data into shared services.

**Resolution.** Share services. Text metrics determine accessible bounds,
motion changes hit geometry, image arrivals require generation checks and
OS children have thread affinity. A single owner for each resource avoids
duplicating caches and gives each event one route back to the view.

### Q8, who starts a controller?

**Options.** Link controller implementations into generated code, pass
untyped messages everywhere or use RFC-0080 §13.

**Resolution.** Use typed orders. They preserve a standalone model,
make cancellation replayable and let the host reuse dispatch and limits.
Pay for dynamic conversion only at a host boundary that needs it.

### Q9, how do I debug an optimized build?

**Options.** Embed sources and a live runtime, patch generated machine
code on save or pair offline maps with interpreted reload and native
restart.

**Resolution.** Pair maps and restart. This keeps the edit loop available
without shipping the development runtime or defining state migration for
arbitrary new Rust layouts. A native reproducer still tests the shipped
path.

### Q10, what sets the pace of work?

**Options.** Complete the language first, optimize a microbenchmark first
or gate independently usable additions against whole applications.

**Resolution.** Gate additions. A counter isolates fixed costs and a
changing list exposes per-instance work. Absolute limits alone allow
steady regressions below the ceiling. Relative limits alone can preserve
a slow first release. Use both and keep the correctness checks independent
of the performance measurements.

## Future possibilities

The outstanding measurements are the cold and warm distributions, peak
and retained bytes, stripped and installed sizes, frame tails and runner
variance of §9, repeatability of the pixel bound, and the break-even
points for retaining layout and sharing generated bodies. Compare each
optimization enabled and disabled on the same scripts. A future host
could consume the same visit for offscreen export without taking a
dependency on a window system.
