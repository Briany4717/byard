//! The patterns that name files in the settings, as `**/generated/**`.

use regex::RegexSet;

/// A list of patterns, together.
#[derive(Debug, Clone, Default)]
pub struct Globs(RegexSet);

impl Globs {
    /// The patterns `written`. One that cannot be read names nothing.
    #[must_use]
    pub fn new(written: &[String]) -> Self {
        let read = written
            .iter()
            .map(|glob| expression(glob.trim()))
            .filter(|regex| regex::Regex::new(regex).is_ok());
        Self(RegexSet::new(read).unwrap_or_default())
    }

    /// Whether one of them names `id`, a path in the project with `/` between
    /// its names.
    #[must_use]
    pub fn name(&self, id: &str) -> bool {
        !self.0.is_empty() && self.0.is_match(id)
    }
}

/// The regular expression of a pattern: `*` is any part of a name, `?` one
/// character of it, `**` any folders, `[ab]` one of these characters and
/// `{a,b}` one of these texts.
fn expression(glob: &str) -> String {
    let mut out = String::from("^");
    let mut rest = glob.strip_prefix("./").unwrap_or(glob);
    let mut open = 0;
    while let Some(c) = rest.chars().next() {
        if let Some(after) = rest.strip_prefix("**/") {
            out.push_str("(?:.*/)?");
            rest = after;
            continue;
        }
        if let Some(after) = rest.strip_prefix("**") {
            out.push_str(".*");
            rest = after;
            continue;
        }
        rest = &rest[c.len_utf8()..];
        match c {
            '*' => out.push_str("[^/]*"),
            '?' => out.push_str("[^/]"),
            '[' | ']' => out.push(c),
            '{' => {
                open += 1;
                out.push_str("(?:");
            }
            '}' if open > 0 => {
                open -= 1;
                out.push(')');
            }
            ',' if open > 0 => out.push('|'),
            c => out.push_str(&regex::escape(c.encode_utf8(&mut [0; 4]))),
        }
    }
    out.push('$');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pattern_names_what_it_would_in_a_shell() {
        let globs = |glob: &str| Globs::new(&[glob.to_string()]);
        for (glob, yes, no) in [
            ("**/.git", ".git", "a.git"),
            ("**/.git", "a/b/.git", ".github"),
            ("**/generated/**", "src/generated/a.rs", "src/generated.rs"),
            ("src/*.byd", "src/main.byd", "src/parts/main.byd"),
            ("**/*.{png,jpg}", "a/b.jpg", "a/b.gif"),
            ("a?.txt", "ab.txt", "a/.txt"),
            ("[ab].txt", "a.txt", "c.txt"),
        ] {
            assert!(globs(glob).name(yes), "{glob} names {yes}");
            assert!(!globs(glob).name(no), "{glob} does not name {no}");
        }
        // One that is wrong takes nothing with it.
        let both = Globs::new(&["[".to_string(), "b".to_string()]);
        assert!(both.name("b") && !both.name("["));
        assert!(!Globs::default().name(""));
    }
}
