//! The files a name can be declared in or used from, and what each name of
//! them stands for.
//!
//! A project is one namespace: a view, a function, a constant, a type or an
//! enum declared in any of its files is seen from all of them. A package it
//! depends on is another namespace, reached through `use`: `m.Card` after
//! `use material as m`, or `Card` after `use material.{Card}`. A workspace
//! holds the project's files and those of every package it reaches, each
//! with the namespace of its package, so that a name written in any of them
//! resolves to one [`GlobalKey`] whichever file it is asked about from.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use byard_compiler::Symbol;
use byard_compiler::diagnostics::Span;
use byard_compiler::parser::ast::{EnumDecl, FnDecl, ViewDecl};
use byard_compiler::parser::{ParsedFile, parse};
use lsp_types::{Location, Uri};

use crate::semantic::index::{BindingId, BindingKind, FileIndex, Name, Occurrence, Target};
use crate::state::document::Document;
use crate::syntax::line_index::LineIndex;
use crate::syntax::tokens::Tokens;

/// A package of the workspace, by its place in it. The project being edited
/// is [`PackageId::ROOT`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PackageId(pub u32);

impl PackageId {
    /// The project the edited file belongs to.
    pub const ROOT: Self = Self(0);
}

/// What kind of declaration a [`GlobalKey`] names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GlobalKind {
    /// `View Name(…)`.
    View,
    /// A top-level `fn`.
    Function,
    /// A top-level `let`.
    Constant,
    /// A `type`, a `context` or a `store`.
    Type,
    /// An `enum`.
    Enum,
    /// A case of an enum: the key's `name` is the enum, `member` the case.
    Case,
    /// A parameter of a view: `name` is the view, `member` the parameter.
    ViewParam,
    /// A parameter of a top-level function: `name` is the function.
    FnParam,
}

/// One declaration of the program, the same whichever file names it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GlobalKey {
    /// The package that declares it.
    pub package: PackageId,
    /// What it is.
    pub kind: GlobalKind,
    /// Its name, or the name of what it belongs to.
    pub name: Symbol,
    /// The case or the parameter, for a kind that belongs to another.
    pub member: Option<Symbol>,
}

impl GlobalKey {
    /// The name a use of it ends with.
    #[must_use]
    pub fn last(&self) -> &Symbol {
        self.member.as_ref().unwrap_or(&self.name)
    }
}

/// What a name written in a file stands for, once the project is known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolved {
    /// A binding of one file: a `var`, a `let`, a loop variable.
    Local {
        /// The file, by its place in the workspace.
        file: usize,
        /// The binding.
        binding: BindingId,
    },
    /// A declaration of the program.
    Global(GlobalKey),
}

/// A `.byd` file read from disk, parsed when something first asks for it.
#[derive(Debug)]
pub struct DiskFile {
    path: PathBuf,
    text: String,
    analysis: OnceLock<Option<Analysis>>,
}

/// What is read off a file's text: computed once, kept with the text.
#[derive(Debug)]
struct Analysis {
    uri: Uri,
    line_index: LineIndex,
    parsed: ParsedFile,
    tokens: Tokens,
    index: FileIndex,
}

impl DiskFile {
    /// A file at `path` whose text is `text`.
    #[must_use]
    pub fn new(path: PathBuf, text: String) -> Self {
        Self {
            path,
            text,
            analysis: OnceLock::new(),
        }
    }

    /// Where the file is.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The text read from disk.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The file parsed and indexed, or `None` when its path cannot be a URI.
    #[must_use]
    pub fn view(&self) -> Option<FileView<'_>> {
        let analysis = self
            .analysis
            .get_or_init(|| {
                let uri = uri_of(&self.path)?;
                let parsed = parse(&self.text);
                let tokens = Tokens::lex(&self.text);
                let index = FileIndex::build(&parsed, &tokens);
                Some(Analysis {
                    uri,
                    line_index: LineIndex::new(&self.text),
                    parsed,
                    tokens,
                    index,
                })
            })
            .as_ref()?;
        Some(FileView {
            uri: &analysis.uri,
            text: &self.text,
            line_index: &analysis.line_index,
            parsed: &analysis.parsed,
            tokens: &analysis.tokens,
            index: &analysis.index,
        })
    }
}

