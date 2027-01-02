//! `Processes`: programs, and what they write (RFC-0083 §5).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use byard_core::bridge::{Stream, feed};
use byard_macro::{FromHostValue, IntoHostValue, byard_controller};
use byard_project::desktop::DesktopConfig;
use tokio::sync::watch;

use crate::ServiceError;
use crate::lines::Lines;

pub(crate) mod allow;
mod output;
pub(crate) mod program;
#[cfg(all(feature = "apps", target_os = "linux"))]
pub(crate) fn detached(
    words: &[String],
    cwd: Option<PathBuf>,
    env: BTreeMap<String, String>,
) -> Result<(), ServiceError> {
    let Some((name, args)) = words.split_first() else {
        return Err(ServiceError::refused("missing Exec"));
    };
    program::launch(Start {
        file: std::path::Path::new(name),
        name,
        args,
        cwd,
        env,
        stdin: None,
    })
    .map_err(|e| not_started(name, &e))
}

use allow::Programs;
use output::{Kept, Tail};
use program::{Program, Start, Supervisor};

/// How a program is run.
#[derive(Debug, Default, FromHostValue)]
pub struct Run {
    /// The directory it runs in: without it, the shell's own.
    pub cwd: Option<String>,
    /// Variables to add to the environment it gets from the shell.
    pub env: Option<BTreeMap<String, String>>,
    /// What it reads on its standard input, which is empty without it.
    pub stdin: Option<String>,
}

/// What a program that ended wrote.
#[derive(Debug, PartialEq, Eq, IntoHostValue)]
pub struct Output {
    /// Its exit code, or 128 and the signal that ended it.
    pub code: i64,
    /// What it wrote on its standard output.
    pub stdout: String,
    /// What it wrote on its standard error.
    pub stderr: String,
    /// Whether it wrote more than is given here.
    pub truncated: bool,
}

/// Programs, inside what `[desktop.processes]` allows.
///
/// A command is a list of words and never a text that a shell splits, so
/// nothing that comes from a file name or a message can become a command.
#[byard_controller]
#[derive(Clone)]
pub struct Processes {
    shared: Arc<Shared>,
}

struct Shared {
    programs: Programs,
    project: PathBuf,
    supervisor: Supervisor,
}

#[byard_controller(needs("processes"))]
impl Processes {
    /// Runs a program to its end and gives what it wrote.
    pub(crate) async fn run(
        &self,
        command: Vec<String>,
        options: Option<Run>,
    ) -> Result<Output, ServiceError> {
        let (out, err, attended) = self.start(command, options)?.apart();
        let (mut stdout, mut stderr) = (Kept::default(), Kept::default());
        let reading = async {
            tokio::join!(stdout.read(out), stderr.read(err));
        };
        let code = attended.attend(reading).await.map_err(|e| lost(&e))?;
        Ok(output::whole(code, stdout, stderr))
    }

    /// Every line a program writes, as it writes them.
    fn lines(
        &self,
        command: Vec<String>,
        options: Option<Run>,
    ) -> impl Stream<Item = Result<String, ServiceError>> {
        let this = Self {
            shared: Arc::clone(&self.shared),
        };
        feed(move |tx| async move {
            let (out, err, attended) = match this.start(command, options) {
                Ok(program) => program.apart(),
                Err(e) => {
                    let _ = tx.send(Err(e)).await;
                    return;
                }
            };
            let mut tail = Tail::default();
            let reading = async {
                tokio::join!(tail.read(err), async {
                    let mut lines = Lines::new(out);
                    while let Some(line) = lines.next().await {
                        // A view that is behind holds the program at its pipe.
                        let _ = tx.send(Ok(line)).await;
                    }
                });
            };
            let code = attended.attend(reading).await;
            if let Err(e) = ended(code, tail) {
                let _ = tx.send(Err(e)).await;
            }
        })
    }

    /// The newest line of a program that writes its state over and over.
    #[byard(latest)]
    fn last_line(
        &self,
        command: Vec<String>,
        options: Option<Run>,
    ) -> impl Stream<Item = Result<String, ServiceError>> {
        let this = Self {
            shared: Arc::clone(&self.shared),
        };
        feed(move |tx| async move {
            let (out, err, attended) = match this.start(command, options) {
                Ok(program) => program.apart(),
                Err(e) => {
                    let _ = tx.send(Err(e)).await;
                    return;
                }
            };
            // Read by a task of its own, so the program is never held back by a
            // view that is behind.
            let (say, mut newest) = watch::channel(None::<Arc<str>>);
            let mut reading = Task(tokio::spawn(async move {
                let mut tail = Tail::default();
                let reading = async {
                    tokio::join!(tail.read(err), async {
                        let mut lines = Lines::new(out);
                        while let Some(line) = lines.next().await {
                            say.send_replace(Some(line.into()));
                        }
                    });
                };
                let code = attended.attend(reading).await;
                drop(say);
                ended(code, tail)
            }));
            // It is told of the last line before it is told of the end.
            while newest.changed().await.is_ok() {
                let line = newest
                    .borrow_and_update()
                    .as_ref()
                    .map(|line| String::from(&**line));
                if let Some(line) = line
                    && tx.send(Ok(line)).await.is_err()
                {
                    return;
                }
            }
            if let Ok(Err(e)) = (&mut reading.0).await {
                let _ = tx.send(Err(e)).await;
            }
        })
    }

