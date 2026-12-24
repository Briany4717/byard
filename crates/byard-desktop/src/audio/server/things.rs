//! What there is in the audio server.

use std::ffi::CString;

use pulseaudio::protocol::{ChannelVolume, Volume};

/// The server's 100%.
const FULL: u32 = 65_536;
/// The most a volume can be made: 150%.
const MOST: f64 = 1.5;
/// How much of a name is kept, in characters (RFC-0083 §13).
const NAME: usize = 512;

/// The four things the server has a list of.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Kind {
    Output,
    Input,
    Playing,
    Recording,
}

/// One of them, by the server's number for it.
pub(super) type Target = (Kind, u32);

impl Kind {
    pub const ALL: [Self; 4] = [Self::Output, Self::Input, Self::Playing, Self::Recording];

    /// How the `id` of one begins.
    pub const fn prefix(self) -> &'static str {
        match self {
            Self::Output => "output:",
            Self::Input => "input:",
            Self::Playing => "playing:",
            Self::Recording => "recording:",
        }
    }

    /// What a stream of this kind uses, or the devices themselves.
    pub const fn device(self) -> Self {
        match self {
            Self::Output | Self::Playing => Self::Output,
            Self::Input | Self::Recording => Self::Input,
        }
    }

    pub fn is_device(self) -> bool {
        self == self.device()
    }
}

/// A device, as the server says it is.
#[derive(Debug, PartialEq)]
pub(super) struct Device {
    /// What the server calls it.
    pub name: CString,
    pub id: String,
    /// What a person calls it.
    pub label: String,
    pub kind: &'static str,
    pub level: Level,
    /// The output whose sound this input gives.
    pub repeats: Option<u32>,
}

impl Device {
    /// Whether a person has it: an input that repeats an output is not one,
    /// and neither is what a server without outputs has in place of one. A name
    /// is not cut, as another could begin the same, so one with too long a name
    /// is left out.
    pub fn is_real(&self) -> bool {
        self.repeats.is_none()
            && self.name.as_c_str() != c"auto_null"
            && self.name.count_bytes() <= NAME
    }
}

/// What a program plays or records, as the server says it is.
#[derive(Debug, PartialEq)]
pub(super) struct Stream {
    pub id: String,
    pub app: String,
    pub title: String,
    pub icon: String,
    pub level: Level,
    pub paused: bool,
    pub device: Option<u32>,
    /// It only looks how loud something is, as a mixer does for its meters.
    pub meter: bool,
}

/// How loud something is.
#[derive(Debug, PartialEq)]
pub(super) struct Level {
    /// The loudest channel, in the server's scale.
    pub loudest: u32,
    pub muted: bool,
    /// The channels, when they were last loud enough to tell apart.
    balance: Vec<u32>,
}

impl Level {
    pub fn new(channels: Vec<u32>, muted: bool) -> Self {
        Self {
            loudest: channels.iter().copied().max().unwrap_or(0),
            muted,
            balance: channels,
        }
    }

    /// Keeps the balance there was `before`, when this is the same one turned
    /// up or down: near silence the channels no longer say what it was, and at
    /// silence they say nothing.
    pub fn after(&mut self, before: Self) {
        let same = before.balance.len() == self.balance.len()
            && before
                .at(self.loudest)
                .zip(&self.balance)
                .all(|(then, now)| near(then, *now));
        if same {
            self.balance = before.balance;
        }
    }

    /// Each channel when the loudest is `loudest`.
    fn at(&self, loudest: u32) -> impl Iterator<Item = u32> {
        let most = self.balance.iter().copied().max().unwrap_or(0);
        self.balance.iter().map(move |channel| {
            let (channel, most) = (u64::from(*channel), u64::from(most));
            (channel * u64::from(loudest) + most / 2)
                .checked_div(most)
                .and_then(|channel| u32::try_from(channel).ok())
                .unwrap_or(loudest)
        })
    }

