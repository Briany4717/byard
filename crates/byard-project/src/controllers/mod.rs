//! The files that say what a project's controllers offer: one
//! `controllers/<Name>.json` for each (RFC-0080 §2 and §3), written by `byard
//! controllers`, committed with the project, and read when the app starts.
//!
//! A file is written in one way only, so writing it twice changes no byte, and
//! a method that changes changes its own lines and the digest.

pub mod handshake;
mod json;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use byard_compiler::parser::ast;
pub use byard_core::bridge::contract::{Answer, Interface, Method};
use byard_core::bridge::contract::{BUILT_IN, Case, Field, Mode, Need, Range, Shape, Text, Type};
pub use byard_core::cap::interfaces as capabilities;
use sha2::{Digest as _, Sha256};

use self::json::{Json, Member, Node, member};
use crate::ProjectError;

/// The directory of these files, beside `byard.toml`.
pub const DIR: &str = "controllers";

/// The version of the format this writes: `[major, minor]`. A minor only adds,
/// so any of this major is read, and what a newer one added is passed over.
pub const FORMAT: [i64; 2] = [1, 0];

/// The file of the controller `name`, in the project or package at `root`.
#[must_use]
pub fn path(root: &Path, name: &str) -> PathBuf {
    root.join(DIR).join(format!("{name}.json"))
}

/// The text of `interface`'s file.
#[must_use]
pub fn text(interface: &Interface) -> String {
    json::file(&tree(interface, Some(digest(interface))))
}

/// The digest of `interface`: the first 32 hex digits of the SHA-256 of its
/// canonical text, which is what its file says with no digest, no docs, no
/// spaces and the names of every object sorted. Two controllers with one digest
/// offer the same.
#[must_use]
pub fn digest(interface: &Interface) -> String {
    let mut canonical = String::new();
    json::canonical(&tree(interface, None), &mut canonical);
    crate::deps::hex_encode(&Sha256::digest(canonical)[..16])
}

/// Writes `interface`'s file into `dir`, creating `dir` if needed, and
/// returns the path written.
pub fn write(dir: &Path, interface: &Interface) -> Result<PathBuf, ProjectError> {
    std::fs::create_dir_all(dir).map_err(|e| ProjectError::io(dir, e))?;
    let file = dir.join(format!("{}.json", interface.name));
    std::fs::write(&file, text(interface)).map_err(|e| ProjectError::io(&file, e))?;
    Ok(file)
}

/// Reads a package's controller directory in filename order.
pub fn load(root: &Path) -> Result<byard_compiler::resolve::Controllers, ProjectError> {
    let dir = root.join(DIR);
    let mut table = byard_compiler::resolve::Controllers::new();
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(table),
        Err(e) => return Err(ProjectError::io(&dir, e)),
    };
    let mut files = entries
        .map(|entry| entry.map(|e| e.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| ProjectError::io(&dir, e))?;
    files.sort();
    for file in files {
        if file.extension().is_some_and(|ext| ext == "json")
            && let Some(interface) = read(&file)?
        {
            if let Some(stem) = file.file_stem() {
                table.insert(stem.to_string_lossy().into_owned(), interface);
            }
        }
    }
    Ok(table)
}

/// Parses a controller descriptor from JSON text (such as a process
/// controller's `describe` response).
#[cfg(feature = "process-controllers")]
pub fn parse_json(text: &str) -> Result<Interface, String> {
    parse(text).map_err(|Wrong { at, message }| {
        let before = &text[..at.min(text.len())];
        let line = before.matches('\n').count() + 1;
        let column = before.chars().rev().take_while(|c| *c != '\n').count() + 1;
        format!("{line}:{column}: {message}")
    })
}

/// `interface` as a compiled view has it: its digest and its file.
#[must_use]
pub fn written(interface: &Interface) -> (String, String) {
    (digest(interface), text(interface))
}

