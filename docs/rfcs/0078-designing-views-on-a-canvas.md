# RFC-0078: Designing views on a canvas

- **Status:** Draft. It moves to Accepted when one spike has been run and its result
  written here: a throwaway test moves an element and changes a literal attribute in
  every `byld` sample of the guide (`docs/guide/src`, as
  `crates/byard-cli/tests/it/guide.rs` collects them) and in every example (`examples/*`
  and `crates/byard-cli/examples/*`), through the span edits of §1 and `fmt` on the
  edited lines, then applies the inverse edit and compares the bytes with the original.
  The status records how many files and edits ran, how many came back byte for byte, and
  every one that did not, with why.
- **Author(s):** Briany4717
- **Created:** 2026-12-17
- **Last updated:** 2026-12-19
- **Depends on:** RFC-0005 and RFC-0018 (the intrinsic catalogue), RFC-0016 (styles),
  RFC-0022 (the theme and its shape scale), RFC-0036 (anchors), RFC-0044 (the formatter
  and its comment rule), RFC-0062 (slots), RFC-0068 (keyed `for`), RFC-0069 (native and
  platform views), RFC-0077 (the source map, previews, editor integration).
- **Issues:** the Glowjar milestone: G04 (§1), G10 and G12 (§2, §3), G11 (§4).

> **Placement:** `docs/rfcs/0078-designing-views-on-a-canvas.md`

---

## Summary

Glowjar's canvas (RFC-0077) draws a view through a preview, and this RFC lets the
developer change the view there: select an element and change its properties, drag a
handle to change a padding, drag a `Button` from a palette into a `Row`, move, wrap,
unwrap, duplicate and delete. The `.byd` file stays the only source of truth. Every
gesture becomes a small text edit at the spans of the nodes it touches, followed by
`fmt` on the edited lines only, so every comment, blank line and line break outside the
edit stays as the author wrote it.

The canvas opens every file. What it cannot write back (a condition, an expression, a
loop header, a native view) is drawn, selectable and locked, and says why. The line
between canvas and code is drawn per construct, the way MATLAB App Designer draws it,
not per file, the way Qt Design Studio does.

## Motivation

- **Changing a padding is a loop of type, save, look.** `byard dev` reloads in
  milliseconds, but the developer still finds the number in the file, guesses a new
  one, and saves. Most visual changes are one number or one move, and the canvas can
  make them in the place they are seen.
- **The file must come back as it was written.** The AST drops comments, so a canvas
  that prints the file again from the AST loses them, and one that prints every line
  through the formatter loses the line breaks the author chose where `fmt` leaves a
  choice. RFC-0044 solved the same problem for `fmt` by working on tokens with trivia.
  The canvas needs the equivalent for structural edits.
- **A visual editor that hides code misleads, and one that refuses code is useless.**
  `ProductList` (`examples/inventory/src/products.byd`) has five `var`s, `let`s, a
  sort, ternaries and interpolated text; `StockBadge` is two `when` blocks; a list is a
  `for`. Qt Design Studio refuses `.ui.qml` files that hold JavaScript; App Designer
  greys out the parts it manages. Byard should open the file and lock only the parts it
  cannot write.
- **Structure is order, not position.** Byard lays out with taffy. There is no x and y
  to drop an element at, so a drop is an index in a container, as in MIT App
  Inventor's arrangements.

## Guide-level explanation

### Changing a property

Open `examples/inventory/src/parts.byd` in Glowjar. The canvas shows its previews.
Click the `Column` inside `Card`. The property panel lists its attributes, grouped as
layout, look, text and events, with the values the file gives:

```
View Card(content) {
    inject Theme as t
    Column #[bg: t.surfaceContainer, radius: 14, p: 16, gap: 10] {
        content
    }
}
```

Change `radius` from 14 to 18. The file now reads `radius: 18`, and nothing else in it
changed: not a space, not a comment. With an editor attached, the change is in the
editor's buffer, unsaved, and Ctrl+Z there takes it back.

Drag the gap handle between the `Column`'s children: the canvas shows the gap as it
moves, snapping to steps of 4 px and to the gaps the project already uses, and writes
`gap: 12` once, when the handle is released.

Pick `t.primary` for a colour that was a literal, and the file gets `t.primary`, not
its number.

### What is locked

Select the value `Text` in `Tile`:

```
Text(value) #[typo: t.headline, color: tone == 0 ? t.onSurface : tone]
```

`typo` is a theme token and can be picked from the theme's type styles. `color` is a
ternary: the panel shows its text, `tone == 0 ? t.onSurface : tone`, read only, with
**Open in editor**. The canvas cannot write an expression back, so it does not try.

Select a product row in `ProductList`. It is drawn once per item, from one template in
the file. The first item is the template and can be edited; the others are outlined as
copies of it, and an edit to the first changes every row on the canvas and the template
once in the file.

