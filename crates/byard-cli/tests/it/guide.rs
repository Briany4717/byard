//! The user guide (`docs/guide`) is checked like code.
//!
//! A guide whose samples stop compiling teaches the wrong thing, and nobody
//! notices until a newcomer pastes one. So every `byld` block in
//! `docs/guide/src/**/*.md` is run through the same steps `byard check` runs
//! (resolve, type check, lower and render every view), and the build fails,
//! naming the file, the line and the diagnostics, when one of them does not
//! hold.
//!
//! # The fence tags
//!
//! | Fence                  | What the test requires                                   |
//! |------------------------|----------------------------------------------------------|
//! | ```` ```byld ````          | A complete file. Zero diagnostics, warnings included.   |
//! | ```` ```byld,fragment ```` | Statements or elements. Wrapped in `View Main() { … }`, then as above. |
//! | ```` ```byld,fails ````    | At least one diagnostic. For showing what an error looks like. |
//! | ```` ```byld,faults ````   | A complete file that checks clean and faults when its first frame is drawn. |
//! | ```` ```byld,ignore ````   | Not checked. Say why in a comment beside it.            |
//! | ```` ```byld,edition2027 ```` | As the plain fence, checked in edition 2027 only (it combines with the others: `byld,fragment,edition2027`). |
//! | ```` ```byld,edition2026 ```` | As the plain fence, checked in edition 2026 only. |
//!
//! A sample with no edition tag is checked in every edition, and must hold
//! in each: a new project is written in the newest one, and a reader whose
//! project is older reads the same page. A sample that shows what one
//! edition does names it.
//!
//! Two more tags keep the prose honest:
//!
//! - ```` ```diagnostic ```` straight after a `fails` or `faults` block quotes the
//!   compiler's words. Every non-empty line must appear in a diagnostic the
//!   block really produces, as `error[Kind]: message`.
//! - ```` ```toml ```` must parse as TOML (`toml,ignore` is skipped).
//! - ```` ```toml,native_views ```` declares native views for the `byld` samples
//!   after it, as `byard.toml` would, so a chapter can show commands on one.
//! - ```` ```toml,platform_views ```` declares platform views for the `byld`
//!   samples after it, as `byard.toml` would.
//! - ```` ```rust,ignore,excerpt ```` is a piece of real Rust: every non-blank
//!   line must appear, as written, in a `.rs` file of the repository or in the
//!   README. (`ignore` keeps mdBook from compiling it; `excerpt` is the tag this
//!   test reads.) A line that is only `// …` marks something left out.
//!
//! # The book
//!
//! `book.toml` and `SUMMARY.md` must exist, every chapter file must be listed
//! in `SUMMARY.md`, and every relative link must point at a file that exists,
//! at a heading that exists when it names one.
//! A link to a file outside the book is written as a GitHub URL under
//! `https://github.com/Briany4717/byard/blob/main/` (or `tree/main`), because
//! the rendered book cannot reach the repository's files; the test checks
//! that the path is there.
//!
//! `docs/guide/CONTRIBUTING.md` says the same in the words of someone writing
//! a chapter.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use byard_compiler::interp::eval::Interpreter;
use byard_compiler::interp::theme::Theme;
use byard_compiler::resolve::{PackageProvider, SourceFile};
use byard_core::frame::RenderFrame;

/// The repository, as the book links to it.
const REPO_URL: &str = "https://github.com/Briany4717/byard/";

pub(crate) fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("the repository root")
}

fn guide_dir() -> PathBuf {
    repo_root().join("docs/guide")
}

// ── Reading the book ────────────────────────────────────────────────────────

/// How a `byld` fence asks to be treated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    /// A complete file with no diagnostics.
    Whole,
    /// Statements wrapped in `View Main() { … }`, with no diagnostics.
    Fragment,
    /// At least one diagnostic.
    Fails,
    /// No diagnostic, and at least one fault as it runs.
    Faults,
    /// Not checked.
    Ignore,
}

/// One fenced block of a chapter.
#[derive(Debug)]
pub(crate) struct Block {
    /// The chapter, relative to the guide's `src/`.
    pub(crate) file: String,
    /// The line of the opening fence, from 1.
    pub(crate) line: usize,
    /// The info string after the fence, split at commas.
    tags: Vec<String>,
    /// The text between the fences, without the fence's own indentation.
    body: String,
}

impl Block {
    pub(crate) fn language(&self) -> &str {
        self.tags.first().map_or("", String::as_str)
    }

    fn has(&self, tag: &str) -> bool {
        self.tags.iter().skip(1).any(|t| t == tag)
    }