    /// Starts a program that lives on without the shell.
    fn launch(&self, command: Vec<String>, options: Option<Run>) -> Result<(), ServiceError> {
        self.prepared(command, options, |start| {
            if is_the_main_process_of_a_unit() {
                return Err(ServiceError::unsupported(
                    "this shell runs as a systemd service, which takes with it every program it \
                     started when it is stopped. Starting one in a scope of its own needs the \
                     session bus, which this version does not speak yet",
                ));
            }
            let name = start.name;
            program::launch(start).map_err(|e| not_started(name, &e))
        })
    }
}

/// Ends its task when it is dropped.
struct Task<T>(tokio::task::JoinHandle<T>);

impl<T> Drop for Task<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Processes {
    /// The service with what `config` allows. Paths with no place of their own
    /// start from `project`.
    #[must_use]
    pub fn new(config: &DesktopConfig, project: &std::path::Path) -> Self {
        Self {
            shared: Arc::new(Shared {
                programs: Programs::new(&config.programs, project),
                project: project.into(),
                supervisor: Supervisor::default(),
            }),
        }
    }

    fn start(&self, command: Vec<String>, options: Option<Run>) -> Result<Program, ServiceError> {
        self.prepared(command, options, |start| {
            let name = start.name;
            let started = self.shared.supervisor.start(start);
            started.map_err(|e| not_started(name, &e))
        })
    }

    /// Has `start` start the program that `command` names, once it is allowed.
    fn prepared<T>(
        &self,
        command: Vec<String>,
        options: Option<Run>,
        start: impl FnOnce(Start<'_>) -> Result<T, ServiceError>,
    ) -> Result<T, ServiceError> {
        let mut words = command.into_iter();
        let Some(name) = words.next() else {
            return Err(ServiceError::refused("the command has no words"));
        };
        let file = self.shared.programs.check(&name)?;
        let options = options.unwrap_or_default();
        let cwd = options
            .cwd
            .map(|cwd| crate::paths::expand(&cwd, &self.shared.project))
            .transpose()?;
        start(Start {
            file: &file,
            name: &name,
            args: words.as_slice(),
            cwd,
            env: options.env.unwrap_or_default(),
            stdin: options.stdin,
        })
    }
}

fn not_started(name: &str, error: &std::io::Error) -> ServiceError {
    ServiceError::refused(format!("`{name}` was not started: {error}"))
}

fn lost(error: &std::io::Error) -> ServiceError {
    ServiceError::refused(format!("the program could not be followed: {error}"))
}

/// How a stream of lines ends: with an error, when the program ended badly.
fn ended(code: std::io::Result<i64>, stderr: Tail) -> Result<(), ServiceError> {
    match code {
        Ok(0) => Ok(()),
        Ok(code) => Err(ServiceError::Exited {
            code,
            stderr: stderr.text(),
        }),
        Err(e) => Err(lost(&e)),
    }
}

/// Whether systemd started this very process. A shell that a compositor started
/// is in the compositor's unit, which ends when the session does.
fn is_the_main_process_of_a_unit() -> bool {
    std::env::var("SYSTEMD_EXEC_PID").is_ok_and(|pid| pid == std::process::id().to_string())
}

#[cfg(all(test, unix))]
mod tests;

#[cfg(all(test, windows))]
#[tokio::test(flavor = "multi_thread")]
async fn a_program_is_run_and_only_when_it_is_allowed() {
    use crate::testing::{call, field, kind, text};
    use byard_core::bridge::HostValue;

    let config = DesktopConfig {
        programs: vec!["cmd".into()],
        ..DesktopConfig::default()
    };
    let processes = Processes::new(&config, std::path::Path::new("C:\\"));
    let command = |words: &[&str]| vec![HostValue::List(words.iter().map(|w| text(w)).collect())];
    let output = call(
        &processes,
        "run",
        command(&["cmd", "/C", "echo hi& exit 3"]),
    )
    .await;
    let output = output.unwrap();
    assert_eq!(*field(&output, "code"), HostValue::Int(3));
    assert_eq!(*field(&output, "stdout"), text("hi\r\n"));
    let denied = call(&processes, "run", command(&["whoami"])).await;
    assert_eq!(kind(&denied.unwrap_err()), "denied");
}
