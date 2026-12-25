# RFC-0088: Plugins for Iris

- **Status:** Draft
- **Author(s):** Briany4717
- **Created:** 2026-12-24
- **Last updated:** 2026-12-24
- **Depends on:** RFC-0079 (the `CodeEditor` element), RFC-0086 (colours over a
  theme).
- **Extends:** Iris; `App` with `project_dir`, the interpreter with
  `set_theme_colors`, the editor's documents with snippets.

> **Placement:** `docs/rfcs/0088-plugins-for-iris.md`

---

## Summary

A plugin is a folder with a `plugin.toml`. It can bring themes, languages,
snippets, actions that run a program, and panels, which are views in byld shown
beside the attributes:

```toml
id = "notes"
name = "Notes"

[[action]]
id = "sort"
title = "Sort the lines"
run = ["sort"]
reads = "selection"
gives = "text"

[[panel]]
id = "file"
title = "File"
view = "FilePanel"
```

There is nothing to compile, each save shows in the window that is open, and no
program of a plugin runs until the person says yes to it.

## Motivation

Iris edits the files of a project, and a project has more than byld in it: a
language Iris has no colours for, a formatter of its own, a list of tasks. Each
of those is little work for who needs it and too much of it for Iris to have.

What most of them need is data and a program that is there already. What is left
is an interface, and Byard has a language for those, with reload, themes and
accessibility done. A plugin for a tool made with Byard should be written in it.

## Guide-level explanation

**Plugins**, in the list of actions, has the ones there are, with what each
brings and what it asks for. There one is added, from a folder or from the
address of a git repository, and put aside, updated or taken away. **Make one**
writes a small one that works and opens it.

A panel is a view. It has the theme `t` that Iris wears, the package `iris`,
with the pieces Iris itself is made of, and the controller `Editor`, which is
the file in front:

```byld
use iris

View FilePanel() {
    inject Theme as t
    inject Editor as editor

    iris.Action(label: "Write the date here", on_tap: {
        editor.insert(now().slice(0, 10)) err e => { editor.notify(e.message) }
    })
}
```

## Reference-level explanation

### 1. The folder

| What | Where |
| --- | --- |
| What it is, its actions and its panels | `plugin.toml` |
| Themes, as Iris's own or Zed's | `themes/*.toml`, `themes/*.json` |
| Languages | `languages/*.toml` |
| Snippets, as VS Code's and Zed's | `snippets/<language>.json` |
| Views and what they show | `src/*.byd` and any other file |

A field `plugin.toml` does not have is a mistake, told with its line: a word
that is not read is one its author believes in. A theme, a language or a file of
snippets that is wrong is told by its name, and the rest of the plugin works.

An installed one is in `plugins/` in Iris's data, in a folder with the name of
its `id`. One added from a folder is read where it is, which is how one is
written. Every folder is watched, also that of one whose `plugin.toml` has a
mistake, so mending it brings it back.

### 2. Languages

A language is a table: how comments and strings begin and end, its words, and
expressions for the rest. The colours are the kinds the theme has already. The
same file is what Iris's own languages are written in. It paints by lines, with
a state between them, and an expression can't go back over what it read, so a
line costs its length whatever the file says.

### 3. Actions

`run` is a program and what it is given, each a word. No shell reads them.
`{file}`, `{root}`, `{line}`, `{column}` and `{language}` are replaced inside of
a word, and a word stays one word whatever the file is called. A program that
begins with `./` is in the plugin's folder.

It reads what `reads` says (`nothing`, `selection` or `file`), and what it
writes is for what `gives` says: `nothing`, a `notice`, or the `text` that goes
where what was read is, as one edit that one undo takes back. One that fails
changes nothing and says what it wrote as its error. One that does not end is
ended, with what it started.

### 4. Panels

A panel is a program of its own inside of Iris. It has a thread, an interpreter
and a loop, as an app has, and its frame is drawn as part of Iris's. A panel
that is slow is slow alone, and what it does wrong it does in its own room: a
mistake in it is shown where the panel goes.

It is made when it is shown and ended when it is not. An edit keeps its state,
as in `byard dev`.

It takes the pointer, the wheel, the keys and the text while it has the focus,
except the keys that Iris has with `Mod`. Its tree of accessibility is part of
the window's.

What it reaches is `Json`, a `Store` of its own, and `Editor`:

| Call | What it does |
| --- | --- |
| `file()` | The file in front, again each time it is another: `path`, `name`, `language`, `line`, `column`, `lines`, `words`, `selection` |
| `text()` | All its text |
| `insert(text)` | Writes at the caret, in place of what is selected |
| `rewrite(text)` | Makes it all the text, as one edit |
| `open(path, line)` | Opens a file of the project |
| `notify(text)` | Says something at the foot of the window |
| `run(command, input)` | Runs one of the `programs` of `plugin.toml` |

With `network = true` it has `Http` and `System` too. They go together since an
address that is opened takes words out of the machine as a request does.

### 5. The yes

Themes, languages and snippets are data and need none. These wait for the person
to say yes in **Plugins**, where each is written as it is:

- `run jq -S .`, for an action, with every word it is given;
- `let its panels run git with any words`, for each of the `programs`;
- `use the network`.

The yes is to that text and to that plugin. A new version that runs another
command, or the same one with other words, asks again. Each kind has words of
its own and a word that could be read as two is between quotes, so that no two
that are different read the same.

A plugin has the yes under the name of its folder, and one whose `id` says
another name is not read. So none has what was let to another by calling itself
that. One that is being written may change its `id`, and begins again with
nothing let to it.

What this is not is a wall. A program that was let run does what any program of
the person can do, as in every editor. The yes says which one.

### 6. From a repository

The address is one that git fetches over a network (`https`, `ssh`, `git`). Those
that run a program (`ext::`) or read the disk are refused. It is fetched under
another name and is given its own once its `plugin.toml` was read. Nothing in it
runs by being installed, and an update only goes forward.

### 7. What the engine has for this

- `App::project_dir()` is the folder an app's views are read from.
- `Interpreter::set_theme_colors(light, dark)` writes the two maps of RFC-0086
  from outside, for a host whose program wears its colours.
- The editor's documents take a snippet: its text, with places that `Tab` goes
  through and that change together.

## Drawbacks

- A panel costs a thread and an interpreter while it is shown.
- The package `iris` is something plugins are written on, and a change to one of
  its pieces is a change for them.
- An action begins a process each time. For one that a person asks for by hand
  that is not felt; it would be for one that ran with each key.

## Rationale and alternatives

**WebAssembly**, as Zed has it. A program there is shut in, which is worth much,
and it needs a compiler, a target and an interface with each thing Iris can do.
What people write first (a theme, a language, some snippets, a command) would be
no better for it. It can come after this for what needs it, in the same folder
and with the same yes.

**JavaScript**, as VS Code has it. It is an engine larger than all of Iris, for
each window.

**A library loaded into Iris.** It would have to be built for each system and
each version, and a mistake in it would end Iris.

**Panels in a process each**, as `byard dev` runs an app. They would be shut in
better and would cost a start and tens of megabytes. The interpreter runs
nothing by itself: what a panel can do is what it is given.

## Prior art

Zed for languages and themes as files of their own, and its themes as they are.
VS Code for snippets, whose format is everybody's by now. Sublime Text and
TextMate for commands that read a selection and give back a text. Figma for
panels that are drawn with the pieces of the tool.

## Unresolved questions

- Language servers and debuggers from a plugin. They need what the cycle of Rust
  in Iris will have.
- A list to find plugins in.
