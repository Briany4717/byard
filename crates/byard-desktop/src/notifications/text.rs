//! What other programs write, made into plain text of a length (RFC-0083 §13).
//!
//! Nothing here asks for more time than a pass over the first [`READ`] bytes,
//! nor for more room than what it gives.

/// The most of a text that is looked at, in bytes. Far more than what is kept
/// of one can take, with room for the markup that goes.
const READ: usize = 1 << 16;

/// The longest a tag may be, in bytes: one with no end is not looked for
/// through all of the text again at every `<`.
const TAG: usize = 1 << 11;

/// One line of plain text: a title, a name, a label. Whatever breaks a line is
/// a space, and spaces that follow each other are one.
pub fn line(text: &str, most: usize) -> String {
    let (text, whole) = start(text);
    let mut clean = Clean::new(most, false);
    for c in text.chars() {
        if !clean.push(c) {
            break;
        }
    }
    clean.finish(whole)
}

/// The body of a notification: several lines, without the markup that programs
/// write for servers that show it.
///
/// The five tags of the specification go. A link keeps its words and a picture
/// its `alt`. A `<` that opens none of them is a `<`.
pub fn body(text: &str, most: usize) -> String {
    let (mut rest, whole) = start(text);
    let mut clean = Clean::new(most, true);
    while let Some(c) = rest.chars().next() {
        if c == '<'
            && let Some((alt, after)) = tag(rest)
        {
            rest = after;
            if !words(alt, &mut clean) {
                break;
            }
            continue;
        }
        let (c, after) = character(rest, c);
        rest = after;
        if !clean.push(c) {
            break;
        }
    }
    clean.finish(whole)
}

/// The part of `text` that is looked at, and whether it is all of it.
fn start(text: &str) -> (&str, bool) {
    let mut end = text.len().min(READ);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (&text[..end], end == text.len())
}

/// Adds `text`, whose entities are decoded and which has no tags. `false` when
/// there is no room for more.
fn words(mut text: &str, clean: &mut Clean) -> bool {
    while let Some(c) = text.chars().next() {
        let (c, after) = character(text, c);
        text = after;
        if !clean.push(c) {
            return false;
        }
    }
    true
}

/// The character `text` starts with, `first` unless that begins an entity, and
/// what comes after it.
fn character(text: &str, first: char) -> (char, &str) {
    let plain = (first, &text[first.len_utf8()..]);
    if first != '&' {
        return plain;
    }
    // The longest there is: `&#x10FFFF;`, or with a zero or two before.
    let end = text.bytes().take(12).position(|b| b == b';');
    let Some(name) = end.and_then(|end| text.get(1..end)) else {
        return plain;
    };
    let named = match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some('\u{a0}'),
        _ => name.strip_prefix('#').and_then(numbered),
    };
    named.map_or(plain, |c| (c, &text[name.len() + 2..]))
}

/// The character of `&#38;` or `&#x26;`, without what is around the number.
fn numbered(number: &str) -> Option<char> {
    let (digits, radix) = match number.strip_prefix(['x', 'X']) {
        Some(digits) => (digits, 16),
        None => (number, 10),
    };
    // A sign is no digit, and `from_str_radix` takes one.
    if !digits.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    char::from_u32(u32::from_str_radix(digits, radix).ok()?)
}

/// When `text` starts with one of the tags that go, the words that stay in its
/// place and what comes after it.
fn tag(text: &str) -> Option<(&str, &str)> {
    let bytes = &text.as_bytes()[..text.len().min(TAG)];
    let mut at = 1;
    if bytes.get(at) == Some(&b'/') {
        at += 1;
    }
    let name = at..until(bytes, at, |b| !b.is_ascii_alphanumeric());
    let picture = bytes[name.start..name.end].eq_ignore_ascii_case(b"img");
    let known = ["b", "i", "u", "a", "img"];
    if !known
        .iter()
        .any(|tag| text[name.start..name.end].eq_ignore_ascii_case(tag))
    {
        return None;
    }
    at = name.end;
    if !matches!(bytes.get(at)?, b'>' | b'/') && !bytes[at].is_ascii_whitespace() {
        return None;
    }
    let mut alt = "";
    loop {
        at = until(bytes, at, |b| !(b.is_ascii_whitespace() || b == b'/'));
        if *bytes.get(at)? == b'>' {
            return Some((alt, &text[at + 1..]));
        }
        let name = at..until(bytes, at + 1, |b| {
            b.is_ascii_whitespace() || matches!(b, b'=' | b'>' | b'/')
        });
        at = until(bytes, name.end, |b| !b.is_ascii_whitespace());
        if bytes.get(at) != Some(&b'=') {
            continue;
        }
        at = until(bytes, at + 1, |b| !b.is_ascii_whitespace());
        let first = *bytes.get(at)?;
        let quoted = matches!(first, b'"' | b'\'');
        let value = if quoted {
            at + 1..until(bytes, at + 1, |b| b == first)
        } else {
            at..until(bytes, at, |b| b.is_ascii_whitespace() || b == b'>')
        };
        // One that never ends is not a tag.
        bytes.get(value.end)?;
        at = value.end + usize::from(quoted);
        if picture && bytes[name].eq_ignore_ascii_case(b"alt") {
            // Both ends are next to a character of one byte.
            alt = &text[value];
        }
    }
}

