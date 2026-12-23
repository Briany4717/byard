//! Which paths and names the specification lets a message carry.

/// The longest a bus name, an interface or a member may be, in bytes.
const LONGEST: usize = 255;

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Whether `path` is an object's path: `/`, or elements after a slash each.
pub(crate) fn is_path(path: &str) -> bool {
    path == "/"
        || path.strip_prefix('/').is_some_and(|rest| {
            rest.split('/')
                .all(|element| !element.is_empty() && element.bytes().all(is_word))
        })
}

/// Whether `name` is a method's or a signal's.
pub(crate) fn is_member(name: &str) -> bool {
    name.len() <= LONGEST
        && name.bytes().all(is_word)
        && name.bytes().next().is_some_and(|b| !b.is_ascii_digit())
}

/// Whether `name` is an interface's, which is also what an error's looks like.
pub(crate) fn is_interface(name: &str) -> bool {
    name.len() <= LONGEST && name.contains('.') && name.split('.').all(is_member)
}

/// Whether `name` is made of a bus name's elements, whose first letter may be
/// a digit only in the names the bus gives.
fn has_elements(name: &str, unique: bool) -> bool {
    name.len() <= LONGEST
        && name.split('.').all(|element| {
            element.bytes().all(|b| is_word(b) || b == b'-')
                && element
                    .bytes()
                    .next()
                    .is_some_and(|b| unique || !b.is_ascii_digit())
        })
}

/// Whether `name` is a connection's: the unique one the bus gave it (`:1.7`)
/// or one it asked for (`org.example.Player`).
pub(crate) fn is_bus(name: &str) -> bool {
    name.len() <= LONGEST
        && name.contains('.')
        && match name.strip_prefix(':') {
            Some(unique) => has_elements(unique, true),
            None => has_elements(name, false),
        }
}

/// Whether `name` may be what a group of bus names starts with: one of them,
/// or no more than its first element.
pub(crate) fn is_namespace(name: &str) -> bool {
    has_elements(name, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_follow_the_specification() {
        for good in ["/", "/a", "/org/freedesktop/DBus", "/_1/2"] {
            assert!(is_path(good), "{good}");
        }
        for bad in ["", "a", "//", "/a/", "/a//b", "/a-b", "/a.b", "/é"] {
            assert!(!is_path(bad), "{bad}");
        }
    }

    #[test]
    fn names_follow_the_specification() {
        for good in ["org.freedesktop.DBus", "a.b", "org._7_zip.Plugin"] {
            assert!(is_interface(good), "{good}");
            assert!(is_bus(good), "{good}");
        }
        for bad in ["", "org", ".a.b", "a..b", "a.b.", "a.7zip", "a.b c"] {
            assert!(!is_interface(bad), "{bad}");
            assert!(!is_bus(bad), "{bad}");
        }
        // A hyphen is a bus name's and not an interface's, and only a unique
        // name's elements may begin with a digit.
        assert!(is_bus("org.my-app.Player"));
        assert!(!is_interface("org.my-app.Player"));
        assert!(is_bus(":1.42"));
        assert!(!is_bus("1.42"));
        assert!(!is_bus(":1"));
        assert!(is_member("GetAll") && is_member("_x1"));
        assert!(!is_member("") && !is_member("1x") && !is_member("a.b"));
        let long = "a".repeat(256);
        assert!(!is_member(&long) && !is_interface(&format!("a.{long}")));
        assert!(is_namespace("org") && is_namespace("org.mpris.MediaPlayer2"));
        assert!(!is_namespace("") && !is_namespace("7up") && !is_namespace("a."));
    }
}
