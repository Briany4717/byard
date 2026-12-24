//! The engine's shaders as a program carries them: without their comments and
//! indents, which are half of what is written and are for who reads it. It is
//! done while the crate compiles, so nothing is left to do when an app starts.

/// The WGSL file `$file`, beside the one that asks, as [`plain`] makes it.
macro_rules! wgsl {
    ($file:literal) => {{
        const SOURCE: &str = include_str!($file);
        const PLAIN: [u8; $crate::encoder::wgsl::plain_length(SOURCE)] =
            $crate::encoder::wgsl::plain(SOURCE);
        const TEXT: &str = match std::str::from_utf8(&PLAIN) {
            Ok(text) => text,
            Err(_) => panic!("a shader is text"),
        };
        TEXT
    }};
}
pub(crate) use wgsl;

/// How many bytes [`plain`] leaves of `source`.
pub(crate) const fn plain_length(source: &str) -> usize {
    let text = source.as_bytes();
    let (mut at, mut length) = (0, 0);
    while at < text.len() {
        let line = Line::at(text, at);
        if line.start < line.end {
            length += line.end - line.start + 1;
        }
        at = line.next;
    }
    length
}

/// `source` with no comments, no indents and no empty lines. WGSL has no
/// strings, so what follows two slashes is always a comment; the engine's files
/// have none of the other kind.
pub(crate) const fn plain<const LENGTH: usize>(source: &str) -> [u8; LENGTH] {
    let text = source.as_bytes();
    let mut plain = [b'\n'; LENGTH];
    let (mut at, mut to) = (0, 0);
    while at < text.len() {
        let line = Line::at(text, at);
        let mut from = line.start;
        while from < line.end {
            plain[to] = text[from];
            from += 1;
            to += 1;
        }
        if line.start < line.end {
            to += 1;
        }
        at = line.next;
    }
    plain
}

/// What a line says, from its first letter to its last, and where the next one
/// starts.
struct Line {
    start: usize,
    end: usize,
    next: usize,
}

impl Line {
    const fn at(text: &[u8], mut at: usize) -> Self {
        while at < text.len() && is_blank(text[at]) {
            at += 1;
        }
        let start = at;
        let mut end = at;
        while at < text.len() && text[at] != b'\n' {
            if text[at] == b'/' && at + 1 < text.len() && text[at + 1] == b'/' {
                break;
            }
            if !is_blank(text[at]) {
                end = at + 1;
            }
            at += 1;
        }
        while at < text.len() && text[at] != b'\n' {
            at += 1;
        }
        Self {
            start,
            end,
            next: at + 1,
        }
    }
}

const fn is_blank(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r')
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = "// What it does, in 12 px.\nfn half(x: f32) -> f32 {\r\n    \
                          return x / 2.0;  // «half»\n\n}";

    #[test]
    fn a_shader_keeps_what_runs_and_nothing_else() {
        const LENGTH: usize = plain_length(SOURCE);
        assert_eq!(
            std::str::from_utf8(&plain::<LENGTH>(SOURCE)).unwrap(),
            "fn half(x: f32) -> f32 {\nreturn x / 2.0;\n}\n"
        );
    }

    #[test]
    fn a_file_of_the_engine_is_shorter_and_still_a_shader() {
        let text = wgsl!("blur.wgsl");
        assert!(text.len() < include_str!("blur.wgsl").len());
        assert!(!text.contains("//"));
        naga::front::wgsl::parse_str(text).unwrap();
    }
}
