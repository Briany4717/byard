//! Where a bus listens.

use std::env::var;
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;

/// The address of the session's bus: `DBUS_SESSION_BUS_ADDRESS`, or the socket
/// systemd gives every user when nothing says another.
///
/// The specification also has a window property and a file, both written by
/// `dbus-launch` for a session that has X11 and no systemd. A program there
/// needs the variable, which `dbus-launch` prints.
pub(crate) fn session() -> Result<String, String> {
    match var("DBUS_SESSION_BUS_ADDRESS") {
        Ok(address) if !address.is_empty() && address != "autolaunch:" => Ok(address),
        _ => var("XDG_RUNTIME_DIR")
            .map(|dir| format!("unix:path={}/bus", escape(&dir)))
            .map_err(|_| "DBUS_SESSION_BUS_ADDRESS and XDG_RUNTIME_DIR are not set".into()),
    }
}

/// The file the session's bus listens on, for a program that waits for the bus
/// to come back: it is made again when it does. `None` when there is no such
/// file, as for a bus in Linux's abstract namespace.
#[must_use]
pub fn session_socket() -> Option<PathBuf> {
    session().ok().as_deref().and_then(socket_file)
}

/// The file the computer's bus listens on, as [`session_socket`].
#[must_use]
pub fn system_socket() -> Option<PathBuf> {
    socket_file(&system())
}

/// The file a bus at `address` listens on, the first when there are several.
#[must_use]
pub fn socket_file(address: &str) -> Option<PathBuf> {
    address
        .split(';')
        .filter_map(|one| socket(one).ok())
        .find(|path| path.is_absolute())
}

/// The address of the computer's bus.
pub(crate) fn system() -> String {
    var("DBUS_SYSTEM_BUS_ADDRESS")
        .unwrap_or_else(|_| "unix:path=/var/run/dbus/system_bus_socket".into())
}

/// Whether an address may have `byte` as it is.
fn is_plain(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"-_/.\\*".contains(&byte)
}

/// Each byte as two hexadecimal digits.
pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 15])
        .filter_map(|digit| char::from_digit(digit.into(), 16))
        .collect()
}

fn escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if is_plain(byte) {
            out.push(byte.into());
        } else {
            out.push('%');
            out.push_str(&hex(&[byte]));
        }
    }
    out
}

/// The bytes an escaped value stands for, or `None` when it is not one.
fn unescape(value: &str) -> Option<Vec<u8>> {
    let mut bytes = value.bytes();
    let mut out = Vec::with_capacity(value.len());
    while let Some(byte) = bytes.next() {
        out.push(match byte {
            b'%' => {
                let mut digit = || char::from(bytes.next()?).to_digit(16);
                u8::try_from(digit()? * 16 + digit()?).ok()?
            }
            byte if is_plain(byte) => byte,
            _ => return None,
        });
    }
    Some(out)
}

/// The socket one address of a list names, or why it cannot be used. One in
/// Linux's abstract namespace starts with a zero byte, as the kernel and
/// tokio write it.
pub(crate) fn socket(address: &str) -> Result<PathBuf, String> {
    let pairs = address
        .strip_prefix("unix:")
        .ok_or_else(|| format!("`{address}` is not a Unix socket"))?;
    for pair in pairs.split(',') {
        let mut path = match pair.split_once('=') {
            Some(("path", _)) => Vec::new(),
            Some(("abstract", _)) if cfg!(target_os = "linux") => vec![0],
            // What tells one server from another, and keys of later versions.
            _ => continue,
        };
        let value = pair.split_once('=').map_or("", |(_, value)| value);
        let value = unescape(value)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| format!("`{address}` is not written as an address is"))?;
        path.extend(value);
        return Ok(OsString::from_vec(path).into());
    }
    Err(format!("`{address}` does not say which socket"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn an_address_names_a_socket() {
        assert_eq!(
            socket("unix:path=/run/user/1000/bus").unwrap(),
            Path::new("/run/user/1000/bus")
        );
        assert_eq!(
            socket("unix:guid=00ff,path=/tmp/a%20b%c3%a9").unwrap(),
            Path::new("/tmp/a b\u{e9}")
        );
        for bad in [
            "",
            "tcp:host=localhost,port=1",
            "unix:",
            "unix:path=",
            "unix:runtime=yes",
            "unix:path=/a b",
            "unix:path=/a%2",
            "unix:path=/a%zz",
        ] {
            assert!(socket(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_file_of_a_bus_is_the_first_there_is() {
        let several = "tcp:host=localhost;unix:abstract=/tmp/x;unix:path=/run/a%20bus;unix:path=/b";
        assert_eq!(
            socket_file(several).as_deref(),
            Some(Path::new("/run/a bus"))
        );
        assert_eq!(socket_file("unix:abstract=/tmp/x"), None);
        assert_eq!(socket_file(""), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_abstract_socket_starts_with_a_zero() {
        assert_eq!(
            socket("unix:abstract=/tmp/dbus-x").unwrap(),
            Path::new("\0/tmp/dbus-x")
        );
    }

    #[test]
    fn what_is_escaped_reads_back() {
        let path = "/tmp/a b,c;d%é";
        let address = format!("unix:path={}", escape(path));
        assert_eq!(socket(&address).unwrap(), Path::new(path));
    }
}
