# Example font assets

Byard's typefaces, and the display face the identity used before, shared by every example that declares `[assets.fonts]`
(and by the font-family tests, which resolve these paths from the workspace
root). The two variable faces carry a `wght` axis, so they exercise the RFC-0034 weight axis and
the family selector through the same file.

| File | Family | Axis | License |
|---|---|---|---|
| `Gantari-Variable.ttf` | Gantari | `wght 100..900` | SIL OFL 1.1, `OFL-Gantari.txt` |
| `SpaceGrotesk-Variable.ttf` | Space Grotesk | `wght 300..700` | SIL OFL 1.1, `OFL-SpaceGrotesk.txt` |
| `Manrope-Variable.ttf` | Manrope | `wght 200..800` | SIL OFL 1.1, `OFL-Manrope.txt` |
| `SpaceMono-Regular.ttf` | Space Mono | static 400 | SIL OFL 1.1, `OFL-SpaceMono.txt` |

Those two are deliberately unalike: Space Grotesk is a geometric display face and
Manrope a humanist UI face, so "the two families render differently" is a claim
about the engine rather than about two cuts of the same design. Gantari is the identity's display face; Space Grotesk stays because the font
tests and several examples were written against it. Space Mono is
the identity's code and numeral face (see `docs/design/identity.md`); it has no
variable axis and the identity uses only its regular weight, so it ships as one
file.