/// The first place from `at` whose byte is `wanted`, or the end.
fn until(bytes: &[u8], at: usize, wanted: impl Fn(u8) -> bool) -> usize {
    let rest = bytes.get(at..).unwrap_or_default();
    let found = rest.iter().position(|&b| wanted(b));
    found.map_or(bytes.len().max(at), |further| at + further)
}

/// A text being put together out of the characters that may be in one.
struct Clean {
    text: String,
    /// How many characters `text` has.
    count: usize,
    /// How many it may have.
    most: usize,
    /// Whether it may have more than one line.
    lines: bool,
    /// The white space seen since the last character, which only counts when
    /// another comes after it.
    space: String,
    /// How many characters `space` has.
    spaces: usize,
    /// Whether the last one was a carriage return, which is a line break with
    /// the line feed that may come after it.
    returned: bool,
    /// Whether something did not fit.
    cut: bool,
}

impl Clean {
    fn new(most: usize, lines: bool) -> Self {
        Self {
            text: String::new(),
            count: 0,
            most: most.max(1),
            lines,
            space: String::new(),
            spaces: 0,
            returned: false,
            cut: false,
        }
    }

    /// Adds `c`, if it is something to be read. `false` when it did not fit.
    fn push(&mut self, c: char) -> bool {
        let returned = std::mem::replace(&mut self.returned, c == '\r');
        match c {
            '\n' if returned => return true,
            '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}' => {
                self.space(if self.lines { '\n' } else { ' ' });
                return true;
            }
            '\t' => {
                self.space(' ');
                return true;
            }
            c if is_hidden(c) => return true,
            c if c.is_whitespace() => {
                self.space(if self.lines { c } else { ' ' });
                return true;
            }
            _ => {}
        }
        let count = self.count + self.spaces + 1;
        if count > self.most {
            self.cut = true;
            return false;
        }
        self.text.push_str(&self.space);
        self.space.clear();
        self.spaces = 0;
        self.text.push(c);
        self.count = count;
        true
    }

    /// Notes white space, which is nothing at the start of the text. More of it
    /// than the text has room for is not kept: nothing fits after it.
    fn space(&mut self, c: char) {
        let one = !self.lines && self.spaces > 0;
        if !self.text.is_empty() && !one && self.spaces < self.most {
            self.space.push(c);
            self.spaces += 1;
        }
    }

    /// The text, with an ellipsis when it is not `whole` or did not fit.
    fn finish(mut self, whole: bool) -> String {
        if whole && !self.cut {
            return self.text;
        }
        if self.count == self.most {
            self.text.pop();
        }
        self.text.truncate(self.text.trim_end().len());
        self.text.push('…');
        self.text
    }
}

