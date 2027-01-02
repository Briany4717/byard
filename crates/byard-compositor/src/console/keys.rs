//! The keyboard of the computer, as its person set it once for all of it.
//!
//! `XKB_DEFAULT_LAYOUT` and the rest of its variables say it for one session. Without
//! them it is what `localectl` wrote, and then the one the console uses needs to be
//! told nowhere else.

use std::path::Path;

use smithay::input::keyboard::keysyms;

/// Where `localectl` writes it, now and before.
const PLACES: [&str; 2] = [
    "/etc/vconsole.conf",
    "/etc/X11/xorg.conf.d/00-keyboard.conf",
];

/// The names of a keyboard, as xkb has them. Those that are empty are chosen by it.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Board {
    pub(super) model: String,
    pub(super) layout: String,
    pub(super) variant: String,
    pub(super) options: Option<String>,
}

/// The keyboard of this computer.
pub(super) fn of_this_computer() -> Board {
    // xkb reads these by itself when it is told nothing.
    if std::env::var_os("XKB_DEFAULT_LAYOUT").is_some() {
        return Board::default();
    }
    PLACES
        .iter()
        .filter_map(|place| std::fs::read_to_string(Path::new(place)).ok())
        .map(|text| read(&text))
        .find(|board| !board.layout.is_empty())
        .unwrap_or_default()
}

/// Reads both ways it is written: `XKBLAYOUT=latam`, and `Option "XkbLayout" "latam"`.
fn read(text: &str) -> Board {
    let mut board = Board::default();
    for line in text.lines().map(str::trim) {
        let said = if let Some(rest) = line.strip_prefix("Option") {
            let mut quoted = rest.split('"').skip(1).step_by(2);
            quoted.next().zip(quoted.next())
        } else {
            line.split_once('=')
                .map(|(name, value)| (name.trim(), value.trim().trim_matches(['"', '\''])))
        };
        let Some((name, value)) = said else { continue };
        let value = value.to_string();
        match name.to_ascii_lowercase().as_str() {
            "xkbmodel" => board.model = value,
            "xkblayout" => board.layout = value,
            "xkbvariant" => board.variant = value,
            "xkboptions" => board.options = Some(value).filter(|options| !options.is_empty()),
            _ => {}
        }
    }
    board
}

/// What the keys that are for the whole computer do, which no session outside does here:
/// the program to run, and what with. One that is not installed is said and that is all.
pub(super) fn does(sym: u32) -> Option<&'static [&'static str]> {
    Some(match sym {
        keysyms::KEY_XF86AudioRaiseVolume => &[
            "wpctl",
            "set-volume",
            "-l",
            "1",
            "@DEFAULT_AUDIO_SINK@",
            "5%+",
        ],
        keysyms::KEY_XF86AudioLowerVolume => {
            &["wpctl", "set-volume", "@DEFAULT_AUDIO_SINK@", "5%-"]
        }
        keysyms::KEY_XF86AudioMute => &["wpctl", "set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"],
        keysyms::KEY_XF86AudioMicMute => &["wpctl", "set-mute", "@DEFAULT_AUDIO_SOURCE@", "toggle"],
        keysyms::KEY_XF86AudioPlay | keysyms::KEY_XF86AudioPause => &["playerctl", "play-pause"],
        keysyms::KEY_XF86AudioNext => &["playerctl", "next"],
        keysyms::KEY_XF86AudioPrev => &["playerctl", "previous"],
        keysyms::KEY_XF86MonBrightnessUp => &["brightnessctl", "set", "5%+"],
        keysyms::KEY_XF86MonBrightnessDown => &["brightnessctl", "set", "5%-"],
        keysyms::KEY_Print => &[
            "sh",
            "-c",
            "grim \"$(xdg-user-dir PICTURES 2>/dev/null || echo \"$HOME\")/$(date +%F-%H%M%S).png\"",
        ],
        _ => return None,
    })
}

/// Runs one of them, and does not wait for it.
pub(super) fn run(command: &'static [&'static str]) {
    let Some((program, args)) = command.split_first() else {
        return;
    };
    match std::process::Command::new(program).args(args).spawn() {
        // Somebody has to hear that it ended.
        Ok(mut child) => drop(std::thread::spawn(move || child.wait())),
        Err(why) => eprintln!("byard: {program} did not start: {why}"),
    }
}

#[cfg(test)]
mod tests {
    use super::{Board, read};

    #[test]
    fn the_keyboard_is_read_where_localectl_writes_it() {
        let latam = Board {
            model: "pc105".to_string(),
            layout: "latam".to_string(),
            variant: "deadtilde".to_string(),
            options: Some("caps:escape".to_string()),
        };
        let console = "KEYMAP=la-latin1\nXKBLAYOUT=latam\nXKBMODEL=\"pc105\"\n\
                       XKBVARIANT='deadtilde'\nXKBOPTIONS=caps:escape\n";
        assert_eq!(read(console), latam);
        let x11 = "# by localed\nSection \"InputClass\"\n  Identifier \"keyboard\"\n  \
                   Option \"XkbLayout\" \"latam\"\n  Option \"XkbModel\" \"pc105\"\n  \
                   Option \"XkbVariant\" \"deadtilde\"\n  Option \"XkbOptions\" \"caps:escape\"\n\
                   EndSection\n";
        assert_eq!(read(x11), latam);
        assert_eq!(read("KEYMAP=us\n"), Board::default());
    }
}
