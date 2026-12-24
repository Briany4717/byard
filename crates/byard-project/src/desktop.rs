//! `[desktop]` in `byard.toml` (RFC-0083 §3): the services a project uses, and
//! what each may reach.

use std::sync::OnceLock;

use byard_compiler::resolve::{Controllers, Injected, ROOT_PACKAGE};
use byard_compiler::util::closest_match;
use byard_compiler::{CompileError, Span};
use byard_core::bridge::contract::{Descriptor, Interface};

use crate::deps::FsProvider;
use crate::manifest::Dependency;

mod notifications;

pub use notifications::NotificationsConfig;

/// The `[desktop]` table.
///
/// ```toml
/// [desktop]
/// services = ["Clock", "Files", "Processes"]
///
/// [desktop.processes]
/// allow = ["checkupdates", "/usr/bin/grim"]
///
/// [desktop.files]
/// read = ["~/.config/desk/**"]
/// write = ["~/.config/desk/state.json"]
///
/// [desktop.sockets]
/// allow = ["$XDG_RUNTIME_DIR/my-daemon.sock"]
///
/// [desktop.notifications]
/// timeout = "5s"
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DesktopConfig {
    /// The services the program's views may inject.
    pub services: Vec<String>,
    /// `[desktop.processes] allow`: the programs `Processes` may start.
    pub programs: Vec<String>,
    /// `[desktop.files] read`: what `Files` may read.
    pub read: Vec<String>,
    /// `[desktop.files] write`: what `Files` may write.
    pub write: Vec<String>,
    /// `[desktop.sockets] allow`: the sockets `Sockets` may open.
    pub sockets: Vec<String>,
    /// `[desktop.notifications]`: how `Notifications` treats them.
    pub notifications: NotificationsConfig,
    /// `[desktop.media] remote_art`: whether `Media` may fetch `https://` cover art.
    pub media_remote_art: bool,
}

/// What services offer, one descriptor each.
pub type Services = &'static [&'static Descriptor];

/// What a program that links services adds to the reading of a project.
///
/// Behind pointers that [`link`] alone sets: every app reads a project, and one
/// that links no service carries nothing of what they do.
pub(crate) struct Linked {
    services: Services,
    /// Adds to the controllers of a package the services it was given.
    pub describe: fn(&mut FsProvider, &str, &mut Controllers),
    /// What is wrong with the services the manifests name and the views inject.
    pub check: fn(&FsProvider, &[Injected<'_>]) -> Vec<CompileError>,
}

static LINKED: OnceLock<Linked> = OnceLock::new();

/// Tells this process which services it links, by what each offers. What a
/// program links does not change as it runs, so the first word is the last, as
/// it is with a native view's.
pub fn link(services: Services) {
    let _ = LINKED.set(Linked {
        services,
        describe: FsProvider::describe_services,
        check: FsProvider::check_linked_services,
    });
}

/// What this process does of the services it links, once it has said so.
pub(crate) fn linking() -> Option<&'static Linked> {
    LINKED.get()
}

/// The services this process links, once it has said so.
#[must_use]
pub fn linked() -> Option<Services> {
    linking().map(|linked| linked.services)
}

/// What the service `name` offers, when this process links it.
pub(crate) fn service(name: &str) -> Option<&'static Descriptor> {
    linked()?.iter().copied().find(|s| s.name == name)
}

/// Reads the `[desktop]` table of a manifest, when it has one.
pub(crate) fn parse(manifest: &toml::Table) -> Result<Option<DesktopConfig>, String> {
    let Some(table) = manifest.get("desktop") else {
        return Ok(None);
    };
    let Some(table) = table.as_table() else {
        return Err("byard.toml: [desktop] is a table, with `services`".into());
    };
    crate::manifest::reject_unknown_keys(
        table,
        "[desktop]",
        &[
            "services",
            "processes",
            "files",
            "sockets",
            "notifications",
            "media",
        ],
    )?;
    let mut config = DesktopConfig {
        services: texts(table, "[desktop]", "services", "[\"Clock\", \"Files\"]")?,
        ..DesktopConfig::default()
    };
    let narrow = |name: &str, service: &str, keys: &[&str]| {
        let section = format!("[desktop.{name}]");
        let Some(narrowed) = table.get(name) else {
            return Ok(None);
        };
        let Some(narrowed) = narrowed.as_table() else {
            return Err(format!("byard.toml: {section} is a table"));
        };
        crate::manifest::reject_unknown_keys(narrowed, &section, keys)?;
        if !config.services.iter().any(|named| named == service) {
            return Err(format!(
                "byard.toml: {section} is about `{service}`, and `[desktop] services` does not \
                 name it: add `\"{service}\"` there, or take the table out"
            ));
        }
        Ok(Some((narrowed, section)))
    };
    let processes = narrow("processes", "Processes", &["allow"])?;
    let files = narrow("files", "Files", &["read", "write"])?;
    let sockets = narrow("sockets", "Sockets", &["allow"])?;
    let notifications = narrow("notifications", "Notifications", &NotificationsConfig::KEYS)?;
    let media = narrow("media", "Media", &["remote_art"])?;
    if let Some((table, section)) = processes {
        config.programs = texts(table, &section, "allow", "[\"checkupdates\"]")?;
    }
    if let Some((table, section)) = files {
        config.read = texts(table, &section, "read", "[\"~/.config/desk/**\"]")?;
        config.write = texts(table, &section, "write", "[\"state.json\"]")?;
    }
    if let Some((table, section)) = sockets {
        config.sockets = texts(table, &section, "allow", "[\"$XDG_RUNTIME_DIR/a.sock\"]")?;
    }
    if let Some((table, _)) = notifications {
        config.notifications = NotificationsConfig::read(table)?;
    }
    if let Some((table, section)) = media
        && let Some(value) = table.get("remote_art")
    {
        let Some(allow) = value.as_bool() else {
            return Err(format!(
                "byard.toml: {section}: `remote_art` is a boolean, as in `remote_art = true`"
            ));
        };
        config.media_remote_art = allow;
    }
    Ok(Some(config))
}

