# Sky

The night sky over San Pedro de Atacama on 16 December, from 21:00 to 05:00:
the whole sky on one chart, with the zenith in the middle and the horizon at
the rim.

```bash
cargo run -p sky
```

Drag along the clock on the right, or use the arrow keys, and the sky turns
about the south celestial pole: Orion climbs and sets, and the Southern Cross
comes up after midnight. Pick a figure on the left and its lines are drawn one
after another in light. Tap a star for what it is and how high it stands; under
the figures are the four brightest of those up at the time shown.

Or draw it to a PNG without opening a window, while Orion is being drawn:

```bash
cargo run -p sky -- --shot sky.png
```

Or follow the view while editing it:

```bash
cargo run -p sky -- --dev
```

## What it is made of

- `src/stars.rs`: about sixty stars, written out by hand with their places
  for J2000, magnitudes, distances and kinds, rounded.
- `src/sky.rs`: the arithmetic of the night: sidereal time, a star's altitude
  and azimuth from a latitude, and where that falls on the chart.
- `src/lib.rs`: the `Chart` controller the view calls with a minute of the
  night, and the window.
- `src/main.byd`: the chart on one canvas, the figures drawn as dashes that
  slide into place, a tap target for each star that is up, and the panels, with
  the parts of the examples' `kit`.

The places are good to about a degree, which is plenty for a chart
this size, but it is a sample: precession, refraction and the Moon are left
out.
