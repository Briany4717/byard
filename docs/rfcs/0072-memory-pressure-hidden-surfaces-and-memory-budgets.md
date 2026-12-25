# RFC-0072: Memory pressure, hidden surfaces, and memory budgets

- **Status:** Draft
- **Author(s):** Briany4717
- **Created:** 2026-12-07
- **Last updated:** 2026-12-07
- **Depends on:** RFC-0013 (telemetry), RFC-0026 (navigation, cached screens),
  RFC-0029 (wait mode), RFC-0032 (incremental redraw), RFC-0033 (the instance
  arena), RFC-0046 (resource budgets), RFC-0049 (the clock), RFC-0068 (surfaces).
- **Issues:** #583, #584, #585.
- **Amended by:** [erratum `0072-erratum-what-a-small-app-keeps.md`](0072-erratum-what-a-small-app-keeps.md)
  (a window at rest gives its redraw target back too, and what else the smallest app kept).

> **Placement:** `docs/rfcs/0072-memory-pressure-hidden-surfaces-and-memory-budgets.md`

---

## Summary

Byard's first promise is the least memory, and nothing holds it to that. This RFC adds
the three things that make memory a property Byard keeps rather than a number it
happens to have:

1. **Accounting.** The engine counts the GPU memory it allocates, by kind, and the
   process's resident memory is read the same way on every platform.
2. **Budgets.** `ci/budgets.toml` gains a `[memory]` table: idle RSS, RSS after a tour
   of the reference app, RSS returned when a window closes, GPU bytes, and leak tests.
3. **Giving memory back.** The engine listens for the system's memory pressure and trims
   every cache it can rebuild; apps hear it too (`on memory_pressure`). A window nobody
   can see stops drawing, stops its animations and releases what it can redraw.

## Motivation

- `ci/budgets.toml` holds idle wakes, first frame, binary size and benchmarks
  (RFC-0046), and its "Future possibilities" names memory as next. Without a ceiling, a
  glyph atlas that doubles or a cache that never evicts ships unnoticed.
- The caches exist and some have budgets: the texture cache trims to `budget_bytes`
  (`encoder/texture_sampler.rs`), the text measurer evicts half when full
  (`text.rs`), the glyph atlas trims each round (`text_glyph.rs`). None of them hears
  the system say memory is short, so none gives anything back when it matters.
- A window that is covered, minimised or on a hidden space keeps its swapchain and its
  incremental redraw target (a full-size texture, RFC-0032), and an animation in it
  keeps producing frames. Wayland panels are throttled by frame callbacks (RFC-0068
  section 5); winit windows are not, and the host does not handle `Occluded`.
- Everything RFC-0069 adds (platform views, external textures, persistent textures) is
  memory. It has to be measured from the day it lands.

## Guide-level explanation

### In an app

```
View Main() {
    var thumbnails: Map<Str, Str> = [:]
    on memory_pressure(level) => {
        thumbnails = [:]              // the app's own cache
    }
    …
}
```

`level` is `MemoryPressure.moderate` or `MemoryPressure.critical`. The engine has already
trimmed its own caches by the time the action runs. In Rust:
`App::on_memory_pressure(|level| …)`, and native and platform views get
`on_memory_pressure(level)` to free what they hold (a web view puts hidden tabs to sleep).

### In CI

```toml
[memory]
idle_rss_bytes.macos = 0          # set from the first measurement, plus the margin
after_tour_rss_bytes.macos = 0
window_return_percent = 2
leak_percent = 2
gpu_idle_bytes = 0
```

Each value is read by a test that prints what it measured next to it, as every budget
does.

### A window nobody can see

Nothing to write. A minimised, fully covered or hidden window draws nothing, its
animations do not tick, and after two seconds it lets go of what it can redraw. When it
is shown again, its first frame is the current state.

## Reference-level explanation

### 1. Accounting

**GPU.** Every place the engine creates a `wgpu::Buffer` or `wgpu::Texture` goes through
one counting wrapper in `byard-core` (`gpu::Tracked<T>`), which adds the allocation's
size to a counter for its kind on creation and subtracts it on drop:

| Kind | What |
|---|---|
| `swapchain` | Estimated from the surface configuration: width x height x 4 x frames in flight |
| `redraw_target` | The persistent target of incremental redraw, per surface |
| `instance_arena` | RFC-0033's buffers |
| `glyph_atlas`, `vector_atlas`, `image_cache`, `layers`, `textures` | Atlases and caches |
| `staging` | The staging belt |
| `package` | Pipelines' buffers registered by packages (RFC-0039) |

