//! Structural edits of source (`byard_compiler::edit`): each gives back the
//! file's bytes when undone, moves comments with what they belong to, keeps
//! the rest of the file as it was, and leaves a program that still checks.

use std::path::{Path, PathBuf};

use byard_compiler::edit::{
    AttrKey, Change, Document, EditError, NodePath, NodeRef, Placement, Step, WrapLayout, Wrapper,
    edit,
};
use byard_compiler::fmt::{Edit, format};
use byard_compiler::interp::eval::Interpreter;
use byard_compiler::parser::ast::{AttrKind, ElementNode, Expr, Member};
use byard_compiler::resolve::{PackageProvider, SourceFile, resolve_program};
use byard_compiler::symbol::Symbol;
use proptest::prelude::*;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// `source` with `edits` made, checking they are in order and apart.
fn splice(source: &str, edits: &[Edit]) -> String {
    let mut out = String::new();
    let mut at = 0;
    for e in edits {
        assert!(
            e.start >= at && e.end >= e.start,
            "edits out of order: {edits:?}"
        );
        out.push_str(&source[at..e.start]);
        out.push_str(&e.text);
        at = e.end;
    }
    out.push_str(&source[at..]);
    out
}

fn path(view: &str, steps: &[Step]) -> NodePath {
    let mut p = NodePath::view(Symbol::intern(view));
    for step in steps {
        p = p.then(*step);
    }
    p
}

fn node(doc: &Document, p: &NodePath) -> NodeRef {
    doc.node(p).unwrap_or_else(|| panic!("nothing at {p}"))
}

/// Applies `change` to `source` and returns the new text.
fn applied(source: &str, change: &Change) -> String {
    let done = edit(source, change).unwrap_or_else(|e| panic!("{e}"));
    splice(source, &done.edits)
}

// ---------------------------------------------------------------- corpus

/// A sample: where it is from, and its text, formatted.
struct Sample {
    name: String,
    source: String,
}

fn byd_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.map(|e| e.unwrap().path()).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            byd_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "byd") {
            out.push(path);
        }
    }
}

fn md_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            md_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "md") {
            out.push(path);
        }
    }
}

/// The byld samples of a guide chapter that are meant to check: whole files,
/// and fragments wrapped in a view, as the guide's own test reads them.
fn guide_samples_of(name: &str, text: &str, out: &mut Vec<Sample>) {
    let mut open: Option<(usize, usize, Vec<String>, usize, String)> = None;
    for (i, raw) in text.lines().enumerate() {
        let trimmed = raw.trim_start();
        let indent = raw.len() - trimmed.len();
        let ticks = trimmed.chars().take_while(|&c| c == '`').count();
        match &mut open {
            None if ticks >= 3 => {
                let tags = trimmed[ticks..]
                    .split(',')
                    .map(|t| t.trim().to_string())
                    .filter(|t| !t.is_empty())
                    .collect();
                open = Some((ticks, indent, tags, i + 1, String::new()));
            }
            Some((n, _, _, _, _)) if ticks >= *n && trimmed[ticks..].trim().is_empty() => {
                let Some((_, _, tags, line, body)) = open.take() else {
                    continue;
                };
                let has = |t: &str| tags.iter().any(|x| x == t);
                if tags.first().map(String::as_str) != Some("byld")
                    || has("fails")
                    || has("ignore")
                    || has("edition2027")
                {
                    continue;
                }
                let source = if has("fragment") {
                    format!("View Main() {{\n{body}}}\n")
                } else {
                    body
                };
                out.push(Sample {
                    name: format!("{name}:{line}"),
                    source,
                });
            }
            Some((_, indent, _, _, body)) => {
                let cut = raw
                    .char_indices()
                    .take(*indent)
                    .take_while(|(_, c)| c.is_whitespace())
                    .count();
                body.push_str(&raw[cut..]);
                body.push('\n');
            }
            None => {}
        }
    }
}

/// Where samples come from.
#[derive(Clone, Copy)]
enum Corpus {
    /// The guide's samples that check.
    Guide,
    /// Every other `.byd` file of the apps in `examples/`, from the first
    /// (part 0) or the second (part 1), so the two halves run side by side.
    Examples { part: usize },
    /// The `.byd` files of the compiler's own examples.
    CompilerExamples,
    /// The same files with `\r\n` line ends, as Git checks them out on
    /// Windows.
    CompilerExamplesCrlf,
}

