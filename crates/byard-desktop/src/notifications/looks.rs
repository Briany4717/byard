//! What a notification has for a picture (RFC-0083 §6, §13): a name of the icon
//! theme, a file, or the pixels themselves.

use std::path::PathBuf;
use std::sync::Arc;

use crate::icons::{Channels, Picture, header, photo};

/// The longest path there is on Linux.
const PATH: usize = 4096;

/// The longest name a file has, which an icon's becomes one of.
const NAME: usize = 255;

/// A picture in a message, whose sizes agree with its length.
pub(super) struct Pixels {
    width: u32,
    height: u32,
    stride: usize,
    channels: Channels,
    data: Vec<u8>,
}

impl Pixels {
    /// The picture of `data`, or nothing when it is not one: what does not
    /// agree is not kept for a moment.
    pub fn new(size: [i64; 3], channels: Channels, data: Vec<u8>) -> Option<Self> {
        let [width, height, stride] = size;
        let width = u32::try_from(width).ok()?;
        let height = u32::try_from(height).ok()?;
        let stride = usize::try_from(stride).ok()?;
        let step = if matches!(channels, Channels::Rgb) {
            3
        } else {
            4
        };
        header::row(width, height, stride, step, data.len())?;
        Some(Self {
            width,
            height,
            stride,
            channels,
            data,
        })
    }
}

/// Where a picture may be found.
pub(super) enum Source {
    /// An icon of the theme, as `Image` takes it.
    Icon(String),
    File(PathBuf),
    Pixels(Pixels),
}

impl Source {
    /// What `text` names, as `app_icon` and `image-path` write it: a path, a
    /// `file:` address or the name of an icon.
    pub fn named(text: &str) -> Option<Self> {
        if let Some(address) = text.strip_prefix("file:") {
            // An address with a computer in it is a file that is not here.
            let path = match address.strip_prefix("//") {
                Some(rest) => rest.strip_prefix("localhost").unwrap_or(rest),
                None => address,
            };
            return Self::file(decoded(path)?);
        }
        if text.starts_with('/') {
            return Self::file(text.as_bytes().into());
        }
        // `/` and `:` begin other sources, and `#` a colour.
        let is_name = !text.is_empty()
            && text.len() <= NAME
            && !text.contains(|c: char| {
                c.is_control() || c.is_whitespace() || matches!(c, '/' | ':' | '#')
            });
        is_name.then(|| Self::Icon(format!("icon:{text}")))
    }

    fn file(path: Vec<u8>) -> Option<Self> {
        use std::os::unix::ffi::OsStringExt as _;

        let is_path = path.starts_with(b"/") && path.len() < PATH && !path.contains(&0);
        is_path.then(|| Self::File(std::ffi::OsString::from_vec(path).into()))
    }

    fn bytes(&self) -> usize {
        match self {
            Self::Pixels(pixels) => pixels.data.len(),
            Self::Icon(_) | Self::File(_) => 0,
        }
    }

    /// The picture, if it is one. Reads files.
    fn see(self) -> Option<Seen> {
        match self {
            Self::Icon(source) => Some(Seen::Source(source.into())),
            Self::File(path) => photo::source(&path).map(|source| Seen::Source(source.into())),
            Self::Pixels(pixels) => {
                let Pixels {
                    width,
                    height,
                    stride,
                    channels,
                    data,
                } = pixels;
                Picture::new(width, height, stride, channels, &data).map(|picture| Seen::Held {
                    picture,
                    bytes: width as usize * height as usize * 4,
                })
            }
        }
    }
}

/// `text` with what it writes as `%20` decoded, or nothing when a `%` is not
/// followed by two digits.
fn decoded(text: &str) -> Option<Vec<u8>> {
    let mut parts = text.split('%');
    let mut out = Vec::from(parts.next()?);
    for part in parts {
        let (digits, rest) = part.split_at_checked(2)?;
        // `from_str_radix` takes a sign.
        if !digits.bytes().all(|digit| digit.is_ascii_hexdigit()) {
            return None;
        }
        out.push(u8::from_str_radix(digits, 16).ok()?);
        out.extend_from_slice(rest.as_bytes());
    }
    Some(out)
}

/// The pictures of a notification as they came, in the order they are to be
/// tried in.
#[derive(Default)]
pub(super) struct Looks {
    /// For the program.
    pub icon: Vec<Source>,
    /// For what it says.
    pub image: Vec<Source>,
}

impl Looks {
    /// What can be said of them without reading a file or making a picture.
    pub fn known(&self) -> Looked {
        fn first(sources: &[Source]) -> Option<Arc<str>> {
            sources.iter().find_map(|source| match source {
                Source::Icon(source) => Some(source.as_str().into()),
                _ => None,
            })
        }
        Looked {
            icon: first(&self.icon),
            image: first(&self.image).map(Seen::Source),
        }
    }

    /// Whether [`known`](Self::known) is all there is to say.
    pub fn is_known(&self) -> bool {
        // An icon answers for itself, so what is after it is never tried.
        [&self.icon, &self.image]
            .iter()
            .all(|sources| matches!(sources.first(), None | Some(Source::Icon(_))))
    }

    /// The bytes they take while they wait.
    pub fn bytes(&self) -> usize {
        let all = self.icon.iter().chain(&self.image);
        all.map(Source::bytes).sum()
    }

    /// Them without what takes [`bytes`](Self::bytes).
    pub fn without_pixels(mut self) -> Self {
        self.image
            .retain(|source| !matches!(source, Source::Pixels(_)));
        self
    }

