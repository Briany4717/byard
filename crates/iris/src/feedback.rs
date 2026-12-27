//! What a person thinks of Iris, made into one page they can read before they
//! give it to anyone: their words, the numbers they let in and their pictures,
//! all in one file any browser opens. Iris sends it nowhere.

use std::fmt::Write;
use std::io;
use std::path::Path;

use crate::words::{self, Arg, Language};

/// The largest picture that is put in a page.
const LARGEST: u64 = 20 * 1024 * 1024;

/// What is told, and what goes with it.
#[derive(Debug, Clone, Copy)]
pub struct Told<'a> {
    /// What it is about, as the form names it.
    pub about: &'a str,
    /// The person's words.
    pub words: &'a str,
    /// The numbers, as the form shows them, or the empty text.
    pub numbers: &'a str,
    /// The pictures, by their paths.
    pub pictures: &'a [String],
}

/// Writes `told` at `path`, as a page.
///
/// # Errors
///
/// A picture that cannot be read or is none, or the disk.
pub fn write(path: &Path, told: Told<'_>) -> io::Result<()> {
    write_in(Language::En, path, told)
}

/// As [`write()`], with user-facing errors spoken in `lang`.
///
/// # Errors
///
/// A picture that cannot be read or is none, or the disk.
pub fn write_in(lang: Language, path: &Path, told: Told<'_>) -> io::Result<()> {
    std::fs::write(path, page(lang, told)?)
}

fn page(lang: Language, told: Told<'_>) -> io::Result<String> {
    let mut page = format!(
        "<!doctype html>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width\">\n\
         <title>Iris: {about}</title>\n\
         <style>body{{font:16px/1.5 system-ui,sans-serif;max-width:46rem;margin:3rem auto;padding:0 1.5rem;\
         color-scheme:light dark}}p,pre{{white-space:pre-wrap;overflow-wrap:anywhere}}\
         pre{{font:inherit;opacity:.7}}img{{max-width:100%;border-radius:12px;margin-top:1rem}}</style>\n\
         <h1>{about}</h1>\n<p>{words}</p>\n",
        about = escaped(told.about),
        words = escaped(told.words.trim()),
    );
    for picture in told.pictures {
        let kind = match Path::new(picture).extension().and_then(|e| e.to_str()) {
            Some(e) if e.eq_ignore_ascii_case("png") => "png",
            Some(e) if e.eq_ignore_ascii_case("jpg") || e.eq_ignore_ascii_case("jpeg") => "jpeg",
            _ => {
                return Err(io::Error::other(words::say(
                    lang,
                    "{picture} is not a PNG or a JPEG",
                    &[("picture", Arg::from(picture.as_str()))],
                )));
            }
        };
        if std::fs::metadata(picture)?.len() > LARGEST {
            return Err(io::Error::other(words::say(
                lang,
                "{picture} is larger than 20 MB",
                &[("picture", Arg::from(picture.as_str()))],
            )));
        }
        let _ = write!(page, "<img alt=\"\" src=\"data:image/{kind};base64,");
        base64(&std::fs::read(picture)?, &mut page);
        page.push_str("\">\n");
    }
    if !told.numbers.is_empty() {
        let _ = writeln!(page, "<pre>{}</pre>", escaped(told.numbers));
    }
    Ok(page)
}

fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
    out
}

fn base64(bytes: &[u8], out: &mut String) {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    out.reserve(bytes.len().div_ceil(3) * 4);
    for three in bytes.chunks(3) {
        let all = three
            .iter()
            .fold(0_u32, |all, byte| all << 8 | u32::from(*byte));
        let all = all << (8 * (3 - three.len()));
        for at in 0..4 {
            if at > three.len() {
                out.push('=');
            } else {
                out.push(char::from(LETTERS[(all >> (18 - 6 * at)) as usize & 63]));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_bytes_are_four_letters_and_the_rest_is_filled() {
        for (bytes, letters) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
        ] {
            let mut out = String::new();
            base64(bytes.as_bytes(), &mut out);
            assert_eq!(out, letters);
        }
    }

    #[test]
    fn a_page_has_the_words_as_they_are_and_the_pictures_in_it() {
        let dir = std::env::temp_dir().join(format!("iris-feedback-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let picture = dir.join("a.PNG");
        std::fs::write(&picture, "foo").unwrap();
        let pictures = [picture.to_string_lossy().into_owned()];
        let told = Told {
            about: "Something is wrong",
            words: " <script>alert(1)</script>\nand more ",
            numbers: "Iris 1",
            pictures: &pictures,
        };
        let text = page(Language::En, told).unwrap();
        assert!(
            text.contains("<p>&lt;script&gt;alert(1)&lt;/script&gt;\nand more</p>"),
            "{text}"
        );
        assert!(
            text.contains("src=\"data:image/png;base64,Zm9v\""),
            "{text}"
        );
        assert!(text.contains("<pre>Iris 1</pre>"), "{text}");
        assert!(
            !page(
                Language::En,
                Told {
                    numbers: "",
                    ..told
                }
            )
            .unwrap()
            .contains("<pre>")
        );
        let other = [dir.join("a.txt").to_string_lossy().into_owned()];
        assert!(
            page(
                Language::En,
                Told {
                    pictures: &other,
                    ..told
                }
            )
            .is_err()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
