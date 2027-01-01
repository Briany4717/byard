# RFC-0097: An app in a panel

- **Status:** Draft
- **Author(s):** Briany4717
- **Created:** 2027-01-01
- **Last updated:** 2027-01-01
- **Amends:** RFC-0039 (a native view may draw pieces of a frame), RFC-0009 (the last rows
  of the icon atlas are for icons that came from elsewhere).
- **Depends on:** RFC-0068 (surfaces), RFC-0070 (wakes and commands), RFC-0083 (`Processes`
  and what it allows).

---

## Summary

A native view, `AppView`, shows another Byard app where the element is. The app runs in a
process of its own, which has no window and no graphics card: what it draws goes to the
program around it, which draws it with its own. What happens over it goes back.

## Motivation

A shell for the desktop has apps of its own, a file manager or a player, drawn over its
panels. Written as views of the shell they share its thread and its state: one that stops
stops the bar, the launcher and the lock screen with it. Written as programs they cost the
memory of a driver, a device and their atlases each, and have windows of their own.

## Guide-level explanation

```byld
AppView #[grow: 1, src: "apps/notes", title(t) => name = t, ended(code) => open = false] as notes
```

The chapter on [the desktop](../guide/src/desktop.md#an-app-in-a-panel) says the rest.

## Reference-level explanation

### 1. Who does what

The program around it starts `byard --byard-inside <project>`, which is itself, or the
program `src` names with that one argument, and gives it an end of a socket as its standard
input. An app made with `App` and the feature `inside` needs no code for it: `App::run`
looks at the argument.

The app reads its project, runs its logic and lays out as ever. Where a window would take its
`RenderFrame` and encode it, the app writes it as bytes. It never asks for an instance of the
graphics library, so it does not load a driver.

### 2. What goes from one to the other

Each message is its length and what it says. The first one of the app is the version it
speaks, and one that says another is not shown.

| To the app | To the one around it |
|---|---|
| its size and scale | a drawing |
| the pointer, the wheel, keys, text and input methods | the pointer's shape and its caret |
| whether it is seen, and whether it has the keyboard | the title of its window |
| whether the system is dark, or asks for less motion | what it copies |
| that its drawing was taken | that it wants to paste |
| a texture that was lost | |
| what was on the clipboard | |

One drawing is on its way at a time: the next is written once the last was taken, and it is
of the last frame there is then. So an app that draws faster than the screen costs frames and
not memory, and its animations go at the pace of the screen it is on. A drawing with the same
bytes as the last is not sent.

What a program keeps is sent once: a face, the picture of an icon, a texture of a view. All
else is the frame.

### 3. How it is drawn

The bytes are checked as they are read: every index against what there is, every length
against the message, every number for being one. Then each pool goes into the frame of the
program around it, moved to where the element is, inside a clip of its size, in the order the
app drew it. There is no texture in between. A view's pipelines are those of Byard, and the
light, the blur and the corners are the same.

Icons are squares of an atlas that the app and the program around it fill apart. The last
eight rows of the second layer are left to those that come from elsewhere, 512 of them, and
each gets a square there. Two apps that show the same icon share it.

### 4. What it may do

An app of the same project, in a folder inside it, is part of it. Any other has to be in
`[desktop.processes] allow`, as a program does. An app runs as the person who runs the shell:
this separates failures, not permissions.

It reads the clipboard only through the one around it, and only for a paste.

### 5. Its end

When the element goes the socket is closed, which the app hears, and it has two seconds to
say goodbye. Then it and what it started are ended. If the program around it fails, the
kernel closes the socket by itself. When the app closes its window or ends, `ended` has its
code, and what it drew last stays as long as the element does.

One that stops answering is not waited for: nothing of the program around it waits on it.
What it drew last stays, where the pointer goes is not told any more once it has enough
unheard, and `restart()` ends it and starts another.

## What was measured

In a virtual machine with no graphics card, the memory of a process is that of its own pages
and its part of those it shares (PSS).

| A program, and a small app with a list and a field | Memory |
|---|---|
| The program alone | 138 MB |
| With four of the app in panels | 130 MB and 6 MB for each, 154 in all |
| With four of the app in windows of their own | 138 MB and 66 MB for each, 404 in all |

There is no driver of a real card in these numbers, and a window on one has its own cost. What
each app keeps of its own in a panel, which nobody shares, is 2 MB.

## Drawbacks

Two processes agree on the bytes of a frame, so an app has to be built with the Byard of the
one that shows it. Inside a project that is always so.

## Rationale and alternatives

- **A picture painted by the app and shown as a texture.** It is what RFC-0093 wants for apps
  nobody knows. Each app would have a device again, which is most of its memory, and without
  one, a copy of every pixel of every frame.
- **A `View` of the shell on another thread.** It would save the 6 MB of the process, and not
  help with a program that runs out of memory or calls `abort`.
- **The window of the app inside a panel.** It needs a compositor around it.

## Unresolved questions

- Only the first window of an app is shown. Menus and panels of its own are not.
- A platform view, a view with a shader of its own and a texture of another program are not
  sent, and the app says so once on its output.
- A screen reader is told that there is an app and its title, and not what is in it.
- Windows, where a socket cannot be a program's standard input.
