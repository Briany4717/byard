//! Snippets: a text with places to fill in, one after the other.
//!
//! They are written as editors and language servers write them. `$1`, `$2`…
//! are the places in the order they are gone through, `${1:name}` one with
//! something in it already, `${1|a,b|}` one of a few, of which the first goes
//! in, and `$0` where the caret ends. A number written twice is one place shown
//! twice. `$TM_SELECTED_TEXT` and the other variables are given by whoever
//! reads it, and `\$`, `\}` and `\\` are those characters.

use std::ops::Range;

/// A snippet that was read: its text, and where its places are in it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snippet {
    text: String,
    /// The places in the order they are gone through, each with the bytes of
    /// the text it is at: more than one when its number was written again. The
    /// last is where the caret ends.
    places: Vec<Vec<Range<usize>>>,
}

impl Snippet {
    /// Reads `source`, whose variables are all empty.
    #[must_use]
    pub fn read(source: &str) -> Self {
        Self::read_with(source, |_| None)
    }

    /// Reads `source`, with `variable` telling what a variable is by its name.
    /// One it does not know is what was written for that case, or nothing.
    #[must_use]
    pub fn read_with(source: &str, variable: impl Fn(&str) -> Option<String>) -> Self {
        let mut reader = Reader {
            rest: source,
            variable,
            text: String::with_capacity(source.len()),
            found: Vec::new(),
        };
        reader.read(false);
        let Reader {
            text, mut found, ..
        } = reader;
        // `$0` comes last, and is at the end when it was not written.
        found.sort_by_key(|(number, at)| (number.checked_sub(1).unwrap_or(u32::MAX), at.start));
        let mut places: Vec<Vec<Range<usize>>> = Vec::new();
        let mut last = None;
        for (number, at) in found {
            match places.last_mut() {
                Some(place) if last == Some(number) => place.push(at),
                _ => places.push(vec![at]),
            }
            last = Some(number);
        }
        if last != Some(0) {
            places.push(std::iter::once(text.len()..text.len()).collect());
        }
        Self { text, places }
    }

    /// The text that goes in.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Its places, in the order they are gone through.
    #[must_use]
    pub fn places(&self) -> &[Vec<Range<usize>>] {
        &self.places
    }

    /// The same snippet with each of its lines but the first as far in as
    /// `lead`, and each tab at the start of one written as `unit`.
    #[must_use]
    pub(super) fn indented(&self, lead: &str, unit: &str) -> Self {
        let mut text = String::with_capacity(self.text.len());
        // Where each byte of the old text is in the new one.
        let mut moved = Vec::with_capacity(self.text.len() + 1);
        let mut leading = false;
        for c in self.text.chars() {
            moved.extend(std::iter::repeat_n(text.len(), c.len_utf8()));
            if c == '\t' && leading {
                text.push_str(unit);
            } else {
                text.push(c);
                leading = false;
            }
            if c == '\n' {
                text.push_str(lead);
                leading = true;
            }
        }
        moved.push(text.len());
        let place = |at: &Range<usize>| moved[at.start]..moved[at.end];
        Self {
            places: self
                .places
                .iter()
                .map(|p| p.iter().map(place).collect())
                .collect(),
            text,
        }
    }
}

struct Reader<'a, F> {
    rest: &'a str,
    variable: F,
    text: String,
    found: Vec<(u32, Range<usize>)>,
}

