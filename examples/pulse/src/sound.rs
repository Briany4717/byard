//! The six voices and the clock that plays them.
//!
//! Everything here runs on the audio thread, one sample at a time, so none of
//! it allocates, locks or waits. The voices are plain synthesis: a sine with a
//! falling pitch for the kick, filtered noise for the rest.

use std::f32::consts::TAU;

/// The tracks, top to bottom, in the order the view lists them.
pub const TRACKS: usize = 6;
/// Steps in a bar, each a sixteenth note.
pub const STEPS: usize = 16;

/// What to play: which steps of each track sound, how fast and how swung.
#[derive(Clone, Debug, PartialEq)]
pub struct Song {
    /// One row a track, one column a step.
    pub grid: [[bool; STEPS]; TRACKS],
    /// Beats a minute, four steps to the beat.
    pub bpm: f32,
    /// How long the first step of each pair lasts, as a share of the pair:
    /// 0.5 is straight, about 0.66 is a triplet feel.
    pub swing: f32,
    /// Whether the clock runs.
    pub playing: bool,
}

impl Default for Song {
    fn default() -> Self {
        Self {
            grid: [[false; STEPS]; TRACKS],
            bpm: 118.0,
            swing: 0.58,
            playing: false,
        }
    }
}

impl Song {
    /// How long `step` lasts, in seconds.
    fn step_len(&self, step: usize) -> f32 {
        let pair = 2.0 * 60.0 / self.bpm.max(1.0) / 4.0;
        if step % 2 == 0 {
            pair * self.swing
        } else {
            pair * (1.0 - self.swing)
        }
    }
}

/// One track's sound, started again by every hit.
#[derive(Clone, Copy, Default)]
struct Voice {
    /// Samples since the hit, or `None` while it is silent.
    age: Option<u32>,
    phase: f32,
    low: f32,
    band: f32,
}

/// The clock and the voices: turns a [`Song`] into samples.
pub struct Sequencer {
    rate: f32,
    voices: [Voice; TRACKS],
    noise: u32,
    /// Samples left before the next step sounds.
    wait: f32,
    /// The step that sounds next.
    next: usize,
    playing: bool,
    heard: Option<usize>,
    level: f32,
}

impl Sequencer {
    /// A silent sequencer for output at `rate` samples a second.
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn new(rate: u32) -> Self {
        Self {
            rate: rate as f32,
            voices: [Voice::default(); TRACKS],
            noise: 0x9E37_79B9,
            wait: 0.0,
            next: 0,
            playing: false,
            heard: None,
            level: 0.0,
        }
    }

    /// The step sounding now, while the clock runs.
    #[must_use]
    pub fn heard(&self) -> Option<usize> {
        self.heard
    }

    /// How loud the output has been lately, from 0 to 1, falling back slowly
    /// after a hit as a meter's needle does.
    #[must_use]
    pub fn level(&self) -> f32 {
        self.level
    }

    /// Fills `out`, `channels` samples a frame, playing `song`.
    #[allow(clippy::cast_precision_loss)]
    pub fn render(&mut self, out: &mut [f32], channels: usize, song: &Song) {
        if song.playing != self.playing {
            self.playing = song.playing;
            self.next = 0;
            self.wait = 0.0;
            self.heard = None;
        }
        let mut peak = 0.0_f32;
        let frames = out.len() / channels.max(1);
        for frame in out.chunks_mut(channels.max(1)) {
            if self.playing {
                if self.wait <= 0.0 {
                    let step = self.next;
                    for (track, row) in song.grid.iter().enumerate() {
                        if row[step] {
                            self.hit(track);
                        }
                    }
                    self.heard = Some(step);
                    self.next = (step + 1) % STEPS;
                    self.wait += song.step_len(step) * self.rate;
                }
                self.wait -= 1.0;
            }
            let sample = self.sample();
            peak = peak.max(sample.abs());
            frame.fill(sample);
        }
        // Down by half every 150 ms, unless something louder comes.
        let fall = (-(frames as f32) / (self.rate * 0.15)).exp2();
        self.level = peak.max(self.level * fall);
    }

    fn hit(&mut self, track: usize) {
        self.voices[track] = Voice {
            age: Some(0),
            ..Voice::default()
        };
        // The closed hat cuts the open one short, as on a real kit.
        if track == 3 {
            self.voices[4].age = None;
        }
    }

    fn white(&mut self) -> f32 {
        // xorshift32: noise needs to be cheap, not good.
        let mut x = self.noise;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.noise = x;
        #[allow(clippy::cast_precision_loss)]
        let unit = x as f32 / u32::MAX as f32;
        unit * 2.0 - 1.0
    }

