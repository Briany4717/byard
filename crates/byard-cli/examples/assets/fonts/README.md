# Example font assets

Byard's typefaces, and the ones the font tests were written against, shared by every example that declares `[assets.fonts]`
(and by the font-family tests, which resolve these paths from the workspace
root). The variable faces carry a `wght` axis, so they exercise the RFC-0034 weight axis and
the family selector through the same file.

| File | Family | Axis | License |
|---|---|---|---|
| `MonaSans-Variable.ttf` | Mona Sans | `wdth 75..125`, `wght 200..900` | SIL OFL 1.1, `OFL-MonaSans.txt` |
| `GeistMono-Variable.ttf` | Geist Mono | `wght 100..900` | SIL OFL 1.1, `OFL-GeistMono.txt` |
| `SpaceGrotesk-Variable.ttf` | Space Grotesk | `wght 300..700` | SIL OFL 1.1, `OFL-SpaceGrotesk.txt` |
| `Manrope-Variable.ttf` | Manrope | `wght 200..800` | SIL OFL 1.1, `OFL-Manrope.txt` |
| `SpaceMono-Regular.ttf` | Space Mono | static 400 | SIL OFL 1.1, `OFL-SpaceMono.txt` |

Mona Sans and Geist Mono are the identity's faces (`docs/design/identity.md`):
the first for everything that is read, the second for code and figures. They are
the same files the site serves, unpacked from WOFF2.

Space Grotesk and Manrope stay for `font_families` and the font tests. They are
deliberately unalike, a geometric display face and a humanist UI face, so "the two
families render differently" is a claim about the engine rather than about two
cuts of the same design. Space Mono stays for a test that needs a face with no Ω.
