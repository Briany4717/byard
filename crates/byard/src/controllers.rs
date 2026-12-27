//! Controller descriptor emission (`BYARD_DESCRIBE`) and startup contract
//! checks (RFC-0080 §2–§4).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use byard_compiler::resolve::{ResolvedProgram, controller_calls, line_col};
use byard_core::bridge::Controller;
use byard_core::bridge::contract::{self, Interface};
use byard_core::{ByardError, RegistrationError};

/// Writes descriptors for every described controller when `BYARD_DESCRIBE` is
/// set to a non-empty directory in debug builds.
///
/// Returns `Ok(true)` if descriptors were written and the caller should exit
/// without starting the app or running any controller method.
pub(crate) fn maybe_describe(provided: &[Arc<dyn Controller>]) -> Result<bool, ByardError> {
    #[cfg(debug_assertions)]
    {
        match std::env::var_os("BYARD_DESCRIBE") {
            Some(dir) if !dir.is_empty() => {
                describe_to(Path::new(&dir), provided)?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = provided;
        Ok(false)
    }
}

/// Writes `controllers/<Name>.json` into `dir` for every described controller
/// in `provided` (last provider wins, matching `App::registry()`).
#[cfg(any(debug_assertions, test))]
fn describe_to(dir: &Path, provided: &[Arc<dyn Controller>]) -> Result<(), ByardError> {
    let providers = provider_map(provided);
    for controller in providers.into_values() {
        let Some(desc) = controller.descriptor() else {
            continue;
        };
        let interface = Interface::of(desc).map_err(|e| {
            ByardError::Registration(RegistrationError::InvalidDescriptor(format!("{e}")))
        })?;
        byard_project::controllers::write(dir, &interface).map_err(ByardError::project)?;
    }
    Ok(())
}

/// Maps `provided` by controller type name, keeping the last provider for each
/// name (matching `App::registry()`).
fn provider_map(provided: &[Arc<dyn Controller>]) -> BTreeMap<&'static str, &dyn Controller> {
    let mut map = BTreeMap::new();
    for controller in provided {
        map.insert(controller.type_name(), controller.as_ref());
    }
    map
}

/// Checks that no controller name appears in both `App::provide` and
/// `byard.toml` `[controllers]` (RFC-0080 §14).
pub(crate) fn check_no_conflicts(
    provided: &[Arc<dyn Controller>],
    configured: &[byard_project::manifest::ProcessControllerConfig],
) -> Result<(), ByardError> {
    if configured.is_empty() || provided.is_empty() {
        return Ok(());
    }
    let mut conflicts: Vec<String> = Vec::new();
    for cfg in configured {
        if provided.iter().any(|c| c.name() == cfg.name) {
            #[allow(
                clippy::useless_format,
                reason = "explicit owned String for error list"
            )]
            conflicts.push(format!("{}", cfg.name));
        }
    }
    if !conflicts.is_empty() {
        conflicts.sort_unstable();
        conflicts.dedup();
        return Err(ByardError::Registration(
            RegistrationError::ConflictingControllers(conflicts),
        ));
    }
    Ok(())
}

struct ControllerCalls {
    /// Distinct called method names in order of first appearance, paired with
    /// their formatted `file:line:col` call sites.
    methods: Vec<(String, Vec<String>)>,
}

/// Groups every controller method call in `program` by `(package, controller)`,
/// recording distinct method names and their formatted `file:line:col` call sites.
fn group_controller_calls(
    program: &ResolvedProgram,
) -> BTreeMap<(String, String), ControllerCalls> {
    let mut grouped: BTreeMap<(String, String), ControllerCalls> = BTreeMap::new();
    for site in controller_calls(program) {
        let location = program.source_map.locate(site.span).map(|(entry, local)| {
            let (line, col) = line_col(&entry.source, local.start as usize);
            format!("{}:{line}:{col}", entry.file)
        });
        let entry = grouped
            .entry((site.package, site.controller))
            .or_insert_with(|| ControllerCalls {
                methods: Vec::new(),
            });
        if let Some((_, locs)) = entry.methods.iter_mut().find(|(m, _)| *m == site.method) {
            if let Some(loc) = location {
                locs.push(loc);
            }
        } else {
            let mut locs = Vec::new();
            if let Some(loc) = location {
                locs.push(loc);
            }
            entry.methods.push((site.method, locs));
        }
    }
    grouped
}