    /// Where the block is, as an editor would jump to it.
    fn place(&self) -> String {
        format!("{}:{}", self.file, self.line)
    }
}

/// Every `.md` file under `dir`, sorted, as paths relative to `dir`.
fn markdown_files(dir: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, base: &Path, out: &mut Vec<PathBuf>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .unwrap_or_else(|e| panic!("reading {}: {e}", dir.display()))
            .map(|e| e.expect("a directory entry").path())
            .collect();
        entries.sort();
        for path in entries {
            if path.is_dir() {
                walk(&path, base, out);
            } else if path.extension().is_some_and(|e| e == "md") {
                out.push(path.strip_prefix(base).expect("under base").to_path_buf());
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out
}

/// The fenced blocks of one chapter, in order.
///
/// A fence is three or more backticks; it closes at a line of at least as
/// many. Blocks may be indented (inside a list); the fence's indentation is
/// taken off every line of the body.
pub(crate) fn blocks_of(file: &str, text: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    // (backticks, indent, block being read)
    let mut open: Option<(usize, usize, Block)> = None;
    for (i, raw) in text.lines().enumerate() {
        let line_no = i + 1;
        let trimmed = raw.trim_start();
        let indent = raw.len() - trimmed.len();
        let ticks = trimmed.chars().take_while(|&c| c == '`').count();
        match &mut open {
            None if ticks >= 3 => {
                let info = trimmed[ticks..].trim();
                let tags = info
                    .split(',')
                    .map(|t| t.trim().to_string())
                    .filter(|t| !t.is_empty())
                    .collect();
                open = Some((
                    ticks,
                    indent,
                    Block {
                        file: file.to_string(),
                        line: line_no,
                        tags,
                        body: String::new(),
                    },
                ));
            }
            Some((n, _, _)) if ticks >= *n && trimmed[ticks..].trim().is_empty() => {
                let (_, _, block) = open.take().expect("open");
                blocks.push(block);
            }
            Some((_, indent, block)) => {
                let cut = raw
                    .char_indices()
                    .take(*indent)
                    .take_while(|(_, c)| c.is_whitespace())
                    .count();
                block.body.push_str(&raw[cut..]);
                block.body.push('\n');
            }
            None => {}
        }
    }
    assert!(
        open.is_none(),
        "{file}: a code fence opened at line {} is never closed",
        open.as_ref().map_or(0, |(_, _, b)| b.line)
    );
    blocks
}

/// Every block of every chapter, named by its path from the repository's
/// root.
///
/// A chapter line that is only `{{#include path}}` is replaced by that file
/// when mdBook builds the book, so its blocks are read too, under its own
/// name and line numbers: the error index lives in `byard-compiler`, where
/// `byard explain` reads it, and the guide includes it.
pub(crate) fn all_blocks() -> Vec<Block> {
    let root = repo_root();
    let src = guide_dir().join("src");
    let mut blocks = Vec::new();
    let name = |path: &Path| {
        path.strip_prefix(&root)
            .expect("under the repository")
            .to_string_lossy()
            .replace('\\', "/")
    };
    for rel in markdown_files(&src) {
        let path = src.join(&rel);
        let text = std::fs::read_to_string(&path).expect("a readable chapter");
        blocks.extend(blocks_of(&name(&path), &text));
        for line in text.lines() {
            let Some(included) = line
                .trim()
                .strip_prefix("{{#include ")
                .and_then(|l| l.strip_suffix("}}"))
            else {
                continue;
            };
            let target = path
                .parent()
                .expect("a chapter is in a directory")
                .join(included.trim());
            let target = target
                .canonicalize()
                .unwrap_or_else(|e| panic!("{}: `{line}`: {e}", name(&path)));
            let text = std::fs::read_to_string(&target).expect("a readable include");
            blocks.extend(blocks_of(&name(&target), &text));
        }
    }
    blocks
}

// ── Checking a sample ───────────────────────────────────────────────────────

/// A bare file has no `[dependencies]`, so a `use` in a sample is an error
/// that says so (what `byard check file.byd` does).
pub(crate) struct NoPackages;

impl PackageProvider for NoPackages {
    fn package_files(&mut self, _: &str, _: &str) -> Result<Vec<SourceFile>, String> {
        Err("a sample has no `[dependencies]`".to_string())
    }
}

/// The diagnostics of one complete file, as `file:line:col: error[Kind]:
/// message` lines.
///
/// What `byard check` reports for a project: the program is resolved (parse
/// and type check), then [`check_program`](byard_project::check::check_program)
/// lowers and renders every view and adds the lints, the one function the
/// command and the language server call, so a sample is judged exactly as a
/// reader's file would be.
fn diagnostics_of(src: &str, edition: byard_compiler::edition::Edition) -> Vec<String> {
    let program = byard_compiler::resolve::resolve_program_in(
        vec![SourceFile {
            name: "main.byd".to_string(),
            source: src.to_string(),
        }],
        &mut NoPackages,
        edition,
    );
    byard_project::check::check_program(&program, Theme::byard_base())
        .iter()
        .map(|err| program.source_map.render_line(err))
        .collect()
}

/// The faults of the first frame of a program that checks clean, written as
/// `byard shot` writes them.
fn faults_of(src: &str, edition: byard_compiler::edition::Edition) -> Vec<String> {
    let program = byard_compiler::resolve::resolve_program_in(
        vec![SourceFile {
            name: "main.byd".to_string(),
            source: src.to_string(),
        }],
        &mut NoPackages,
        edition,
    );
    let Some(root) = byard_compiler::parser::ast::root_view(&program.views) else {
        return Vec::new();
    };
    let known: Vec<&str> = program.views.iter().map(|v| v.name.as_str()).collect();
    let mut interp = Interpreter::new();
    interp.set_theme(Theme::byard_base());
    interp.load_views(&program.views);
    let tree = interp.lower_view(root, &known);
    interp.tick();
    interp.render(&tree, &mut RenderFrame::new(), 400.0, 400.0);
    interp
        .take_faults()
        .iter()
        .map(|fault| program.source_map.render_line(fault))
        .collect()
}

/// What a `byld,faults` sample faults with, given what checking it found, or
/// why it is not one.
fn faults_of_a_sound_sample(
    src: &str,
    edition: byard_compiler::edition::Edition,
    found: &[String],
) -> Result<Vec<String>, String> {
    if !found.is_empty() {
        return Err(format!(
            "a `byld,faults` sample must check clean:\n{}",
            indent_lines(found)
        ));
    }
    let faults = faults_of(src, edition);
    if faults.is_empty() {
        return Err("this `byld,faults` sample runs without a fault".to_string());
    }
    Ok(faults)
}

/// The editions a block is checked in: the one its fence names, or every one.
pub(crate) fn editions_of(block: &Block) -> Vec<byard_compiler::edition::Edition> {
    use byard_compiler::edition::Edition;
    let named: Vec<Edition> = Edition::ALL
        .into_iter()
        .filter(|e| {
            block
                .tags
                .iter()
                .any(|t| *t == format!("edition{}", e.as_str()))
        })
        .collect();
    if named.is_empty() {
        Edition::ALL.to_vec()
    } else {
        named
    }
}

/// The text to check for a block, and how many lines the test added above it.
pub(crate) fn source_of(block: &Block, mode: Mode) -> (String, usize) {
    match mode {
        Mode::Fragment => (format!("View Main() {{\n{}}}\n", block.body), 1),
        _ => (block.body.clone(), 0),
    }
}

/// Moves the `main.byd:LINE:COL` of a diagnostic to the chapter's own line
/// numbers, so the message points at the file a reader opens.
fn in_chapter_lines(block: &Block, added: usize, diagnostic: &str) -> String {
    let Some(rest) = diagnostic.strip_prefix("main.byd:") else {
        return diagnostic.to_string();
    };
    let mut parts = rest.splitn(3, ':');
    let (Some(line), Some(col), Some(message)) = (parts.next(), parts.next(), parts.next()) else {
        return diagnostic.to_string();
    };
    let Ok(line) = line.parse::<usize>() else {
        return diagnostic.to_string();
    };
    let line = block.line + line.saturating_sub(added);
    format!("{}:{line}:{col}:{message}", block.file)
}

pub(crate) fn mode_of(block: &Block) -> Result<Mode, String> {
    let mut mode = Mode::Whole;
    for tag in block.tags.iter().skip(1) {
        mode = match tag.as_str() {
            "fragment" => Mode::Fragment,
            "fails" => Mode::Fails,
            "faults" => Mode::Faults,
            "ignore" => Mode::Ignore,
            "edition2026" | "edition2027" => continue,
            other => {
                return Err(format!(
                    "{}: unknown tag `{other}` on a byld block (use fragment, fails, faults, ignore, edition2026 or edition2027)",
                    block.place()
                ));
            }
        };
    }
    Ok(mode)
}

/// What the guide's `byld` samples came to.
#[derive(Default, Debug)]
struct Tally {
    checked: usize,
    fragments: usize,
    fails: usize,
    faults: usize,
    ignored: usize,
}

/// Runs every `byld` block, and every `diagnostic` block that follows a
/// `fails` or `faults` one. Returns what was checked, or every problem found.
fn check_samples(blocks: &[Block]) -> Result<Tally, String> {
    let mut problems = String::new();
    let mut tally = Tally::default();
    // The messages the previous block produced, once per edition it is
    // checked in, for a `diagnostic` block that quotes them.
    let mut shown: Option<(usize, Vec<Vec<String>>)> = None;

    for (index, block) in blocks.iter().enumerate() {
        if block.language() == "toml" && block.has("native_views") {
            declare_views_block(block, &mut problems);
            continue;
        }
        if block.language() == "toml" && block.has("platform_views") {
            declare_platform_views_block(block, &mut problems);
            continue;
        }
        if block.language() == "diagnostic" {
            shown = check_diagnostic_block(index, block, shown, &mut problems);
            continue;
        }
        if block.language() != "byld" {
            continue;
        }
        let mode = match mode_of(block) {
            Ok(mode) => mode,
            Err(message) => {
                let _ = writeln!(problems, "{message}");
                continue;
            }
        };
        if mode == Mode::Ignore {
            tally.ignored += 1;
            continue;
        }
        let (src, added) = source_of(block, mode);
        match mode {
            Mode::Whole => tally.checked += 1,
            Mode::Fragment => tally.fragments += 1,
            Mode::Fails => tally.fails += 1,
            Mode::Faults => tally.faults += 1,
            Mode::Ignore => {}
        }
        let editions = editions_of(block);
        let mut produced = Vec::new();
        for &edition in &editions {
            // Which edition a problem is in, when the sample is checked in more than one.
            let place = if editions.len() > 1 {
                format!("{} (edition {})", block.place(), edition.as_str())
            } else {
                block.place()
            };
            let found = diagnostics_of(&src, edition);
            match mode {
                Mode::Whole | Mode::Fragment => {
                    if !found.is_empty() {
                        let lines: Vec<String> = found
                            .iter()
                            .map(|d| in_chapter_lines(block, added, d))
                            .collect();
                        let _ = writeln!(
                            problems,
                            "{}: this byld sample does not check ({} diagnostic{}):\n{}\n  (a `byld,fails` fence is for a sample that is meant to be wrong)",
                            place,
                            lines.len(),
                            if lines.len() == 1 { "" } else { "s" },
                            indent_lines(&lines)
                        );
                    }
                }
                Mode::Fails => {
                    if found.is_empty() {
                        let _ = writeln!(
                            problems,
                            "{place}: this `byld,fails` sample checks clean, so it shows nothing wrong"
                        );
                    }
                    produced.push(found);
                }
                Mode::Faults => match faults_of_a_sound_sample(&src, edition, &found) {
                    Ok(faults) => produced.push(faults),
                    Err(why) => {
                        let _ = writeln!(problems, "{place}: {why}");
                    }
                },
                Mode::Ignore => {}
            }
        }
        if matches!(mode, Mode::Fails | Mode::Faults) {
            shown = Some((index, produced));
        }
    }

    if problems.is_empty() {
        Ok(tally)
    } else {
        Err(problems)
    }
}

fn indent_lines(lines: &[String]) -> String {
    lines
        .iter()
        .map(|l| format!("    {l}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Checks one `diagnostic` block against the messages of the `fails` or
/// `faults` block just before it, and returns what a later one follows.
fn check_diagnostic_block(
    index: usize,
    block: &Block,
    shown: Option<(usize, Vec<Vec<String>>)>,
    problems: &mut String,
) -> Option<(usize, Vec<Vec<String>>)> {
    let follows = shown.as_ref().is_some_and(|(prev, _)| prev + 1 == index);
    let Some((_, produced)) = shown.as_ref().filter(|_| follows) else {
        let _ = writeln!(
            problems,
            "{}: a `diagnostic` block must come straight after a `byld,fails` or `byld,faults` block",
            block.place()
        );
        return shown;
    };
    for quoted in block.body.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(produced) = produced
            .iter()
            .find(|each| !each.iter().any(|p| p.contains(quoted)))
        {
            let _ = writeln!(
                problems,
                "{}: the guide quotes a diagnostic the sample does not produce:\n    {quoted}\n  it produces:\n{}",
                block.place(),
                indent_lines(produced)
            );
        }
    }
    shown
}

/// Registers the native views a `toml,native_views` block declares, for the
/// samples after it: a native view is not something a bare byld file can
/// declare, and the chapter that shows commands shows them on one.
/// Declares the views a `toml` block is there to declare, if it is one of
/// those, for a caller that has no use for what is wrong with it.
pub(crate) fn declare_views(block: &Block) {
    if block.language() == "toml" && block.has("native_views") {
        let _ = declare_native_views(&block.body);
    }
    if block.language() == "toml" && block.has("platform_views") {
        let _ = declare_platform_views(&block.body);
    }
}

fn declare_views_block(block: &Block, problems: &mut String) {
    if let Err(why) = declare_native_views(&block.body) {
        let _ = writeln!(problems, "{}: {why}", block.place());
    }
}

/// Registers the native views a `toml,native_views` block declares, so the
/// `byld` samples that follow can name them.
fn declare_native_views(body: &str) -> Result<(), String> {
    let table: toml::Table = body.parse().map_err(|e| format!("not valid TOML: {e}"))?;
    let views = byard_project::manifest::parse_native_views(&table)?;
    if views.is_empty() {
        return Err("a `native_views` block declares no `[native_views.Name]`".to_string());
    }
    for view in views {
        byard_core::render::registry::declare(
            &view.name,
            &view.props,
            &view.events,
            &view.commands,
        );
    }
    Ok(())
}

/// Registers the platform views a `toml,platform_views` block declares, for
/// the samples after it.
fn declare_platform_views_block(block: &Block, problems: &mut String) {
    if let Err(why) = declare_platform_views(&block.body) {
        let _ = writeln!(problems, "{}: {why}", block.place());
    }
}

/// Registers the platform views a `toml,platform_views` block declares, so the
/// `byld` samples that follow can name them.
fn declare_platform_views(body: &str) -> Result<(), String> {
    let table: toml::Table = body.parse().map_err(|e| format!("not valid TOML: {e}"))?;
    let views = byard_project::manifest::parse_platform_views(&table)?;
    if views.is_empty() {
        return Err("a `platform_views` block declares no `[platform_views.Name]`".to_string());
    }
    for view in views {
        byard_core::render::platform::declare(
            &view.name,
            &view.props,
            &view.events,
            &view.commands,
        );
    }
    Ok(())
}

// ── The tests ───────────────────────────────────────────────────────────────

/// The reason the guide exists as a test: every sample in it checks.
#[test]
fn every_byld_sample_in_the_guide_checks() {
    // The platform-view chapter names an element whose Rust is not linked into
    // this test, exactly as `byard check` reads it from `[platform_views]`.
    byard_core::render::platform::declare(
        "WebView",
        &[byard_core::render::registry::DeclaredProp {
            name: "url".to_string(),
            ty: byard_core::render::registry::NativePropType::Str,
            layout: false,
        }],
        &["title".to_string()],
        &[],
    );
    let blocks = all_blocks();
    let tally = match check_samples(&blocks) {
        Ok(tally) => tally,
        Err(problems) => panic!("\n{problems}"),
    };
    // A walk that found nothing would pass for the wrong reason.
    assert!(
        tally.checked + tally.fragments >= 40,
        "the guide should hold dozens of checked samples, the walk found {tally:?}"
    );
    eprintln!("guide: {tally:?}");
}

/// A `fails` sample that stops failing, and a `diagnostic` quote that stops
/// matching, are reported: the harness is tested against samples written here.
#[test]
fn the_harness_reports_what_it_should() {
    let chapter = |text: &str| blocks_of("docs/guide/src/probe.md", text);

    // A good file, a good fragment.
    let ok = chapter(
        "```byld\nView Main() { Text(\"hi\") }\n```\n\n```byld,fragment\nText(\"hi\")\n```\n",
    );
    assert!(check_samples(&ok).is_ok());

    // A broken file names the chapter, the line and the diagnostic.
    let broken = chapter("intro\n\n```byld\nView Main() {\n    Box #[colour: 1] {}\n}\n```\n");
    let said = check_samples(&broken).unwrap_err();
    assert!(said.contains("docs/guide/src/probe.md:3"), "{said}");
    assert!(said.contains("probe.md:5:"), "{said}");
    assert!(said.contains("UnknownAttribute"), "{said}");

    // A fragment's line numbers are the chapter's, not the wrapper's.
    let fragment = chapter("```byld,fragment\nText(\"a\")\nBox #[colour: 1] {}\n```\n");
    let said = check_samples(&fragment).unwrap_err();
    assert!(said.contains("probe.md:3:"), "{said}");

    // A `fails` sample must fail.
    let calm = chapter("```byld,fails\nView Main() { Text(\"hi\") }\n```\n");
    assert!(
        check_samples(&calm)
            .unwrap_err()
            .contains("shows nothing wrong")
    );

    // A quoted diagnostic must be real.
    let real = chapter(
        "```byld,fails\nView Main() { Box #[colour: 1] {} }\n```\n```diagnostic\nerror[UnknownAttribute]: unknown attribute `colour`\n```\n",
    );
    assert!(check_samples(&real).is_ok());
    let made_up = chapter(
        "```byld,fails\nView Main() { Box #[colour: 1] {} }\n```\n```diagnostic\nerror[NoSuchThing]: nope\n```\n",
    );
    assert!(
        check_samples(&made_up)
            .unwrap_err()
            .contains("does not produce")
    );

    // A `faults` sample checks clean and faults as it runs.
    let faulting = chapter(
        "```byld,faults\nView Main() {\n    var n = 0\n    Text(\"{1 / n}\")\n}\n```\n```diagnostic\nwarning[DivisionByZero]\n```\n",
    );
    assert_eq!(check_samples(&faulting).unwrap().faults, 1);
    let sound = chapter("```byld,faults\nView Main() { Text(\"hi\") }\n```\n");
    assert!(
        check_samples(&sound)
            .unwrap_err()
            .contains("runs without a fault")
    );

    // A sample with no edition tag holds in every edition, and a problem
    // names the one it is in; a sample that shows one edition names it.
    let ternary = "View Main() {\n    var a = false\n    var b = true\n    Text(a || b ? \"on\" : \"off\")\n}\n";
    let untagged = chapter(&format!("```byld\n{ternary}```\n"));
    let said = check_samples(&untagged).unwrap_err();
    assert!(said.contains("(edition 2026)"), "{said}");
    assert!(!said.contains("(edition 2027)"), "{said}");
    let in_2027 = chapter(&format!("```byld,edition2027\n{ternary}```\n"));
    assert!(check_samples(&in_2027).is_ok());
    let in_2026 = chapter(&format!(
        "```byld,fails,edition2026\n{ternary}```\n```diagnostic\nwarning[MixedTernaryPrecedence]\n```\n"
    ));
    assert!(check_samples(&in_2026).is_ok());
    let both = chapter(&format!(
        "```byld,fails\n{ternary}```\n```diagnostic\nwarning[MixedTernaryPrecedence]\n```\n"
    ));
    assert!(
        check_samples(&both)
            .unwrap_err()
            .contains("(edition 2027): this `byld,fails` sample checks clean")
    );

    // A tag the test does not know is not silently skipped.
    let typo = chapter("```byld,fial\nView Main() {}\n```\n");
    assert!(check_samples(&typo).unwrap_err().contains("unknown tag"));

    // `ignore` is the one way out, and it is counted.
    let skipped = chapter("```byld,ignore\nthis is not byld\n```\n");
    assert_eq!(check_samples(&skipped).unwrap().ignored, 1);

    // Fences inside a list are read, and an unrelated language is left alone.
    let nested = chapter(
        "- item\n\n  ```byld\n  View Main() { Text(\"x\") }\n  ```\n\n```rust\nfn x(\n```\n",
    );
    assert_eq!(check_samples(&nested).unwrap().checked, 1);
}

/// A `toml` block shows a `byard.toml`, so it has to be one.
#[test]
fn every_toml_block_in_the_guide_parses() {
    let mut problems = String::new();
    let mut seen = 0;
    for block in all_blocks()
        .iter()
        .filter(|b| b.language() == "toml" && !b.has("ignore"))
    {
        seen += 1;
        if let Err(e) = block.body.parse::<toml::Table>() {
            let _ = writeln!(problems, "{}: not valid TOML: {e}", block.place());
        }
    }
    assert!(problems.is_empty(), "\n{problems}");
    assert!(seen > 0, "the guide shows no byard.toml at all");
}

// ── Rust excerpts ───────────────────────────────────────────────────────────

/// Every trimmed line of every `.rs` file under `crates/` and `examples/` (a
/// doc comment's lines also without their `///`), and of the README, which is where the shortest `App` example lives.
fn repository_lines() -> std::collections::HashSet<String> {
    fn walk(dir: &Path, out: &mut std::collections::HashSet<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                let name = entry.file_name();
                if name != "target" && !name.to_string_lossy().starts_with('.') {
                    walk(&path, out);
                }
            } else if path.extension().is_some_and(|e| e == "rs") {
                if let Ok(text) = std::fs::read_to_string(&path) {
                    // A doc comment's code is code too: keep the line as it is
                    // and without its `///` or `//!`.
                    for line in text.lines().map(str::trim) {
                        out.insert(line.to_string());
                        if let Some(rest) = line
                            .strip_prefix("///")
                            .or_else(|| line.strip_prefix("//!"))
                        {
                            out.insert(rest.trim().to_string());
                        }
                    }
                }
            }
        }
    }
    let root = repo_root();
    let mut lines = std::collections::HashSet::new();
    walk(&root.join("crates"), &mut lines);
    walk(&root.join("examples"), &mut lines);
    if let Ok(readme) = std::fs::read_to_string(root.join("README.md")) {
        lines.extend(readme.lines().map(|l| l.trim().to_string()));
    }
    lines
}

/// The lines of the `rust,ignore,excerpt` blocks that are not in `known`, as
/// `place: line` messages.
fn missing_excerpt_lines(
    blocks: &[Block],
    known: &std::collections::HashSet<String>,
) -> Vec<String> {
    let mut missing = Vec::new();
    for block in blocks
        .iter()
        .filter(|b| b.language() == "rust" && b.has("excerpt"))
    {
        for (i, line) in block.body.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with("// …") || known.contains(line) {
                continue;
            }
            missing.push(format!(
                "{}:{}: not a line of any Rust file in the repository: {line}",
                block.file,
                block.line + 1 + i
            ));
        }
    }
    missing
}

/// A Rust sample in the guide is a piece of code that builds in CI, quoted.
/// When the API it shows is renamed, the line no longer exists, and this fails.
#[test]
fn every_rust_excerpt_in_the_guide_is_real_code() {
    let blocks = all_blocks();
    let missing = missing_excerpt_lines(&blocks, &repository_lines());
    assert!(missing.is_empty(), "\n{}", missing.join("\n"));
    assert!(
        blocks
            .iter()
            .any(|b| b.language() == "rust" && b.has("excerpt")),
        "the guide quotes no Rust at all"
    );
}

#[test]
fn the_excerpt_check_names_the_line_it_cannot_find() {
    let known: std::collections::HashSet<String> =
        ["fn real() {}".to_string()].into_iter().collect();
    let blocks = blocks_of(
        "probe.md",
        "x\n\n```rust,ignore,excerpt\n    fn real() {}\n    // …\n\n    fn invented() {}\n```\n```rust,ignore\nfn unchecked() {}\n```\n",
    );
    let missing = missing_excerpt_lines(&blocks, &known);
    assert_eq!(missing.len(), 1, "{missing:?}");
    assert!(missing[0].contains("probe.md:7"), "{missing:?}");
    assert!(missing[0].contains("fn invented() {}"), "{missing:?}");
}

// ── Links and the table of contents ─────────────────────────────────────────

/// The targets of the inline links (`[text](target)`) on one line, skipping
/// code spans, with an image's `!` ignored.
fn link_targets(line: &str) -> Vec<String> {
    let mut targets = Vec::new();
    let mut in_code = false;
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '`' => in_code = !in_code,
            ']' if !in_code && chars.get(i + 1) == Some(&'(') => {
                let start = i + 2;
                if let Some(len) = chars[start..].iter().position(|&c| c == ')') {
                    let target: String = chars[start..start + len].iter().collect();
                    // `[text](target "title")` keeps only the target.
                    let target = target.split_whitespace().next().unwrap_or("").to_string();
                    targets.push(target);
                    i = start + len;
                }
            }
            _ => {}
        }
        i += 1;
    }
    targets
}