/// The samples of `corpus`, formatted. A sample the formatter refuses is left
/// out (none should be).
fn corpus(corpus: Corpus) -> Vec<Sample> {
    let root = repo_root();
    let mut samples = Vec::new();
    let mut files = Vec::new();
    match corpus {
        Corpus::Guide => {
            let mut chapters = Vec::new();
            md_files(&root.join("docs/guide/src"), &mut chapters);
            for chapter in chapters {
                let text = std::fs::read_to_string(&chapter).unwrap();
                let name = chapter.strip_prefix(&root).unwrap().display().to_string();
                guide_samples_of(&name, &text, &mut samples);
            }
        }
        Corpus::Examples { part } => {
            byd_files(&root.join("examples"), &mut files);
            files = files.into_iter().skip(part).step_by(2).collect();
        }
        Corpus::CompilerExamples | Corpus::CompilerExamplesCrlf => {
            byd_files(&root.join("crates/byard-compiler/examples"), &mut files);
        }
    }
    let crlf = matches!(corpus, Corpus::CompilerExamplesCrlf);
    for file in files {
        let mut source = std::fs::read_to_string(&file).unwrap();
        if crlf && !source.contains('\r') {
            source = source.replace('\n', "\r\n");
        }
        samples.push(Sample {
            name: file.strip_prefix(&root).unwrap().display().to_string(),
            source,
        });
    }
    samples
        .into_iter()
        .filter_map(|s| {
            let source = format(&s.source).ok()?;
            Some(Sample {
                name: s.name,
                source,
            })
        })
        .collect()
}

// ------------------------------------------------------------ round trip

/// What a change did to a sample.
#[derive(Debug, Default)]
struct Tally {
    samples: usize,
    applied: usize,
    refused: usize,
    kinds: std::collections::BTreeMap<&'static str, usize>,
}

fn kind(change: &Change) -> &'static str {
    match change {
        Change::SetAttr { .. } => "set_attr",
        Change::RemoveAttr { .. } => "remove_attr",
        Change::InsertAttr { .. } => "insert_attr",
        Change::SetContent { .. } => "set_content",
        Change::InsertChild { .. } => "insert_child",
        Change::Remove { .. } => "remove",
        Change::MoveTo { .. } => "move_to",
        Change::Wrap { .. } => "wrap",
        Change::Unwrap { .. } => "unwrap",
        Change::AttachStyle { .. } => "attach_style",
        Change::DetachStyle { .. } => "detach_style",
        Change::InsertPreview { .. } => "insert_preview",
        Change::InsertView { .. } => "insert_view",
        Change::RemoveView { .. } => "remove_view",
        Change::RemovePreview { .. } => "remove_preview",
    }
}

/// Makes `change` and its inverse on `doc`, which holds `original`, and
/// checks the inverse gives back its bytes and the edits give the text.
fn round_trip(
    sample: &str,
    doc: &mut Document,
    original: &str,
    change: &Change,
    tally: &mut Tally,
) {
    let done = match doc.apply(change) {
        Ok(done) => done,
        Err(EditError::Broke { .. } | EditError::Format(_)) => {
            panic!("{sample}: {change:?} broke the file:\n{original}")
        }
        Err(_) => {
            assert_eq!(
                doc.source(),
                original,
                "{sample}: a refusal changed the file"
            );
            tally.refused += 1;
            return;
        }
    };
    assert_eq!(
        splice(original, &done.edits),
        doc.source(),
        "{sample}: the edits are not the change"
    );
    let edited = doc.source().to_string();
    if let Err(e) = doc.apply(&done.inverse) {
        panic!(
            "{sample}: the inverse of {change:?}\n({:?})\nfailed: {e}\nedited:\n{edited}",
            done.inverse
        );
    }
    assert_eq!(
        doc.source(),
        original,
        "{sample}: {change:?} then its inverse {:?}\nedited:\n{edited}",
        done.inverse
    );
    tally.applied += 1;
    *tally.kinds.entry(kind(change)).or_default() += 1;
}

