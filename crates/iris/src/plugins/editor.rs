//! What a plugin's panel is told of the file in front, and what it can do to
//! it: the controller a panel injects as `Editor`.

use std::path::Path;
use std::sync::Arc;

use byard_compiler::code::{Buffer, Document};
use tokio::sync::broadcast::error::RecvError;

use super::panel::PanelHost;
use super::run::{self, Place};
use crate::controller::Failure;
use crate::words::{self, Arg};

/// The file in front, as a panel is told of it.
#[derive(Debug, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct FileNow {
    /// Where it is in the project: `src/main.rs`. Empty when none is open.
    pub path: String,
    /// Its name.
    pub name: String,
    /// Its language.
    pub language: String,
    /// The line of the caret, from 1.
    pub line: i64,
    /// Its column, from 1.
    pub column: i64,
    /// How many lines it has.
    pub lines: i64,
    /// How many words.
    pub words: i64,
    /// What is selected.
    pub selection: String,
}

/// What tells one [`FileNow`] from the one before, without writing it.
#[derive(Debug, Default, PartialEq, Eq)]
struct Seen {
    key: String,
    version: u64,
    from: (usize, usize),
    to: (usize, usize),
}

/// What a panel does its work through. Cloned for every call, so what it holds
/// is shared.
#[byard::byard_controller]
#[derive(Clone)]
pub struct Editor {
    host: Arc<PanelHost>,
    folder: Arc<Path>,
    programs: Arc<[String]>,
}

impl Editor {
    /// The one of a panel of the plugin in `folder`, which may run `programs`.
    pub(super) fn new(host: Arc<PanelHost>, folder: &Path, programs: &[String]) -> Self {
        Self {
            host,
            folder: Arc::from(folder),
            programs: Arc::from(programs),
        }
    }

    fn doc(&self) -> Result<Arc<Document>, Failure> {
        let key = self.host.with_front(|front| front.file.as_str().to_owned());
        let doc = self.host.buffers().documents().get(&key);
        doc.ok_or_else(|| Failure::io(words::tr(self.host.language(), "There is no file open.")))
    }

    fn edit(&self, make: impl FnOnce(&mut Buffer)) -> Result<(), Failure> {
        self.doc()?.update(make);
        Ok(())
    }
}

#[byard::byard_controller]
impl Editor {
    /// The file in front: now, and again when it is another, its text changes
    /// or its caret moves.
    fn file(&self) -> impl byard::Stream<Item = FileNow> {
        let host = Arc::clone(&self.host);
        byard::feed(move |tx| async move {
            let mut front = host.watch_front();
            let mut edited = host.buffers().info();
            let mut seen = None;
            let mut words = (0, 0);
            loop {
                front.borrow_and_update();
                if let Some(now) = read(&host, &mut seen, &mut words) {
                    if tx.send(now).await.is_err() {
                        return;
                    }
                }
                tokio::select! {
                    moved = front.changed() => if moved.is_err() { return },
                    told = edited.recv() => if matches!(told, Err(RecvError::Closed)) { return },
                }
            }
        })
    }

    /// The whole text of the file in front.
    fn text(&self) -> Result<String, Failure> {
        Ok(self.doc()?.read(Buffer::to_text))
    }

    /// Writes `text` where the caret is, in place of what is selected.
    #[allow(clippy::needless_pass_by_value)]
    fn insert(&self, text: String) -> Result<(), Failure> {
        self.edit(|b| {
            let (from, to) = b.selection().range();
            b.edit(&[(from, to, &text)], None);
        })
    }

    /// Makes `text` the whole text of the file in front. One undo brings the
    /// one before back.
    #[allow(clippy::needless_pass_by_value)]
    fn rewrite(&self, text: String) -> Result<(), Failure> {
        self.edit(|b| {
            b.replace_all(&text);
        })
    }

    /// Opens the file at `path` in the project, with the caret at `line`.
    fn open(&self, path: String, line: i64) {
        self.host.ask(PanelAsk {
            file: path,
            line: line.max(1),
            says: String::new(),
        });
    }

    /// Says `text` at the foot of Iris's window.
    fn notify(&self, text: String) {
        self.host.say(text);
    }

    /// Runs `command`, a program and what it is given, each a word, which reads
    /// `input`. Gives what it writes. The program is one of the `programs` in
    /// the plugin's file, and the person said yes to it.
    #[allow(clippy::needless_pass_by_value)]
    fn run(&self, command: Vec<String>, input: String) -> Result<String, Failure> {
        let program = command.first().map_or("", |p| p.trim());
        let lang = self.host.language();
        if !self.programs.iter().any(|p| p == program) {
            return Err(Failure::io(words::say(
                lang,
                "\"{program}\" is not one of the programs this plugin may run: they are `programs` in its plugin.toml, and each waits for a yes in Plugins.",
                &[("program", Arg::from(program))],
            )));
        }
        let mut place = self.host.with_front(|front| Place {
            root: front.root.as_str().to_owned(),
            file: front.file.as_str().to_owned(),
            line: usize::try_from(front.line).unwrap_or(1),
            column: usize::try_from(front.column).unwrap_or(1),
            language: String::new(),
        });
        if !place.file.is_empty() {
            let language = self.host.language_of(&place.file);
            language.name.as_str().clone_into(&mut place.language);
        }
        run::run_in(lang, &command, &self.folder, &place, &input, super::LONGEST)
            .map_err(Failure::io)
    }
}

/// What a panel asks of Iris's window.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct PanelAsk {
    /// The file to open, or the empty text.
    pub file: String,
    /// The line to open it at.
    pub line: i64,
    /// What to say, or the empty text.
    pub says: String,
}

/// The file in front, unless it is as it was `seen`. Its `words` are counted
/// once for each text it has.
fn read(host: &PanelHost, seen: &mut Option<Seen>, words: &mut (u64, i64)) -> Option<FileNow> {
    let number = |n: usize| i64::try_from(n).unwrap_or(i64::MAX);
    let (key, root) = host.with_front(|front| {
        let (file, root) = (front.file.as_str(), front.root.as_str());
        (file.to_owned(), root.to_owned())
    });
    let Some(doc) = host.buffers().documents().get(&key) else {
        return (seen.replace(Seen::default()) != Some(Seen::default())).then(FileNow::default);
    };
    let path = Path::new(&key);
    let language = host.language_of(&key);
    doc.read(|b| {
        let (head, (from, to)) = (b.selection().head, b.selection().range());
        let now = Seen {
            version: b.version(),
            from: (from.line, from.col),
            to: (to.line, to.col),
            key: key.as_str().to_owned(),
        };
        if seen.as_ref() == Some(&now) {
            return None;
        }
        let text = b.text();
        if seen
            .as_ref()
            .is_none_or(|s| s.key != now.key || s.version != now.version)
        {
            let counted = text.lines().map(|l| l.split_whitespace().count()).sum();
            *words = (now.version, number(counted));
        }
        *seen = Some(now);
        let inside = path.strip_prefix(&root).unwrap_or(path);
        Some(FileNow {
            path: inside.to_string_lossy().replace('\\', "/"),
            name: super::name_of(path),
            language: language.name.as_str().to_owned(),
            line: number(head.line + 1),
            column: number(head.col + 1),
            lines: number(text.lines().len()),
            words: words.1,
            selection: text.slice(from, to),
        })
    })
}
