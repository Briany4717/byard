# Packages

A package of views with a look of its own, and an app that uses it.

- `ui/` is the package: a typeface, a theme made from one colour, and the views `Card`,
  `Button`, `Badge`, `Counter` and `Setting`.
- `app/` depends on it by its path. It has no font and no colour of its own, and is also the
  package's gallery: one view a page, and the package's tests in `tests/`.
- `over_http/` is the same app with the package from a registry, by a version.

```sh
byard check crates/byard-cli/examples/packages/app
byard test crates/byard-cli/examples/packages/app
byard shot crates/byard-cli/examples/packages/app --view Counters -o counters.png
```

What to look for:

- `use ui as u` names the package once, and `u.Card(…)`, `u.gap` and `u.Variant.outlined` are
  its view, its constant and its enum. Where a parameter says which enum it takes, `.tonal` is
  enough.
- `u.Button` is the package's and `Button` is the language's, in the same file. Inside the
  package a bare `Button` is the language's too, so one is made from the other.
- `fill` and `Caption` are `private`: the package uses them, and `u.Caption(…)` in the app is
  a `PrivateName` error.
- `extends = "ui"` in `app/byard.toml` brings the theme, and the font is found inside the
  package. A view of the package names it `ui/Display`, whatever the app calls the package.
- The package checks on its own: `byard check crates/byard-cli/examples/packages/ui`.