The counters are atomics read by telemetry (the HUD shows them, RFC-0030), by tests, and
by the memory pressure handler. This is Byard's own accounting rather than wgpu's
allocator report, because that report is not available on every backend (Metal has
none), and because Byard needs the breakdown by its own kinds, not by heap.

**Resident memory.** `byard_core::telemetry::resident_bytes()`:

- macOS: `task_info(TASK_VM_INFO).phys_footprint`, the number Activity Monitor shows.
- Linux: `/proc/self/statm` resident pages times the page size, minus shared file pages
  (`RssAnon + RssShmem` from `/proc/self/status`).
- Windows: `PROCESS_MEMORY_COUNTERS_EX.PrivateUsage`.

### 2. Budgets

A `[memory]` table in `ci/budgets.toml`, in the file's style (each value with the
measured number it came from, the margin and the PR):

| Key | Test | What it holds |
|---|---|---|
| `idle_rss_bytes.<os>` | `examples/aura_weather/tests/it/memory.rs` | RSS after the first frame and data, settled for one second |
| `after_tour_rss_bytes.<os>` | same | RSS after visiting every screen and coming back |
| `window_return_percent` | `byard-platform/tests/it/memory.rs` | Open a second window and close it 50 times: RSS ends within this percent of where it started |
| `leak_percent` | same file and Aura Weather | Navigate every screen 50 times: RSS ends within this percent of after the first tour |
| `gpu_idle_bytes` | `frame_budget.rs` | Tracked GPU bytes of the reference scene, idle |
| `gpu_hidden_percent` | section 3's test | Tracked GPU bytes of a hidden window as a percent of visible, after the grace period |

The ceilings are per OS where the numbers differ (allocators and graphics drivers
differ), and are set at the measured value plus a margin of 10%, rounded up, the same
spirit as `first_frame_ms`: catch a doubling, not noise. The leak tests use relative
numbers, which hold on every runner. The tests run headless on the CI matrix, which
already has macOS, Linux and Windows runners.

`RELEASING.md` gets the rule the binary budget already follows: a ceiling is raised only
on purpose, in the PR, with the old value, the new one and why.

### 3. Hidden surfaces

**What counts as hidden.** A winit window that is minimised, reported `Occluded(true)`
(macOS, Windows, and X11 where the window manager reports visibility), or whose app is
hidden (`NSApplication` hide, a window on another macOS space reports occluded); a
Wayland surface whose frame callbacks have not arrived for the grace period. A window
that is only partly covered is visible.

**What a hidden surface stops.** Its subtree's paint, publication and present (RFC-0068
already skips surfaces with nothing to draw; a hidden one is treated as having nothing).
Motion in it does not tick: animations and springs that only affect a hidden surface are
not advanced per frame; when the surface is shown, each motion is evaluated at the
current clock time (RFC-0049), so a two-second fade that started before minimising is
either finished or at its correct point, and never replays. `every` and `after` timers
keep their wall-clock meaning: a timer is logic, not paint, and an app that refreshes data
every five minutes still does. A program whose every surface is hidden and has no timer
and no call in flight has zero logic wakes per second.

**What a hidden surface releases** after a grace period of two seconds (so a quick
Cmd+Tab does not thrash):
- its incremental redraw target (RFC-0032), dropped and recreated full-size on reveal,
  where the first frame is a full redraw anyway;
- if minimised, its swapchain textures: the surface is reconfigured to 1x1, since a
  minimised window shows nothing (Windows already reports a zero size; macOS shows the
  dock thumbnail from its own snapshot);
- its share of `staging`.
An occluded but not minimised window keeps its swapchain: on macOS, Mission Control and
the window switcher show the window's current layer contents, which a 1x1 surface would
spoil.

**Telling views.** Native and platform views in a surface that becomes hidden or shown are
told (`visibility(false)` for platform views, RFC-0069 section 4; a new
`NativeView::on_visibility(bool)` for native views).

**Reveal.** The first frame after reveal is produced before the next vsync and is
identical to the frame a never-hidden surface would show (test compares pixels).

### 4. Memory pressure

**Sources**, each delivering `MemoryPressure::{Moderate, Critical}` to the logic thread as
an input event, with no polling and no wake while there is no pressure:

- macOS: a `DISPATCH_SOURCE_TYPE_MEMORYPRESSURE` source for `WARN` (moderate) and
  `CRITICAL`.