/// The anchor mdBook gives a heading: lower case, spaces to `-`, and nothing
/// but letters, digits, `-` and `_` kept.
fn slug(heading: &str) -> String {
    heading
        .trim()
        .chars()
        .filter_map(|c| match c {
            c if c.is_alphanumeric() => Some(c.to_ascii_lowercase()),
            '-' | '_' => Some(c),
            c if c.is_whitespace() => Some('-'),
            _ => None,
        })
        .collect()
}

/// Whether `file` has a heading whose anchor is `fragment`.
fn has_heading(file: &Path, fragment: &str) -> bool {
    let Ok(text) = std::fs::read_to_string(file) else {
        return false;
    };
    let mut in_fence = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
        } else if !in_fence
            && line.starts_with('#')
            && slug(line.trim_start_matches('#')) == fragment
        {
            return true;
        }
    }
    false
}

/// The anchor of the heading line `line` of a chapter is under, empty before
/// the first.
pub(crate) fn section_at(chapter: &str, line: usize) -> String {
    let mut in_fence = false;
    let mut heading = "";
    for text in chapter.lines().take(line) {
        if text.trim_start().starts_with("```") {
            in_fence = !in_fence;
        } else if !in_fence && text.starts_with('#') {
            heading = text;
        }
    }
    slug(heading.trim_start_matches('#'))
}

