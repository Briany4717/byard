# Contributing to Byard

Thanks for your interest in Byard. Contributions are welcome from day one.

Byard is in **Phase 1, Engine core**. Phase 0 (design) is complete, and the
engine core is now being built piece by piece. The codebase builds, tests run,
and CI is green. The `byld` DSL and the public engine API are still expected
to change as Phase 1 evolves, but the foundations are in place.

## Ways to contribute

| Type | How |
|------|-----|
| **Phase 1 implementation** | Pick an issue from the [Phase 1 milestone](https://github.com/Briany4717/byard/milestones). Look for `good first issue` and `help wanted` labels. |
| **Design review** | Comment on an RFC, or open a discussion. New architectural decisions still go through the RFC process. |
| **New design proposal** | Copy [`docs/rfcs/0000-template.md`](docs/rfcs/0000-template.md), fill it in, open a PR. |
| **Bug report** | Use the bug report issue template. |
| **Feature request** | Use the feature request issue template. Large features should go through the RFC process. |
| **Documentation** | Fixes to the README, RFCs, or this file are always welcome. So are fixes and new chapters for [the user guide](docs/guide/src/introduction.md), which has [its own notes](docs/guide/CONTRIBUTING.md): every `byld` sample in it is checked by `cargo test`. |

The [Unresolved Questions](docs/rfcs/0001-core-architecture.md#unresolved-questions)
section of RFC-0001 still lists open design problems, accessibility mapping,
runtime error handling, and the testing strategy for a multi-threaded engine, 
where experienced reviewers can have outsized impact.

## Before you open an issue

- **Search existing issues and discussions first.**
- For anything that changes the architecture, open a **discussion** or an
  **RFC PR**, not a regular issue. Architectural decisions need the RFC paper trail.
- For bugs, include enough detail to reproduce: OS, GPU, driver, `wgpu` backend, and
  the steps. (This matters more for a GPU project than almost anywhere else.)

## Pull request process

1. **Open an issue or discussion first** for anything non-trivial, so the approach
   can be agreed on before you spend time on it. Typo fixes and small doc changes
   can skip this.
2. Fork the repository and create a branch from `main`.
3. Make your change. Keep the commit history clean, small, focused commits.
4. Make sure the checks pass locally (see below).
5. Open the PR, fill in the template, and link the issue it closes.
6. A maintainer will review. Expect discussion, Phase 1 iterates a lot.

### Commit messages

Use [Conventional Commits](https://www.conventionalcommits.org/):

```
feat(render): add scissor-rect dispatch to the SolidBox pipeline
fix(spatial): correct hash bucket index for negative coordinates
docs(rfc): clarify the apoptosis model in RFC-0001
```

This keeps the history readable and lets the `CHANGELOG` be assembled
semi-automatically later.

## Local development

```sh
# Format, must be clean before a PR
cargo fmt --all

# Lints, CI treats warnings as errors
cargo clippy --workspace --all-targets -- -D warnings

# Tests
cargo test --workspace

# Build
cargo build --workspace
```

CI runs all of the above on every pull request. A PR cannot be merged until it is
green.

### Where integration tests live

Each crate's integration tests are **one** test binary, `tests/it/main.rs`,
with one module per subject (`tests/it/clip_path.rs` and so on). A new file
under `tests/it/` needs its `mod` line in `main.rs`; a new file directly under
`tests/` would build a separate binary that links the whole engine again,
which is what used to make every edit cost a minute before a test could run.
(`examples/aura_weather/tests/first_frame.rs` is the one deliberate exception:
it times a start, so it must run alone, not beside other tests.)

Tests in one binary share a process. GPU tests take the one device through
`byard_test_gpu::device`, which also hands out turns, so they never overlap.
To run one subject, filter by its module: `cargo test -p byard-platform --test
it clip_path`.

### Native equivalence suite

The native equivalence suite compiles every `.byd` example and guide program with native Byld and
checks its output against the interpreter:

```sh
cargo test -p byard-cli --test it aot::equivalence
```

Set `BYARD_EQUIVALENCE_ONLY=<substr>` to filter by program name.

`crates/byard-cli/tests/equivalence/refused.txt` records every corpus entry that
native Byld refuses along with its reason. The test fails if an unlisted entry
is refused, a listed entry now compiles, or a refusal reason changes. To update
the list on purpose, run:

```sh
BYARD_BLESS=1 cargo test -p byard-cli --test it aot::equivalence
```

and review the diff before committing.

### Benchmarks

The Evaluator subsystem ships with benchmarks under `crates/byard-core/benches/`.
They are local tools for verifying that changes don't regress hot-path
performance, and CI runs them too, as a warning only (see Resource budgets
below).

```sh
cargo bench
```

Run them before merging changes to performance-sensitive code (signal
read/write paths, arena allocation, drop registry).

The language has its own, `crates/byard-compiler/benches/language.rs`: lexing,
parsing, checking and formatting a program of 20 and of 200 views, its first
frame, a frame with nothing changed, and a frame after a write that recomputes
a list pipeline. Two sizes of one program say whether a phase grows with the
program as it should. CI runs it beside the engine's, the same way.

```sh
cargo bench -p byard-compiler --bench language
```

### Resource budgets

Byard's promise is to spend least, so CI holds four numbers to a ceiling, the
way `crates/byard-platform/tests/it/frame_budget.rs` holds allocations per
frame (RFC-0046): the wake-ups of an idle app's logic thread, the time to a
headless first frame, the stripped size of a release `aura-weather`, and how
much slower a benchmark may get (a warning, not a failure). The ceilings are
in `ci/budgets.toml` and each check prints what it measured next to its
ceiling; lowering one needs no ceremony, and raising one needs a PR that says
the old value, the new one and why. To see the numbers locally:
`cargo test -p aura-weather --test first_frame -- --nocapture` (and `--test it
budgets`).

### Toolchain

Byard builds with the Rust that `rust-toolchain.toml` names, **1.99.0**, pinned
so that you, your editor and CI all build with one compiler: two compilers on
one machine share `target/` and rebuild each other's dependencies on every
run. `rustup` installs it the first time a command runs in the repository.
The pin is raised on purpose, in a pull request of its own. The MSRV a
library user needs is declared in the workspace `Cargo.toml`.

## Code style

- `rustfmt` is the source of truth for formatting. Do not hand-format.
- `clippy` warnings are errors. If a lint is wrong for a specific case, `#[allow(...)]`
  it with a comment explaining why, don't silence it globally.
- Follow the **strict domain separation** principle: engine crates must not depend
  on `winit` or any concrete platform. Platform code goes behind the `PlatformHost`
  trait. A PR that couples the core to a windowing library will be asked to change.
- Public items need doc comments. The engine is meant to be embeddable; treat the
  API surface as a product.

### Unsafe code

The workspace lint is `unsafe_code = "deny"`. Modules that legitimately need
`unsafe` (currently `evaluator/arena.rs` and `evaluator/signal.rs`) opt out
with a file-level `#![allow(unsafe_code)]` and must follow these rules:

1. Every `unsafe` block has a `// SAFETY:` comment documenting why each
   invariant of the unsafe operation is upheld.
2. New `#![allow(unsafe_code)]` files require explicit reviewer justification
   in the PR description. The bar is: "could this be done in safe code without
   significant cost or correctness loss?"
3. Unsafe abstractions should be unit-tested for the failure modes their
   `SAFETY` comments rule out (panics on misuse, miri-compatible tests where
   possible).

We use `deny` rather than `forbid` because `forbid` cannot be overridden even
with `#![allow]`, which would make the modules above uncompilable. The intent
is the same: `unsafe` is the exception, not the norm, and every use is audited.

## Code of Conduct

This project follows the [Contributor Covenant](CODE_OF_CONDUCT.md). By
participating, you are expected to uphold it. Report unacceptable behaviour to the
contact listed there.

## Licensing of contributions

Byard is dual-licensed under MIT and Apache-2.0. Unless you state otherwise, any
contribution you submit is dual-licensed under the same terms, as described in the
Apache-2.0 license. You do not need to sign a CLA.

## Questions

If something here is unclear, open a
[discussion](https://github.com/Briany4717/byard/discussions), improving this document
is itself a welcome contribution.
