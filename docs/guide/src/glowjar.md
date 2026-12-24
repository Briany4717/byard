# Designing and inspecting with Glowjar

Glowjar is Byard's design and inspection tool. It draws every preview of the file you have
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

Open its project with `byard jar` and switch the editor to the design canvas:

![Glowjar with the file above on its design canvas](glowjar/canvas.png)

Each preview is a cell on the canvas, drawn by the same engine as the app. A view with no
preview of its own, `Main` here, is drawn with values made up from the types of its
parameters, and its cell says "values made up". Save the file in your editor and the cells
are drawn again.

## Starting it

```sh
byard jar             # the project in this folder
byard jar shop/       # another project
byard jar --attach 4242
```

`byard jar` (also `byard glowjar`) starts the Glowjar that goes with your `byard`. It looks
next to `byard`, on your `PATH`, in cargo's `bin` folder and, on macOS, in `Applications`;
`BYARD_GLOWJAR` names one somewhere else. Before it starts one it asks its version, and a
Glowjar that speaks another version of the inspect protocol than this `byard`'s apps is
refused, with both versions named:

```text
/usr/local/bin/glowjar is Glowjar 0.1.0, which speaks inspect protocol 0.3; this byard's apps speak 1.2.
Install the Glowjar of this version with:

    cargo install glowjar --version 0.2.0-beta.1
```

When none is found, it prints the same command. The release archives have Glowjar for each
computer too; on Linux, `tar xzf glowjar-…-x86_64-unknown-linux-gnu.tar.gz -C ~/.local`
installs it with its launcher entry and icon.

## The canvas

The editor has three modes, as an IDE's has: the code, the canvas, and both side by side.
On the canvas:

- A preview wider than the canvas is drawn smaller, with its scale beside its name. The others
  keep their size. **1:1** shows them all at theirs, and **Zoom to fit** goes back.
- **Select** an element to see where it is written and what it is set to. The Attributes
  panel edits it, and the edit is written to the file, formatted, and checked first: a
  change that would not check is refused and nothing is written.
- **Drag** a handle to change a padding, a gap or a size. The previews follow while you drag;
  the file is written when you let go.
- **Double click** an element drawn by another view of yours to go into that view, with a
  trail back.
- An element that cannot be edited from the canvas says why: drawn by a package, by Rust or
  by an item of a `for` after the first, which **Edit the first** replaces.
- A preview with `when`s lists them, and **Condition**, **Then** and **Else** draw a branch
  in that preview without writing anything.
- Text cut by its box, and elements past their parent, are marked in red.

The **Variants** menu draws every preview in light and dark, or in one scheme, and at sizes
such as phone, tablet and desktop beside its own. **Show every variant** on one cell draws that
preview in all of them at once.

## Finding your way

**Search everywhere** (the magnifier in the toolbar) finds the project's files, the views and
previews its files declare, its theme's tokens and Glowjar's own actions by a few letters of
their names: `prodl` finds `ProductList`, and the letters it matched are drawn in the accent.
The tabs narrow it to one kind, Ctrl+Tab goes to the next tab, the arrows move through the
results and Enter opens one. `Mod+Shift+N` opens it on the files and `Mod+Shift+P` on the
actions.

**Recent locations** (the clock beside it, or `Mod+Shift+E`) lists the places the caret was at,
newest first, each with its lines around it and the view it is in. A place the canvas changed is
marked, and **Show changed only** lists those alone.

While the code scrolls, the lines that open the blocks the first line shown is inside, the
`View` and the elements around it, stay at the top of the code. A press on one goes to it.

## With your editor

When the project is open in an editor that runs `byld-lsp` (the VS Code extension or the
JetBrains plugin), Glowjar connects to the language server and the status bar names the editor:

- an edit made on the canvas to a file the editor has open goes into its buffer, as one step
  of the editor's undo, and is refused if the file changed meanwhile;
- the previews draw what you type before you save;
- moving the cursor in the editor selects the element written under it on the canvas;
- selecting an element on the canvas shows where it is written in the editor, without taking
  the focus from the canvas.

**Open in Glowjar** sits above each `View` and `preview` in the editor, and in its command
list. It opens the file at that line in Glowjar, beside its canvas, or starts Glowjar when it
is not running. Set `byld.glowjar.path` in the editor's settings when Glowjar is not on your
`PATH`.

## Inside a running app

An app started with `byard dev`, or built with Byard's `inspect` feature and with
`App::inspect(true)`, lists itself where Glowjar finds it. Open the **Live** tool window, pick the app and
**Attach**:

![Glowjar attached to a running app, its elements in the Live tool window](glowjar/live.png)

The tree is the app's elements as they are now, each under the view that drew it. Select one
and the app outlines it in its own window; **Pick an element in the app** does the opposite,
and **Open in editor** goes to where it is written. A view's `var`s are listed with its
attributes, and writing one changes the running app. **Show the calls** lists the calls the
app makes to its controllers, with what they answered. An app nobody is attached to pays one
check per frame for being inspectable.

The pictures on this page are taken by the same renderer as `byard shot`, from the sample at
the top, so they change when Glowjar does.
