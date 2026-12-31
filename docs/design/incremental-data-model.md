# Incremental data model and virtualization

This note records the design and measured baseline for large-list virtualization,
incremental row recycling, table/tree accessibility metadata, and compiled-host
lifecycle parity in Byard 1.0.

## Goals

- Keep frame cost proportional to visible rows rather than total collection
  size, both for uniform and variable-height scrollable lists.
- Preserve element identity and detect duplicate keys across mutations without
  retaining per-row reactive scopes for off-screen stateless rows.
- Expose structured table and tree positions to assistive technologies across
  native backends, the web mirror, the interpreter, and compiled views.
- Keep compiled (`AOT`) windows aligned with interpreted windows on visibility
  changes, memory pressure, and GPU texture eviction.

## Variable-height virtualization (`RowMetrics`)

Vertical windowed `ScrollView` containers measure row offsets through
`byard_core::controls::scroll::RowMetrics`:

- Uniform rows keep the `O(1)` arithmetic fast path (`row_height`, defaulting
  to `44.0` logical pixels when omitted).
- Variable-height rows switch lazily to an `f64` Fenwick binary indexed tree
  supporting `O(log N)` prefix sums and offset-to-row binary search.
- Height updates preserve the user's scroll anchor so rows above the viewport
  do not jump when measured heights refine.

## Stateless keyed row recycling

Inside a vertical `ScrollView #[windowed: true]`, keyed `for` loops with
stateless bodies recycle to `O(visible)` live rows instead of materializing all
entries:

- `scope_changed(ScopeId)` and `list_row_snapshot` track whether a row scope or
  its backing list actually changed.
- `check_stateless_keys` scans keys once per list mutation, caching unique row
  indices and reporting `DuplicateForKey` even when colliding keys sit outside
  the current viewport.
- `reset_keyed_transition` cleanly resets recycled state when `windowed` is
  toggled or when native surfaces prevent virtual omission.
- Stateful keyed rows keep their mounted scopes unchanged so local `var` state
  is never lost when scrolling off-screen.

## Table and tree accessibility (native schema 21)

`AccessRole` adds six structured roles: `table`, `column_header`, `row_header`,
`cell`, `tree`, and `tree_item`. `AccessPosition` carries seven 1-based ARIA
fields:

- `a11y_set_size` (`set_size`)
- `a11y_pos_in_set` (`pos_in_set`)
- `a11y_level` (`level`)
- `a11y_row_count` (`row_count`)
- `a11y_col_count` (`col_count`)
- `a11y_row_index` (`row_index`)
- `a11y_col_index` (`col_index`)

The platform AccessKit adapter converts 1-based values to 0-based indices where
required. The same contract flows through the core tree, the web mirror, the
interpreter, and compiled views (`Area::position`).

## Compiled-host lifecycle parity (RFC-0072)

Compiled `Runtime` and `WindowRuntime` forward visibility transitions, OS
memory-pressure trims (`Moderate` and `Critical`), and evicted native-view
texture notifications directly to the engine, matching the interpreted runtime.

## Measured baseline

Measured on macOS Apple M2 using the native Stockroom 100,000-row benchmark
(`byard_cli` release-equivalent headless host benchmark):

| Metric | Value |
|--------|-------|
| Open latency | `35.14 ms` |
| Steady-state frame `p95` | `808.25 us` |
| Frames over budget | `0 / 120` |
| Live scene items | `362` |
| Shaped frame texts | `149` |
| Full-dataset search | `20.89 ms` |

## Remaining external validation

These items require dedicated non-macOS hardware or interactive window sessions
outside local headless runs:

- Windows D3D12 100,000-row benchmark and frame-time verification.
- Full windowed GPU capture of variable-height scroll and live resizing.
