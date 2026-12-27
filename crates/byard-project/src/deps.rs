//! Dependency resolution, the global cache, and `byard.lock`
//! (RFC-0008 Pillar C, decisions D-H/D-I).
//!
//! The compiler's module resolver is pure, it asks a
//! [`PackageProvider`] for package sources and never touches the filesystem
//! policy itself. This module is that policy: manifest `[dependencies]` →
//! concrete directories (local `path` deps, or git checkouts pinned by the
//! lockfile in `~/.byard/cache`), plus the content-hashed lockfile that makes
//! builds reproducible.

use byard_compiler::resolve::ViewDeclaration;
use std::collections::BTreeMap;

use crate::error::{ProjectError, ResolveError};
use crate::manifest::RegistryLocation;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Lowercase hex encoding of `bytes` (avoids a `format!`-per-byte allocation).
pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

use byard_compiler::CompileError;
use byard_compiler::edition::Edition;
use byard_compiler::resolve::{Injected, PackageProvider, ROOT_PACKAGE, SourceFile};
use sha2::{Digest, Sha256};

use crate::manifest::{DepSource, Dependency, GitRef, Manifest, parse_dependencies, parse_edition};

// ── Cache ─────────────────────────────────────────────────────────────────────

/// The global user cache for fetched (immutable) packages: `~/.byard/cache`.
pub fn cache_dir() -> PathBuf {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map_or_else(|| PathBuf::from("."), PathBuf::from);
    home.join(".byard").join("cache")
}

/// The cache directory for one pinned git source. The key hashes the URL and
/// the exact ref, so two pins of the same repo never collide.
#[must_use]
pub fn git_cache_path(name: &str, url: &str, reference: &GitRef) -> PathBuf {
    let mut hasher = Sha256::new();
    hasher.update(url.as_bytes());
    hasher.update([0]);
    hasher.update(reference.as_str().as_bytes());
    let digest = hasher.finalize();
    let short = hex_encode(&digest[..6]);
    cache_dir().join(format!("{name}-{short}"))
}

// ── Content hashing (D-I) ─────────────────────────────────────────────────────

