# Byard's identity and design rules

This is the source of truth for how Byard looks: the mark, the colours, the
type, the shapes, the motion, and the rules for using them. The home page
(`site/`), the guide (`docs/guide/byard.css`) and every example, through the
[`kit`](../../crates/byard-cli/examples/assets) package they share, are built
from it. When
one of them and this page disagree, this page wins and the other is a bug.

Byard's identity is its own. It is not Material 3: that look lives in
[byard-material](https://github.com/Briany4717/byard-material), and the
engine's built-in `byard-base` theme stays a neutral starting point.

## The idea in one line

A drafting table that moves: warm paper, near-black ink, one amber signal, and
shapes taken from the tools of print and technical drawing. Crop marks frame
what has focus, a dimension tag carries a measured value, fresh ink is amber
and dries to black, and things move in visible steps, like a plotter.

## Five principles

1. **Paper, ink, one signal.** Most of a screen is paper, the text is ink, and
   amber appears once or twice: the action that matters, or ink that is still
   wet. Colour is a decision, not decoration.
2. **Every shape is a tool with a job.** A shape comes from print or drafting
   and says something: crop marks mean focus, a dog-ear means unsaved changes, a
   dimension tag means a measured value, a dashed outline means "not here yet".
   A shape that only decorates is off identity.
3. **Square by default, round on purpose.** Containers and controls are square
   or nearly square. Round appears as a whole form where something turns, is
   held or is measured: a disc, a washer, the D of a protractor, the outer ends
   of a stem and body. A 6 px radius on everything is a shape with no opinion.
4. **Motion is a mechanism.** Things change in a few visible steps, like an
   odometer or a plotter's pen, and never overshoot. New ink prints in amber
   and dries. Nothing loops unless work is running.
5. **Print, not glass.** Shadows are hard offsets with no blur, like ink a
   little off register. Borders use drafting line weights. No glass. The one
   gradient is the hexagon grid behind a panel or the cover, which fades out
   from where it starts, in ink and never in amber. No other gradient or glow.
   The examples on the home page are the one exception to this rule and the
   one before it: a picture of an app floats over the grid with a soft
   shadow, and changes with a fade, because it shows an app and is not part
   of the page's interface.

## The mark

The mark is a firefly seen from above: a head, two open wings and one amber
light between them. A firefly lights up only when it needs to, and Byard draws
only when something wakes it. The wings are the two halves of an app, byld and
Rust. Head and wings are ink (paper on a dark ground) and the light is
`signal-500`, flat, with no glow.

| File | Use |
|------|-----|
| `assets/brand/byard-mark-light.svg` | Light grounds |
| `assets/brand/byard-mark-dark.svg` | Dark grounds |
| `assets/brand/byard-logo-light.svg`, `byard-logo-dark.svg` | The mark beside the name, for light and dark grounds |
| `assets/brand/byard-mark-mono.svg` | One colour, taken from the text around it: stamps, engraving, one-ink print |
| `assets/brand/byard-icon.svg`, `logo.png` at the root | App icon: always the dark tile, whatever the page theme |
| `docs/guide/theme/favicon.svg`, `favicon.png` | Favicon: a drawing of its own, with a bigger light and wider gaps |
| `assets/brand/byld-icon.svg`, `byld-file-*.svg` | The byld language and its files |
| `assets/brand/glowjar-icon.svg`, `crates/glowjar/assets/icon.png` | Glowjar's app icon: the light in a jar, on the dark tile |

- Use the files as they are. Do not recolour, outline, rotate, animate or
  redraw the mark, and never separate the light from the wings. The motion
  language is for the interface, never for the logo.
- The name in the logo is drawn, not set in a typeface. Use the logo files, and
  do not set the name in Gantari beside the mark.
- Keep clear space of the light's width (about a quarter of the mark) around it.
- The mark and the icon from 24 px; below that, the favicon drawing.
- Swap the light and dark marks with `prefers-color-scheme` (a `<picture>` on
  the web) wherever the theme can change.

## Icons

Byard's icons are in `assets/icons`, one SVG each, drawn by
`assets/icons/draw.py` from the centre lines of their strokes.

- A 24 px grid, with 3 px kept clear at the edges.
- Strokes 1.5 px, the line weight of a control's border, with square ends and
  mitred corners. An arrow has a solid head, like a dimension line.
- Filled paths only, painted with `currentColor`, so `VectorIcon` reads them
  and the icon takes the colour of the text beside it: ink, or paper on ink.
- Separate strokes never overlap. Where two meet, one stops flat on the other's
  edge, because overlapping outlines leave marks in the engine's atlas.
- An icon carries the same meaning as the shape it is drawn from: the tag is a
  dimension tag and holds a value, the crop marks mean focus. There is no
  dog-ear on the document icon, because a dog-ear means unsaved.
- Add an icon to `ICONS` in `draw.py` and run it; do not edit the SVG files by
  hand.

## Colour

Every value below is in `crates/byard-cli/examples/assets/byard.toml`, the
theme of the examples' `kit`, light and dark, under the same names (`paper_100` there is `t.paper100` in byld).

| Token | Light | Dark | For |
|-------|-------|------|-----|
| `paper-000` | `#FBFAF7` | `#1B1C21` | Raised: cards, popovers, the field of an input |
| `paper-100` | `#F3F1EC` | `#101114` | The ground: pages and windows |
| `paper-200` | `#E8E5DD` | `#08090B` | Sunken: wells, tracks, code |
| `ink-100` | `#101114` | `#F3F1EC` | Primary text and icons, hard shadows |
| `ink-200` | `#45474D` | `#BDBAB1` | Secondary text |
| `ink-300` | `#64666C` | `#94928B` | Tertiary and disabled text |
| `line-100` | `#CFCABD` | `#33353C` | Decorative dividers only |
| `line-200` | `#64666C` | `#94928B` | The border of a control |
| `signal-500` | `#E8A300` | `#FFC03A` | The action colour: a fill or a shape |
| `signal-600` | `#8A5A00` | `#FFD27A` | Signal as text or a link on paper |
| `signal-100` | `#FCEFC9` | `#3A2A08` | A selected or highlighted surface |
| `on-signal` | `#101114` | `#101114` | Text on `signal-500`: ink, never white |
| `cobalt-500` | `#2A56E0` | `#86A2FF` | Focus rings, links in running text, info |
| `success-500` | `#00707A` | `#4FD1C5` | Done and success, with a word or icon |
| `warning-500` | `#B23F0C` | `#FF8F5C` | Warnings, with a word or icon |
| `danger-500` | `#B8174A` | `#FF7AA2` | Errors and destructive actions, with a word or icon |

Rules:

- **Proportion.** Roughly 80% paper, 15% ink, 5% signal. One `signal-500` fill
  per region of a screen: if two buttons are amber, neither is primary.
- **Text contrast.** Every `ink-*`, `signal-600`, `cobalt-500` and status
  token holds 4.5:1 or more on every paper step, in both schemes.
  `signal-500` is 1.7:1 to 2.1:1 on light paper: a fill or a shape, never
  text, whatever its size. Signal as text on paper is `signal-600`. On dark
  paper `signal-500` is 10:1 and up and can carry text.
- **On amber, ink.** White on `signal-500` fails contrast. Text and icons on
  it are `on-signal`.
- **Cobalt is the counterpoint, not a second brand colour.** It is for focus
  and information, and never sits beside amber as its equal.
- **Status never rides on hue alone.** `danger-500` is a crimson, about 60°
  away from the signal's amber, and `warning-500` is an orange between them,
  so none is read as the signal. Each still carries a word or an icon, and a
  danger or warning fill never sits next to a signal fill.
- **`line-100` is never the only edge of a control.** It is about 1.5:1, below
  the 3:1 a control's border needs; use `line-200` there.
- **byard-base roles.** The identity theme also maps the built-in roles
  (`primary` is `signal-500`, `surface` is `paper-100`, `outline` is
  `line-200`, and so on), so `Toggle`, `TextField` and anything else that reads
  a role follows without being told.

## Type

| Family | Token family | Use |
|--------|--------------|-----|
| Gantari (variable, used at 400 and 500) | `display` | Display and headline styles: names, headings, big numbers |
| Manrope (variable, used at 400 and 500) | `ui` | Body and label styles: all interface and running text |
| Space Mono (400) | `mono` | Code, technical labels, version tags, figures |

Gantari is wide and geometric and Manrope narrower and humanist, so at the same
weight a heading never reads as larger body text. All three are SIL OFL 1.1; the files and licences are in
`crates/byard-cli/examples/assets/fonts/`.

| Style | Size / line | Weight | Use |
|-------|-------------|--------|-----|
| `display_xl` | 96 / 88 | medium, -3.8 px | The cover name, once per screen at most |
| `display_lg` | 64 / 60 | medium, -1.9 px | Landing heroes and splash screens |
| `display_md` | 48 / 48 | medium, -1 px | Section openers, big numerals |
| `headline_lg` | 32 / 36 | medium | Page titles |
| `headline_md` | 24 / 30 | medium | Sections and dialog titles |
| `headline_sm` | 20 / 26 | medium | Card titles |
| `body_lg` | 18 / 28 | regular | Lead paragraphs and long-form docs |
| `body_md` | 15 / 24 | regular | Default text |
| `body_sm` | 13 / 20 | regular | Captions and metadata, in `ink-200` |
| `label_lg` | 15 / 20 | medium | Buttons and primary tabs |
| `label_md` | 13 / 16 | medium | Chips, menus, form labels |
| `label_sm` | 11 / 14 | medium | Badges and small captions |
| `mono_md` | 14 / 22 | 400 | Code blocks |
| `mono_sm` | 12 / 18 | 400 | Inline code, file and token names |
| `mono_label` | 11 / 14 | 400 | Version tags, keycaps, technical captions |
| `mono_numeral` | 32 / 36 | 400 | Stats and counters, so digits line up |

Rules:

- Two weights: regular (400) for text, medium (500) for headings, labels and
  emphasis. Nothing is semibold or bold.
- Display sizes track tight so the face reads as solid blocks.
  Text under 20 px is never tracked.
- Sentence case everywhere, labels included. No style is set in capitals.
- No italics: none of the three faces ships one here. Emphasis is medium
  weight.
- Keep `body_md` and `body_lg` lines to about 70 characters, and code blocks to
  about 64 columns: Space Mono is wide.
- A number someone compares (a size, a time, a count) is set in Space Mono.

## Shape

The signature. Byard's shapes are borrowed from print and technical drawing,
and each one has a meaning. Use a shape for its meaning, never as ornament.

| Shape | Drawn as | Means | Where |
|-------|----------|-------|-------|
| Crop marks | Four L marks, 12 px long and 2 px thick, in ink, just outside a box's corners | Focus: "this is the thing" | Focus on every control, the island |
| Stem and body | An 8 px stem beside the main block, the same height, 4 px apart. A button has one at each end | The stem carries state: ink at rest, amber when pressed or busy | Button, floating button, list rows, snackbar |
| Panel | A square plate in `paper-000` with a 1 px rule in `line-100`. A grid of flat-top hexagons, 14 px a side, is printed faintly from the top right corner and fades out before the text | A container: "these belong together". On hover the rule darkens to `line-200` | Cards and feature boxes on the site and in the guide |
| Crease | A fold line that a surface opens from | Where a surface comes from | Menus and sheets |
| Dog-ear | The top right corner folded over | Changed and not saved | Text field, documents |
| Dimension tag (cota) | A tag with pointed ends and a mono label | A measured value: a time, a size, a name | Tooltips, durations, the active nav tab, timers |
| Protractor D | One flat side and a half circle | Something that turns or points | Nav indicator, dials |
| Set square (escuadra) | Four L handles on the corners | The active tool, something you can grab | Toolbar, selection |
| Registration mark (mira) | A circle with a cross through it | Aligned, switched on | Switch (variant B) |
| Washer (arandela) | A ring | A share of a whole, on or off | Progress ring, switch (variant A) |
| Dashed outline | A 1.5 px dashed line in `line-200` | Not here yet, or not available | Skeletons, disabled controls |
| Double rule | Two lines under a figure | A total | Lists and tables that add up |
| Tone strip | Squares from solid ink to paper | A level, or how near an option is to the chosen one | Progress, button groups |

How each is built in byld:

- **Square boxes and the D** are radius values. A frame is `radius_0`, a control
  or keycap `radius_1` (2), and a D is a quad: `radius: (9999, 0, 0, 9999)` is
  round on the left, flat on the right.
- **Stem and body** are two boxes in a row with a 4 px gap. Their outer corners
  are round and the corners that face each other are `radius_1`, so together
  they read as one form split in two: the stem `(4, 2, 2, 4)`, the body
  `(2, 12, 12, 2)`. The theme names them `shape_stem` and `shape_body`, and
  the two halves of a D `shape_d_start` and `shape_d_end`. A button has a stem
  at each end, so its body is `radius_1` all round and the second stem is the
  first one turned round, `(2, 4, 4, 2)`.
- **The dimension tag, set square, dog-ear, registration mark and crease** are
  `Canvas` paths (RFC-0031), drawn from the box's real width and height so a
  tag's points stay about 40% of its height at any length. Never stretch a
  fixed drawing.
- **The washer** is a disc with a hole: a `radius_full` box with a border, or a
  path with an even-odd fill.
- **The dashed outline** is a stroke with `dash`.
- **The panel** is a `radius_0` box with a 1 px border in `line-100`. Its
  hexagon grid is only on the site and in the guide so far, as a CSS mask: the
  grid at 13% ink in light and 10% in dark, under a radial fade from the top
  right corner.

Rules:

- **Square is the default.** A container with a plain radius such as
  `radius: 12` is off identity. Use `radius_0` or `radius_1`, or one of the
  whole round forms above.
- **One meaning per shape.** A dimension tag always holds a value, a dog-ear
  always means unsaved, crop marks always mean focus. Do not borrow a shape for
  its look.
- **Anchored surfaces open from their crease.** A menu or popover unfolds from
  the edge nearest the thing that opened it.
- **One amber shape per region.** Amber is the action or wet ink, not a
  shape's colour by default.
- **Shapes change by steps.** When one shape becomes another (the floating
  button's stem becoming a panel, a loader cycling through the vocabulary), the
  outline morphs by resampling (`morph_mode: resample`) in visible steps,
  described under Motion.

The radius scale stays as it is in the theme:

| Token | Corners | For |
|-------|---------|-----|
| `radius_0` | 0 | Frames, fields, dividers, the pressed state |
| `radius_1` | 2 | Controls, keycaps, the inner corners of a stem and body |
| `radius_2` | 8 | Small menu items |
| `radius_3` | 16 | Rarely: large media |
| `radius_full` | 9999 | Discs, washers, the round end of a D, slider thumbs |

The first vocabulary (the signal corner and the `shape_ticket`, `shape_card`,
`shape_leaf`, `shape_tab`, `shape_arch`, `shape_drop` and `shape_notch` quads)
is retired. The sample theme now carries only the stem, body and D quads.

## Borders and shadows

| Token | Value | For |
|-------|-------|-----|
| `border-hair` | 1 | Dividers and `line-100` outlines |
| `border-line` | 1.5 | Control borders in `line-200` |
| `border-frame` | 2.5 | Selected cards, outlined emphasis, the focus ring |
| `border-heavy` | 3 | The primary button or card, always with a hard shadow |
| `shadow-hard-sm` | `(x: 2, y: 2, blur: 0, color: ink-100)` | Small controls with `border-heavy` |
| `shadow-hard-md` | `(x: 4, y: 4, blur: 0, color: ink-100)` | The primary button and card at rest |
| `shadow-hard-lg` | `(x: 8, y: 8, blur: 0, color: ink-100)` | Dialogs, and an interactive card on hover |

- Shadows have no blur and no colour but ink, ever. A blurred shadow is Material's elevation, not
  Byard's print. The `"sm"` to `"2xl"` presets are off identity.
- Focus is shown with crop marks in ink, on `focus_visible` only, not a ring.
  A ring in `cobalt-500`, offset 4 px, is the fallback where crop marks do not
  fit, such as a row inside a dense list.

## Motion

Things move like a mechanism: in a few visible steps, with no overshoot. A
change you can count is a change you can follow.

| Token | Value | For |
|-------|-------|-----|
| `springPress` | stiffness 1800, damping ratio 1.0 | The press: fast and with no bounce |
| `springSettle` | stiffness 300, damping ratio 0.85 | Things that enter and leave |
| `durationSnap` | 90 ms | One step of a toggle or a thumb (2 steps) |
| `durationQuick` | 160 ms | A nav indicator or a tag moving (3 steps) |
| `durationBase` | 260 ms | A shape morph (5 steps) and the scheme change |
| `durationSlow` | 420 ms | A menu unfolding, the floating button opening |
| `durationAmbient` | 900 ms | A tone strip's pulse while work runs |
| `durationDry` | 1600 ms, ease in | Fresh ink drying from amber to ink |

No spring overshoots. A spring with a damping ratio under 0.85 bounces, so it
is off identity; the sample theme has none.

The motion ideas, each with its job:

- **Steps.** Position, size and shape change in 2 to 6 held steps, never a
  smooth slide. A switch's thumb takes 2, a nav indicator 3, a morph 5.
- **Fresh ink.** Something new (a row, a chosen option, a printed square of
  progress, a snackbar's stem) appears in `signal-500` and dries to its ink
  colour over about 1.6 s. It tells you what just changed without a badge.
- **Plotter.** A drawing that appears is drawn stroke by stroke, the way a pen
  plotter would, not faded in.
- **Odometer.** A number that changes rolls through its digits by steps.
- **Morphing by steps.** One shape becomes another through resampled outlines,
  5 steps per change.
- **Measure visible.** While you drag or resize, a dimension tag shows the
  value, and it goes away when you let go.
- **Detent (retén).** A slider or dial clicks into named stops; the thumb jumps
  to them by steps.
- **Fireflies.** Behind the home page's hero a few points of light drift with
  a breeze and blink. It is the one motion that is smooth and keeps going,
  because it belongs to the mark and not to the interface. It holds still when
  the system asks for less motion and stops while the hero is off screen.

In byld today:

- Steps are keyframes with held stops: `anim.keyframes(0%: a, 49%: a, 50%: b,
  100%: b, duration: t.durationSnap)`. Keyframes take at most eight stops, so
  this gives up to four held steps. A `steps(n)` curve is an engine gap.
- The press keeps `springPress`. Colour moves on a duration, never on a spring.
- Loops run only while work runs (a busy stem, a tone strip, the plotter), and
  stop when it ends.

What each state does to an interactive element:

| State | Shape | Colour and marks |
|-------|-------|------------------|
| Rest | Its shape | Ink, or ink outline |
| Hover | Unchanged | `paper-200` behind quiet controls; tooltips appear as dimension tags |
| Pressed | Sinks 2 px, or onto its hard shadow | The stem turns `signal-500` |
| Focus visible | Unchanged | Crop marks close in from 8 px to 4 px outside it |
| Busy | Unchanged | The stem stays amber, the plotter or tone strip runs |
| Selected | Set-square handles, or solid ink in a tone strip | Fresh ink on the change |
| Changed, not saved | Dog-ear | |
| Error | Unchanged | A note in the margin in `danger-500`, with a word |
| Disabled | Dashed outline | `ink-300` text, no shadow |

- **Reduced motion.** When the system asks for less motion, every stepped move
  jumps to its end, fresh ink shows its final colour, and loops stop; colour
  changes stay. The web pages do this with `prefers-reduced-motion`. The engine
  does not report the setting yet; until it does, an app cannot honour this
  rule, and that is a gap to close, not a rule to drop.

## Components

[components.md](components.md) applies the shapes and motion above to a UI
framework's components: button, button group, navigation bar, toolbar, text
field, switch and slider, snackbar, progress, menu, list, and three of Byard's
own (the stem button, the sheet island and fine adjust).

## Spacing

A 4 px base: `space-1` 4, `space-2` 8, `space-3` 12, `space-4` 16, `space-5`
24, `space-6` 32, `space-7` 48, `space-8` 64, `space-9` 96, and `space-0` for
tiles that share an edge.

- `space-3` and `space-4` inside controls (12 by 24 for a button's padding).
- `space-5` for card padding and between groups in a form.
- `space-6` to `space-8` between cards and between sections.
- Gaps grow in big jumps. If two values feel too close, skip a step.

## Writing

The identity has a voice as well as a look: short, concrete, plain sentences.
Say what the thing does (`Build the app`, not `Get started`). No em dashes.
Sentence case for every label; no style sets capitals.

## Reviewing a change against this page

Before a pull request that changes how anything looks:

- [ ] Every colour is a token. No hex literal in a view outside a sample that is
      about colour.
- [ ] One `signal-500` fill per region, with `on-signal` text on it.
- [ ] Containers are square; round only as a whole form; no stray uniform radius.
- [ ] Every shape is used for its meaning (crop marks for focus, a dog-ear for
      unsaved, a dimension tag for a value).
- [ ] Shadows are hard; no preset elevation.
- [ ] Motion moves in steps with no overshoot; nothing loops unless work runs.
- [ ] Focus shows crop marks.
- [ ] Text is in a type token, and numbers people compare are in Space Mono.
- [ ] Both schemes checked (`byard shot --light` and `--dark`).

## Where it is used, and where it is not yet

| Place | State |
|-------|-------|
| The mark (`assets/brand/`) and the icons (`assets/icons/`) | In the identity |
| The home page (`site/`) | In the identity, in CSS |
| The guide (`docs/guide/theme/index.hbs`, `byard.css`) | In the identity: the site's bar, stems on the open chapter and the outline, panels around cards and exercises, buttons for the chapters around this one, byld highlighted by `byld.js` |
| `crates/byard-cli/examples/identity` | In the identity, but its buttons still have one stem: square cards, fresh ink on press |
| The components in [components.md](components.md) | Chosen and shown on the demo page; not built in byld yet |
| `byard-base`, the engine's default theme | Neutral and close to Material 3, on purpose for now |
| `byard new`'s template | Blue on dark grey: not yet |
| The guide's samples and the feature examples | Mostly blue and purple literals: not yet, apart from the Learn courses |
