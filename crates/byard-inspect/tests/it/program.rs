//! A real program, run by the interpreter on a logic thread of its own as
//! `byard dev` runs it: drawn every few milliseconds, recorded while a tool
//! watches, given the input a test sends it, and reloaded when told to.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use byard_compiler::interp::eval::Interpreter;
use byard_compiler::interp::reload::apply_program;
use byard_core::frame::RenderFrame;
use byard_core::inspect::InspectChannel;
use byard_core::platform::InputEvent;
use byard_project::manifest::Manifest;

/// Writes a project of one file, `src/main.byd`, holding `main`.
pub fn project(dir: &Path, main: &str) {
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
pub struct Logic {
    stop: Arc<AtomicBool>,
    pub reload: Arc<AtomicBool>,
    /// Input for the next frame.
    pub input: Arc<Mutex<Vec<InputEvent>>>,
    /// What the last frame drew: each decorated box's rect and border
    /// width, and each text.
    pub drawn: Arc<Mutex<Drawn>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Logic {
    pub fn start(root: &Path, channel: &Arc<InspectChannel>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let reload = Arc::new(AtomicBool::new(false));
        let input = Arc::new(Mutex::new(Vec::new()));
        let drawn = Arc::new(Mutex::new(Drawn::default()));
        let (stop_flag, reload_flag) = (Arc::clone(&stop), Arc::clone(&reload));
        let (input_queue, drawn_out) = (Arc::clone(&input), Arc::clone(&drawn));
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
                let events: Vec<InputEvent> = std::mem::take(&mut *input_queue.lock().unwrap());
                interp.dispatch_events(&events);
                interp.tick();
                frame.clear();
                // What `Relay::acquire_recycled` stamps on every frame.
                frame.set_inspect_wanted(channel.is_active());
                interp.render(&tree, &mut frame, 400.0, 300.0);
                channel.note_presented();
                *drawn_out.lock().unwrap() = Drawn {
                    boxes: frame
                        .decorated()
                        .iter()
                        .map(|d| (d.base.rect, d.border_width))
                        .collect(),
                    texts: frame.texts().iter().map(|t| t.text.clone()).collect(),
                };
                std::thread::sleep(Duration::from_millis(4));
            }
        });
        Self {
            stop,
            reload,
            input,
            drawn,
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

/// What a frame drew, as far as the tests look at it.
#[derive(Clone, Debug, Default)]
pub struct Drawn {
    /// Each decorated box: its rect and its border width.
    pub boxes: Vec<([f32; 4], f32)>,
    /// Each text.
    pub texts: Vec<String>,
}