/// Content-hashes a package directory: every `.byd` file plus `byard.toml`,
/// in sorted relative-path order (path, NUL, length, bytes). Deterministic
/// across machines, the lockfile pin.
///
/// A package that declares assets (`[assets.fonts]`, RFC-0008 pillar D) has
/// those files hashed too, under their declared paths, so a swapped font is a
/// checksum mismatch like a swapped source file. A package that declares none
/// hashes exactly as it did before assets existed, which is what keeps every
/// lockfile written until then valid.
pub fn package_checksum(root: &Path) -> Result<String, ProjectError> {
    let mut files = collect_byd_files(root)?;
    let manifest = root.join("byard.toml");
    if manifest.exists() {
        files.push(("byard.toml".to_string(), manifest));
    }
    for (rel, path) in declared_assets(root)? {
        if !files.iter().any(|(r, _)| *r == rel) {
            files.push((rel, path));
        }
    }
    for (rel, path) in collect_controller_files(root)? {
        if !files.iter().any(|(r, _)| *r == rel) {
            files.push((rel, path));
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut hasher = Sha256::new();
    for (rel, path) in files {
        let bytes = std::fs::read(&path).map_err(|e| ProjectError::io(&path, e))?;
        hasher.update(rel.as_bytes());
        hasher.update([0]);
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(&bytes);
    }
    let digest = hasher.finalize();
    Ok(format!("sha256:{}", hex_encode(&digest)))
}

/// The asset files a package's manifest declares, as `(normalised relative
/// path, absolute path)`: its fonts, and the image its theme's seed is taken
/// from (`[theme] seed = { image = "…" }`), which a consumer reads from the
/// package when it extends the theme, so it has to be published and pinned.
pub fn declared_assets(root: &Path) -> Result<Vec<(String, PathBuf)>, ProjectError> {
    let manifest = root.join("byard.toml");
    if !manifest.exists() {
        return Ok(Vec::new());
    }
    let src = std::fs::read_to_string(&manifest).map_err(|e| ProjectError::io(&manifest, e))?;
    let table: toml::Table = src
        .parse()
        .map_err(|e: toml::de::Error| ProjectError::toml(&manifest, &src, &e))?;
    let mut out = Vec::new();
    if let Some(image) = table
        .get("theme")
        .and_then(|t| t.get("seed"))
        .and_then(|s| s.get("image"))
        .and_then(toml::Value::as_str)
    {
        if !crate::manifest::is_inside_package(image) {
            return Err(ProjectError::manifest(
                &manifest,
                format!(
                    "{}: [theme] seed image {image:?} is outside the package",
                    manifest.display()
                ),
            ));
        }
        let rel = image.trim_start_matches("./").replace('\\', "/");
        out.push((rel, root.join(image)));
    }
    let fonts = table
        .get("assets")
        .and_then(|a| a.get("fonts"))
        .and_then(toml::Value::as_table);
    for (family, entry) in fonts.into_iter().flatten() {
        // A font is a path, or a table with a `path` (an icon font,
        // `{ path = "…", icons = true }`), as the manifest reads it.
        let path = match entry {
            toml::Value::String(path) => Some(path.as_str()),
            toml::Value::Table(t) => t.get("path").and_then(toml::Value::as_str),
            _ => None,
        };
        let Some(path) = path else {
            return Err(ProjectError::manifest(
                &manifest,
                format!(
                    "{}: [assets.fonts] `{family}` must be a string path to a font file, \
                     or a table with a `path`",
                    manifest.display()
                ),
            ));
        };
        if !crate::manifest::is_inside_package(path) {
            return Err(ProjectError::manifest(
                &manifest,
                format!(
                    "{}: [assets.fonts] `{family}` = {path:?} is outside the package",
                    manifest.display()
                ),
            ));
        }
        let rel = path.trim_start_matches("./").replace('\\', "/");
        out.push((rel, root.join(path)));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out.dedup_by(|a, b| a.0 == b.0);
    Ok(out)
}

/// Every file a published package carries, as `(relative path, absolute
/// path)`: its manifest, its sources, its declared assets, and a README and
/// licence when present. Exactly what [`package_checksum`] covers, plus the
/// documentation, which is shipped but not pinned.
pub fn publishable_files(root: &Path) -> Result<Vec<(String, PathBuf)>, ProjectError> {
    let mut files = collect_byd_files(root)?;
    // A package without a manifest (a bare directory of `.byd` files as a git
    // dependency) has none to carry; `publish` needs one and says so itself.
    if root.join("byard.toml").exists() {
        files.push(("byard.toml".to_string(), root.join("byard.toml")));
    }
    files.extend(declared_assets(root)?);
    files.extend(collect_controller_files(root)?);
    let mut entries: Vec<PathBuf> = std::fs::read_dir(root)
        .map_err(|e| ProjectError::io(root, e))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    entries.sort();
    for path in entries {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let upper = name.to_ascii_uppercase();
        if path.is_file() && (upper.starts_with("README") || upper.starts_with("LICENSE")) {
            files.push((name, path));
        }
    }
    // A font's licence travels with it: Apache-2.0 and the OFL both require
    // it. Every licence file in a folder that holds a declared asset goes too.
    let mut asset_dirs: Vec<(String, PathBuf)> = declared_assets(root)?
        .into_iter()
        .filter_map(|(rel, _)| {
            let dir = Path::new(&rel).parent()?;
            if dir.as_os_str().is_empty() {
                return None;
            }
            Some((dir.to_string_lossy().replace('\\', "/"), root.join(dir)))
        })
        .collect();
    asset_dirs.sort();
    asset_dirs.dedup();
    for (rel_dir, dir) in asset_dirs {
        let Ok(read) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut found: Vec<PathBuf> = read.filter_map(|e| e.ok().map(|e| e.path())).collect();
        found.sort();
        for path in found {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if path.is_file() && is_licence_name(&name) {
                files.push((format!("{rel_dir}/{name}"), path));
            }
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    files.dedup_by(|a, b| a.0 == b.0);
    for (rel, path) in &files {
        if !path.is_file() {
            return Err(ProjectError::manifest(
                &root.join("byard.toml"),
                format!(
                    "`{rel}` is declared but `{}` does not exist",
                    path.display()
                ),
            ));
        }
    }
    Ok(files)
}

/// Whether a file name is a licence a font or image ships under:
/// `LICENSE…`, `LICENCE…`, `COPYING…`, `OFL…` or `NOTICE…`, in any case.
fn is_licence_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    ["LICENSE", "LICENCE", "COPYING", "OFL", "NOTICE"]
        .iter()
        .any(|p| upper.starts_with(p))
}

/// Collects `(relative path, absolute path)` for every `.json` file directly
/// under `root/controllers/`, sorted for determinism. Returns an empty list
/// when the directory does not exist.
fn collect_controller_files(root: &Path) -> Result<Vec<(String, PathBuf)>, ProjectError> {
    let dir = root.join(crate::controllers::DIR);
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let entries = std::fs::read_dir(&dir).map_err(|e| ProjectError::io(&dir, e))?;
    let mut out = Vec::new();
    for entry in entries {
        let path = entry.map_err(|e| ProjectError::io(&dir, e))?.path();
        if !path.is_file() || path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            out.push((format!("{}/{name}", crate::controllers::DIR), path));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

/// Collects `(relative path, absolute path)` for every `.byd` under `root`
/// (preferring `root/src/` when it exists), sorted for determinism. Hidden
/// directories, `target/`, and `.byard/` are skipped.
fn collect_byd_files(root: &Path) -> Result<Vec<(String, PathBuf)>, ProjectError> {
    let scan_root = if root.join("src").is_dir() {
        root.join("src")
    } else {
        root.to_path_buf()
    };
    let mut out = Vec::new();
    walk(&scan_root, &mut out)?;
    // Relative paths are computed against `root` for display/hashing.
    let mut with_rel: Vec<(String, PathBuf)> = out
        .into_iter()
        .map(|p| {
            let rel = p
                .strip_prefix(root)
                .unwrap_or(&p)
                .to_string_lossy()
                .replace('\\', "/");
            (rel, p)
        })
        .collect();
    with_rel.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(with_rel)
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), ProjectError> {
    let entries = std::fs::read_dir(dir).map_err(|e| ProjectError::io(dir, e))?;
    // Deterministic traversal: sorted so checksums and file order never
    // depend on readdir order.
    let mut paths: Vec<PathBuf> = entries
        .map(|e| e.map(|e| e.path()).map_err(|e| ProjectError::io(dir, e)))
        .collect::<Result<_, _>>()?;
    paths.sort();
    for path in paths {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if path.is_dir() {
            if name.starts_with('.') || name == "target" {
                continue;
            }
            walk(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "byd") {
            out.push(path);
        }
    }
    Ok(())
}

/// The `.byd` files a project owns, for the tools that rewrite sources
/// (`byard fmt`, RFC-0044): its entry directory, and every path dependency
/// (and theirs), wherever on disk it is, since a path dependency is the
/// project's own code. Never `.byard/` or any hidden directory, `target/`,
/// or a package fetched into the cache (a git or registry dependency belongs
/// to its author, and rewriting it would make the lockfile's hash lie).
///
/// Sorted within each package, packages in dependency order, each file once.
pub fn owned_source_files(manifest: &Manifest) -> Result<Vec<PathBuf>, ProjectError> {
    let mut out: Vec<PathBuf> = Vec::new();
    if manifest.single_file {
        out.push(manifest.entry.clone());
        return Ok(out);
    }
    if manifest.library {
        out.extend(
            collect_byd_files(&manifest.project_root)?
                .into_iter()
                .map(|(_, p)| p),
        );
    } else {
        let entry_dir = manifest
            .entry
            .parent()
            .unwrap_or(Path::new("."))
            .to_path_buf();
        walk(&entry_dir, &mut out)?;
    }

    let mut seen: Vec<PathBuf> = vec![manifest.project_root.clone()];
    let mut pending: Vec<(PathBuf, Vec<Dependency>)> =
        vec![(manifest.project_root.clone(), manifest.dependencies.clone())];
    while let Some((declarer, deps)) = pending.pop() {
        for dep in deps {
            if !matches!(dep.source, DepSource::Path(_)) {
                continue;
            }
            let root = dep_root(&declarer, &dep, None)?;
            if seen.contains(&root) {
                continue;
            }
            seen.push(root.clone());
            let package = Manifest::discover(Some(&root))?;
            out.extend(collect_byd_files(&root)?.into_iter().map(|(_, p)| p));
            pending.push((root, package.dependencies));
        }
    }
    let mut unique: Vec<PathBuf> = Vec::with_capacity(out.len());
    for path in out {
        if !unique.contains(&path) {
            unique.push(path);
        }
    }
    Ok(unique)
}

/// Every `.byd` file under `dir`, recursively, sorted, skipping hidden
/// directories and `target/`: the files `byard fmt DIR` formats when `DIR`
/// is not itself a project.
pub fn byd_files_under(dir: &Path) -> Result<Vec<PathBuf>, ProjectError> {
    let mut out = Vec::new();
    walk(dir, &mut out)?;
    Ok(out)
}

// ── Lockfile (D-I) ────────────────────────────────────────────────────────────

/// One pinned package in `byard.lock`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LockedPackage {
    /// The package name (its `use` name).
    pub name: String,
    /// `path+<rel>` or `git+<url>#<ref>`.
    pub source: String,
    /// The exact commit a git ref resolved to (empty for path sources).
    pub commit: String,
    /// The exact version a registry requirement resolved to (empty for path
    /// and git sources).
    pub version: String,
    /// `sha256:<hex>` over the package contents. Empty for a path source,
    /// which is the files on disk and is not pinned (RFC-0056).
    pub checksum: String,
}

/// The parsed `byard.lock`. Written only by `byard get` (D-I); builds resolve
/// *from* it, never from manifest ranges.
#[derive(Clone, Debug, Default)]
pub struct Lockfile {
    /// Every locked package, one entry per resolved dependency.
    pub packages: Vec<LockedPackage>,
}

impl Lockfile {
    /// Reads `byard.lock` from `project_root`, if present.
    pub fn read(project_root: &Path) -> Result<Option<Self>, ProjectError> {
        let path = project_root.join("byard.lock");
        if !path.exists() {
            return Ok(None);
        }
        let src = std::fs::read_to_string(&path).map_err(|e| ProjectError::io(&path, e))?;
        let table: toml::Table = src
            .parse()
            .map_err(|e: toml::de::Error| ProjectError::lock(&path, format!("byard.lock: {e}")))?;
        let mut packages = Vec::new();
        if let Some(toml::Value::Array(entries)) = table.get("package") {
            for entry in entries {
                let get = |key: &str| {
                    entry
                        .get(key)
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                        .ok_or_else(|| {
                            ProjectError::lock(
                                &path,
                                format!("byard.lock: package entry missing `{key}`"),
                            )
                        })
                };
                let mut source = get("source")?;
                let is_path = source.starts_with("path+");
                let mut version = entry
                    .get("version")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                // A lock written before version requirements carried the
                // exact version in the source, `registry+<at>#<name>@<ver>`.
                if version.is_empty() && source.starts_with("registry+") {
                    if let Some((head, ver)) = source.rsplit_once('@') {
                        if head.contains('#') {
                            version = ver.to_string();
                            source = head.to_string();
                        }
                    }
                }
                packages.push(LockedPackage {
                    name: get("name")?,
                    source,
                    commit: entry
                        .get("commit")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    version,
                    // A path source is not pinned: an old lock that has one
                    // is read and the pin ignored, any other source needs it.
                    checksum: if is_path {
                        String::new()
                    } else {
                        get("checksum")?
                    },
                });
            }
        }
        Ok(Some(Self { packages }))
    }

    /// Writes `byard.lock` under `project_root`, sorted by package name.
    pub fn write(&self, project_root: &Path) -> Result<(), ProjectError> {
        let mut packages = self.packages.clone();
        packages.sort_by(|a, b| a.name.cmp(&b.name));
        let mut out = String::from(
            "# Generated by `byard get`, do not edit by hand (RFC-0008 D-I).\n\
             # Commit this file: it pins every dependency to exact content.\n\
             version = 1\n",
        );
        for p in &packages {
            let _ = writeln!(
                out,
                "\n[[package]]\nname = {:?}\nsource = {:?}",
                p.name, p.source
            );
            if !p.commit.is_empty() {
                let _ = writeln!(out, "commit = {:?}", p.commit);
            }
            if !p.version.is_empty() {
                let _ = writeln!(out, "version = {:?}", p.version);
            }
            if !p.checksum.is_empty() {
                let _ = writeln!(out, "checksum = {:?}", p.checksum);
            }
        }
        let path = project_root.join("byard.lock");
        std::fs::write(&path, out).map_err(|e| ProjectError::io(&path, e))
    }

    /// The locked entry for `name`, if any.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&LockedPackage> {
        self.packages.iter().find(|p| p.name == name)
    }
}

/// The lockfile source string of a dependency.
#[must_use]
pub fn source_string(dep: &Dependency) -> String {
    match &dep.source {
        DepSource::Path(p) => format!("path+{}", p.display()),
        DepSource::Git { url, reference } => match reference {
            GitRef::Rev(r) => format!("git+{url}#rev={r}"),
            GitRef::Tag(t) => format!("git+{url}#tag={t}"),
        },
        DepSource::Registry { registry, .. } => registry_source(registry, &dep.name),
    }
}

/// The lockfile source string of a registry package: where it was asked
/// for, as written, and its name. The version is a field of its own.
#[must_use]
pub fn registry_source(registry: &RegistryLocation, name: &str) -> String {
    format!("registry+{}#{name}", registry.as_written())
}

// ── Dependency root resolution ────────────────────────────────────────────────

/// Resolves one dependency to its package root directory. `declarer_root` is
/// the directory of the manifest that declared it (path deps are relative to
/// their declarer, exactly like Cargo).
///
/// A registry dependency names a requirement, not a version: the version is
/// whatever `byard get` resolved and pinned in `lock`, so without a lock
/// entry it is "not fetched yet". Nothing here ever re-solves (D-I).
pub fn dep_root(
    declarer_root: &Path,
    dep: &Dependency,
    lock: Option<&Lockfile>,
) -> Result<PathBuf, ProjectError> {
    // The manifest that declared the dependency, which is where a fix goes.
    let declared_in = declarer_root.join("byard.toml");
    match &dep.source {
        DepSource::Path(rel) => {
            let root = declarer_root.join(rel);
            let root = root.canonicalize().map_err(|e| {
                ProjectError::manifest(
                    &declared_in,
                    format!("dependency `{}`: {}: {e}", dep.name, root.display()),
                )
            })?;
            if !root.is_dir() {
                return Err(ProjectError::manifest(
                    &declared_in,
                    format!(
                        "dependency `{}`: `{}` is not a directory",
                        dep.name,
                        root.display()
                    ),
                ));
            }
            Ok(root)
        }
        DepSource::Registry { registry, version } => {
            let not_fetched = || {
                ProjectError::fetch(
                    Some(&dep.name),
                    registry.as_written(),
                    format!(
                        "dependency `{}` ({} {version} from `{}`) is not fetched yet\n\
                         hint: run `byard get` to resolve and fetch dependencies",
                        dep.name,
                        dep.name,
                        registry.as_written()
                    ),
                )
            };
            let locked = lock
                .and_then(|l| l.get(&dep.name))
                .filter(|l| !l.version.is_empty())
                .ok_or_else(not_fetched)?;
            let lock_path = declarer_root.join("byard.lock");
            let req =
                semver::VersionReq::parse(version).map_err(|e| ResolveError::Requirement {
                    package: dep.name.clone(),
                    written: version.clone(),
                    problem: format!("is not a version requirement: {e}"),
                })?;
            let pinned = semver::Version::parse(&locked.version).map_err(|e| {
                ProjectError::lock(
                    &lock_path,
                    format!("byard.lock: `{}` version: {e}", dep.name),
                )
            })?;
            if !req.matches(&pinned) {
                return Err(ProjectError::lock(
                    &lock_path,
                    format!(
                        "dependency `{}`: byard.toml asks for {version} but byard.lock pins {pinned}\n\
                         hint: run `byard get` to resolve again",
                        dep.name
                    ),
                ));
            }
            let root = registry_cache_path(&dep.name, &locked.version, &locked.checksum);
            if root.is_dir() {
                Ok(root)
            } else {
                Err(not_fetched())
            }
        }
        DepSource::Git { url, reference } => {
            let root = git_cache_path(&dep.name, url, reference);
            if root.is_dir() {
                Ok(root)
            } else {
                Err(ProjectError::fetch(
                    Some(&dep.name),
                    url.as_str(),
                    format!(
                        "dependency `{}` ({url}#{}) is not in the cache yet\n\
                         hint: run `byard get` to fetch dependencies",
                        dep.name,
                        reference.as_str()
                    ),
                ))
            }
        }
    }
}

// ── Git acquisition (D-H) ─────────────────────────────────────────────────────

/// Fetches a pinned git source into `dest`, returning the exact commit it
/// resolved to. Shells out to the system `git`, the same trust boundary as
/// Cargo's git dependencies.
pub fn fetch_git(
    name: &str,
    url: &str,
    reference: &GitRef,
    dest: &Path,
) -> Result<String, ProjectError> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| ProjectError::io(parent, e))?;
    }
    let fail = |message: String| ProjectError::fetch(Some(name), url, message);
    let run = |args: &[&str], cwd: Option<&Path>| -> Result<String, ProjectError> {
        let mut cmd = std::process::Command::new("git");
        // The files as the repository holds them: with `core.autocrlf` on (as
        // on Windows by default) a checkout turns LF into CRLF, and the same
        // commit would pin another checksum there than here or in a registry.
        cmd.args(["-c", "core.autocrlf=false"]).args(args);
        if let Some(cwd) = cwd {
            cmd.current_dir(cwd);
        }
        let out = cmd
            .output()
            .map_err(|e| fail(format!("failed to run git: {e}")))?;
        if !out.status.success() {
            return Err(fail(format!(
                "git {} failed:\n{}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr)
            )));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    };

    // Cloned beside the destination, cut down to what `byard publish` would
    // archive, and only then renamed into place: a failure part way never
    // leaves a directory that looks fetched, and the cache never holds the
    // gallery, the CI files or the fonts the package does not declare.
    let clone = sibling(dest, "clone");
    let staging = sibling(dest, "partial");
    let _ = std::fs::remove_dir_all(&clone);
    let _ = std::fs::remove_dir_all(&staging);
    let cut = || -> Result<String, ProjectError> {
        match reference {
            GitRef::Tag(tag) => {
                run(
                    &[
                        "clone",
                        "--depth",
                        "1",
                        "--branch",
                        tag,
                        url,
                        &clone.to_string_lossy(),
                    ],
                    None,
                )?;
            }
            GitRef::Rev(rev) => {
                run(&["clone", url, &clone.to_string_lossy()], None)?;
                run(&["checkout", "--detach", rev], Some(&clone))?;
            }
        }
        let commit = run(&["rev-parse", "HEAD"], Some(&clone))?;
        copy_publishable(&clone, &staging)?;
        Ok(commit)
    };
    let result = cut();
    let _ = std::fs::remove_dir_all(&clone);
    let commit = match result {
        Ok(commit) => commit,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(e);
        }
    };
    // The copy is not a repository, so the commit is kept beside it.
    let note = commit_note(dest);
    std::fs::write(&note, &commit).map_err(|e| ProjectError::io(&note, e))?;
    std::fs::rename(&staging, dest).map_err(|e| ProjectError::io(dest, e))?;
    Ok(commit)
}

/// `dest` with `.<what>` added to its name (not replacing an extension).
fn sibling(dest: &Path, what: &str) -> PathBuf {
    let mut name = dest.as_os_str().to_owned();
    name.push(format!(".{what}"));
    PathBuf::from(name)
}

/// The file beside a cached git checkout that records the commit it is.
fn commit_note(dest: &Path) -> PathBuf {
    sibling(dest, "commit")
}

/// The exact commit of a git checkout already in the cache: from the note
/// beside it, or from `.git` for a whole clone made before the cache was cut
/// down.
pub fn cached_git_commit(dest: &Path) -> Result<String, ProjectError> {
    let note = commit_note(dest);
    if let Ok(commit) = std::fs::read_to_string(&note) {
        return Ok(commit.trim().to_string());
    }
    let out = std::process::Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(dest)
        .output()
        .map_err(|e| ProjectError::fetch(None, dest.display().to_string(), e.to_string()))?;
    let commit = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.status.success() || commit.is_empty() {
        return Err(ProjectError::fetch(
            None,
            dest.display().to_string(),
            format!(
                "the cached checkout `{}` does not say which commit it is\n\
                 hint: delete it and run `byard get`",
                dest.display()
            ),
        ));
    }
    Ok(commit)
}

/// Copies the files `byard publish` would archive from `root` into `into`,
/// the same list ([`publishable_files`]) and not a second one, so the copy
/// has the checksum of the package.
fn copy_publishable(root: &Path, into: &Path) -> Result<(), ProjectError> {
    for (rel, path) in publishable_files(root)? {
        let target = into.join(&rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| ProjectError::io(parent, e))?;
        }
        std::fs::copy(&path, &target).map_err(|e| ProjectError::io(&path, e))?;
    }
    std::fs::create_dir_all(into).map_err(|e| ProjectError::io(into, e))
}

// ── Registry (D-H, D-K) ───────────────────────────────────────────────────────

/// The cache directory for one published package version, keyed by its
/// content: the name, the exact version and the checksum the index and the
/// lock both carry. Not by where it was fetched from, so a package reached
/// through two spellings of one registry, or through a mirror, is one entry,
/// and `byard check` finds it from the lock alone.
///
/// The directory is the full SHA-256 of the three, never the values
/// themselves: they come from an index nobody here controls, and a name or a
/// checksum holding `/` or `..` must not become a path out of the cache.
#[must_use]
pub fn registry_cache_path(name: &str, version: &str, checksum: &str) -> PathBuf {
    let mut hasher = Sha256::new();
    for part in [name, version, checksum] {
        hasher.update(part.as_bytes());
        // A separator no field can contain, so ("a", "bc") and ("ab", "c")
        // are different keys.
        hasher.update([0]);
    }
    cache_dir()
        .join("registry")
        .join(hex_encode(&hasher.finalize()))
}

/// A registry, located: a directory on disk or a base URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Registry {
    /// A registry directory.
    Dir(PathBuf),
    /// A registry served over HTTP(S), without a trailing slash.
    Http(String),
}

