//! Cleaning display names received from system services.

/// Maximum length of a cleaned display name, in Unicode scalar values.
pub(crate) const NAME_MAX: usize = 512;

/// Strips control and bidirectional override/isolate characters from `raw` and
/// truncates to [`NAME_MAX`] characters, appending `'…'` when shortened.
pub(crate) fn clean_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(NAME_MAX));
    let mut kept = 0usize;
    let mut chars = raw.chars().filter(|&c| is_safe_char(c));
    while kept < NAME_MAX {
        let Some(c) = chars.next() else {
            return out;
        };
        out.push(c);
        kept += 1;
    }
    if chars.next().is_some() {
        out.pop();
        out.push('…');
    }
    out
}

fn is_safe_char(c: char) -> bool {
    !c.is_control() && !matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

#[cfg(test)]
mod tests {
    use super::{NAME_MAX, clean_name};

    #[test]
    fn strips_control_characters() {
        assert_eq!(clean_name("a\0b\nc\rd\te\x1bf"), "abcdef");
    }

    #[test]
    fn strips_bidi_overrides_and_isolates() {
        let raw =
            "hi\u{202A}a\u{202B}b\u{202C}c\u{202D}d\u{202E}e\u{2066}f\u{2067}g\u{2068}h\u{2069}!";
        assert_eq!(clean_name(raw), "hiabcdefgh!");
    }

    #[test]
    fn keeps_normal_utf8() {
        let raw = "Café — 日本語 🎧";
        assert_eq!(clean_name(raw), raw);
    }

    #[test]
    fn exact_limit_has_no_ellipsis() {
        let raw = "a".repeat(NAME_MAX);
        let cleaned = clean_name(&raw);
        assert_eq!(cleaned.chars().count(), NAME_MAX);
        assert_eq!(cleaned, raw);
    }

    #[test]
    fn over_limit_multibyte_truncates_with_ellipsis() {
        let raw = "é".repeat(NAME_MAX + 5);
        let cleaned = clean_name(&raw);
        let chars: Vec<char> = cleaned.chars().collect();
        assert_eq!(chars.len(), NAME_MAX);
        assert_eq!(chars[..NAME_MAX - 1], ['é'; NAME_MAX - 1]);
        assert_eq!(chars[NAME_MAX - 1], '…');
    }
}
