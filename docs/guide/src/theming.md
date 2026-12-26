# Theming

```byld
View Main() {
    inject Theme as t

    Column #[bg: t.surface, p: 32, gap: 20, width: 460] {
        Text("Theme runtime") #[typo: t.headlineLarge, color: t.onSurface]
        Text("Colour, type and shape come from the theme, so there are no hex literals here.")
            #[typo: t.bodyLarge, color: t.onSurfaceVariant]

        Column #[bg: t.primaryContainer, radius: t.cornerXl, p: 20, gap: 8] {
            Text("Primary container") #[typo: t.titleLarge, color: t.onPrimaryContainer]
            Box #[bg: t.primary, radius: t.cornerMd, p: (10, 16)] {
                Text("Primary") #[typo: t.labelLarge, color: t.onPrimary]
            }
            Box #[bg: t.primary.alpha(0.16), radius: t.cornerMd, p: (6, 12)] {
                Text("Primary at 16%") #[typo: t.labelLarge, color: t.onPrimaryContainer]
            }
        }

        Row #[gap: 12, align: center] {
            Toggle #[bind: t.dark, bg: t.primary, width: 52, height: 30]
            Text("Scheme: {t.mode}") #[typo: t.bodyLarge, color: t.onSurfaceVariant]
        }
    }
}
```

A theme is the app's colours, type scale, corner shapes and fonts, written once in
`byard.toml` and read from views by name. Change the theme and every screen follows.
Change the scheme, light to dark, and the colours cross-fade.

## Reading the theme

`inject Theme as t` gives the view a handle on it. Then `t.name` is a token:

| Kind | Examples | Used as |
|------|----------|---------|
| Colour | `t.primary`, `t.onSurface`, `t.surfaceContainer` | `bg:`, `color:`, `border:` |
| Type | `t.headlineLarge`, `t.bodyMedium` | `typo:` |
| Shape | `t.cornerMd`, `t.cornerXl` | `radius:` |
| Motion | `t.springSpatialFast`, `t.durationShort2` | after `with`, see [motion](motion.md#named-motion) |
| Scheme | `t.dark`, `t.mode` | `t.dark` is a `Bool` you can write, and `t.mode` is its name as text |

Tokens are spelt in `snake_case` in `byard.toml` and in `camelCase` in byld:
`primary_container` is `t.primaryContainer`. A token that the theme does not have is
an error, and it names the four places it looked (colour, type, shape and motion):

```byld,fails
View Main() {
    inject Theme as t
    Text("x") #[color: t.primry]
}
```

```diagnostic
error[UnknownThemeToken]: theme `byard-base` declares no token `primry`
```

`color.alpha(0.16)` is a colour at an opacity, so a translucent tint follows the
theme and the scheme instead of being a hex of its own. The opacity is held between
0 and 1. It looks the way the design tool shows it: the blend is in sRGB, so Material's 10%
state layer over its container is `(118, 98, 173)` on `#6750A4`, not the stronger colour a
blend in linear light gives.

Writing `t.dark` flips the scheme: `Toggle #[bind: t.dark]` is a dark mode switch, and
so is `Button("flip") => t.dark = !t.dark`.

`window.system_dark` is what the system asks for. An app where you choose among light, dark
and the system's writes it to `t.dark` when that is the choice.

### Colours chosen while the app runs

A program can put colours over those of its theme: `t.lightColors` for the light scheme and
`t.darkColors` for the dark one. Each is a map from a token's name to its colour, as text or
as a number, so it can come from a file, a service or whoever uses the app:

```byld
View Main() {
    inject Theme as t

    Column #[bg: t.surface, p: 24, gap: 12] {
        Text("What do you want it to look like?") #[color: t.onSurface]
        Row #[gap: 8] {
            Button("Sand") => t.lightColors = ["surface": "#F4ECD8", "on_surface": "#3B2F1E"]
            Button("Sea") => t.lightColors = ["surface": "#E3F1F4", "on_surface": "#12323B"]
            Button("As it was") => t.lightColors = [:]
        }
    }
}
```

Writing a map takes the place of the one before. A token that is not in it keeps the theme's
colour, and a name the theme does not have is left out. The colours cross-fade in the theme's
`transition`, as a change of scheme does, and what Byard draws by itself, such as a control or
the background of a window, changes with them.

## The built-in theme

With no `[theme]` at all you get `byard-base`, which is close to Material 3. Every
colour role has a light and a dark value:

- the accents, each with an `on` colour, a container and an `on` colour for the
  container: `primary`, `secondary`, `tertiary` and `error`;
- the surfaces, from `surfaceContainerLowest` through `surfaceContainerLow`,
  `surfaceContainer` and `surfaceContainerHigh` to `surfaceContainerHighest`, plus
  `surface`, `surfaceDim`, `surfaceBright`, `surfaceVariant`, `onSurface`,
  `onSurfaceVariant`, `background` and `onBackground`;
- `outline` and `outlineVariant`;
- the inverse roles for a snackbar or a tooltip, which are dark on a light app and
  light on a dark one: `inverseSurface`, `inverseOnSurface` and `inversePrimary`;
- `scrim` and `shadow`, both black. A modal overlay dims the page with `scrim` at 32%,
  so a theme that declares another `scrim` changes every dialog at once;
- the fixed roles, which are the same colour in both schemes, for something that must
  not change with the scheme: `primaryFixed`, `primaryFixedDim`, `onPrimaryFixed` and
  `onPrimaryFixedVariant`, and the same four for `secondary` and `tertiary`.

A window is painted in `background` before anything in it is drawn, and text with no
`color` is in `onSurface`, so a view that names no colour reads in light and in dark. A
window that is `transparent` has nothing behind it.

The type scale is `displayLarge`, `displayMedium`, `displaySmall`, `headlineLarge`,
`headlineMedium`, `headlineSmall`, `titleLarge`, `titleMedium`, `titleSmall`,
`bodyLarge`, `bodyMedium`, `bodySmall`, `labelLarge`, `labelMedium` and `labelSmall`,
plus the short names `display`, `headline`, `title`, `body`, `caption` and `label`.
Each of the fifteen has an emphasized twin, `labelLargeEmphasized` and so on: the same
size and spacing at the next weight up (regular becomes medium, medium becomes bold).

The shapes are `cornerNone` (0), `cornerXs` (4), `cornerSm` (8), `cornerMd` (12),
`cornerLg` (16), `cornerLgIncreased` (20), `cornerXl` (28), `cornerXlIncreased` (32),
`cornerXxl` (48) and `cornerFull`.

The motion tokens are the six springs of Material 3 Expressive and its sixteen
durations; they are listed under [named motion](motion.md#named-motion).

## Declaring your own: `byard.toml`

Everything is under `[theme]`. Every table is optional and every mistake is an error
that names the token, because a theme token that was silently dropped is a visual
regression nobody can find.

```toml
[theme]
name = "demo"
extends = "byard-base"
scheme = "system"
transition = 300

[theme.color.light]
primary = "#6750A4"
on_primary = "#FFFFFF"
surface = "#FEF7FF"
on_surface = "#1D1B20"

[theme.color.dark]
primary = "#D0BCFF"
on_primary = "#381E72"
surface = "#141218"
on_surface = "#E6E0E9"

[theme.typography]
headline_large = { size = 32, weight = "regular" }
body_large = { size = 16, weight = "regular", tracking = 0.5 }

[theme.shape]
corner_md = 12
corner_xl = 28

[theme.breakpoints]
md = 640
lg = 1024

[theme.motion]
spatial_fast = { stiffness = 800, damping_ratio = 0.6 }
short_2 = 100
```

Every key is checked. A table or key the theme does not read (`[theme.motions]`, `[theme.colour]`) is an
error that names it and suggests the closest one, not something quietly ignored.

- **`name`** is the theme's name, shown in messages.
- **`extends`** is `"byard-base"`, or the name of a dependency whose theme this one
  builds on. See [packages](packages.md).
- **`scheme`** is the scheme the app starts in: `"light"`, `"dark"`, or `"system"`.
  `"system"` follows the operating system's appearance, from the first frame and when it
  changes. On Linux it is what the desktop's settings portal says.
- **`transition`** is how many milliseconds a scheme flip takes to cross-fade every
  colour token, in a colour space where the middle of the fade does not turn grey.
  Without it the flip is a cut.
- **`[theme.color.light]` and `[theme.color.dark]`** hold colours as `#RRGGBB` or
  `#RGB`. A token you leave out keeps the built-in value, and a dark scheme falls back
  to the light one.
- **`[theme.typography]`** declares text styles: `{ size, family, weight, tracking,
  line_height }`. Only `size` is required. `tracking` and `line_height` are in pixels at
  that size and grow with it where a `size:` replaces the token's; with no `line_height` a
  line is 1.2 times the size. A `TextField` keeps that height and takes the tracking. `weight` is `thin`, `light`, `regular`,
  `medium`, `semibold`, `bold` or `black`, and `family` names one of your fonts.
- **`[theme.shape]`** declares corner radii: a number for all four corners, or a list
  of four for a shape that is round in some corners and sharp in others. See
  [shapes with four corners](#shapes-with-four-corners).
- **`[theme.motion]`** names springs and durations for `with`: a table with `stiffness`
  and a `damping_ratio` is a spring, a whole number is a duration in milliseconds. See
  [named motion](motion.md#named-motion).
- **`[theme.breakpoints]`** names widths for [responsive styles](styling.md#responsive-styles).

A token you declare is used by name. With `hero = { size = 44, weight = "bold" }` and
`label = { size = 12 }` added under `[theme.typography]`, this works:

```byld,ignore
// Uses tokens declared in byard.toml, which a sample cannot see.
View Main() {
    Text("Aura") #[typo: hero]
    Text("a quiet line") #[typo: label]
}
```

A `typo` is written bare, as above, or through the theme as `t.hero`. A screen says
which *kind* of text it shows, and the theme says how that looks.

## Shapes with four corners

A shape token is one radius, or four. A list gives each corner its own, in the order a
`radius:` quad takes them: top left, top right, bottom right, bottom left.

```toml
[theme.shape]
stem = [4, 2, 2, 4]
body = [2, 12, 12, 2]
d_start = [9999, 0, 0, 9999]
```

`radius: t.body` is then the same as writing `radius: (2, 12, 12, 2)`, and the shape
lives in the theme with the colours: a design system whose shapes mix round and sharp
corners names each one once, and a screen says which shape a thing has, not its four
numbers. A `with` moves each corner on its own, so one shape token morphs into another:

```byld,ignore
// Uses the shape tokens declared in byard.toml above.
View Main() {
    inject Theme as t
    Box #[bg: t.primary, width: 160, height: 48, radius: t.body with anim.easeOut(160ms)] {
        on pressed { radius: t.dStart with anim.easeOut(90ms) }
    }
}
```

A list of anything but four lengths, or a negative radius, is an error in `byard.toml`
that shows both forms. A four-corner token is a radius and nothing else: where a single
length is wanted, as in `p:`, it is a type error. The examples' `kit` package
(`crates/byard-cli/examples/assets`) builds Byard's own identity this way, with stems
and a body for its buttons.

## One colour is enough: seeds

You do not have to write a palette. Name one colour and Byard derives every role of
both schemes from it, with the tones chosen so text stays readable on whatever it
sits on:

```toml
[theme]
name = "seeded"
seed = "#1E8E3E"
transition = 300
```

That gives `primary`, `secondary`, `tertiary`, each with its `on` colour and container,
the `surface` family from `surfaceContainerLowest` to `surfaceContainerHighest`, the
inverse and fixed roles, `scrim`, `shadow`, `outline`, `error` and so on, light and dark,
from one hex. Change
the seed, save, and the whole app moves to the new hue under `byard dev`.

A colour you declare yourself wins over the derived one, so you can take the seed's
palette and pin a single role:

```toml
[theme]
seed = "#1E8E3E"

[theme.color.light]
primary = "#0B57D0"
```

The seed can also be a picture:

```toml
[theme]
seed = { image = "brand.png" }
```

The palette comes from the picture's dominant colour: the most common colour, weighted by
how colourful it is, so a small logo on a large grey background still gives the brand.
The result is the same on every machine. A missing or unreadable image is an error in
`byard.toml` that names it, and the file is watched, so replacing it updates the
running app.

The derived palette is related to Material's, but not equal to it. A seed run through
Google's tool and through Byard gives similar colours, not identical hexes.

## Fonts

Declare each typeface with a name and a file, and use it by name:

```toml
[assets.fonts]
display = "assets/fonts/SpaceGrotesk-Variable.ttf"
body = "assets/fonts/Manrope-Variable.ttf"

[theme.typography]
hero = { size = 44, family = "display", weight = "bold" }
label = { size = 12, family = "body", weight = "medium" }
```

```byld,ignore
// Uses the families declared in byard.toml above.
View Main() {
    Column #[gap: 8] {
        Text("Handgloves") #[font: display, size: 34, weight: 300]
        Text("A paragraph in the body face") #[typo: label]
    }
}
```

The name on the left, `display`, is what `font:` and a token's `family` use. The face's
own family name is read from the file, so neither has to be repeated. Fonts are loaded
once and registered for layout and drawing alike, so the text you measure is the text
you draw. A weight is a number from 100 to 900, and a variable font follows it exactly.

Naming a family you did not declare is an error, and so is a font file that cannot be
read:

```byld,fails
View Main() {
    Text("x") #[font: display]
}
```

```diagnostic
error[UnknownFontFamily]: no font family `display` is declared
```

A name that is worked out while the app runs may be a family of the computer, for an app
that lets you choose a font. `Text("x") #[font: chosen]` with `chosen` being `"Menlo"` is set
in Menlo where there is one, in the weight nearest to the one asked for. With `""`, or with
one that is nowhere, it is as if there were no `font`.

A token can name a family, which is the point of a type scale: a screen says `typo:
hero` and gets the face, the size and the weight together.

### Icon fonts and variation axes

A variable font has more axes than weight. `variations:` sets them by their four-letter tags
on a `Text` or a `TextField`:

```byld,ignore
Text("favorite") #[font: symbols, size: 24, variations: (FILL: 1, wght: 500, GRAD: 0, opsz: 24)]
```

An axis the font does not have is ignored by it. A value can move with `with`, like any other
paint value, so a filled heart can spring in:

```byld,ignore
Text("favorite") #[font: symbols, variations: (FILL: liked ? 1 : 0 with anim.spring())]
```

Icon fonts such as Material Symbols are one file whose icons are ligatures: the letters
`favorite` shape to a heart. Nothing special is needed to draw one, only the family. A name
the font does not know draws as its letters.

`wght` in `variations` is the weight. Say it there or with `weight:`, not both: an element with
both is an error (`VariationWeightConflict`), because two numbers would fight for one axis. A
`typo:` token's weight gives way to an explicit `wght`.

A text is measured with its axes, so a wider `wdth` takes more room and wraps where its own
letters say. Two things to know. A moving axis draws its glyphs again for each new value, 1/16
apart, which is a small outline per letter and nothing once the value settles; `FILL` and `GRAD`
never lay the screen out again, and an axis that changes widths does. And a line with
`variations` is drawn glyph by glyph as small images, unhinted and placed on whole pixels: right
for icons and titles, so keep body text on `weight:`.

Declare a font as an icon font to have `byard bundle` keep only the icons the program uses:

```toml
[assets.fonts]
symbols = { path = "fonts/MaterialSymbolsRounded.ttf", icons = true }
```

See [shipping](shipping.md#icon-fonts). `byard check` warns, with the line, on a `Text` in an
icon font whose name is built at run time (`IconNameNotStatic`); the bundle then ships the font
whole unless the manifest lists them:

```toml
symbols = { path = "fonts/MaterialSymbolsRounded.ttf", icons = true, icons_include = ["favorite", "home"] }
```

`byard dev` and `byard shot` load the whole font. The `text` example draws with a 3 KB one.

## The window's icon

`icon = "assets/icon.png"` in `[project]` sets the window's icon in the title bar and
taskbar on Windows and Linux, and the app's in the macOS Dock. Without it the app has
Byard's. See [shipping](shipping.md). A path that is not there is a manifest error.

## Themes in packages

A design system can ship as a package: its palette, type scale, shapes and fonts in
one dependency. An app then says `extends = "brand"` and gets all of it. See
[packages](packages.md).