/// Whether `c` shows nothing and can make the rest read as something else: a
/// control character, or one that reverses the order of what follows it.
fn is_hidden(c: char) -> bool {
    c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

#[cfg(test)]
#[path = "../../../../fuzz/src/markup.rs"]
mod check;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markup_goes_and_what_it_says_stays() {
        for (sent, shown) in [
            ("plain", "plain"),
            (
                "<b>Ana</b>: <i>are you <u>there</u>?</i>",
                "Ana: are you there?",
            ),
            ("<B>loud</B >", "loud"),
            (
                "see <a href=\"https://a.b/?x=1&amp;y=2\">this</a>",
                "see this",
            ),
            (
                "<img src=\"/tmp/a.png\" alt=\"a cat &amp; a dog\"/> hi",
                "a cat & a dog hi",
            ),
            ("<img alt='>' src=x>", ">"),
            ("<img src=/a/b.png alt=cat>", "cat"),
            ("<img src='x'/>", ""),
            ("a &lt;b&gt; c", "a <b> c"),
            ("&amp;lt;", "&lt;"),
            ("&#8217;&#x2019;&quot;&apos;", "’’\"'"),
            ("one\r\ntwo\rthree\nfour", "one\ntwo\nthree\nfour"),
            ("  a\n\n  b \n", "a\n\n  b"),
        ] {
            assert_eq!(body(sent, 4096), shown, "{sent}");
        }
    }

    #[test]
    fn what_is_no_markup_stays_as_it_was_written() {
        for sent in [
            "1 < 2 && 3 > 2",
            "<3",
            "<",
            "&",
            "&nothing; &#xD800; &#x110000; &#-5; &#+5; &; &#; &#x;",
            "<br> <script>x</script> <body> <bold> <!-- b -->",
            "<b",
            "<a href=\"never closed",
            "< b>",
            "<b=x>",
            "Vec<T> and <T>",
        ] {
            assert_eq!(body(sent, 4096), sent);
        }
    }

    #[test]
    fn nothing_hidden_gets_through() {
        let dressed = "invoice\u{202e}fdp.exe";
        assert_eq!(line(dressed, 512), "invoicefdp.exe");
        assert_eq!(body("a&#x202E;b&#0;c&#7;d", 512), "abcd");
        assert_eq!(body("<img alt=\"x&#x2066;y\u{2069}\">", 512), "xy");
        assert_eq!(line("\u{1b}[31mred\u{0}\u{7f}\u{9b}", 512), "[31mred");
        assert_eq!(body("a\u{2028}b\u{2029}c\u{85}d\te", 512), "a\nb\nc\nd e");
    }

    #[test]
    fn a_title_is_one_line() {
        for (sent, shown) in [
            (" two\n\n lines\t here ", "two lines here"),
            ("a\r\nb", "a b"),
            ("\u{2028}", ""),
            ("<b>as it is</b> &amp;", "<b>as it is</b> &amp;"),
        ] {
            assert_eq!(line(sent, 512), shown, "{sent}");
        }
    }

    #[test]
    fn what_is_too_long_ends_with_an_ellipsis() {
        assert_eq!(line("12345", 5), "12345");
        assert_eq!(line("12345     ", 5), "12345");
        assert_eq!(line("123456", 5), "1234…");
        assert_eq!(line("éééééé", 5), "éééé…");
        assert_eq!(line("abc  def", 5), "abc…");
        assert_eq!(body("<b>12345</b>6", 5), "1234…");
        assert_eq!(body("12345</b>", 5), "12345");
        let much = "x".repeat(READ * 3);
        assert_eq!(body(&much, 4096).chars().count(), 4096);
        // All that was looked at was markup, and there was more.
        assert_eq!(body(&"<b >".repeat(READ), 4096), "…");
    }

    /// Each of these is a page of work done over again at every character when
    /// what is looked at has no end.
    #[test]
    fn a_text_made_to_take_long_does_not() {
        for piece in [
            "<a ",
            "<img alt=\"",
            "&#",
            "&amp",
            " ",
            "\n",
            "<b/",
            "<a x=",
        ] {
            let long = piece.repeat((4 << 20) / piece.len());
            assert!(body(&long, 4096).chars().count() <= 4096, "{piece}");
            assert!(line(&long, 512).chars().count() <= 512, "{piece}");
        }
    }

    #[test]
    fn hostile_texts_keep_to_the_rules() {
        let seeds = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fuzz/seeds/markup");
        let mut count = 0;
        for seed in std::fs::read_dir(seeds).unwrap() {
            let seed = std::fs::read(seed.unwrap().path()).unwrap();
            check::markup(&seed);
            // And every way to cut it short, or to break a byte of it.
            for end in 0..seed.len() {
                check::markup(&seed[..end]);
                let mut broken = Vec::from(&*seed);
                for byte in *b"<>&;\"'/= \n" {
                    broken[end] = byte;
                    check::markup(&broken);
                }
            }
            count += 1;
        }
        assert!(count > 0);
    }
}