/// Reads the file at `path`, or `None` when there is none.
pub fn read(path: &Path) -> Result<Option<Interface>, ProjectError> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(ProjectError::io(path, e)),
    };
    let interface = parse(&text).map_err(|Wrong { at, message }| {
        let before = &text[..at.min(text.len())];
        let line = before.matches('\n').count() + 1;
        let column = before.chars().rev().take_while(|c| *c != '\n').count() + 1;
        wrong_file(path, line, column, &message)
    })?;
    if path
        .file_stem()
        .is_some_and(|stem| *stem != *interface.name)
    {
        let message = format!(
            "this describes `{}`, and a file has the name of its controller\n\
             hint: run `byard controllers` to write it again",
            interface.name
        );
        return Err(wrong_file(path, 1, 1, &message));
    }
    Ok(Some(interface))
}

fn wrong_file(path: &Path, line: usize, column: usize, message: &str) -> ProjectError {
    ProjectError::Controller {
        path: path.to_path_buf(),
        line,
        message: format!("{}:{line}:{column}: {message}", path.display()),
    }
}

// ── Writing ───────────────────────────────────────────────────────────────────

/// `interface` as JSON. With a `digest` it is the file; without one it is what
/// the digest is of, where docs do not count.
fn tree(interface: &Interface, digest: Option<String>) -> Node<'_> {
    let is_file = digest.is_some();
    let mut members = vec![
        member("format", Node::list(FORMAT.map(Node::number))),
        member("name", Node::text(&*interface.name)),
        member("version", Node::number(interface.version)),
    ];
    members.extend(digest.map(|digest| member("digest", Node::text(digest))));
    let needs = Need::ALL
        .into_iter()
        .filter(|need| interface.needs.contains(need))
        .map(|need| Node::text(need.as_str()));
    let types = interface
        .types
        .iter()
        .map(|(name, shape)| member(&**name, shape_node(interface, shape)));
    let methods = interface
        .methods
        .iter()
        .map(|method| member(&*method.name, method_node(interface, method, is_file)));
    members.push(member("needs", Node::list(needs)));
    members.push(member("types", Node::object(types)));
    members.push(member("methods", Node::object(methods)));
    Node::object(members)
}

fn method_node<'a>(interface: &'a Interface, method: &'a Method, with_doc: bool) -> Node<'a> {
    let mut members = Vec::with_capacity(5);
    if with_doc && !method.doc.is_empty() {
        members.push(member("doc", Node::text(&*method.doc)));
    }
    let params = method.params.iter().enumerate().map(|(index, param)| {
        let mut members = vec![member("name", Node::text(&*param.name))];
        members.extend(type_members(interface, &param.ty));
        if method.is_secret(index) {
            members.push(member("secret", Node::bool(true)));
        }
        Node::object(members)
    });
    members.push(member("params", Node::list(params)));
    members.push(match &method.answer {
        Answer::Once(ty) => member("ok", answer_node(interface, ty)),
        Answer::Each(ty) => member("each", answer_node(interface, ty)),
    });
    if let Some(err) = &method.err {
        members.push(member("err", answer_node(interface, err)));
    }
    if let Some(mode) = method.mode {
        members.push(member("mode", Node::text(mode.as_str())));
    }
    Node::object(members)
}

fn shape_node<'a>(interface: &'a Interface, shape: &'a Shape) -> Node<'a> {
    let cases = |cases: &'a [Case]| {
        Node::object(
            cases
                .iter()
                .map(|case| member(&*case.name, fields_node(interface, &case.fields))),
        )
    };
    Node::object([match shape {
        Shape::Record(fields) => member("record", fields_node(interface, fields)),
        Shape::Enum(of) => member("enum", cases(of)),
        Shape::Error(of) => member("error", cases(of)),
    }])
}

fn fields_node<'a>(interface: &'a Interface, fields: &'a [Field]) -> Node<'a> {
    Node::object(fields.iter().map(|field| {
        let mut members = type_members(interface, &field.ty);
        let ty = if members.len() == 1 {
            // Every `Int` there is: its type says it all.
            members.swap_remove(0).value
        } else {
            Node::object(members)
        };
        member(&*field.name, ty)
    }))
}

