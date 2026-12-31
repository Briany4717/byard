# Stability, diagnostics, and operations

This page describes how Byard handles compatibility across releases, how
production failures are diagnosed and contained, how upgrades and rollbacks
preserve user data, and which platform capabilities are guaranteed on each
desktop target.

## Versioning and compatibility

- **Public Rust API (`byard`).** The `byard` façade crate follows semantic
  versioning once `1.0.0` is published. Breaking changes to public Rust types
  or `byard_core::bridge` wire contracts require a major version bump and a
  written migration note.
- **Compiled view interface (`SCHEMA`).** Generated native modules export
  `SCHEMA` and `EDITION`. A host verifies `SCHEMA` before mounting a module and
  rejects mismatches rather than interpreting fields with the wrong layout.
  Always regenerate compiled modules together with the host crate that runs
  them.
- **Controller contracts.** Services declared in `controllers/<Name>.json` are
  checked against registered implementations before opening a window. Missing
  services, wrong method signatures, or incompatible field types fail loudly
  at startup.
- **Minimum supported Rust version (MSRV).** Workspace crates declare
  `rust-version = "1.86"` in `Cargo.toml`, while development and CI pin
  Rust `1.99.0` in `rust-toolchain.toml`. Toolchain and MSRV upgrades are
  deliberate standalone changes and are announced in release notes.

## Editions and migration

Byld isolates breaking language changes behind per-package editions (`2026` and
`2027`). Each package is checked and run under the edition declared in its own
`byard.toml`, regardless of the edition used by the host application.

- New rejections that could affect existing valid programs ship first as a
  warning before becoming an error in a later release.
- Run `byard fix` to upgrade a project to the newest edition. It rewrites
  source files through the formatter to preserve existing meaning and updates
  the manifest edition key.
- Run `byard check` and `byard test` before and after migration to confirm zero
  diagnostics and passing headless accessibility scenarios.

## Production diagnostics and fault handling

Byard separates recoverable failures from fatal engine faults so applications
fail visibly without losing user work:

- **Static and headless checks.** Use `byard check` in CI to validate types,
  contracts, and assets without launching a window. Use `byard test` and
  `byard shot --a11y` to verify interaction flows and the accessibility tree on
  machines without a GPU.
- **Fault callbacks and crash logs.** Attach `App::on_fault` to record logic or
  device errors with application telemetry. Unrecovered crashes write
  diagnostics to `trouble.txt` in the application data directory for post-mortem
  inspection.
- **Memory pressure and hidden windows.** Register `App::on_memory_pressure` to
  release optional caches on `Moderate` or `Critical` OS signals. Hidden
  surfaces suspend rendering while retaining pending state updates and
  wall-clock timers, matching interpreted and compiled runtimes.
- **Isolated external controllers.** Running a controller in a child process
  isolates crashes from the UI loop. Pending requests are cancelled and late
  replies are discarded when a view unmounts or restarts.

## Upgrades and clean rollback

Application binaries and resources stay separate from mutable user state so
versions can be swapped forward or backward cleanly:

1. **Bundle layout.** `byard bundle` outputs a self-contained `.app` (macOS) or
   directory bundle (Linux and Windows) with no dependency on a source checkout,
   Cargo, or network access.
2. **Persistent data.** `Store` writes strictly inside `byard::data_dir(app_id)`,
   keyed by `[bundle] id`. Set an explicit `[bundle] id` in `byard.toml` before
   shipping so upgrades and rollbacks continue to find the same state.
3. **Upgrade procedure.** Install the new bundle beside the previous version,
   run a smoke launch against a backed-up copy of the data directory, and then
   swap the active bundle.
4. **Rollback procedure.** If a release fails verification or triggers faults,
   restore the previous bundle unchanged. Because schema-bearing records should
   be written in backward-compatible shapes or versioned explicitly by the
   application controller, reverting the executable preserves the user's data
   directory intact.
5. **Signing.** Code-sign macOS `.app` bundles (with notarization where
   distributed outside local machines) and Windows installers with the
   publisher's own signing keys before distribution.

## Platform capability matrix

| Capability | macOS | Windows | Linux (Wayland) | Web (WASM) |
|---|---|---|---|---|
| GPU rendering backend | Metal | D3D12 / Vulkan | Vulkan / GL | WebGPU / WebGL2 |
| Native menus (`MenuBar`) | System menu bar | System menu bar | In-window fallback | In-window fallback |
| Context menus (`ContextMenu`) | Supported | Supported | Supported | Supported |
| Accessibility backend | AccessKit (NSAccessibility) | AccessKit (UI Automation) | AccessKit (AT-SPI) | DOM mirror |
| IME preedit and commit | Supported | Supported | Supported (text-input) | Browser IME |
| Clipboard and drag-and-drop | Supported | Supported | Supported | Partial (browser API) |
| Compiled AOT bundles | Supported (`byard bundle --aot`) | Pending full validation | Supported (`byard bundle --aot`) | Not applicable |
| Embedded WebView | Not bundled in core | Not bundled in core | Optional (`byard-webview`, WPE) | Not applicable |

### Wayland-only desktop shell protocols

Desktop-shell features target Wayland compositors and degrade explicitly when a
protocol is missing or when running under another display server:

| Protocol | Used for | Behavior when absent |
|---|---|---|
| `zwlr_layer_shell_v1` | Docked panels, bars, and overlay layers | Panel placement falls back or reports unsupported on compositors without layer-shell |
| `ext_foreign_toplevel_list_v1` | Listing and tracking external application windows | External window list stays empty without crashing |
| `ext_workspace_v1` | Workspace enumeration and switching | Workspace controls report unavailable |
| `xdg_activation_v1` | Requesting focus activation across windows | Focus activation request becomes a no-op |
| `wp_fractional_scale_v1` | Per-output fractional display scaling | Falls back to integer buffer scale |
