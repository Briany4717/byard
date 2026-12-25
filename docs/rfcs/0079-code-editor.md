# RFC-0079: A code editor element

- **Status:** Accepted
- **Author(s):** Briany4717
- **Created:** 2026-12-19
- **Last updated:** 2026-12-19
- **Depends on:** RFC-0005 (the intrinsic catalogue), RFC-0040 and RFC-0041 (text
  input, IME and the editing keys), RFC-0046 (resource budgets), RFC-0063 (an
  element's handlers), RFC-0069 (native and platform views), RFC-0071 (shortcuts),
  RFC-0077 (Iris, its channel to `byld-lsp`), RFC-0078 (canvas edits).

> **Placement:** `docs/rfcs/0079-code-editor.md`

---

## Summary

A new intrinsic, `CodeEditor`, edits a text document the app shares with it: a code
editor of the kind an IDE has, drawn by the engine, with a gutter, syntax colours,
sticky lines, marks under the code, find matches, a blinking caret and the editing an
IDE user expects (pairs, smart indentation, word and line motion, multi-line
selection, undo in sensible steps, the system clipboard, IME). The document lives in
Rust (`byard_compiler::code`), so the app's controllers read it, edit it and save it
while the view only draws it. Iris's Code mode is built on it: files are edited in
place, saved with Ctrl+S, shown as modified in their tabs, and given completion,
hover, diagnostics, go to declaration, signature help and formatting from `byld-lsp`
over the channel of RFC-0077.

## Motivation

Iris showed code read-only, as a list of `Text` lines: every change went through
the user's editor, and the IDE the owner wanted was not there. A `TextField` cannot
grow into a code editor: its value is a `var` string, rewritten whole on each key, so
a 20,000-line file would be copied on every keystroke; it has no gutter, no colours,
no marks; and its text belongs to the view, where a controller can neither save it
nor apply an edit the canvas made to it.

## Guide-level explanation

```byld
View Editor() {
    CodeEditor #[
        document: "src/main.byd",
        typo: t.code,
        syntax: (keyword: t.synKeyword, string: t.synString, comment: t.synComment),
        current_line: t.caretLine,
        selection: t.selection,
        sticky_lines: 5,
        caret(c) => status = "{c.line}:{c.column}",
        change(c) => dirty = c.modified,
    ]
}
```

The Rust half opens the document and shares the set of documents with the app:

```rust
let documents = Arc::new(Documents::new());
documents.open("src/main.byd", &text, Some(Arc::new(Byld)));
App::new(dir).share(Arc::clone(&documents));
```

The element draws the document named by `document:` and edits it as the user types.
The Rust half reads `documents.get(key)?.snapshot()` to save, and changes it with
`update`, which wakes the frame. The view hears `change`, `caret`, `scroll`,
`hover_at`, `navigate` (Ctrl/Cmd+click), `gutter_tap` (a press beside a line, which no
longer selects it then) and `text_input`; with `completing: true` the keys a completion list needs (arrows, page keys, Enter, Tab, Escape) go to its own
`key_down` instead of moving the caret.

The element exists only in builds with the `code-editor` feature of `byard`; without
it, `byard check` still knows it, and the interpreter reports it once and draws
nothing, so an app that does not edit code pays nothing in size.

## Reference-level explanation

### §1 The model

`byard_compiler::code`, behind the feature:

- `Text`: the lines as `Vec<String>`, the line ending detected (LF or CRLF) and kept;
  positions are `Pos { line, col }` with the column in bytes, always on a grapheme
  boundary. A change is `Change { start, old_end, new_end, old_text, new_text }`,
  invertible.
- `History`: steps of changes with the selection before and after. Typing joins the
  open step while it continues the same word, within one second, with the caret where
  the step left it; a deletion likewise; anything else seals the step. 1000 steps are
  kept. The step at the last save is remembered, so undoing back to it is unmodified
  again.
- `Buffer`: the text, the selection, the history, per-line metadata (the lexical
  colours, the semantic colours, the sticky headers), the marks, the find matches, the
  scroll and the editing operations: `type_text` (pairs, step-over, wrap a selection,
  closer outdent), `newline` (indentation, a block opened between braces), `indent`
  and `outdent` of lines, `backspace` and `delete` (by word with the modifier, pairs
  together, to the indent stop), motions, `copy`, `cut` (the line, without a
  selection) and `paste`, `press`, `drag_to`, `find`, `edit` (outside edits, one step)
  and `key`, which maps a key and its modifiers through `interp::edit::Keymap`, the
  same table `TextField` follows (RFC-0041).
- `Highlighter`: per-line lexing with a state carried from line to line (inside a
  block comment, a triple-quoted string, an interpolation). `Byld` uses the compiler's
  lexer with trivia and `highlight::token_kind`, so its colours are the ones
  `byard_compiler::highlight` gives a whole file. Lines are lexed lazily up to the
  last line drawn, and a change re-lexes from its first line until a line's end state
  is the one it had. Semantic colours (`set_semantic`) and sticky headers
  (`set_sticky`) are given by the app for a version and mapped through the changes
  made since; a changed line keeps its lexical colours until the next analysis.
- Marks (`Mark { start, end, severity, message }`), given for a version and mapped the
  same way, are drawn as squiggles, and the one under the pointer is told by
  `hover_at`.
- Pins (`Pin { id, line }`) fix something of the app's to a line, as a debugger's
  breakpoint is. They are not drawn: the app asks where they are by now (`pins`) and
  puts what it likes there. A pin goes when its line is deleted.

### §2 Documents

`Documents` holds `Document`s by key, each a `Mutex<Buffer>` with a version. `update`
runs a closure on the buffer and, when the version or what is drawn changed, wakes
the frame through the app's `Wake` (set by the interpreter the first time it draws
one) and notifies `wait`, so a worker thread follows the changes without polling.
`snapshot` gives `{ version, text, modified }`. The set is shared with
`App::share(Arc<Documents>)` and read by the interpreter from its shared values.

