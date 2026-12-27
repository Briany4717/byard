//! Spanish localization trap tests: coverage, unused keys, placeholder
//! parity, ID collisions, static check in Spanish, live switching, bilingual
//! search, and layout fit across English and Spanish.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use byard_compiler::lexer::{Token, lex};
use byard_compiler::words::{Catalog, texts};
use byard_project::manifest::Manifest;
use iris::Start;
use iris::canvas::props::Group as PropGroup;
use iris::finder::actions::ACTIONS;
use iris::finder::fuzzy::Matcher;
use iris::finder::index::Kind as FinderKind;
use iris::settings::{Prefs, Settings, TABLE};
use iris::words::{self, Language};

use crate::common::{Glow, inventory, run_dir, scratch};

const WAIT: Duration = Duration::from_secs(15);

/// Non-translatable strings in `.byd` files: icons, look values, states,
/// severities, keyboard keys, code/IDs, and proper nouns.
const ALLOWED_BYD_TEXTS: &[&str] = &[
    "jpeg",
    "jpg",
    "example", // File extensions and Cargo target kind.
    // Empty, punctuation, and format glue.
    "",
    " ",
    ", ",
    " / ",
    " - ",
    " \u{2013} ",
    " \u{00b7} ",
    ": ",
    ". ",
    "...",
    "(",
    ")",
    "[",
    "]",
    "{",
    "}",
    "+",
    "-",
    "/",
    "*",
    "=",
    "\n",
    "\u{00d7}",
    "\u{25be}",
    "\u{25b8}",
    "\u{2022}",
    "\u{2026}",
    "\u{2192}",
    "\u{21b5}",
    // Proper nouns and product/language names.
    "Iris",
    "Byard",
    "Rust",
    "byld",
    "TOML",
    "JSON",
    "Git",
    "GitHub",
    "English",
    "Espa\u{00f1}ol",
    "LSP",
    "UI",
    "CLI",
    "CPU",
    "GPU",
    "API",
    "ID",
    "URL",
    "SVG",
    "PNG",
    "HTML",
    "CSS",
    // Modes, tabs, and canonical IDs.
    "design",
    "code",
    "live",
    "light",
    "dark",
    "both",
    "system",
    "all",
    "files",
    "views",
    "previews",
    "tokens",
    "actions",
    "settings",
    "problems",
    "debug",
    "canvas",
    "project",
    "folder",
    "file",
    "view",
    "element",
    "elements",
    "calls",
    "state",
    "when",
    "for",
    "match",
    "function",
    "type",
    "trait",
    "module",
    "value",
    "byd",
    "toml",
    "rust",
    "image",
    "font",
    "text",
    "entry",
    "default",
    "user",
    "compact",
    "comfortable",
    "spacious",
    "left",
    "right",
    "top",
    "bottom",
    "center",
    "none",
    "always",
    "selection",
    "boundary",
    "trailing",
    "Appearance",
    "Editor",
    "Layout",
    "Input",
    "Media",
    "Shapes",
    "Views",
    // Severities, statuses, and look values.
    "error",
    "warning",
    "info",
    "hint",
    "bare",
    "lit",
    "plain",
    "ok",
    "failed",
    "ignored",
    "running",
    "paused",
    "stopped",
    "building",
    "starting",
    "done",
    "pending",
    "sent",
    "streaming",
    "connecting",
    "ended",
    "modified",
    "added",
    "removed",
    "saved",
    "unsaved",
    "size",
    "position",
    "margin",
    "border",
    "padding",
    "content",
    // Keyboard keys and chord names.
    "Delete",
    "Backspace",
    "Enter",
    "Escape",
    "Tab",
    "Space",
    "F9",
    "F10",
    "F11",
    "F5",
    "ArrowDown",
    "ArrowUp",
    "ArrowLeft",
    "ArrowRight",
    "PageDown",
    "PageUp",
    "Home",
    "End",
    "mod+s",
    "mod+z",
    "mod+shift+z",
    "mod+f",
    "mod+r",
    "mod+p",
    "mod+,",
    "mod+-",
    "mod+.",
    "mod+1",
    "mod+5",
    "mod+6",
    "mod+7",
    "mod+8",
    "mod+9",
    "mod+=",
    "mod+alt+Left",
    "mod+alt+Right",
    "mod+alt+b",
    "mod+alt+t",
    "mod+b",
    "mod+d",
    "mod+f5",
    "mod+k",
    "mod+o",
    "mod+shift+[",
    "mod+shift+]",
    "mod+shift+b",
    "mod+shift+e",
    "mod+shift+f12",
    "mod+shift+f5",
    "mod+shift+i",
    "mod+shift+n",
    "mod+shift+p",
    "mod+shift+s",
    "mod+shift+t",
    "mod+w",
    "alt+1",
    "alt+2",
    "alt+3",
    "alt+f5",
    "alt+f7",
    "ctrl+g",
    "ctrl+shift+tab",
    "ctrl+space",
    "ctrl+tab",
    "ctrl+y",
    "escape",
    "F3",
    "f2",
    "f3",
    "f4",
    "f5",
    "f6",
    "f7",
    "f8",
    "f9",
    "f10",
    "f11",
    "shift+f3",
    "shift+f5",
    "shift+f8",
    "shift+f11",
    // Icon names referenced directly in `.byd` files.
    "arrow-up",
    "chevron-down",
    "chevron-right",
    "chevron-up",
    "moon",
    "panel-left",
    "panel-right",
    "play",
    "plug",
    "plus",
    "pulse",
    "sun",
    // File extensions, paths, glob patterns, and template syntax.
    "byard.toml",
    "Cargo.toml",
    "settings.json",
    "src/main.byd",
    "iris-feedback.html",
    "byld-lsp",
    "UTF-8",
    "assets/icons/{name}.svg",
    "assets/icons/drops/{name}.svg",
    "*.byd",
    "*.rs",
    "*.toml",
    ".byd",
    ".png",
    ".rs",
    ".svg",
    ".toml",
    "html",
    "md",
    "otf",
    "png",
    "rs",
    "svg",
    "ttf",
    "txt",
    "**/.DS_Store",
    "**/.byard",
    "**/.git",
    "**/.hg",
    "**/.idea",
    "**/.jj",
    "**/.svn",
    "**/Thumbs.db",
    "**/node_modules",
    "**/target",
    "$\\{activeEditorShort\\}",
    "$\\{appName\\}",
    "$\\{fileName\\}",
    "$\\{projectName\\}",
    "$\\{projectName\\}$\\{separator\\}$\\{appName\\}",
    "$\\{rootName\\}",
    "$\\{separator\\}",
    "\\n",
    "0x",
    "#",
    "#{hex}",
    // Element, type, and syntax identifiers.
    "Box",
    "Button",
    "Column",
    "Row",
    "Text",
    "Extracted",
    "Aa",
    "1fr",
    "1fr 1fr",
    "bool",
    "choice",
    "class",
    "comment",
    "event",
    "inline",
    "keyword",
    "number",
    "operator",
    "property",
    "string",
    "style",
    "theme",
    "token",
    "tuple",
    "var",
    "true",
    "a",
    "e",
    "i",
    "n",
    "o",
    "u",
    "x",
    // Prefixed internal IDs and action IDs.
    "sec:appearance",
    "grp:input",
    "grp:layout",
    "grp:media",
    "grp:shapes",
    "grp:text",
    "grp:views",
    "cargo:build",
    "cargo:clippy",
    "cargo:fmt",
    "cargo:test",
    "step:go",
    "step:into",
    "step:out",
    "step:over",
    "step:pause",
    "iris:output",
    "plugin:",
    "telemetry.metrics",
    "theme.dark",
    "theme.light",
    "theme.mode",
    "synKey",
    "synName",
    "synNumber",
    "synString",
    // Setting, mode, and status IDs.
    "action",
    "again",
    "asks",
    "attributes",
    "auto",
    "azure",
    "back",
    "bar",
    "blank",
    "buffer_font_size",
    "caret",
    "changed",
    "clean",
    "clippy",
    "close_tab",
    "collapse",
    "column",
    "copy",
    "desktop",
    "detach",
    "detect",
    "directories_first",
    "disabled",
    "doc",
    "edge",
    "editor_width",
    "else",
    "enabled",
    "end",
    "expand",
    "fallback",
    "fault",
    "fix",
    "fixed",
    "fmt",
    "forward",
    "found",
    "frames",
    "go",
    "gone",
    "ground",
    "gutter",
    "hidden",
    "history",
    "horizontal",
    "hover",
    "idle",
    "indent",
    "indent_aware",
    "into",
    "keys",
    "launchpad",
    "left_neighbour",
    "length",
    "line",
    "link",
    "list",
    "locked",
    "long",
    "made",
    "main",
    "menu",
    "minimize",
    "neighbour",
    "never",
    "notifications",
    "off",
    "on_focus_change",
    "on_typing",
    "on_window_change",
    "one_page",
    "out",
    "output",
    "over",
    "own",
    "page",
    "phone",
    "pinned",
    "preferred_line_length",
    "pressure",
    "preview",
    "project_settings",
    "radius",
    "ready",
    "redo",
    "reformat",
    "reopen_tab",
    "row",
    "same",
    "save",
    "save_all",
    "screen",
    "settings_file",
    "sheet",
    "short",
    "steps",
    "stops",
    "switch",
    "syntax_aware",
    "tablet",
    "test",
    "tests",
    "then",
    "toggle",
    "trace",
    "undo",
    "unset",
    "untrusted",
    "update",
    "uses",
    "vertical",
    "welcome",
    "wide",
    "workspace",
    // Preview sample names in `firststeps.byd`.
    "a tip",
    "the last one",
    // Format templates with short prefixes or units outside `{...}`.
    "e{live.picked}",
    "when {w.label}",
    "{(took / 100).toFloat() / 10} s",
    "{call.ms} ms",
    "{call.name} {call.ms} ms",
    "{s.name} {s.ms} ms",
    "{tel.frame} ms",
    "{took / 60000} min {(took % 60000) / 1000} s",
    // Action IDs.
    "recent",
    "new",
    "rename",
    "open",
    "close",
    "check",
    "editor",
    "run",
    "stop",
    "build",
    "search",
    "feedback",
    "plugins",
    "themes",
    "guides",
    "shortcuts",
];