    /// The volume to write for the loudest channel to be `loudest`.
    pub fn volume(&self, loudest: u32) -> ChannelVolume {
        let mut volume = ChannelVolume::empty();
        if self.balance.len() > 32 {
            // More than a message can have: one stands for all of them.
            volume.push(Volume::from_u32_clamped(loudest));
            return volume;
        }
        for channel in self.at(loudest) {
            volume.push(Volume::from_u32_clamped(channel));
        }
        volume
    }
}

/// Whether two volumes are the same, but for what a server loses when it keeps
/// them in another scale.
pub(super) const fn near(a: u32, b: u32) -> bool {
    a.abs_diff(b) <= 2
}

/// A volume as a view has it, without what a server's scale adds after the
/// fourth decimal: 0.42 and not 0.41999816894.
pub(super) fn share(loudest: u32) -> f64 {
    (f64::from(loudest) / f64::from(FULL) * 10_000.0).round() / 10_000.0
}

/// The server's number for `share`, between silence and the most there is.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "it is between 0 and one and a half times `FULL`"
)]
pub(super) fn loudest(share: f64) -> u32 {
    (share.clamp(0.0, MOST) * f64::from(FULL)).round() as u32
}

/// What a program wrote, as something to show: one line, no longer than a name
/// is, and without what would show as nothing or turn around what follows it.
pub(super) fn clean(text: &[u8]) -> String {
    let text = String::from_utf8_lossy(text);
    let mut shown = text.trim().chars().filter_map(|c| match c {
        '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => None,
        c if c.is_whitespace() => Some(' '),
        c if c.is_control() => None,
        c => Some(c),
    });
    let mut kept: String = shown.by_ref().take(NAME).collect();
    if shown.next().is_some() {
        kept.pop();
        kept.push('…');
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    fn channels(level: &Level, loudest: u32) -> Vec<u32> {
        level.at(loudest).collect()
    }

    #[test]
    fn the_balance_is_kept_and_comes_back_from_silence() {
        let mut level = Level::new(vec![60_000, 30_000], false);
        assert_eq!(channels(&level, 40_000), [40_000, 20_000]);
        for quieter in [vec![3, 2], vec![1, 1], vec![0, 0]] {
            let before = std::mem::replace(&mut level, Level::new(quieter, false));
            level.after(before);
        }
        assert_eq!(level.loudest, 0);
        assert_eq!(channels(&level, 40_000), [40_000, 20_000]);

        // Another program changed it.
        let before = std::mem::replace(&mut level, Level::new(vec![10_000, 40_000], false));
        level.after(before);
        assert_eq!(channels(&level, 20_000), [5_000, 20_000]);
    }

    #[test]
    fn what_was_never_heard_is_even() {
        let level = Level::new(vec![0, 0], false);
        assert_eq!(channels(&level, 40_000), [40_000, 40_000]);
        assert_eq!(level.volume(9).channels().len(), 2);
        let many = Level::new(vec![5; 64], false);
        assert_eq!(many.volume(9).channels().len(), 1);
    }

    #[test]
    fn a_volume_reads_as_it_was_written() {
        for hundredths in 0..=150 {
            let volume = f64::from(hundredths) / 100.0;
            let read = share(loudest(volume));
            assert!((read - volume).abs() < f64::EPSILON, "{volume} is {read}");
        }
        assert_eq!(loudest(9.0), FULL + FULL / 2);
        assert_eq!(loudest(-1.0), 0);
        assert_eq!(loudest(f64::INFINITY), FULL + FULL / 2);
    }

    #[test]
    fn a_name_is_one_line_that_reads_as_it_is_written() {
        assert_eq!(clean(b" Two\nlines\t\x07 "), "Two lines ");
        assert_eq!(clean("a\u{202e}gpj.exe".as_bytes()), "agpj.exe");
        assert_eq!(clean(b"\xff"), "\u{fffd}");
        let long = clean("é".repeat(600).as_bytes());
        assert_eq!(long.chars().count(), 512);
        assert!(long.ends_with("é…"));
        assert_eq!(clean("é".repeat(512).as_bytes()).chars().last(), Some('é'));
    }
}