### §3 The element

Catalogued like any intrinsic: layout, decoration and text props, plus `document`
(required), `syntax` (a record of the eleven highlight kinds, checked as a palette),
`line_height`, `line_numbers`, `gutter`, `gutter_active`, `gutter_space`,
`current_line`, `selection`, `caret_color`, `found`, `found_current`, `error_color`,
`warning_color`, `info_color`, `scrollbar`, `sticky_lines`, `sticky_bg`, `read_only`,
`completing`, `focused` and `disabled`. Its events are those of §Guide. Events found
while painting are queued and fired after the paint, and what they write is drawn on
the next frame.

### §4 Drawing

Only the lines in view are lexed, shaped and drawn. A monospaced font with an ASCII
line places columns by arithmetic; anything else measures the prefix once and caches
the width by line and column. Each line draws its current-line band, find matches,
selection, runs of one colour (trimmed of spaces, clipped sideways), squiggles, the
IME preedit and the caret; the gutter draws numbers and the active one; up to
`sticky_lines` headers of the blocks the first visible line is in stay at the top
with a press taking you there; scroll bars are drawn and dragged. The caret blinks on
the engine's blink timer, which runs only while the editor has the focus: an idle,
unfocused editor arms nothing and wakes nothing.

### §5 Keys and focus

The editor claims, through a key filter, only the keys its buffer handles, so every
other chord reaches the app's shortcuts. It keeps Tab (indent); Ctrl+Tab and
Ctrl+Shift+Tab move the focus on. With `completing: true` the completion keys go to
its `key_down` and do nothing else. Ctrl+Alt with a letter is typing (AltGr) on
Windows and Linux layouts, as for `TextField`.

### §6 Language features over the channel

Channel 1.1 (RFC-0077 §8) adds `byld/irisOpen`, `byld/irisChange` and
`byld/irisClose` (Iris to the server: the whole text of a document Iris
edits itself, the ones the editor does not have open) and `byld/diagnostics` (the
server to Iris: `PublishDiagnosticsParams` of any document it knows), and lets
Iris send `textDocument/completion`, `hover`, `definition`, `signatureHelp` and
`formatting`, answered by the server's own handlers. A document the editor opens is
the editor's: its text replaces Iris's and is never shown as the editor's to
another Iris.

When no editor runs `byld-lsp` for the project, Iris starts one (beside its own
program, else on the `PATH`), playing its editor over its standard streams with
`Iris` as the client's name; the link knows it as its own and the status bar says
so. An editor's server that comes later is preferred, and Iris's stops.

### §7 Iris's buffers