/// Every change worth trying on the member at `p`.
fn changes_for(doc: &Document, p: &NodePath) -> Vec<Change> {
    let Some(member) = doc.member(p) else {
        return Vec::new();
    };
    let me = node(doc, p);
    let mut out = vec![
        Change::Remove {
            element: me.clone(),
            drop_empty_block: false,
        },
        Change::Remove {
            element: me.clone(),
            drop_empty_block: true,
        },
        Change::Wrap {
            elements: vec![me.clone()],
            wrapper: Wrapper::Row,
            layout: WrapLayout::Auto,
        },
    ];
    let Some((parent, index)) = p.parent() else {
        return out;
    };
    let next = parent.clone().child(index + 1);
    if let Some(next) = doc.node(&next) {
        out.push(Change::Wrap {
            elements: vec![me.clone(), next],
            wrapper: Wrapper::Element("Column #[gap: 4]".to_string()),
            layout: WrapLayout::Auto,
        });
    }
    if let Some(parent_ref) = doc.node(&parent) {
        let len = doc
            .members()
            .iter()
            .filter(|m| m.parent().is_some_and(|(b, _)| b == parent))
            .count();
        for to in [0, len.saturating_sub(1)] {
            out.push(Change::MoveTo {
                element: me.clone(),
                container: parent_ref.clone(),
                index: to,
                placement: Placement::Auto,
                drop_empty_block: true,
            });
        }
    }
    if index > 0 {
        let prev = parent.clone().child(index - 1);
        if let Some(Member::Element(e)) = doc.member(&prev) {
            out.push(Change::MoveTo {
                element: me.clone(),
                container: node(doc, &prev),
                index: e.children.len(),
                placement: Placement::Auto,
                drop_empty_block: true,
            });
        }
    }
    if let Member::Element(element) = member {
        out.extend(element_changes(element, me));
    }
    out
}

/// Every change worth trying on `element`, which `me` names.
fn element_changes(element: &ElementNode, me: NodeRef) -> Vec<Change> {
    let mut out = vec![Change::Unwrap {
        element: me.clone(),
    }];
    for at in [0, element.children.len()] {
        out.push(Change::InsertChild {
            container: me.clone(),
            index: at,
            source: "Text(\"new\")".to_string(),
            placement: Placement::Auto,
        });
    }
    out.push(Change::SetAttr {
        element: me.clone(),
        name: "p".to_string(),
        value: "8".to_string(),
        index: None,
    });
    out.push(Change::InsertAttr {
        element: me.clone(),
        index: 0,
        source: "// faded\nopacity: 0.5".to_string(),
    });
    out.push(Change::AttachStyle {
        element: me.clone(),
        style: "card".to_string(),
    });
    let written = element.spans.attrs.map_or(0, |list| {
        element
            .attrs
            .iter()
            .take_while(|a| a.span.start >= list.start && a.span.end <= list.end)
            .count()
    });
    for (i, attr) in element.attrs.iter().take(written).enumerate() {
        for drop_empty_list in [false, true] {
            out.push(Change::RemoveAttr {
                element: me.clone(),
                attr: AttrKey::Index(i),
                drop_empty_list,
            });
        }
        match &attr.kind {
            AttrKind::Prop { .. } => {
                let name = match &attr.axis {
                    Some(axis) => format!("{}.{}", attr.name.as_str(), axis.as_str()),
                    None => attr.name.as_str().to_string(),
                };
                out.push(Change::SetAttr {
                    element: me.clone(),
                    name,
                    value: "1".to_string(),
                    index: None,
                });
            }
            AttrKind::Spread {
                value: Expr::Ident(name, _),
            } => out.push(Change::DetachStyle {
                element: me.clone(),
                style: name.as_str().to_string(),
                drop_empty_list: true,
            }),
            _ => {}
        }
    }
    if !element.content.is_empty() {
        out.push(Change::SetContent {
            element: me,
            index: 0,
            value: "\"changed\"".to_string(),
        });
    }
    out
}

/// Makes every change of every kind, where it applies, on the members of
/// each sample of `corpus` (all of them, up to 24 spread through a larger
/// one), then its inverse, and checks it gives back the same bytes.
fn round_trips(corpus: Corpus) -> Tally {
    const MEMBERS_PER_SAMPLE: usize = 24;
    let samples = self::corpus(corpus);
    assert!(!samples.is_empty());
    let mut tally = Tally::default();
    for sample in &samples {
        let mut doc =
            Document::new(sample.source.clone()).unwrap_or_else(|e| panic!("{}: {e}", sample.name));
        let views: Vec<NodePath> = doc
            .parsed()
            .views
            .iter()
            .map(|v| NodePath::view(v.name.clone()))
            .collect();
        for view in views {
            let body = node(&doc, &view);
            let len = doc
                .parsed()
                .views
                .iter()
                .find(|v| v.name == view.view)
                .map_or(0, |v| v.body.len());
            for at in [0, len] {
                let change = Change::InsertChild {
                    container: body.clone(),
                    index: at,
                    source: "Text(\"new\") // a new one".to_string(),
                    placement: Placement::Auto,
                };
                round_trip(&sample.name, &mut doc, &sample.source, &change, &mut tally);
            }
            let change = Change::InsertPreview {
                view: body.clone(),
                source: format!("preview \"round trip\" {{ {}() }}", view.view.as_str()),
            };
            round_trip(&sample.name, &mut doc, &sample.source, &change, &mut tally);
            let change = Change::InsertView {
                after: body,
                source: "View RoundTrip() {\n    Text(\"new\") // a new one\n}".to_string(),
            };
            round_trip(&sample.name, &mut doc, &sample.source, &change, &mut tally);
        }
        // Every member of a small sample; of a large one, members spread
        // evenly through it, so the test stays quick in a debug build.
        let members = doc.members();
        let stride = members.len().div_ceil(MEMBERS_PER_SAMPLE).max(1);
        for p in members.into_iter().step_by(stride) {
            for change in changes_for(&doc, &p) {
                round_trip(&sample.name, &mut doc, &sample.source, &change, &mut tally);
            }
        }
    }
    tally.samples = samples.len();
    tally
}

