# Designing and inspecting with Iris

Iris is Byard's design and inspection tool. It draws every preview of the file you have
open, lets you change a view by selecting what it draws, and looks inside an app while it
runs. It is a Byard app itself, and it reads the same files you write.

Take a file with a view and two previews:

```byld
View Main() {
    Badge(label: "New", count: 3)
}

View Badge(label: Str, count: Int = 0) {
    Row #[gap: 8, p: (horizontal: 12, vertical: 8), bg: 0x1E1E2A, radius: 8] {
        Text(label) #[color: 0xFFFFFF, size: 15]
        Text("{count}") #[color: 0xFFC03A, size: 15]
    }
}

preview "one" #[size: (200, 56)] { Badge(label: "New", count: 1) }

preview "many, dark" #[size: (200, 56), scheme: dark] {
    Badge(label: "Messages", count: 128)
}
```

Open its project with `byard iris` and press **Design**, over the file:

![Iris with the file above on its design canvas](iris/canvas.png)

Each preview is a cell on the canvas, drawn by the same engine as the app. A view with no
preview of its own, `Main` here, is drawn with values made up from the types of its
parameters, and says so; **Write preview** writes one in the file with those values. Save the
file in your editor and the cells are drawn again.

## Starting it

```sh
byard iris             # the project in this folder
byard iris shop/       # another project
byard iris --attach 4242
```

`byard iris` starts the Iris that goes with your `byard`. It looks
next to `byard`, on your `PATH`, in cargo's `bin` folder and, on macOS, in `Applications`;
`BYARD_IRIS` names one somewhere else. Before it starts one it asks its version, and an
Iris that speaks another version of the inspect protocol than this `byard`'s apps is
refused, with both versions named:

```text
/usr/local/bin/iris is Iris 0.1.0, which speaks inspect protocol 0.3; this byard's apps speak 1.2.
Install the Iris of this version with:

    cargo install iris --version 0.2.0-beta.1
```

When none is found, it prints the same command. The release archives have Iris for each
computer too; on Linux, `tar xzf iris-…-x86_64-unknown-linux-gnu.tar.gz -C ~/.local`
installs it with its launcher entry and icon.

With no project it opens a small window with the ones you had open, a folder to open and the
apps that run now. The project's own window takes its place, and **Close the project**, in the
menu under its name, brings the small one back.

## The canvas

A file is shown as its **Design**, the canvas, as its **Code**, or as both in **Split**. On the
canvas:

- A preview wider than the canvas is drawn smaller, with its scale beside its name. The others
  keep their size. **Fit**, in the bar at the bottom, shows them all at their size, and pressed
  again fits them.
- **Select** an element to see where it is written and what it is set to. **Attributes**, at the
  right, edits it, and the edit is written to the file, formatted, and checked first: a
  change that would not check is refused and nothing is written.
- **Undo** with `Mod+Z` takes back the last thing you did, on the canvas or typed in the code, in
  the order you did them. `Mod+Shift+Z` does it again.
- **Add** an element from the bar at the bottom: pick `Row`, `Text` or anything under **More**, your
  own views first, and press where it goes.
- **Drag** a handle to change a padding, a gap or a size. The previews follow while you drag;
  the file is written when you let go.
- **Double click** an element drawn by another view of yours to go into that view, with a
  trail back.
- An element that cannot be edited from the canvas says why: drawn by a package, by Rust or
  by an item of a `for` after the first, which **Edit the first** replaces.
- An element under a `when` lists its branches at the right, and **As it is**, **Then** and
  **Else** draw one in that preview without writing anything.
- Text cut by its box, and elements past their parent, are marked in red.

**Light** and **Dark** draw every preview in that scheme, or side by side in both, and the
button beside them at sizes such as phone, tablet and desktop beside its own.

## Finding your way

**Search** (the field at the top, or `Mod+K`) finds the project's files, the views and
previews its files declare, its theme's tokens and Iris's own actions by a few letters of
their names: `prodl` finds `ProductList`, and the letters it matched are drawn in the accent.
The tabs narrow it to one kind, Ctrl+Tab goes to the next tab, the arrows move through the
results and Enter opens one. `Mod+Shift+N` opens it on the files and `Mod+Shift+P` on the
actions.

**Recent locations** (`Mod+Shift+E`) lists the places the caret was at,
newest first, each with its lines around it and the view it is in. A place the canvas changed is
marked, and **Show changed only** lists those alone.

While the code scrolls, the lines that open the blocks the first line shown is inside, the
`View` and the elements around it, stay at the top of the code. A press on one goes to it.

## Files that change outside of Iris

Iris follows the project's folder. When you check out another branch, run a formatter or save
from another editor, the tree, the branch, the problems and the files you have open show what
is there now, and undo takes a file back to what it said before.

A file with changes you have not saved keeps them. When you save it, Iris asks whether to keep
your text or to take the one on disk.

`Mod+Alt+T` opens the file you closed last.

## Themes

