# Brand (provisional)

The identity is not decided yet; it will be at the 0.1 release. Until then,
everything the site shows about the brand lives in this folder, so deciding
it later is editing files here and nothing else.

| File | What it holds |
|---|---|
| `brand.mjs` | The name, tagline, description, language and CLI names, repository link, logo paths |
| `brand.css` | The accent colour, the tinted grays for both schemes, the two typefaces |
| `logo-light.svg`, `logo-dark.svg` | Placeholder wordmarks, one per scheme |
| `fonts/` | The typefaces (the same two the Byard examples ship with, SIL Open Font License) |

Rules the pages follow so this stays true:

- No page writes the product name as a literal where the brand name is meant:
  headings and prose that name the product are the only exceptions, and they
  are few enough to search for.
- No page sets a colour or a font. Components use the `--sl-color-*` and
  `--brand-font-*` properties.
- Screenshots of example apps show Byard's rendering, not the brand; they do
  not need to change when the brand does.
