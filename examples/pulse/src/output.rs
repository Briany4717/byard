//! Where the samples go: the sound card, or nowhere at the same pace.
//!
//! The [`Sequencer`] is the clock. It runs inside the sound card's callback, so
//! the step the screen shows is the step being played. Without a sound card
//! (a server, a test, a picture taken with `--shot`) a thread renders the same
//! samples in real time and drops them, so the screen still moves.

use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::sound::{Sequencer, Song};

/// What the audio thread tells the screen: the step heard and how loud.
#[derive(Default)]
pub struct Meter {
    step: AtomicI64,
    level: AtomicU32,
}

impl Meter {
    /// The step sounding now, or `-1` while stopped.
    pub fn step(&self) -> i64 {
        self.step.load(Ordering::Relaxed)
    }

    /// The output level, from 0 to 1.
    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }

    fn report(&self, seq: &Sequencer) {
        let step = seq.heard().map_or(-1, |s| i64::try_from(s).unwrap_or(-1));
        self.step.store(step, Ordering::Relaxed);
        self.level.store(seq.level().to_bits(), Ordering::Relaxed);
    }
}

/// Starts the output on a thread of its own, which keeps it for as long as
/// the app runs. The song is read once a buffer, never waited for: a buffer
/// that finds it locked plays the copy it had.
///
/// # Panics
///
/// When the system won't start one more thread.
pub fn start(song: Arc<Mutex<Song>>, meter: Arc<Meter>) {
    std::thread::Builder::new()
        .name("pulse-audio".into())
        .spawn(move || {
            // The stream stops when it is dropped, so this thread holds it.
            match open(Arc::clone(&song), Arc::clone(&meter)) {
                Ok(_stream) => loop {
                    std::thread::park();
                },
                Err(why) => {
                    eprintln!("pulse: no sound ({why}), the steps still run");
                    silent(&song, &meter);
                }
            }
        })
        .expect("the audio thread starts");
}

fn open(song: Arc<Mutex<Song>>, meter: Arc<Meter>) -> Result<cpal::Stream, String> {
    let device = cpal::default_host()
        .default_output_device()
        .ok_or("no output device")?;
    let supported = device.default_output_config().map_err(|e| e.to_string())?;
    let format = supported.sample_format();
    let config = supported.config();
    let channels = usize::from(config.channels);
    let mut seq = Sequencer::new(config.sample_rate);
    let mut copy = Song::default();
    let mut play = move |out: &mut [f32]| {
        if let Ok(now) = song.try_lock() {
            copy.clone_from(&now);
        }
        seq.render(out, channels, &copy);
        meter.report(&seq);
    };
    let fail = |e| eprintln!("pulse: the sound stopped: {e}");
    let stream = match format {
        cpal::SampleFormat::F32 => device.build_output_stream(
            config,
            move |out: &mut [f32], _: &cpal::OutputCallbackInfo| play(out),
            fail,
            None,
        ),
        cpal::SampleFormat::I16 => {
            let mut scratch = Vec::new();
            device.build_output_stream(
                config,
                move |out: &mut [i16], _: &cpal::OutputCallbackInfo| {
                    scratch.resize(out.len(), 0.0);
                    play(&mut scratch);
                    for (o, s) in out.iter_mut().zip(&scratch) {
                        #[allow(clippy::cast_possible_truncation)]
                        let v = (s.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16;
                        *o = v;
                    }
                },
                fail,
                None,
            )
        }
        other => return Err(format!("{other} samples")),
    }
    .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}

/// The clock without a sound card: renders what the card would have asked
/// for, every few milliseconds, and drops it.
fn silent(song: &Mutex<Song>, meter: &Meter) {
    const RATE: u32 = 48_000;
    let mut seq = Sequencer::new(RATE);
    let mut copy = Song::default();
    let mut out = Vec::new();
    let start = Instant::now();
    let mut done: u128 = 0;
    loop {
        std::thread::sleep(Duration::from_millis(4));
        let due = start.elapsed().as_micros() * u128::from(RATE) / 1_000_000;
        let frames = usize::try_from(due - done).unwrap_or(0);
        done = due;
        if let Ok(now) = song.lock() {
            copy.clone_from(&now);
        }
        out.resize(frames, 0.0);
        seq.render(&mut out, 1, &copy);
        meter.report(&seq);
    }
}
