//! What every test of the server needs: a directory of its own, a server on
//! a channel the test fills by hand, and clients.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use byard_core::inspect::{
    Dictionary, ElementKey, FileSpan, FrameRecord, InspectChannel, RecordedElement,
    RecordedInstance, SourceFile, SourceOrigin, TextRef,
};
use byard_inspect::{InspectServer, Limits, ServerConfig};
use byard_inspect_protocol::client::LocalStream;
use byard_inspect_protocol::{
    Client, ClientHello, ClientMessage, Feature, Incoming, ServerMessage, Watch, discovery,
};

/// A directory that is removed when the test ends.
pub struct TempDir(PathBuf);

impl TempDir {
    /// A fresh directory, named after the first letters of `name`. Short: a
    /// socket's path has at most 104 bytes on macOS, whose temporary
    /// directory is long.
    pub fn new(name: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let short: String = name.chars().take(6).collect();
        let path = std::env::temp_dir().join(format!("bi-{short}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Where a server started by [`App::start`] listens.
    pub fn run(&self) -> PathBuf {
        self.0.join("run")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A server, the channel it reads, and how often the logic thread it
/// would wake was woken.
pub struct App {
    pub server: InspectServer,
    pub channel: Arc<InspectChannel>,
    pub logic_wakes: Arc<AtomicUsize>,
    pub dir: TempDir,
}

impl App {
    pub fn start(name: &str) -> Self {
        Self::with_limits(name, Limits::default())
    }

    pub fn with_limits(name: &str, limits: Limits) -> Self {
        let dir = TempDir::new(name);
        let logic_wakes = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&logic_wakes);
        let channel = Arc::new(InspectChannel::new(Arc::new(move || {
            counter.fetch_add(1, Ordering::Relaxed);
        })));
        let config = ServerConfig::new("tester", "/home/ana/stockroom", "src/main.byd")
            .in_dir(dir.run())
            .limits(limits);
        let server = InspectServer::start(config, Arc::clone(&channel)).unwrap();
        Self {
            server,
            channel,
            logic_wakes,
            dir,
        }
    }

    /// Connects a client that wants `features`.
    pub fn connect(&self, features: Vec<Feature>) -> Client<LocalStream> {
        let found = discovery::read(self.server.discovery_file()).unwrap();
        let client = Client::attach(&found, &hello(features)).unwrap();
        set_timeout(&client);
        client
    }

    /// Hands `record` over as the logic thread would, and says a frame was
    /// presented.
    pub fn draw(&self, record: FrameRecord) {
        let _spare = self.channel.publish(record);
        self.channel.note_presented();
    }
}

/// A read timeout, so a test that waits for a message that never comes
/// fails rather than hangs.
pub fn set_timeout(client: &Client<LocalStream>) {
    #[cfg(unix)]
    client
        .stream()
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    #[cfg(not(unix))]
    let _ = client;
}

pub fn hello(features: Vec<Feature>) -> ClientHello {
    ClientHello::new("byard-inspect-tests", "0.0.0", features)
}

/// The next message, which this version knows.
pub fn recv(client: &mut Client<LocalStream>) -> ServerMessage {
    match client.recv().unwrap() {
        Incoming::Message(m) => m,
        Incoming::Unknown(t) => panic!("the server sent a message this version does not know: {t}"),
    }
}

/// Watches the tree, with `id`.
pub fn watch_tree(client: &mut Client<LocalStream>, id: u64) {
    client
        .send(&ClientMessage::Watch {
            id,
            what: Watch::Tree,
            key: None,
        })
        .unwrap();
}

/// Waits until `done` holds, for up to ten seconds.
pub fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "waited too long for {what}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// One element of a test frame: its key, its parent's key (`0` at the
/// root) and its text. An element with text is a `Text`, one without a
/// `Column`.
#[derive(Clone)]
pub struct Node {
    pub key: u64,
    pub parent: u64,
    pub text: String,
}

pub fn node(key: u64, parent: u64, text: &str) -> Node {
    Node {
        key,
        parent,
        text: text.to_owned(),
    }
}

pub fn dictionary() -> Arc<Dictionary> {
    Arc::new(Dictionary {
        generation: 1,
        files: vec![SourceFile {
            path: "src/main.byd".into(),
            origin: SourceOrigin::Project,
        }],
        names: vec!["Column".into(), "Text".into(), "Main".into()],
        instances: vec![RecordedInstance {
            parent: 0,
            view: 2,
            call: FileSpan {
                file: 0,
                start: 0,
                end: 4,
            },
        }],
    })
}

/// A record of `nodes` (a parent before its children) on `dict`.
pub fn record(frame: u64, dict: &Arc<Dictionary>, nodes: &[Node]) -> FrameRecord {
    let mut r = FrameRecord {
        frame,
        dictionary: Some(Arc::clone(dict)),
        ..FrameRecord::default()
    };
    for (i, n) in nodes.iter().enumerate() {
        let parent = nodes
            .iter()
            .position(|p| p.key == n.parent)
            .map_or(byard_core::inspect::ROOT, |p| u32::try_from(p + 1).unwrap());
        let start = u32::try_from(r.text.len()).unwrap();
        r.text.push_str(&n.text);
        r.elements.push(RecordedElement {
            key: ElementKey(n.key),
            uid: u32::try_from(i + 1).unwrap(),
            parent,
            inst: 1,
            kind: u16::from(!n.text.is_empty()),
            span: FileSpan {
                file: 0,
                start: 10,
                end: 20,
            },
            rect: [0.0, 0.0, 100.0, 20.0],
            text: TextRef {
                start,
                len: u32::try_from(n.text.len()).unwrap(),
            },
            row: None,
        });
    }
    r
}
