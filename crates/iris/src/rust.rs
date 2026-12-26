//! The Rust half of the open project, as the views see it: its language
//! server, what `cargo` does, what there is to run and what is wrong in its
//! files.

use std::collections::HashSet;
use std::sync::Weak;
use std::time::Duration;

use crate::buffers::Buffers;
use crate::cargo::metadata::Targets;
use crate::cargo::{Cargo, CargoNow};
use crate::lsp::{ServerNow, Servers};
use crate::problems::{self, Problem};

/// How long passes between two times the views are told: a build and a server
/// say many things at once.
const PAUSE: Duration = Duration::from_millis(80);

/// The Rust half of a project.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct RustNow {
    /// How its language server is.
    pub server: ServerNow,
    /// What `cargo` does, or did last. While tests run, only those that failed
    /// are in it.
    pub cargo: CargoNow,
    /// What there is to run.
    pub targets: Targets,
    /// What is wrong in its files, as the server and `cargo` say.
    pub problems: Vec<Problem>,
}

impl RustNow {
    fn of(servers: &Servers, cargo: &Cargo) -> Self {
        let mut now = CargoNow::clone(&cargo.now());
        if now.is_going() {
            now.tests.retain(|t| t.state == "failed");
        }
        Self {
            server: servers.now(),
            targets: cargo.targets(),
            problems: both(servers.problems(), cargo.problems()),
            cargo: now,
        }
    }
}

/// What the server says with what `cargo` does and it does not: it has the
/// project checked by `cargo` too, so most is said twice.
fn both(mut said: Vec<Problem>, more: Vec<Problem>) -> Vec<Problem> {
    let mut new: Vec<Problem> = {
        let place = |p: &Problem| {
            (
                p.line,
                p.file.as_str().to_owned(),
                p.kind.as_str().to_owned(),
            )
        };
        let known: HashSet<_> = said.iter().map(place).collect();
        let more = more.into_iter();
        more.filter(|p| !known.contains(&place(p))).collect()
    };
    said.append(&mut new);
    problems::order(&mut said);
    said
}

/// The Rust half of the open project, now and each time it changes.
pub fn stream(buffers: Weak<Buffers>, cargo: Weak<Cargo>) -> impl byard::Stream<Item = RustNow> {
    byard::feed(move |tx| async move {
        let mut told: Option<RustNow> = None;
        let (mut server, mut command) = match (buffers.upgrade(), cargo.upgrade()) {
            (Some(b), Some(c)) => (b.servers().changes(), c.changes()),
            _ => return,
        };
        loop {
            server.borrow_and_update();
            command.borrow_and_update();
            let now = match (buffers.upgrade(), cargo.upgrade()) {
                (Some(b), Some(c)) => RustNow::of(b.servers(), &c),
                _ => return,
            };
            if told.as_ref() != Some(&now) {
                if tx.send(RustNow::clone(&now)).await.is_err() {
                    return;
                }
                told = Some(now);
            }
            tokio::time::sleep(PAUSE).await;
            let going = tokio::select! {
                changed = server.changed() => changed,
                changed = command.changed() => changed,
            };
            if going.is_err() {
                return;
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::both;
    use crate::problems::Problem;

    #[test]
    fn what_both_say_is_said_once() {
        let problem = |file: &str, line, kind: &str, severity: &str| Problem {
            severity: severity.to_owned(),
            kind: kind.to_owned(),
            message: String::new(),
            file: file.to_owned(),
            in_project: true,
            line,
            column: 1,
        };
        let server = vec![problem("a.rs", 3, "E0308", "error")];
        let cargo = vec![
            problem("a.rs", 1, "unused", "warning"),
            problem("a.rs", 3, "E0308", "error"),
            problem("b.rs", 3, "E0308", "error"),
        ];
        let all = both(server, cargo);
        let told: Vec<_> = all
            .iter()
            .map(|p| (&*p.file, p.line, &*p.severity))
            .collect();
        assert_eq!(
            told,
            [
                ("a.rs", 3, "error"),
                ("b.rs", 3, "error"),
                ("a.rs", 1, "warning")
            ]
        );
    }
}