/// The `file:` URI of `path`.
#[must_use]
pub fn uri_of(path: &Path) -> Option<Uri> {
    url::Url::from_file_path(path).ok()?.as_str().parse().ok()
}

/// One file as every capability reads it, whether it is open in the editor
/// or only on disk.
#[derive(Clone, Copy)]
pub struct FileView<'a> {
    /// Its URI.
    pub uri: &'a Uri,
    /// Its text.
    pub text: &'a str,
    /// Lines of the text.
    pub line_index: &'a LineIndex,
    /// The syntax tree.
    pub parsed: &'a ParsedFile,
    /// The tokens.
    pub tokens: &'a Tokens,
    /// What its names stand for, as far as the file can say.
    pub index: &'a FileIndex,
}

impl FileView<'_> {
    /// Where `span` of this file is, for the client.
    #[must_use]
    pub fn location(&self, span: Span) -> Location {
        Location::new(
            self.uri.clone(),
            self.line_index.span_to_range(self.text, span),
        )
    }
}

/// Where a workspace file's text comes from.
#[derive(Debug)]
pub enum FileSource {
    /// A buffer open in the editor, which wins over the disk.
    Open(Arc<Document>),
    /// A file only on disk.
    Disk(Arc<DiskFile>),
}

impl FileSource {
    /// The file as the capabilities read it.
    #[must_use]
    pub fn view(&self) -> Option<FileView<'_>> {
        match self {
            Self::Open(doc) => Some(doc.view()),
            Self::Disk(file) => file.view(),
        }
    }
}

/// A package of the workspace as it is assembled: what it calls itself and
/// the packages its `[dependencies]` name.
#[derive(Debug, Default)]
pub struct PackageSpec {
    /// The name its own files may qualify its views with (`[package].name`),
    /// for a library.
    pub own_name: Option<Symbol>,
    /// Each dependency by the name `use` gives it.
    pub deps: Vec<(Symbol, PackageId)>,
}

/// Where one declaration is: a file of the workspace and its place in that
/// file's list of declarations of its kind.
#[derive(Debug, Clone, Copy)]
struct Site {
    file: usize,
    item: usize,
}

/// The top-level declarations of one package, by name.
#[derive(Debug, Default)]
struct Namespace {
    views: HashMap<Symbol, Site>,
    functions: HashMap<Symbol, Site>,
    constants: HashMap<Symbol, Site>,
    types: HashMap<Symbol, Site>,
    enums: HashMap<Symbol, Site>,
}

#[derive(Debug)]
struct Package {
    own_name: Option<Symbol>,
    deps: HashMap<Symbol, PackageId>,
    namespace: Namespace,
}

/// One file of the workspace.
#[derive(Debug)]
pub struct WorkspaceFile {
    /// The package it belongs to.
    pub package: PackageId,
    /// Its text.
    pub source: FileSource,
}

/// The files a name can be declared in or used from.
#[derive(Debug)]
pub struct Workspace {
    packages: Vec<Package>,
    files: Vec<WorkspaceFile>,
}

impl Workspace {
    /// A workspace of `packages`, the first being the project, and their
    /// `files`. A file whose package is not among `packages` is left out.
    #[must_use]
    pub fn new(packages: Vec<PackageSpec>, files: Vec<WorkspaceFile>) -> Self {
        let mut packages: Vec<Package> = packages
            .into_iter()
            .map(|spec| Package {
                own_name: spec.own_name,
                deps: spec.deps.into_iter().collect(),
                namespace: Namespace::default(),
            })
            .collect();
        let files: Vec<WorkspaceFile> = files
            .into_iter()
            .filter(|f| (f.package.0 as usize) < packages.len())
            .collect();
        for (at, file) in files.iter().enumerate() {
            let Some(view) = file.source.view() else {
                continue;
            };
            let namespace = &mut packages[file.package.0 as usize].namespace;
            let parsed = view.parsed;
            let site = |item| Site { file: at, item };
            for (item, decl) in parsed.views.iter().enumerate() {
                namespace
                    .views
                    .entry(decl.name.clone())
                    .or_insert(site(item));
            }
            for (item, decl) in parsed.fns.iter().enumerate() {
                namespace
                    .functions
                    .entry(decl.name.clone())
                    .or_insert(site(item));
            }
            for (item, decl) in parsed.consts.iter().enumerate() {
                namespace
                    .constants
                    .entry(decl.name.clone())
                    .or_insert(site(item));
            }
            for (item, decl) in parsed.records.iter().enumerate() {
                namespace
                    .types
                    .entry(decl.name.clone())
                    .or_insert(site(item));
            }
            for (item, decl) in parsed.enums.iter().enumerate() {
                namespace
                    .enums
                    .entry(decl.name.clone())
                    .or_insert(site(item));
            }
        }
        Self { packages, files }
    }

