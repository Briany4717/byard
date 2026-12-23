//! Type signatures: which are valid, and where one type ends.

/// The longest a signature may be, in bytes.
const LONGEST: usize = 255;

/// How many arrays may be inside one another, and how many structures.
const DEEPEST: u8 = 32;

/// Whether `code` is a basic type, which is what a dictionary's key must be.
fn is_basic(code: u8) -> bool {
    matches!(
        code,
        b'y' | b'b' | b'n' | b'q' | b'i' | b'u' | b'x' | b't' | b'd' | b's' | b'o' | b'g' | b'h'
    )
}

/// The length of the single complete type `signature` starts with, or `None`
/// when it starts with none.
fn one(signature: &[u8], arrays: u8, structures: u8) -> Option<usize> {
    match *signature.first()? {
        b'a' if arrays < DEEPEST => {
            let element = &signature[1..];
            if element.first() != Some(&b'{') {
                return Some(1 + one(element, arrays + 1, structures)?);
            }
            // The only place a dictionary's entry may be, with a basic key
            // and exactly one value.
            if !is_basic(*element.get(1)?) {
                return None;
            }
            let value = one(&element[2..], arrays + 1, structures)?;
            (element.get(2 + value) == Some(&b'}')).then_some(value + 4)
        }
        b'(' if structures < DEEPEST => {
            let mut at = 1;
            loop {
                at += one(&signature[at..], arrays, structures + 1)?;
                if signature.get(at)? == &b')' {
                    return Some(at + 1);
                }
            }
        }
        code if code == b'v' || is_basic(code) => Some(1),
        _ => None,
    }
}

/// Splits the first single complete type off `signature`.
pub(crate) fn split(signature: &str) -> Option<(&str, &str)> {
    signature.split_at_checked(one(signature.as_bytes(), 0, 0)?)
}

/// Whether `signature` is a list of single complete types, none included.
pub(crate) fn is_valid(signature: &str) -> bool {
    let mut rest = signature;
    while !rest.is_empty() {
        let Some((_, after)) = split(rest) else {
            return false;
        };
        rest = after;
    }
    signature.len() <= LONGEST
}

/// Whether `signature` is exactly one complete type, as a variant's is.
pub(crate) fn is_single(signature: &str) -> bool {
    signature.len() <= LONGEST && matches!(split(signature), Some((_, "")))
}

/// The boundary a value of the type `signature` starts with is aligned to.
pub(crate) fn alignment(signature: &str) -> usize {
    match signature.as_bytes().first() {
        Some(b'y' | b'g' | b'v') => 1,
        Some(b'n' | b'q') => 2,
        Some(b'x' | b't' | b'd' | b'(' | b'{') => 8,
        _ => 4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_signature_is_a_list_of_complete_types() {
        for good in [
            "",
            "s",
            "ii",
            "aiai",
            "(ii)(ii)",
            "(i(ii))",
            "a{sv}",
            "a{sas}v",
            "aa{sv}",
            "a(iiay)",
            "(ia{sv}av)",
            "a{oa{sa{sv}}}",
        ] {
            assert!(is_valid(good), "{good}");
        }
        for bad in [
            "a", "aa", "(ii", "ii)", "()", "r", "e", "m", "*", "{sv}", "(a{sv)", "a{s}", "a{svv}",
            "a{vs}", "a{(i)s}", "a{ass}", "a{}", "a{", "a{s", "é",
        ] {
            assert!(!is_valid(bad), "{bad}");
        }
    }

    #[test]
    fn nesting_and_length_have_the_specifications_limits() {
        let arrays = |n: usize| format!("{}y", "a".repeat(n));
        let structures = |n: usize| format!("{}y{}", "(".repeat(n), ")".repeat(n));
        assert!(is_valid(&arrays(32)));
        assert!(!is_valid(&arrays(33)));
        assert!(is_valid(&structures(32)));
        assert!(!is_valid(&structures(33)));
        let both = format!("{}{}", "a".repeat(32), structures(32));
        assert!(is_valid(&both));
        assert!(is_valid(&"y".repeat(255)));
        assert!(!is_valid(&"y".repeat(256)));
    }

    #[test]
    fn a_variant_holds_exactly_one_type() {
        for good in ["i", "ai", "(ii)", "a{sv}", "v"] {
            assert!(is_single(good), "{good}");
        }
        for bad in ["", "ii", "a", "aiai"] {
            assert!(!is_single(bad), "{bad}");
        }
    }
}