/// Checks every described controller provided by the app against the
/// `controllers/<Name>.json` contracts present in the project or its resolved
/// packages (RFC-0080 §4).
pub(crate) fn check_contracts(
    provided: &[Arc<dyn Controller>],
    program: &ResolvedProgram,
    project_root: &Path,
    package_roots: &BTreeMap<String, PathBuf>,
) -> Result<(), ByardError> {
    let has_dir = project_root.join(byard_project::controllers::DIR).is_dir()
        || package_roots
            .values()
            .any(|root| root.join(byard_project::controllers::DIR).is_dir());
    if !has_dir {
        return Ok(());
    }

    let grouped = group_controller_calls(program);

    let providers = provider_map(provided);
    let mut mismatches = Vec::new();

    for ((package, controller_name), mut calls) in grouped {
        let root = if package.is_empty() {
            project_root
        } else {
            match package_roots.get(&package) {
                Some(root) => root.as_path(),
                None => continue,
            }
        };
        if !root.join(byard_project::controllers::DIR).is_dir() {
            continue;
        }
        let path = byard_project::controllers::path(root, &controller_name);
        let Some(need) = byard_project::controllers::read(&path).map_err(ByardError::project)?
        else {
            continue;
        };
        let Some(controller) = providers.get(controller_name.as_str()) else {
            continue;
        };
        let Some(desc) = controller.descriptor() else {
            continue;
        };
        let offer = Interface::of(desc).map_err(|e| {
            ByardError::Registration(RegistrationError::InvalidDescriptor(format!("{e}")))
        })?;
        if byard_project::controllers::digest(&need) == byard_project::controllers::digest(&offer) {
            continue;
        }
        let display_file = format!("{}/{controller_name}.json", byard_project::controllers::DIR);
        let called = calls.methods.iter().map(|(m, _)| m.as_str());
        let mut diffs = contract::differences(&need, &offer, called, &display_file);
        for diff in &mut diffs {
            if let Some(ref m) = diff.method
                && let Some(pos) = calls.methods.iter().position(|(name, _)| name == m)
            {
                diff.calls = std::mem::take(&mut calls.methods[pos].1);
            }
        }
        if !diffs.is_empty() {
            mismatches.push(contract::Mismatch {
                controller: controller_name,
                file: display_file,
                package: if package.is_empty() {
                    None
                } else {
                    Some(package)
                },
                differences: diffs,
            });
        }
    }

    if !mismatches.is_empty() {
        return Err(ByardError::Registration(RegistrationError::Mismatch(
            mismatches,
        )));
    }
    Ok(())
}

/// Builds the expected contract for a process controller named `name` from
/// `controllers/<name>.json` (in `project_root` or a resolved package) and the
/// call sites in `program` (RFC-0080 §4, §14).
#[cfg(feature = "process-controllers")]
#[allow(dead_code, reason = "also used by unit tests and external callers")]
pub(crate) fn build_expected_contract(
    name: &str,
    program: &ResolvedProgram,
    project_root: &Path,
    package_roots: &BTreeMap<String, PathBuf>,
) -> Result<Option<byard_core::bridge::process::ExpectedContract>, ByardError> {
    let mut grouped = group_controller_calls(program);
    build_expected_contract_from_grouped(name, &mut grouped, project_root, package_roots)
}

