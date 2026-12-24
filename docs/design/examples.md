# How the examples look

Every program in `crates/byard-cli/examples` and in `examples/` wears Byard's
identity, so a screenshot of any of them reads as Byard: the mark at the top, a
quiet ground, ink, light only where something happens, Mona Sans and Geist
Mono, round controls. The rules behind the look are in [identity.md](identity.md) and
[components.md](components.md). This page says how an example applies them,
and what an example may keep of its own.

## Where the examples are going

The approved design of the examples is in [`reference`](reference), with six of
them drawn: the template, a control, a whole app, a style, a dialog and shapes.
Those six (`my_example`, `checkbox`, `todo`, `shadows`, `modal_dialog` and
`shape_morph`) are programs already, and the engine draws them as the reference
does. They are made of the new parts of the kit:

| Part | What it is |
|------|------------|
| `k.Example` | The window: its title, a sentence, one of the five lights, a stage and a foot |
| `k.Lamp` | The light of the window, in every tone a piece needs. A piece reads it with `inject` |
| `k.Action` | The button: `lit`, `main`, `quiet`, `tone`, `plain`, `line` or `bare` |
| `k.CheckRow` | A row that is on or off |
| `k.Selector` | One of a few, whose light travels to the chosen one |
| `k.Icon` | The icons, by name |

The other examples still use the first kit, which the rest of this page
describes. As they move, these change:

- **The masthead is the mark and the scheme button.** The title says what the
  example shows, and the folder's name is not on screen.
- **The page is a window** of 440 by 720 with its theme's light falling from the top
  left, and one stage of clear glass, radius 30. From 760 px wide the text goes to
  the left and the stage takes the rest.
- **The main action is lit**, not ink.
- **No Geist Mono** and no `k.Readout`: figures are in Mona Sans.
- **Nothing under the stage** that explains it in tags or capsules.

## The kit

The look comes from one package, `kit`, in `crates/byard-cli/examples/assets`.
It ships:

| Part | What it is |
|------|------------|
| The theme | Every identity token (`paper_100`, `ink_100`, `signal_500`...), light and dark, and the `byard-base` roles mapped onto them, so a `Toggle` or a `TextField` follows without being told |
| The fonts | Mona Sans for headings and text, Geist Mono for code and figures |
| `k.Page` | The frame of an example: the ground from edge to edge, the masthead on top, the example below |
| `k.Masthead` | The mark, the example's title and its folder name, over a hairline |
| `k.Mark` | The mark on its own, at any size. `make_mark.py` writes it from the repository's `assets/brand/draw.py` |
| `k.Button` | The button from components.md: a pill that turns into a cell and gives light while pressed, primary in ink or on a surface |
| `k.Bracket` | The container: a flat plate with large corners |
| `k.Readout` | A figure people compare, in Geist Mono on an ink tag |

The tokens' names are older than their values: `paper` is the ground and its
surfaces, `signal` is azure and `cobalt` is focus. identity.md has the table.

Change the look here and every example follows. Never copy a token's value
into an example.

## The manifest

```toml
[project]
name = "todo"
entry = "src/main.byd"
icon = "../../../../logo.png"

[dependencies]
kit = { path = "../assets" }

[theme]
extends = "kit"
```

- **`name` is the folder's name.** The window's title is made from it
  (`Byard dev, todo`), and the masthead shows the same name.
- **`icon` is Byard's app icon**, the dark tile with the mark, from the
  repository's root. From `examples/` the path is `../../logo.png`.
- **`extends = "kit"`, and nothing else in `[theme]`**, unless the example is
  about a theme feature. Then it adds only the tokens it teaches: a breakpoint
  in `responsive`, a seed in `seed_scheme`, a text style in `typography`.
- **No `[assets.fonts]`** unless fonts are the subject, as in `font_families`.

## The page

```byld
use kit as k

View Main() {
    inject Theme as t

    k.Page(title: "Todo", name: "todo") {
        Column #[p: 32, gap: 24, grow: 1] {
            ...
        }
    }
}
```

- `k.Page` is the root of `Main`. Inside it goes one `Column` (or `Row`, or
  `ScrollView`) with `p: 32` and gaps from the spacing scale: 8 inside a group,
  16 or 24 between groups. It has no background: the page is the ground.