/// Canonical IDs, severities, states, key names, looks, and box-model names
/// that must never be used as translation keys in `es.toml`.
const COLLISION_IDS: &[&str] = &[
    "error",
    "warning",
    "info",
    "bare",
    "lit",
    "plain",
    "ok",
    "failed",
    "ignored",
    "running",
    "paused",
    "stopped",
    "building",
    "starting",
    "done",
    "pending",
    "sent",
    "streaming",
    "connecting",
    "live",
    "ended",
    "entry",
    "file",
    "files",
    "folder",
    "view",
    "element",
    "elements",
    "calls",
    "Delete",
    "Backspace",
    "Enter",
    "Escape",
    "Tab",
    "F9",
    "ArrowDown",
    "ArrowUp",
    "PageDown",
    "PageUp",
    "dark",
    "light",
    "both",
    "system",
    "byld",
    "Rust",
    "Text",
    "English",
    "Espa\u{00f1}ol",
    "size",
    "position",
    "margin",
    "border",
    "padding",
    "content",
];

/// Palette group display names from `crates/iris/src/canvas/structure.rs`.
/// `"Text"` is handled directly in Rust rather than `es.toml`.
const STRUCTURE_GROUPS: &[&str] = &["Layout", "Input", "Media", "Shapes", "Views"];