impl Registry {
    /// `location` as declared by the manifest in `declarer_root`.
    #[must_use]
    pub fn at(declarer_root: &Path, location: &RegistryLocation) -> Self {
        match location {
            // Canonical when it exists, so two spellings of one directory
            // (`../registry` from here, `../../registry` from a package
            // below) are one registry, not two that clash.
            RegistryLocation::Dir(rel) => {
                let dir = declarer_root.join(rel);
                Self::Dir(dir.canonicalize().unwrap_or(dir))
            }
            RegistryLocation::Http(url) => Self::Http(url.clone()),
        }
    }

    /// The registry as a message names it.
    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Self::Dir(dir) => dir.display().to_string(),
            Self::Http(url) => url.clone(),
        }
    }

    /// Reads one file of the registry, by its path relative to the root.
    ///
    /// `rel` comes from an index, so it must stay inside the registry: a
    /// path that is absolute or climbs out with `..` is refused before
    /// anything is read, from a directory or a server.
    pub fn read(&self, rel: &str) -> Result<Vec<u8>, ProjectError> {
        if !crate::manifest::is_inside_package(rel) || rel.contains("://") {
            return Err(ProjectError::fetch(
                None,
                self.label(),
                format!(
                    "the registry at `{}` names {rel:?}, which is outside it",
                    self.label()
                ),
            ));
        }
        match self {
            Self::Dir(dir) => {
                let path = dir.join(rel);
                std::fs::read(&path).map_err(|e| ProjectError::io(&path, e))
            }
            Self::Http(base) => http_get(&format!("{base}/{rel}")),
        }
    }

    /// The registry's `index.toml`. A directory without one is an empty
    /// registry; a server without one is an error, since a URL that serves
    /// no index is more likely mistyped than empty.
    pub fn index(&self) -> Result<RegistryIndex, ProjectError> {
        match self {
            Self::Dir(dir) => RegistryIndex::read(dir),
            Self::Http(base) => {
                let bytes = self.read("index.toml")?;
                let src = String::from_utf8(bytes).map_err(|_| {
                    ProjectError::fetch(
                        None,
                        base.as_str(),
                        format!("{base}/index.toml is not UTF-8 text"),
                    )
                })?;
                RegistryIndex::parse(&src, &format!("{base}/index.toml"))
            }
        }
    }
}