**Choose a theme**, in the list of actions and in **Settings**, opens a panel beside the window.
The arrows try each theme on, and so does a name you type; Enter or a press keeps it, and Escape
goes back to the one you had. Iris keeps one theme for the light and one for the dark, and
**Theme** in the settings says which is shown: always one of them, or the one your system asks
for, which changes with it.

Iris comes with its own look in several forms, one of high contrast among them, and with
Catppuccin, Dracula, Everforest, Gruvbox, Nord, One, Rosé Pine, Solarized and Tokyo Night.

To make one, press **Copy this one**. Iris writes a file with the colours you are seeing, opens it
in your editor, and shows each change when you save it. Your themes are in the `themes` folder of
Iris's data (`~/Library/Application Support/dev.byard.iris` on macOS, `~/.local/share/dev.byard.iris`
on Linux, `%APPDATA%\byard\dev.byard.iris\data` on Windows), one file each:

```toml
name = "Fjord"
by = "You"

[dark]
ground = "#0F1A1F"  # the window
sheet = "#16242B"   # what the work is on
ink = "#DCE7EA"     # what is read
accent = "#4FB6C6"  # what is chosen, and Run

[dark.code]
keyword = "#E0A3C8"
```

Those four colours are all a look needs. The rest are mixed from them so that they can be read, and
you write the ones you want otherwise: the copy has every name, with what each is for. A file may
have a `[dark]` look, a `[light]` one or both. When something in it is wrong, the panel says what
and where.

A theme made for Zed works too: put its `.json` file in the folder.

## Settings

`Mod+,` opens them. Every setting is there, in sections, and the field at the top finds one by
any word of it. A change is in effect and kept as you make it, and the arrow beside what you
changed puts it back.

They are in one file, `settings.json`, in Iris's data, with the names Zed gives them, so a file of
Zed's works as it is: what Iris has nothing for is let be. Comments and a comma after the last are
fine. **Open the file** opens it in your editor, and a save there is followed at once. What does not
fit is said, by its name, and changes nothing.

```json
{
  "buffer_font_size": 15,
  "theme": { "mode": "system", "light": "Iris", "dark": "Nord" },
  "autosave": "on_focus_change",
  "keymap": { "files": "mod+p" },
  // For the files of one language.
  "languages": { "TOML": { "tab_size": 2 } }
}
```

A project may have its own in `.iris/settings.json`, which go over yours while it is open. Keep the
file with the project and everybody has them. **Only for this project** writes the first one, and a
setting it changes says so in the panel. The keys, and the command that opens your other editor, are
read from your own file alone, since a project may come from anybody.

- **Keys.** Press the keys of an action in the panel, then the ones you want. Two actions with the
  same keys are told. Delete takes them away.
- **Saving.** Iris saves when you say, a while after you type, or as you go to another file or
  another window. It can take the spaces off the end of a line, end the file with a new line and
  reformat it as it saves.
- **What you did not save** is there the next time you open the project, also when Iris was closed
  with no warning. With that off, quitting asks what to do with it.
- **The code**: its font, the caret, numbers counted from it, guides, brackets coloured by depth,
  spaces, lines at a column, long lines wrapped, a small picture of the file at its side, what
  closes and indents by itself.
- **The window**: which side each panel is on, how the project is listed and in what order, what the
  tabs show and how many there are, one tab for the files you only look at, and the status line.

Zed's settings for what Iris does not have, such as calls, AI, remote projects, notebooks, Vim's
keys, several carets and folding, do nothing here.

## With your editor

When the project is open in an editor that runs `byld-lsp` (the VS Code extension or the
JetBrains plugin), Iris connects to the language server and the status bar names the editor:

- an edit made on the canvas to a file the editor has open goes into its buffer, as one step
  of the editor's undo, and is refused if the file changed meanwhile;
- the previews draw what you type before you save;
- moving the cursor in the editor selects the element written under it on the canvas;
- selecting an element on the canvas shows where it is written in the editor, without taking
  the focus from the canvas.

**Open in Iris** sits above each `View` and `preview` in the editor, and in its command
list. It opens the file at that line in Iris, beside its canvas, or starts Iris when it
is not running. Set `byld.iris.path` in the editor's settings when Iris is not on your
`PATH`.

## Inside a running app

An app started with `byard dev`, or built with Byard's `inspect` feature and with
`App::inspect(true)`, lists itself where Iris finds it. Open **Live**, at the right, and **Attach** to
the app. **Run** starts the project's own and attaches to it:

![Iris attached to a running app, its elements at the right](iris/live.png)

The tree is the app's elements as they are now, each under the view that drew it. Select one
and the app outlines it in its own window; **Pick an element in the app** does the opposite,
and **Open in editor** goes to where it is written. A view's `var`s are listed with its
attributes, and writing one changes the running app. **Frames** charts the work of each frame
against its budget, and **Calls** lists the calls the
app makes to its controllers, with what they answered. An app nobody is attached to pays one
check per frame for being inspectable.

The pictures on this page are taken by the same renderer as `byard shot`, from the sample at
the top, so they change when Iris does.
