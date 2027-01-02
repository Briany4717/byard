# Refraction Shell

A desktop shell whose apps are made of the shell. There is one surface a screen, and the
frame, the bar, the launcher and every app are drawn in it. An app has no window and no
ground of its own: what one looks at is loose pieces over the other programs, and what one
works with is a tab of the frame.

In a session of Hyprland, Sway, niri, KDE Plasma or another compositor with layer shell, from
the repository root:

```sh
cargo run --release -p refraction-shell
```

`Ctrl+C` in that terminal ends it. Another bar or dock you have running stays where it is, so
close it first if you want this one alone. The notifications come here only when no other
program receives them.

## What to try

The first time it says hello and asks how it should look. Escape leaves that, and Settings
shows it again from This computer.

1. Press the folder in the bar. Each folder and file is a piece, and the path comes out of the
   frame at the top.
2. Pull the name. The pieces follow it. Pull it into the bar and the app is put away.
3. Open another over it. What they both would cover, the one behind leaves.
4. Press a file twice. A text opens in Little Iris, a picture grows, and anything else opens
   in the program you have for it.
5. Press the mark at the top of the bar. Every app is round the sun of the wallpaper, and grows as
   the pointer comes near. Files are at the left and folders at the right, with their names. Write
   part of a name, an address, or `~/` and a folder, turn with the arrows or two fingers, or pull
   from the sun to something and let go.
6. Press the layers button of an app. It goes under your windows, onto the desktop.
7. Press `F11`, press its name twice, or pull it to the top edge: the app fills the screen, and
   its pieces are still loose. Pull the name to take it out.
8. In Wallpapers, turn the wheel over the cards. What is in the middle is at once behind, and
   Its hour and Its shape change the one in use.
9. In Settings, write a part of what you look for in the field at the top.
10. Pull the bar by where it has nothing, to another side of the screen. Everything comes out of
    the frame from its new place. The rest of the positions are in Settings, in Positions.
11. Press Super, or `F1`. Everything that is pressed shows its letter, and the letter presses it.
    The coloured ones also answer to Ctrl, at any time: `Ctrl W` puts an app away, `Ctrl F` finds.
12. Over an app, put two fingers apart on the touchpad to fill the screen with it, and together to
    take it back. A swipe of three does the same up and down, and to the sides it goes to what is
    before or after.

Hyprland is asked for Super, and for four fingers up (the launcher) and down (every app away, and
back), each time the shell starts. Settings has both in Shortcuts, with the list of all of them.
With another compositor, have it run these while the shell is up:

```sh
target/release/refraction-shell --call launcher
target/release/refraction-shell --call open files
target/release/refraction-shell --call keys
target/release/refraction-shell --call away
```

## What is in it

| File | What it is |
|------|------------|
| `src/desk.byd` | What the shell knows: the apps, where each one is and where a new one opens |
| `src/main.byd` | The surfaces: the wallpaper, one under the windows, one over them, and the room the frame takes |
| `src/frame.byd`, `bar.byd`, `panels.byd` | The frame with what comes out of it, its buttons and their panels |
| `src/parts.byd`, `controls.byd` | The piece everything is made of, and what goes in one |
| `src/app.byd` | An app: its name, its pieces and how they roll |
| `src/welcome.byd` | What it says the first time, and the good morning of every other |
| `src/look.byd`, `habit.byd` | What Settings changes, kept between runs |
| `src/keys.byd` | The letter of each thing, and who hears it |
| `src/places.byd` | On which side everything is, and what the frame takes of each |
| `src/windows.byd` | What Hyprland is asked for while it runs |
| `src/listener.byd` | What the system says, heard once for the whole shell |
| `src/launcher.byd`, `notes.byd`, `menus.byd` | The launcher, the notifications and the menus |
| `src/sunny.byd` | The sun of glass that is in the wallpaper and in the launcher, and its light |
| `src/files.byd`, `web.byd`, `iris.byd`, `music.byd`, `settings.byd`, `walls.byd` | One app each |
| `src/daily.byd` | Notes, the calculator, the clock, the calendar, the weather and mail |
| `src/media.byd` | Photos, videos, the camera and the recorder |
| `src/system.byd` | Programs, the terminal, the monitor, captures and passwords |
| `art`, `icons` | The pictures, and the lines of the buttons |

- **Files** follows your home directory as it changes. Renaming and new folders are `mv` and
  `mkdir`, and nothing is deleted: it goes to the trash with `gio`. It reads and writes only
  under your home directory.
- **Little Iris** keeps what you write between runs, saved or not. A file changes only when you
  press Save or `Ctrl+S`.
- **Settings** changes the real network, sound, Bluetooth, power and default programs of the
  computer. Windows and Keyboard ask the Hyprland that is running through `hyprctl`. Nothing
  is written to its configuration: the shell keeps what was chosen, asks again when it starts,
  and "As your file has it" forgets it. Without Hyprland both say so.
- **Keep the screen on** holds `systemd-inhibit` while the shell runs. It is for the program that
  turns the screen off to mind it, as `hypridle` does.
- **Wallpapers** draws its own landscapes, so they are sharp on any screen. Fifteen of them have
  a shape for each number, and the places go from day to night with the clock if one wants. It
  also takes the pictures of `~/Pictures`. With none of them, whatever you had before shows.
- **Music** is the player that started last, whichever program it is. With a remote cover, the
  picture is downloaded from where the player says it is.
- **Programs** finds and removes with `pacman`, in a terminal where it asks you. Nothing is
  installed by the shell itself.
- **Terminal** runs each line in `sh`. A program that draws the whole terminal needs a real one.
- **Monitor** reads `/proc` and `top`, and `nvidia-smi` where there is one.
- **Capture** uses `grim` and `slurp`, **Camera** `ffmpeg`, and **Recorder** `pw-record`.
- **Passwords** lists those of `pass`, which copies the one you ask for. None is read or shown.
- **Weather** asks open-meteo.com about the places you add.
- **Mail** writes a letter and hands it to your mail program. There is no inbox, because Byard
  has no service for one.
- **Videos** open in your player, and the line at the bottom works it from here.
- **Web** needs WPE WebKit 2.54 (`wpewebkit` on Arch). Without it the page stays empty and the
  rest works.

## How it is dressed

Each app has one of Byard's five lights, named in `desk.byd`. It is on the tab it has in the
frame, on what is chosen in it and on the piece it opens with. Pieces that say one thing, like
the rows of a list, are stacked as one: only the ends are round, and the chosen one is round
again.

The pictures of the apps, the folders, the files and the skies are in `art`, drawn by
`art/draw.py`. All of them are a solid body with a pane of glass over part of it, and what is
behind the pane shows through it moved and soft. That is where the name comes from. The light
of the launcher is there too, drawn by `art/beam.py`. The lines
inside a button are still Byard Icons, in `icons`.

## Why a list stops a press

Where the shell draws nothing, the press is for the program below. A list that rolls is the
exception: it takes the wheel over all of itself, and with it the presses between its pieces.
It is never higher than what is in it.

All the apps run in one process, so one that stops it stops the shell. `byard.toml` lists what
they may run, and `sh` is on that list for the terminal, so the list is no wall here.

## Without a desktop

```sh
cargo run -p byard-cli -- test examples/refraction_shell
cargo run -p byard-cli -- shot examples/refraction_shell --desktop examples/refraction_shell/scenes/desk.json \
    --screens DP-1:1600x900 --tap 28,96 --wait 1200 -o files.png
```