    /// Finds the first of each that is a picture. Blocks: a file may be on a
    /// disk that sleeps.
    pub fn look(self) -> Looked {
        let icon = self.icon.into_iter().find_map(Source::see);
        Looked {
            icon: icon.map(|seen| match seen {
                Seen::Source(source) => source,
                Seen::Held { picture, .. } => picture.source().into(),
            }),
            image: self.image.into_iter().find_map(Source::see),
        }
    }
}

/// A picture that was found.
pub(super) enum Seen {
    /// What `Image` finds by itself.
    Source(Arc<str>),
    /// One there is for as long as this is kept.
    Held { picture: Picture, bytes: usize },
}

/// What was found of the pictures of a notification.
#[derive(Default)]
pub(super) struct Looked {
    icon: Option<Arc<str>>,
    image: Option<Seen>,
}

impl Looked {
    /// What `Image` draws the program's icon by, empty when there is none.
    pub fn icon(&self) -> &str {
        self.icon.as_deref().unwrap_or_default()
    }

    /// What `Image` draws the picture of the message by.
    pub fn image(&self) -> Option<&str> {
        match self.image.as_ref()? {
            Seen::Source(source) => Some(source),
            Seen::Held { picture, .. } => Some(picture.source()),
        }
    }

    /// The name and the bytes of the picture this holds.
    pub fn held(&self) -> Option<(&str, usize)> {
        match self.image.as_ref()? {
            Seen::Source(_) => None,
            Seen::Held { picture, bytes } => Some((picture.source(), *bytes)),
        }
    }

    /// The same, holding nothing.
    pub fn without_picture(&self) -> Self {
        Self {
            icon: self.icon.as_ref().map(Arc::clone),
            image: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::tests::Scratch;

    fn named(text: &str) -> String {
        match Source::named(text) {
            None => "nothing".into(),
            Some(Source::Icon(source)) => source,
            Some(Source::File(path)) => path.display().to_string(),
            Some(Source::Pixels(_)) => "pixels".into(),
        }
    }

    #[test]
    fn a_picture_is_named_by_path_by_address_or_by_icon() {
        for (text, names) in [
            ("firefox", "icon:firefox"),
            ("org.example.App-symbolic", "icon:org.example.App-symbolic"),
            ("/tmp/a b.png", "/tmp/a b.png"),
            // A path is not an address, and keeps its `%`.
            ("/tmp/100%25.png", "/tmp/100%25.png"),
            ("file:///tmp/a%20b.png", "/tmp/a b.png"),
            ("file://localhost/tmp/a.png", "/tmp/a.png"),
            ("file:/tmp/a.png", "/tmp/a.png"),
            ("file:///tmp/%C3%A1.png", "/tmp/á.png"),
        ] {
            assert_eq!(named(text), names, "{text}");
        }
        for text in [
            "",
            "file://elsewhere/tmp/a.png",
            "file://localhostile/a.png",
            "file:tmp/a.png",
            "file:///tmp/%2",
            "file:///tmp/%+1.png",
            "file:///tmp/%zz.png",
            "file:///tmp/%00.png",
            "https://example.org/a.png",
            "icon:file:0:0:/etc/passwd",
            "a#ff0000-symbolic#00ff00",
            "../../etc/passwd",
            "two words",
            "a\nb",
        ] {
            assert_eq!(named(text), "nothing", "{text:?}");
        }
        assert_eq!(named(&"a".repeat(NAME + 1)), "nothing");
        assert_eq!(named(&format!("/{}", "a".repeat(PATH))), "nothing");
    }

    #[test]
    fn pixels_whose_sizes_do_not_agree_are_no_picture() {
        let made = |size, len| Pixels::new(size, Channels::Rgba, vec![0; len]).is_some();
        assert!(made([2, 2, 8], 16));
        for (size, len) in [
            ([2, 2, 8], 15),
            ([2, 2, 8], 17),
            ([2, 2, 4], 16),
            ([0, 2, 8], 16),
            ([-1, 2, 8], 16),
            ([2, 2, -8], 16),
            ([1025, 1, 4100], 4100),
            ([i64::MAX, i64::MAX, i64::MAX], 16),
        ] {
            assert!(!made(size, len), "{size:?} of {len}");
        }
    }

    #[test]
    fn the_first_that_is_a_picture_is_taken() {
        let scratch = Scratch::new("looks");
        let svg = scratch.file("a.svg", "<svg xmlns=\"http://www.w3.org/2000/svg\"/>");
        let missing = || Source::File(scratch.0.join("missing.png"));
        let icon = |name: &str| Source::Icon(format!("icon:{name}"));

        let looks = Looks {
            icon: vec![missing(), icon("app")],
            image: vec![missing(), Source::File(svg)],
        };
        assert!(!looks.is_known());
        let known = looks.known();
        assert_eq!((known.icon(), known.image()), ("icon:app", None));
        let looked = looks.look();
        assert_eq!(looked.icon(), "icon:app");
        assert!(looked.image().unwrap().starts_with("icon:file:"));
        assert!(looked.held().is_none());

        let nothing = Looks {
            icon: vec![missing()],
            image: vec![missing()],
        };
        let looked = nothing.look();
        assert_eq!((looked.icon(), looked.image()), ("", None));
        assert!(Looks::default().is_known());
    }

    #[test]
    fn pixels_are_held_for_as_long_as_what_was_found() {
        let pixels = Pixels::new([1, 1, 4], Channels::Rgba, vec![7, 70, 9, 255]);
        let looks = Looks {
            icon: Vec::new(),
            image: vec![Source::Pixels(pixels.unwrap())],
        };
        assert_eq!(looks.bytes(), 4);
        let looked = looks.look();
        let (name, bytes) = looked.held().unwrap();
        assert!(name.starts_with("picture:"));
        assert_eq!(looked.image(), Some(name));
        assert_eq!(bytes, 4);
        assert_eq!(looked.without_picture().image(), None);
    }
}