/// The list of texts `key` is, which may not be there.
fn texts(
    table: &toml::Table,
    section: &str,
    key: &str,
    example: &str,
) -> Result<Vec<String>, String> {
    let Some(value) = table.get(key) else {
        return Ok(Vec::new());
    };
    let texts = value.as_array().and_then(|list| {
        list.iter()
            .map(|text| text.as_str().filter(|t| !t.is_empty()).map(String::from))
            .collect::<Option<Vec<_>>>()
    });
    texts.ok_or_else(|| {
        format!("byard.toml: {section}: `{key}` is a list of texts, as in `{key} = {example}`")
    })
}

/// The `services` of a line of `[dependencies]`: those the views of the package
/// may inject.
pub(crate) fn granted_by_line(spec: &toml::Table, package: &str) -> Result<Vec<String>, String> {
    let section = format!("dependency `{package}`");
    let services = texts(spec, &section, "services", "[\"Clock\"]")?;
    if services.iter().any(|name| name == "*") {
        return Err(format!(
            "byard.toml: {section}: `services` names each service the package may use, and \
             `\"*\"` is none: what a package can do is meant to be read here"
        ));
    }
    Ok(services)
}

/// What the packages of a program may inject, worked out once per resolution.
#[derive(Debug, Default)]
pub(crate) struct Grants {
    /// The services each package has, the project under [`ROOT_PACKAGE`].
    services: Vec<Named>,
    /// The controllers of its own each package describes.
    own: Vec<Named>,
}

/// A package, and the name of something it has. A list of these is looked
/// through from its start: a program has a handful, and only a project that
/// uses services has any.
type Named = (String, String);

fn has(all: &[Named], package: &str, name: &str) -> bool {
    all.iter().any(|(p, n)| p == package && n == name)
}

fn named(package: &str, name: &str) -> Named {
    (package.into(), name.into())
}

impl Grants {
    /// The grants of a program whose project has `declared`. `lines` are the
    /// dependencies of every package that has any, the project's first.
    pub fn new(declared: &[String], lines: &[(&str, Vec<Dependency>)]) -> Self {
        let own = declared.iter().map(|name| named(ROOT_PACKAGE, name));
        let mut services: Vec<Named> = own.collect();
        // A package has what a line gives it out of what whoever wrote the line
        // has. Lines go from a package to those it uses and never around, so
        // this ends, after as many turns as the longest way down.
        loop {
            let known = services.len();
            for (dependent, dependencies) in lines {
                for line in dependencies {
                    for name in &line.services {
                        if has(&services, dependent, name) && !has(&services, &line.name, name) {
                            services.push(named(&line.name, name));
                        }
                    }
                }
            }
            if services.len() == known {
                return Self {
                    services,
                    own: Vec::new(),
                };
            }
        }
    }

    /// Adds to `described`, the controllers `package` has of its own, the
    /// services it was given.
    pub fn describe(&mut self, package: &str, described: &mut Controllers) {
        self.own
            .extend(described.keys().map(|name| named(package, name)));
        for (_, name) in self.services.iter().filter(|(to, _)| to == package) {
            if let Some(Ok(offered)) = service(name).map(Interface::of) {
                described
                    .entry(String::from(name.as_str()))
                    .or_insert(offered);
            }
        }
    }

    fn has(&self, package: &str, name: &str) -> bool {
        has(&self.services, package, name) || has(&self.own, package, name)
    }
}

/// What a check of the services needs to know of the project.
pub(crate) struct Project<'a> {
    pub desktop: Option<&'a DesktopConfig>,
    /// Whether it may have controllers no file describes.
    pub has_rust: bool,
    pub grants: &'a Grants,
    /// The dependencies of every package that has any, the project's first.
    pub lines: &'a [(&'a str, Vec<Dependency>)],
}