- Windows: `CreateMemoryResourceNotification(LowMemoryResourceNotification)` waited on by
  a thread that already exists for the platform (the event loop's waitable set), mapped to
  moderate; critical when `GlobalMemoryStatusEx` reports under 5% available at that moment.
- Linux: a PSI trigger on `/proc/pressure/memory` (`some 150000 1000000` for moderate,
  `full 100000 1000000` for critical), registered with the event loop's poll so it costs
  nothing until it fires. Without PSI (old kernels, some containers) the source is absent,
  said once at startup.
- A test seam injects a level (`Engine::inject_memory_pressure`, test-only).

**What the engine trims**, on the render and logic threads, each in its own pass after
the event:

| Level | Trim |
|---|---|
| moderate | Texture cache to its budget with an idle threshold of 0 frames for images not on screen; text measurer to half; staging belt to its minimum; instance arena slack (RFC-0033 capacity above the high-water mark of the last 60 frames) |
| critical | All of moderate; glyph and vector atlases rebuilt to the last frame's working set; persistent textures of hidden native views evicted (they get `on_texture_lost`, RFC-0069); incremental redraw targets of hidden surfaces released at once. Screens kept under the top of a `NavStack` are not released: they hold state the user returns to (RFC-0026), and RFC-0026's own memory rule is its depth limit |

Nothing visible changes: everything trimmed is rebuilt on demand, and the frame after a
trim is pixel-identical to the frame before it (the test compares them).

**Then the app hears it.** After the engine's trim, `on memory_pressure(level)` members of
mounted views run, in mount order, then `App::on_memory_pressure`, then native and platform
views' hooks.

**byld.** `on memory_pressure(level) => action` is a lifecycle member (RFC-0028 section 4b's
form); `level` is the built-in enum `MemoryPressure` with cases `moderate` and `critical`.
`MemoryPressure` becomes a reserved type name.

## Cost

- Accounting: one atomic add per GPU allocation and one per drop. Allocations are rare by
  design (`frame_budget.rs` holds steady frames at zero), so this is not on a hot path.
- Pressure sources: one dispatch source, one wait handle, or one poll entry, idle.
- Hidden surfaces: a flag per surface checked where RFC-0068 already decides whether to
  paint.
- No ceiling in `ci/budgets.toml` is raised; the binary grows by the accounting and the
  pressure sources, a few kilobytes.

## Drawbacks

- RSS on shared CI runners varies with the runner image; the margin and per-OS values are
  how this RFC lives with it, and the leak tests are relative, so they do not vary.
- Releasing and recreating a redraw target costs a full redraw on reveal. Two seconds of
  grace makes that rare, and a full redraw is what a revealed window needs anyway.
- Pausing motion in a hidden surface means an app cannot use a hidden window to animate
  something it reads back. Nothing in byld can read a surface's pixels, so no app does.

## Rationale and alternatives

- **wgpu's allocator report instead of tracking.** Not available on Metal, and grouped by
  heap, not by what Byard uses the memory for.
- **Poll memory on a timer.** Costs wakes, and RFC-0046 holds idle wakes at 0.
- **Let the OS swap.** It does, and everything the user returns to is then slow; giving back
  what can be rebuilt is cheaper than paging it out and back.
- **Destroy hidden windows' surfaces entirely.** Recreating a surface on reveal is slower
  than reconfiguring it and loses the macOS window snapshot.

## Prior art

- iOS `didReceiveMemoryWarning` and Android `onTrimMemory(level)`: the levelled callback this
  RFC copies, for desktop.
- Chromium's `MemoryPressureListener` and its tab discarding; Firefox's memory pressure
  observers and its "unload tabs" under pressure.
- Browsers throttle hidden tabs' timers and stop rendering occluded windows (Chromium's
  native window occlusion tracking).

## Resolved questions

### Q1, do timers run in a hidden window

**Options.** (a) Pause them. (b) Run them on wall-clock time. (c) Throttle them to once a
minute.

**Resolution: (b).** A timer in byld is a statement about time ("refresh every five
minutes"), not about frames, and data that must be fresh when the window is shown again is
refreshed by it. Paint and motion are what a hidden window does not need, and those stop.
A browser's own tab throttling is the app's decision, which the visibility notification
enables.

### Q2, what level a single event maps to on Windows

**Resolution:** the low-memory notification is moderate, and it is critical only when
available physical memory is under 5% when it fires. Windows has no second notification, and
5% is where Windows itself starts trimming working sets aggressively.

### Q3, are ceilings absolute or relative

**Resolution: both.** Absolute RSS ceilings catch a cache that grew; relative leak tests
catch a leak regardless of the runner. Either alone misses the other kind of regression.

## Future possibilities

- A memory panel in the HUD with the breakdown by kind over time.
- Per-view memory attribution in the profiler (which native view holds how many texture
  bytes).
- An `App::memory_budget(bytes)` that trims proactively to a target, for apps that live in
  the background all day.
