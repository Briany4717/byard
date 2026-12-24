# How the examples look

Every program in `crates/byard-cli/examples` and in `examples/` wears Byard's
identity, so a screenshot of any of them reads as Byard: the mark at the top, a
quiet ground lit from one corner, a stage of clear glass, light where something
happens, Mona Sans, round controls. The rules behind the look are in
[identity.md](identity.md) and [components.md](components.md), and the approved
drawings in [`reference`](reference). This page says how an example applies them,
and what an example may keep of its own.

## One example, one subject

An example is about a subject someone looks for (`layout`, `text`, `motion`), not
about one attribute. When a subject has several parts, each part is a view of its
own, in a file of its own:

```text
layout/
  byard.toml
  src/main.byd       says what there is, and shows one part at a time
  src/cards.byd      View Cards()
  src/stack.byd      View Stack()
  tests/layout.toml  what a press has to do
```

- `main.byd` lists its parts at the top, with a few words on each.
- A part's file starts with what it teaches, and can be read alone.
- A part has no required parameter, so it can be drawn alone:
  `byard shot crates/byard-cli/examples/layout --view Cards`.
- A new feature goes into the example of its subject. A folder of its own is for a
  new subject, or for a small app.

## The kit

The look comes from one package, `kit`, in `crates/byard-cli/examples/assets`.

| Part | What it is |
|------|------------|
| The theme | Every identity token (`ink_100`, `light_1`, `surface_3`...), light and dark, and the `byard-base` roles mapped onto them, so a `Toggle` or a `TextField` follows without being told |
| The fonts | Mona Sans, with its weight and width axes, for everything |
| `k.Example` | The window: the mark and the scheme button, a title, a sentence, and a stage |
| `k.Tour` | The same window for several parts, with a chip for each |
| `k.Light` | Which of the five lights lights what is inside, for a window with no `k.Example` |
| `k.Lamp` | That light in every tone a piece needs. A piece reads it with `inject` |
| `k.Action` | The button: `lit`, `main`, `quiet`, `tone`, `plain`, `line` or `bare` |
| `k.CheckRow`, `k.Switch` | On or off, as a row and as a control |
| `k.Selector`, `k.Chip` | One of a few, in one piece whose light travels, or loose |
| `k.Strip`, `k.Stepper` | A value by dragging a line of light, and by steps |
| `k.Field`, `k.PillField` | A text field with its name and its error, and a round one with no name over it, for a search |
| `k.Piece`, `k.Fact` | A label over what it names, and a name with its value |
| `k.Dialog`, `k.Sheet`, `k.Entry` | What opens over the rest: a dialog with its title, the ground under one, and a row of a menu |
| `k.Icon`, `k.Mark`, `k.Loader` | The icons by name, the mark, and its outline with a light that runs |
| `k.Shell`, `k.Pane` | The window of an app: its mark, its name, its bar and its screens, and one surface of a screen |
| `k.IconButton`, `k.SchemeButton` | A round button with an icon, and the one that turns the scheme over |

`paper` is the ground and its surfaces, `ink` is text, `light_1` to `light_5` are
azure, green, amber, coral and violet. Change the look in the kit and every example
follows. Never copy a token's value into an example.

## The manifest

```toml
[project]
name = "layout"
entry = "src/main.byd"

[dependencies]
kit = { path = "../assets" }

[theme]
extends = "kit"
```

- **`name` is the folder's name.** The window's title is made from it.
- **No `icon`.** An app that names none has Byard's.
- **`extends = "kit"`, and nothing else in `[theme]`**, unless the example is
  about a theme feature. Then it adds only the tokens it teaches: a breakpoint in
  `layout`, a seed in `theme`, a step of the type scale in `text`.
- **No `[assets.fonts]`** unless fonts are the subject, as in `text`.

## The window

A window is 16:9 on a desktop, so an example is made for that first: 1280 by 720,
which is what `byard shot`, a preview and a scenario draw. From 760 px wide the
words are on the left and the stage takes the rest; under that they go above it. An
example has to look right at 440 by 880 too.

A small one:

```byld
use kit as k

View Main() {
    var wifi = true

    k.Example(title: "Checkbox", lead: "Press the row, or Tab to it and press Space.") {
        k.CheckRow("Wi-Fi", on: wifi, on_tap: { wifi = !wifi })
    }
}
```

