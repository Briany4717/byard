---
title: Theme tokens
description: The colour, type and shape tokens every theme has, and how views read them.
---

A view reads the theme through `inject Theme as t`. Tokens are members of
`t`, in `camelCase`: `t.primary`, `t.titleLarge`, `t.cornerMd`. A project
overrides any of them, or adds its own, in [`byard.toml`](/reference/manifest/#theme).

```byld
View Main() {
    inject Theme as t
    Box #[bg: t.primaryContainer, radius: t.cornerLg, p: 16] {
        Text("Themed") #[typo: t.titleMedium, color: t.onPrimaryContainer]
    }
}
```

## Colours

Every colour has a light and a dark value; `t.dark` is the active scheme, and
assigning it switches (with a cross-fade if `[theme] transition` is set).

| Token | Use |
|---|---|
| `primary`, `onPrimary` | The main accent, and content on it |
| `primaryContainer`, `onPrimaryContainer` | A softer accent surface, and content on it |
| `secondary`, `onSecondary` | A second accent |
| `secondaryContainer`, `onSecondaryContainer` | Its softer surface |
| `background`, `onBackground` | The window behind everything |
| `surface`, `onSurface` | Cards, sheets, panels |
| `surfaceContainerLow`, `surfaceContainer`, `surfaceContainerHigh` | Surfaces at increasing elevation |
| `onSurfaceVariant` | Secondary text on surfaces |
| `outline`, `outlineVariant` | Borders and dividers |
| `error`, `onError` | Errors |

`[theme] seed = "#RRGGBB"` derives all of them, for both schemes, from one
colour, with contrast between each colour and its `on` pair checked against
WCAG.

## Type

Material 3's scale, plus short aliases:

| Token | Size | Weight |
|---|---|---|
| `displayLarge`, `displayMedium`, `displaySmall` | 57, 45, 36 | regular |
| `headlineLarge`, `headlineMedium`, `headlineSmall` | 32, 28, 24 | regular |
| `titleLarge`, `titleMedium`, `titleSmall` | 22, 16, 14 | regular, medium, medium |
| `bodyLarge`, `bodyMedium`, `bodySmall` | 16, 14, 12 | regular |
| `labelLarge`, `labelMedium`, `labelSmall` | 14, 12, 11 | medium |
| `display`, `headline`, `title`, `body`, `caption` | 36, 24, 20, 14, 12 | regular |
| `label` | 11 | medium |

`typo: t.titleMedium` sets size, weight, tracking and (if the token names one)
the font family at once.

## Shapes

| Token | Radius |
|---|---|
| `cornerNone` | 0 |
| `cornerXs` | 4 |
| `cornerSm` | 8 |
| `cornerMd` | 12 |
| `cornerLg` | 16 |
| `cornerXl` | 28 |
| `cornerFull` | fully round |

## Breakpoints

None are built in. A project declares its own under `[theme.breakpoints]`,
and styles compare against them with `on width >= md`.