Each file open in Code mode is a document. The buffers' thread waits for changes,
lets the typing pause (120 ms), then sends the text to the server, analyses it
(outline, previews, places, semantic colours, sticky headers) and tells the views and
the canvas. Ctrl+S writes the file atomically and marks the document saved; a
modified tab shows a leading asterisk; closing a tab or the project, or running the
app, saves what is modified. An edit the canvas makes to an open file goes into its
document as one step (RFC-0078 §1's edits through a `Sink` that owns the undo), so
Ctrl+Z in the code and the panel's undo walk one history. The canvas draws a modified
document's text before it is saved.

### §8 Budgets

`ci/budgets.toml [code_editor]`: a typed character taken and drawn within 16 ms in a
20,000-line file; that file opened and drawn within 60 ms; a steady idle frame
allocating no more than its handlers (17), the same for any lines shown and any file
size. Measured on 2026-12-19 in the debug build: 0.73 ms, 10.1 ms, 17.

## Drawbacks

- The interpreter grows by an element of about 1,500 lines, behind a feature.
- The model keeps lines as separate `String`s. A rope would make a change in a very
  long line cheaper; lines of code are short, and a line vector keeps the per-line
  metadata trivially aligned.
- Language features need a `byld-lsp` program. Without one Iris edits and colours
  code, and says nothing more.

## Rationale and alternatives

- A native view (RFC-0069) was weighed and rejected: its `RenderCtx` has no text
  shaping, no clipboard, no timers and no IME, all of which the interpreter already has
  for `TextField`; an element reuses them, takes part in focus and the shortcut table,
  and is testable headless with the interpreter's own harness.
- A `TextField` with more attributes: rejected in §Motivation.
- The language features in process (making `byld-lsp` a library Iris links): the
  editor's buffers would then have two analysers that can disagree, and the channel
  already carries the editor's text; one server answers both.

## Prior art

IntelliJ's editor (the gutter, sticky lines, find bar, Ctrl+B, Ctrl+P, word-wise
undo), VS Code's Monaco (a model separate from its view, decorations by version),
CodeMirror 6 (lazily computed syntax state per line, changes mapped through
positions), Zed (an editor element of the UI framework itself).

## Resolved questions

### Q1, an intrinsic or a native view?

**Question.** Where the editor lives decides what it can reuse.

**Options.** (a) a native view; (b) an interpreter intrinsic.

**Resolution: (b).** See §Rationale: text shaping, IME, the clipboard, the blink
timer, focus, the key routing of RFC-0071 and headless tests are the interpreter's
already.

### Q2, who owns the text?

**Question.** A view's `var`, or Rust?

**Options.** (a) a `var Str`; (b) a document in Rust, shared.

**Resolution: (b).** Saving, outside edits, analysis and undo are the controller's
work, and a 20,000-line string cannot be copied per keystroke.

### Q3, who owns a file's buffer when an editor is linked?

**Question.** Iris and the user's editor may both have the file open.

**Options.** (a) Iris always; (b) the editor always; (c) the editor when it has
the file open, Iris otherwise.

**Resolution: (c).** A file the editor has open opens from the editor's text; what
is typed in Iris goes to the editor as a workspace edit and lands in its buffer
and undo; the editor's changes come back as outside edits; saving is the editor's
(Ctrl+S in Iris says so). Iris owns everything else. Two owners of one buffer
would lose edits.

### Q4, how is undo grouped?

**Question.** Per character, per word, or per typing burst?

**Options.** (a) each change; (b) by word, with a pause or a caret move ending a
step; (c) by burst, as IntelliJ.

**Resolution: (b).** It is VS Code's and close enough to IntelliJ's to feel right,
and a mistaken undo loses one word, not a line.

### Q5, does the feature gate the catalogue too?

**Question.** Should `byard check` know `CodeEditor` without the feature?

**Options.** (a) no; (b) yes, the element is reported at run time.

**Resolution: (b).** A program means the same everywhere; only what a build can draw
differs, and the run-time error names the feature.

### Q6, what does Iris do without an editor?

**Question.** Language features came from the editor's server only.

**Options.** (a) none without an editor; (b) Iris starts `byld-lsp` itself.

**Resolution: (b).** The owner opens Iris alone. The server started is the same
program, on the same channel, so there is one path to test.

## Future possibilities

Multiple carets; folding; code actions and rename through the channel; a minimap;
completion icons by kind; a rope for very long lines.