#[cfg(feature = "process-controllers")]
fn build_expected_contract_from_grouped(
    name: &str,
    grouped: &mut BTreeMap<(String, String), ControllerCalls>,
    project_root: &Path,
    package_roots: &BTreeMap<String, PathBuf>,
) -> Result<Option<byard_core::bridge::process::ExpectedContract>, ByardError> {
    let mut found: Option<(Interface, Option<String>)> = None;
    if project_root.join(byard_project::controllers::DIR).is_dir() {
        let path = byard_project::controllers::path(project_root, name);
        if let Some(interface) =
            byard_project::controllers::read(&path).map_err(ByardError::project)?
        {
            found = Some((interface, None));
        }
    }
    if found.is_none() {
        for (pkg, root) in package_roots {
            if !root.join(byard_project::controllers::DIR).is_dir() {
                continue;
            }
            let path = byard_project::controllers::path(root, name);
            if let Some(interface) =
                byard_project::controllers::read(&path).map_err(ByardError::project)?
            {
                #[allow(
                    clippy::useless_format,
                    reason = "explicit owned String for ExpectedContract"
                )]
                let pkg_owned = format!("{pkg}");
                found = Some((interface, Some(pkg_owned)));
                break;
            }
        }
    }
    let Some((interface, package)) = found else {
        return Ok(None);
    };
    let digest = byard_project::controllers::digest(&interface);
    let file = format!("{}/{name}.json", byard_project::controllers::DIR);
    let pkg_str = package.as_deref().unwrap_or("");
    let calls = grouped
        .iter_mut()
        .find(|((p, c), _)| p == pkg_str && c == name)
        .map_or_else(Vec::new, |(_, c)| std::mem::take(&mut c.methods));
    Ok(Some(byard_core::bridge::process::ExpectedContract {
        interface,
        digest,
        file,
        package,
        calls,
    }))
}

/// Starts every process controller declared in `byard.toml` `[controllers]`
/// (RFC-0080 §14).
///
/// Controllers with `start = "first"` are started in parallel so multiple
/// handshakes overlap; `start = "lazy"` controllers are constructed without
/// spawning a child process until their first call.
#[cfg(feature = "process-controllers")]
pub(crate) fn start_process_controllers(
    configured: Vec<byard_project::manifest::ProcessControllerConfig>,
    program: &ResolvedProgram,
    project_root: &Path,
    package_roots: &BTreeMap<String, PathBuf>,
) -> Result<Vec<Arc<byard_core::bridge::process::ProcessController>>, ByardError> {
    use byard_core::bridge::process::{
        DescriptorParser, HandshakeError, ProcessController, ProcessSpec, StartMode,
    };
    use byard_project::manifest::ControllerStart;

    let parse_descriptor: DescriptorParser = Arc::new(byard_project::controllers::parse_json);
    let mut grouped = group_controller_calls(program);
    let mut first_specs = Vec::new();
    let mut lazy_specs = Vec::new();

    for cfg in configured {
        let expected = build_expected_contract_from_grouped(
            &cfg.name,
            &mut grouped,
            project_root,
            package_roots,
        )?;
        let start = match cfg.start {
            ControllerStart::First => StartMode::First,
            ControllerStart::Lazy => StartMode::Lazy,
        };
        let spec = ProcessSpec::new(
            cfg.name,
            cfg.run,
            PathBuf::from(project_root),
            start,
            env!("CARGO_PKG_VERSION").to_owned(),
            expected,
            Arc::clone(&parse_descriptor),
        );
        match start {
            StartMode::First => first_specs.push(spec),
            StartMode::Lazy => lazy_specs.push(spec),
        }
    }

    let mut started: Vec<Arc<ProcessController>> =
        Vec::with_capacity(first_specs.len() + lazy_specs.len());
    let mut mismatches = Vec::new();
    let mut first_err: Option<(String, String)> = None;

    let mut record =
        |name: String, outcome: Result<Arc<ProcessController>, HandshakeError>| match outcome {
            Ok(pc) => started.push(pc),
            Err(HandshakeError::Mismatch(m)) => mismatches.push(m),
            Err(err) => {
                if first_err.is_none() {
                    first_err = Some((name, format!("{err}")));
                }
            }
        };

    for (name, outcome) in start_first_specs(first_specs) {
        record(name, outcome);
    }

    for spec in lazy_specs {
        #[allow(
            clippy::useless_format,
            reason = "keep name for error reporting across move"
        )]
        let name = format!("{}", spec.name);
        record(name, ProcessController::start(spec));
    }

    if !mismatches.is_empty() {
        return Err(ByardError::Registration(RegistrationError::Mismatch(
            mismatches,
        )));
    }
    if let Some((name, message)) = first_err {
        return Err(ByardError::Registration(
            RegistrationError::ProcessController(Box::new(byard_core::ProcessControllerError {
                name,
                message,
            })),
        ));
    }
    Ok(started)
}

