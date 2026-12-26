//! `byard-host`: trusted multi-applet host container (RFC-0076 Phase 3).
//!
//! Independent Byard applications run in separate processes and share only
//! immutable caches and system broadcast events. For trusted desktop suites
//! (bars, launchers, system monitors, companion widgets of the same user),
//! [`HostSession`] lets multiple [`AppletSpec`]s run inside a single host
//! process sharing one `wgpu::Device` (`Gpu`) and event loop.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use byard_core::ByardError;

use byard_compiler::parser::ast::{AttrKind, Expr, Member, StrPart};
use byard_project::manifest::Manifest;

use crate::App;
use crate::app::{Program, announced, load_program};

/// Specification for a trusted applet hosted inside a [`HostSession`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppletSpec {
    id: String,
    title: String,
    entry: PathBuf,
    size: (u32, u32),
}

impl AppletSpec {
    /// Creates a new applet specification with a unique identifier and `.byd`
    /// entry path.
    #[must_use]
    pub fn new(id: impl Into<String>, entry: impl Into<PathBuf>) -> Self {
        let id = id.into();
        let title = id.clone();
        Self {
            id,
            title,
            entry: entry.into(),
            size: (800, 600),
        }
    }

    /// Sets the window/surface title for this applet.
    #[must_use]
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = title.into();
        self
    }

    /// Sets the initial logical window/surface size `(width, height)`.
    #[must_use]
    pub fn size(mut self, width: u32, height: u32) -> Self {
        self.size = (width, height);
        self
    }

    /// Returns the applet's unique identifier.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Returns the applet's title.
    #[must_use]
    pub fn title_str(&self) -> &str {
        &self.title
    }

    /// Returns the applet's `.byd` entry path.
    #[must_use]
    pub fn entry(&self) -> &PathBuf {
        &self.entry
    }

    /// Returns the initial logical `(width, height)`.
    #[must_use]
    pub fn initial_size(&self) -> (u32, u32) {
        self.size
    }
}

/// Container for launching trusted applets in a single shared-`Gpu` process
/// (RFC-0076 Phase 3).
#[derive(Debug, Clone, Default)]
pub struct HostSession {
    host_id: String,
    applets: Vec<AppletSpec>,
    seen_ids: HashSet<String>,
}

impl HostSession {
    /// Creates a new host session identified by `host_id`.
    #[must_use]
    pub fn new(host_id: impl Into<String>) -> Self {
        Self {
            host_id: host_id.into(),
            applets: Vec::new(),
            seen_ids: HashSet::new(),
        }
    }

    /// Returns the host session identifier.
    #[must_use]
    pub fn host_id(&self) -> &str {
        &self.host_id
    }

    /// Registers an applet in this host session.
    ///
    /// # Errors
    ///
    /// Returns [`ByardError::Platform`] if `spec.id()` is empty or already
    /// registered in this session.
    pub fn add_applet(&mut self, spec: AppletSpec) -> Result<(), ByardError> {
        if spec.id.trim().is_empty() {
            return Err(ByardError::Platform(
                "applet id must not be empty".to_string(),
            ));
        }
        if !self.seen_ids.insert(spec.id.clone()) {
            return Err(ByardError::Platform(format!(
                "duplicate applet id '{}' in host session '{}'",
                spec.id, self.host_id
            )));
        }
        self.applets.push(spec);
        Ok(())
    }

    /// Returns the registered applets in insertion order.
    #[must_use]
    pub fn applets(&self) -> &[AppletSpec] {
        &self.applets
    }

    /// Runs all registered applets in one event loop with a shared GPU.
    ///
    /// Each entry must be a `.byd` file in the same project. Its first view
    /// (or `Main` when present) must take no parameters and draw ordinary
    /// content. Each is mounted in its own window with independent view state.
    ///
    /// # Errors
    ///
    /// Returns an error for an empty session, entries outside the project,
    /// unsuitable views, compilation failures, or a platform failure.
    pub fn run(self) -> Result<(), ByardError> {
        byard_core::telemetry::limit_heap_arenas();
        let (program, root) = self.prepare()?;
        App::new(&program.assets)
            .app_id(&self.host_id)
            .title(&self.host_id)
            .run_program(program, Some(root))
    }

