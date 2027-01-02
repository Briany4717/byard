# RFC-0095: A program in a terminal

- **Status:** Draft
- **Author(s):** Briany4717
- **Created:** 2027-01-01
- **Last updated:** 2027-01-01
- **Depends on:** RFC-0039 (native views), RFC-0070 (wakes and commands), RFC-0083
  (`Processes` and what it allows).

---

## Summary

A native view, `TerminalView`, runs a program with a terminal of its own and draws its screen. It
comes with the desktop's services, so `byard run` has it with no Rust in the project.

## Motivation

`Processes` gives a program a pipe. `ls` is happy with one. `vim`, `htop` and a shell that
completes what you type are not: they ask for a terminal, and draw on it. A shell for the
desktop with a terminal in it had to open another program's window.

## Guide-level explanation

```byld
TerminalView #[grow: 1, command: ["vim", path], exited(code) => open = false] as term
```

The chapter on [the desktop](../guide/src/desktop.md#terminal) says the rest.

## Reference-level explanation

### 1. Who does what

The bytes a program writes are read by `alacritty_terminal`, which keeps the grid, the
scrollback and the selection. What opens the terminal is ours: the way that crate has of its
own takes a thread for each and the program's `SIGCHLD`.

A session is one task on the pool controllers run on. It waits for the terminal to be
readable, for something typed, for the program to end, and for nothing else. What it reads
goes on the grid under a lock it lets go every 4 KiB, and the view is woken, once for all
that comes between two frames. So a program that floods costs frames and not memory, and the
key that stops it is not kept waiting.

### 2. What is drawn

The grid says which of its lines changed, and only those are read again. Of a line what is
kept is:

- the letters of one colour and weight, as one line of text with blanks over what is not
  theirs, unless the gap is wider than eight cells. A line of code in five colours is five
  runs and not thirty;
- boxes, for backgrounds and underlines and for the characters that are pieces of a drawing:
  lines, blocks and braille. They meet from cell to cell whatever the font, and a graph is a
  few hundred instances of one batch.

A letter that is not as wide as its cell, one of two cells or one from another font, goes
alone, so what follows it stays in its column.

This asked three things of native views, which are of use to any: to write text and measure
it, to raise the events they declare, and to know whether they are focused.

### 3. What it may run

What `[desktop.processes] allow` names. The person's shell is not an exception: who allows it
allows everything, and should write it down. A program cannot read the clipboard, and writes
on it only while its terminal has the keyboard. Pasted text cannot end the paste by itself.

### 4. Its end

When the element goes, the terminal is closed: the kernel tells the program, and so do we
(`SIGHUP`), to what runs in front too. One that stays has two seconds. If the whole shell
falls over the kernel does the first half by itself, which is why this needs none of the
watching `Processes` has.

## Drawbacks

`alacritty_terminal` brings crates of its own for what we do not use of it. They are compiled
and not linked.

## Rationale and alternatives

- **An element of `byard-core`.** It starts programs, which the core does not, and an app
  that wants none should not carry it. It is a feature of `byard-desktop`, `terminal`.
- **The window of another terminal inside a panel.** It needs a compositor of our own around
  it (RFC-0093), for a grid of letters.

## Unresolved questions

- Letters in italics: a `Text` has none yet.
- Pictures (sixel, the protocol of kitty).
- Windows, whose terminals wait on a thread each.
