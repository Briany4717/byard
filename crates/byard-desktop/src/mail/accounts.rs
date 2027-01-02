//! Whose mail it is: `byard/mail.toml` among the person's settings, which is
//! theirs and no project's.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Deserialize;

use crate::ServiceError;
use crate::paths::{expand, resolve};

/// The largest file of accounts that is read.
const LARGEST: u64 = 256 << 10;

/// An account, as the person writes it.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Account {
    /// What the person calls it.
    pub name: Arc<str>,
    /// Where its mail is sent.
    pub address: Arc<str>,
    /// Who it is to the server, when it is not the address.
    pub user: Option<String>,
    /// The IMAP server.
    pub server: String,
    #[serde(default = "secure")]
    pub port: u16,
    /// A program that writes the password. It is never in the file.
    pub password: Vec<String>,
    /// What the program writes is an `OAuth` token and no password.
    #[serde(default)]
    pub oauth: bool,
    /// Without it nobody on the way is kept from reading, so only for a server
    /// on this computer.
    #[serde(default = "yes")]
    pub tls: bool,
}

const fn secure() -> u16 {
    993
}

const fn yes() -> bool {
    true
}

impl Account {
    pub fn user(&self) -> &str {
        self.user.as_deref().unwrap_or(&self.address)
    }

    fn check(&self) -> Result<(), String> {
        let name = &self.name;
        if name.is_empty() || name.contains('/') {
            return Err(format!("`{name}` cannot be the name of an account"));
        }
        if self.password.is_empty() {
            return Err(format!(
                "`password` of `{name}` has no words: it is a program that writes it"
            ));
        }
        let here = ["localhost", "127.0.0.1", "::1"].contains(&self.server.as_str());
        if !self.tls && !here {
            return Err(format!(
                "`{name}` has `tls = false`, which is only for a server on this computer"
            ));
        }
        // They go in a line of the protocol.
        let lines = [self.user(), &self.server];
        if lines.iter().any(|word| word.contains(char::is_control)) {
            return Err(format!("`{name}` has a letter nobody can write in it"));
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    account: Vec<Account>,
}

/// Where the accounts are written.
pub(super) fn place() -> Result<PathBuf, ServiceError> {
    expand("$XDG_CONFIG_HOME/byard/mail.toml", Path::new(""))
}

/// The accounts written at `path`. `None` when nobody wrote any.
pub(super) fn read(path: &Path) -> Result<Option<Vec<Account>>, String> {
    if !resolve(path).is_ok_and(|real| real.exists) {
        return Ok(None);
    }
    let bytes = crate::xdg::read(path, LARGEST).ok_or("it cannot be read")?;
    let text = String::from_utf8(bytes).map_err(|_| "it is no text")?;
    let File { account: accounts } = toml::from_str(&text).map_err(|e| e.to_string())?;
    for (at, account) in accounts.iter().enumerate() {
        account.check()?;
        if accounts[..at].iter().any(|one| one.name == account.name) {
            return Err(format!("two accounts are called `{}`", account.name));
        }
    }
    Ok(Some(accounts))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::tests::Scratch;

    fn said(name: &str, text: &str) -> Result<Option<Vec<Account>>, String> {
        let scratch = Scratch::new(&format!("mail-{name}"));
        read(&scratch.file("mail.toml", text))
    }

    const ONE: &str = r#"
[[account]]
name = "Home"
address = "ana@example.com"
server = "imap.example.com"
password = ["pass", "mail/home"]
"#;

    #[test]
    fn an_account_needs_few_words() {
        let accounts = said("one", ONE).unwrap().unwrap();
        let [one] = accounts.as_slice() else {
            panic!("{accounts:?}");
        };
        assert_eq!((one.port, one.tls, one.oauth), (993, true, false));
        assert_eq!(one.user(), "ana@example.com");
        assert_eq!(read(Path::new("/nowhere/mail.toml")), Ok(None));
    }

    #[test]
    fn what_is_wrong_with_the_file_is_said() {
        let wrong = |name: &str, text: &str| said(name, text).unwrap_err();
        let twice = wrong("twice", &ONE.repeat(2));
        assert!(twice.contains("two accounts"), "{twice}");
        let bare = wrong("bare", &format!("{ONE}tls = false"));
        assert!(
            bare.contains("only for a server on this computer"),
            "{bare}"
        );
        let other = wrong("other", &format!("{ONE}pasword = 1"));
        assert!(other.contains("pasword"), "{other}");
        let none = ONE.replace("\"pass\", \"mail/home\"", "");
        let none = wrong("none", &none);
        assert!(none.contains("has no words"), "{none}");
    }
}
