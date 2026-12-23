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

struct ControllerCalls {
    /// Distinct called method names in order of first appearance, paired with
    /// their formatted `file:line:col` call sites.
    methods: Vec<(String, Vec<String>)>,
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
}