- **`title`** says what the example shows, in a few words and sentence case:
  `Canvas paths and shapes`, not `RFC-0020 demo`.
- **`name`** is the folder's name, so a screenshot says where the code is.
- Text runs to about 640 px wide (`max_width: 640`).
- `inject Theme as t` names the theme `t`. A loop or a lambda that also
  calls its value `t` hides the theme: name it for what it holds (`task`,
  `row`).

A program with several windows puts `k.Page` in each window it draws. A
reference app with screens of its own (`aura_weather`, `inventory`) keeps its
navigation and puts `k.Mark` in its own top bar.

## Colour

- **Tokens only.** `t.paper100`, never `0xFFFFFF`. The ground is the page's
  `paper-100`; rows, cards and fields are `paper-000`; wells, tracks and code
  are `paper-200`. Text is `ink-100`, secondary text `ink-200`, captions and
  disabled text `ink-300`.
- **The main action is ink**, one per screen. `signal-500` is for what is live or
  being touched; as text it is `signal-600`, and text on it is `on-signal`.
- **Status with a word.** `danger-500`, `warning-500` and `success-500` always
  sit beside a word or an icon.
- **When colour is the subject** (`gradient_kinds`, `colour_motion`,
  `seed_scheme`, `theme`), the colours it demonstrates may be written as
  values, inside one framed area. Everything around that area uses tokens.

## Type

- Every `Text` takes a style: `typo: t.bodyMd`, `typo: t.labelLg`. No `size:`
  or `weight:` on its own, unless type is the subject (`typography`,
  `font_families`, `text_wrap`).
- So does every `TextField`. Without one it falls back to the system face.
- A number someone reads or compares (a count, a size, a time) is set in Geist
  Mono: `t.monoSm`, `t.monoNumeral`, or a `k.Readout`.
- Sentence case for every label. No capitals or italics.

## Shape

- Fields and pictures are `t.radius0`, small controls and tags `t.radius1`,
  cards `t.radius3`. A plain `radius: 12` is off identity.
- Buttons, discs, rings and thumbs are fully round (`t.radiusFull`).
- Flat surfaces have no shadow and need no border.
- **When a shape or an effect is the subject** (`corner_smoothing`,
  `organic_fusion`, `shape_morph`, `frosted_glass`, `shadows`,
  `gradient_kinds`), the example keeps what it demonstrates. The frame
  around it does not borrow the effect.

## Components

| For | Use |
|-----|-----|
| An action | `k.Button(label:, primary:, on_tap:)`. One primary per screen |
| A group that belongs together | `k.Bracket { ... }` |
| A figure | `k.Readout(value:)` |
| A switch, a slider, a field, a checkbox | The built-in control, which takes its colours from the theme's roles |
| A small secondary action in a list row | A built-in `Button` with `bg: t.paper000`, `color: t.ink200`, `radius: t.radius1` |

An example about one control (`checkbox`, `radio_button`, `composed_slider`)
builds that control as it needs to and dresses it in tokens.

## Motion

- `t.springPress` for colour and light, which never overshoot, and
  `t.springSettle` for corners and for things that travel.
- Nothing loops unless work runs, except in an example about loops
  (`looping_animations`), which stops them when asked.

## Writing

- The comment at the top of `main.byd` says what the example shows in a
  sentence, how to run it, and what to look for, as a numbered list.
- Labels say what they do (`Add task`, not `Submit`). Sentence case, no
  em dashes, and commas rather than a middle dot between parts of a line.

## Pictures

`byard shot` draws an example without a window. The site's gallery pictures are
light, 440 wide, in `site/shots/ex-<name>.png`:

```sh
cargo run -p byard -- shot crates/byard-cli/examples/<name> \
  --size 440x720 --light -o site/shots/ex-<name>.png
```

Check `--dark` too before calling an example done.

## Checking an example against this page

- [ ] It depends on `kit`, extends its theme, and names `logo.png` as its icon.
- [ ] `Main` starts with `k.Page`, with a sentence-case title and the folder's name.
- [ ] No colour value outside an area that is about colour.
- [ ] Every `Text` has a type style; figures are in Geist Mono.
- [ ] Corners are tokens.
- [ ] One primary action per screen, in ink.
- [ ] It looks right in `--light` and `--dark`.
- [ ] `byard check` is clean and the example's tests pass.