impl<F: Fn(&str) -> Option<String>> Reader<'_, F> {
    /// Reads up to the end, or up to the `}` that closes what it is `inside`.
    fn read(&mut self, inside: bool) {
        while let Some(c) = self.next() {
            match c {
                '\\' => match self.rest.chars().next() {
                    Some(e @ ('$' | '}' | '\\')) => {
                        self.next();
                        self.text.push(e);
                    }
                    _ => self.text.push('\\'),
                },
                '}' if inside => return,
                '$' => self.place(),
                c => self.text.push(c),
            }
        }
    }

    /// Reads what comes after a `$`.
    fn place(&mut self) {
        let braced = self.rest.starts_with('{');
        let after = if braced { &self.rest[1..] } else { self.rest };
        let name_ends = after
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(after.len());
        // A number ends where its digits do: `$1st` is a place and `st`.
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        let name = &after[..if digits > 0 { digits } else { name_ends }];
        if name.is_empty() {
            self.text.push('$');
            return;
        }
        self.rest = &after[name.len()..];
        let from = self.text.len();
        let number: Option<u32> = name.parse().ok();
        if number.is_none() {
            if let Some(value) = (self.variable)(name) {
                self.text.push_str(&value);
                if braced {
                    self.skip();
                }
                return;
            }
        }
        if braced {
            match self.next() {
                Some(':') => self.read(true),
                Some('|') => self.choice(),
                Some('}') | None => {}
                // A change of what is there (`${1/a/b/}`), which is not made.
                Some(_) => self.skip(),
            }
        }
        if let Some(number) = number {
            let at = from..self.text.len();
            self.found.push((number, at));
        }
    }

    /// Takes the first of `a,b,c|}`.
    fn choice(&mut self) {
        let end = self.rest.find("|}").unwrap_or(self.rest.len());
        let first = self.rest[..end].split(',').next().unwrap_or_default();
        self.text.push_str(first);
        self.rest = self.rest.get(end + 2..).unwrap_or_default();
    }

    /// Goes past the `}` that closes what was begun.
    fn skip(&mut self) {
        let mut open = 1_u32;
        while let Some(c) = self.next() {
            match c {
                '\\' => {
                    self.next();
                }
                '{' => open += 1,
                '}' => {
                    open -= 1;
                    if open == 0 {
                        return;
                    }
                }
                _ => {}
            }
        }
    }

    fn next(&mut self) -> Option<char> {
        let c = self.rest.chars().next()?;
        self.rest = &self.rest[c.len_utf8()..];
        Some(c)
    }
}

#[cfg(test)]
mod tests {
    use super::Snippet;

    /// The text, and what is in each place in order.
    fn read(source: &str) -> (String, Vec<String>) {
        let snippet = Snippet::read_with(source, |name| {
            (name == "TM_SELECTED_TEXT").then(|| "chosen".to_owned())
        });
        let places = snippet.places().iter().map(|place| {
            let at: Vec<&str> = place
                .iter()
                .map(|r| &snippet.text()[r.start..r.end])
                .collect();
            format!("{}:{}", place[0].start, at.join("+"))
        });
        (snippet.text().to_owned(), places.collect())
    }

    fn places(list: &[&str]) -> Vec<String> {
        list.iter().map(|p| (*p).to_owned()).collect()
    }

    #[test]
    fn places_are_gone_through_by_number_and_the_caret_ends_at_nought() {
        assert_eq!(
            read("fn ${1:name}($2) {\n\t$0\n}"),
            (
                "fn name() {\n\t\n}".into(),
                places(&["3:name", "8:", "13:"])
            )
        );
        // Without a `$0` it ends after the last letter.
        assert_eq!(read("a$1b"), ("ab".into(), places(&["1:", "2:"])));
        assert_eq!(read("plain"), ("plain".into(), places(&["5:"])));
    }

    #[test]
    fn a_number_written_twice_is_one_place() {
        assert_eq!(
            read("for ${1:i} in 0..n { $1 }$0"),
            ("for i in 0..n {  }".into(), places(&["4:i+", "18:"]))
        );
    }

    #[test]
    fn what_a_place_holds_may_have_places_and_choices() {
        assert_eq!(
            read("${1:a(${2:b})} ${3|x,y|}"),
            ("a(b) x".into(), places(&["0:a(b)", "2:b", "5:x", "6:"]))
        );
    }

    #[test]
    fn variables_are_told_and_the_rest_is_as_it_is_written() {
        assert_eq!(read("($TM_SELECTED_TEXT)$0").0, "(chosen)");
        assert_eq!(read("${TM_SELECTED_TEXT:x}|${NOPE:y}|$NOPE").0, "chosen|y|");
        assert_eq!(read(r"\$1 \} \\ \n 5$ $").0, r"$1 } \ \n 5$ $");
        assert_eq!(read("${1/(.*)/${1:/upcase}/}b").0, "b");
        // One cut short does not take the rest of the editor with it.
        assert_eq!(read("${1:a").0, "a");
        assert_eq!(read("${1|a").0, "a");
        assert_eq!(read("é${1:ñ}é$").1, places(&["2:ñ", "7:"]));
    }

    #[test]
    fn its_lines_go_as_far_in_as_where_it_is_put() {
        let snippet = Snippet::read("if $1 {\n\t$0\n}").indented("  ", "    ");
        assert_eq!(snippet.text(), "if  {\n      \n  }");
        let starts = snippet
            .places()
            .iter()
            .map(|p| (p.len(), p[0].start, p[0].end));
        assert_eq!(starts.collect::<Vec<_>>(), [(1, 3, 3), (1, 12, 12)]);
    }
}