/// Palette group IDs from `crates/iris/src/canvas/structure.rs`.
const PALETTE_GROUP_IDS: &[&str] = &[
    "grp:layout",
    "grp:text",
    "grp:input",
    "grp:media",
    "grp:shapes",
    "grp:views",
];

fn iris_src() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

fn es_toml_map() -> BTreeMap<String, String> {
    let text = std::fs::read_to_string(iris_src().join("es.toml")).unwrap();
    words::parse_catalog_map(&text).unwrap()
}

fn byd_files() -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(iris_src())
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "byd"))
        .collect();
    files.sort();
    files
}

fn rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            rs_files(&path, out);
        } else if path.extension().is_some_and(|x| x == "rs") {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name != "tests.rs" && name != "words.rs" {
                out.push(path);
            }
        }
    }
}

/// Finds the closing quote of a string literal inside `{...}` braces.
fn closing_quote(bytes: &[u8], mut at: usize, end: usize) -> usize {
    let mut open = 0_usize;
    while at < end {
        match bytes[at] {
            b'\\' => at += 1,
            b'{' => open += 1,
            b'}' => open = open.saturating_sub(1),
            b'"' if open == 0 => return at,
            b'"' => at = closing_quote(bytes, at + 1, end),
            _ => {}
        }
        at += 1;
    }
    end
}

/// Walks a single string literal using the same outer-before-inner rule as
/// `byard_compiler::words::Catalog::put_in`.
fn collect_untranslated<'a>(
    source: &'a str,
    start: usize,
    end: usize,
    catalog: &Catalog,
    out: &mut BTreeSet<&'a str>,
) {
    let text = &source[start..end];
    if catalog.get(text).is_some() {
        return;
    }
    let bytes = source.as_bytes();
    let mut at = start;
    let mut open = 0_usize;
    while at < end {
        match bytes[at] {
            b'\\' => at += 1,
            b'{' => open += 1,
            b'}' => open = open.saturating_sub(1),
            b'"' if open > 0 => {
                let close = closing_quote(bytes, at + 1, end);
                collect_untranslated(source, at + 1, close, catalog, out);
                at = close;
            }
            _ => {}
        }
        at += 1;
    }
    if !is_pure_expr(text) {
        out.insert(text);
    }
}

fn is_pure_expr(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut depth = 0_usize;
    let mut saw_brace = false;
    while i < bytes.len() {
        let b = bytes[i];
        if depth > 0 {
            match b {
                b'\\' => i += 1,
                b'{' => depth += 1,
                b'}' => depth -= 1,
                _ => {}
            }
        } else if b == b'{' {
            saw_brace = true;
            depth = 1;
        } else if b == b'\\' && matches!(bytes.get(i + 1), Some(b'n' | b'r' | b't')) {
            i += 1;
        } else if b.is_ascii_alphabetic() {
            return false;
        }
        i += 1;
    }
    saw_brace && depth == 0
}