/// The type of an answer, whose numbers are whatever they are: a view takes any
/// `Int`. `null` is an answer that says nothing.
fn answer_node<'a>(interface: &'a Interface, ty: &Type) -> Node<'a> {
    match ty {
        Type::Nothing => Json::Null.into(),
        ty => Node::text(interface.text(ty)),
    }
}

/// `type`, and which numbers each `Int` in it may be, when not all: `min` and
/// `max` when there is one, and with several (the keys and the values of a map)
/// `ranges`, in the order they are written.
fn type_members<'a>(interface: &'a Interface, ty: &Type) -> Vec<Member<'a>> {
    let mut members = vec![member("type", Node::text(interface.text(ty)))];
    let mut ranges = Vec::new();
    visit_ranges(ty, &mut ranges);
    let min = |range: Range| (range.min != i64::MIN).then(|| Node::number(range.min));
    let max = |range: Range| (range.max != i64::MAX).then(|| Node::number(range.max));
    if let [range] = ranges[..] {
        members.extend(min(range).map(|n| member("min", n)));
        members.extend(max(range).map(|n| member("max", n)));
    } else if ranges.iter().any(|range| *range != Range::FULL) {
        let null = || Json::Null.into();
        let ranges = ranges.iter().map(|&range| {
            let ends = [min(range), max(range)];
            Node::list(ends.map(|end| end.unwrap_or_else(null)))
        });
        members.push(member("ranges", Node::list(ranges)));
    }
    members
}

/// The range of each `Int` written in `ty`, in order.
fn visit_ranges(ty: &Type, out: &mut Vec<Range>) {
    match ty {
        Type::Int(range) => out.push(*range),
        Type::Optional(inner) | Type::List(inner) | Type::Set(inner) => visit_ranges(inner, out),
        Type::Map(key, value) => {
            visit_ranges(key, out);
            visit_ranges(value, out);
        }
        _ => {}
    }
}

// ── Reading ───────────────────────────────────────────────────────────────────

/// What is wrong with a file, and where in it, in bytes.
struct Wrong {
    at: usize,
    message: String,
}

fn wrong<T>(at: usize, message: impl Into<String>) -> Result<T, Wrong> {
    let message = message.into();
    Err(Wrong { at, message })
}

/// The members of an object, read by their names.
struct Object<'a> {
    at: usize,
    /// What it is, for an error: `` `take` ``.
    what: String,
    members: Vec<Member<'a>>,
}

impl<'a> Object<'a> {
    fn new(node: Node<'a>, what: impl Into<String>) -> Result<Self, Wrong> {
        let (at, what) = (node.at, what.into());
        let members = members(node, &what)?;
        Ok(Self { at, what, members })
    }

    /// The member called `name`, when it is there.
    fn take(&mut self, name: &str) -> Option<Node<'a>> {
        let at = self.members.iter().position(|m| m.name == name)?;
        Some(self.members.swap_remove(at).value)
    }

    fn need(&mut self, name: &str) -> Result<Node<'a>, Wrong> {
        match self.take(name) {
            Some(node) => Ok(node),
            None => wrong(self.at, format!("{} has no `{name}`", self.what)),
        }
    }
}

/// The members of `node`, which is `what`, each name once.
fn members<'a>(node: Node<'a>, what: &str) -> Result<Vec<Member<'a>>, Wrong> {
    let kind = node.kind();
    let Json::Object(members) = node.json else {
        return wrong(node.at, format!("{what} is an object, and this is {kind}"));
    };
    for (at, member) in members.iter().enumerate() {
        if members[..at].iter().any(|m| m.name == member.name) {
            let message = format!("{what} has two `{}`", member.name);
            return wrong(member.at, message);
        }
    }
    Ok(members)
}