    fn sample(&mut self) -> f32 {
        let mut mix = 0.0;
        for track in 0..TRACKS {
            let Some(age) = self.voices[track].age else {
                continue;
            };
            #[allow(clippy::cast_precision_loss)]
            let t = age as f32 / self.rate;
            let noise = self.white();
            let (out, length) = self.voice(track, t, noise);
            mix += out;
            let voice = &mut self.voices[track];
            voice.age = if t < length { Some(age + 1) } else { None };
        }
        mix.tanh() * 0.9
    }

    /// One sample of `track`, `t` seconds after its hit, and how long the
    /// voice lasts.
    fn voice(&mut self, track: usize, t: f32, noise: f32) -> (f32, f32) {
        let rate = self.rate;
        let voice = &mut self.voices[track];
        match track {
            // Kick: a sine that falls from 150 Hz to 45 Hz.
            0 => {
                let pitch = 45.0 + 105.0 * (-t / 0.035).exp();
                voice.phase = (voice.phase + pitch / rate).fract();
                ((voice.phase * TAU).sin() * (-t / 0.12).exp() * 0.95, 0.5)
            }
            // Snare: a short tone under bright noise.
            1 => {
                let body = (TAU * 185.0 * t).sin() * (-t / 0.05).exp() * 0.35;
                let (_, _, high) = filter(voice, noise, 1200.0, 1.0, rate);
                (body + high * (-t / 0.07).exp() * 0.5, 0.35)
            }
            // Clap: three quick bursts of noise, then a tail.
            2 => {
                let (_, band, _) = filter(voice, noise, 1500.0, 0.5, rate);
                let env = if t < 0.03 {
                    (-(t % 0.01) / 0.003).exp()
                } else {
                    (-(t - 0.03) / 0.09).exp()
                };
                (band * env * 1.1, 0.4)
            }
            // Closed and open hats: the same high noise, held for less or more.
            3 | 4 => {
                let (_, _, high) = filter(voice, noise, 7000.0, 1.0, rate);
                if track == 3 {
                    (high * (-t / 0.012).exp() * 0.35, 0.1)
                } else {
                    (high * (-t / 0.11).exp() * 0.28, 0.6)
                }
            }
            // Rim: two short tones, a knock more than a note.
            _ => {
                let knock = (TAU * 1700.0 * t).sin() * (-t / 0.008).exp() * 0.4
                    + (TAU * 420.0 * t).sin() * (-t / 0.02).exp() * 0.2;
                (knock, 0.1)
            }
        }
    }
}

/// A state-variable filter, one step: the low, band and high outputs.
fn filter(voice: &mut Voice, input: f32, cutoff: f32, damping: f32, rate: f32) -> (f32, f32, f32) {
    let f = 2.0 * (std::f32::consts::PI * cutoff / rate).sin();
    voice.low += f * voice.band;
    let high = input - voice.low - damping * voice.band;
    voice.band += f * high;
    (voice.low, voice.band, high)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kick_on_every_beat() -> Song {
        let mut song = Song {
            playing: true,
            swing: 0.5,
            bpm: 120.0,
            ..Song::default()
        };
        for step in (0..STEPS).step_by(4) {
            song.grid[0][step] = true;
        }
        song
    }

    #[test]
    fn a_bar_at_120_lasts_two_seconds() {
        let song = kick_on_every_beat();
        let mut seq = Sequencer::new(48_000);
        let mut out = vec![0.0; 2];
        let mut changes = 0;
        let mut last = None;
        // Two seconds and a frame: the first step of the next bar comes back.
        for _ in 0..96_001 {
            seq.render(&mut out, 2, &song);
            if seq.heard() != last {
                changes += 1;
                last = seq.heard();
            }
        }
        assert_eq!(changes, STEPS + 1);
        assert_eq!(seq.heard(), Some(0));
    }

    #[test]
    fn swing_lengthens_the_first_of_each_pair() {
        let song = Song {
            swing: 0.66,
            ..kick_on_every_beat()
        };
        assert!(song.step_len(0) > song.step_len(1));
        assert!((song.step_len(0) + song.step_len(1) - 0.25).abs() < 1e-6);
    }

    #[test]
    fn stopping_goes_quiet_and_forgets_the_step() {
        let mut song = kick_on_every_beat();
        let mut seq = Sequencer::new(48_000);
        let mut out = vec![0.0; 512];
        seq.render(&mut out, 2, &song);
        assert!(seq.level() > 0.1);
        song.playing = false;
        for _ in 0..200 {
            seq.render(&mut out, 2, &song);
        }
        assert_eq!(seq.heard(), None);
        assert!(out.iter().all(|s| s.abs() < 1e-3));
    }
}
