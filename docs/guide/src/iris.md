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

A release also has Iris with an installer that brings `byard` and `byld-lsp`:
`iris-…-setup.exe` for Windows, which asks for no administrator, and `iris-…-gnu.deb` for
Debian and Ubuntu, installed with `sudo apt install ./iris-….deb`. When Iris does not open at
all, `trouble.txt` in [its data folder](#themes) says why.

With no project it opens a small window with the ones you had open, a folder to open and the
apps that run now. The project's own window takes its place, and **Close the project**, in the
menu under its name, brings the small one back.

**Create a project**, in the same window, asks for a name and shows the folder it would go in:
beside the last project you opened, or in `Byard` in your own folder if it is the first.
**Change** picks another. Choose what it begins as and it opens with its `main.byd` drawn:

- **A screen** has a view of yours in the window and two previews of it.
- **A list** has things to do, kept for the next time in a store.
- **Nothing yet** has the window and a word in it.

`byard new --starter` writes the same ones from a terminal.

The first project you open shows the first steps: five tips, one at a time, each beside what it is
about, and a question. One gives way to the next when you do what it says, or with **Next**, and
**Skip** puts them away for good. **First steps**, in the menu under the project's name, shows them again.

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

## The files of the project

Press a row of the project with the right button, or **+** over it, for what can be done there:

- **New file** asks for its name. One with no ending is a `.byd` file and begins with a view called
  as the file is: `card-list` writes `card-list.byd` with a `View CardList()`. A name with `/` in it
  goes through folders of its own, and one that is taken says so and writes nothing.
- **Rename** keeps the file open where you were, with its changes saved first. The `entry` of
  `byard.toml` follows when it is the one renamed, or is in a folder that is. The names of the views
  inside do not change.
- **Move to the trash** puts it in the system's trash, from where you can take it back.
- **Show in the file manager** opens the folder it is in.

They are in the search too, as **New file**, **New folder** and **Rename the file**.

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

### Language

Open **Appearance → Language** (**Apariencia → Idioma**) and choose **English** or **Español**.
The window changes immediately and your project stays open. **System** uses Spanish when your
computer's preferred language is Spanish and English otherwise. You can search for settings
and actions in either language, with or without accents. Source code and messages from external
tools stay in their original language.

### Settings file

Iris keeps your settings in one file, `settings.json`, in Iris's data, with the names Zed gives them, so a file of
Zed's works as it is: what Iris has nothing for is let be. Comments and a comma after the last are
fine. **Open the file** opens it in your editor, and a save there is followed at once. What does not
fit is said, by its name, and changes nothing.

```json
{
  "language": "system",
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

## Plugins

A plugin adds to Iris what your project needs: the colours of a language, snippets, a program of
yours at a key, or a whole panel. **Plugins**, in the list of actions, has the ones there are, and
adds one from a folder or from the address of a git repository.

**Make one** there writes a small plugin that works and opens it. It is a folder with a
`plugin.toml`, and each save shows in Iris at once:

```toml
id = "notes"
name = "Notes"

# A program, found in the list of actions or run with its keys.
[[action]]
id = "sort"
title = "Sort the lines"
run = ["sort"]
reads = "selection"  # or "file", or "nothing"
gives = "text"       # or "notice", or "nothing"
keys = "mod+alt+l"

# A view of src/, beside the attributes.
[[panel]]
id = "file"
title = "File"
view = "FilePanel"
```

- **Actions.** Each word of `run` goes to the program as it is, with no shell between. `{file}`,
  `{root}`, `{line}`, `{column}` and `{language}` are where the caret is, and `./tool` is a program
  in the plugin's folder. What it writes with `gives = "text"` takes the place of what it read, and
  one undo brings that back.
- **Themes** go in `themes/`, as Iris's or as Zed's.
- **Snippets** go in `snippets/`, a file for each language (`rust.json`), as VS Code's. They are in
  the completion list, and `Tab` goes from one place to the next. Your own, with no plugin, go in
  the `snippets` folder of Iris's data.
- **Languages** go in `languages/`, a file for each: its name, its extensions, its words and how its
  comments and strings are written.

```toml
name = "Lox"
extensions = ["lox"]
comment = "//"
strings = ['"']
keywords = "and class else for fun if or print return super this var while"
values = "true false nil"
calls = true     # a word before a ( is a function
blocks = true    # { and } indent
```

- **Panels** are written in byld. They are drawn with the theme you have on, `use iris` gives them
  the pieces Iris is made of (`iris.Action`, `iris.Section`, `iris.FieldBox`…), and
  `inject Editor as editor` is the file in front:

| Call | What it does |
| --- | --- |
| `editor.file()` | The file in front, each time it is another: its `path`, `name`, `language`, `line`, `column`, `lines`, `words` and `selection` |
| `editor.text()` | All its text |
| `editor.insert(text)` | Writes at the caret, in place of what is selected |
| `editor.rewrite(text)` | Makes it all the text of the file |
| `editor.open(path, line)` | Opens a file of the project |
| `editor.notify(text)` | Says something at the foot of the window |
| `editor.run(command, input)` | Runs one of the `programs` of `plugin.toml` |

A panel has `Json` and a `Store` of its own too, and `Http` and `System` when `plugin.toml` says
`network = true`.

A plugin runs nothing until you say so. What it asks for is written in **Plugins** as it is, such as
`run sort` or `use the network`, and **Let it** says yes to that and to nothing else: a new version
that runs another command asks again. A program you let run can do what any other of yours can, so
look at whose it is.

## Rust

An app with controllers has a half in Rust, and Iris opens that one too. A folder with only a
`Cargo.toml` is as good.

The first time, Iris asks whether you **trust the project**. To read a Rust project is to run its
build scripts and its macros, which can do whatever you can, so nothing of it runs until you say so.

**The code** is read by `rust-analyzer` (`rustup component add rust-analyzer` gets it):

| Keys | What they do |
| --- | --- |
| `Ctrl+Space` | Completes, with the `use` it needs |
| `Mod+.` | What can be changed here: an import, a `match` with its arms, a function out of a few lines |
| `F2` | Another name, everywhere |
| `Mod+B` | Where it is declared. `Mod+Shift+B` goes to its type and `Mod+Alt+B` to where a trait is implemented |
| `Alt+F7` | Where it is used, in the panel under the code |
| `Mod+Shift+I` | Reformats, as `rustfmt` does |

**`cargo`** is in the arrow beside Run: each program and example of the project, the tests, `check`,
`clippy`, `build`, `fmt` and `doc`. The panel under the code (`Mod+5`) has what they say, where
`Mod` and a press on a place goes to it, and a line to write to a program that reads.

- **Run** (`F5`) runs the program, and attaches to its window when the app has
  [`App::inspect`](rust-app.md).
- **Tests** have a mark beside them. Press it to run one, or the one beside the `mod` for all of
  them, and it says how it went. `Mod+F5` runs them all, and those that fail are first in the list,
  each with what it said. `Mod+Shift+F5` does the last thing again.
- **On saving**, the project is checked with `cargo check`. `rust.check` in the settings makes that
  `clippy`, or nothing.

### Looking inside a program

Press beside a line, or `F9` on it, and the program **stops** there. `Alt+F5` debugs what Run runs;
the menu of a test's mark, or **Debug it** beside one that failed, debugs that test. When it stops,
the panel under the code has the calls it is in and what each of them knows:

| Keys | What they do |
| --- | --- |
| `F10` | The next line, over the calls in it |
| `F11` | Into the call. `Shift+F11` goes out of the one it is in |
| `F5` | On, until the next stop |
| `F6` | Pauses it where it is |
| `Shift+F5` | Ends it |

- A value is opened to see what is in it, and stays open from one step to the next. Hold the pointer
  over a name in the code to see what it is now, and write an expression under the values to
  **watch** it.
- **Only when** something is so: write it beside the place in the panel's list, as `n == 3`.
- A **panic** stops it too, at the line of yours that led to it.

The debugger is one your computer has: Xcode's tools on macOS, `gdb` from its version 14 or
`lldb-dap` on Linux, LLVM's `lldb-dap` on Windows. `debugger.path` in the settings names another.
macOS asks for your password before it lets one program look inside another.

What `rust-analyzer` can be told goes in your settings, with the names Zed gives it:

```json
{
  "lsp": {
    "rust-analyzer": {
      "initialization_options": { "cargo": { "features": "all" } }
    }
  }
}
```

## Saying what you think

**Say what you think**, in the menu under the project's name, makes a page with your words, the
pictures you add and, if you leave them in, some numbers. The numbers are on the form as they are
written: Iris's version, your system, the memory it has and what went wrong inside it. The page is
one HTML file that you save where you want and give to whom you want.

Iris sends nothing. It counts how many times you run, save or search only if you say yes, in the
first steps, on that form or in **Settings** as **Count how I use Iris** (`telemetry.metrics`). The
counts are in `usage.json`, in Iris's own folder, and turning them off takes the file away.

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

## Checking Iris with a compiled interface

From the workspace root, build the CLI once and point the Iris build at that
binary. Use a CLI from the same revision as the platform host.

```sh
cargo build --locked -p byard-cli --bin byard-cli
export IRIS_AOT_CLI="$(pwd)/target/debug/byard-cli"
cargo check --locked -p iris --bin iris
```

If you set `CARGO_TARGET_DIR`, use its absolute path in place of
`$(pwd)/target`. On Windows the binary is `byard-cli.exe`.

With `IRIS_AOT_CLI` set, Cargo asks the CLI to emit the window module into
the build directory. The compiled interface uses Iris's controllers and
shared editor buffers. The designer still needs the compiler for projects
you open. Live translation reloads are unavailable in this mode. Run
`cargo run --locked -p iris --bin iris` to try the compiled interface.
Unset `IRIS_AOT_CLI` to return to the default build.
