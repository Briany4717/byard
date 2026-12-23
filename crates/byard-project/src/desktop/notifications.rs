//! `[desktop.notifications]`: how the shell that shows the notifications treats
//! them (RFC-0083 §3, §6).

use std::time::Duration;

/// The most notifications a shell keeps (RFC-0083 §13), and how many when it
/// does not say.
const MOST: usize = 100;

/// The longest `timeout` there is. What should never stop being fresh is for
/// its sender to say.
const LONGEST: Duration = Duration::from_secs(24 * 60 * 60);

/// The `[desktop.notifications]` table.
///
/// ```toml
/// [desktop.notifications]
/// timeout = "5s"
/// keep = 100
/// replace = false
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotificationsConfig {
    /// `timeout`: how long one is fresh when its sender does not say.
    pub timeout: Duration,
    /// `keep`: how many there are at most, the newest.
    pub keep: usize,
    /// `replace`: whether to take the place of the program that shows them now,
    /// which only works when that program allows it.
    pub replace: bool,
}

impl Default for NotificationsConfig {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(5),
            keep: MOST,
            replace: false,
        }
    }
}

impl NotificationsConfig {
    /// The keys of the table.
    pub(super) const KEYS: [&'static str; 3] = ["timeout", "keep", "replace"];

    /// Reads the table. What it leaves out is as [`Default`] has it.
    pub(super) fn read(table: &toml::Table) -> Result<Self, String> {
        let mut config = Self::default();
        let wrong = |what: &str| format!("byard.toml: [desktop.notifications]: {what}");
        if let Some(value) = table.get("timeout") {
            config.timeout = value
                .as_str()
                .and_then(crate::manifest::parse_duration_ns)
                .map(Duration::from_nanos)
                .filter(|timeout| (Duration::from_millis(1)..=LONGEST).contains(timeout))
                .ok_or_else(|| {
                    wrong(
                        "`timeout` is how long a notification is fresh when its sender does not \
                         say, from a millisecond to a day, as in `timeout = \"5s\"`",
                    )
                })?;
        }
        if let Some(value) = table.get("keep") {
            config.keep = value
                .as_integer()
                .and_then(|keep| usize::try_from(keep).ok())
                .filter(|keep| (1..=MOST).contains(keep))
                .ok_or_else(|| {
                    wrong("`keep` is how many notifications there are at most, from 1 to 100")
                })?;
        }
        if let Some(value) = table.get("replace") {
            config.replace = value
                .as_bool()
                .ok_or_else(|| wrong("`replace` is `true` or `false`"))?;
        }
        Ok(config)
    }
}