fn list_of<'a>(node: Node<'a>, what: &str) -> Result<Vec<Node<'a>>, Wrong> {
    let kind = node.kind();
    match node.json {
        Json::List(items) => Ok(items),
        _ => wrong(node.at, format!("{what} is a list, and this is {kind}")),
    }
}

fn text_of(node: Node<'_>, what: &str) -> Result<String, Wrong> {
    let kind = node.kind();
    match node.json {
        Json::Text(text) => Ok(text.into_owned()),
        _ => wrong(node.at, format!("{what} is a text, and this is {kind}")),
    }
}

fn number_of(node: &Node<'_>, what: &str) -> Result<i64, Wrong> {
    let number = match &node.json {
        Json::Number(number) => number.parse().ok(),
        _ => None,
    };
    match number {
        Some(number) => Ok(number),
        None => wrong(node.at, format!("{what} is a whole number")),
    }
}

/// Reads the text of a file.
fn parse(text: &str) -> Result<Interface, Wrong> {
    let node = match json::read(text) {
        Ok(node) => node,
        Err((message, line, column)) => {
            let mut lines = text.split_inclusive('\n');
            let line_start: usize = lines
                .by_ref()
                .take(line.saturating_sub(1))
                .map(str::len)
                .sum();
            let line_text = lines.next().unwrap_or("");
            let line_body = line_text.strip_suffix('\n').unwrap_or(line_text);
            let col = column.saturating_sub(1);
            let offset = line_body
                .char_indices()
                .nth(col)
                .map_or(line_body.len(), |(i, _)| i);
            return wrong(line_start + offset, message);
        }
    };
    parse_descriptor(node)
}

fn parse_descriptor(node: Node<'_>) -> Result<Interface, Wrong> {
    let mut file = Object::new(node, "the file of a controller")?;
    // Before anything else is looked at: another major may have changed it all.
    let is_newer = is_newer(file.need("format")?)?;
    let name = text_of(file.need("name")?, "`name`")?;
    let version = match file.take("version") {
        None => 1,
        Some(node) => match u32::try_from(number_of(&node, "`version`")?) {
            Ok(version) if version > 0 => version,
            _ => return wrong(node.at, "a version starts at 1"),
        },
    };
    let mut needs = Vec::new();
    for need in file
        .take("needs")
        .map_or_else(|| Ok(Vec::new()), |node| list_of(node, "`needs`"))?
    {
        let at = need.at;
        let name = text_of(need, "what a controller needs")?;
        match Need::named(&name) {
            Some(need) => needs.push(need),
            None if is_newer => {}
            None => {
                let known = Need::ALL.map(Need::as_str).join("`, `");
                let message = format!("`{name}` is not something a controller needs: `{known}`");
                return wrong(at, message);
            }
        }
    }
    needs.sort_unstable();
    needs.dedup();
    let types = match file.take("types") {
        None => Vec::new(),
        Some(node) => members(node, "`types`")?,
    };
    let mut names = Names::new(&types)?;
    let shapes = types
        .into_iter()
        .map(|Member { name, value, .. }| names.shape(value, &format!("`{name}`")))
        .collect::<Result<Vec<_>, _>>()?;
    let methods = members(file.need("methods")?, "`methods`")?
        .into_iter()
        .map(|m| names.method(m, is_newer))
        .collect::<Result<_, _>>()?;
    Ok(Interface {
        name: Text::Owned(name),
        version,
        needs,
        types: names
            .names
            .into_iter()
            .map(Text::Owned)
            .zip(shapes)
            .collect(),
        methods,
    })
}