impl Project<'_> {
    /// What is wrong with the services the manifests name and the views
    /// inject.
    pub fn check(&self, injected: &[Injected<'_>]) -> Vec<CompileError> {
        let declared = self.desktop.map_or(&[][..], |desktop| &desktop.services);
        let mut errors = Vec::new();
        let mut in_manifest = |message| errors.push(manifest_error(message));
        let known = || linked().into_iter().flatten().map(|service| service.name);
        for name in declared.iter().filter(|name| service(name).is_none()) {
            in_manifest(match closest_match(name, known()) {
                Some(near) => format!(
                    "byard.toml: [desktop] `services`: there is no service `{name}`; did you mean \
                     `{near}`?"
                ),
                None => format!(
                    "byard.toml: [desktop] `services`: there is no service `{name}` in this \
                     version; there are {}",
                    listed(known())
                ),
            });
        }
        let given = self
            .lines
            .iter()
            .filter(|(package, _)| *package == ROOT_PACKAGE);
        for line in given.flat_map(|(_, lines)| lines) {
            for name in line.services.iter().filter(|name| !declared.contains(name)) {
                in_manifest(format!(
                    "byard.toml: dependency `{}`: `services` gives it `{name}`, which the project \
                     does not have: under `[desktop]`, write `services = {}`",
                    line.name,
                    with(declared, name),
                ));
            }
        }
        let own = self.grants.own.iter();
        for (package, name) in own.filter(|(_, name)| declared.contains(name)) {
            errors.push(CompileError::ServiceNameTaken {
                span: Span::new(0, 0),
                name: String::from(name.as_str()),
                by: if package == ROOT_PACKAGE {
                    format!("controllers/{name}.json")
                } else {
                    format!("a controller of the package `{package}`")
                },
            });
        }
        errors.extend(injected.iter().filter_map(|inject| self.undeclared(inject)));
        errors
    }

    /// The error of an `inject` of a service its package does not have.
    fn undeclared(&self, inject: &Injected<'_>) -> Option<CompileError> {
        let Injected {
            package,
            name,
            span,
        } = *inject;
        if service(name).is_none() || self.grants.has(package, name) {
            return None;
        }
        // It may be the app's own, that nothing described: the check says so
        // as it does of any other.
        if self.desktop.is_none() && self.has_rust {
            return None;
        }
        let declared = self.desktop.map_or(&[][..], |desktop| &desktop.services);
        let declare = || {
            format!(
                "under `[desktop]` in byard.toml, write `services = {}`",
                with(declared, name)
            )
        };
        let help = if package == ROOT_PACKAGE {
            declare()
        } else {
            self.grant(package, name, declare)
        };
        Some(CompileError::ServiceNotDeclared {
            span,
            name: name.into(),
            package: (package != ROOT_PACKAGE).then(|| package.into()),
            help,
        })
    }

    /// The line that would give `package` the service `name`.
    fn grant(&self, package: &str, name: &str, declare: impl Fn() -> String) -> String {
        let users = || {
            self.lines.iter().filter_map(|(dependent, lines)| {
                let line = lines.iter().find(|line| line.name == package)?;
                Some((*dependent, line))
            })
        };
        let able = users().find(|(dependent, _)| self.grants.has(dependent, name));
        let Some((dependent, line)) = able.or_else(|| users().next()) else {
            return declare();
        };
        let place = if dependent == ROOT_PACKAGE {
            String::from("byard.toml")
        } else {
            format!("the byard.toml of `{dependent}`")
        };
        let add = format!(
            "in `[dependencies]` of {place}, add `services = {}` to the line of `{package}`",
            with(&line.services, name)
        );
        if self.grants.has(ROOT_PACKAGE, name) {
            add
        } else {
            format!("{}, and {add}", declare())
        }
    }
}

/// What is wrong with a project that has `desktop`, in a program that links no
/// service.
pub(crate) fn check_unlinked(desktop: Option<&DesktopConfig>) -> Vec<CompileError> {
    match desktop {
        Some(desktop) if !desktop.services.is_empty() => vec![manifest_error(String::from(
            "byard.toml: [desktop] names services, and this program links none: add \
             `.with(byard_desktop::services())` to the `App`",
        ))],
        _ => Vec::new(),
    }
}

/// What is wrong with a manifest, which is no place in a view.
fn manifest_error(message: String) -> CompileError {
    CompileError::Project {
        span: Span::new(0, 0),
        message,
    }
}

/// `names` and `name`, as the manifest writes a list.
fn with(names: &[String], name: &str) -> String {
    let mut all: Vec<&str> = names.iter().map(String::as_str).collect();
    if !all.contains(&name) {
        all.push(name);
    }
    format!("{all:?}")
}

/// `names` as a sentence lists them.
fn listed<'a>(names: impl Iterator<Item = &'a str>) -> String {
    let names: Vec<String> = names.map(|name| format!("`{name}`")).collect();
    names.join(", ")
}

#[cfg(test)]
mod tests;
