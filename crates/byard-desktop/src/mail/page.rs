//! The words of a letter that is written as a page: its text, by its lines.

use mail_parser::decoders::html::add_html_token;

/// What is never shown of a page.
const HIDDEN: [&str; 5] = ["head", "script", "style", "template", "title"];

/// What has an empty line around it, and what only begins a line.
const APART: [&str; 13] = [
    "blockquote",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "hr",
    "ol",
    "p",
    "pre",
    "table",
    "ul",
];
const LINES: [&str; 13] = [
    "address", "article", "aside", "center", "dd", "div", "dl", "dt", "footer", "header", "li",
    "section", "tr",
];

/// The longest name of a letter, as in `&nbsp;`.
const ENTITY: usize = 32;

/// The text of `html`.
pub(super) fn text(html: &str) -> String {
    let mut text = Text::default();
    let mut rest = html;
    while let Some(at) = rest.find('<') {
        text.say(&rest[..at]);
        rest = &rest[at..];
        if let Some(comment) = rest.strip_prefix("<!--") {
            rest = comment.find("-->").map_or("", |end| &comment[end + 3..]);
            continue;
        }
        let Some((name, closes, after)) = tag(rest) else {
            text.say("<");
            rest = &rest[1..];
            continue;
        };
        rest = after;
        let is = |names: &[&str]| names.iter().any(|one| one.eq_ignore_ascii_case(name));
        if !closes && is(&HIDDEN) {
            rest = past(after, name);
        } else if is(&["br"]) {
            text.end_line();
        } else if is(&APART) {
            text.part();
        } else if is(&LINES) {
            text.begin_line();
            if !closes && is(&["li"]) {
                text.say("- ");
            }
        } else if is(&["td", "th"]) {
            text.space = true;
        }
    }
    text.say(rest);
    text.all
}

/// The name of the tag that `rest` begins with, whether it closes, and what is
/// after it. `None` when it is a letter like any other.
fn tag(rest: &str) -> Option<(&str, bool, &str)> {
    let inside = &rest[1..];
    let (name, closes) = match inside.strip_prefix('/') {
        Some(name) => (name, true),
        None => (inside, false),
    };
    if !name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '!' || c == '?') {
        return None;
    }
    let mut quote = None;
    let end = name.find(|c| {
        match (quote, c) {
            (None, '>') => return true,
            (None, '"' | '\'') => quote = Some(c),
            (Some(open), c) if open == c => quote = None,
            _ => {}
        }
        false
    });
    // A quote nobody closed hides no more than its tag.
    let end = end.or_else(|| name.find('>'))?;
    let long = name.find(|c: char| !c.is_ascii_alphanumeric());
    Some((&name[..long.unwrap_or(end)], closes, &name[end + 1..]))
}

/// What is after the end of the element `name`.
fn past<'a>(rest: &'a str, name: &str) -> &'a str {
    let mut from = rest;
    while let Some(at) = from.find("</") {
        let Some((found, _, after)) = tag(&from[at..]) else {
            from = &from[at + 2..];
            continue;
        };
        if found.eq_ignore_ascii_case(name) {
            return after;
        }
        from = after;
    }
    ""
}

#[derive(Default)]
struct Text {
    all: String,
    /// Whether the next word is apart from the last.
    space: bool,
}

impl Text {
    /// Adds what is between two tags.
    fn say(&mut self, mut words: &str) {
        while let Some(at) = words.find(|c: char| c == '&' || c.is_ascii_whitespace()) {
            self.word(&words[..at]);
            words = &words[at..];
            if !words.starts_with('&') {
                self.space = true;
                words = &words[1..];
                continue;
            }
            let end = words.bytes().take(ENTITY).position(|b| b == b';');
            let (entity, rest) = words.split_at(end.map_or(1, |end| end + 1));
            let mut letter = String::new();
            add_html_token(&mut letter, entity.as_bytes(), false);
            self.word(&letter);
            words = rest;
        }
        self.word(words);
    }

    /// Adds a word, or some of its letters.
    fn word(&mut self, word: &str) {
        for letter in word.chars() {
            match letter {
                '\u{a0}' => self.space = true,
                // What fills the line that a list shows, and is not seen.
                '\u{ad}' | '\u{34f}' | '\u{200b}'..='\u{200f}' | '\u{2060}' | '\u{feff}' => {}
                letter => {
                    if std::mem::take(&mut self.space) && !self.begins() {
                        self.all.push(' ');
                    }
                    self.all.push(letter);
                }
            }
        }
    }

    fn begins(&self) -> bool {
        self.all.is_empty() || self.all.ends_with('\n')
    }

    fn end_line(&mut self) {
        self.all.push('\n');
        self.space = false;
    }

    fn begin_line(&mut self) {
        if !self.begins() {
            self.end_line();
        }
        self.space = false;
    }

    fn part(&mut self) {
        self.begin_line();
        if !self.all.is_empty() && !self.all.ends_with("\n\n") {
            self.all.push('\n');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_is_read_by_its_lines() {
        let html = "<html><head><title>no</title><style>p > a { }</style></head><body>\
            <h1>Offer</h1><p>Hi <b>Ana</b>,<br class='x'>it is\n  9&nbsp;&euro; &amp; &#x41;</p>\
            <ul><li>one<li>two</ul><div>a</div><div>b</div>\
            <table><tr><td>x</td><td>1</td></tr><tr><td>y</td><td>2</td></tr></table>\
            <!-- <p>not this</p> --><script>if (a<b) {}</script>end</body></html>";
        assert_eq!(
            text(html),
            "Offer\n\nHi Ana,\nit is 9 \u{20ac} & A\n\n- one\n- two\n\na\nb\n\nx 1\ny 2\n\nend"
        );
    }

    #[test]
    fn what_is_no_page_is_still_read() {
        assert_eq!(
            text("a < b & c > d &nothing; &"),
            "a < b & c > d &nothing; &"
        );
        assert_eq!(text("<a title=\"1 > 2\">x</a>"), "x");
        assert_eq!(text("<a title=\"open>x</a>"), "x");
        assert_eq!(text("<style>never closed"), "");
        assert_eq!(text("é<"), "é<");
        assert_eq!(text("x&zwnj;&#847;&nbsp;&zwnj;y"), "x y");
    }
}