/// Extracts icon names listed in `parts.byd` (`let withDrop = [...]` and
/// `fn rowIcon(...)`).
fn parts_icon_names() -> BTreeSet<String> {
    let source = std::fs::read_to_string(iris_src().join("parts.byd")).unwrap();
    let mut names = BTreeSet::new();
    if let Some(start) = source.find("let withDrop = [")
        && let Some(rel_end) = source[start..].find(']')
    {
        for lit in quoted_literals(&source[start..start + rel_end]) {
            names.insert(lit);
        }
    }
    if let Some(start) = source.find("fn rowIcon(")
        && let Some(rel_end) = source[start..].find("\n}")
    {
        let body = &source[start..start + rel_end];
        for line in body.lines() {
            if let Some((_, rhs)) = line.split_once("=>") {
                for lit in quoted_literals(rhs) {
                    names.insert(lit);
                }
            }
        }
    }
    names
}

fn quoted_literals(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        // Skip line comments.
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Skip nested block comments.
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            let mut depth = 1_usize;
            while i + 1 < bytes.len() && depth > 0 {
                if bytes[i] == b'/' && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        // Skip char literals (such as `'"'` or `'\''`) without confusing lifetimes.
        if bytes[i] == b'\'' {
            if i + 2 < bytes.len() && bytes[i + 2] == b'\'' && bytes[i + 1] != b'\\' {
                i += 3;
                continue;
            }
            if i + 3 < bytes.len() && bytes[i + 1] == b'\\' && bytes[i + 3] == b'\'' {
                i += 4;
                continue;
            }
            i += 1;
            continue;
        }
        // Handle raw string literals (`r"..."`, `r#"..."#`, etc.).
        if bytes[i] == b'r' {
            let mut hashes = 0_usize;
            let mut j = i + 1;
            while j < bytes.len() && bytes[j] == b'#' {
                hashes += 1;
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'"' {
                let start = j + 1;
                j += 1;
                while j < bytes.len() {
                    if bytes[j] == b'"' {
                        let mut k = 0_usize;
                        while k < hashes && j + 1 + k < bytes.len() && bytes[j + 1 + k] == b'#' {
                            k += 1;
                        }
                        if k == hashes {
                            out.push(String::from(&s[start..j]));
                            i = j + 1 + hashes;
                            break;
                        }
                    }
                    j += 1;
                }
                if j >= bytes.len() {
                    break;
                }
                continue;
            }
        }
        if bytes[i] == b'"' {
            let start = i + 1;
            i += 1;
            while i < bytes.len() && bytes[i] != b'"' {
                if bytes[i] == b'\\' {
                    i += 1;
                }
                i += 1;
            }
            if i < bytes.len() {
                out.push(unescape_rust_str(&s[start..i]));
            }
        }
        i += 1;
    }
    out
}

/// Unescapes common Rust string literal escapes (`\n`, `\r`, `\t`, `\"`,
/// `\'`, `\\`, `\u{...}`) and `\` line continuations.
fn unescape_rust_str(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('\n') => {
                while chars.peek().is_some_and(|ch| ch.is_whitespace()) {
                    chars.next();
                }
            }
            Some('\r') => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                while chars.peek().is_some_and(|ch| ch.is_whitespace()) {
                    chars.next();
                }
            }
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('0') => out.push('\0'),
            Some('"') => out.push('"'),
            Some('\'') => out.push('\''),
            Some('u') => {
                if chars.next() == Some('{') {
                    let mut hex = String::new();
                    for h in chars.by_ref() {
                        if h == '}' {
                            break;
                        }
                        hex.push(h);
                    }
                    if let Ok(code) = u32::from_str_radix(&hex, 16)
                        && let Some(ch) = char::from_u32(code)
                    {
                        out.push(ch);
                    }
                }
            }
            Some('\\') | None => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
        }
    }
    out
}

/// Strips a trailing `#[cfg(test)] mod ...` block while keeping production
/// code that follows single `#[cfg(test)]` helper items.
fn prod_source(source: &str) -> &str {
    let mut rest = source;
    let mut offset = 0_usize;
    while let Some(idx) = rest.find("#[cfg(test)]") {
        let abs = offset + idx;
        let after = source[abs + "#[cfg(test)]".len()..].trim_start();
        if after.starts_with("mod ") {
            return &source[..abs];
        }
        offset = abs + "#[cfg(test)]".len();
        rest = &source[offset..];
    }
    source
}

/// Finds string literals passed as the second argument to `words::tr(`,
/// `words::tr_dyn(`, or `words::say(`.
fn scan_words_calls(source: &str, out: &mut BTreeSet<String>) {
    for needle in [
        "words::label(",
        "words::tr(",
        "words::tr_dyn(",
        "words::say(",
    ] {
        let mut rest = source;
        while let Some(pos) = rest.find(needle) {
            let after = &rest[pos + needle.len()..];
            if let Some(comma) = after.find(',') {
                let arg = after[comma + 1..].trim_start();
                if let Some(stripped) = arg.strip_prefix('"') {
                    let bytes = stripped.as_bytes();
                    let mut i = 0;
                    while i < bytes.len() && bytes[i] != b'"' {
                        if bytes[i] == b'\\' {
                            i += 1;
                        }
                        i += 1;
                    }
                    if i < bytes.len() {
                        out.insert(unescape_rust_str(&stripped[..i]));
                    }
                }
            }
            rest = after;
        }
    }
}

