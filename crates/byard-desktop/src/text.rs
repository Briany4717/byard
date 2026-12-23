//! Untrusted text from other programs (RFC-0083 §13).

/// Maximum length in Unicode scalar values for a single-line title or name.
pub(crate) const MAX_TITLE: usize = 512;

/// Characters that never survive single-line sanitization: control characters
/// and Unicode bidirectional override and isolate controls.
fn is_stripped(c: char) -> bool {
    c.is_control() || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Sanitizes an untrusted single-line string from another program.
///
/// Removes control characters and bidirectional overrides/isolates, trims
/// leading and trailing whitespace, and truncates to at most `max_chars`
/// Unicode scalar values with a trailing `…` if longer.
pub(crate) fn clean_line(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let trimmed = raw.trim_matches(|c: char| is_stripped(c) || c.is_whitespace());
    if trimmed.is_empty() {
        return String::new();
    }
    let cap = trimmed
        .len()
        .saturating_add('…'.len_utf8())
        .min(max_chars.saturating_mul(4));
    let mut out = String::with_capacity(cap);
    let mut chars = trimmed.chars().filter(|&c| !is_stripped(c));
    for c in chars.by_ref().take(max_chars) {
        out.push(c);
    }
    if chars.next().is_some() {
        out.pop();
        let end = out.trim_end().len();
        out.truncate(end);
        out.push('…');
    }
    out
}

/// [`clean_line`] of a name, as of a network or a device.
pub(crate) fn clean_name(raw: &str) -> String {
    clean_line(raw, MAX_TITLE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_line_trims_normal_text() {
        assert_eq!(clean_line("  hello world  ", MAX_TITLE), "hello world");
        assert_eq!(clean_line("\u{00A0}trimmed\u{2003}", MAX_TITLE), "trimmed");
        assert_eq!(clean_line("   ", MAX_TITLE), "");
        assert_eq!(clean_line("", MAX_TITLE), "");
    }

    #[test]
    fn clean_line_strips_control_chars() {
        assert_eq!(clean_line("\0\x07he\nll\ro\t!", MAX_TITLE), "hello!");
        assert_eq!(clean_line("\x07  spaced  \n\r\t", MAX_TITLE), "spaced");
    }

    #[test]
    fn clean_line_strips_bidi_overrides_and_isolates() {
        let input =
            "\u{202A}a\u{202B}b\u{202C}c\u{202D}d\u{202E}e\u{2066}f\u{2067}g\u{2068}h\u{2069}i";
        assert_eq!(clean_line(input, MAX_TITLE), "abcdefghi");
    }

    #[test]
    fn clean_line_preserves_exact_limit_and_truncates_over_limit() {
        let exact = "a".repeat(MAX_TITLE);
        assert_eq!(clean_line(&exact, MAX_TITLE), exact);

        let over = "a".repeat(MAX_TITLE + 1);
        let cleaned = clean_line(&over, MAX_TITLE);
        assert_eq!(cleaned.chars().count(), MAX_TITLE);
        assert_eq!(cleaned, format!("{}…", "a".repeat(MAX_TITLE - 1)));
    }

    #[test]
    fn clean_line_handles_zero_limit_and_trailing_whitespace_before_ellipsis() {
        assert_eq!(clean_line("hello", 0), "");
        assert_eq!(clean_line("abc   def", 5), "abc…");
        assert_eq!(clean_line("ab", 1), "…");
        assert_eq!(clean_line("a", 1), "a");
    }

    #[test]
    fn clean_line_counts_multibyte_chars_not_bytes() {
        let exact = "é".repeat(MAX_TITLE);
        assert_eq!(clean_line(&exact, MAX_TITLE), exact);

        let over = "🎵".repeat(MAX_TITLE + 1);
        let cleaned = clean_line(&over, MAX_TITLE);
        assert_eq!(cleaned.chars().count(), MAX_TITLE);
        assert_eq!(cleaned, format!("{}…", "🎵".repeat(MAX_TITLE - 1)));
    }
}