/// Whether the file is of a later minor than this reads, whose additions are
/// passed over, or why it cannot be read at all.
fn is_newer(format: Node<'_>) -> Result<bool, Wrong> {
    let at = format.at;
    let format = list_of(format, "`format`")?;
    let [major, minor] = &format[..] else {
        return wrong(at, "`format` is two numbers: `[1, 0]`");
    };
    let (major, minor) = (number_of(major, "a format")?, number_of(minor, "a format")?);
    if minor < 0 {
        return wrong(at, "`format` versions are not negative");
    }
    if major == FORMAT[0] {
        return Ok(minor > FORMAT[1]);
    }
    let what = if major > FORMAT[0] {
        "is newer than this version of Byard, which reads"
    } else {
        "is not one Byard reads any more: this version reads"
    };
    wrong(
        at,
        format!(
            "this file is of format {major}.{minor}, which {what} {}.x\n\
             hint: update Byard, or run `byard controllers` to write the file again",
            FORMAT[0]
        ),
    )
}

/// The names of a file's own types, which its other types are written with.
struct Names {
    names: Vec<String>,
}

impl Names {
    fn new(types: &[Member<'_>]) -> Result<Self, Wrong> {
        let mut names = Vec::with_capacity(types.len());
        for Member { at, name, .. } in types {
            let written = match byard_compiler::parser::parse_type(name) {
                Some(ty @ ast::Type::Named { .. }) => as_written(&ty),
                _ => None,
            };
            match written {
                Some(written) if !BUILT_IN.contains(&written.as_str()) => names.push(written),
                Some(_) => return wrong(*at, format!("`{name}` is a type of Byld's own")),
                None => return wrong(*at, format!("`{name}` is not the name of a type")),
            }
        }
        Ok(Self { names })
    }

    fn shape(&mut self, node: Node<'_>, what: &str) -> Result<Shape, Wrong> {
        let mut object = Object::new(node, what)?;
        if let Some(fields) = object.take("record") {
            return self.fields(fields, what).map(Shape::Record);
        }
        if let Some(cases) = object.take("enum") {
            return self.cases(cases, what).map(Shape::Enum);
        }
        if let Some(kinds) = object.take("error") {
            return self.cases(kinds, what).map(Shape::Error);
        }
        wrong(
            object.at,
            format!("{what} is neither a `record`, an `enum` nor an `error`"),
        )
    }

    fn cases(&mut self, node: Node<'_>, what: &str) -> Result<Vec<Case>, Wrong> {
        members(node, what)?
            .into_iter()
            .map(|Member { name, value, .. }| {
                Ok(Case {
                    fields: self.fields(value, &format!("`{name}` of {what}"))?,
                    name: Text::Owned(name.into_owned()),
                })
            })
            .collect()
    }

    fn fields(&mut self, node: Node<'_>, what: &str) -> Result<Vec<Field>, Wrong> {
        members(node, what)?
            .into_iter()
            .map(|Member { name, value, .. }| {
                let what = format!("`{name}` of {what}");
                let ty = match value.json {
                    Json::Text(_) => self.ty(value, &what)?,
                    _ => self.ranged(&mut Object::new(value, what)?)?,
                };
                Ok(Field {
                    name: Text::Owned(name.into_owned()),
                    ty,
                })
            })
            .collect()
    }

    fn method(&mut self, method: Member<'_>, is_newer: bool) -> Result<Method, Wrong> {
        let name = method.name.into_owned();
        let what = format!("`{name}`");
        let mut object = Object::new(method.value, &*what)?;
        let doc = match object.take("doc") {
            None => String::new(),
            Some(doc) => text_of(doc, &format!("the `doc` of {what}"))?,
        };
        let mut params: Vec<Field> = Vec::new();
        let mut secret: Vec<usize> = Vec::new();
        for param in list_of(object.need("params")?, &format!("the `params` of {what}"))? {
            let at = param.at;
            let mut param = Object::new(param, format!("a parameter of {what}"))?;
            let name = text_of(param.need("name")?, "the `name` of a parameter")?;
            if params.iter().any(|p| p.name == name) {
                return wrong(at, format!("{what} has two parameters `{name}`"));
            }
            param.what = format!("`{name}` of {what}");
            let ty = self.ranged(&mut param)?;
            if let Some(flag) = param.take("secret") {
                match flag.json {
                    Json::Bool(true) => secret.push(params.len()),
                    Json::Bool(false) => {}
                    _ => return wrong(flag.at, format!("`secret` of `{name}` is a truth value")),
                }
            }
            params.push(Field {
                name: Text::Owned(name),
                ty,
            });
        }
        let answer = match (object.take("ok"), object.take("each")) {
            (Some(ok), None) => Answer::Once(self.answer(ok, &what)?),
            (None, Some(each)) => Answer::Each(self.answer(each, &what)?),
            (Some(_), Some(each)) => {
                let message = format!("{what} has both `ok` and `each`: it is a call or a stream");
                return wrong(each.at, message);
            }
            (None, None) => {
                let message = format!("{what} has neither `ok` nor `each`");
                return wrong(object.at, message);
            }
        };
        let err = object
            .take("err")
            .map(|err| self.answer(err, &what))
            .transpose()?;
        let mode = match object.take("mode") {
            None => None,
            Some(node) => mode(node, &what, &answer, is_newer)?,
        };
        Ok(Method {
            name: Text::Owned(name),
            doc: Text::Owned(doc),
            params,
            secret,
            answer,
            err,
            mode,
        })
    }

    fn answer(&mut self, node: Node<'_>, what: &str) -> Result<Type, Wrong> {
        match node.json {
            Json::Null => Ok(Type::Nothing),
            _ => self.ty(node, what),
        }
    }

    /// The type of something that is written with its `type`.
    fn ranged(&mut self, object: &mut Object<'_>) -> Result<Type, Wrong> {
        let node = object.need("type")?;
        let at = node.at;
        let mut ty = self.ty(node, &object.what)?;
        let mut ints = Vec::new();
        visit_ints(&mut ty, &mut ints);
        let end = |node: Option<&Node<'_>>, all: i64| match node {
            None
            | Some(Node {
                json: Json::Null, ..
            }) => Ok(all),
            Some(node) => number_of(node, "the end of a range"),
        };
        let range = |min: Option<&Node<'_>>, max: Option<&Node<'_>>| {
            let (min, max) = (end(min, i64::MIN)?, end(max, i64::MAX)?);
            if min > max {
                return wrong(at, format!("no number is from {min} to {max}"));
            }
            Ok(Range { min, max })
        };
        let (min, max) = (object.take("min"), object.take("max"));
        let ranges = object.take("ranges");
        if (min.is_some() || max.is_some()) && ranges.is_some() {
            return wrong(at, "use either `min`/`max` or `ranges`, not both");
        }
        if min.is_some() || max.is_some() {
            let [int] = &mut ints[..] else {
                return wrong(at, "`min` and `max` are for a type with one `Int`");
            };
            **int = range(min.as_ref(), max.as_ref())?;
        }
        if let Some(ranges) = ranges {
            let ranges = list_of(ranges, "`ranges`")?;
            if ranges.len() != ints.len() {
                return wrong(at, "`ranges` has one range for each `Int` of its type");
            }
            for (int, node) in ints.into_iter().zip(ranges) {
                let at = node.at;
                let ends = list_of(node, "a range")?;
                if ends.len() != 2 {
                    return wrong(at, "a range has two ends: `[min, max]`");
                }
                *int = range(ends.first(), ends.get(1))?;
            }
        }
        Ok(ty)
    }