    /// Every file, the project's first.
    #[must_use]
    pub fn files(&self) -> &[WorkspaceFile] {
        &self.files
    }

    /// File number `file`, as the capabilities read it.
    #[must_use]
    pub fn view(&self, file: usize) -> Option<FileView<'_>> {
        self.files.get(file)?.source.view()
    }

    /// What the name written at `occurrence` of file `file` stands for.
    #[must_use]
    pub fn target(&self, file: usize, occurrence: &Occurrence) -> Option<Resolved> {
        match &occurrence.target {
            Target::Binding(binding) => Some(self.binding(file, *binding)),
            Target::Name(name) => self.resolve(file, name).map(Resolved::Global),
        }
    }

    /// A binding of file `file`, as one of the program's declarations when it
    /// is one: a parameter of a view or of a top-level function is named by
    /// the calls of it, in any file.
    fn binding(&self, file: usize, binding: BindingId) -> Resolved {
        let local = Resolved::Local { file, binding };
        let (Some(view), Some(entry)) = (self.view(file), self.files.get(file)) else {
            return local;
        };
        let bound = view.index.binding(binding);
        let kind = match &bound.kind {
            BindingKind::ViewParam(owner) => (GlobalKind::ViewParam, owner),
            BindingKind::FnParam(owner) => (GlobalKind::FnParam, owner),
            _ => return local,
        };
        Resolved::Global(GlobalKey {
            package: entry.package,
            kind: kind.0,
            name: kind.1.clone(),
            member: Some(bound.name.clone()),
        })
    }

    /// The declaration `name`, written in file `file`, stands for.
    #[must_use]
    pub fn resolve(&self, file: usize, name: &Name) -> Option<GlobalKey> {
        let entry = self.files.get(file)?;
        let view = entry.source.view()?;
        let scope = FileScope {
            workspace: self,
            package: entry.package,
            parsed: view.parsed,
        };
        scope.resolve(name)
    }

    /// The view `key` names, with the file that declares it.
    #[must_use]
    pub fn view_decl(&self, key: &GlobalKey) -> Option<(FileView<'_>, &ViewDecl)> {
        let site = self.package(key.package)?.namespace.views.get(&key.name)?;
        let file = self.view(site.file)?;
        Some((file, file.parsed.views.get(site.item)?))
    }

    /// The top-level function `key` names, with the file that declares it.
    #[must_use]
    pub fn fn_decl(&self, key: &GlobalKey) -> Option<(FileView<'_>, &FnDecl)> {
        let site = self
            .package(key.package)?
            .namespace
            .functions
            .get(&key.name)?;
        let file = self.view(site.file)?;
        Some((file, file.parsed.fns.get(site.item)?))
    }

    fn enum_decl(&self, package: PackageId, name: &Symbol) -> Option<&EnumDecl> {
        let site = self.package(package)?.namespace.enums.get(name)?;
        self.view(site.file)?.parsed.enums.get(site.item)
    }

    fn package(&self, id: PackageId) -> Option<&Package> {
        self.packages.get(id.0 as usize)
    }
}

/// What one file sees: its package's namespace and those its imports reach.
struct FileScope<'w> {
    workspace: &'w Workspace,
    package: PackageId,
    parsed: &'w ParsedFile,
}