/// `GET url`, the whole body, or an error naming the URL and the status.
fn http_get(url: &str) -> Result<Vec<u8>, ProjectError> {
    let fail = |message: String| ProjectError::fetch(None, url, message);
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(60))
        .user_agent(concat!("byard/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| fail(format!("GET {url}: {e}")))?;
    let response = client.get(url).send().map_err(|e| {
        // reqwest's own message is "error sending request"; the reason a
        // user can act on (refused, timed out, bad certificate) is in its
        // sources, so they are spelled out.
        let mut reason = e.to_string();
        let mut source = std::error::Error::source(&e);
        while let Some(inner) = source {
            reason = format!("{reason}: {inner}");
            source = inner.source();
        }
        fail(format!("GET {url}: {reason}"))
    })?;
    let status = response.status();
    if !status.is_success() {
        return Err(fail(format!("GET {url}: {status}")));
    }
    read_capped(response, MAX_DOWNLOAD).map_err(|e| fail(format!("GET {url}: {e}")))
}

/// The bytes at `url` whose [`sha256_tag`] is `tag`, from the cache's file
/// `name` when it has them. What arrives is checked before it is kept, and
/// what was kept before it is used, so a file that changed is fetched again.
///
/// # Errors
///
/// When the bytes cannot be fetched or are not the ones `tag` names.
pub fn fetch_pinned(url: &str, name: &str, tag: &str) -> Result<Vec<u8>, ProjectError> {
    pinned(&cache_dir().join(name), url, tag, || http_get(url))
}

fn pinned(
    kept: &Path,
    url: &str,
    tag: &str,
    fetch: impl FnOnce() -> Result<Vec<u8>, ProjectError>,
) -> Result<Vec<u8>, ProjectError> {
    if let Ok(bytes) = std::fs::read(kept)
        && sha256_tag(&bytes) == tag
    {
        return Ok(bytes);
    }
    let bytes = fetch()?;
    let found = sha256_tag(&bytes);
    if found != tag {
        return Err(ProjectError::fetch(
            None,
            url,
            format!("GET {url}: not the file expected\nexpected: {tag}\nfound:    {found}"),
        ));
    }
    // Beside it and renamed, so nobody reads half a file.
    let partial = kept.with_extension(format!("{}.partial", std::process::id()));
    if let Some(dir) = kept.parent() {
        std::fs::create_dir_all(dir).map_err(|e| ProjectError::io(dir, e))?;
    }
    std::fs::write(&partial, &bytes).map_err(|e| ProjectError::io(&partial, e))?;
    std::fs::rename(&partial, kept).map_err(|e| ProjectError::io(kept, e))?;
    Ok(bytes)
}

/// The most `byard get` reads from one registry response. An index or a
/// package archive is kilobytes to a few megabytes; a server that sends more
/// is broken or hostile, and is stopped before it fills memory.
const MAX_DOWNLOAD: u64 = 128 * 1024 * 1024;

/// Reads `body` to the end, or fails once it passes `cap` bytes: the limit
/// is enforced on what arrives, not on what the server says it will send.
fn read_capped(body: impl std::io::Read, cap: u64) -> Result<Vec<u8>, String> {
    use std::io::Read as _;
    let mut out = Vec::new();
    body.take(cap + 1)
        .read_to_end(&mut out)
        .map_err(|e| e.to_string())?;
    if out.len() as u64 > cap {
        return Err(format!(
            "the response is larger than {} MiB, more than any index or package",
            cap / (1024 * 1024)
        ));
    }
    Ok(out)
}

/// One dependency of a published version, as its index entry records it, so
/// `byard get` can solve without downloading every candidate's archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexDep {
    /// The dependency's package name.
    pub name: String,
    /// Its version requirement, Cargo's semantics.
    pub version: String,
    /// The registry it comes from; `None` for the registry this index is in.
    pub registry: Option<String>,
}

/// One published version in a registry's `index.toml`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexEntry {
    /// The package's `[package] name`.
    pub name: String,
    /// The exact version published.
    pub version: String,
    /// [`package_checksum`] of the package: the value a lockfile pins, the
    /// same whether the package arrived from git, a path or here.
    pub checksum: String,
    /// The archive, relative to the registry root.
    pub archive: String,
    /// `sha256:` of the archive bytes, checked before unpacking.
    pub archive_sha256: String,
    /// What this version depends on. `None` for an entry written before
    /// indexes recorded it, whose dependencies are read from its archive.
    pub dependencies: Option<Vec<IndexDep>>,
}

/// A registry's `index.toml`: every published version.
#[derive(Clone, Debug, Default)]
pub struct RegistryIndex {
    /// Every published version, one entry each.
    pub entries: Vec<IndexEntry>,
}

impl RegistryIndex {
    /// Reads `index.toml` under `registry`; an absent file is an empty index.
    pub fn read(registry: &Path) -> Result<Self, ProjectError> {
        let path = registry.join("index.toml");
        if !path.exists() {
            return Ok(Self::default());
        }
        let src = std::fs::read_to_string(&path).map_err(|e| ProjectError::io(&path, e))?;
        Self::parse(&src, &path.display().to_string())
    }