One with parts:

```byld
use kit as k

View Main() {
    var part = 0

    k.Tour(
        title: "Layout",
        parts: ["Cards", "Stack"],
        leads: ["Two of them span.", "Pick where it goes."],
        bind part: part,
        light: 2,
    ) {
        match part {
            0 => Cards()
            else => Stack()
        }
    }
}
```

- **`title`** says what the example shows, in a few words and sentence case.
- **`lead`** is one sentence on what to try. Nothing under the stage explains it.
- **`light`** is one of the five, from 1 to 5. Neighbours in the list of examples
  take different ones.
- **`widest`** is for what is too long to read from side to side, a list or a field:
  the most it takes of a wide stage. What is drawn to be wide goes without it, and
  measures itself (`on measure`).
- What is on the stage takes its width (`align_self: stretch`) or sits in the middle
  of it. Gaps are 8 inside a group, 14 to 24 between groups.
- `inject Theme as t` names the theme `t`. A loop or a lambda that also calls its
  value `t` hides the theme: name it for what it holds (`task`, `row`).

A program with several windows puts `k.Light` in each window it draws. An app with
screens of its own (the ones in `examples/`) is a `k.Shell` with a `k.Selector` or a
menu in its bar, and its screens are made of `k.Pane`.

## Colour

- **Tokens only.** `t.card`, never `0x11151B`. Text is `ink100`, and secondary text
  `ink200`.
- **At rest a piece has one light**, its window's, and only if it is lit: the main
  action, what is chosen, a value. The five answer a hand (`hand_light: true`) and go
  when it goes.
- **One lit action per screen.** The others are `quiet` or `bare`.
- **Status with a word.** A colour that means something always sits beside a word or
  an icon.
- **When colour is the subject** (`colour`, `theme`), the colours it demonstrates may
  be written as values. Everything around them uses tokens.

## Type

- Every `Text` and every `TextField` takes a style: `typo: t.row`, `typo: t.note`. No
  `size:` or `weight:` on its own, unless type is the subject.
- No monospace. A figure is in Mona Sans, as large as it is important.
- Sentence case for every label. No capitals or italics.

## Shape

- Buttons and chips are pills. A stage is 30, a card 22 to 26, a row 18.
- Glass is for what frames or floats. Everything else is opaque.
- **When a shape or an effect is the subject** (`surfaces`, `shadows`, `drawing`,
  `shape_morph`), the example keeps what it demonstrates, and the frame does not
  borrow the effect.

## Motion

- `t.springPress` for colour and light, which never overshoot, and `t.springSettle`
  for corners and for things that travel.
- Nothing repeats unless work runs. The part about loops stops them when asked, and
  the loader is on screen only while something loads.
- With reduced motion on, it is all still there and nothing travels.

## Writing

- The comment at the top of `main.byd` says what the example shows in a sentence,
  how to run it, and what to look for, as a numbered list.
- Labels say what they do (`Add`, not `Submit`). No em dashes, and commas rather than
  a middle dot between parts of a line.

## Scenarios and pictures

Every example that answers a hand has scenarios in `tests/`, run by `byard test` with
no window. They say in words what a press has to do, so they are the example's
contract. A step names an element and not a point, so it holds at any size.

The site's pictures of the examples are dark and 16:9, in `site/shots`:

```sh
cargo run -p byard-cli -- shot crates/byard-cli/examples/<name> \
  --size 1024x576 --scale 2 --dark -o ex-<name>.png
cwebp -q 88 ex-<name>.png -o site/shots/ex-<name>.webp
```

## Checking an example against this page

- [ ] It belongs to no subject there is an example of already.
- [ ] It depends on `kit` and extends its theme.
- [ ] `Main` is one `k.Example` or one `k.Tour`, and each part can be drawn alone.
- [ ] No colour value outside a part that is about colour.
- [ ] Every `Text` has a type style.
- [ ] One lit action per screen.
- [ ] It looks right at 1280 by 720 and at 440 by 880, in `--light` and `--dark`.
- [ ] `byard check` and `byard fmt --check` have nothing to say, and `byard test`
      passes.