`StockBadge` is two `when` blocks. The branch the preview's values pick is drawn inside
a dashed outline labelled with its condition. A switch on the outline draws the other
branch, for the preview only; the file does not change.

Above the canvas, a strip lists what has no visual form: `ProductList`'s `var`s, its
`let`s and its `fn`, each a link to its line in the editor.

### Building structure

The palette lists the intrinsics (layout, text, input, media, shapes), the project's
own views and its packages' views. Drag a `Button` over a `Row`: a line between two of
the `Row`'s children shows where it will land. Drop it, and the file gets
`Button("Button")` at that index, formatted as the lines around it.

Select two siblings with Shift and choose **Wrap in Column**: the file gets a `Column`
around them. **Unwrap** takes it away again, and the bytes are back to what they were.
**Copy** puts the element on the clipboard as byld text, formatted, ready to paste into
the editor.

A move the canvas cannot write (into another file, or into the middle of an
expression) is refused before anything is written, with the reason under the pointer.

## Reference-level explanation

### 1. Edits by span, and the comment rule

Issue: G04.

**What the parser keeps.** Edits insert at places the AST does not record today. The
parser gains spans for them, and nothing else (no concrete syntax tree, Q1):

```rust
pub struct ElementNode {
    // ... unchanged ...
    /// Where each part of the element was written (RFC-0078 §1).
    pub parts: ElementParts,
}

pub struct ElementParts {
    pub name: Span,
    pub parens: Option<(Span, Span)>,  // `(` and `)` of the content
    pub attrs: Option<(Span, Span)>,   // `#[` and `]`
    pub body: Option<(Span, Span)>,    // `{` and `}`
    pub anchor: Option<Span>,          // `as name`
    pub action: Option<Span>,          // `=>`
}

pub struct Arg {
    // ... unchanged ...
    pub span: Span,                    // the whole argument, label included
}
```

`SpanEq` (`parser/span_eq.rs`) skips the new fields, as it skips every span, and its
destructuring without `..` makes that a compile error until it does. The derived
`PartialEq` compares them, as it compares every other span, which changes nothing for
hot reload: an edit already moves every span after it. The parser's cost is held by the
language benchmarks (`crates/byard-compiler/benches/language.rs`) under
`[bench] regression_percent`; the AST grows by 92 bytes an element (six spans, four
of them optional) and 8 an argument, and only the AST: nothing of it reaches the
lowered program or a frame.

**The module.** `byard_compiler::edit`, public, beside `fmt`. (The crate-private
`interp::edit` is RFC-0041's text-field editing and is unrelated; the paths differ.)

```rust
pub fn apply(source: &str, op: &EditOp) -> Result<Applied, EditError>;

pub struct Applied {
    pub edits: Vec<fmt::Edit>,     // non-overlapping, in source order
    pub undo: Vec<fmt::Edit>,      // the same ranges, with the bytes they replaced
    pub inverse: EditOp,           // the structural opposite (Q4)
    pub selection: ElementPath,    // where the edited element is afterwards
}
```

It returns text edits, `fmt::Edit { start, end, text }`, never a whole file, so the
language server can send them as one `WorkspaceEdit` and the editor applies them as one
undo step (RFC-0077 §8).

**The operations.** G04's list, and the four the canvas needs beyond it:

| `EditOp` | Writes |
|---|---|
| `SetAttr { element, name, value }` | replaces the value's span, or inserts `name: value` at the end of the attribute list, or adds `#[name: value]` after the content when there is no list |
| `RemoveAttr { element, name }` | removes the attribute and the comma it owns; removes `#[ ]` when it becomes empty |
| `SetContent { element, arg, value }` | replaces a positional or named argument's value (`Text("Products")`, a user view's `title:`), or appends a named one |
| `InsertChild { container, index, source }` | inserts a member at `index`, adding `{ }` when the element has none |
| `Remove { element }` | removes the element with the comments that travel with it |
| `MoveTo { element, container, index }` | a `Remove` and an `InsertChild` of the same text, as one edit |
| `Wrap { elements, with }` | puts `Row`, `Column` or `Box` around sibling elements |
| `Unwrap { element }` | replaces a container by its children |
| `AttachStyle { element, style }`, `DetachStyle` | adds or removes `..name` in the attribute list |
| `SetStyleProp { style, state, name, value }` | sets a property in a named `style { }`, in its `on <state>` block when `state` is given |
| `Duplicate { element }` | inserts a copy after it, with any `as name` anchor renamed (Q10) |
| `AddHandler { element, event }` | writes an empty handler (§2) |
| `InsertPreview { view, source }` | writes a `preview` block after the view (RFC-0077 §7) |

