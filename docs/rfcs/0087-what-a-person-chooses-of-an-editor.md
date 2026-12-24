# RFC-0087: What a person chooses of an editor

- **Status:** Draft
- **Author(s):** Briany4717
- **Created:** 2026-12-24
- **Last updated:** 2026-12-24
- **Depends on:** RFC-0079 (the `CodeEditor` element).
- **Extends:** the attributes and events of `CodeEditor`, the settings of its
  documents, the built-in `window`, `shortcut` and `font`.

> **Placement:** `docs/rfcs/0087-what-a-person-chooses-of-an-editor.md`

---

## Summary

Everybody who writes code has an opinion about the caret, the numbers, the
spaces and the long lines. A `CodeEditor` takes each of those as an attribute,
and a document takes how it is typed in as a setting:

```byld
CodeEditor #[
    document: desk.docKey,
    caret_shape: prefs.caretShape,
    relative_numbers: prefs.relative,
    wrap_lines: prefs.wrap ? edge : none,
    guides: t.line,
    minimap: 80,
    zoom(step) => size = (size + step).clamp(8, 32),
]
```

Nothing here changes how an editor with none of them looks or feels.

## Motivation

RFC-0079 made an editor with one way to be. An app around it can only offer the
size of the letter and the colours, and what it cannot offer it cannot add: the
rows a long line is cut in, the guides of the indentation and where the wheel
stops are all inside of the element.

## Reference-level explanation

### 1. How it looks

| Attribute | Takes | When it is not there |
|---|---|---|
| `relative_numbers` | `Bool`: the lines are counted from the caret's | `false` |
| `number_digits` | `Int`: the digits the numbers have room for at least | `2` |
| `gutter_line` | `Color`: a band behind the number of the caret's line | none |
| `caret_shape` | `bar`, `block`, `underline`, `hollow` | `bar` |
| `caret_blink` | `Bool` | `true` |
| `caret_glide` | `Bool`: it goes from one place to the next | `false` |
| `guides` | `Color`: a line at each level of the indentation | none |
| `guide_active` | `Color`: the line of the block the caret is in | `guides` |
| `guide_width`, `guide_active_width` | `Float` | `1` |
| `guide_colors` | `List<Color>`: a colour for each level, round and round | none |
| `bracket_colors` | `List<Color>`: the same for brackets, by how many are open | none |
| `whitespace` | `none`, `selection`, `trailing`, `boundary`, `all` | `none` |
| `whitespace_color` | `Color` | `gutter` |
| `space_mark`, `tab_mark` | `Str`: what is drawn for each | a dot, an arrow |
| `rulers` | `List<Int>`: a line at each of these columns | none |
| `ruler_color` | `Color` | `guides` |
| `selection_radius` | `Float`: the corners of what is selected | `0` |
| `same` | `Color`: the other places with the text that is selected | none |
| `marks` | `none`, `error`, `warning`, `info`: the least serious one drawn | `info` |
| `mark_text` | `Bool`: a mark's message after its line | `false` |
| `minimap` | `Int`: a small picture of the code, of that many columns | `0` |

A word may be a value as well: `caret_shape: prefs.caretShape` reads the text
`"block"`. A text that is none of the words is as if there were no attribute, since
it comes from a file somebody wrote by hand.

`boundary` draws every space but one alone between two words. The brackets of a
text or a comment have no colour of their own and are not counted.

### 2. How it scrolls

| Attribute | Takes | When it is not there |
|---|---|---|
| `scroll_past` | `none`, `margin`, `page`: how far past the last line | a third of the view |
| `margin_lines`, `margin_columns` | `Int`: what is kept in sight round the caret | `1`, `4` |
| `scroll_speed`, `scroll_speed_alt` | `Float`: what the wheel says, times this; the second with Alt held | `1` |
| `scrollbar_shown` | `always`, `auto`, `never` | `always` |
| `scrollbar_marks` | a list of `"found"`, `"caret"`, `"error"`, `"warning"`, `"info"` | none |

