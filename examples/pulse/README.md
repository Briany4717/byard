# Pulse

A drum machine: six voices, sixteen steps, four patterns. The voices are
synthesised in Rust on the audio thread and the clock that moves the playhead
is the sound card's own, so what you see is what you hear.

```bash
cargo run -p pulse
```

Space plays and stops. Drag the tempo dial up or down; it clicks into place
every 2 bpm. Click a step to turn it on or off.

Or draw it to a PNG without opening a window:

```bash
cargo run -p pulse -- --shot pulse.png
```

Or follow the view while editing it:

```bash
cargo run -p pulse -- --dev
```

On Linux it builds against ALSA, so it needs `libasound2-dev`. With no sound
card it says so once and the steps keep running in silence.

## What it is made of

- `src/main.byd`: the view. The grid, the dial, the swing strip and the meter
  are drawn in Byld; the playhead prints the steps it plays in amber and they
  dry back to ink.
- `src/lib.rs`: the `Drums` controller the view talks to. It holds the song
  and streams the step that is sounding and the output level.
- `src/sound.rs`: the sequencer and the six voices: a falling sine for the
  kick, filtered noise for the snare, clap and hats, two knocks for the rim.
- `src/output.rs`: the sound card, through cpal, and the silent clock that
  stands in for it.