/// Every kind of change, made and undone, on the guide's samples.
#[test]
fn every_edit_and_its_inverse_give_back_the_guide_samples() {
    let tally = round_trips(Corpus::Guide);
    assert!(tally.samples > 100, "{tally:?}");
    for kind in [
        "set_attr",
        "remove_attr",
        "insert_attr",
        "set_content",
        "insert_child",
        "remove",
        "move_to",
        "wrap",
        "unwrap",
        "attach_style",
        "detach_style",
        "insert_view",
    ] {
        assert!(
            tally.kinds.get(kind).copied().unwrap_or(0) > 0,
            "no {kind} applied anywhere: {tally:?}"
        );
    }
}

/// The same on the example apps, which are larger, in two halves.
#[test]
fn every_edit_and_its_inverse_give_back_the_examples_first_half() {
    let tally = round_trips(Corpus::Examples { part: 0 });
    assert!(tally.samples > 10 && tally.applied > 1000, "{tally:?}");
}

/// The other half.
#[test]
fn every_edit_and_its_inverse_give_back_the_examples_second_half() {
    let tally = round_trips(Corpus::Examples { part: 1 });
    assert!(tally.samples > 10 && tally.applied > 1000, "{tally:?}");
}

/// The same on the compiler's own examples.
#[test]
fn every_edit_and_its_inverse_give_back_the_compiler_examples() {
    let tally = round_trips(Corpus::CompilerExamples);
    assert!(tally.applied > 100, "{tally:?}");
}

/// The same with `\r\n` line ends, which every line an edit writes takes too.
#[test]
fn every_edit_and_its_inverse_give_back_the_examples_with_crlf_line_ends() {
    let tally = round_trips(Corpus::CompilerExamplesCrlf);
    assert!(tally.applied > 100, "{tally:?}");
}

/// A removal and its inverse give back blank lines and loose comments where
/// they were, for each place a member can be.
#[test]
fn a_removal_undone_gives_back_the_lines_around() {
    let src = "View Main() {\n    Column {\n        // the header\n        Text(\"a\")\n\n        // loose\n\n        Text(\"b\") // b\n        Text(\"c\")\n\n        Text(\"d\")\n    }\n}\n";
    assert_eq!(format(src).unwrap(), src);
    let mut doc = Document::new(src.to_string()).unwrap();
    let mut tally = Tally::default();
    for i in 0..4 {
        let p = path("Main", &[Step::Child(0), Step::Child(i)]);
        let change = Change::Remove {
            element: node(&doc, &p),
            drop_empty_block: false,
        };
        round_trip("fixture", &mut doc, src, &change, &mut tally);
    }
    assert_eq!(tally.applied, 4);
}

// ------------------------------------------------------- comment travel

