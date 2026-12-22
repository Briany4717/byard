//! The security descriptor a Windows pipe is created with, as text. Kept
//! apart from the Windows calls so it is checked on every platform.

/// The SDDL that grants `sid` full access and no one else any (`P` protects
/// the DACL from inherited entries): `D:P(A;;GA;;;<sid>)`.
#[must_use]
pub(crate) fn current_user_only(sid: &str) -> String {
    format!("D:P(A;;GA;;;{sid})")
}

/// Whether `sid` reads as a SID in its string form (`S-1-5-21-...`), so a
/// malformed one never reaches the descriptor.
#[must_use]
pub(crate) fn is_sid(sid: &str) -> bool {
    let mut parts = sid.split('-');
    parts.next() == Some("S") && parts.next() == Some("1") && {
        let rest: Vec<&str> = parts.collect();
        !rest.is_empty()
            && rest
                .iter()
                .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_user_is_granted_access() {
        assert_eq!(
            current_user_only("S-1-5-21-1004336348-1177238915-682003330-512"),
            "D:P(A;;GA;;;S-1-5-21-1004336348-1177238915-682003330-512)"
        );
    }

    #[test]
    fn a_sid_is_checked_before_it_is_used() {
        assert!(is_sid("S-1-5-21-1004336348-1177238915-682003330-512"));
        assert!(!is_sid("S-1-5-21-12)(A;;GA;;;WD"));
        assert!(!is_sid("S-1"));
        assert!(!is_sid("WD"));
    }
}