**Addressing.** An element is named by an `ElementRef { path, seen }`. `path` is the
view's name and the member indices from its body down to the element (G04's "view, then
child indices"); for an element in a slot block (RFC-0062), the slot is one step. `seen`
is the element's span as the caller last saw it. `apply` parses `source`, walks the
path, and compares the node's span with `seen`. If they differ, because the file
changed since the caller looked, the edit is refused with `EditError::Stale`, which
names the element as a person would ("the `Column` in `Card`, parts.byd line 6"), and
nothing is written (Q3). Nothing is guessed.

**Computing an edit.** On a parse of `source`:

1. Find the nodes, check `seen`.
2. Lex `source` with trivia (`lexer::lex_with_trivia`, the formatter's lexer) to find
   the comments that travel with each element moved or removed (below) and the token
   boundaries around each insertion.
3. Make the text change at those boundaries. An inserted element or attribute is
   written on one line, unformatted; step 5 lays it out.
4. Parse the result. A parse error here is a bug in the edit, returned as
   `EditError::Internal` with the operation; nothing is written.
5. Run `fmt::format_range` on the lines the change touched (the line of each insertion,
   the lines of a moved element at its new place, the lines of a wrapper and its
   children). The formatter lays those lines out by RFC-0044's rules and returns only
   the changes on them, so lines the edit did not touch keep their layout even when the
   file was never formatted. An element written on one line stays on one line when it
   still fits in 100 columns, which is RFC-0044's rule.
6. Check the result (§2, "Checked before written"). Then return the edits from the
   original source to the final text: the change of step 3 and the formatter's changes,
   merged into one list in source order.

`format_range` formats the whole file to compute its changes; that is a few
milliseconds for the largest example, once per gesture, in Glowjar, not in the app.

**The comment rule.** RFC-0044's rule is that a comment belongs to the token after it,
and a line comment at the end of a line stays at the end of that line. For an element,
that gives what travels with it when it moves, is copied, or is removed:

- the run of comment lines directly above its first line, with no blank line between
  them and it; and
- a line comment at the end of its last line.

Comments inside the element are inside its span and travel with it. Every other
comment stays where it was: a comment separated from the element by a blank line
belongs to the code around it, not to the element. Blank lines do not travel. When a
removal would leave two blank lines meeting, one is removed, the one the removed
element's lines followed, so that putting the element back restores both.

### 2. The editable subset

Issues: G10 (properties and layout), G12 (control flow and code-only parts).

**Selecting.** A click on the canvas picks the topmost element at the point from the
preview's frame record (RFC-0077 §3, §7); the tree and the editor's cursor follow it
(RFC-0077 §4). Every element is selectable, locked or not.

**The property panel.** For an intrinsic, the attributes its catalogue entry lists
(RFC-0005, RFC-0018); for a user view call, its parameters, from the language server's
signature data (RFC-0077 §8). Grouped as layout, look, text and events, each showing
the value the file writes, or the default, greyed, when the file writes none.

What each kind of value gets:

| Value in the file | On the canvas |
|---|---|
| A number literal | a number field that also changes by dragging its label |
| A string literal | a text field; a `Text`'s content is also edited in place by double click |
| A bool literal | a switch |
| An enum case (`align: center`) | a menu of the cases |
| A colour literal | a colour picker, the theme's colour tokens first; a literal stays in the form the file wrote it in (`#1E8E3E`, `0x0A140F`) |
| A theme token (`t.surfaceContainer`, `typo: t.headline`) | the theme's tokens of that kind; picking one writes the token |
| A tuple of literals (`p: (vertical: 24, horizontal: 28)`) | linked fields; changing one writes one number |
| No value | the default, and a field that writes the attribute when set |
| Any other expression | its text, read only, with **Open in editor** (§3) |

A tuple keeps its form: a padding written `p: 16` is shown as one field with a button
that splits it into `(vertical: 16, horizontal: 16)`, which is a separate edit. The
canvas never rewrites a form the author chose because a value changed.

**Handles.** On the selected element, the canvas draws handles for `p`, `m`, `gap`,
`width`, `height`, `grow` and `radius`. A spacing handle snaps to steps of 4 px and to
every value of that attribute the project's files already write; `radius` snaps to
the theme's shape scale (RFC-0022 §6: 0, 4, 8, 12, 16, 20, 28, 32, 48, and the
project's own `[theme.shape]`); holding Alt turns snapping off (Q8). While a handle is
dragged, the preview draws the new value through a preview-only override of that
attribute; nothing is written. On release, one `SetAttr` is written (Q9).

**Styles.** A named `style { }` (a `let look = style { ... }`) is edited the same way,
through `SetStyleProp`: select an element the style is spread into (`#[..look]`), and
the panel shows the style's properties beside the element's own, each marked with where
it is written. Its `on <state>` blocks are listed under it; a toggle draws the element
in that state (`hover`, `pressed`, `focused`, `disabled`, `selected`), by forcing the
state on the preview's interpreter, for the preview only. `AttachStyle` and
`DetachStyle` add and remove `..name`.

**Events.** Each event of the element (its `=> action`, an `on_tap:` or a user view's
`Fn` parameter) is listed. One with a handler shows the handler's text, read only, with
**Open in editor**. One without has **Add handler**, which writes an empty handler (a
`=> {}` for the primary action, `name: {}` for a `Fn()` parameter, `name: {|_| }` for
one that takes a value, in the lambda form the file already uses where it uses one)
and opens it in the editor. The canvas makes the handler; its body is code, as in App
Designer.

**Checked before written.** Every edit is checked before it is written: the edited
file is parsed and checked in memory, in the resolved program of its project, with the
other files as they are. An edit after which the file has an error it did not have
before is refused, with the error's message, and nothing is written (Q5). Glowjar keeps
the resolved program and checks only the edited file again, so this costs one file's
check, not the project's.

**Drawing before the editor answers.** Glowjar applies its edit to its own copy of the
document and redraws at once. If the editor refuses the `workspace/applyEdit` (its
version moved on), Glowjar drops its copy, takes the editor's text, redraws, and says
the edit was not made (Q11).

*As built (G10):* a click on a preview that is not live is picked by `PreviewCanvas`
itself, the topmost element of the cell's frame record under the pointer (Shift or the
platform's Mod key adds it to the selection, for G11), and the element under the pointer
is outlined as it moves. The selection is the cell and the element's key, so it stays on
its element across a save. The panel reads the element from the file as the frame was
drawn from it (each cell keeps the program it last lowered, whose sources its record's
spans are in), so a span always names the element the person sees, even while a save is
on its way; an edit then finds the node by its path in the file as it is now and makes
it only when the node there is still the same text, refusing otherwise (Q3), which for
two edits less than a redraw apart means the second waits for the first to be drawn. The
caret follows the selection, so the status bar's crumbs and the code beside the canvas in
Split mode show where it is written; the editor's own cursor follows with G16.

The panel is as the table above says, with these differences. A colour is a field that
takes `#1E8E3E` or `0x1E8E3E` (and keeps the file's form, with or without alpha), with a
swatch and a menu of the theme's colour tokens, each picked by name; there is no
hue-and-saturation picker yet. A number's label is dragged to change it a pixel at a
time, for a whole number (a width, a count) only, since a drag of one pixel means
nothing for an opacity. A token can be written only in a view that injects the theme,
through the name it gives it (`t.primary`); in one that does not, the panel says to add
`inject Theme as t` in the editor rather than adding it. An event's handler is listed,
locked, with its text; **Add handler** is G12's. A named `style { }`, its `on <state>`
blocks and the toggle that draws a state are not built: they need a `SetStyleProp`
change in the edit module and a way to force a state on the preview's interpreter, and
are left for a change of their own. The handles are G10's: `p`, `m`, `gap` (between the
first two children of a `Row` or a `Column`), `width`, `height` and `radius`, each when its
value is a number or unset; `grow` is set in its field, since a share of the free space
has no length to drag. The check before writing resolves the whole project
with the edited file in memory and compares its errors with the file's before, so an
edit is refused only for an error it adds; that is a project's check, not one file's,
about 25 ms on Stockroom in a debug build, well inside a gesture.

### 3. Locked parts, and how they are drawn

Issue: G12.

Every construct of a view body, and what the canvas does with it:

| Construct | Drawn | Editable | Reason shown when locked |
|---|---|---|---|
| Intrinsic or user view call | yes | its literal and token values, structure (§4) | |
| An attribute set by any other expression | its value | no | "set by an expression" |
| `when` and `match` | the branch the preview's values pick, in a dashed outline labelled with the condition | the members inside; not the condition | "the condition of a `when`" |
| `for` | every item; the first solid, the rest outlined as copies | the first item's members; not the header | "inside a `for` item: edit the first" |
| A `for` with no items in the preview | an empty outline labelled with the header | nothing | "this `for` has no items in this preview" |
| `var`, `let`, `fn`, `inject`, `provide`, `on change`, timers, shortcuts, lifecycle and measure members, `route` | not drawn; listed in the code strip | in the editor | |
| A file's `type`, `enum`, `const`, `fn` and `use` | not drawn; listed in the code strip | in the editor | |
| Canvas shapes, `Overlay` | drawn, selectable | no, in this version | "has its own editor, not in this version" |
| Native and platform views | RFC-0069 §11's placeholder | no | "drawn by Rust" |
| An element whose span is in a package | drawn | no | "in the package `<name>`" |

**`when` and `match`.** The outline's label is the condition's text. A switch on it
picks another branch (or another arm of a `match`); the canvas then draws that branch by
overriding the condition in the preview's interpreter, for the preview only, and the
file does not change (Q7). The members of the drawn branch are edited as any others.

**`for`.** All items share one template, so the canvas lets one item stand for it. The
first item is drawn solid and is editable; the others are outlined as copies and
locked, and selecting an element in one offers **Edit the first**, which selects the
same element in the first item. An edit changes the template once in the file and every
item on the canvas. The header (`for p in rows key p.id`) is code.

**User view calls.** A call's arguments are edited as attributes (above). Double click
enters the view: its file opens on the canvas, drawn through its own preview, or
through the arguments of the call that was entered from, with a breadcrumb of the views
entered. **Back** returns to the calling view with the same element selected.

**The code strip.** Above the canvas, the members of the view that have no visual form,
in written order, each with its first line, a link to it in the editor, and its value
when it has one in the preview (a `var`'s current value, a `let`'s).

**A file that does not parse.** The canvas keeps the last render that parsed, dimmed,
with the parse error over it, and refuses every edit until the file parses again; then
it redraws and restores the selection by key (RFC-0077 §2).

*As built (G12):* every element of a frame can be selected, and the panel says why one
is not edited, in the table's words: "in the package" and its name, "drawn by Rust" for
a native or platform view, "has its own editor, not in this version" for a `Canvas` or
an `Overlay`, and "inside a `for` item: edit the first" for an item after the first. Two
elements of a frame are the same member drawn twice when they have the same span and
are drawn in calls written at the same places, which is how the canvas tells a `for`'s
items apart from two uses of a view; **Edit the first** selects the same element in the
first item, and an edit there changes the template once.

The `when`s of the preview last pressed are listed in a small card that floats over the
canvas, each with its condition and three choices, **Condition**, **Then** and **Else**
(or **Neither** for a `when` with no `else`), so a `when` whose branch draws nothing can
still be switched. The drawn branch is outlined with a thin line in the keyword colour,
labelled `when` and its condition: a solid line, since a box's border has no dashes in
this version. A switch forces the branch in that cell's interpreter
(`Interpreter::force_when`, which opens the `when`'s guard on that branch so what it
binds stays up to date), keeps it across saves and restarts of the cell, and never
writes the file (Q7). A `match`'s arms are not switched yet.

A double click on the selection (on a handle too) enters the view the element is drawn
in, the view called by the previewed one: its file opens on the canvas, drawn through
its own previews, not through the arguments of the call it was entered from. A trail
under the canvas's bar names the files entered from, and **Back** opens the last one
and selects the element that was selected there, by its key. The Attributes panel
offers the same as **Enter**. The code strip is a folded row, **Code** and a count, that
opens to the file's declarations and each view's members with no visual form, each
opening its line in the editor; it does not show a `var`'s value yet. Events are listed
as the panel's last group: the primary action (`=>`) and written handlers locked with
their text, the rest with **Add handler**, which writes `name => {}` last in the
element's `#[ ]`, checked, and opens the editor there. A user view's `Fn` parameters
get no **Add handler** yet. The outlines drawn over a preview let the pointer through to
it (`interactive: false`); only the handles take it.

**Overflow marks.** Each frame a cell draws is checked for what it does not fit: a
`Text` whose box cuts it (it does not fit its box on one line and wrapped would be taller
than the box), and an element that reaches past its parent, or past the preview, by more
than half a pixel (the children of a `ScrollView`, an `Overlay` and a `ZStack` reach past
by design and are left out). The text is measured as layout measured it
(`Interpreter::measure_line`). Each mark is drawn in the theme's `bad` colour over the
part that does not fit, and the cell's label says how many, in every variant, so a
narrow phone or a large text shows its own. A button in the canvas's tools hides them.

### 4. Palette, drag and drop, wrap and unwrap

Issue: G11.

**The palette.** The intrinsics, grouped as layout (`Row`, `Column`, `Box`,
`ScrollView`, `Spacer`, ...), text, input, media and shapes, then the project's own
views, then each package's. A search field filters all of them. An inserted element
gets the minimum its catalogue entry requires and nothing more: `Text("Text")`,
`Button("Button")`. An `Image` has no meaningful default source, so dropping one first
asks for the asset, from the project's files, and writes its path. A user view
gets its required parameters, filled with values made from their types as a preview
without one is (RFC-0077 §7).

**Dropping.** The drop target is the innermost container under the pointer that can
take children. The index is found from the container's children in the preview's frame
record: along the container's main axis (from its computed taffy direction), the first
child whose centre is past the pointer. An insertion line is drawn at that place before
the drop. A container that has no `{ }` gets one. A drop on the tree pane works the same
way, by the tree's order.

**Moving.** By dragging, within a block, into another block of the same view, or out
of a `for`'s template. A move is refused, before anything is written and with the
reason under the pointer, when:

- the target is in another file or another view: the names in scope differ, and the
  element may read one that is not there ("moves across views are copy and paste");
- the target is inside an expression (an argument's value, a ternary);
- the element reads a name that is not in scope at the target, such as the item of the
  `for` it is leaving ("uses `p`, the item of this `for`");
- the element is locked by its own reason (§3).

**Wrap and unwrap.** **Wrap in** `Row`, `Column` or `Box` takes one element or several
siblings selected with Shift. Siblings that are not next to each other are gathered at
the first one's place, in their order, inside the wrapper: one edit. A new wrapper has
no attributes. **Unwrap** applies to an intrinsic container (`Row`, `Column`, `Box`,
`ScrollView`) with no action and no anchor that is used: its children take its place,
in order, and its attributes go with it, which the confirmation lists. Wrapping and then
unwrapping gives back the original bytes.

**Delete, duplicate, copy and paste.** Delete removes the element and the comments that
travel with it. Duplicate inserts a copy after it, its anchors renamed. Copy puts the
element's text on the system clipboard as byld, with its travelling comments, formatted
and indented from column 0, so pasting it in the editor gives code that checks where it
lands. Paste on the canvas parses the clipboard as members and inserts them at the
selection, like a drop.

**Checked.** Every structural edit goes through the check of §2 before it is written.

*As built (G11):* an entry is placed by picking it in the palette and clicking a
preview, not by dragging it there. A drag in byld stays with the element it began on,
so a palette row cannot learn where over a native view it is let go; a click on
`PreviewCanvas` can, and Shift keeps the entry picked for the next click. While an entry
is picked the canvas draws the insertion line and the target container under the
pointer, and a strip at the canvas's top says what will be placed. The main axis is
read from the container's kind (`Row` across, every other container down), not from
taffy, which the frame record does not carry. Entries that need a value the canvas
cannot make yet are listed and say why instead of being placed: `Image` (an asset),
`VectorIcon` (an icon), the inputs that bind a `var`, and `Canvas`. The asset picker
and the drop on the tree pane are left for later. A move is a drag of the selection on
a preview, past four pixels; a refused move or drop is reported in the same strip
rather than under the pointer. Unwrap applies at once, without listing the attributes
that go with the wrapper; Undo gives them back. The actions on the selection float
over the canvas beside the zoom, so a narrow canvas keeps its width. `Mod+D` duplicates;
Delete, `Mod+C` and `Mod+V` are the keys a focused text field takes, so the check warns
on them, and those three are buttons. **Extract view** makes a new view of the selected
elements, written after their view and its previews: the elements must be the same
tokens but for literals, each differing literal becomes a parameter named after the
attribute it was the value of (or `text`), and each element is replaced by a call that
passes its own values, keeping the comments above it. One edit, checked like the others.

## Drawbacks

- **Spans on the AST for one tool.** The parser keeps six more spans per element and
  one per argument, used only by the canvas. They are kept on the AST, not the running
  program, and the parse benchmark holds what they cost.
- **The canvas edits less than it shows.** Expressions, conditions and loop headers are
  code, and a developer who wants to edit them visually is sent to the editor. That is
  the trade every per-construct editor makes, and the alternative (writing expressions
  from a canvas) is a programming language in a property panel.
- **A move that needs a name the target lacks is refused.** Moving an element out of a
  `for` that reads the item is a real thing to want, and the canvas cannot do it without
  rewriting expressions.
- **One template for every item.** Editing the second row of a list edits every row.
  It is what the code says, but a designer may expect otherwise; the outlines and
  **Edit the first** are how the canvas says it.

## Rationale and alternatives

- **Print the file from the AST after each gesture.** Simple, and it loses every
  comment and every line break the author chose. RFC-0044 rejected it for `fmt` for the
  same reason.
- **A concrete syntax tree.** It would make every edit a tree operation and keep every
  byte. It is a second parser, or a rewrite of this one, for a set of edits that needs a
  dozen spans more than the AST has. Q1.
- **Generated sections, as App Designer does.** The tool owns some parts of the file
  and locks them. byld has no second file and no generated code; the person and the
  canvas write the same text.
- **Refuse files the canvas cannot fully edit, as Qt Design Studio does.** Every real
  view would be refused. Locking per construct opens all of them.
- **Absolute positions.** Byard has no absolute layout to write to. A drop is an index.

## Prior art

- **MATLAB App Designer.** The line drawn per construct: the tool's components and
  properties on one side, callback bodies on the other, the tool's parts greyed out in
  the code view. §3's table is that line for byld, with the reasons shown.
- **MIT App Inventor.** A palette, and drops into arrangements where a position is an
  order. No text round trip, which is the trade Byard does not take.
- **Qt Design Studio.** The `.ui.qml` file edited in place by the tool, with a list of
  types it refuses. Its refusal of whole files is what §3 avoids.
- **Xcode and SwiftUI.** The source as the only truth, the inspector and library writing
  modifiers into it, selectable mode highlighting the code of the picked element, and
  previews with variants. The closest to this design.
- **`gofmt` and `rustfmt`'s range formatting, and RFC-0044.** Format only the lines that
  changed so a tool's edit leaves the rest of the file as it was.
- **Roslyn's and rust-analyzer's syntax trees.** Lossless trees that make refactorings
  byte-exact. The model for a future byld CST if the canvas ever needs one (Q1).

## Resolved questions

### Q1, does the canvas need a concrete syntax tree

**Question.** Byte-exact structural edits are what concrete syntax trees are for. Does
byld need one before the canvas can edit files?

**Options.** (a) A lossless syntax tree beside the AST; (b) the AST with spans for the
places edits insert into, and the trivia lexer for comments and line breaks.

**Resolution: (b).** The operations of §1 touch an element, its attribute list, its
arguments, its children block and its anchor. Each of those already has a span or needs
one more, six for an element and one for an argument; everything between tokens
(comments and line breaks) is already available from `lex_with_trivia`, which the
formatter uses for the same reason. A second tree would be a second parser to keep in
step with the first for every language change, and the language is still changing
(`docs/language/roadmap.md`). If an operation ever needs more than spans can
give, the spike of the status block is where it shows, and a CST is the next step then.

### Q2, which comments travel with an element

**Question.** Moving or removing an element moves or removes some comments. Which ones?

**Options.** (a) None; (b) every comment between the previous element and this one;
(c) the run of comment lines directly above it, with no blank line between, and a line
comment at the end of its last line.

**Resolution: (c).** It is RFC-0044's rule (a comment belongs to the token after it; an
end-of-line comment stays on its line), so the canvas and the formatter agree about what
a comment is attached to. A comment separated by a blank line is about the code around
it (a section heading, a note on the next three elements) and stays. (a) leaves a
comment describing an element that is now somewhere else; (b) takes section headings
along with the first element under them.

### Q3, how an edit names its element, and what happens when the file has changed

**Question.** Between the moment the canvas shows an element and the moment the
developer drags it, the file may change in the editor. How does an edit find its
element, and what does it do if the file moved under it?

**Options.** (a) By byte span alone; (b) by path alone; (c) by path, checked against the
span the caller saw, refused on a mismatch; (d) by path, and guess the nearest match on
a mismatch.

**Resolution: (c).** The path finds the node in the current file; the span confirms it
is the node the person saw. A span alone (a) silently edits whatever is at those bytes
now. A path alone (b) edits the third child after someone inserted a new first child.
A guess (d) writes into the wrong place some of the time, which for a tool that edits
the person's source is worse than refusing. A refusal names the element and costs one
more click; the canvas has already redrawn from the new text by then (RFC-0077 §8), so
the second try works.

### Q4, what the inverse of an edit is, and how undo works

**Question.** Undo must restore the file exactly, and the round-trip test needs an
inverse to apply. Are they the same thing?

**Options.** (a) Undo replays the structural opposite (move back, remove what was
inserted); (b) undo puts back the bytes the edit replaced; (c) both, for different
purposes.

**Resolution: (c).** `Applied::undo` holds the replaced bytes for the ranges written, so
undo is exact on any file, formatted or not, and it is what Glowjar's own undo applies
when no editor is attached; with an editor attached, the editor's undo does the same.
`Applied::inverse` is the structural opposite (`MoveTo` back, `RemoveAttr` for an added
attribute, `Unwrap` for a `Wrap`), and on a file that is already formatted it gives back
the same bytes; that is what the spike and G04's round-trip test check, over every guide
sample and example, because it is the claim that the edits and the formatter agree. On a
file that was never formatted, the structural inverse formats the lines it touches,
which is the reason undo does not use it.

### Q5, does the canvas write an edit that leaves the file with an error

**Question.** A structural edit can make a file that does not check: a moved element
reads a name not in scope, a required argument is missing. Write it and show the error,
or refuse it?

**Options.** (a) Write, and let `byard check` report; (b) refuse before writing, with
the error.

**Resolution: (b).** A gesture is not typing: the person did not write the broken code
and cannot see it, and the canvas would then be stuck on a file it refuses to edit
(§3). Checking the edited file in memory costs one file's check. The person still can
write anything in the editor. An edit to a file that already has errors is refused only
for errors it adds.

### Q6, which item of a `for` is the template

**Question.** Every item of a `for` is drawn from one template. Which one does the
canvas let the person edit?

**Options.** (a) Any item, each edit going to the template; (b) the first item only,
the others outlined and locked; (c) none, the whole `for` locked.

**Resolution: (b).** An edit to any item (a) changes all of them, and seeing the fifth
row change the first is a surprise each time. Making the first item the one that is
edited, and drawing the others as copies with **Edit the first**, makes the shared
template visible before the edit, not after. (c) would lock the most common layout in
an app, the list row.

### Q7, how the canvas shows a `when` branch the preview's values do not pick

**Question.** `StockBadge` draws one of two `when` branches depending on its values.
How does the developer see and edit the other?

**Options.** (a) Edit the preview's arguments until the other branch is picked; (b)
override the condition for the preview only, from a switch on the outline; (c) draw
every branch at once.

**Resolution: (b).** The override is a value in Glowjar, held for that preview, not an
edit: the file does not change, and a reload keeps it. (a) asks the developer to know
which values pick which branch, which is what the canvas is supposed to show. (c) draws
a layout that never occurs, with both badges on top of each other.

### Q8, what a handle snaps to

**Question.** G10 asks for handles that snap "to the theme's spacing steps when it has
them". The theme has a shape scale and no spacing scale.

**Options.** (a) No snapping; (b) a fixed grid for spacing and the shape scale for
`radius`; (c) add spacing tokens to the theme first.

**Resolution: (b), steps of 4 px plus the values the project already uses.** The
theme's shape scale (RFC-0022 §6) is the steps for `radius`, including a project's own
shapes. For spacing there is no scale to read, and a fixed grid alone does not fit real
code: Stockroom's `gap`, `p` and `m` values are all even, and the most used of them
include `10` (thirteen times), `14`, `18` and `22`, none a multiple of 4. So a spacing
handle snaps to multiples of 4 and to every value that attribute already has in the
project's files, which makes the project's own rhythm the easiest thing to reach, and
Alt gives any value. Spacing tokens (c) are a theme change of
their own, with an RFC of their own; when the theme has them, handles snap to them and
write the token (see Future possibilities).

*As built (G10):* snapping is turned off with a magnet button in the Attributes panel,
not by holding Alt. The handles are byld views drawn over the preview, and byld's pointer
events carry no modifier keys; the magnet is also how Android Studio and Figma show it.
A value the handle snaps to is the nearest of the multiple of 4 nearest it and the
values the project writes, read with the lexer so a number in a string or a comment is
not one of them. `radius` snaps to RFC-0022's steps and the project's uniform shapes.
Any other number dragged by its label is a whole pixel.

### Q9, when a handle's drag is written

**Question.** A drag goes through dozens of values. Writing each one floods the editor's
undo and the language server.

**Options.** (a) Write every value; (b) write on release, draw the values in between
without writing.

**Resolution: (b).** One gesture, one edit, one undo step. The values in between are
drawn through a preview-only override of the attribute, which costs a redraw of the
preview per pointer move and no parse.

*As built (G10):* the values in between are drawn from a text the preview thread holds
in place of the file (`PreviewHost::draw_text`), the edit planned in memory and not
written; on release the edit is written through the editor and the text dropped. That is
a resolution of the project for each value drawn, not the "no parse" this resolution
named: an override of one attribute would need a hook in every attribute's evaluation,
and the text path is the one an editor's unsaved buffer takes anyway (G16). It costs
little in practice, because a drag snaps (a handle crosses a few values, not one per
pixel) and the preview thread folds the moves that arrive while it is busy into one. A
drag's calls are controller calls and may arrive out of order, so each names its
gesture: a move of a gesture already let go is dropped, and a release whose moves never
arrived writes where it was let go.

### Q10, what happens to an anchor when an element is duplicated

**Question.** `as name` (RFC-0036) names an element for overlays to anchor to. A copy
with the same name is an error.

**Options.** (a) Refuse to duplicate an anchored element; (b) drop the anchor on the
copy; (c) rename it on the copy.

**Resolution: (c), `name` to `name2` (or the next number free in the view).** An anchor
is part of what makes the element what it is; dropping it (b) silently changes the copy.
Refusing (a) blocks a common gesture for a detail the canvas can settle. Renaming is an
edit the developer can see and change.

### Q11, does the canvas wait for the editor before redrawing

**Question.** An edit goes to the editor through the language server and comes back as
a document change. Waiting for that round trip before redrawing costs a few
milliseconds and makes every drag feel late.

**Options.** (a) Wait for the editor's answer; (b) apply to Glowjar's own copy and
redraw at once, and take the editor's text if it refuses.

**Resolution: (b).** The editor refuses only when its document moved on since the edit
was computed (a stale version), which is rare and is then corrected from the editor's
text. In every other case, the edit Glowjar applied is the text the editor will hold.

## Future possibilities

- **Spacing tokens in the theme**, which the handles would snap to and write (Q8).
- **Editing canvas shapes and overlays** with editors of their own, in place of the lock
  of §3.
- **Expressions the canvas can write**: a ternary on a state (`on hover`) is a style
  state already; a common `cond ? a : b` could be edited as two values and a condition.
- **Moving across views**, with the names the element reads turned into parameters of
  the target view.
- **A byld concrete syntax tree** if an operation needs more than spans (Q1).
