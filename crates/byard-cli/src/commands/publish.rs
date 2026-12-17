//! `byard publish`, write a package into a registry (RFC-0008 D-H).
//!
//! A publish is a deterministic archive of exactly what a package is made of
//! (its manifest, its sources, its declared assets, and a README and licence
//! when present) plus one line in the registry's `index.toml` naming the
//! archive, its hash, and the package checksum a lockfile pins. Nothing about
//! resolution changes: a registry source is fetched, verified against that
//! checksum and cached, and from there it is a package like any other.
//!
//! Versions are immutable. Publishing the same content again is a no-op;
//! publishing different content under a version that exists is an error.

use std::path::{Path, PathBuf};

use crate::deps::{
    IndexDep, IndexEntry, RegistryIndex, package_checksum, publishable_files, sha256_tag,
};
use crate::manifest::{DepSource, RegistryLocation, parse_dependencies};
use crate::style;

/// What `byard publish` was asked to do.
pub struct PublishArgs<'a> {
    /// The package directory; the current directory when absent.
    pub package: Option<&'a Path>,
    /// The registry directory; `BYARD_REGISTRY` when absent.
    pub registry: Option<&'a Path>,
}

pub fn run(args: &PublishArgs<'_>) -> Result<(), String> {
    let started = std::time::Instant::now();
    let root = match args.package {
        Some(p) => p.to_path_buf(),
        None => std::env::current_dir().map_err(|e| e.to_string())?,
    };
    let registry = match args.registry {
        Some(r) => r.to_path_buf(),
        None => std::env::var_os("BYARD_REGISTRY")
            .map(PathBuf::from)
            .ok_or(
                "no registry to publish to\nhint: pass `--registry <dir>` or set BYARD_REGISTRY",
            )?,
    };
    check_package(&root)?;
    let published = publish(&root, &registry)?;
    style::ok(
        &format!(
            "{}@{} -> {} ({})",
            published.name,
            published.version,
            registry.join(&published.archive).display(),
            published.checksum
        ),
        Some(started.elapsed()),
    );
    Ok(())
}

/// Runs `byard check` on the package at `root` and refuses when it has
/// errors, printing them as `check` does: a package that fails its own check
/// is one nobody can use, and a published version is immutable.
fn check_package(root: &Path) -> Result<(), String> {
    let manifest = crate::manifest::Manifest::discover(Some(root)).map_err(|e| e.to_string())?;
    let (program, _provider) =
        crate::deps::resolve_project(&manifest).map_err(|e| e.to_string())?;
    let diagnostics = crate::commands::check::check_program_with_theme(
        &program,
        manifest.theme,
        &manifest.project_root,
    );
    if !diagnostics.is_empty() {
        crate::commands::check::print_diagnostics(&diagnostics, &program.source_map, false);
    }
    let n = diagnostics.iter().filter(|d| !d.is_warning()).count();
    if n == 0 {
        return Ok(());
    }
    style::err(&format!(
        "{n} error{}; nothing published (fix them, `byard check` shows the same)",
        if n == 1 { "" } else { "s" }
    ));
    Err(String::new())
}

/// Publishes the package at `root` into `registry`, returning its index entry.
pub fn publish(root: &Path, registry: &Path) -> Result<IndexEntry, String> {
    let manifest_path = root.join("byard.toml");
    let src = std::fs::read_to_string(&manifest_path)
        .map_err(|e| format!("{}: {e}", manifest_path.display()))?;
    let table: toml::Table = src
        .parse()
        .map_err(|e: toml::de::Error| format!("{}: {e}", manifest_path.display()))?;
    let package = table
        .get("package")
        .and_then(toml::Value::as_table)
        .ok_or("byard.toml: only a package can be published, and this has no [package] table")?;
    let field = |key: &str| {
        package
            .get(key)
            .and_then(toml::Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| format!("byard.toml: [package] needs `{key}` to be published"))
    };
    let (name, version) = (field("name")?, field("version")?);

    let files = publishable_files(root)
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|(rel, path)| {
            std::fs::read(&path)
                .map(|bytes| (rel, bytes))
                .map_err(|e| format!("{}: {e}", path.display()))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let dependencies = published_dependencies(&table, root, registry)?;
    let archive = crate::archive::pack(&files).map_err(|e| e.to_string())?;
    let entry = IndexEntry {
        dependencies: Some(dependencies),
        archive: format!("{name}/{version}.tar.gz"),
        archive_sha256: sha256_tag(&archive),
        checksum: package_checksum(root).map_err(|e| e.to_string())?,
        name,
        version,
    };

    let mut index = RegistryIndex::read(registry).map_err(|e| e.to_string())?;
    if let Some(existing) = index.get(&entry.name, &entry.version) {
        if existing.checksum == entry.checksum {
            return Ok(existing.clone());
        }
        return Err(format!(
            "`{}@{}` is already published with different content; versions are immutable\n\
             hint: bump `version` in [package]",
            entry.name, entry.version
        ));
    }
    let archive_path = registry.join(&entry.archive);
    if let Some(parent) = archive_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    std::fs::write(&archive_path, &archive)
        .map_err(|e| format!("{}: {e}", archive_path.display()))?;
    index.entries.push(entry.clone());
    index.write(registry).map_err(|e| e.to_string())?;
    Ok(entry)
}

/// What the index records a published version as depending on, so `byard
/// get` can solve without downloading it (RFC-0008 D-K).
///
/// Only registry packages: a path or a git checkout means nothing to whoever
/// installs this from the registry. A dependency in the registry being
/// published to is recorded without a location, "this registry", which stays
/// true wherever the registry is served from; one elsewhere must be a URL,
/// since a directory on the publisher's disk is nowhere for anyone else.
fn published_dependencies(
    table: &toml::Table,
    root: &Path,
    registry: &Path,
) -> Result<Vec<IndexDep>, String> {
    let Some(deps) = table.get("dependencies") else {
        return Ok(Vec::new());
    };
    // The registry may not exist yet on a first publish; created here so it
    // has a concrete path to compare against. A dependency directory that
    // does not exist is then never mistaken for it.
    std::fs::create_dir_all(registry).map_err(|e| format!("{}: {e}", registry.display()))?;
    let target = registry
        .canonicalize()
        .map_err(|e| format!("{}: {e}", registry.display()))?;
    parse_dependencies(deps, &root.join("byard.toml"))
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|dep| match dep.source {
            DepSource::Registry {
                registry: at,
                version,
            } => Ok(IndexDep {
                registry: match at {
                    RegistryLocation::Http(url) => Some(url),
                    RegistryLocation::Dir(rel)
                        if root.join(&rel).canonicalize().ok().as_ref() == Some(&target) =>
                    {
                        None
                    }
                    RegistryLocation::Dir(rel) => {
                        return Err(format!(
                            "dependency `{}` comes from the registry directory `{}`, which is not \
                             the one being published to; a published package can name another \
                             registry only by its URL",
                            dep.name,
                            rel.display()
                        ));
                    }
                },
                name: dep.name,
                version,
            }),
            _ => Err(format!(
                "dependency `{}` is a path or git dependency; a published package can depend \
                 only on registry packages, since nobody installing it has that path or checkout",
                dep.name
            )),
        })
        .collect()
}