/// Why a link does not lead anywhere, or `None` when it does.
fn broken_link(chapter: &Path, target: &str) -> Option<String> {
    if target.is_empty() {
        return Some("an empty link".to_string());
    }
    if target.starts_with("mailto:") {
        return None;
    }
    if let Some(path) = target
        .strip_prefix(&format!("{REPO_URL}blob/main/"))
        .or_else(|| target.strip_prefix(&format!("{REPO_URL}tree/main/")))
    {
        let path = path.split('#').next().unwrap_or(path);
        return (!repo_root().join(path).exists())
            .then(|| format!("`{path}` is not in the repository"));
    }
    if target.contains("://") {
        return None;
    }
    let (file, fragment) = match target.split_once('#') {
        Some((file, fragment)) => (file, Some(fragment)),
        None => (target, None),
    };
    // `#heading` alone is a heading of this chapter.
    let resolved = if file.is_empty() {
        chapter.to_path_buf()
    } else {
        chapter
            .parent()
            .expect("a chapter has a directory")
            .join(file)
    };
    if !resolved.exists() {
        return Some(format!("{} does not exist", resolved.display()));
    }
    // A link out of the book would work in the repository and 404 in the
    // rendered book.
    let src = guide_dir().join("src");
    let inside = resolved
        .canonicalize()
        .is_ok_and(|p| p.starts_with(src.canonicalize().expect("src")));
    if !inside {
        return Some(format!(
            "{file} is outside the book: link to it as {REPO_URL}blob/main/<path> so the rendered book can reach it"
        ));
    }
    match fragment {
        Some(fragment) if !fragment.is_empty() && !has_heading(&resolved, fragment) => {
            Some(format!(
                "{} has no heading that becomes `#{fragment}`",
                resolved.display()
            ))
        }
        _ => None,
    }
}