impl FileScope<'_> {
    fn namespace(&self, package: PackageId) -> Option<&Namespace> {
        self.workspace.package(package).map(|p| &p.namespace)
    }

    /// The package a qualifier names: an import by its alias or its name, or
    /// the file's own package by the name it calls itself.
    fn qualifier(&self, qualifier: &Symbol) -> Option<PackageId> {
        let own = self.workspace.package(self.package)?;
        let imported = self.parsed.imports.iter().find(|import| {
            import.symbols.is_none()
                && import.alias.as_ref().unwrap_or(&import.package) == qualifier
        });
        match imported {
            Some(import) => own.deps.get(&import.package).copied(),
            None => (own.own_name.as_ref() == Some(qualifier)).then_some(self.package),
        }
    }

    /// The packages a selective import brings `name` from.
    fn imported<'s>(&'s self, name: &'s Symbol) -> impl Iterator<Item = PackageId> + 's {
        let deps = self.workspace.package(self.package).map(|p| &p.deps);
        self.parsed
            .imports
            .iter()
            .filter(move |import| {
                import
                    .symbols
                    .iter()
                    .flatten()
                    .any(|(symbol, _)| symbol == name)
            })
            .filter_map(move |import| deps?.get(&import.package).copied())
    }

    /// Where an unqualified `name` is declared: this package if it declares
    /// it, else the package a selective import brings it from.
    fn unqualified(
        &self,
        name: &Symbol,
        declares: impl Fn(&Namespace, &Symbol) -> bool,
    ) -> Option<PackageId> {
        if self
            .namespace(self.package)
            .is_some_and(|ns| declares(ns, name))
        {
            return Some(self.package);
        }
        self.imported(name)
            .find(|p| self.namespace(*p).is_some_and(|ns| declares(ns, name)))
    }

    fn key(package: PackageId, kind: GlobalKind, name: &Symbol) -> GlobalKey {
        GlobalKey {
            package,
            kind,
            name: name.clone(),
            member: None,
        }
    }

    /// A value of `package` named `name`: a function, a constant or an enum.
    fn value_in(&self, package: PackageId, name: &Symbol) -> Option<GlobalKey> {
        let ns = self.namespace(package)?;
        let kind = if ns.functions.contains_key(name) {
            GlobalKind::Function
        } else if ns.constants.contains_key(name) {
            GlobalKind::Constant
        } else if ns.enums.contains_key(name) {
            GlobalKind::Enum
        } else {
            return None;
        };
        Some(Self::key(package, kind, name))
    }

    /// A type of `package` named `name`: a `type` or an enum.
    fn type_in(&self, package: PackageId, name: &Symbol) -> Option<GlobalKey> {
        let ns = self.namespace(package)?;
        let kind = if ns.types.contains_key(name) {
            GlobalKind::Type
        } else if ns.enums.contains_key(name) {
            GlobalKind::Enum
        } else {
            return None;
        };
        Some(Self::key(package, kind, name))
    }

    fn view(&self, qualifier: Option<&Symbol>, name: &Symbol) -> Option<GlobalKey> {
        let package = match qualifier {
            Some(q) => self.qualifier(q)?,
            None => self.unqualified(name, |ns, n| ns.views.contains_key(n))?,
        };
        self.namespace(package)?
            .views
            .contains_key(name)
            .then(|| Self::key(package, GlobalKind::View, name))
    }

    fn function(&self, qualifier: Option<&Symbol>, name: &Symbol) -> Option<GlobalKey> {
        let package = match qualifier {
            Some(q) => self.qualifier(q)?,
            None => self.unqualified(name, |ns, n| ns.functions.contains_key(n))?,
        };
        self.namespace(package)?
            .functions
            .contains_key(name)
            .then(|| Self::key(package, GlobalKind::Function, name))
    }

    /// The case `case` of the enum `enum_key` names, if it has one.
    fn case(&self, enum_key: &GlobalKey, case: &Symbol) -> Option<GlobalKey> {
        if enum_key.kind != GlobalKind::Enum {
            return None;
        }
        let decl = self.workspace.enum_decl(enum_key.package, &enum_key.name)?;
        decl.cases
            .iter()
            .any(|(c, _)| c == case)
            .then(|| GlobalKey {
                package: enum_key.package,
                kind: GlobalKind::Case,
                name: enum_key.name.clone(),
                member: Some(case.clone()),
            })
    }

    /// The enum written `name` (or `qualifier.name`) in this file.
    fn enumeration(&self, qualifier: Option<&Symbol>, name: &Symbol) -> Option<GlobalKey> {
        let package = match qualifier {
            Some(q) => self.qualifier(q)?,
            None => self.unqualified(name, |ns, n| ns.enums.contains_key(n))?,
        };
        self.namespace(package)?
            .enums
            .contains_key(name)
            .then(|| Self::key(package, GlobalKind::Enum, name))
    }

    /// `.case` alone: the case of the one enum, of this package or of one it
    /// imports, that has a case so named. With two, the type at the place
    /// would decide, and that is the checker's to know: none is guessed.
    fn shorthand_case(&self, case: &Symbol) -> Option<GlobalKey> {
        let mut packages = vec![self.package];
        if let Some(own) = self.workspace.package(self.package) {
            for import in &self.parsed.imports {
                if let Some(id) = own.deps.get(&import.package) {
                    if !packages.contains(id) {
                        packages.push(*id);
                    }
                }
            }
        }
        let mut found = None;
        for package in packages {
            let Some(ns) = self.namespace(package) else {
                continue;
            };
            for name in ns.enums.keys() {
                let key = Self::key(package, GlobalKind::Enum, name);
                if let Some(case) = self.case(&key, case) {
                    if found.is_some() {
                        return None;
                    }
                    found = Some(case);
                }
            }
        }
        found
    }

    fn resolve(&self, name: &Name) -> Option<GlobalKey> {
        match name {
            Name::View { qualifier, name } => self.view(qualifier.as_ref(), name),
            Name::Value { name } => {
                let package = self.unqualified(name, |ns, n| {
                    ns.functions.contains_key(n)
                        || ns.constants.contains_key(n)
                        || ns.enums.contains_key(n)
                })?;
                self.value_in(package, name)
            }
            Name::Type { qualifier, name } => {
                let package = match qualifier {
                    Some(q) => self.qualifier(q)?,
                    None => self.unqualified(name, |ns, n| {
                        ns.types.contains_key(n) || ns.enums.contains_key(n)
                    })?,
                };
                self.type_in(package, name)
            }
            Name::Path { path, name } => match path.as_slice() {
                [head] => match self.qualifier(head) {
                    Some(package) => self
                        .value_in(package, name)
                        .or_else(|| self.type_in(package, name)),
                    None => self.case(&self.enumeration(None, head)?, name),
                },
                [head, enumeration] => {
                    let key = self.enumeration(Some(head), enumeration)?;
                    self.case(&key, name)
                }
                _ => None,
            },
            Name::Case { enum_name, name } => match enum_name {
                Some((qualifier, enumeration)) => {
                    let key = self.enumeration(qualifier.as_ref(), enumeration)?;
                    self.case(&key, name)
                }
                None => self.shorthand_case(name),
            },
            Name::ViewArg {
                qualifier,
                view,
                param,
            } => {
                let key = self.view(qualifier.as_ref(), view)?;
                let (_, decl) = self.workspace.view_decl(&key)?;
                decl.params
                    .iter()
                    .any(|p| p.name == *param)
                    .then(|| GlobalKey {
                        kind: GlobalKind::ViewParam,
                        member: Some(param.clone()),
                        ..key
                    })
            }
            Name::FnArg {
                qualifier,
                function,
                param,
            } => {
                let key = self.function(qualifier.as_ref(), function)?;
                let (_, decl) = self.workspace.fn_decl(&key)?;
                decl.params
                    .iter()
                    .any(|p| p.name == *param)
                    .then(|| GlobalKey {
                        kind: GlobalKind::FnParam,
                        member: Some(param.clone()),
                        ..key
                    })
            }
            Name::Import { package, name } => {
                let package = *self.workspace.package(self.package)?.deps.get(package)?;
                let ns = self.namespace(package)?;
                if ns.views.contains_key(name) {
                    return Some(Self::key(package, GlobalKind::View, name));
                }
                self.value_in(package, name)
                    .or_else(|| self.type_in(package, name))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file that need not exist: only its path's shape matters, and an
    /// absolute path is spelled differently on each system.
    fn disk(path: &str, text: &str) -> FileSource {
        FileSource::Disk(Arc::new(DiskFile::new(
            std::env::temp_dir().join(path),
            text.to_string(),
        )))
    }

    fn file(package: u32, path: &str, text: &str) -> WorkspaceFile {
        WorkspaceFile {
            package: PackageId(package),
            source: disk(path, text),
        }
    }

    /// The key of the name written at the first `needle` of file `at`.
    fn key_at(ws: &Workspace, at: usize, needle: &str) -> Option<GlobalKey> {
        let view = ws.view(at).unwrap();
        let offset = view.text.find(needle).unwrap();
        let occurrence = view.index.at(offset)?;
        match ws.target(at, occurrence)? {
            Resolved::Global(key) => Some(key),
            Resolved::Local { .. } => None,
        }
    }

    fn project() -> Workspace {
        Workspace::new(
            vec![
                PackageSpec {
                    own_name: None,
                    deps: vec![(Symbol::intern("material"), PackageId(1))],
                },
                PackageSpec {
                    own_name: Some(Symbol::intern("material")),
                    deps: Vec::new(),
                },
            ],
            vec![
                file(
                    0,
                    "p/main.byd",
                    "use material as m\nuse material.{Chip}\nView Main() {\n  Card(title: \"a\")\n  m.Button(\"b\")\n  Chip()\n  Text(\"{gap} {Tone.loud}\")\n}\n",
                ),
                file(
                    0,
                    "p/card.byd",
                    "let gap = 8\nenum Tone { quiet, loud }\nView Card(title: Str) { Text(title) }\n",
                ),
                file(
                    1,
                    "m/button.byd",
                    "View Button(label: Str) { Text(label) }\nView Chip() { material.Button(\"x\") }\n",
                ),
            ],
        )
    }

    #[test]
    fn a_view_of_a_sibling_file_is_the_projects() {
        let ws = project();
        let key = key_at(&ws, 0, "Card(").unwrap();
        assert_eq!(key.package, PackageId::ROOT);
        assert_eq!(key.kind, GlobalKind::View);
        assert_eq!(key, key_at(&ws, 1, "Card(").unwrap());
    }

    #[test]
    fn a_label_is_the_parameter_of_the_view_called() {
        let ws = project();
        let label = key_at(&ws, 0, "title:").unwrap();
        assert_eq!(label.kind, GlobalKind::ViewParam);
        assert_eq!(label, key_at(&ws, 1, "title:").unwrap());
        assert_eq!(label, key_at(&ws, 1, "title)").unwrap());
    }

    #[test]
    fn a_qualified_and_a_selective_import_reach_the_package() {
        let ws = project();
        let button = key_at(&ws, 0, "Button").unwrap();
        assert_eq!(button.package, PackageId(1));
        assert_eq!(button, key_at(&ws, 2, "Button(\"x").unwrap());
        assert_eq!(button, key_at(&ws, 2, "Button(label").unwrap());
        let chip = key_at(&ws, 0, "Chip()").unwrap();
        assert_eq!(chip, key_at(&ws, 0, "Chip}").unwrap());
        assert_eq!(chip.package, PackageId(1));
    }

    #[test]
    fn constants_enums_and_cases_resolve_across_files() {
        let ws = project();
        assert_eq!(
            key_at(&ws, 0, "gap").unwrap(),
            key_at(&ws, 1, "gap").unwrap()
        );
        let loud = key_at(&ws, 0, "loud").unwrap();
        assert_eq!(loud.kind, GlobalKind::Case);
        assert_eq!(loud, key_at(&ws, 1, "loud").unwrap());
        let tone = key_at(&ws, 0, "Tone").unwrap();
        assert_eq!(tone.kind, GlobalKind::Enum);
    }

    #[test]
    fn an_intrinsic_is_none_of_the_programs() {
        let ws = project();
        assert_eq!(key_at(&ws, 0, "Text"), None);
    }
}
