//! A real program, run by the interpreter on a logic thread of its own as
//! `byard dev` runs it, with the server attached: the first tree a client
//! is sent names where each element is written, and a reload that changes
//! one text is sent as that one change, to the element it was.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use byard_compiler::interp::eval::Interpreter;
use byard_compiler::interp::reload::apply_program;
use byard_core::frame::RenderFrame;
use byard_core::inspect::InspectChannel;
use byard_inspect::{InspectServer, ServerConfig};
use byard_inspect_protocol::{Feature, Mirror, Op, ServerMessage, discovery};
use byard_project::manifest::Manifest;

use crate::common::{TempDir, hello, recv, set_timeout, watch_tree};

const MAIN: &str = "View Main() {
    Column #[p: 10] {
        Text(\"Stock\")
        Text(\"58 of 60\")
    }
}
";

/// Writes a project of one file, `src/main.byd`, holding `main`.
fn project(dir: &Path, main: &str) {
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("byard.toml"),
        "[project]\nname = \"demo\"\nentry = \"src/main.byd\"\n",
    )
    .unwrap();
    std::fs::write(dir.join("src/main.byd"), main).unwrap();
}

/// The logic thread of a headless app: it draws a frame every few
/// milliseconds, recorded while the channel asks, and reloads the project
/// when told to.
struct Logic {
    stop: Arc<AtomicBool>,
    reload: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Logic {
    fn start(root: &Path, channel: &Arc<InspectChannel>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let reload = Arc::new(AtomicBool::new(false));
        let (stop_flag, reload_flag) = (Arc::clone(&stop), Arc::clone(&reload));
        let (root, channel) = (root.to_path_buf(), Arc::clone(channel));
        let thread = std::thread::spawn(move || {
            let manifest = Manifest::discover(Some(&root)).unwrap();
            let (program, _) = byard_project::deps::resolve_project(&manifest).unwrap();
            let source_dir = manifest.source_dir();
            let mut interp = Interpreter::new();
            interp.enable_inspect(Arc::clone(&channel));
            interp.set_inspect_sources(&program.source_map, &source_dir);
            interp.load_views(&program.views);
            let known: Vec<&str> = program.views.iter().map(|v| v.name.as_str()).collect();
            let root_view = byard_compiler::parser::ast::root_view(&program.views).unwrap();
            let mut tree = interp.lower_view(root_view, &known);
            let mut views = program.views;
            let mut frame = RenderFrame::new();
            while !stop_flag.load(Ordering::Relaxed) {
                if reload_flag.swap(false, Ordering::Relaxed) {
                    let (next, _) = byard_project::deps::resolve_project(&manifest).unwrap();
                    interp.set_inspect_sources(&next.source_map, &source_dir);
                    if let Some(lowered) = apply_program(&mut interp, &views, &next.views) {
                        tree = lowered;
                    }
                    views = next.views;
                }
                interp.tick();
                frame.clear();
                // What `Relay::acquire_recycled` stamps on every frame.
                frame.set_inspect_wanted(channel.is_active());
                interp.render(&tree, &mut frame, 400.0, 300.0);
                channel.note_presented();
                std::thread::sleep(Duration::from_millis(4));
            }
        });
        Self {
            stop,
            reload,
            thread: Some(thread),
        }
    }
}

impl Drop for Logic {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}

#[test]
fn a_running_program_sends_its_tree_and_each_change() {
    let dir = TempDir::new("real-app");
    let root = dir.path().join("demo");
    project(&root, MAIN);
    let wakes = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&wakes);
    let channel = Arc::new(InspectChannel::new(Arc::new(move || {
        counter.fetch_add(1, Ordering::Relaxed);
    })));
    let server = InspectServer::start(
        ServerConfig::new("demo", &root, "src/main.byd").in_dir(dir.run()),
        Arc::clone(&channel),
    )
    .unwrap();
    let logic = Logic::start(&root, &channel);

    let found = discovery::list(&dir.run());
    assert_eq!(found.len(), 1);
    let mut client =
        byard_inspect_protocol::Client::attach(&found[0].discovery, &hello(vec![Feature::Tree]))
            .unwrap();
    set_timeout(&client);
    watch_tree(&mut client, 1);
    let ServerMessage::Files { files } = recv(&mut client) else {
        panic!("files");
    };
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, "src/main.byd");
    let ServerMessage::Tree(tree) = recv(&mut client) else {
        panic!("tree");
    };
    let mut mirror = Mirror::new();
    mirror.set_tree(tree).unwrap();

    // Every element names where it is written, and it is written as what it
    // is.
    let source = std::fs::read_to_string(root.join("src/main.byd")).unwrap();
    assert_eq!(mirror.len(), 3);
    for element in mirror.walk() {
        let span = element.span.expect("every element is written somewhere");
        let written = &source[span.start as usize..span.end as usize];
        let kind = mirror.name(element.kind).unwrap();
        assert!(written.starts_with(kind), "a {kind} written as {written:?}");
    }
    let count = mirror.walk().find(|e| e.text == "58 of 60").unwrap().handle;

    // A save that changes one text is one `text` operation, on the element
    // it was.
    std::fs::write(
        root.join("src/main.byd"),
        MAIN.replace("58 of 60", "57 of 60"),
    )
    .unwrap();
    logic.reload.store(true, Ordering::Relaxed);
    loop {
        let ServerMessage::Ops(ops) = recv(&mut client) else {
            panic!("ops");
        };
        let changed = ops
            .ops
            .iter()
            .any(|op| matches!(op, Op::Text(h, t) if *h == count && t == "57 of 60"));
        mirror.apply(ops).unwrap();
        if changed {
            break;
        }
    }
    assert_eq!(
        mirror
            .walk()
            .filter(|e| !e.text.is_empty())
            .map(|e| e.text.as_ref())
            .collect::<Vec<_>>(),
        ["Stock", "57 of 60"]
    );
    drop(client);
    drop(logic);
    drop(server);
    assert!(!channel.is_active());
}
