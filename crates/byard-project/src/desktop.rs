//! `[desktop]` in `byard.toml` (RFC-0083 §3): the services a project uses, and
//! what each may reach.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use byard_compiler::resolve::{Controllers, Injected, ROOT_PACKAGE};
use byard_compiler::util::closest_match;
use byard_compiler::{CompileError, Span};
use byard_core::bridge::contract::{Descriptor, Interface};

use crate::manifest::Dependency;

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
}

/// What services offer, one descriptor each.
pub type Services = &'static [&'static Descriptor];

static LINKED: OnceLock<Services> = OnceLock::new();

/// Tells this process which services it links, by what each offers. What a
/// program links does not change as it runs, so the first word is the last, as
/// it is with a native view's.
pub fn link(services: Services) {
    let _ = LINKED.set(services);
}

/// The services this process links, once it has said so.
#[must_use]
pub fn linked() -> Option<Services> {
    LINKED.get().copied()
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
        &["services", "processes", "files", "sockets"],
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
                "byard.toml: {section} says what `{service}` may reach, and `[desktop] services` \
                 does not name it: add `\"{service}\"` there, or take the table out"
            ));
        }
        Ok(Some((narrowed, section)))
    };
    let processes = narrow("processes", "Processes", &["allow"])?;
    let files = narrow("files", "Files", &["read", "write"])?;
    let sockets = narrow("sockets", "Sockets", &["allow"])?;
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
    /// The services each package has: the project under [`ROOT_PACKAGE`].
    services: BTreeMap<String, BTreeSet<String>>,
    /// The controllers of its own each package describes.
    own: BTreeMap<String, BTreeSet<String>>,
}

impl Grants {
    /// The grants of a program whose project has `declared`. `lines` are the
    /// dependencies of every package that has any, the project's first.
    pub fn new(declared: &[String], lines: &[(&str, Vec<Dependency>)]) -> Self {
        let own = declared.iter().map(|name| String::from(name.as_str()));
        let mut services = BTreeMap::from([(String::from(ROOT_PACKAGE), own.collect())]);
        // A package has what a line gives it out of what whoever wrote the line
        // has. Lines go from a package to those it uses and never around, so
        // this ends, after as many turns as the longest way down.
        loop {
            let mut more = false;
            for (dependent, dependencies) in lines {
                for line in dependencies {
                    let given: Vec<String> = {
                        let has: Option<&BTreeSet<String>> = services.get(*dependent);
                        line.services
                            .iter()
                            .filter(|name| has.is_some_and(|has| has.contains(*name)))
                            .map(|name| String::from(name.as_str()))
                            .collect()
                    };
                    if given.is_empty() {
                        continue;
                    }
                    let to = services
                        .entry(String::from(line.name.as_str()))
                        .or_default();
                    for name in given {
                        more |= to.insert(name);
                    }
                }
            }
            if !more {
                return Self {
                    services,
                    own: BTreeMap::new(),
                };
            }
        }
    }

    /// Adds to `described`, the controllers `package` has of its own, the
    /// services it was given.
    pub fn describe(&mut self, package: &str, described: &mut Controllers) {
        let own = described.keys().map(|name| String::from(name.as_str()));
        self.own.insert(package.into(), own.collect());
        for name in self.services.get(package).into_iter().flatten() {
            if let Some(Ok(offered)) = service(name).map(Interface::of) {
                described
                    .entry(String::from(name.as_str()))
                    .or_insert(offered);
            }
        }
    }

    fn has(&self, package: &str, name: &str) -> bool {
        let named = |all: &BTreeMap<String, BTreeSet<String>>| {
            all.get(package).is_some_and(|names| names.contains(name))
        };
        named(&self.services) || named(&self.own)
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
        let mut in_manifest = |message| {
            errors.push(CompileError::Project {
                span: Span::new(0, 0),
                message,
            });
        };
        let Some(linked) = linked() else {
            if !declared.is_empty() {
                in_manifest(String::from(
                    "byard.toml: [desktop] names services, and this program links none: add \
                     `.with(byard_desktop::services())` to the `App`",
                ));
            }
            return errors;
        };
        let known = || linked.iter().map(|service| service.name);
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
        for (package, own) in &self.grants.own {
            for name in declared.iter().filter(|name| own.contains(*name)) {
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