    /// Parses the text of an `index.toml`; `label` names it in errors.
    pub fn parse(src: &str, label: &str) -> Result<Self, ProjectError> {
        // An index is the registry's, not any one package's.
        let bad = |message: String| ProjectError::fetch(None, label, message);
        let table: toml::Table = src
            .parse()
            .map_err(|e: toml::de::Error| bad(format!("{label}: {e}")))?;
        let mut entries = Vec::new();
        if let Some(toml::Value::Array(items)) = table.get("package") {
            for item in items {
                let get = |key: &str| {
                    item.get(key)
                        .and_then(toml::Value::as_str)
                        .map(str::to_string)
                        .ok_or_else(|| bad(format!("{label}: an entry is missing `{key}`")))
                };
                let dependencies = match item.get("dependencies") {
                    None => None,
                    Some(toml::Value::Array(deps)) => Some(
                        deps.iter()
                            .map(|d| {
                                let field = |key: &str| d.get(key).and_then(toml::Value::as_str);
                                Ok(IndexDep {
                                    name: field("name")
                                        .ok_or_else(|| {
                                            bad(format!("{label}: a dependency has no `name`"))
                                        })?
                                        .to_string(),
                                    version: field("version")
                                        .ok_or_else(|| {
                                            bad(format!("{label}: a dependency has no `version`"))
                                        })?
                                        .to_string(),
                                    registry: field("registry").map(str::to_string),
                                })
                            })
                            .collect::<Result<Vec<_>, ProjectError>>()?,
                    ),
                    Some(_) => {
                        return Err(bad(format!("{label}: `dependencies` must be an array")));
                    }
                };
                entries.push(IndexEntry {
                    name: get("name")?,
                    version: get("version")?,
                    checksum: get("checksum")?,
                    archive: get("archive")?,
                    archive_sha256: get("archive_sha256")?,
                    dependencies,
                });
            }
        }
        Ok(Self { entries })
    }

    /// Writes `index.toml` under `registry`, sorted by name then version.
    pub fn write(&self, registry: &Path) -> Result<(), ProjectError> {
        let mut entries = self.entries.clone();
        entries.sort_by(|a, b| (&a.name, &a.version).cmp(&(&b.name, &b.version)));
        let mut out = String::from(
            "# A Byard package registry (RFC-0008). Written by `byard publish`.\n\
             version = 1\n",
        );
        for e in &entries {
            let _ = writeln!(
                out,
                "\n[[package]]\nname = {:?}\nversion = {:?}\nchecksum = {:?}\narchive = {:?}\narchive_sha256 = {:?}",
                e.name, e.version, e.checksum, e.archive, e.archive_sha256
            );
            if let Some(deps) = &e.dependencies {
                let items: Vec<String> = deps
                    .iter()
                    .map(|d| match &d.registry {
                        Some(r) => format!(
                            "{{ name = {:?}, version = {:?}, registry = {r:?} }}",
                            d.name, d.version
                        ),
                        None => format!("{{ name = {:?}, version = {:?} }}", d.name, d.version),
                    })
                    .collect();
                let _ = writeln!(out, "dependencies = [{}]", items.join(", "));
            }
        }
        let path = registry.join("index.toml");
        std::fs::write(&path, out).map_err(|e| ProjectError::io(&path, e))
    }

    /// The entry for `name` at exactly `version`.
    #[must_use]
    pub fn get(&self, name: &str, version: &str) -> Option<&IndexEntry> {
        self.entries
            .iter()
            .find(|e| e.name == name && e.version == version)
    }
}

/// `sha256:<hex>` of some bytes.
#[must_use]
pub fn sha256_tag(bytes: &[u8]) -> String {
    format!("sha256:{}", hex_encode(&Sha256::digest(bytes)))
}

/// Fetches one published version, as its index `entry` describes it, into the
/// cache and returns its root: the archive's hash is checked before
/// unpacking and the package's checksum after, both against the entry.
/// Already cached is not refetched, since a published version is immutable
/// and the cache is keyed by its checksum.
pub fn fetch_registry(registry: &Registry, entry: &IndexEntry) -> Result<PathBuf, ProjectError> {
    let (name, version) = (&entry.name, &entry.version);
    let dest = registry_cache_path(name, version, &entry.checksum);
    if dest.is_dir() {
        // Trusted only once its content is what the index says: a cache
        // someone edited is fetched again rather than locked.
        if package_checksum(&dest).ok().as_deref() == Some(entry.checksum.as_str()) {
            return Ok(dest);
        }
        std::fs::remove_dir_all(&dest).map_err(|e| ProjectError::io(&dest, e))?;
    }
    let bytes = registry.read(&entry.archive)?;
    let actual = sha256_tag(&bytes);
    if actual != entry.archive_sha256 {
        return Err(ProjectError::fetch(
            Some(name),
            registry.label(),
            format!(
                "`{name}@{version}` from `{}`: the archive does not match the index\nindexed: {}\nfound:   {actual}",
                registry.label(),
                entry.archive_sha256
            ),
        ));
    }
    // Unpacked beside the destination and renamed into place, so a failure
    // part way through never leaves a directory that looks fetched.
    let staging = dest.with_extension("partial");
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|e| ProjectError::io(&staging, e))?;
    crate::archive::unpack(&bytes, &staging)
        .map_err(|e| ProjectError::archive(&staging, format!("`{name}@{version}`: {e}")))?;
    let unpacked = package_checksum(&staging)?;
    if unpacked != entry.checksum {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(ProjectError::fetch(
            Some(name),
            registry.label(),
            format!(
                "`{name}@{version}`: the unpacked package does not match the index\nindexed: {}\nfound:   {unpacked}",
                entry.checksum
            ),
        ));
    }
    std::fs::rename(&staging, &dest).map_err(|e| ProjectError::io(&dest, e))?;
    Ok(dest)
}

// ── The filesystem PackageProvider ────────────────────────────────────────────

/// Resolves package names to on-disk sources for the module resolver:
/// the root project's `[dependencies]` first, then each package's own
/// manifest for transitive deps. Roots are memoized so a diamond dependency
/// loads once.
pub struct FsProvider {
    /// The first controller file that could not be read, for [`resolve_project`].
    broken_controller: Option<ProjectError>,
    declarations: Vec<ViewDeclaration>,
    /// Package name → resolved root directory.
    roots: BTreeMap<String, PathBuf>,
    /// Root project directory (declarer of the root `[dependencies]`).
    project_root: PathBuf,
    /// The root project's declared dependencies.
    project_deps: Vec<Dependency>,
    /// The lockfile, when present, used to verify fetched content (D-I).
    lock: Option<Lockfile>,
    /// The project's desktop services (RFC-0083 §3).
    desktop: Option<Arc<crate::desktop::DesktopConfig>>,
    /// Whether the project may have controllers no file describes.
    has_rust: bool,
    /// What each package may inject, in the resolution that is under way.
    grants: crate::desktop::Grants,
}

impl FsProvider {
    /// A provider for `manifest`'s dependencies, verifying fetched content
    /// against `lock` when there is one.
    #[must_use]
    pub fn new(manifest: &Manifest, lock: Option<Lockfile>) -> Self {
        Self {
            roots: BTreeMap::new(),
            project_root: manifest.project_root.clone(),
            declarations: manifest.declared_views(),
            broken_controller: None,
            project_deps: manifest.dependencies.clone(),
            lock,
            desktop: manifest.desktop.as_ref().map(Arc::clone),
            has_rust: manifest.single_file
                || manifest
                    .project_root
                    .ancestors()
                    .any(|dir| dir.join("Cargo.toml").exists()),
            grants: crate::desktop::Grants::default(),
        }
    }

    /// The resolved root directories seen so far (for the dev watcher: `path`
    /// deps are watched, cache checkouts are not, D-J).
    #[must_use]
    pub fn resolved_roots(&self) -> &BTreeMap<String, PathBuf> {
        &self.roots
    }

    /// The root of `package`, once its files have been read, and the table of
    /// its `byard.toml`, which a package may not have.
    fn manifest_of(&self, package: &str) -> Result<(PathBuf, Option<toml::Table>), ProjectError> {
        let root = self
            .roots
            .get(package)
            .cloned()
            .ok_or_else(|| ResolveError::Failed {
                message: format!("internal: package `{package}` not yet resolved"),
            })?;
        let path = root.join("byard.toml");
        if !path.exists() {
            return Ok((root, None));
        }
        let src = std::fs::read_to_string(&path).map_err(|e| ProjectError::io(&path, e))?;
        let table: toml::Table = src
            .parse()
            .map_err(|e: toml::de::Error| ProjectError::toml(&path, &src, &e))?;
        Ok((root, Some(table)))
    }