    fn prepare(&self) -> Result<(Program, String), ByardError> {
        let Some(first) = self.applets.first() else {
            return Err(ByardError::Platform(
                "HostSession requires at least one registered AppletSpec".to_string(),
            ));
        };
        let project = project_for(&first.entry)?;
        let manifest = Manifest::discover(Some(&project))?;
        let source_dir = manifest.entry.parent().unwrap_or(&manifest.project_root);
        let mut program = load_program(&project).map_err(announced)?;
        let mut by_file = HashMap::new();
        for view in &program.views {
            if let Some((file, _)) = program.source_map.locate(view.span) {
                let path = source_dir.join(&file.file);
                if view.name.as_str() == "Main" {
                    by_file.insert(path, view);
                } else {
                    by_file.entry(path).or_insert(view);
                }
            }
        }
        let mut selected = Vec::with_capacity(self.applets.len());
        for spec in &self.applets {
            if project_for(&spec.entry)? != project {
                return Err(ByardError::Platform(format!(
                    "applet '{}' belongs to a different project",
                    spec.id
                )));
            }
            let entry = spec
                .entry
                .canonicalize()
                .map_err(|e| ByardError::Platform(format!("applet '{}': {e}", spec.id)))?;
            let view = by_file.get(&entry).ok_or_else(|| {
                ByardError::Platform(format!(
                    "applet '{}' has no view in {}",
                    spec.id,
                    entry.display()
                ))
            })?;
            if !view.params.is_empty()
                || byard_compiler::surfaces::surface_shape_of(&program.views, view).is_multi()
            {
                return Err(ByardError::Platform(format!(
                    "applet '{}' must have a parameterless content view",
                    spec.id
                )));
            }
            if spec.size.0 == 0 || spec.size.1 == 0 {
                return Err(ByardError::Platform(format!(
                    "applet '{}' must have a nonzero window size",
                    spec.id
                )));
            }
            selected.push((spec, view.name.as_str()));
        }

        let (generated, root) = self.windows(&program, &selected)?;
        program.views.push(generated);
        Ok((program, root))
    }

    fn windows(
        &self,
        program: &Program,
        selected: &[(&AppletSpec, &str)],
    ) -> Result<(byard_compiler::parser::ast::ViewDecl, String), ByardError> {
        let mut root = "HostSessionRoot".to_string();
        while program.views.iter().any(|v| v.name.as_str() == root) {
            root.push('X');
        }
        let mut source = format!("View {root}() {{\n");
        for (index, (spec, view)) in selected.iter().enumerate() {
            let _ = writeln!(
                source,
                "var open{index} = true\nwhen open{index} {{ Window #[title: \"\", width: {}, height: {}, close => open{index} = false] as applet{index} {{ {view}() }} }}",
                spec.size.0, spec.size.1
            );
        }
        source.push('}');
        let mut parsed = byard_compiler::parser::parse(&source);
        if !parsed.errors.is_empty() || parsed.views.len() != 1 {
            return Err(ByardError::Platform(
                "could not construct host windows".to_string(),
            ));
        }
        let mut generated = parsed.views.remove(0);
        let windows = generated.body.iter_mut().filter_map(|member| match member {
            Member::When { then, .. } => then.first_mut(),
            _ => None,
        });
        for (member, spec) in windows.zip(&self.applets) {
            if let Member::Element(window) = member {
                for attr in &mut window.attrs {
                    if attr.name.as_str() == "title"
                        && let AttrKind::Prop {
                            value: Expr::StrLit(parts, _),
                        } = &mut attr.kind
                    {
                        *parts = vec![StrPart::Text(spec.title.clone())];
                    }
                }
            }
        }
        // Preserve the project's shared declarations on the generated view.
        if let Some(template) = program.views.first() {
            generated.helpers = template.helpers.clone();
            generated.records = template.records.clone();
            generated.consts = template.consts.clone();
            generated.enums = template.enums.clone();
            generated.editions = template.editions.clone();
        }
        Ok((generated, root))
    }

    /// Builds the primary [`App`] configured with this host session's identity
    /// and primary applet entry, ready to run on a single shared `Gpu`.
    ///
    /// # Errors
    ///
    /// Returns [`ByardError::Platform`] if no applets have been registered.
    pub fn into_primary_app(self) -> Result<App, ByardError> {
        let Some(primary) = self.applets.first() else {
            return Err(ByardError::Platform(
                "HostSession requires at least one registered AppletSpec".to_string(),
            ));
        };
        if self.applets.len() != 1 {
            return Err(ByardError::Platform(
                "use HostSession::run to launch multiple applets".to_string(),
            ));
        }
        let app = App::new(&primary.entry)
            .app_id(&self.host_id)
            .title(&primary.title)
            .size(primary.size.0, primary.size.1);
        Ok(app)
    }
}

