# RFC-0090: A debugger in Iris

- **Status:** Draft
- **Author(s):** Briany4717
- **Created:** 2026-12-25
- **Last updated:** 2026-12-25
- **Depends on:** RFC-0079 (the `CodeEditor` element), RFC-0089 (the Rust half of
  a project in Iris).
- **Extends:** Iris, and in the engine a document of the `CodeEditor`, which has
  pins now, and the element, which says when its gutter is pressed.

> **Placement:** `docs/rfcs/0090-a-debugger-in-iris.md`

---

## Summary

A program of the project is stopped where you say, and Iris shows the calls it is
in and what each of them knows. The debugger is one the computer has already,
`lldb-dap` or `gdb`, and is talked to by the protocol the other editors use for
it.

## Motivation

RFC-0089 left it out. A controller that gives a wrong value was looked into with
`println!`, or in another editor, which is what that proposal set out to end.

## Guide-level explanation

The guide's section *Rust* has *Looking inside a program*. In short: a press
beside a line has the program stop there, `Alt+F5` debugs it, `F10`, `F11` and
`Shift+F11` go on a step at a time, and the panel under the code has the rest.

## Reference-level explanation

### Which debugger

The one at `debugger.path` in the person's settings, or the first there is of
`lldb-dap`, `codelldb` and `gdb`; on macOS `lldb-dap` is the one of Xcode's
tools. Nothing is downloaded. A project cannot say which: like the language
server's, it is a program to run, and is the person's to choose. A project that is
not trusted is not debugged.

What shows Rust's values as they are written, a `Vec` with its items and a
`String` with its text, comes with the compiler. Iris asks `rustc` where, in the
project's folder, and tells the debugger, as `rust-lldb` and `rust-gdb` do.

### What is debugged

What Run runs, a test, or the tests of a module. `cargo` builds it (`build`, or
`test --no-run`), says which program came out of it, and the debugger runs that
one in the project's folder. Tests run one after another then, and what they write
is seen as they do. When what was asked for is more than one program, it is said
so and nothing is run.

What the program writes goes to the output, as when Run runs it, and an app that
shows up is attached to.

### Where it stops

A place to stop is a file, a line, whether it is on, and what has to be so for it
to stop, an expression in the debugger's own terms. They are kept with Iris's
data, by project: where somebody looks at a program is not part of it.

In a document that is open, each one is a **pin** of its text
(`code::Buffer::set_pins`): a line somebody marked, which goes with it as the
text is edited, and is gone when the line is deleted. They move with undo as with
any other change. What moved is told to the views with the rest of what is read of
the text after a pause, and written when the file is saved.

A line that is not one of the program's, a comment or a function nobody calls, is
shown empty once the debugger says so.

A panic stops it as well, before the program is taken apart, at the innermost
call that is the project's. `debugger.stop_on_panic` turns that off.

### What is shown

At each stop the threads are asked for, the calls the one that stopped is in, and
what the call that is shown knows: its arguments and its variables, and not the
globals nor the registers. The call that is shown is the innermost of the
project's; a stop deep in the standard library is shown where the project went in.

The values are a tree, and what is inside one is asked for when it is opened. What
was open is opened again at the next stop, so a step shows what it changed. What a
reference is to is opened without the step between. An expression that is watched
is worked out at every stop, and the pointer over a name in the code says what it
is now.

Every answer is of a stop, counted. One that comes when the program went on is
dropped, so steps faster than the debugger answers show nothing old.

### Names

A name in a debugger has the whole path of all that is in it. Iris shows
`alloc::vec::Vec<alloc::string::String>` as `Vec<String>`, and a function by its
type and its own name.

### The gutter

`gutter_tap(g) =>` on a `CodeEditor` is told the line beside which it was pressed.
An app that listens to it takes the press: the line is not selected then, unless
Shift is held, which goes on selecting. One that does not has the gutter it had.

## Drawbacks

- macOS asks for a password before it lets a program be debugged, unless its
  developer mode is on. It is the system's to ask, and Iris says that the program
  is starting until it is answered.
- A program built with little to debug (`debug = 0`, or `release`) stops at few
  lines or none. Iris does not change how the project is built.
- `gdb` speaks the protocol from its version 14.
- A program that reads what is typed to it reads nothing while it is debugged:
  the protocol gives it a terminal, which Iris has none of.

## Rationale and alternatives

- **A debugger of our own.** Reading what a compiler writes for debuggers, on
  three systems, is years of work that others have done.
- **`debugserver` and `gdb`'s own commands.** Each has a language of its own. The
  protocol is one for all, and is how the next debugger is had for free.
- **Stopping in byld.** A view is not run line by line. What it is made of, and
  its state, are in **Live** already.

## Unresolved questions

- Going to a program that runs already, which each system lets some people do and
  others not.
- Writing a value. The protocol has it, and `lldb` writes few of Rust's.
