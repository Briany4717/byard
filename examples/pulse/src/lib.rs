//! Pulse, a drum machine.
//!
//! The screen is `byld` (`src/main.byd`): the step grid, the tempo dial, the
//! swing strip and the meter. The sound is Rust: [`sound`] makes the six
//! voices and keeps time, and [`output`] hands the samples to the sound card.
//! The view tells the [`Drums`] controller what to play, and reads back from
//! it which step is sounding.

pub mod output;
pub mod sound;

use std::sync::{Arc, Mutex, Once};
use std::time::Duration;

use output::Meter;
use sound::Song;

/// The app.
#[must_use]
pub fn app() -> byard::App {
    byard::App::new(env!("CARGO_MANIFEST_DIR"))
        .title("Pulse")
        .size(1200, 760)
        .provide(Drums::new())
}

/// What the screen is told, many times a second while it plays.
#[derive(Clone, Copy, Debug, PartialEq, byard::IntoHostValue)]
pub struct Position {
    /// The step sounding now, from 0, or `-1` while stopped.
    pub step: i64,
    /// How many of the meter's 32 squares are lit.
    pub lit: i64,
}

/// The drum machine, as a view calls it: `inject Drums as drums`.
#[byard::byard_controller]
#[derive(Clone)]
pub struct Drums {
    song: Arc<Mutex<Song>>,
    meter: Arc<Meter>,
    started: Arc<Once>,
}

impl Drums {
    /// A machine with nothing to play, not yet making sound.
    #[must_use]
    pub fn new() -> Self {
        Self {
            song: Arc::new(Mutex::new(Song::default())),
            meter: Arc::new(Meter::default()),
            started: Arc::new(Once::new()),
        }
    }

    fn change(&self, f: impl FnOnce(&mut Song)) {
        if let Ok(mut song) = self.song.lock() {
            f(&mut song);
        }
    }
}

impl Default for Drums {
    fn default() -> Self {
        Self::new()
    }
}

#[byard::byard_controller]
impl Drums {
    /// Starts the clock from the first step. The sound card is opened on the
    /// first press, not when the app starts.
    fn play(&self) {
        self.started
            .call_once(|| output::start(Arc::clone(&self.song), Arc::clone(&self.meter)));
        self.change(|song| song.playing = true);
    }

    /// Stops the clock. The voices already sounding ring out.
    fn stop(&self) {
        self.change(|song| song.playing = false);
    }

    /// Sets the tempo, in beats a minute.
    #[allow(clippy::cast_possible_truncation)]
    fn set_tempo(&self, bpm: f64) {
        self.change(|song| song.bpm = bpm.clamp(40.0, 240.0) as f32);
    }

    /// Sets the swing: the share of each pair of steps the first one takes,
    /// from 0.5 (straight) to 0.75.
    #[allow(clippy::cast_possible_truncation)]
    fn set_swing(&self, share: f64) {
        self.change(|song| song.swing = share.clamp(0.5, 0.75) as f32);
    }

    /// Sets what plays: one text a track, `x` for a step that sounds.
    #[allow(clippy::needless_pass_by_value)]
    fn set_pattern(&self, rows: Vec<String>) {
        self.change(|song| {
            for (track, row) in song.grid.iter_mut().enumerate() {
                let text = rows.get(track).map_or("", String::as_str);
                for (step, cell) in row.iter_mut().enumerate() {
                    *cell = text.as_bytes().get(step) == Some(&b'x');
                }
            }
        });
    }

    /// Which step is sounding and how loud, each time either changes.
    #[byard(latest)]
    fn position(&self) -> impl byard::Stream<Item = Position> {
        let meter = Arc::clone(&self.meter);
        byard::feed(move |tx| async move {
            let mut last = None;
            loop {
                let now = Position {
                    step: meter.step(),
                    lit: squares(meter.level()),
                };
                if last != Some(now) {
                    if tx.send(now).await.is_err() {
                        return;
                    }
                    last = Some(now);
                }
                tokio::time::sleep(Duration::from_millis(8)).await;
            }
        })
    }
}

/// How many of 32 squares a level lights: 48 dB from the first to the last.
fn squares(level: f32) -> i64 {
    if level <= 0.0 {
        return 0;
    }
    let db = 20.0 * level.log10();
    #[allow(clippy::cast_possible_truncation)]
    let lit = ((db + 48.0) / 48.0 * 32.0).round().clamp(0.0, 32.0) as i64;
    lit
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pattern_is_read_one_letter_a_step() {
        let drums = Drums::new();
        drums.set_pattern(vec!["x...x...x...x...".into(), "....x".into()]);
        let song = drums.song.lock().unwrap();
        assert!(song.grid[0][0] && song.grid[0][4] && !song.grid[0][1]);
        assert!(song.grid[1][4] && !song.grid[1][12]);
        assert!(song.grid[5].iter().all(|c| !c));
    }

    #[test]
    fn the_meter_spans_48_db() {
        assert_eq!(squares(0.0), 0);
        assert_eq!(squares(1.0), 32);
        assert_eq!(squares(0.0039), 0);
        assert_eq!(squares(0.0631), 16);
    }
}