/// Finds the project containing an applet entry.
fn project_for(entry: &Path) -> Result<PathBuf, ByardError> {
    let entry = entry
        .canonicalize()
        .map_err(|e| ByardError::Platform(format!("{}: {e}", entry.display())))?;
    if !entry.is_file() || entry.extension().is_none_or(|ext| ext != "byd") {
        return Err(ByardError::Platform(format!(
            "{} is not a .byd entry",
            entry.display()
        )));
    }
    let manifest = entry
        .ancestors()
        .skip(1)
        .map(|dir| dir.join("byard.toml"))
        .find(|path| path.is_file())
        .ok_or_else(|| {
            ByardError::Platform(format!("no byard.toml found for {}", entry.display()))
        })?;
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_session_rejects_empty_and_duplicate_applet_ids() {
        let mut session = HostSession::new("dev.byard.desktop-host");
        assert!(session.clone().into_primary_app().is_err());

        assert!(session.add_applet(AppletSpec::new("", "a.byd")).is_err());

        let bar = AppletSpec::new("status-bar", "bar.byd")
            .title("Status Bar")
            .size(1440, 32);
        session.add_applet(bar).expect("add status-bar");
        assert!(
            session
                .add_applet(AppletSpec::new("status-bar", "other.byd"))
                .is_err()
        );

        assert_eq!(
            session.clone().into_primary_app().unwrap().size,
            Some((1440, 32))
        );
        let launcher = AppletSpec::new("launcher", "launcher.byd")
            .title("Launcher")
            .size(600, 420);
        session.add_applet(launcher).expect("add launcher");
        assert_eq!(session.applets().len(), 2);

        assert!(session.into_primary_app().is_err());
    }

    #[test]
    fn mounts_applet_windows() {
        use byard_compiler::interp::eval::Interpreter;
        use byard_core::frame::RenderFrame;
        let count = std::env::var("BYARD_TEST_APPLETS")
            .ok()
            .and_then(|n| n.parse::<usize>().ok())
            .unwrap_or(2);
        let dir = std::env::temp_dir().join(format!("byard-suite-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::create_dir(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("byard.toml"),
            "[project]\nname = \"suite\"\nentry = \"src/main.byd\"\n",
        )
        .unwrap();
        let mut session = HostSession::new("suite");
        for i in 0..count {
            let name = if i == 0 {
                "Main".to_string()
            } else {
                format!("Widget{i}")
            };
            let file = dir.join(format!("src/{}.byd", name.to_lowercase()));
            std::fs::write(&file, format!("View {name}() {{ Text(\"widget {i}\") }}")).unwrap();
            session
                .add_applet(AppletSpec::new(i.to_string(), file).title("a \"title\""))
                .unwrap();
        }
        let start = std::time::Instant::now();
        let (program, root) = session.prepare().unwrap();
        let mut interp = Interpreter::new();
        interp.enable_surfaces();
        interp.load_views(&program.views);
        let known: Vec<_> = program.views.iter().map(|v| v.name.as_str()).collect();
        let tree = interp.lower_view(
            program
                .views
                .iter()
                .find(|v| v.name.as_str() == root)
                .unwrap(),
            &known,
        );
        interp.tick();
        let mut out = Vec::new();
        interp.render_surfaces(
            &tree,
            &mut || {
                let mut f = RenderFrame::new();
                f.request_full_redraw();
                f
            },
            &mut out,
        );
        eprintln!("mounted {count} in {:?}", start.elapsed());
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        assert_eq!(out.len(), count);
        let ids = interp.surface_ids();
        for (i, surface) in ids.into_iter().enumerate() {
            assert_eq!(interp.surface_spec(surface).unwrap().title, "a \"title\"");
            interp.dispatch_events(&[byard_core::InputEvent {
                surface,
                kind: byard_core::EventKind::CloseRequest,
                ..Default::default()
            }]);
            interp.tick();
            out.clear();
            interp.render_surfaces(&tree, &mut RenderFrame::new, &mut out);
            assert_eq!(interp.surface_ids().len(), count - i - 1);
            assert_eq!(interp.quit_requested(), i + 1 == count);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