    /// The type written in `node`, whose `Int`s are every one there is.
    fn ty(&mut self, node: Node<'_>, what: &str) -> Result<Type, Wrong> {
        let at = node.at;
        let written = text_of(node, &format!("the type of {what}"))?;
        let ty = byard_compiler::parser::parse_type(&written);
        match ty.as_ref().map(|ty| self.known(ty)) {
            Some(Ok(ty)) => Ok(ty),
            Some(Err(unknown)) => wrong(
                at,
                format!("the type of {what} names `{unknown}`, which is not in `types`"),
            ),
            None => wrong(
                at,
                format!("`{written}`, the type of {what}, is not a type"),
            ),
        }
    }

    /// `ty` as a type that crosses, or the one in it that is not known.
    fn known(&self, ty: &ast::Type) -> Result<Type, String> {
        let boxed = |ty: &ast::Type| self.known(ty).map(Box::new);
        match ty {
            ast::Type::Optional { inner, .. } => boxed(inner).map(Type::Optional),
            ast::Type::Named { name, args, .. } => match (name.as_str(), &args[..]) {
                ("List", [of]) => boxed(of).map(Type::List),
                ("Set", [of]) => boxed(of).map(Type::Set),
                ("Map", [key, value]) => Ok(Type::Map(boxed(key)?, boxed(value)?)),
                (name, args) => {
                    if let Some(ty) = built_in(name).filter(|_| args.is_empty()) {
                        return Ok(ty);
                    }
                    let written = as_written(ty).unwrap_or_default();
                    match self.names.iter().position(|name| *name == written) {
                        Some(at) => Ok(Type::Named(at)),
                        None => Err(written),
                    }
                }
            },
            ast::Type::Function { .. } => Err("Fn".to_owned()),
        }
    }
}

