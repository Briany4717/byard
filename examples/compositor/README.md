# Compositor

A Wayland compositor that is one Byard app. The windows of other programs are elements of it,
drawn by the same renderer as the bars over them, the dock and [Refraction
Shell](../refraction_shell), which is in the same process and not a program of its own. So a
panel's glass can bend the window that is behind it, and there is one of everything that a
shell and a compositor apart have twice.

It opens in a window of the session you are in and touches nothing else of it. From the
repository root:

```sh
cargo run --release -p compositor -- foot
```

What follows `--` is opened in it, a program for each word; quote one with arguments. Close
its window, or press `Ctrl+C` in that terminal, to end it with everything that is open inside.

From a console with no session (`Ctrl+Alt+F3` in most systems) it can be the session, and
take the screens, the keyboard and the mouse. That needs libseat, libinput, libudev and libgbm
to build, so it is asked for:

```sh
cargo run --release -p compositor --features console -- --super foot
```

`Ctrl+Alt+F1` to `F12` go to the other sessions, and `Ctrl+Alt+Backspace` ends this one. If a
program does not answer, pressing it again ends it at once.

With `--bare` the shell is left out, and the dock stays. To compare, the shell can then be one
more program of it:

```sh
cargo build --release -p refraction-shell
cargo run --release -p compositor -- --bare target/release/refraction-shell foot
```

## What to try

1. Press Terminal in the dock, or open a program with the shell's launcher. Both open here.
2. Pull the window by its bar to a side or a corner of the screen: it says where it would go.
   Put it behind the dock, which bends what the program draws.
3. Press the second button of its bar. Passing over each small picture shows on the screen
   where the window would be.
4. Press the grid: the windows split the screen. Pull one over another to choose the side it
   takes, or the line between two to give one more room.
5. Press the button after it: the window in use stays in the middle and the others wait small
   at a side, drawn as they are. Press one to change to it, or pull it to the
   middle to use both together.
6. Press the eye: all the windows, apart from each other, and the desktops over them. Pull a
   window to a desktop.

| Keys | What they do |
|------|--------------|
| `Alt+Tab`, `Alt+Shift+Tab` | The next window, or the one before |
| `Alt+Arrows` | The window at that side |
| `Alt+Shift+Arrows` | Take the window to that side |
| `Alt+Space` | What the window can do |
| `Alt+Q`, `Alt+H` | Close it, or put it away |
| `Alt+F`, `Alt+M` | Fill the screen, or the room that is left |
| `Alt+T`, `Alt+G` | Split the screen, or keep the others at a side. Again, and they float |
| `Alt+V`, `Alt+P` | Float this window alone, or keep it over the others |
| `Alt+R`, `Alt+E`, `Alt+Enter` | Turn the split, give all the same room, or give this one the most |
| `Alt+O` | All the windows |
| `Alt+1` to `9`, `Alt+Ctrl+Left` and `Right` | Go to a desktop |
| `Alt+Shift+1` to `9`, `Alt+N` | Send the window to a desktop, or add one |
| `Super` | The shell's letters, over its buttons and the dock's |

They begin with `Alt` because the session outside has `Super`. With `--super` first they begin
with `Super`, which is for a console.

## For a console

What is not said is chosen: the size each screen says it has, as often as it can, and larger
on a fine screen. Everything can be said in the environment:

| Variable | What it says | As in |
|----------|--------------|-------|
| `BYARD_SCREENS` | The screens from the left to the right, with the size, the rate and the scale of each, `vrr`, or `off` | `DP-1 3440x1440@165 x1.25 vrr, HDMI-A-1 off` |
| `BYARD_MOUSE` | `flat` for no acceleration, and how fast, from -1 to 1 | `flat -0.2` |
| `BYARD_CARD` | The graphics card, when it is not the one with the screens | `/dev/dri/card1` |
| `XKB_DEFAULT_LAYOUT` and the rest | The keyboard, when it is not the one that `localectl` says | `latam` |

The keys for the volume and the brightness run `wpctl`, `playerctl` and `brightnessctl`, and
`Print` saves a picture of the screens with `grim`.

## What is in it

| File | What it is |
|------|------------|
| `src/main.rs` | Starts the compositor, and gives the app its views |
| `src/main.byd` | What there is on each screen, from the back to the front |
| `src/keys.byd` | What the keys do |
| `src/window.byd` | What is round a window: its bar, its shadow and its sides |
| `src/actions.byd` | What a window can do, and the small pictures of it |
| `src/overview.byd` | All the windows and the desktops |
| `src/dock.byd` | The dock, and the panels of other programs |
| `src/desktop.byd` | Where each part of Refraction Shell goes |
| `src/shell`, `icons`, `art`, `assets` | Links to that example, as it is |

Windows, menus, the keyboard and the buffers are of
[`byard-compositor`](../../crates/byard-compositor), which any app can use to be a desktop.

## What is missing

- A pen moves the pointer and presses, and programs are not told how hard.
- The screens are not turned off by themselves. A program like `swayidle` can lock the session.
- A picture of the screen has the pointer that a program draws, and not the desktop's own.