#[test]
fn the_book_is_a_book_and_every_link_in_it_leads_somewhere() {
    let guide = guide_dir();
    let src = guide.join("src");
    assert!(
        std::fs::read_to_string(guide.join("book.toml"))
            .expect("docs/guide/book.toml")
            .contains("[book]"),
        "book.toml has no [book] table"
    );
    let summary_path = src.join("SUMMARY.md");
    let summary = std::fs::read_to_string(&summary_path).expect("docs/guide/src/SUMMARY.md");

    let mut problems = String::new();

    // Every link of every chapter, SUMMARY.md's included.
    let mut linked: Vec<PathBuf> = Vec::new();
    for rel in markdown_files(&src) {
        let path = src.join(&rel);
        let text = std::fs::read_to_string(&path).expect("a readable chapter");
        let mut in_fence = false;
        for (i, line) in text.lines().enumerate() {
            if line.trim_start().starts_with("```") {
                in_fence = !in_fence;
                continue;
            }
            if in_fence {
                continue;
            }
            for target in link_targets(line) {
                if let Some(why) = broken_link(&path, &target) {
                    let _ = writeln!(
                        problems,
                        "docs/guide/src/{}:{}: link `{target}`: {why}",
                        rel.display(),
                        i + 1
                    );
                } else if path == summary_path {
                    let file = target.split('#').next().unwrap_or(&target);
                    if Path::new(file)
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
                    {
                        linked.push(src.join(file));
                    }
                }
            }
        }
    }

    // A chapter nobody can reach from the sidebar is a chapter nobody reads.
    for rel in markdown_files(&src) {
        if rel == Path::new("SUMMARY.md") {
            continue;
        }
        let full = src.join(&rel);
        if !linked.iter().any(|l| l == &full) {
            let _ = writeln!(
                problems,
                "docs/guide/src/{}: not listed in SUMMARY.md",
                rel.display()
            );
        }
    }
    assert!(
        summary.contains("](") && !linked.is_empty(),
        "SUMMARY.md lists no chapters"
    );
    assert!(problems.is_empty(), "\n{problems}");
}

#[test]
fn the_link_checker_catches_a_missing_file() {
    let chapter = guide_dir().join("src/README-probe.md");
    assert!(broken_link(&chapter, "no-such-chapter.md").is_some());
    assert!(broken_link(&chapter, "https://example.com/x").is_none());
    assert!(broken_link(&chapter, "#a-heading").is_some());
    let intro = guide_dir().join("src/introduction.md");
    assert!(broken_link(&intro, "#two-halves").is_none());
    assert!(broken_link(&intro, "getting-started.md#what-you-need").is_none());
    assert!(broken_link(&intro, "getting-started.md#no-such-heading").is_some());
    assert_eq!(slug("`byard new` & friends"), "byard-new--friends");
    assert!(
        broken_link(
            &chapter,
            "https://github.com/Briany4717/byard/blob/main/no/such/file.rs"
        )
        .is_some()
    );
    assert!(
        broken_link(
            &chapter,
            "https://github.com/Briany4717/byard/blob/main/README.md#status"
        )
        .is_none()
    );
    assert_eq!(
        link_targets("see [a](x.md#y), `[b](no.md)` and ![c](d.png \"t\")"),
        vec!["x.md#y".to_string(), "d.png".to_string()]
    );
}