#[cfg(feature = "process-controllers")]
fn start_first_specs(
    first_specs: Vec<byard_core::bridge::process::ProcessSpec>,
) -> Vec<(
    String,
    Result<
        Arc<byard_core::bridge::process::ProcessController>,
        byard_core::bridge::process::HandshakeError,
    >,
)> {
    use byard_core::bridge::process::{HandshakeError, ProcessController};

    if first_specs.len() <= 1 {
        return first_specs
            .into_iter()
            .map(|spec| {
                #[allow(
                    clippy::useless_format,
                    reason = "keep name for error reporting across move"
                )]
                let name = format!("{}", spec.name);
                (name, ProcessController::start(spec))
            })
            .collect();
    }
    std::thread::scope(|scope| {
        let handles: Vec<(String, _)> = first_specs
            .into_iter()
            .map(|spec| {
                #[allow(
                    clippy::useless_format,
                    reason = "keep name for error reporting across move"
                )]
                let name = format!("{}", spec.name);
                let handle = scope.spawn(move || ProcessController::start(spec));
                (name, handle)
            })
            .collect();
        handles
            .into_iter()
            .map(|(name, handle)| {
                let outcome = handle.join().unwrap_or_else(|_| {
                    Err(HandshakeError::Spawn(
                        "process controller startup thread panicked".to_owned(),
                    ))
                });
                (name, outcome)
            })
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::borrow::Cow;
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use byard_core::bridge::HostValue;
    use byard_core::bridge::contract::{AnswerRef, Descriptor, FieldRef, MethodRef, TypeRef};

    static TEMP_SEQ: AtomicUsize = AtomicUsize::new(0);

    fn temp_dir(tag: &str) -> PathBuf {
        let n = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("byard-ctrl-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    struct Handwritten {
        name: &'static str,
    }

    impl Controller for Handwritten {
        fn type_name(&self) -> &'static str {
            self.name
        }

        fn invoke(
            &self,
            _method: &str,
            _args: Vec<HostValue>,
        ) -> Pin<Box<dyn Future<Output = Result<HostValue, HostValue>> + Send>> {
            Box::pin(async { Ok(HostValue::Unit) })
        }
    }

    struct Described {
        name: &'static str,
        desc: &'static Descriptor,
    }

    impl Controller for Described {
        fn type_name(&self) -> &'static str {
            self.name
        }

        fn descriptor(&self) -> Option<&'static Descriptor> {
            Some(self.desc)
        }

        fn invoke(
            &self,
            _method: &str,
            _args: Vec<HostValue>,
        ) -> Pin<Box<dyn Future<Output = Result<HostValue, HostValue>> + Send>> {
            Box::pin(async { Ok(HostValue::Unit) })
        }
    }

    const INT: TypeRef = TypeRef::Int {
        min: i64::MIN,
        max: i64::MAX,
    };

    static STOCK_V1_DESC: Descriptor = Descriptor {
        name: "Stock",
        version: 1,
        needs: &[],
        methods: &[
            MethodRef {
                name: "take",
                doc: "",
                params: &[FieldRef {
                    name: "id",
                    ty: TypeRef::Str,
                }],
                secret: &[],
                answer: AnswerRef::Once(TypeRef::Bool),
                err: None,
                mode: None,
            },
            MethodRef {
                name: "unused",
                doc: "",
                params: &[],
                secret: &[],
                answer: AnswerRef::Once(INT),
                err: None,
                mode: None,
            },
        ],
    };

    static STOCK_WITHOUT_UNUSED_DESC: Descriptor = Descriptor {
        name: "Stock",
        version: 1,
        needs: &[],
        methods: &[MethodRef {
            name: "take",
            doc: "",
            params: &[FieldRef {
                name: "id",
                ty: TypeRef::Str,
            }],
            secret: &[],
            answer: AnswerRef::Once(TypeRef::Bool),
            err: None,
            mode: None,
        }],
    };

    static BETA_DESC: Descriptor = Descriptor {
        name: "Beta",
        version: 1,
        needs: &[],
        methods: &[MethodRef {
            name: "ping",
            doc: "",
            params: &[],
            secret: &[],
            answer: AnswerRef::Once(TypeRef::Bool),
            err: None,
            mode: None,
        }],
    };

    fn resolve_src(src: &str) -> ResolvedProgram {
        let dir = temp_dir("src");
        let file = dir.join("main.byd");
        std::fs::write(&file, src).unwrap();
        let manifest = byard_project::manifest::Manifest::discover(Some(&dir)).unwrap();
        let (program, _) = byard_project::deps::resolve_project(&manifest).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            program
                .errors
                .iter()
                .all(byard_compiler::CompileError::is_warning),
            "test view had compile errors: {:?}",
            program.errors
        );
        program
    }

    fn describe_if_enabled(
        enabled: bool,
        dir: &Path,
        provided: &[Arc<dyn Controller>],
    ) -> Result<bool, ByardError> {
        if !enabled {
            return Ok(false);
        }
        describe_to(dir, provided)?;
        Ok(true)
    }

    #[test]
    fn describe_writes_described_and_skips_handwritten() {
        let dir = temp_dir("describe");
        let out = dir.join("out");
        let provided: Vec<Arc<dyn Controller>> = vec![
            Arc::new(Described {
                name: "Stock",
                desc: &STOCK_V1_DESC,
            }),
            Arc::new(Handwritten { name: "Legacy" }),
            Arc::new(Described {
                name: "Beta",
                desc: &BETA_DESC,
            }),
            // Last provider wins for duplicate name.
            Arc::new(Described {
                name: "Stock",
                desc: &STOCK_WITHOUT_UNUSED_DESC,
            }),
        ];

        describe_to(&out, &provided).unwrap();

        let beta = byard_project::controllers::read(&out.join("Beta.json"))
            .unwrap()
            .unwrap();
        assert_eq!(beta.name, Cow::Borrowed("Beta"));
        let stock = byard_project::controllers::read(&out.join("Stock.json"))
            .unwrap()
            .unwrap();
        assert!(stock.method("unused").is_none());
        assert!(!out.join("Legacy.json").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn describe_disabled_writes_nothing() {
        let dir = temp_dir("disabled");
        let out = dir.join("out");
        let provided: Vec<Arc<dyn Controller>> = vec![Arc::new(Described {
            name: "Stock",
            desc: &STOCK_V1_DESC,
        })];

        let wrote = describe_if_enabled(false, &out, &provided).unwrap();
        assert!(!wrote);
        assert!(!out.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn check_contracts_no_dir_passes() {
        let dir = temp_dir("no-dir");
        let program =
            resolve_src("View Main() {\n    inject Stock as stock\n    Text(\"hi\")\n}\n");
        let provided: Vec<Arc<dyn Controller>> = vec![Arc::new(Described {
            name: "Stock",
            desc: &STOCK_V1_DESC,
        })];
        assert!(check_contracts(&provided, &program, &dir, &BTreeMap::new()).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn check_contracts_uncalled_method_dropped_passes() {
        let dir = temp_dir("uncalled");
        let cdir = dir.join(byard_project::controllers::DIR);
        let need = Interface::of(&STOCK_V1_DESC).unwrap();
        byard_project::controllers::write(&cdir, &need).unwrap();

        let program = resolve_src(
            "View Main() {\n    inject Stock as stock\n    on mount => {\n        stock.take(\"a\")\n    }\n    Text(\"hi\")\n}\n",
        );
        let provided: Vec<Arc<dyn Controller>> = vec![Arc::new(Described {
            name: "Stock",
            desc: &STOCK_WITHOUT_UNUSED_DESC,
        })];
        assert!(check_contracts(&provided, &program, &dir, &BTreeMap::new()).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn check_contracts_broken_json_returns_project_error_with_line() {
        let dir = temp_dir("broken");
        let cdir = dir.join(byard_project::controllers::DIR);
        std::fs::create_dir_all(&cdir).unwrap();
        std::fs::write(cdir.join("Stock.json"), "{\n  \"bad\": [\n}").unwrap();

        let program = resolve_src(
            "View Main() {\n    inject Stock as stock\n    on mount => {\n        stock.take(\"a\")\n    }\n    Text(\"hi\")\n}\n",
        );
        let provided: Vec<Arc<dyn Controller>> = vec![Arc::new(Described {
            name: "Stock",
            desc: &STOCK_V1_DESC,
        })];
        let err = check_contracts(&provided, &program, &dir, &BTreeMap::new()).unwrap_err();
        assert!(matches!(err, ByardError::Project(_)), "got: {err}");
        let msg = format!("{err}");
        assert!(msg.contains("Stock.json"), "missing file in: {msg}");
        assert!(msg.contains(":3:"), "missing line in: {msg}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn check_contracts_digest_match_passes() {
        let dir = temp_dir("digest");
        let cdir = dir.join(byard_project::controllers::DIR);
        let need = Interface::of(&STOCK_V1_DESC).unwrap();
        byard_project::controllers::write(&cdir, &need).unwrap();

        let program = resolve_src(
            "View Main() {\n    inject Stock as stock\n    on mount => {\n        stock.take(\"a\")\n    }\n    Text(\"hi\")\n}\n",
        );
        let provided: Vec<Arc<dyn Controller>> = vec![Arc::new(Described {
            name: "Stock",
            desc: &STOCK_V1_DESC,
        })];
        assert!(check_contracts(&provided, &program, &dir, &BTreeMap::new()).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn check_no_conflicts_detects_sorted_deduped_overlaps() {
        use byard_project::manifest::{ControllerStart, ProcessControllerConfig};

        let provided: Vec<Arc<dyn Controller>> = vec![
            Arc::new(Handwritten { name: "Stock" }),
            Arc::new(Handwritten { name: "Alpha" }),
        ];
        let configured = vec![
            ProcessControllerConfig {
                name: "Stock".to_owned(),
                run: vec!["./stock".to_owned()],
                start: ControllerStart::First,
                watch: Vec::new(),
                line: 1,
            },
            ProcessControllerConfig {
                name: "Other".to_owned(),
                run: vec!["./other".to_owned()],
                start: ControllerStart::Lazy,
                watch: Vec::new(),
                line: 5,
            },
            ProcessControllerConfig {
                name: "Alpha".to_owned(),
                run: vec!["./alpha".to_owned()],
                start: ControllerStart::First,
                watch: Vec::new(),
                line: 9,
            },
            ProcessControllerConfig {
                name: "Stock".to_owned(),
                run: vec!["./stock2".to_owned()],
                start: ControllerStart::First,
                watch: Vec::new(),
                line: 12,
            },
        ];

        let err = check_no_conflicts(&provided, &configured).unwrap_err();
        let ByardError::Registration(reg) = err else {
            panic!("expected Registration error, got: {err:?}");
        };
        assert_eq!(
            reg,
            RegistrationError::ConflictingControllers(
                vec!["Alpha".to_owned(), "Stock".to_owned(),]
            )
        );

        let disjoint = vec![ProcessControllerConfig {
            name: "Other".to_owned(),
            run: vec!["./other".to_owned()],
            start: ControllerStart::Lazy,
            watch: Vec::new(),
            line: 5,
        }];
        assert!(check_no_conflicts(&provided, &disjoint).is_ok());
    }

    #[cfg(not(feature = "process-controllers"))]
    #[test]
    fn load_program_rejects_process_controllers_when_feature_disabled() {
        let dir = temp_dir("feature-off");
        std::fs::write(
            dir.join("byard.toml"),
            "[project]\nname = \"demo\"\nentry = \"main.byd\"\n\
             [controllers.Stock]\nrun = [\"./nonexistent-bin\"]\n",
        )
        .unwrap();
        std::fs::write(dir.join("main.byd"), "View Main() { Text(\"hi\") }\n").unwrap();

        // Preview / bare load (`provided = None`) ignores `[controllers]`.
        assert!(crate::app::load_program_and_previews(&dir, None, None, None).is_ok());

        // App load (`provided = Some(...)`) fails loudly with a feature hint.
        let Err(err) = crate::app::load_program_and_previews(&dir, None, Some(&[]), None) else {
            panic!("expected RegistrationError::ProcessController when feature is disabled");
        };
        let ByardError::Registration(RegistrationError::ProcessController(pc_err)) = err else {
            panic!("unexpected error: {err:?}");
        };
        assert_eq!(pc_err.name, "Stock");
        assert!(
            pc_err.message.contains("process-controllers"),
            "missing feature name in: {}",
            pc_err.message
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(feature = "process-controllers")]
    #[test]
    fn build_expected_contract_collects_digest_and_call_sites() {
        let dir = temp_dir("expected-contract");
        let program = resolve_src(
            "View Main() {\n    inject Stock as stock\n    on mount => {\n        stock.take(\"a\")\n    }\n    Text(\"hi\")\n}\n",
        );

        // No controllers/ directory -> None.
        assert!(
            build_expected_contract("Stock", &program, &dir, &BTreeMap::new())
                .unwrap()
                .is_none()
        );

        let cdir = dir.join(byard_project::controllers::DIR);
        let need = Interface::of(&STOCK_V1_DESC).unwrap();
        let expected_digest = byard_project::controllers::digest(&need);
        byard_project::controllers::write(&cdir, &need).unwrap();

        let Some(contract) =
            build_expected_contract("Stock", &program, &dir, &BTreeMap::new()).unwrap()
        else {
            panic!("expected Some(ExpectedContract)");
        };
        assert_eq!(contract.digest, expected_digest);
        assert_eq!(contract.file, "controllers/Stock.json");
        assert!(contract.package.is_none());
        assert_eq!(contract.calls.len(), 1);
        assert_eq!(contract.calls[0].0, "take");
        assert_eq!(contract.calls[0].1.len(), 1);
        assert!(contract.calls[0].1[0].starts_with("main.byd:"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(feature = "process-controllers")]
    #[test]
    fn start_process_controllers_lazy_does_not_spawn_and_preview_skips_first() {
        use byard_project::manifest::{ControllerStart, ProcessControllerConfig};

        let dir = temp_dir("lazy-start");
        std::fs::write(
            dir.join("byard.toml"),
            "[project]\nname = \"demo\"\nentry = \"main.byd\"\n\
             [controllers.Stock]\nrun = [\"/definitely-missing-byard-controller-bin\"]\n",
        )
        .unwrap();
        std::fs::write(dir.join("main.byd"), "View Main() { Text(\"hi\") }\n").unwrap();

        // Preview load (`provided = None`) never spawns `start = "first"` controllers.
        let (loaded, _) = crate::app::load_program_and_previews(&dir, None, None, None).unwrap();
        assert!(matches!(loaded.process_controllers.as_slice(), []));

        // App load with `start = "first"` and missing binary reports ProcessController error.
        let Err(err) = crate::app::load_program_and_previews(&dir, None, Some(&[]), None) else {
            panic!("expected spawn failure for missing binary");
        };
        assert!(
            matches!(
                err,
                ByardError::Registration(RegistrationError::ProcessController(ref pc_err))
                    if pc_err.name == "Stock"
            ),
            "unexpected error: {err:?}"
        );

        // `start = "lazy"` constructs the controller without spawning the missing binary.
        let program = resolve_src("View Main() { Text(\"hi\") }\n");
        let lazy_cfg = vec![ProcessControllerConfig {
            name: "Stock".to_owned(),
            run: vec!["/definitely-missing-byard-controller-bin".to_owned()],
            start: ControllerStart::Lazy,
            watch: Vec::new(),
            line: 1,
        }];
        let started =
            start_process_controllers(lazy_cfg, &program, &dir, &BTreeMap::new()).unwrap();
        assert_eq!(started.len(), 1);
        assert_eq!(started[0].name(), "Stock");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
