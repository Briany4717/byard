# Byard's identity and design rules

This is the source of truth for how Byard looks: the mark, the colours, the
type, the shapes, the motion, and the rules for using them. The home page
(`site/`), the guide (`docs/guide/byard.css`) and every example, through the
[`kit`](../../crates/byard-cli/examples/assets) package they share, are built
from it. When one of them and this page disagree, this page wins and the other
is a bug. [Where it is used](#where-it-is-used-and-where-it-is-not-yet) says
which places have not moved to it yet.

Byard's identity is its own. It is not Material 3: that look lives in
[byard-material](https://github.com/Briany4717/byard-material), and the
engine's built-in `byard-base` theme stays a neutral starting point.

## The idea in one line

**Alive in every frame.** A quiet, sober surface where nothing moves or shines
until something happens, and then it answers with light and with shape.

The slogan is always written like that, in English, in sentence case and with
a full stop only inside running text. It is a claim about how an interface
feels, not about a benchmark: do not put a speed figure or a superlative
beside it without a measurement.

## Five principles

1. **Quiet at rest.** A resting screen is ground, surfaces and ink, with one
   light for what matters: the main action, what is chosen, a value.
2. **Light is energy.** Colour is given off, not painted on. The five lights
   together answer a hand, on the edge it touches, and go when it goes. Only
   work going on keeps them.
3. **Shape is state.** A thing changes shape because its state changed: a chosen
   row rounds, a button becomes its dialog. A shape that changes for show is off
   identity.
4. **Fusion is kinship.** Two surfaces melt into each other only when they
   belong to the same thing, such as a button and the menu it opens. It is
   rare on purpose.
5. **Glass floats, content does not.** Glass is for the few layers that float
   over content for a moment: a menu, a tooltip, a control on a picture. A
   page's bar is part of the page, so it is flat. Text, code and lists
   always sit on a flat, opaque surface.

## The mark

The mark is **Aurora**: one body with five lobes, and one light in each lobe
that melts into the next. It is filled with its light, in pure colours, with no
white core and no dark body behind it.

| File | Use |
|------|-----|
| `assets/brand/byard-mark-light.svg` | Light grounds |
| `assets/brand/byard-mark-dark.svg` | Dark grounds |
| `assets/brand/byard-logo-light.svg`, `byard-logo-dark.svg` | The mark beside the name, for light and dark grounds |
| `assets/brand/byard-mark-mono.svg` | One colour, taken from the text around it: stamps, engraving, one-ink print |
| `assets/brand/byard-icon.svg`, `logo.png` at the root | App icon: the mark on its dark tile, whatever the page theme. An app that names no `icon` has it, from the copies in `crates/byard-project/assets` |
| `docs/guide/theme/favicon.svg`, `favicon.png` | Favicon: the mark with no halo, so it fills its small square |

`assets/brand/draw.py` draws every SVG file above. Change the script and run
it; do not edit the files by hand. The two PNG files are the icon at 512 px and
the favicon at 64 px, drawn by a browser with a transparent ground.

The five lights, clockwise from the top: `#0a84ff`, `#00e36f`, `#ffb800`,
`#ff2f4e`, `#8b2eff`. As flat fills they belong to the mark. Everywhere else
they appear only as light: see "The lights on a page".

- Aurora is the resting form, and the only one used as a logo.
- On the home page the mark is alive: it takes one lap through its other forms
  when the page opens and moves to the next one when pressed, then it rests. The
  forms are for a large, live mark; never use one of them as a still logo.
- Do not recolour, outline, stretch or tilt it. The loader in
  [components.md](components.md) is the one exception: a light running round the
  mark's outline. The mark itself never spins, and it is never a thumb, a handle
  or a tick.
- The name in the logo is an outline, not text. Use the logo files, and do not
  set the name beside the mark by hand.
- Keep a quarter of the mark's size clear around it. The halo may enter that
  space; nothing else does.
- From 24 px up use the mark; below that, the favicon.
- Swap the light and dark files with `prefers-color-scheme` (a `<picture>` on
  the web) wherever the theme can change.

## byld's mark

byld, the language, has a mark of its own: a pair of **square brackets with a
caret between them**. It is an attribute list, `#[ ]`, while you write it. The
five lights are Aurora's: azure to violet on the left, amber to coral on the
right, and verdant for the caret, which ends near white on dark grounds, like
any line of light.

| File | Use |
|------|-----|
| `assets/brand/byld-mark-light.svg`, `byld-mark-dark.svg` | The language, on light and dark grounds |
| `assets/brand/byld-icon.svg` | The editor extensions: the mark on its dark tile |
| `assets/brand/byld-file-light.svg`, `byld-file-dark.svg` | `.byd` files in an editor: drawn for 16 px, every edge on a pixel, with no halo |

- It stands for the language and its files. The framework, the app and the site
  are Byard's, and carry Aurora.
- Do not put the two marks side by side as one logo.
- `assets/brand/draw.py` draws it too, and copies the icons to
  `editors/vscode/images`. The extension's `icon.png` is `byld-icon.svg` at
  128 px, drawn by a browser with a transparent ground.

## Iris's mark

Iris, the design and inspection tool, has the mark's drop with an **eye** in it: a round of
the five lights with one tight corner, a white ring and a night pupil. It is what you look
through.

| File | Use |
|------|-----|
| `assets/brand/iris-icon.svg` | The app's icon, on its dark tile, drawn by `assets/brand/draw.py` |
| `crates/iris/assets/icon.png` | The same at 1024 px, for the bundle and the window |
| `crates/byard-tools/src/aurora.wgsl` | The live one: at rest the mark of the tool it is in, the eye in Iris and the echoes in Estela, and while it works it goes through Aurora's forms |

- It stands for Iris alone, at the top of its window and on the Dock. The framework is Aurora.
- In Iris it is the loader too, and the only thing there with the five lights at rest.
- [`reference/iris`](reference/iris) was drawn before it, so it has Aurora in its place.

## Estela's mark

Estela, the studio for icons and drawings, has a **drop and its echoes**: one drop at three
instants of its way, up and to the right. Its name is the word for what a thing leaves behind
as it goes, and the app draws shapes and then moves them.

| File | Use |
|------|-----|
| `assets/brand/estela-icon.svg` | The app's icon, on its dark tile, drawn by `assets/brand/draw.py` |
| `crates/estela/assets/icon.png` | The same at 1024 px, for the bundle and the window |

- The drop is Iris's with one tight corner in place of two, and the five lights stand round the
  whole of the mark, echoes and all.
- Each echo keeps clear of the one before it by the same gap, and the gap shows the ground with
  none of the halo.
- It stands for Estela alone. The live one is the loader: the echoes go back into the drop when
  work begins and come out again when it ends.

## Icons

**Byard Icons** are in `assets/icons`, one SVG each, drawn by `assets/icons/draw.swift` from
the lines written in `assets/icons/icons.txt`. [`reference/icons`](reference/icons) shows them
all, with a search.

- A 24 px grid, with 3.5 px or so kept clear at the edges.
- Strokes 1.75 px with round ends. Where strokes meet they melt into each other, as Byard's
  surfaces do, and the whole icon is one silhouette.
- One detail of an icon may be a **drop**, a round with one tight corner, which keeps clear of
  the lines round it. `assets/icons/drops` has it on its own, for what lights it while a thing is
  chosen or works.
- Filled paths only, painted with `currentColor`, so `VectorIcon` reads them
  and the icon takes the colour of the text beside it.
- Icons are ink. A drop may take one light, for a state, and never all five.
- Add a line to `icons.txt` and run `draw.swift`; do not edit the SVG files by hand. It writes the
  copies the apps of this repository carry as well.

## Colour

Grounds go from the page up: each surface is one step lighter than the one
under it in dark, and one step darker in light. The last column is the token's
name in the examples' `kit`; those names are older than their values and stay
so that no example had to change.

| Token | Light | Dark | For | In the kit |
|-------|-------|------|-----|------------|
| `ground` | `#ffffff` | `#0b0e13` | Pages and windows | `paper_100` |
| `surface-1` | `#f6f7f8` | `#11151b` | Cards, code, fields | `paper_000` |
| `surface-2` | `#eceef1` | `#191e26` | Quiet buttons, tracks, tags | `paper_200` |
| `surface-3` | `#dfe3e8` | `#242b36` | Hover, chips on a card | role only |
| `line` | `#dde1e6` | `#252d38` | Dividers, never the only edge of a control | `line_100` |
| `line-strong` | `#7b8592` | `#707c8c` | The border of a control | `line_200` |
| `ink` | `#0e1217` | `#eef2f7` | Text, and the primary action | `ink_100` |
| `ink-2` | `#454e5a` | `#aab4c2` | Secondary text | `ink_200` |
| `ink-3` | `#5f6875` | `#8893a1` | Captions and disabled text | `ink_300` |

The five lights. Each has a source, a halo that spreads around it, and a colour
that is safe for text:

| Light | Source, light and dark | Halo | Text | Means |
|-------|------------------------|------|------|-------|
| Azure | `#2e8bff`, `#5cb2ff` | `#7cc4ff`, `#1b5cff` | `#0b5cc4`, `#5cb2ff` | Action, focus, links, on |
| Verdant | `#0f9d5c`, `#4be38a` | `#7be3b0`, `#0a9e6b` | `#0b6e42`, `#4be38a` | Done |
| Coral | `#f4513f`, `#ff7a6b` | `#ff9c8a`, `#e0245a` | `#b32a1b`, `#ff8a7d` | Error, and what destroys |
| Amber | `#bd7600`, `#ffc45c` | `#ffd07a`, `#e07a12` | `#855000`, `#ffc45c` | Careful |
| Violet | `#8257f0`, `#b79bff` | `#c0a8ff`, `#6a3df0` | `#5f35cf`, `#b79bff` | byld's keywords, what is new |

Rules:

- **The primary action of an app is lit** with its theme's light, one per screen.
  On the home page and in the guide it is ink.
- **One light per section.** It colours the links, the icons and the glow of
  that section. The five together are for the places that stand for Byard: the
  mark, the stage of the examples, a release, the foot of the page.
- **Status never rides on hue alone.** A light always comes with a word or an
  icon.
- **Text contrast.** `ink`, `ink-2`, `ink-3` and every text colour above hold
  4.5:1 or more on `ground`, `surface-1` and `surface-2`. A source colour is
  not for text in light. Small text over a glow is `ink`, never `ink-3`.
- **Links have no underline.** They are semibold and in the text colour of
  their section, and a link on its own ends in an arrow that moves on hover.

### The lights on a page

The home page takes the five lights in the mark's order, one per section, and
the guide casts the first three on the top of each page.

- A glow is a gradient with a soft end, wider than what it lights, at 18% to
  30% over the ground. It must never show an edge.
- A container is glass, not a tinted box: flat where its text is, with a thin
  bright edge, and colour only where that edge bends the light. Never fill one
  with a gradient.
- A heading of a section goes from `ink` to the text colour of its light.
- Glows do not move. They are painted once, and only transforms and opacity
  animate over them.
- The name beside the live mark is glass: its edges catch the mark's colours,
  strongest in the letter nearest to it. Only the name does this, and the light
  stays inside the letters.

### The lights of a component

A component's light is brighter than a page's, because it is small and has to
read as light. Its halo is the colour that spreads around it.

| Light | Source, light and dark | Halo, light and dark |
|-------|------------------------|----------------------|
| Azure | `#0a7bf0`, `#2e9bff` | `#7cc4ff`, `#0a84ff` |
| Verdant | `#00a555`, `#1be67e` | `#6fe6b0`, `#00d873` |
| Amber | `#c98600`, `#ffc02e` | `#ffd07a`, `#ffb020` |
| Coral | `#e5284a`, `#ff5169` | `#ff9c9c`, `#ff3b58` |
| Violet | `#8b2eff`, `#a45cff` | `#c0a8ff`, `#8b45ff` |

An example takes one: azure for controls and input, verdant for data and whole
apps, amber for style, coral for windows and overlays, violet for shapes and
motion. Text in a light keeps the text colours of the table above.

## Type

| Family | Use |
|--------|-----|
| Mona Sans (variable) | Everything that is read. Titles are wider, at 112% |
| Geist Mono (variable) | Code and commands on the home page and in the guide. Never in a component or an example |

Both are SIL OFL 1.1. The files and licences are in `site/fonts/`,
`docs/guide/src/byard-fonts/` and `crates/byard-cli/examples/assets/fonts/`.

- Titles are 600 to 640, body 400, labels 550 to 600.
- Titles close up as they grow: -0.01em at 20 px, -0.045em at 84 px. Text under
  17 px is never tracked.
- On the web nothing is under 13 px.
- Sentence case everywhere. No capitals, no italics.
- Lines of text stay under about 70 characters.

## Shape

| Thing | Corners |
|-------|---------|
| Buttons, chips, tags | Fully round, also while pressed |
| Fields and pictures of apps | 14 |
| Cards, code, menus | 22 |
| Sheets and large panels | 34 |

- Corners that sit inside other corners get smaller by the gap between them.
- A component's own corners are in [components.md](components.md).
- Choosing among options moves the light from the old one to the new one. It
  does not fade one out and another in.

## Glass and fusion

- Glass is a tint of the ground, a blur of what is behind it, a thin bright rim
  and a soft shadow. One layer at a time: never glass on glass.
- Text on glass is `ink`, and the tint keeps it readable over anything.
- When the system asks for less transparency, glass becomes `surface-2`.
- Fusion joins surfaces that belong together, and only while one comes out of
  the other or the pointer is between them. At rest they are separate or they
  are one.
- The containers of the home page (`site/glass.js`) are this glass. The panes
  of a group arrive as one drop and part. Under the pointer an edge swells,
  splits the light into the mark's five colours and fuses with its neighbour;
  when the pointer leaves they let go. A frame around a picture stretches to
  the next picture's size.
- Two pictures on the home page tell something with this glass
  (`site/stories.js`), and what they tell has to be true of Byard. In the layers,
  each part other stacks add keeps one of the five lights; with Byard they stay
  together and the GPU opens them. In the line, a press on a real counter goes
  through the engine's parts in their real order, and the two threads touch only
  in the Relay.
- Clear glass at rest: a thin bright edge, and colour only in the two corners
  that face the light.

## Motion

Things have weight. Each spring is for one kind of thing:

| Spring | Stiffness | Damping ratio | For |
|--------|-----------|---------------|-----|
| `skin` | 1600 | 1.0 | Colour and light. Never overshoots |
| `form` | 420 | 0.62 | Corners and small changes of shape |
| `body` | 260 | 0.74 | Things that travel |
| `mass` | 150 | 0.86 | Large surfaces that open and close |

- **Light comes on fast and goes out slowly**: about 60 ms in, 260 ms out.
- **Nothing loops** unless work is running, and it stops when the work ends.
- **An idle screen draws nothing.** This is true of the engine and of the web
  pages.
- **On the web, only `transform` and `opacity` move**, so the browser never lays
  out the page for an animation. The live mark and the glass are canvases that
  draw only while their springs move and while they can be seen.
- **Reduced motion.** When the system asks for it, everything jumps to its end
  state and the mark stays still. Nothing is said only through motion.

## States

| State | Shape | Light |
|-------|-------|-------|
| Rest | Its own | None, or the theme's if it is lit |
| Hover | Its own | The five lights on the edge near the pointer |
| Pressed | 96.5% of its size, same corners | Enters at the finger and runs round the edge |
| Focus visible | Its own | A solid 2 px ring in azure, 3 px away, and the five lights on the edge. The ring is never only a glow |
| Busy | Its own | Moves while the work runs |
| Chosen | A row rounds; the rest keep theirs | The theme's |
| Error | Its own | Coral edge, with a sentence that says what to do |
| Disabled | Its own | None. `ink-3` on `surface-2` |

## Spacing

4, 8, 12, 16, 24, 32, 48 and 80. Inside a control 8 to 24, between things that
belong together 8 to 16, between groups 24 to 48, between sections 80. If two
values feel too close, skip a step.

## Writing

Short, concrete, plain sentences. Say what the thing does (`Build the app`, not
`Submit`). An error says what happened and what to do next. No em dashes, and
sentence case for every label.

## Reviewing a change against this page

- [ ] Every colour is a token. No hex literal in a view outside a sample that is
      about colour.
- [ ] At rest there is one light at most per piece, and the five are nowhere but
      in the mark, the loader and the aurora. One main action per screen.
- [ ] Text and code sit on a flat surface, not on glass.
- [ ] Shape changes only with state, and nothing loops.
- [ ] Focus shows a solid ring.
- [ ] Both schemes checked, and reduced motion.
- [ ] On the web, no frame takes longer than the display allows, and an idle
      page asks for none.

## Where it is used, and where it is not yet

| Place | State |
|-------|-------|
| The mark (`assets/brand/byard-*`, `logo.png`, the favicon) | In the identity |
| The home page (`site/`) | In the identity, in CSS, the live mark and the glass containers |
| The guide (`docs/guide/theme/index.hbs`, `byard.css`) | In the identity |
| The components, in [`reference`](reference) | Approved, drawn by a browser. Those the examples use are in byld, in their `kit` |
| The examples, through `kit` | In the identity, see [examples.md](examples.md) |
| The programs in `examples/`, through the same `kit` | In the identity |
| An app that names no icon: its window, its bundle and its web page | In the identity |
| byld's marks and icons, and the VS Code extension's | In the identity |
| Iris, its icon and its interface, see [`reference/iris`](reference/iris) | In the identity |
| Estela, its icon and its interface | In the identity |
| Byard Icons, see [`reference/icons`](reference/icons) | In Iris and on the site. The examples use none |
| The editor extensions' pictures | Not yet |
| `byard-base`, the engine's default theme, and `byard new`'s template | Neutral, on purpose for now |

What the engine draws, and what writes it, is listed in
[components.md](components.md#what-the-engine-has).