/// A member moved takes the comment lines right above it and the comment at
/// the end of its line; the other comments stay where they were.
#[test]
fn comments_travel_with_the_member_they_belong_to() {
    let src = "\
View Main() {
    Column {
        Text(\"Head\")
        // stays: it ends the head

        // the title
        Text(\"Title\") // big
        Text(\"Body\")
    }
    Row {
        Text(\"Left\")
        // stays: it ends the row
    }
}
";
    assert_eq!(format(src).unwrap(), src);
    let doc = Document::new(src.to_string()).unwrap();
    let title = node(&doc, &path("Main", &[Step::Child(0), Step::Child(1)]));
    let row = node(&doc, &path("Main", &[Step::Child(1)]));
    let moved = applied(
        src,
        &Change::MoveTo {
            element: title,
            container: row,
            index: 1,
            placement: Placement::Auto,
            drop_empty_block: false,
        },
    );
    assert_eq!(
        moved,
        "\
View Main() {
    Column {
        Text(\"Head\")
        // stays: it ends the head

        Text(\"Body\")
    }
    Row {
        Text(\"Left\")
        // the title
        Text(\"Title\") // big
        // stays: it ends the row
    }
}
"
    );
}

/// A removed member takes its comments; one that belongs to no member stays.
#[test]
fn a_removed_member_takes_its_comments_and_leaves_the_others() {
    let src = "View Main() {\n    // the label\n    Text(\"a\") // why\n    // about b\n    Text(\"b\")\n}\n";
    let doc = Document::new(src.to_string()).unwrap();
    let a = node(&doc, &path("Main", &[Step::Child(0)]));
    assert_eq!(
        applied(
            src,
            &Change::Remove {
                element: a,
                drop_empty_block: false
            }
        ),
        "View Main() {\n    // about b\n    Text(\"b\")\n}\n"
    );
}

// --------------------------------------------------------- attributes

/// Setting an attribute of an element written on one line keeps it on one
/// line while it fits in 100 columns, and lays the list out one attribute a
/// line once it does not.
#[test]
fn an_attribute_set_on_one_line_stays_on_one_line_while_it_fits() {
    let src = "View Main() {\n    Text(\"Products\") #[size: 20, weight: .bold]\n}\n";
    let doc = Document::new(src.to_string()).unwrap();
    let text = node(&doc, &path("Main", &[Step::Child(0)]));
    let set = |name: &str, value: &str| {
        applied(
            src,
            &Change::SetAttr {
                element: text.clone(),
                name: name.to_string(),
                value: value.to_string(),
                index: None,
            },
        )
    };
    assert_eq!(
        set("p", "8"),
        "View Main() {\n    Text(\"Products\") #[size: 20, weight: .bold, p: 8]\n}\n"
    );
    assert_eq!(
        set("size", "24"),
        "View Main() {\n    Text(\"Products\") #[size: 24, weight: .bold]\n}\n"
    );
    let long = "t.palette.accent.with_alpha(0.25).mix(t.palette.surface_container_highest, 0.5)";
    assert_eq!(
        set("fill", long),
        format!(
            "View Main() {{\n    Text(\"Products\") #[\n        size: 20,\n        weight: .bold,\n        fill: {long},\n    ]\n}}\n"
        )
    );
    // And on an element with no list, a new one on its line.
    let src = "View Main() {\n    Text(\"a\")\n}\n";
    let doc = Document::new(src.to_string()).unwrap();
    let text = node(&doc, &path("Main", &[Step::Child(0)]));
    assert_eq!(
        applied(
            src,
            &Change::SetAttr {
                element: text,
                name: "translate.y".to_string(),
                value: "2".to_string(),
                index: None,
            }
        ),
        "View Main() {\n    Text(\"a\") #[translate.y: 2]\n}\n"
    );
}

#[test]
fn a_style_is_spread_after_the_others_and_taken_out_again() {
    let src = "View Main() {\n    Box #[..base, p: 8] {}\n}\n";
    let doc = Document::new(src.to_string()).unwrap();
    let el = node(&doc, &path("Main", &[Step::Child(0)]));
    let attached = applied(
        src,
        &Change::AttachStyle {
            element: el.clone(),
            style: "card".to_string(),
        },
    );
    assert_eq!(
        attached,
        "View Main() {\n    Box #[..base, ..card, p: 8] {}\n}\n"
    );
    assert_eq!(
        applied(
            src,
            &Change::DetachStyle {
                element: el,
                style: "base".to_string(),
                drop_empty_list: true,
            }
        ),
        "View Main() {\n    Box #[p: 8] {}\n}\n"
    );
}

// ---------------------------------------------------------- stale spans

/// A reference whose span no longer matches the file is refused, naming the
/// element, and nothing changes.
#[test]
fn a_stale_reference_is_refused_and_changes_nothing() {
    let src = "View Main() {\n    Column {\n        Text(\"a\")\n        Text(\"b\")\n    }\n}\n";
    let mut doc = Document::new(src.to_string()).unwrap();
    let b = path("Main", &[Step::Child(0), Step::Child(1)]);
    let seen = node(&doc, &b);
    // Someone else inserts above it: its span moves.
    let column = node(&doc, &path("Main", &[Step::Child(0)]));
    doc.apply(&Change::InsertChild {
        container: column,
        index: 0,
        source: "Text(\"first\")".to_string(),
        placement: Placement::Auto,
    })
    .unwrap();
    let before = doc.source().to_string();
    let err = doc
        .apply(&Change::SetAttr {
            element: seen.clone(),
            name: "p".to_string(),
            value: "8".to_string(),
            index: None,
        })
        .unwrap_err();
    assert_eq!(
        err,
        EditError::Stale {
            node: Symbol::intern("Text"),
            path: b.clone()
        }
    );
    assert!(err.to_string().contains("`Text` at Main/0/1"), "{err}");
    assert_eq!(doc.source(), before);
    // A name that is not the one there is stale too, as is a path to nothing.
    let mut renamed = seen.clone();
    renamed.name = Symbol::intern("Image");
    assert!(matches!(
        edit(
            src,
            &Change::Remove {
                element: renamed,
                drop_empty_block: false
            }
        ),
        Err(EditError::Stale { .. })
    ));
    let mut gone = seen;
    gone.path = path("Main", &[Step::Child(0), Step::Child(9)]);
    assert!(matches!(
        edit(src, &Change::Unwrap { element: gone }),
        Err(EditError::Stale { .. })
    ));
}

#[test]
fn refusals_say_why() {
    let src = "View Main() {\n    var n = 0\n    Button(\"go\") => n += 1\n    Row {\n        Text(\"a\")\n    }\n}\n";
    let doc = Document::new(src.to_string()).unwrap();
    let var = node(&doc, &path("Main", &[Step::Child(0)]));
    let button = node(&doc, &path("Main", &[Step::Child(1)]));
    let row = node(&doc, &path("Main", &[Step::Child(2)]));
    let text = node(&doc, &path("Main", &[Step::Child(2), Step::Child(0)]));
    assert!(matches!(
        edit(
            src,
            &Change::Unwrap {
                element: var.clone()
            }
        ),
        Err(EditError::WrongKind { .. })
    ));
    assert!(matches!(
        edit(
            src,
            &Change::Unwrap {
                element: button.clone()
            }
        ),
        Err(EditError::CannotUnwrap { .. })
    ));
    assert!(matches!(
        edit(
            src,
            &Change::MoveTo {
                element: row.clone(),
                container: text.clone(),
                index: 0,
                placement: Placement::Auto,
                drop_empty_block: false,
            }
        ),
        Err(EditError::IntoItself { .. })
    ));
    assert!(matches!(
        edit(
            src,
            &Change::InsertChild {
                container: row.clone(),
                index: 0,
                source: "Text(\"a\") Text(\"b\")".to_string(),
                placement: Placement::Auto
            }
        ),
        Err(EditError::Source { .. })
    ));
    assert!(matches!(
        edit(
            src,
            &Change::Wrap {
                elements: vec![var, row],
                wrapper: Wrapper::Box,
                layout: WrapLayout::Auto,
            }
        ),
        Err(EditError::CannotWrap { .. })
    ));
    assert!(matches!(
        edit(
            src,
            &Change::RemoveAttr {
                element: button,
                attr: AttrKey::Name("p".to_string()),
                drop_empty_list: false
            }
        ),
        Err(EditError::NoSuchAttr { .. })
    ));
    assert!(matches!(
        edit("View Main() { Text( }", &Change::Unwrap { element: text }),
        Err(EditError::Syntax(_))
    ));
}

// -------------------------------------------- the same edit, by hand

/// The file the edits of the next test are made on.
const BY_HAND_SOURCE: &str = "\
View Main() {
    // the list
    Column #[gap: 8] {
        Text(\"Products\") #[size: 20]
        Row {
            Text(\"a\")
            Text(\"b\")
        }
        Button(\"Add\") => add()
    }
}
";

/// Edits of [`BY_HAND_SOURCE`], each with the file someone would write by
/// hand for it (not formatted).
// A table of cases, one edit and one file each.
#[allow(clippy::too_many_lines)]
fn by_hand_cases(doc: &Document) -> Vec<(Change, &'static str)> {
    let at = |steps: &[Step]| node(doc, &path("Main", steps));
    let col = [Step::Child(0)];
    vec![
        (
            Change::Wrap {
                elements: vec![
                    at(&[Step::Child(0), Step::Child(0)]),
                    at(&[Step::Child(0), Step::Child(1)]),
                ],
                wrapper: Wrapper::Element("Box #[p: 4]".to_string()),
                layout: WrapLayout::Auto,
            },
            "View Main() {
  // the list
  Column #[gap: 8] {
  Box #[p: 4] {
  Text(\"Products\") #[size: 20]
  Row {
  Text(\"a\")
  Text(\"b\")
  }
  }
  Button(\"Add\") => add()
  }
}",
        ),
        (
            Change::Unwrap {
                element: at(&[Step::Child(0), Step::Child(1)]),
            },
            "View Main() {
  // the list
  Column #[gap: 8] {
  Text(\"Products\") #[size: 20]
  Text(\"a\")
  Text(\"b\")
  Button(\"Add\") => add()
  }
}",
        ),
        (
            Change::MoveTo {
                element: at(&[Step::Child(0), Step::Child(2)]),
                container: at(&[Step::Child(0), Step::Child(1)]),
                index: 1,
                placement: Placement::Auto,
                drop_empty_block: false,
            },
            "View Main() {
  // the list
  Column #[gap: 8] {
  Text(\"Products\") #[size: 20]
  Row {
  Text(\"a\")
  Button(\"Add\") => add()
  Text(\"b\")
  }
  }
}",
        ),
        (
            Change::InsertChild {
                container: at(&col),
                index: 1,
                source: "Divider".to_string(),
                placement: Placement::Auto,
            },
            "View Main() {
  // the list
  Column #[gap: 8] {
  Text(\"Products\") #[size: 20]
  Divider
  Row {
  Text(\"a\")
  Text(\"b\")
  }
  Button(\"Add\") => add()
  }
}",
        ),
        (
            Change::SetAttr {
                element: at(&col),
                name: "gap".to_string(),
                value: "12".to_string(),
                index: None,
            },
            "View Main() {
  // the list
  Column #[gap:12] {
  Text(\"Products\") #[size: 20]
  Row {
  Text(\"a\")
  Text(\"b\")
  }
  Button(\"Add\") => add()
  }
}",
        ),
        (
            Change::Remove {
                element: at(&col),
                drop_empty_block: false,
            },
            "View Main() {}",
        ),
        (
            Change::SetContent {
                element: at(&[Step::Child(0), Step::Child(2)]),
                index: 0,
                value: "\"Add one\"".to_string(),
            },
            "View Main() {
  // the list
  Column #[gap: 8] {
  Text(\"Products\") #[size: 20]
  Row {
  Text(\"a\")
  Text(\"b\")
  }
  Button(\"Add one\") => add()
  }
}",
        ),
    ]
}

/// Each edit, formatted, is the file someone would write by hand, formatted.
#[test]
fn an_edited_file_formats_as_the_same_edit_made_by_hand() {
    let src = BY_HAND_SOURCE;
    let doc = Document::new(src.to_string()).unwrap();
    for (change, by_hand) in by_hand_cases(&doc) {
        let edited = applied(src, &change);
        let by_hand = format(by_hand).unwrap();
        assert_eq!(format(&edited).unwrap(), by_hand, "{change:?}");
        // The lines it touched are formatted already.
        assert_eq!(edited, by_hand, "{change:?}");
    }
}

// -------------------------------------------------------- still checks

/// Gives each package as not found: an example that needs one is not clean
/// to begin with, and is left out of the property.
struct NoPackages;

impl PackageProvider for NoPackages {
    fn package_files(&mut self, _: &str, package: &str) -> Result<Vec<SourceFile>, String> {
        Err(format!("no package `{package}` here"))
    }
}

/// The errors `byard check` would report on the files of a project: those
/// resolving finds, and those checking each view finds.
fn check(files: &[(String, String)]) -> Vec<String> {
    let program = resolve_program(
        files
            .iter()
            .map(|(name, source)| SourceFile {
                name: name.clone(),
                source: source.clone(),
            })
            .collect(),
        &mut NoPackages,
    );
    let mut errors: Vec<String> = program
        .errors
        .iter()
        .filter(|e| !e.is_warning())
        .map(|e| format!("{e:?}"))
        .collect();
    if !errors.is_empty() {
        return errors;
    }
    let known: Vec<&str> = program.views.iter().map(|v| v.name.as_str()).collect();
    let mut interp = Interpreter::new();
    interp.set_checking(true);
    interp.declare_controllers(&byard_core::cap::provided_names());
    interp.load_views(&program.views);
    let mut frame = byard_core::frame::RenderFrame::new();
    for view in &program.views {
        let tree = interp.lower_view(view, &known);
        interp.tick();
        interp.render(&tree, &mut frame, 1024.0, 768.0);
        frame.clear();
        interp.lower_every_branch();
    }
    errors.extend(
        interp
            .errors()
            .iter()
            .filter(|e| !e.is_warning())
            .map(|e| format!("{e:?}")),
    );
    errors
}

/// Each example project's `src` files, formatted, when they check clean.
fn clean_projects() -> &'static [Vec<(String, String)>] {
    static PROJECTS: std::sync::OnceLock<Vec<Vec<(String, String)>>> = std::sync::OnceLock::new();
    PROJECTS.get_or_init(read_clean_projects)
}

fn read_clean_projects() -> Vec<Vec<(String, String)>> {
    let mut projects = Vec::new();
    let examples = repo_root().join("examples");
    let mut dirs: Vec<_> = std::fs::read_dir(&examples)
        .unwrap()
        .map(|e| e.unwrap().path().join("src"))
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    for dir in dirs {
        let mut paths = Vec::new();
        byd_files(&dir, &mut paths);
        let files: Option<Vec<(String, String)>> = paths
            .iter()
            .map(|p| {
                let name = p.strip_prefix(&dir).ok()?.display().to_string();
                let source = format(&std::fs::read_to_string(p).ok()?).ok()?;
                Some((name, source))
            })
            .collect();
        if let Some(files) = files.filter(|f| !f.is_empty() && check(f).is_empty()) {
            projects.push(files);
        }
    }
    projects
}

/// An edit that keeps what the program means, as a canvas makes them: wrap
/// elements that sit next to each other, take a wrapper away again, insert a
/// label, change a label's text.
fn meaning_keeping(doc: &Document, pick: usize, len: usize, choice: u8) -> Option<Change> {
    let elements: Vec<NodePath> = doc
        .members()
        .into_iter()
        .filter(|p| matches!(doc.member(p), Some(Member::Element(_))))
        .collect();
    let p = elements.get(pick % elements.len().max(1))?;
    let me = doc.node(p)?;
    let Some(Member::Element(element)) = doc.member(p) else {
        return None;
    };
    // Layout is what a canvas rearranges: a view's body and the inside of a
    // `Column`, `Row` or `Box`, where any element may stand.
    let layout = |name: &str| ["Column", "Row", "Box"].contains(&name);
    let (parent, _) = p.parent()?;
    let in_layout = parent.steps.is_empty()
        || matches!(doc.member(&parent), Some(Member::Element(e)) if layout(e.name.as_str()));
    Some(match choice % 4 {
        0 if in_layout => {
            let (parent, index) = p.parent()?;
            let run: Vec<NodeRef> = (index..index + 1 + len % 3)
                .map_while(|i| {
                    let q = parent.clone().child(i);
                    matches!(doc.member(&q), Some(Member::Element(_)))
                        .then(|| doc.node(&q))
                        .flatten()
                })
                .collect();
            Change::Wrap {
                elements: run,
                wrapper: [Wrapper::Column, Wrapper::Row, Wrapper::Box][len % 3].clone(),
                layout: WrapLayout::Auto,
            }
        }
        1 if in_layout && layout(element.name.as_str()) => Change::Unwrap { element: me },
        2 if layout(element.name.as_str()) => Change::InsertChild {
            container: me,
            index: len % (element.children.len() + 1),
            source: "Text(\"added\") // by the canvas".to_string(),
            placement: Placement::Auto,
        },
        3 => {
            let is_text = element.name.as_str() == "Text"
                && matches!(
                    element.content.first().map(|a| &a.value),
                    Some(Expr::StrLit(..))
                );
            if !is_text {
                return None;
            }
            Change::SetContent {
                element: me,
                index: 0,
                value: "\"edited\"".to_string(),
            }
        }
        _ => return None,
    })
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 48, ..ProptestConfig::default() })]

    /// A project that checks clean still does after edits that keep its
    /// meaning, whichever elements they land on.
    #[test]
    fn an_edited_project_that_checked_still_checks(
        project in any::<prop::sample::Index>(),
        file in any::<prop::sample::Index>(),
        steps in prop::collection::vec((any::<usize>(), any::<usize>(), any::<u8>()), 1..4),
    ) {
        let projects = clean_projects();
        prop_assume!(!projects.is_empty());
        let mut files = projects[project.index(projects.len())].clone();
        let at = file.index(files.len());
        let mut doc = Document::new(files[at].1.clone()).unwrap();
        let mut made = Vec::new();
        for (pick, len, choice) in steps {
            let Some(change) = meaning_keeping(&doc, pick, len, choice) else { continue };
            if doc.apply(&change).is_ok() {
                made.push(change);
            }
        }
        files[at].1 = doc.into_source();
        let errors = check(&files);
        prop_assert!(errors.is_empty(), "{} after {made:?}:\n{errors:?}\n{}", files[at].0, files[at].1);
    }
}
