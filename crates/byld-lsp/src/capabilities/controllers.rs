//! Controller names and signatures in the package containing the edited file.
use crate::semantic::index::{BindingKind, Target};
use crate::semantic::workspace::{FileView, uri_of};
use crate::syntax::line_index::LineIndex;
use byard_compiler::{Symbol, Token};
use byard_project::controllers::{self, Answer, Interface, Method};
use lsp_types::{
    CompletionItem, CompletionItemKind, CompletionResponse, Documentation, Location,
    ParameterInformation, ParameterLabel, Range, SignatureInformation,
};
use std::path::PathBuf;

fn root(file: FileView<'_>) -> Option<PathBuf> {
    let path = url::Url::parse(file.uri.as_str())
        .ok()?
        .to_file_path()
        .ok()?;
    let parent = path.parent()?;
    Some(
        parent
            .ancestors()
            .find(|d| d.join("byard.toml").is_file())
            .unwrap_or(parent)
            .into(),
    )
}

fn receiver(file: FileView<'_>, dot: usize) -> Option<&str> {
    let tokens = file.tokens.all();
    let (Token::Ident(alias), span) = tokens.get(dot.checked_sub(1)?)? else {
        return None;
    };
    if let Some((Token::Ident(word), _)) = dot.checked_sub(2).and_then(|i| tokens.get(i))
        && word.as_str() == "answer"
    {
        return Some(alias.as_str());
    }
    if let Some(occurrence) = file.index.at(span.start as usize)
        && let Target::Binding(id) = occurrence.target
    {
        return match &file.index.binding(id).kind {
            BindingKind::Inject(name) => Some(name.as_str()),
            _ => None,
        };
    }
    // An unfinished call may have no node in the recovered tree.
    for group in tokens[..dot].windows(4).rev() {
        if let [
            (Token::Inject, _),
            (Token::Ident(name), _),
            (Token::As, _),
            (Token::Ident(bound), _),
        ] = group
            && alias == bound
        {
            return Some(name.as_str());
        }
        if matches!(group[0].0, Token::View) {
            break;
        }
    }
    None
}

fn with_api<T>(file: FileView<'_>, name: &str, f: impl FnOnce(&Interface) -> T) -> Option<T> {
    if let Some(api) = controllers::capabilities()
        .iter()
        .find(|api| api.name == name)
    {
        return Some(f(api));
    }
    let api = controllers::read(&controllers::path(&root(file)?, name)).ok()??;
    Some(f(&api))
}

fn label(api: &Interface, m: &Method) -> String {
    let args = m
        .params
        .iter()
        .map(|p| format!("{}: {}", p.name, api.text(&p.ty)))
        .collect::<Vec<_>>()
        .join(", ");
    let (arm, t) = match &m.answer {
        Answer::Each(t) => ("each", t),
        Answer::Once(t) => ("ok", t),
    };
    format!("{}({args}) {arm} {}", m.name, api.text(t))
}

pub(super) fn complete(file: FileView<'_>, offset: usize) -> Option<CompletionResponse> {
    let tokens = file.tokens.all();
    let mut at = file
        .tokens
        .first_from(u32::try_from(offset).ok()?)
        .checked_sub(1)?;
    if matches!(tokens[at].0, Token::Ident(_)) && tokens[at].1.end as usize >= offset {
        at = at.checked_sub(1)?;
    }
    match tokens[at].0 {
        Token::Inject => {
            let table = controllers::load(&root(file)?).ok()?;
            Some(CompletionResponse::Array(
                table
                    .values()
                    .chain(controllers::capabilities())
                    .map(|api| CompletionItem {
                        label: api.name.to_string(),
                        kind: Some(CompletionItemKind::CLASS),
                        ..Default::default()
                    })
                    .collect(),
            ))
        }
        Token::Dot => with_api(file, receiver(file, at)?, |api| {
            CompletionResponse::Array(
                api.methods
                    .iter()
                    .map(|m| CompletionItem {
                        label: m.name.to_string(),
                        detail: Some(label(api, m)),
                        documentation: Some(Documentation::String(m.doc.to_string())),
                        kind: Some(CompletionItemKind::METHOD),
                        ..Default::default()
                    })
                    .collect(),
            )
        }),
        _ => None,
    }
}

fn target(file: FileView<'_>, offset: usize) -> Option<(&str, Option<&str>)> {
    let tokens = file.tokens.all();
    let at = file
        .tokens
        .first_from(u32::try_from(offset).ok()?.saturating_add(1))
        .checked_sub(1)?;
    let (Token::Ident(name), span) = &tokens[at] else {
        return None;
    };
    if offset > span.end as usize {
        return None;
    }
    let before = at.checked_sub(1)?;
    match tokens[before].0 {
        Token::Inject => Some((name.as_str(), None)),
        Token::Dot => Some((receiver(file, before)?, Some(name.as_str()))),
        _ => None,
    }
}

pub(super) fn hover(file: FileView<'_>, offset: usize) -> Option<String> {
    let (api, method) = target(file, offset)?;
    with_api(file, api, |api| {
        let method = api.method(method?)?;
        Some(format!("`{}`\n\n{}", label(api, method), method.doc))
    })?
}

pub(super) fn definition(file: FileView<'_>, offset: usize) -> Option<Location> {
    let (api, method) = target(file, offset)?;
    let path = controllers::path(&root(file)?, api);
    let text = std::fs::read_to_string(&path).ok()?;
    let start = match method {
        Some(m) => controllers::method_offset(&text, m)?,
        None => 0,
    };
    let lines = LineIndex::new(&text);
    let range = Range::new(
        lines.offset_to_position(&text, start),
        lines.offset_to_position(&text, start + method.map_or(0, str::len)),
    );
    Some(Location::new(uri_of(&path)?, range))
}

pub(super) fn signature(
    file: FileView<'_>,
    start: u32,
    name: &Symbol,
) -> Option<(SignatureInformation, Vec<Symbol>)> {
    let dot = file.tokens.first_from(start).checked_sub(1)?;
    if !matches!(file.tokens.all()[dot].0, Token::Dot) {
        return None;
    }
    with_api(file, receiver(file, dot)?, |api| {
        let m = api.method(name.as_str())?;
        let params = m
            .params
            .iter()
            .map(|p| ParameterInformation {
                label: ParameterLabel::Simple(format!("{}: {}", p.name, api.text(&p.ty))),
                documentation: None,
            })
            .collect();
        Some((
            SignatureInformation {
                label: label(api, m),
                documentation: Some(Documentation::String(m.doc.to_string())),
                parameters: Some(params),
                active_parameter: None,
            },
            m.params.iter().map(|p| Symbol::intern(&p.name)).collect(),
        ))
    })?
}
