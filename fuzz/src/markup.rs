//! What a notification's text becomes, whatever its sender wrote: never longer
//! than was asked, and with nothing hidden in it.
use super::{body, line};

pub fn markup(bytes: &[u8]) {
    let text = String::from_utf8_lossy(bytes);
    for most in [1, 2, 16, 512] {
        let title = line(&text, most);
        let several = body(&text, most);
        assert!(!title.contains('\n'), "{title:?}");
        for shown in [&title, &several] {
            assert!(shown.chars().count() <= most, "{shown:?}");
            assert_eq!(shown.trim(), shown);
            assert!(
                !shown.contains(|c: char| {
                    (c.is_control() && c != '\n')
                        || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
                }),
                "{shown:?}"
            );
        }
        // What has nothing to take away is shown as it is.
        if !text.contains(['<', '&']) && !text.contains(char::is_whitespace) {
            assert_eq!(title, several);
        }
    }
}
