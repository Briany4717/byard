//! The other end: `desk --call volume 0.05`.
//!
//! It runs before the program reads anything, in a process that is there for
//! this alone, so it is ordinary code that waits.

use std::io::{self, Read, Write};
use std::time::Instant;

use super::system;
use super::wire::{self, Answer, Request, WAIT};

/// The exit code when there is no such command.
const UNKNOWN: u8 = 1;
/// The exit code when no instance is running.
const NOBODY: u8 = 2;
/// The exit code when it took too long.
pub(super) const LATE: u8 = 3;

/// Calls a command of the instance of `app` that is running: `words` are its
/// name and its arguments, and without them it lists the commands there are.
/// Prints what is answered and returns the exit code: 0 when it was done, 1 when
/// there is no such command, 2 when no instance is running, 3 when it took too
/// long.
///
/// For a process that is there for this call alone, which ends after it.
#[must_use]
pub fn call(app: &str, words: &[String]) -> u8 {
    system::limit(app);
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = ask(app, words, &mut out, &mut err);
    // Whoever reads it may be gone, which does not change what happened.
    let _ = io::stdout().write_all(&out);
    let _ = io::stderr().write_all(&err);
    code
}

pub(super) fn ask(app: &str, words: &[String], out: &mut impl Write, err: &mut impl Write) -> u8 {
    let request = match words.split_first() {
        None => Request::List,
        Some((name, args)) => Request::Call {
            name: name.into(),
            args: args.into(),
        },
    };
    let (code, said) = match talk(app, &request) {
        Ok(Answer::Names(names)) => {
            for name in names {
                let _ = writeln!(out, "{name}");
            }
            return 0;
        }
        Ok(Answer::Done(text)) => {
            if let Some(text) = text {
                let _ = writeln!(out, "{text}");
            }
            return 0;
        }
        Ok(Answer::Unknown(names)) => (UNKNOWN, unknown(app, words, &names)),
        Ok(Answer::Late) => (LATE, late(app)),
        Err(e) => match e.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => (
                NOBODY,
                format!("no instance of `{app}` that takes commands is running"),
            ),
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => (LATE, late(app)),
            _ => (NOBODY, format!("`{app}` could not be asked: {e}")),
        },
    };
    let _ = writeln!(err, "error: {said}");
    code
}

pub(super) fn late(app: &str) -> String {
    format!("`{app}` did not answer in {} s", WAIT.as_secs())
}

fn unknown(app: &str, words: &[String], names: &[String]) -> String {
    let name = words.first().map_or("", String::as_str);
    let listed = || names.iter().map(String::as_str);
    let hint = match byard_compiler::util::closest_match(name, listed()) {
        Some(near) => format!("did you mean `{near}`?"),
        None if names.is_empty() => String::from("it listens to none now"),
        None => format!("it has `{}`", listed().collect::<Vec<_>>().join("`, `")),
    };
    format!("`{app}` has no command `{name}`: {hint}")
}

fn talk(app: &str, request: &Request) -> io::Result<Answer> {
    let until = Instant::now() + WAIT;
    let request = wire::line(request)?;
    if request.len() > wire::LINE {
        return Err(io::Error::other("the arguments are longer than 1 MiB"));
    }
    let mut program = system::Line::open(app)?;
    program.write_all(&request)?;
    let mut answer = Vec::new();
    let mut chunk = [0; 4096];
    while answer.last() != Some(&b'\n') {
        program.wait_until(until)?;
        match program.read(&mut chunk)? {
            // It ended, or it is ending, with the call in its hands.
            0 => return Err(io::ErrorKind::ConnectionRefused.into()),
            read => answer.extend_from_slice(chunk.get(..read).unwrap_or_default()),
        }
    }
    Ok(serde_json::from_slice(&answer)?)
}
