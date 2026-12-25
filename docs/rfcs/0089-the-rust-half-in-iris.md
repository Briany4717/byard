# RFC-0089: The Rust half of a project in Iris

- **Status:** Draft
- **Author(s):** Briany4717
- **Created:** 2026-12-24
- **Last updated:** 2026-12-24
- **Depends on:** RFC-0079 (the `CodeEditor` element), RFC-0088 (plugins for
  Iris, whose rule on running programs is the same).
- **Extends:** Iris. Nothing of the engine nor of byld changes.

> **Placement:** `docs/rfcs/0089-the-rust-half-in-iris.md`

---

## Summary

A Byard app may have a half in Rust: its controllers, its native views, its
`main`. Iris opens it as it opens the views: `rust-analyzer` reads it, `cargo`
checks it, builds it, runs it and tests it, and what they say goes to the list
of problems, to the code and to a panel under it. A folder with only a
`Cargo.toml` opens too.

## Motivation

`byard dev` runs a project that is byld alone. One with controllers is linked
by `cargo`, so until now Iris drew its views and nothing more: Run failed on
it, a mistake in its Rust was not told, and the code had colours and no more.
Who wrote the app had another editor open for half of it.

## Guide-level explanation

The guide's chapter on Iris has the section *Rust*. In short: the project is
trusted once, and from there on the code is completed and corrected as byld's
is, a mark beside each test runs it, Run runs the program and attaches to its
window, and the panel under the code has what was said.

## Reference-level explanation

### Trust

To read a Rust project is to run part of it. Its build scripts and its macros
are programs, and its `.cargo/config.toml` can say which compiler is run, so
even `cargo metadata` may run something of the project's. So nothing is started
for a project, not the server nor `cargo`, until the person says so. The yes is
kept with Iris's data by the folder of the project, holds for what is inside
it, and the project cannot write it.

What the project's own `.iris/settings.json` says under `lsp` is not read: a
program to run is the person's to choose.

### The language server

A server is known by its name, the languages it reads, the file that marks its
projects and how it is told to be. There is one today, `rust-analyzer`, started
when the first file of its language is in front and ended with the project.

- **It is given the texts Iris has**, saved or not, each change as the piece
  that is another. Positions are worked out on the text it was given last, and
  an answer on an older text is dropped.
- **It builds in a folder of its own** (`cargo.targetDir`), so it and `cargo` do
  not wait for each other.
- **What it changes in several files** is made in the documents of those that
  are open, one step of undo in each, and on disk in the rest. A file that had
  nothing to save is saved after it. All of it is looked at before the first
  file is touched: one outside the project or its workspace, one that changed
  meanwhile and one that would be deleted refuse the whole change.
- **A library it leads to** opens to be read.

`binary` and `initialization_options` under `lsp.rust-analyzer` have the names
Zed gives them and go over Iris's own.

### `cargo`

One command runs at a time, in a group of processes of its own, so stopping it
stops the program it runs. It is asked for messages as JSON: what the compiler
says of a place goes to the problems, and the text it writes for a person goes
to the output. The output is a document of the editor's, so it is selected,
copied and searched as code is, and holds the last twenty thousand lines. A
program that reads gets the lines that are written under it.

The problems of both are one list. A thing said by both is there once, and when
the server reads the project, what `cargo` said of a file goes once that file
is saved: the server says it again if it is still so.

### Tests

What can be run of a file is found by its lines, and not by the server: the
marks are there while the project does not compile and before anything is
trusted. A line is only looked at for an attribute whose last name is `test`, a
`mod` and `fn main`, with how far in it is written for which module is in
which.

A mark becomes a command by what `cargo metadata` says: the package and the
target the file is of, and the test's name with the modules its path gives.
What became of each is read from what the tests write, which is the same in
every stable `rustc`, and is shown beside the code and in a list where those
that failed are first.

### Running

A project with a `Cargo.toml` is run by `cargo run`. The app that shows up with
the project's folder is attached to, as one from `byard dev` is. That needs
`App::inspect` in it; without that it runs all the same.

## Drawbacks

- `rust-analyzer` takes a gigabyte or more on a large workspace. It is another
  process, runs only with a Rust file in front and can be turned off.
- Tests that a macro writes have no mark. They run with all the others.

## Rationale and alternatives

- **A server in Iris's own process.** `rust-analyzer`'s crates have no stable
  interface, and one that failed would take the window with it.
- **A terminal in the panel.** It would run anything, and need its own drawing,
  its own keys and a shell. What is wanted of it here is `cargo`, whose output
  Iris can read, and turn into problems, places and tests.
- **Asking the server for the tests.** `rust-analyzer` gives them in messages of
  its own that are not in the protocol, and only once it has read the project.

## Unresolved questions

- A debugger, over the protocol the others use for it. It needs the editor to
  say where its gutter is pressed, and is a proposal of its own.
- Servers for other languages, which a plugin could name. What is here has a
  place for them.