`auto` draws the bars while the pointer is over the editor. A mark is a short line
beside the bar at the height its line has in the document. The most serious
problem named is the least that is marked.

### 3. Long lines

| Attribute | Takes | When it is not there |
|---|---|---|
| `wrap_lines` | `none`, `edge`, `column`, `bounded` | `none` |
| `wrap_column` | `Int`: the column of `column` and `bounded` | `100` |
| `wrap_indent` | `none`, `same`, `more`: how far in the next rows begin | `same` |

A line is cut after a space where it can be, and between any two characters where
it cannot. Up, Down and the pages go by rows. The number of a line is beside its
first row.

The rows of a document are its own, in a table of where each line is cut. Typing
cuts one line again, and a paste the lines it brought, so a document of a hundred
thousand lines costs what one line does.

What an app draws at the height of a line can no longer be told from the line's
number. `place_lines` is a list of lines, from 1, and the value of `scroll` has
their `tops`, in the same order.

### 4. Events and gestures

- `zoom(step)`: the wheel turned with Command held on a Mac, or Ctrl elsewhere.
  `step` is `1` or `-1`. An editor with no such handler scrolls.
- `drag_text: true`: what is selected can be dragged to another place, and with
  Alt (Option) held, a copy of it. It is one step of the undo.

### 5. How it is typed in

These are settings of the document (`Buffer::set_settings`) and not of the
element, because two editors on one document have to agree.

- `surround`: a bracket or a quote typed over a selection goes round it.
- `step_over`: a closing one typed before the same one goes over it.
- `new_line`: Enter begins the line as far in as the code asks (`Code`), as the
  line before (`Same`), or at the start (`Flat`).
- `fit_paste`: lines pasted go as far in as where they are put, and keep how far
  in they were from each other.
- `comment`: what begins a comment that ends with its line. Enter in one goes on
  with it, `///` and `//!` too, and Enter in one with nothing in it ends it.

### 6. `window.focused`

`window.focused` is a `Bool`: whether a window of the program has the keyboard. An
app that saves when you go to another one, or pales while it is behind, reads it.
It is `true` in a picture with no window (`byard shot`, a test) until the host says
otherwise.

### 7. Keys and fonts

Two more things an app keeps for a person, and which had to be written in its
source:

- `shortcut "mod+f" #[keys: chosen]`: the chord it answers to instead. It is read
  when a key is pressed. With the empty text the shortcut has no keys, and with a
  text that is no chord it has the one it is written with.
- `font: chosen`, when the name is worked out as the app runs, may be a family of
  the computer. It is set in the weight nearest to the one asked for that the
  family has. The empty text is as if there were no `font`. A name written in the
  source is still one of `[assets.fonts]`, since what is installed here is not
  what is installed there.

A panel where a person presses those keys needs to hear them. `chord(c) =>`, on
an element the keyboard can reach, is told of a whole chord as a `shortcut` is
written, `"mod+shift+k"`, once a key that is no modifier goes down. While that
element has the focus no shortcut runs, so the keys of another action can be
given without doing it. Tab still moves the focus and Escape still dismisses.
An element has a `chord` or a `key_down`, not both.

### 8. The cost

An editor with none of these attributes does the work it did: it cuts no rows,
counts no brackets and keeps nothing more for a line. The small picture of the
code draws a rectangle for each run of one colour, for the lines that fit in it.

## Drawbacks

- An element with forty more attributes. They are in a table of their own, and
  what one app never writes it never reads about.
- Colours by depth need every line above the ones in view to be read once, the
  first time.

## Rationale and alternatives

**One attribute with a record**, `look: (caret: block, …)`. Each name would need a
check of its own, and an app that has its settings in a record of its own would
still write one line for each.

**The rows in the element**, and not in the document. The keys go by rows, and the
keys are the document's.

## Prior art

- **Zed** and **VS Code**: what can be chosen here is what both let you choose, and
  most words are Zed's.