/// Collects every `{...}` placeholder expression in `text`, respecting `\`
/// escapes and nested braces, sorted for order-independent comparison.
fn placeholders(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == b'{' {
            let start = i + 1;
            let mut depth = 1_usize;
            i += 1;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'{' {
                    depth += 1;
                } else if bytes[i] == b'}' {
                    depth -= 1;
                }
                i += 1;
            }
            if depth == 0 {
                found.push(String::from(&text[start..i - 1]));
            }
            continue;
        }
        i += 1;
    }
    found.sort();
    found
}

fn prop_group_titles() -> [&'static str; 5] {
    [
        PropGroup::Parameters.title(),
        PropGroup::Layout.title(),
        PropGroup::Look.title(),
        PropGroup::Events.title(),
        PropGroup::Other.title(),
    ]
}

/// Collects `.byd` literals used in comparisons (`== "..."`, `!= "..."`),
/// `Icon(name: "...")`, or `look: "..."`.
fn byd_comparison_literals(source: &str, out: &mut BTreeSet<String>) {
    for needle in ["==", "!=", "look:"] {
        let mut rest = source;
        while let Some(pos) = rest.find(needle) {
            let after = rest[pos + needle.len()..].trim_start();
            if let Some(stripped) = after.strip_prefix('"') {
                let bytes = stripped.as_bytes();
                let mut i = 0;
                while i < bytes.len() && bytes[i] != b'"' {
                    if bytes[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                if i < bytes.len() {
                    out.insert(unescape_rust_str(&stripped[..i]));
                }
            }
            rest = after;
        }
    }
    let mut rest = source;
    while let Some(pos) = rest.find("Icon(") {
        let after = &rest[pos + "Icon(".len()..];
        let trimmed = after.trim_start();
        if let Some(name_rest) = trimmed.strip_prefix("name:") {
            let val = name_rest.trim_start();
            if let Some(stripped) = val.strip_prefix('"') {
                let bytes = stripped.as_bytes();
                let mut i = 0;
                while i < bytes.len() && bytes[i] != b'"' {
                    if bytes[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                if i < bytes.len() {
                    out.insert(unescape_rust_str(&stripped[..i]));
                }
            }
        }
        rest = after;
    }
}

#[test]
fn every_byd_text_is_translated_or_explicitly_allowed() {
    let catalog = words::catalog(Language::Es).unwrap();
    let icons = parts_icon_names();
    let allow: BTreeSet<&str> = ALLOWED_BYD_TEXTS.iter().copied().collect();
    let mut missing: Vec<String> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();

    for path in byd_files() {
        let source = std::fs::read_to_string(&path).unwrap();
        let file = path.file_name().and_then(|n| n.to_str()).unwrap_or("?");
        let mut untranslated = BTreeSet::new();
        for (token, span) in lex(&source).tokens {
            if token != Token::StrLit {
                continue;
            }
            let (start, end) = (span.start as usize, span.end as usize);
            let quotes = if source[start..end].starts_with("\"\"\"") {
                3
            } else {
                1
            };
            collect_untranslated(
                &source,
                start + quotes,
                end - quotes,
                &catalog,
                &mut untranslated,
            );
        }
        for text in untranslated {
            if allow.contains(text) || icons.contains(text) {
                continue;
            }
            // Skip pure single-character symbols or numbers.
            if text.chars().all(|c| !c.is_ascii_alphabetic()) {
                continue;
            }
            if seen.insert(String::from(text)) {
                missing.push(format!("{file}: {text:?}"));
            }
        }
    }
    missing.sort();
    assert!(
        missing.is_empty(),
        "untranslated .byd texts ({}):\n{}",
        missing.len(),
        missing.join("\n")
    );
}

#[test]
fn every_setting_action_and_rust_key_is_in_the_catalog() {
    let es = es_toml_map();
    let mut missing: BTreeSet<String> = BTreeSet::new();
    let mut check = |label: &str, key: &str| {
        if !key.is_empty() && !es.contains_key(key) {
            missing.insert(format!("{label}: {key:?}"));
        }
    };

    for setting in TABLE {
        check("setting.section", setting.section);
        check("setting.group", setting.group);
        check("setting.title", setting.title);
        check("setting.says", setting.says);
        if let iris::settings::Kind::Choice(choices) = setting.kind {
            for (_, name) in choices {
                if *name != "English" && *name != "Espa\u{00f1}ol" {
                    check("setting.choice", name);
                }
            }
        }
    }
    check("setting.origin", "Iris's own");
    check("setting.none", "None");

    for action in ACTIONS {
        check("action.name", action.name);
        if !action.words.is_empty() {
            check("action.words", action.words);
        }
    }

    for kind in FinderKind::ALL {
        check("finder.heading", kind.heading());
    }
    for title in prop_group_titles() {
        check("props.group", title);
    }
    for group in STRUCTURE_GROUPS {
        check("structure.group", group);
    }

    let mut files = Vec::new();
    rs_files(&iris_src(), &mut files);
    let mut rust_keys = BTreeSet::new();
    for path in files {
        let content = std::fs::read_to_string(&path).unwrap();
        scan_words_calls(prod_source(&content), &mut rust_keys);
    }
    for key in rust_keys {
        check("rust", &key);
    }

    assert!(
        missing.is_empty(),
        "keys missing from es.toml ({}):\n{}",
        missing.len(),
        missing.into_iter().collect::<Vec<_>>().join("\n")
    );
}

#[test]
fn no_unused_keys_and_valid_placeholders_and_no_em_dashes() {
    let es = es_toml_map();
    assert!(
        !es.contains_key("English"),
        "English must not be translated"
    );
    assert!(
        !es.contains_key("Espa\u{00f1}ol"),
        "Espa\u{00f1}ol must not be translated"
    );

    let mut em_dashes = Vec::new();
    let mut bad_placeholders = Vec::new();
    for (key, value) in &es {
        if key.contains('\u{2014}') || value.contains('\u{2014}') {
            em_dashes.push(format!("{key:?} = {value:?}"));
        }
        let kp = placeholders(key);
        let vp = placeholders(value);
        if kp != vp {
            bad_placeholders.push(format!("{key:?}: key={kp:?} val={vp:?}"));
        }
    }
    assert!(
        em_dashes.is_empty(),
        "em dashes found in es.toml:\n{}",
        em_dashes.join("\n")
    );
    assert!(
        bad_placeholders.is_empty(),
        "placeholder mismatches in es.toml:\n{}",
        bad_placeholders.join("\n")
    );

    let mut used: BTreeSet<String> = BTreeSet::new();
    for path in byd_files() {
        let source = std::fs::read_to_string(&path).unwrap();
        for text in texts(&source) {
            used.insert(String::from(text));
        }
    }
    for setting in TABLE {
        used.insert(String::from(setting.section));
        used.insert(String::from(setting.group));
        used.insert(String::from(setting.title));
        if !setting.says.is_empty() {
            used.insert(String::from(setting.says));
        }
        if let iris::settings::Kind::Choice(choices) = setting.kind {
            for (_, name) in choices {
                used.insert(String::from(*name));
            }
        }
    }
    for action in ACTIONS {
        used.insert(String::from(action.name));
        if !action.words.is_empty() {
            used.insert(String::from(action.words));
        }
    }
    for kind in FinderKind::ALL {
        used.insert(String::from(kind.heading()));
    }
    for title in prop_group_titles() {
        used.insert(String::from(title));
    }
    for group in STRUCTURE_GROUPS {
        used.insert(String::from(*group));
    }
    used.insert(String::from("Iris's own"));
    used.insert(String::from("None"));

    let mut files = Vec::new();
    rs_files(&iris_src(), &mut files);
    for path in files {
        let content = std::fs::read_to_string(&path).unwrap();
        for lit in quoted_literals(prod_source(&content)) {
            used.insert(lit);
        }
    }

    let unused: Vec<&str> = es
        .keys()
        .map(String::as_str)
        .filter(|k| !used.contains(*k))
        .collect();
    assert!(
        unused.is_empty(),
        "unused keys in es.toml ({}):\n{}",
        unused.len(),
        unused.join("\n")
    );
}

#[test]
fn no_catalog_key_collides_with_an_id() {
    let es = es_toml_map();
    let mut collisions: BTreeSet<String> = BTreeSet::new();
    for id in COLLISION_IDS {
        if es.contains_key(*id) {
            collisions.insert(format!("id: {id:?}"));
        }
    }
    for icon in parts_icon_names() {
        if es.contains_key(&icon) {
            collisions.insert(format!("icon: {icon:?}"));
        }
    }
    for setting in TABLE {
        if es.contains_key(setting.key) {
            collisions.insert(format!("setting.key: {:?}", setting.key));
        }
        let sec_id = iris::settings::section_id(setting.section);
        assert_ne!(
            sec_id, "sec:other",
            "missing section ID for {}",
            setting.section
        );
        if es.contains_key(sec_id) {
            collisions.insert(format!("section_id: {sec_id:?}"));
        }
    }
    for grp_id in PALETTE_GROUP_IDS {
        if es.contains_key(*grp_id) {
            collisions.insert(format!("group_id: {grp_id:?}"));
        }
    }
    let mut byd_lits = BTreeSet::new();
    for path in byd_files() {
        let source = std::fs::read_to_string(&path).unwrap();
        byd_comparison_literals(&source, &mut byd_lits);
    }
    for lit in byd_lits {
        if es.contains_key(&lit) {
            collisions.insert(format!("byd.cmp: {lit:?}"));
        }
    }
    assert!(
        collisions.is_empty(),
        "es.toml keys collide with IDs ({}):\n{}",
        collisions.len(),
        collisions.into_iter().collect::<Vec<_>>().join("\n")
    );
}

#[test]
fn byard_check_finds_no_error_in_spanish_iris() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut manifest = Manifest::discover(Some(dir)).unwrap();
    manifest.words = words::catalog(Language::Es);
    let (program, _) = byard_project::deps::resolve_project(&manifest).unwrap();
    let theme = std::mem::take(&mut manifest.theme);
    let mut diagnostics = byard_project::check::check_program(&program, theme);
    diagnostics.retain(|d| !manifest.allows(d));
    let lines: Vec<String> = diagnostics
        .iter()
        .map(|d| program.source_map.render_line(d))
        .collect();
    let unexpected: Vec<&String> = lines
        .iter()
        .filter(|l| !l.contains("[UncheckableInject]"))
        .collect();
    assert!(unexpected.is_empty(), "{}", lines.join("\n"));
}

#[test]
fn system_locale_resolution_and_live_language_switch_keeps_state() {
    assert_eq!(words::resolve("system", Some("es-MX")), Language::Es);
    assert_eq!(words::resolve("system", Some("es_ES.UTF-8")), Language::Es);
    assert_eq!(words::resolve("system", Some("en-US")), Language::En);
    assert_eq!(words::resolve("system", Some("fr-FR")), Language::En);
    assert_eq!(words::resolve("system", None), Language::En);
    assert_eq!(words::resolve("en", Some("es-MX")), Language::En);
    assert_eq!(words::resolve("es", Some("en-US")), Language::Es);
    assert!(words::catalog(Language::En).is_none());

    // Opening Settings directly in Spanish must show Appearance populated
    // (`var section = "sec:appearance"` in settings.byd).
    let mut es_glow = Glow::start_in_spanish(
        "spanish-direct-settings",
        Start {
            project: Some(inventory()),
            attach: None,
        },
    );
    es_glow.wait_until("spanish project", WAIT, |g| g.shows("main.byd"));
    es_glow.key("mod+,");
    es_glow.wait_until("spanish appearance populated", WAIT, |g| {
        g.shows("Ajustes") && g.shows("Apariencia") && g.shows("Densidad")
    });

    let data = scratch("spanish-switch").join("data");
    let run = run_dir("spanish-switch");
    let start = Start {
        project: Some(inventory()),
        attach: None,
    };
    let mut glow = Glow::start_linked_in(&data, &run, start, (1280.0, 720.0), None, Language::En);
    glow.wait_until("the project", WAIT, |g| g.shows("main.byd"));

    // Open Settings and select a non-first section before switching languages.
    glow.key("mod+,");
    glow.wait_until("settings open", WAIT, |g| g.shows("Density"));
    glow.tap_control("Editor");
    glow.wait_until("editor section", WAIT, |g| g.shows("Caret"));

    Settings::at(&glow.data)
        .set([("language", Some("es"))])
        .unwrap();
    glow.wait_until("spanish settings", WAIT, |g| {
        g.shows("Ajustes")
            && g.shows("Apariencia")
            && Settings::at(&g.data).prefs().language == "es"
    });
    // Non-first section remains selected and non-empty after live reload.
    assert!(
        glow.shows("Editor") && glow.shows("Cursor"),
        "Editor section should remain selected in Spanish: {:?}",
        glow.texts()
    );
    // The open tab stays open.
    assert!(glow.shows("main.byd"));

    // Switch back to English and verify it returns without restarting.
    Settings::at(&glow.data)
        .set([("language", Some("en"))])
        .unwrap();
    glow.wait_until("english settings", WAIT, |g| {
        g.shows("Settings") && g.shows("Appearance") && g.shows("Caret")
    });
    assert!(words::catalog(Language::En).is_none());
}

#[test]
fn bilingual_search_matches_spanish_with_and_without_accents_and_english() {
    let data = scratch("spanish-search").join("data");
    let rows = Settings::at(&data).rows_in(Language::Es);
    assert_eq!(rows.len(), TABLE.len());

    let matches_setting = |query: &str| {
        let q = words::fold_str(query);
        rows.iter().any(|r| r.search.contains(&q))
    };
    assert!(matches_setting("tama\u{00f1}o"), "accented Spanish query");
    assert!(matches_setting("tamano"), "unaccented Spanish query");
    assert!(matches_setting("font"), "English title/key query");
    assert!(matches_setting("Appearance"), "English section query");

    let prefs = Prefs::default();
    let entries: Vec<_> = ACTIONS
        .iter()
        .map(|a| a.entry(&prefs, Language::Es))
        .collect();
    let matches_action = |query: &str| {
        let mut matcher = Matcher::new(query);
        entries.iter().any(|e| {
            matcher.score(&e.name, None).is_some() || matcher.score(&e.also, None).is_some()
        })
    };
    assert!(matches_action("b\u{00fa}squeda") || matches_action("c\u{00f3}digo"));
    assert!(matches_action("busqueda") || matches_action("codigo"));
    assert!(matches_action("Search"));
    assert!(matches_action("Settings"));
    assert!(matches_action("Debug"));

    assert!(
        Matcher::new("tamano")
            .score("Tama\u{00f1}o", None)
            .is_some()
    );
    assert!(
        Matcher::new("tama\u{00f1}o")
            .score("Tamano", None)
            .is_some()
    );
}

fn check_frame_overflow(
    screen: &str,
    size: (f32, f32),
    lang: Language,
    app: &Glow,
    issues: &mut Vec<String>,
) {
    let frame = &app.frame;
    let slack = 2.0_f32;
    let clips = frame.clips();
    let text_clips = frame.text_clips();
    let text_wraps = frame.text_wraps();
    for (i, line) in frame.texts().iter().enumerate() {
        if line.text.trim().is_empty() {
            continue;
        }
        // Wrapped text flows vertically inside its wrap width rather than clipping horizontally.
        if text_wraps.get(i).copied().flatten().is_some() {
            continue;
        }
        let (width, _) = app.interp.measure_line(line, None);
        let right = line.x + width;
        let bound_right = match text_clips.get(i).copied().flatten() {
            Some(idx) => clips
                .get(usize::from(idx))
                .map_or(size.0, |c| (c.rect.x + c.rect.width).min(size.0)),
            None => size.0,
        };
        let overflow = right - bound_right;
        if overflow > slack {
            issues.push(format!(
                "[{lang:?}] {screen} {}x{}: {:?} overflows by {overflow:.1}px",
                size.0, size.1, line.text
            ));
        }
    }
}

#[test]
fn bilingual_layout_fits_in_english_and_spanish() {
    let sizes = [(1440.0, 810.0), (1280.0, 720.0), (1080.0, 680.0)];
    let mut issues = Vec::new();

    for lang in [Language::En, Language::Es] {
        for size in sizes {
            // Welcome window and New Project dialog.
            let wdata = scratch("layout-welcome").join("data");
            let wrun = run_dir("layout-welcome");
            let mut welcome =
                Glow::start_linked_in(&wdata, &wrun, Start::default(), size, None, lang);
            welcome.settle();
            check_frame_overflow("Welcome", size, lang, &welcome, &mut issues);
            let create_label = if lang == Language::Es {
                "Crear un proyecto"
            } else {
                "Create a project"
            };
            welcome.tap_control(create_label);
            welcome.settle();
            check_frame_overflow("NewProject", size, lang, &welcome, &mut issues);

            // Workspace and overlays on the inventory fixture.
            let data = scratch("layout-ws").join("data");
            let run = run_dir("layout-ws");
            let start = Start {
                project: Some(inventory()),
                attach: None,
            };
            let mut glow = Glow::start_linked_in(&data, &run, start, size, None, lang);
            glow.wait_until("the project", WAIT, |g| g.shows("main.byd"));
            glow.settle();
            check_frame_overflow("Workspace", size, lang, &glow, &mut issues);

            // Settings dialog: Appearance, Editor, Keys, Files.
            glow.key("mod+,");
            glow.settle();
            check_frame_overflow("Settings/Appearance", size, lang, &glow, &mut issues);
            let sections: &[(&str, &str)] = if lang == Language::Es {
                &[
                    ("Settings/Editor", "Editor"),
                    ("Settings/Keys", "Atajos"),
                    ("Settings/Files", "Archivos"),
                ]
            } else {
                &[
                    ("Settings/Editor", "Editor"),
                    ("Settings/Keys", "Keys"),
                    ("Settings/Files", "Files"),
                ]
            };
            for (name, label) in sections {
                glow.tap_control(label);
                glow.settle();
                check_frame_overflow(name, size, lang, &glow, &mut issues);
            }
            glow.key("escape");
            glow.settle();

            // Search Everywhere.
            glow.press_key("mod+shift+p");
            glow.apply();
            check_frame_overflow("SearchEverywhere", size, lang, &glow, &mut issues);
            glow.press_key("escape");
            glow.apply();

            // Problems, Feedback, and Plugins via bilingual Search Everywhere.
            for (screen, query) in [
                ("Problems", "Show or hide the problems"),
                ("Feedback", "Say what you think"),
                ("Plugins", "Plugins"),
            ] {
                glow.press_key("mod+shift+p");
                glow.apply();
                glow.type_text(query);
                glow.apply();
                glow.press_key("enter");
                glow.settle();
                check_frame_overflow(screen, size, lang, &glow, &mut issues);
                glow.press_key("escape");
                glow.settle();
            }
        }
    }

    assert!(
        issues.is_empty(),
        "layout overflows found ({}):\n{}",
        issues.len(),
        issues.join("\n")
    );
}