    /// The edition `package`'s manifest names.
    fn edition_of(&self, package: &str) -> Result<Edition, ProjectError> {
        let (root, manifest) = self.manifest_of(package)?;
        let Some(table) = manifest else {
            return Ok(Edition::BASELINE);
        };
        parse_edition(&table)
            .map_err(|message| ProjectError::manifest(&root.join("byard.toml"), message))
    }

    /// The `[dependencies]` visible to `dependent`.
    fn deps_of(&self, dependent: &str) -> Result<(PathBuf, Vec<Dependency>), ProjectError> {
        if dependent == ROOT_PACKAGE {
            return Ok((self.project_root.clone(), self.project_deps.clone()));
        }
        let (root, manifest) = self.manifest_of(dependent)?;
        let deps = match manifest.as_ref().and_then(|t| t.get("dependencies")) {
            Some(d) => parse_dependencies(d, &root.join("byard.toml"))?,
            None => Vec::new(),
        };
        Ok((root, deps))
    }
}

impl PackageProvider for FsProvider {
    fn contract_writer(&self) -> Option<byard_compiler::resolve::ContractWriter> {
        Some(|api| {
            (
                crate::controllers::digest(api),
                crate::controllers::text(api),
            )
        })
    }

    fn controllers(
        &mut self,
        package: &str,
    ) -> Result<byard_compiler::resolve::Controllers, String> {
        let root = if package == ROOT_PACKAGE {
            &self.project_root
        } else {
            self.roots
                .get(package)
                .ok_or_else(|| format!("missing package {package}"))?
        };
        let mut described = crate::controllers::load(root).map_err(|error| {
            let message = error.to_string();
            self.broken_controller.get_or_insert(error);
            message
        })?;
        if let Some(linked) = crate::desktop::linking() {
            (linked.describe)(self, package, &mut described);
        }
        Ok(described)
    }

    fn check_services(&mut self, injected: &[Injected<'_>]) -> Vec<CompileError> {
        match crate::desktop::linking() {
            Some(linked) => (linked.check)(self, injected),
            None => crate::desktop::check_unlinked(self.desktop.as_deref()),
        }
    }

    fn declarations(&self) -> &[crate::manifest::ViewDeclaration] {
        &self.declarations
    }

    /// The compiler's resolver reports a package it cannot get as text, in a
    /// diagnostic of its own, so the typed error is rendered here at the
    /// boundary.
    fn package_files(&mut self, dependent: &str, package: &str) -> Result<Vec<SourceFile>, String> {
        self.files_of(dependent, package).map_err(|e| e.to_string())
    }

    fn package_edition(&mut self, package: &str) -> Result<Edition, String> {
        self.edition_of(package).map_err(|e| e.to_string())
    }
}

impl FsProvider {
    /// Adds to `described`, the controllers `package` has of its own, the
    /// services it was given. The project is asked about before its packages.
    pub(crate) fn describe_services(
        &mut self,
        package: &str,
        described: &mut byard_compiler::resolve::Controllers,
    ) {
        if package == ROOT_PACKAGE {
            self.grants = self.grant();
        }
        self.grants.describe(package, described);
    }

