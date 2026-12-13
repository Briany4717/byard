# Byard's identity and design rules

This is the source of truth for how Byard looks: the mark, the colours, the
type, the shapes, the motion, and the rules for using them. The home page
(`site/`), the guide (`docs/guide/byard.css`) and the sample
[`identity`](../../crates/byard-cli/examples/identity) are built from it. When
one of them and this page disagree, this page wins and the other is a bug.

Byard's identity is its own. It is not Material 3: that look lives in
[byard-material](https://github.com/Briany4717/byard-material), and the
engine's built-in `byard-base` theme stays a neutral starting point.

## The idea in one line

A crop mark that moves: warm paper, near-black ink, one orange square, and
shapes that put round and sharp corners on the same edge. Corners morph when
you touch them and snap square when you press.

## Five principles

1. **Paper, ink, one signal.** Most of a screen is paper, the text is ink, and
   orange appears once or twice: the action that matters and the signal corner.
   Colour is a decision, not decoration.
2. **Every shape keeps a sharp corner.** A rounded container keeps exactly one
   corner square, the signal corner, where the mark's orange square sits. That
   single cut is what makes a shape Byard's and not anyone's.
3. **Two poles, nothing timid in between.** Corners are either cut (0) or
   generously round (16 and up). A 6 px radius is a shape with no opinion.
4. **Motion is shape.** Things do not fade and slide so much as change form:
   the sharp corner rounds on hover, every corner snaps square on press, a
   leaf flips to its mirror. Movement says what the pointer is doing.
5. **Print, not glass.** Shadows are hard offsets with no blur, like ink a
   little off register. Borders come from the mark's line weights. No
   gradients, glass or glow on identity surfaces.

## The mark

The mark is a lowercase **b** built from two blocks, a straight stem and a
squared bowl, inside a thin registration frame. Three hollow corner markers sit
on the frame; the fourth corner is a solid orange square.

| File | Use |
|------|-----|
| `assets/brand/byard-mark-light.svg` | Light grounds |
| `assets/brand/byard-mark-dark.svg` | Dark grounds |
| `assets/brand/byard-icon.svg`, `logo.png` at the root | App icon and favicon: always the dark tile, whatever the page theme |
| `assets/brand/byld-icon.svg`, `byld-file-*.svg` | The byld language and its files |

- Use the files as they are. Do not recolour, outline, rotate, animate or
  redraw the mark, and never separate the orange square from the b. The motion
  language is for the interface, never for the logo.
- Keep clear space of one corner-marker width (about 8% of the mark) around it.
- The full mark from 48 px up; below that, the icon. The icon from 24 px.
- Swap the light and dark marks with `prefers-color-scheme` (a `<picture>` on
  the web) wherever the theme can change.

## Colour

Every value below is in `crates/byard-cli/examples/identity/byard.toml`, light
and dark, under the same names (`paper_100` there is `t.paper100` in byld).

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
| `signal-500` | `#E0531A` | `#FF6A2B` | The action colour: a fill or a shape |
| `signal-600` | `#B23F0C` | `#FF8F5C` | Signal as text or a link on paper |
| `signal-100` | `#FBDCCC` | `#3D1E10` | A selected or highlighted surface |
| `on-signal` | `#101114` | `#101114` | Text on `signal-500`: ink, never white |
| `cobalt-500` | `#2A56E0` | `#86A2FF` | Focus rings, links in running text, info |
| `success-500` | `#00707A` | `#4FD1C5` | Done and success, with a word or icon |
| `warning-500` | `#8F5300` | `#F2B65A` | Warnings, with a word or icon |
| `danger-500` | `#B8174A` | `#FF7AA2` | Errors and destructive actions, with a word or icon |

Rules:

- **Proportion.** Roughly 80% paper, 15% ink, 5% signal. One `signal-500` fill
  per region of a screen: if two buttons are orange, neither is primary.
- **Text contrast.** Every `ink-*`, `signal-600`, `cobalt-500` and status
  token holds 4.5:1 or more on every paper step, in both schemes.
  `signal-500` is 3.1:1 to 3.7:1 on light paper: a fill, a shape or text of
  24 px and up, never body text.
- **On orange, ink.** White on `signal-500` fails contrast. Text and icons on
  it are `on-signal`.
- **Cobalt is the counterpoint, not a second brand colour.** It is for focus
  and information, and never sits beside orange as its equal.
- **Status never rides on hue alone.** `danger-500` is a crimson, 36° away from
  the signal's orange, but it still carries a word or an icon, and a danger
  fill never sits next to a signal fill.
- **`line-100` is never the only edge of a control.** It is about 1.5:1, below
  the 3:1 a control's border needs; use `line-200` there.
- **byard-base roles.** The identity theme also maps the built-in roles
  (`primary` is `signal-500`, `surface` is `paper-100`, `outline` is
  `line-200`, and so on), so `Toggle`, `TextField` and anything else that reads
  a role follows without being told.

## Type

| Family | Token family | Use |
|--------|--------------|-----|
| Space Grotesk (variable, 300 to 700) | `display` | Display and headline styles: names, headings, big numbers |
| Manrope (variable, 200 to 800) | `ui` | Body and label styles: all interface and running text |
| Space Mono (400 and 700) | `mono`, `mono_bold` | Code, technical labels, version tags, figures |

Space Grotesk was drawn from Space Mono, so the two read as one family with two
voices. All three are SIL OFL 1.1; the files and licences are in
`crates/byard-cli/examples/assets/fonts/`.

| Style | Size / line | Weight | Use |
|-------|-------------|--------|-----|
| `display_xl` | 96 / 88 | bold, -3.8 px | The cover name, once per screen at most |
| `display_lg` | 64 / 60 | bold, -1.9 px | Landing heroes and splash screens |
| `display_md` | 48 / 48 | bold, -1 px | Section openers, big numerals |
| `headline_lg` | 32 / 36 | bold | Page titles |
| `headline_md` | 24 / 30 | semibold | Sections and dialog titles |
| `headline_sm` | 20 / 26 | semibold | Card titles |
| `body_lg` | 18 / 28 | regular | Lead paragraphs and long-form docs |
| `body_md` | 15 / 24 | regular | Default text |
| `body_sm` | 13 / 20 | regular | Captions and metadata, in `ink-200` |
| `label_lg` | 15 / 20 | bold | Buttons and primary tabs |
| `label_md` | 13 / 16 | semibold | Chips, menus, form labels |
| `label_sm` | 11 / 14 | bold, +0.9 px | Badges and overlines, typed in capitals |
| `mono_md` | 14 / 22 | 400 | Code blocks |
| `mono_sm` | 12 / 18 | 400 | Inline code, file and token names |
| `mono_caps` | 11 / 14 | 700, +0.7 px | Version tags, keycaps, technical overlines, in capitals |
| `mono_numeral` | 32 / 36 | 700 | Stats and counters, so digits line up |

Rules:

- Display sizes track tight so the face reads as solid blocks, like the mark.
  Body text is never tracked.
- Sentence case everywhere except `label_sm` and `mono_caps`, which you type in
  capitals yourself: no style changes case.
- No italics: none of the three faces ships one here. Emphasis is weight.
- Keep `body_md` and `body_lg` lines to about 70 characters, and code blocks to
  about 64 columns: Space Mono is wide.
- A number someone compares (a size, a time, a count) is set in Space Mono.

## Shape

The signature. A shape is a theme token, and most have four corners: top left,
top right, bottom right, bottom left, as a `radius:` quad takes them.

| Token | Corners | For |
|-------|---------|-----|
| `radius_0` | 0 | Frames, dividers, the pressed state |
| `radius_1` | 2 | Inline code, keycaps (the mark's stem is `rx 2`) |
| `radius_2` | 8 | Checkboxes, menu items |
| `radius_3` | 16 | List rows |
| `radius_4` | 28 | Large media |
| `radius_5` | 48 | Hero tiles |
| `radius_full` | 9999 | Toggles, avatars, badges |
| `shape_ticket_sm` | 8 8 0 8 | Controls 32 px tall or less |
| `shape_ticket` | 16 16 0 16 | Buttons and inputs |
| `shape_card` | 28 28 0 28 | Cards, sheets, dialogs |
| `shape_leaf` / `shape_leaf_alt` | 28 0 28 0 / 0 28 0 28 | Feature cards, media, quotes, alternating |
| `shape_tab` | 16 16 0 0 | Tabs and segments: cut where they meet the panel |
| `shape_arch` | 9999 9999 0 0 | The active nav indicator, media crops |
| `shape_drop` | 9999 9999 0 9999 | Chips and the floating action |
| `shape_notch` | 0 9999 9999 9999 | Tooltips and speech bubbles |

```byld,ignore
// Uses the identity theme in crates/byard-cli/examples/identity.
Box #[bg: t.paper000, border: t.line100, border_width: 1, radius: t.shapeCard, p: 24] {
    Text("A card") #[typo: t.headlineSm, color: t.ink100]
}
```

Rules:

- **The signal corner.** Every rounded container keeps one corner sharp: the
  bottom right. A plain uniform radius on a container (`radius: 12`) is off
  identity; plain radii are for the small parts in the table above.
- **The signal corner follows reading direction.** In a right-to-left layout it
  is the bottom left. The engine has no logical corners yet, so mirror the quad
  yourself (`(16, 16, 16, 0)`) until it does.
- **Anchored surfaces cut toward their anchor.** A menu, popover or tooltip
  makes sharp the corner nearest the thing that opened it: a menu that drops
  below a button's left edge is sharp top left. The cut points at the cause.
  Everything else, sharp bottom right.
- **Nested shapes stay concentric.** An inner container's round corners are the
  outer radius minus the padding between them, never below `radius_1`, and its
  sharp corner sits in the same corner as its parent's.
- **Size decides the ticket.** A control 32 px tall or less takes
  `shape_ticket_sm`; a round corner is never more than half the height, except
  on a pill.
- **Leaves alternate.** In a row or grid, neighbours take `shape_leaf` and
  `shape_leaf_alt` so they face each other.
- **One organic shape per screen at most**, and only for decoration or a
  loader. Never invent a radius outside the scale: add it to the theme or use
  one that is there.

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
| `shadow-signal` | `(x: 6, y: 6, blur: 0, color: signal-500)` | One element per screen: the hero card or the main action |

- Shadows have no blur, ever. A blurred shadow is Material's elevation, not
  Byard's print. The `"sm"` to `"2xl"` presets are off identity.
- The focus ring is a `border-frame` outline in `cobalt-500`, offset 4 px,
  shown on `focus_visible` only. It holds 4.7:1 or more on every surface.

## Motion

Corners morph, shadows land, sharp corners snap. In byld that is springs, which
the identity theme names under `[theme.motion]`.

| Token | Value | For |
|-------|-------|-----|
| `springMorph` | stiffness 520, damping ratio 0.5 | Shape changes on hover and focus: it overshoots and settles |
| `springPress` | stiffness 1800, damping ratio 1.0 | The press: fast and with no bounce |
| `springSettle` | stiffness 300, damping ratio 0.85 | Things that enter and leave |
| `durationSnap` | 90 ms | A cut that should still read as motion |
| `durationQuick` | 160 ms | Colour and border changes |
| `durationBase` | 260 ms | The scheme cross-fade |
| `durationSlow` | 420 ms | Sheets and menus that enter |
| `durationAmbient` | 900 ms | Loops of decorative tiles and loaders |

What each state does to an interactive element:

| State | Shape | Position and shadow | Colour |
|-------|-------|---------------------|--------|
| Rest | Its token (`shape_ticket`, `shape_card`) | `shadow-hard-md` on the primary, none on the rest | Its fill |
| Hover | The signal corner rounds (`radius_full`), a leaf flips | Lifts 2 px, the shadow grows one step | `signal-100` behind an outlined control |
| Pressed | Every corner to `radius_0` | Moves onto its shadow, which drops to none | Unchanged |
| Focus visible | Unchanged | Unchanged | The cobalt ring |
| Selected | `shape_tab` or a `border-frame` | Unchanged | `signal-100` ground, `ink-100` text |
| Disabled | Its token | No shadow, no lift | `ink-300` text, `line-100` border |

```byld,ignore
// The primary action, from crates/byard-cli/examples/identity.
Box #[bg: t.signal500, border: t.ink100, border_width: 3,
      radius: t.shapeTicket with t.springMorph,
      shadow: (x: 4, y: 4, blur: 0, color: t.ink100) with t.springMorph,
      p: (12, 24), a11y_role: button, tap => build()] {
    on hover {
        radius: t.radiusFull with t.springMorph
        translate: (-2, -2) with t.springMorph
        shadow: (x: 6, y: 6, blur: 0, color: t.ink100) with t.springMorph
    }
    on pressed {
        radius: t.radius0 with t.springPress
        translate: (4, 4) with t.springPress
        shadow: (x: 0, y: 0, blur: 0, color: t.ink100) with t.springPress
    }
    on focus_visible { outline: t.cobalt500, outline_width: 2.5, outline_offset: 4 }
    Text("Build the app") #[typo: t.labelLg, color: t.onSignal]
}
```

- Shape, position and shadow move on `springMorph` and `springPress`. Colour
  moves on a duration, never on an overshooting spring: a colour that
  overshoots flashes.
- Motion answers the pointer. Nothing in the identity moves on its own except a
  loader.
- **Reduced motion.** When the system asks for less motion, keep colour changes
  and drop every morph, lift and offset. The web pages do this with
  `prefers-reduced-motion`. The engine does not report the setting yet; until
  it does, an app cannot honour this rule, and that is a gap to close, not a
  rule to drop.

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
Capitals only where a style asks for them.

## Reviewing a change against this page

Before a pull request that changes how anything looks:

- [ ] Every colour is a token. No hex literal in a view outside a sample that is
      about colour.
- [ ] One `signal-500` fill per region, with `on-signal` text on it.
- [ ] Every rounded container keeps its signal corner; no stray uniform radius.
- [ ] Shadows are hard; no preset elevation.
- [ ] Hover morphs, press snaps square, focus shows the cobalt ring.
- [ ] Text is in a type token, and numbers people compare are in Space Mono.
- [ ] Both schemes checked (`byard shot --light` and `--dark`).

## Where it is used, and where it is not yet

| Place | State |
|-------|-------|
| The mark and icons (`assets/brand/`) | In the identity |
| The home page (`site/`) | In the identity, in CSS |
| The guide (`docs/guide/byard.css`) | In the identity, with a smaller set of tokens |
| `crates/byard-cli/examples/identity` | In the identity, as a theme any app can copy |
| `byard-base`, the engine's default theme | Neutral and close to Material 3, on purpose for now |
| `byard new`'s template | Blue on dark grey: not yet |
| The guide's samples and the feature examples | Mostly blue and purple literals: not yet |