/// The `mode` of a method that gives `answer`.
fn mode(
    node: Node<'_>,
    what: &str,
    answer: &Answer,
    is_newer: bool,
) -> Result<Option<Mode>, Wrong> {
    let at = node.at;
    let name = text_of(node, &format!("the `mode` of {what}"))?;
    let is_stream = matches!(answer, Answer::Each(_));
    match Mode::named(&name) {
        Some(mode) if mode.is_of_a_stream() == is_stream => Ok(Some(mode)),
        Some(_) => {
            let is = if is_stream { "a stream" } else { "a call" };
            wrong(at, format!("{what} is {is}, which cannot be `{name}`"))
        }
        None if is_newer => Ok(None),
        None => {
            let known = Mode::ALL.map(Mode::as_str).join("`, `");
            wrong(at, format!("`{name}` is not a mode: `{known}`"))
        }
    }
}

/// The type of Byld's own called `name`, when it crosses and is whole by itself.
fn built_in(name: &str) -> Option<Type> {
    Some(match name {
        "Any" => Type::Any,
        "Bool" => Type::Bool,
        "Duration" => Type::Duration,
        "Float" => Type::Float,
        "Int" => Type::Int(Range::FULL),
        "Str" => Type::Str,
        _ => return None,
    })
}

/// `ty` as the file writes a type, or `None` for a function.
fn as_written(ty: &ast::Type) -> Option<String> {
    fn write(ty: &ast::Type, out: &mut String) -> Option<()> {
        match ty {
            ast::Type::Optional { inner, .. } => {
                write(inner, out)?;
                out.push('?');
            }
            ast::Type::Named { name, args, .. } => {
                out.push_str(name.as_str());
                for (at, arg) in args.iter().enumerate() {
                    out.push_str(if at == 0 { "<" } else { ", " });
                    write(arg, out)?;
                }
                if !args.is_empty() {
                    let _ = out.write_char('>');
                }
            }
            ast::Type::Function { .. } => return None,
        }
        Some(())
    }
    let mut out = String::new();
    write(ty, &mut out)?;
    Some(out)
}

/// The range of each `Int` written in `ty`, in order, to be changed.
fn visit_ints<'a>(ty: &'a mut Type, out: &mut Vec<&'a mut Range>) {
    match ty {
        Type::Int(range) => out.push(range),
        Type::Optional(inner) | Type::List(inner) | Type::Set(inner) => visit_ints(inner, out),
        Type::Map(key, value) => {
            visit_ints(key, out);
            visit_ints(value, out);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests;

/// The byte offset of a method name in a descriptor file.
#[must_use]
pub fn method_offset(text: &str, name: &str) -> Option<usize> {
    let Json::Object(root) = json::read(text).ok()?.json else {
        return None;
    };
    let Json::Object(methods) = root.into_iter().find(|m| m.name == "methods")?.value.json else {
        return None;
    };
    Some(methods.iter().find(|m| m.name == name)?.at + 1)
}
