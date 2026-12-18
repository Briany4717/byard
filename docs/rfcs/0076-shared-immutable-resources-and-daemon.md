# RFC-0076: Shared Immutable Resources, `byardd`, and `byard-host`

- **Status:** Active
- **Author(s):** Briany4717
- **Created:** 2026-12-18
- **Last updated:** 2026-12-18
- **Depends on:** RFC-0001 (core architecture), RFC-0009 (vector and icon subsystem), RFC-0022 (theme runtime and asset distribution), RFC-0068 (surfaces and multi-window), RFC-0072 (memory pressure and budgets).

## Motivation

Desktop suites often run a panel, a launcher and several small widgets.
Opening a new process for every widget duplicates font discovery and renderer
state. This proposal offers two independent levels of reuse. Ordinary apps
can reuse immutable data across launches. A trusted suite can also share a
renderer and event loop between windows.

## Running a suite

A project with `byard.toml`, `src/main.byd` and `src/launcher.byd` can run
both views from a Rust entry point.

```rust
use byard::{AppletSpec, HostSession};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut suite = HostSession::new("dev.example.desktop");
    suite.add_applet(AppletSpec::new("bar", "src/main.byd").size(1440, 36))?;
    suite.add_applet(AppletSpec::new("launcher", "src/launcher.byd").size(600, 420))?;
    suite.run()?;
    Ok(())
}
```

The project is compiled once. Each entry selects `Main` if present in that
file, otherwise its first view. Each view must take no parameters and draw
ordinary content. The host mounts each instance inside its own RFC-0068
window. Titles enter the syntax tree as literal text. Duplicate or empty
identifiers, zero dimensions, missing views, nested surfaces and mixed projects
are errors. `into_primary_app` requires exactly one applet and uses the normal
single-entry app path.

The session shares one interpreter, project namespace, privileges, event loop,
GPU device and renderer. Closing an applet removes its window. The last close ends the session.
Each surface has its own view instance, input and
redraw state. A crash can bring down the whole suite. Keep independently
trusted applications in separate processes. Cross-project composition,
per-applet controller registration and hot reload of a generated root remain
future work.

## Passive caches

* The system font index (`BYFI` v2) stores face metadata, localized family
  names, generic family mappings, locale and directory fingerprints. A hit
  still checks the filesystem but avoids parsing font tables. An incompatible
  locale, changed directory, corrupt or missing index falls back to discovery.
  Set `BYARD_DISABLE_FONT_CACHE=1` to force discovery, including when diagnosing
  custom fontconfig search paths. The first scan pays the cost of publishing
  the index. Embedded fonts stay local.
* The optional pipeline cache (`BYPC` v1) keys driver data by framework version,
  backend, adapter and driver. On Unix, set `BYARD_PIPELINE_CACHE=1` only when
  every writer of the cache directory is trusted. The device must support
  `PIPELINE_CACHE` (Vulkan in wgpu 29). The store checks ownership, permissions,
  sizes and checksums. SHA-256 detects corruption and cannot establish writer
  identity. Unavailable or invalid caches fall back to normal pipeline creation.
* `BYARD_CACHE_DIR` overrides the platform user cache directory. Writes use a
  private temporary file and atomic replacement. Running apps retain the
  previous snapshot until they explicitly reopen it.
* The built-in theme shares immutable token maps within a process. Overrides
  copy the affected map on first write. `Theme::to_shared_snapshot` and
  `Theme::from_shared_snapshot` let a suite publish and import a theme.

## Optional Unix service

The default app path never starts a daemon or waits for IPC. A suite that
already builds common resources can publish `theme.byth`, `glyphs.byga` and
`icons.byia` using the theme and atlas builders in `byard-shared`. Use a
private directory (0700) and a single generation for all three. Start
`byardd --runtime-dir <absolute-directory>` after publishing the files.
The binary validates all three files and serves their paths at `byardd.sock`.
Restart it to advertise a new generation. An embedded `DaemonServer` can
also publish updates and broadcast events. The suite supplies those events.

The protocol uses versioned handshakes, same-user peer credentials on both
ends and little-endian length-prefixed frames capped at 64 KiB. A client
uses `DaemonClient::try_connect`, opens the advertised snapshots, checks their
generations against the welcome message and keeps its own fallback if any
step fails. Subscription is explicit. On disconnect the last snapshot remains
readable. Reconnect to obtain new paths. Windows has no socket service here.

Checksummed tables store theme tokens (`BYTH`), glyphs (`BYGA`) and icons
(`BYIA`). Publish only predetermined common glyphs. Never publish text or
demand-driven glyph usage from other applications. Ordinary files are copied
to private read-only snapshots to survive truncation. Linux kernel-sealed
files can be mapped directly via `ReadOnlySegment::from_file`. The current
socket passes paths only. GPU uploads, automatic atlas consumption and OS
theme watchers remain the responsibility of the suite.

## Evaluation

Run the host test with `BYARD_TEST_APPLETS` set to 1, 2, 5 or 10. Run the
ignored GPU probe in fresh processes with the same counts, first with
`BYARD_TEST_SHARED` unset, then with it set to 1.

```sh
BYARD_TEST_APPLETS=5 cargo test -p byard --lib mounts_applet_windows -- --nocapture
BYARD_TEST_APPLETS=5 cargo test -p byard-core --test it profile_applet_targets -- --ignored --nocapture
BYARD_TEST_APPLETS=5 BYARD_TEST_SHARED=1 cargo test -p byard-core --test it profile_applet_targets -- --ignored --nocapture
```

The GPU probe retains all 256 × 256 targets through the first frame and
waits for device completion. It compares renderer instances on one device.
The GPU counter measures tracked allocations and excludes driver overhead.
For process RSS and CPU time, run the compiled test binary directly under
the platform profiler. Measure the daemon and all clients together before
considering any default service.