    /// What is wrong with the services the manifests name and the views inject,
    /// in a program that links some.
    pub(crate) fn check_linked_services(&self, injected: &[Injected<'_>]) -> Vec<CompileError> {
        let is_service = |inject: &Injected<'_>| crate::desktop::service(inject.name).is_some();
        if !self.names_services() && !injected.iter().any(is_service) {
            return Vec::new();
        }
        let lines = self.lines();
        let project = crate::desktop::Project {
            desktop: self.desktop.as_deref(),
            has_rust: self.has_rust,
            grants: &self.grants,
            lines: &lines,
        };
        project.check(injected)
    }

    /// Whether a manifest of the project says anything about a service.
    fn names_services(&self) -> bool {
        self.desktop.is_some() || self.project_deps.iter().any(|dep| !dep.services.is_empty())
    }

    /// What each package may inject.
    fn grant(&self) -> crate::desktop::Grants {
        match &self.desktop {
            Some(desktop) => crate::desktop::Grants::new(&desktop.services, &self.lines()),
            // Nobody has what the project does not.
            None => crate::desktop::Grants::default(),
        }
    }

    /// The dependencies of the project and of every package it uses, the
    /// project's first. A manifest that cannot be read was told of already.
    fn lines(&self) -> Vec<(&str, Vec<Dependency>)> {
        std::iter::once(ROOT_PACKAGE)
            .chain(self.roots.keys().map(String::as_str))
            .filter_map(|package| Some((package, self.deps_of(package).ok()?.1)))
            .collect()
    }

    /// The `.byd` files of `package`, requested by `dependent`.
    fn files_of(
        &mut self,
        dependent: &str,
        package: &str,
    ) -> Result<Vec<SourceFile>, ProjectError> {
        let (declarer_root, deps) = self.deps_of(dependent)?;
        let dep = deps.iter().find(|d| d.name == package).ok_or_else(|| {
            ProjectError::manifest(
                &declarer_root.join("byard.toml"),
                format!(
                    "not declared in `[dependencies]` of {}\n\
                     hint: run `byard add {package} --path <dir>` or `--git <url> --tag <tag>`",
                    if dependent == ROOT_PACKAGE {
                        "byard.toml".to_string()
                    } else {
                        format!("package `{dependent}`")
                    }
                ),
            )
        })?;

        let root = dep_root(&declarer_root, dep, self.lock.as_ref())?;

        // Verify fetched content against the lock pin (D-I), for every source
        // that is immutable once fetched. Path deps float
        // (they are the cooperative-dev loophole, like Cargo's path deps).
        if matches!(
            dep.source,
            DepSource::Git { .. } | DepSource::Registry { .. }
        ) {
            if let Some(locked) = self.lock.as_ref().and_then(|l| l.get(package)) {
                let actual = package_checksum(&root)?;
                if actual != locked.checksum {
                    return Err(ProjectError::lock(
                        &self.project_root.join("byard.lock"),
                        format!(
                            "checksum mismatch for `{package}` (cache `{}`)\n\
                             locked:  {}\n\
                             found:   {actual}\n\
                             hint: the cache is corrupt; delete it and run `byard get`",
                            root.display(),
                            locked.checksum
                        ),
                    ));
                }
            }
        }

        self.roots.insert(package.to_string(), root.clone());

        let files = collect_byd_files(&root)?;
        if files.is_empty() {
            return Err(ProjectError::fetch(
                Some(package),
                root.display().to_string(),
                format!(
                    "package `{package}` at `{}` contains no `.byd` files",
                    root.display()
                ),
            ));
        }
        files
            .into_iter()
            .map(|(rel, path)| {
                let source =
                    std::fs::read_to_string(&path).map_err(|e| ProjectError::io(&path, e))?;
                Ok(SourceFile {
                    name: format!("{package}/{rel}"),
                    source,
                })
            })
            .collect()
    }
}

// ── Project source collection ─────────────────────────────────────────────────

/// The root project's `.byd` files as `(display name, path)`, in the order
/// the resolver is given them: the entry first, then every sibling
/// (recursive under the entry's directory), sorted. The root package is one
/// namespace (RFC-0008), so sibling views need no `use`.
///
/// Separate from reading them so a tool that keeps sources in memory (the
/// editor's language server) asks the same question `byard check` does, which
/// files make up the program, and answers the rest from its own buffers.
pub fn project_source_paths(manifest: &Manifest) -> Result<Vec<(String, PathBuf)>, ProjectError> {
    // A library package is checked as the files a consumer gets, from its
    // `src/` (or its root without one), with no entry first.
    if manifest.library {
        let files = collect_byd_files(&manifest.project_root)?;
        if files.is_empty() {
            return Err(ProjectError::manifest(
                &manifest.project_root.join("byard.toml"),
                format!(
                    "package `{}` at `{}` contains no `.byd` files",
                    manifest.name,
                    manifest.project_root.display()
                ),
            ));
        }
        return Ok(files);
    }
    let entry_dir = manifest
        .entry
        .parent()
        .unwrap_or(Path::new("."))
        .to_path_buf();

    let entry_name = manifest.entry.file_name().map_or_else(
        || "main.byd".to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    let mut files = vec![(entry_name, manifest.entry.clone())];

    // A bare `.byd` entry (`byard check foo.byd`) compiles only itself; sibling
    // files in the same directory are unrelated (they may be other examples with
    // their own `View Main`). A real project treats every sibling as one
    // namespace (RFC-0008 Pillar B).
    if manifest.single_file {
        return Ok(files);
    }

    let mut siblings = Vec::new();
    walk(&entry_dir, &mut siblings)?;
    let mut rels: Vec<(String, PathBuf)> = siblings
        .into_iter()
        .filter(|p| p != &manifest.entry)
        .map(|p| {
            let rel = p
                .strip_prefix(&entry_dir)
                .unwrap_or(&p)
                .to_string_lossy()
                .replace('\\', "/");
            (rel, p)
        })
        .collect();
    rels.sort_by(|a, b| a.0.cmp(&b.0));
    files.extend(rels);
    Ok(files)
}

/// Collects the root project's `.byd` files, read from disk: the files
/// [`project_source_paths`] names, entry first.
pub fn project_source_files(manifest: &Manifest) -> Result<Vec<SourceFile>, ProjectError> {
    project_source_paths(manifest)?
        .into_iter()
        .map(|(name, path)| {
            let source = std::fs::read_to_string(&path).map_err(|e| ProjectError::io(&path, e))?;
            let source = match &manifest.words {
                Some(words) => match words.put_in(&source) {
                    std::borrow::Cow::Borrowed(_) => source,
                    std::borrow::Cow::Owned(changed) => changed,
                },
                None => source,
            };
            Ok(SourceFile { name, source })
        })
        .collect()
}

/// Resolves the whole program for `manifest`: project sources + dependencies.
/// The shared entry point `byard check` and `byard dev` both use, so the two
/// commands can never disagree about what the program *is*.
pub fn resolve_project(
    manifest: &Manifest,
) -> Result<(byard_compiler::resolve::ResolvedProgram, FsProvider), ProjectError> {
    let lock = Lockfile::read(&manifest.project_root)?;
    let mut provider = FsProvider::new(manifest, lock);
    let files = project_source_files(manifest)?;
    let program = if manifest.library {
        byard_compiler::resolve::resolve_library_in(
            &manifest.name,
            files,
            &mut provider,
            manifest.edition,
        )
    } else {
        byard_compiler::resolve::resolve_program_in(files, &mut provider, manifest.edition)
    };
    // The error names the line of the JSON, which no span of a view does.
    if let Some(error) = provider.broken_controller.take() {
        return Err(error);
    }
    // Every view carries the edition the manifest names.
    Ok((program, provider))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pinned_file_is_fetched_once_and_never_another() {
        let dir = std::env::temp_dir().join(format!("byard-pinned-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let kept = dir.join("module.tar.gz");
        let tag = sha256_tag(b"right");
        let get = |answer: Option<&'static [u8]>| {
            pinned(&kept, "https://x.test/m", &tag, || match answer {
                Some(bytes) => Ok(bytes.to_vec()),
                None => Err(ProjectError::fetch(None, "https://x.test/m", "no network")),
            })
        };

        let wrong = get(Some(b"wrong")).unwrap_err().to_string();
        assert!(wrong.contains("not the file expected"), "{wrong}");
        assert!(!kept.exists(), "what is refused is not kept");

        assert_eq!(get(Some(b"right")).unwrap(), b"right");
        assert_eq!(get(None).unwrap(), b"right", "from the cache");

        std::fs::write(&kept, "changed").unwrap();
        assert!(get(None).is_err(), "a file that changed is not used");
        assert_eq!(get(Some(b"right")).unwrap(), b"right");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn checksum_is_deterministic_and_content_sensitive() {
        let dir = std::env::temp_dir().join(format!("byard-deps-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("byard.toml"), "[package]\nname = \"x\"\n").unwrap();
        std::fs::write(dir.join("src/a.byd"), "View A() { Text(\"a\") }").unwrap();

        let first = package_checksum(&dir).unwrap();
        let again = package_checksum(&dir).unwrap();
        assert_eq!(first, again, "same content ⇒ same hash");
        assert!(first.starts_with("sha256:"));

        std::fs::write(dir.join("src/a.byd"), "View A() { Text(\"b\") }").unwrap();
        let changed = package_checksum(&dir).unwrap();
        assert_ne!(first, changed, "changed content ⇒ changed hash");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn path_dependency_resolves_end_to_end() {
        // A real on-disk project + package, through the full provider chain:
        // manifest → FsProvider → resolver → canonical views (RFC-0008 e2e).
        let dir = std::env::temp_dir().join(format!("byard-e2e-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("app")).unwrap();
        std::fs::create_dir_all(dir.join("kit/src")).unwrap();

        std::fs::write(
            dir.join("app/byard.toml"),
            "[project]\nname = \"app\"\nentry = \"main.byd\"\n\n\
             [dependencies]\nkit = { path = \"../kit\" }\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("app/main.byd"),
            "use kit as k\nView App() { k.Chip() }",
        )
        .unwrap();
        std::fs::write(dir.join("kit/byard.toml"), "[package]\nname = \"kit\"\n").unwrap();
        std::fs::write(
            dir.join("kit/src/chip.byd"),
            "View Chip(label: Str = \"chip\") { Text(label) }",
        )
        .unwrap();

        let manifest = Manifest {
            project_root: dir.join("app"),
            entry: dir.join("app/main.byd"),
            name: "app".into(),
            dependencies: vec![Dependency {
                name: "kit".into(),
                source: DepSource::Path(PathBuf::from("../kit")),
                services: Vec::new(),
            }],
            single_file: false,
            library: false,
            vector_includes: Vec::new(),
            theme: byard_compiler::interp::theme::Theme::byard_base(),
            dev: crate::manifest::DevConfig::default(),
            http: crate::manifest::HttpConfig::default(),
            system: crate::manifest::SystemConfig::default(),
            desktop: None,
            watch_files: Vec::new(),
            words: None,
            native_views: Vec::new(),
            platform_views: Vec::new(),
            icon: None,
            bundle: crate::manifest::BundleConfig::default(),
            edition: byard_compiler::edition::Edition::BASELINE,
            allowed_lints: Vec::new(),
        };
        let (program, provider) = resolve_project(&manifest).unwrap();
        assert!(program.errors.is_empty(), "{:?}", program.errors);
        let names: Vec<&str> = program.views.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, ["App", "kit.Chip"]);
        assert!(provider.resolved_roots().contains_key("kit"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_dependency_is_read_in_the_edition_its_manifest_names() {
        // The app names none, so it is the baseline; the package is 2027, where
        // `? :` is looser than `||` and a `Duration` is a type, and the kit it
        // uses in turn names none and keeps the baseline.
        let dir = std::env::temp_dir().join(format!("byard-edition-deps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let write = |rel: &str, text: &str| {
            let path = dir.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write(
            "app/byard.toml",
            "[project]\nname = \"app\"\nentry = \"main.byd\"\n\n\
             [dependencies]\nkit = { path = \"../kit\" }\n",
        );
        write(
            "app/main.byd",
            "use kit\nView Main() { kit.Chip(wait: 200) }",
        );
        write(
            "kit/byard.toml",
            "[package]\nname = \"kit\"\nedition = \"2027\"\n\n\
             [dependencies]\nbase = { path = \"../base\" }\n",
        );
        write(
            "kit/src/chip.byd",
            "use base\nView Chip(wait: Duration) { Text(\"{wait}\") base.Dot() }",
        );
        write("base/byard.toml", "[package]\nname = \"base\"\n");
        write("base/src/dot.byd", "View Dot() { Text(\".\") }");

        let manifest = Manifest::discover(Some(&dir.join("app"))).unwrap();
        let (program, _) = resolve_project(&manifest).unwrap();
        assert!(program.errors.is_empty(), "{:?}", program.errors);
        let edition = |name: &str| {
            let view = program
                .views
                .iter()
                .find(|v| v.name.as_str() == name)
                .unwrap_or_else(|| panic!("no view {name}"));
            view.editions.at(view.span)
        };
        assert_eq!(edition("Main"), Edition::E2026);
        assert_eq!(edition("kit.Chip"), Edition::E2027);
        assert_eq!(edition("base.Dot"), Edition::E2026);

        // An edition nobody knows is told where the package is used, once.
        write(
            "base/byard.toml",
            "[package]\nname = \"base\"\nedition = \"2099\"\n",
        );
        let (program, _) = resolve_project(&manifest).unwrap();
        let told: Vec<String> = program
            .errors
            .iter()
            .map(byard_compiler::CompileError::headline)
            .collect();
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(
            told[0].contains("`base`")
                && told[0].contains("[package]")
                && told[0].contains("`2099`"),
            "{told:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Index values are untrusted: whatever they hold, the cache entry is one
    /// directory directly under the registry cache, named by a full-width
    /// hash, and distinct tuples never share it.
    #[test]
    fn a_registry_cache_path_cannot_leave_the_cache() {
        let base = cache_dir().join("registry");
        let hostile = registry_cache_path("../../etc", "1/../../2", "sha256:../../../x");
        assert_eq!(hostile.parent(), Some(base.as_path()));
        let name = hostile.file_name().unwrap().to_str().unwrap();
        assert_eq!(name.len(), 64);
        assert!(name.chars().all(|c| c.is_ascii_hexdigit()), "{name}");
        assert_ne!(
            registry_cache_path("ab", "c", "x"),
            registry_cache_path("a", "bc", "x"),
            "fields are separated in the key"
        );
    }

    /// A response is read up to the cap and refused past it, whatever the
    /// server claimed it would send.
    #[test]
    fn a_response_past_the_cap_is_refused() {
        let cap = 4 * 1024 * 1024;
        let exact = vec![7u8; usize::try_from(cap).unwrap()];
        assert_eq!(
            read_capped(exact.as_slice(), cap).unwrap().len(),
            exact.len()
        );
        let over = vec![7u8; exact.len() + 1];
        let err = read_capped(over.as_slice(), cap).unwrap_err();
        assert!(err.contains("larger than 4 MiB"), "{err}");
    }

    /// A file the index names must be inside the registry, from a
    /// directory or a server.
    #[test]
    fn a_registry_read_cannot_leave_the_registry() {
        let dir = Registry::Dir(std::env::temp_dir());
        let web = Registry::Http("http://127.0.0.1:9".to_string());
        for rel in [
            "../secret",
            "/etc/hosts",
            "a/../../b",
            "http://elsewhere/x.tar.gz",
        ] {
            for registry in [&dir, &web] {
                let err = registry.read(rel).unwrap_err();
                assert!(matches!(err, ProjectError::Fetch { .. }), "{rel}: {err:?}");
                assert!(err.to_string().contains("outside it"), "{rel}: {err}");
            }
        }
    }

    /// A package's seed image is one of its assets: published with it and
    /// covered by its checksum, so a theme that works from a path still
    /// works once the package is installed from a registry.
    #[test]
    fn a_package_seed_image_is_published_and_pinned() {
        let dir = std::env::temp_dir().join(format!("byard-seedasset-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("art")).unwrap();
        std::fs::write(
            dir.join("byard.toml"),
            "[package]\nname = \"brand\"\nversion = \"0.1.0\"\n\n\
             [theme]\nseed = { image = \"art/logo.png\" }\n",
        )
        .unwrap();
        std::fs::write(dir.join("art/logo.png"), b"one").unwrap();
        let assets = declared_assets(&dir).unwrap();
        assert_eq!(assets.len(), 1);
        assert_eq!(assets[0].0, "art/logo.png");
        assert!(
            publishable_files(&dir)
                .unwrap()
                .iter()
                .any(|(rel, _)| rel == "art/logo.png"),
            "published"
        );
        let before = package_checksum(&dir).unwrap();
        std::fs::write(dir.join("art/logo.png"), b"two").unwrap();
        assert_ne!(
            package_checksum(&dir).unwrap(),
            before,
            "pinned by the checksum"
        );

        std::fs::write(
            dir.join("byard.toml"),
            "[package]\nname = \"brand\"\nversion = \"0.1.0\"\n\n\
             [theme]\nseed = { image = \"../logo.png\" }\n",
        )
        .unwrap();
        let err = declared_assets(&dir).unwrap_err();
        assert!(matches!(err, ProjectError::Manifest { .. }), "{err:?}");
        assert!(err.to_string().contains("outside the package"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lockfile_round_trips() {
        let dir = std::env::temp_dir().join(format!("byard-lock-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let lock = Lockfile {
            packages: vec![
                LockedPackage {
                    name: "material".into(),
                    source: "git+https://example.com/mat#tag=v1".into(),
                    commit: "abc123".into(),
                    version: String::new(),
                    checksum: "sha256:00ff".into(),
                },
                LockedPackage {
                    name: "weather".into(),
                    source: "registry+https://reg.example#weather".into(),
                    commit: String::new(),
                    version: "0.2.3".into(),
                    checksum: "sha256:11ee".into(),
                },
            ],
        };
        lock.write(&dir).unwrap();
        let read = Lockfile::read(&dir).unwrap().unwrap();
        assert_eq!(read.packages, lock.packages);

        // A lock from before version requirements kept the version in the
        // source; it still reads as the same pin.
        std::fs::write(
            dir.join("byard.lock"),
            "version = 1\n\n[[package]]\nname = \"brand\"\n\
             source = \"registry+../registry#brand@0.1.0\"\nchecksum = \"sha256:22dd\"\n",
        )
        .unwrap();
        let old = Lockfile::read(&dir).unwrap().unwrap();
        assert_eq!(old.packages[0].version, "0.1.0");
        assert_eq!(old.packages[0].source, "registry+../registry#brand");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An icon font is declared as a table (`{ path = "…", icons = true }`).
    /// `publish` and the checksum read it as the manifest does: the file is
    /// published and hashed, not refused.
    #[test]
    fn a_font_declared_as_a_table_is_published_and_hashed() {
        let dir = std::env::temp_dir().join(format!("byard-font-table-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("fonts")).unwrap();
        std::fs::write(
            dir.join("byard.toml"),
            "[package]\nname = \"kit\"\nversion = \"0.1.0\"\n\n[assets.fonts]\n\
             symbols = { path = \"fonts/Icons.ttf\", icons = true }\ntext = \"fonts/Text.ttf\"\n",
        )
        .unwrap();
        std::fs::write(dir.join("src/a.byd"), "View A() { Box {} }\n").unwrap();
        std::fs::write(dir.join("fonts/Icons.ttf"), b"icons").unwrap();
        std::fs::write(dir.join("fonts/Text.ttf"), b"text").unwrap();
        // The fonts' licences sit beside them, and a stray file does not go.
        std::fs::write(dir.join("fonts/OFL-Text.txt"), b"ofl").unwrap();
        std::fs::write(dir.join("fonts/LICENSE-Icons"), b"apache").unwrap();
        std::fs::write(dir.join("fonts/notes.txt"), b"mine").unwrap();
        let hashed = package_checksum(&dir).unwrap();

        let files: Vec<String> = publishable_files(&dir)
            .unwrap()
            .into_iter()
            .map(|(rel, _)| rel)
            .collect();
        assert!(files.contains(&"fonts/Icons.ttf".to_string()), "{files:?}");
        assert!(files.contains(&"fonts/Text.ttf".to_string()), "{files:?}");
        assert!(
            files.contains(&"fonts/OFL-Text.txt".to_string()),
            "{files:?}"
        );
        assert!(
            files.contains(&"fonts/LICENSE-Icons".to_string()),
            "{files:?}"
        );
        assert!(!files.contains(&"fonts/notes.txt".to_string()), "{files:?}");

        // A licence is shipped, not pinned: changing one keeps the checksum.
        std::fs::write(dir.join("fonts/OFL-Text.txt"), b"ofl, reworded").unwrap();
        assert_eq!(hashed, package_checksum(&dir).unwrap());

        // The icon font is part of what the checksum pins.
        let before = package_checksum(&dir).unwrap();
        std::fs::write(dir.join("fonts/Icons.ttf"), b"other icons").unwrap();
        assert_ne!(before, package_checksum(&dir).unwrap());

        // A table without a `path` is still refused, with what to write.
        std::fs::write(
            dir.join("byard.toml"),
            "[package]\nname = \"kit\"\nversion = \"0.1.0\"\n\n[assets.fonts]\n\
             symbols = { icons = true }\n",
        )
        .unwrap();
        let err = publishable_files(&dir).unwrap_err().to_string();
        assert!(err.contains("a table with a `path`"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A lockfile written before packages could ship assets must still match
    /// the packages it pinned: a package that declares no assets hashes to
    /// exactly what it always did. The expected value was computed from the
    /// documented algorithm (path, NUL, little-endian length, bytes, in path
    /// order) independently of this code, and checked against it before the
    /// algorithm learned about assets.
    #[test]
    fn an_asset_free_package_hashes_as_it_always_did() {
        let dir = std::env::temp_dir().join(format!("byard-hash-legacy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("byard.toml"),
            "[package]\nname = \"kit\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        std::fs::write(dir.join("src/a.byd"), "View A() { Box {} }\n").unwrap();
        assert_eq!(
            package_checksum(&dir).unwrap(),
            "sha256:dd130c6b14c3ba2be36f02204ec479a1d3efb94d0574d8ff5b31fcce4c884956"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
