//! Small shared utilities (diagnostic hints).

/// The Levenshtein edit distance between two strings, used to suggest a
/// "did you mean …?" correction for unknown views/attributes (RFC-0002 D4).
#[must_use]
pub fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut curr = vec![0usize; b.len() + 1];
    for (i, &ca) in a.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b.len()]
}

/// The candidate `name` is a typo of: at most two edits away, the slips of a
/// hand (a letter dropped, doubled, swapped or wrong). Where a near name is
/// taken as a mistake and not only offered as a hint, [`closest_match`]'s
/// reach of half the name is too far: it read the controller `BrowserMemory`
/// as a misspelt `BrowserData`.
#[must_use]
pub fn typo_of<'a>(name: &str, candidates: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    candidates
        .into_iter()
        .map(|c| (levenshtein(name, c), c))
        .filter(|(d, _)| *d <= 2)
        .min_by_key(|(d, c)| (*d, *c))
        .map(|(_, c)| c)
}

/// Returns the candidate closest to `name` (by edit distance), if one is within
/// a small threshold scaled to the name length, otherwise `None`, so an
/// unrelated typo does not produce a misleading suggestion.
#[must_use]
pub fn closest_match<'a>(
    name: &str,
    candidates: impl IntoIterator<Item = &'a str>,
) -> Option<&'a str> {
    let threshold = (name.len() / 2).max(2);
    candidates
        .into_iter()
        .map(|c| (levenshtein(name, c), c))
        .filter(|(d, _)| *d <= threshold)
        // Tie-break by the candidate name so the suggestion is deterministic
        // regardless of iteration order (e.g. `gp` → `gap`, not the equally
        // close `p`).
        .min_by_key(|(d, c)| (*d, *c))
        .map(|(_, c)| c)
}

/// The modifier spellings the chord grammar knows, for the suggestion after an
/// unknown one. The canonical spelling comes first for each family, so a
/// suggestion reads as the language writes it. The named keys are
/// [`byard_core::platform::NAMED_KEYS`], so the two cannot drift.
const CHORD_MODIFIERS: &[&str] = &[
    "shift", "ctrl", "control", "alt", "option", "meta", "cmd", "command", "super", "win", "mod",
];

/// Every chord part a suggestion is chosen from: the modifiers and their
/// aliases, then the named keys.
fn chord_parts() -> impl Iterator<Item = &'static str> {
    CHORD_MODIFIERS
        .iter()
        .copied()
        .chain(byard_core::platform::NAMED_KEYS.iter().copied())
}

/// The first part of a chord that is neither a modifier nor a key the grammar
/// knows, for the message of an unknown chord.
///
/// A single character is always a key, so it is never the unknown part. The
/// whole chord is returned when every part is known: the failure was
/// something else, such as a chord that names no key at all.
#[must_use]
pub fn unknown_chord_part(chord: &str) -> String {
    chord
        .split('+')
        .filter(|word| !word.is_empty())
        .find(|word| {
            word.chars().count() != 1
                && !chord_parts().any(|known| known.eq_ignore_ascii_case(word))
        })
        .map_or_else(|| chord.to_string(), str::to_string)
}

/// The nearest known chord part to the unknown one in `chord`, so an
/// `UnknownShortcutKey` can say "did you mean …?".
#[must_use]
pub fn chord_hint(chord: &str) -> Option<String> {
    let word = unknown_chord_part(chord);
    if word.is_empty() || (word == chord && chord.contains('+')) {
        // Nothing to blame, or every part is known.
        return None;
    }
    let lower = word.to_ascii_lowercase();
    let known: Vec<String> = chord_parts().map(str::to_ascii_lowercase).collect();
    closest_match(&lower, known.iter().map(String::as_str))
        .and_then(|hit| chord_parts().find(|part| part.eq_ignore_ascii_case(hit)))
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distance_basics() {
        assert_eq!(levenshtein("gap", "gap"), 0);
        assert_eq!(levenshtein("gp", "gap"), 1);
        assert_eq!(levenshtein("", "abc"), 3);
    }

    #[test]
    fn suggests_close_candidate() {
        assert_eq!(
            closest_match("gp", ["gap", "padding", "color"]),
            Some("gap")
        );
    }

    #[test]
    fn no_suggestion_for_unrelated() {
        assert_eq!(closest_match("xyzzy", ["gap", "padding"]), None);
    }

    #[test]
    fn a_chord_blames_its_unknown_part_and_suggests_the_nearest() {
        assert_eq!(unknown_chord_part("mod+Escap"), "Escap");
        assert_eq!(chord_hint("mod+Escap").as_deref(), Some("Escape"));
        assert_eq!(unknown_chord_part("hyper+a"), "hyper");
        assert_eq!(chord_hint("hyper+a").as_deref(), Some("super"));
        // Every part known: nothing single to blame.
        assert_eq!(chord_hint("mod+shift+t"), None);
        assert_eq!(chord_hint(""), None);
    }
}
