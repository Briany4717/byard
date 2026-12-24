//! `byard test`: run a project's scenario files, `tests/*.toml` (RFC-0058).
//!
//! A scenario draws a view headlessly, drives it with the inputs `byard shot`
//! takes, and checks the accessibility tree (RFC-0042), which needs no GPU. A
//! package written only in Byld is tested with it, on any machine.

use std::path::{Path, PathBuf};

use toml::{Table, Value};

use byard_compiler::parser::ast::ViewDecl;
use byard_compiler::preview::Preview;
use byard_desktop::scene::Expected;

use super::shot::{Gpu, Key, Project, Scene, SceneOptions, Step};
use crate::style;

/// What `byard test` was asked to do.
pub struct TestArgs<'a> {
    /// The project directory or `byard.toml`; the current project if absent.
    pub path: Option<&'a Path>,
    /// Run only the tests whose `file::name` contains this.
    pub filter: Option<&'a str>,
    /// Where to write each test's final picture, if anywhere.
    pub shots: Option<&'a Path>,
    /// The scene of the tests that name none (RFC-0083 §15).
    pub desktop: Option<&'a str>,
}

/// Where a pointer step goes: a point, or the node whose line contains a text.
#[derive(Clone, Debug, PartialEq)]
enum Target {
    Point(f32, f32),
    Line(String),
}

/// An input.
#[derive(Clone, Debug, PartialEq)]
enum Act {
    Tap(Target),
    Hold(Target),
    Release(Target),
    Hover(Target),
    Drag(Target, Target),
    Drop(byard_core::DropData),
    Key(Key, String),
    Type(String),
    Wait(u32),
    /// A trackpad pinch by a scale factor (RFC-0073 §3).
    Pinch(f32),
    /// A rotation in degrees.
    Rotate(f32),
    /// A two-finger swipe.
    Swipe(byard_core::SwipeDirection),
    /// A smart zoom at a point.
    SmartZoom(f32, f32),
    /// What the next `System` panel answers with (RFC-0073 §5): the paths it
    /// picks, or none for a cancel.
    AnswerDialog(Vec<String>),
}

/// What the tree must and must not hold.
#[derive(Clone, Debug, Default, PartialEq)]
struct Check {
    expect: Vec<String>,
    exact: Vec<String>,
    not: Vec<String>,
    not_exact: Vec<String>,
}

impl Check {
    fn is_empty(&self) -> bool {
        self.expect.is_empty()
            && self.exact.is_empty()
            && self.not.is_empty()
            && self.not_exact.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq)]
enum TestStep {
    Act(Act),
    Check(Check),
    /// Raise a platform view's event (RFC-0069 §11).
    Emit {
        view: String,
        event: String,
        value: Value,
    },
    /// Assert the commands a platform view was sent, in order (RFC-0070 §4).
    ExpectCommands {
        view: String,
        calls: Vec<String>,
    },
    /// Have the services of the desktop say something else (RFC-0083 §15).
    Desktop(serde_json::Value),
    /// Assert the calls that were made to them, in order.
    ExpectCalls(Vec<Expected>),
}

impl TestStep {
    /// Whether it is about the desktop a test runs in.
    const fn is_of_the_desktop(&self) -> bool {
        matches!(self, Self::Desktop(_) | Self::ExpectCalls(_))
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Test {
    /// The file's stem.
    file: String,
    name: String,
    view: Option<String>,
    /// The preview to start from instead of a view, by its address
    /// `View/name` (RFC-0077 §7).
    preview: Option<String>,
    /// The size written, or `None` for the preview's, else 1280 by 720.
    size: Option<(u32, u32)>,
    /// The screens of a program of windows and panels (RFC-0068 §9).
    screens: Option<Vec<byard_core::ScreenInfo>>,
    dark: Option<bool>,
    reduced_motion: bool,
    at: u32,
    now: Option<String>,
    /// The desktop it runs in: `sample`, or a file by its path from the
    /// project's directory (RFC-0083 §15).
    desktop: Option<String>,
    steps: Vec<TestStep>,
    /// Checked after the last step and `at`.
    last: Check,
}

impl Test {
    fn id(&self) -> String {
        format!("{}::{}", self.file, self.name)
    }
}

const FILE_KEYS: &[&str] = &[
    "view",
    "preview",
    "size",
    "screens",
    "scheme",
    "reduced_motion",
    "at",
    "now",
    "desktop",
    "test",
];
const TEST_KEYS: &[&str] = &[
    "name",
    "view",
    "preview",
    "size",
    "screens",
    "scheme",
    "reduced_motion",
    "at",
    "now",
    "desktop",
    "steps",
    "expect",
    "exact",
    "not",
    "not_exact",
];
const ACT_KEYS: &[&str] = &[
    "tap",
    "hold",
    "release",
    "hover",
    "drag",
    "drop",
    "key",
    "type",
    "wait",
    "pinch",
    "rotate",
    "swipe",
    "smart_zoom",
    "answer_dialog",
];
const VIEW_KEYS: &[&str] = &["emit", "expect_commands", "desktop", "expect_calls"];
const CHECK_KEYS: &[&str] = &["expect", "exact", "not", "not_exact"];

fn unknown_key(key: &str, allowed: &[&str]) -> String {
    let near = byard_compiler::util::closest_match(key, allowed.iter().copied());
    match near {
        Some(n) => format!("unknown key `{key}`; did you mean `{n}`?"),
        None => format!("unknown key `{key}`; the keys are {}", allowed.join(", ")),
    }
}

fn string_of(v: &Value, what: &str) -> Result<String, String> {
    v.as_str()
        .map(str::to_string)
        .ok_or_else(|| format!("`{what}` must be a string"))
}

fn ms_of(v: &Value, what: &str) -> Result<u32, String> {
    v.as_integer()
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| format!("`{what}` must be a whole number of milliseconds"))
}

/// A TOML number as the `f32` a gesture delta is.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "a gesture delta is a small fraction, not a 64-bit count"
)]
fn number_of(v: &Value, what: &str) -> Result<f32, String> {
    v.as_float()
        .or_else(|| v.as_integer().map(|n| n as f64))
        .map(|n| n as f32)
        .ok_or_else(|| format!("`{what}` must be a number"))
}

/// A swipe direction, the words the shot command takes.
fn swipe_of(v: &Value) -> Result<byard_core::SwipeDirection, String> {
    match string_of(v, "swipe")?.to_ascii_lowercase().as_str() {
        "left" => Ok(byard_core::SwipeDirection::Left),
        "right" => Ok(byard_core::SwipeDirection::Right),
        "up" => Ok(byard_core::SwipeDirection::Up),
        "down" => Ok(byard_core::SwipeDirection::Down),
        other => Err(format!(
            "`swipe` must be left, right, up or down, not `{other}`"
        )),
    }
}

fn size_of(v: &Value) -> Result<(u32, u32), String> {
    let s = string_of(v, "size")?;
    let bad = || format!("`size` must be \"WIDTHxHEIGHT\", like \"1280x720\", not `{s}`");
    let (w, h) = s.split_once('x').ok_or_else(bad)?;
    Ok((
        w.trim().parse().map_err(|_| bad())?,
        h.trim().parse().map_err(|_| bad())?,
    ))
}

fn scheme_of(v: &Value) -> Result<bool, String> {
    match string_of(v, "scheme")?.as_str() {
        "dark" => Ok(true),
        "light" => Ok(false),
        other => Err(format!(
            "`scheme` must be \"light\" or \"dark\", not `{other}`"
        )),
    }
}

fn strings_of(v: &Value, what: &str) -> Result<Vec<String>, String> {
    match v {
        Value::String(s) => Ok(vec![s.clone()]),
        Value::Array(a) => a
            .iter()
            .map(|x| {
                x.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| format!("`{what}` must hold strings"))
            })
            .collect(),
        _ => Err(format!("`{what}` must be a string or a list of strings")),
    }
}

fn target_of(v: &Value, what: &str) -> Result<Target, String> {
    match v {
        Value::String(s) => Ok(Target::Line(s.clone())),
        Value::Array(a) if a.len() == 2 => {
            #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
            let num = |x: &Value| {
                x.as_float()
                    .or_else(|| x.as_integer().map(|i| i as f64))
                    .map(|f| f as f32)
            };
            match (num(&a[0]), num(&a[1])) {
                (Some(x), Some(y)) => Ok(Target::Point(x, y)),
                _ => Err(format!("`{what}` takes [x, y] numbers")),
            }
        }
        _ => Err(format!(
            "`{what}` takes [x, y] or text from a line of the tree"
        )),
    }
}

/// `drag = ["x,y", "x,y"]`: two points, each `"x,y"`, `[x, y]` or text from a
/// line of the tree.
fn drag_of(value: &Value) -> Result<(Target, Target), String> {
    let two = "`drag` takes two points, [\"x,y\", \"x,y\"]";
    let Value::Array(ends) = value else {
        return Err(two.into());
    };
    let [from, to] = ends.as_slice() else {
        return Err(two.into());
    };
    let end = |v: &Value| match v {
        Value::String(text) => match parse_xy(text) {
            Some((px, py)) => Ok(Target::Point(px, py)),
            None => Ok(Target::Line(text.clone())),
        },
        other => target_of(other, "drag"),
    };
    Ok((end(from)?, end(to)?))
}

/// `drop = { files = ["a.txt"], at = [x, y] }`: what a drop carries, and
/// where it lands (RFC-0073 §2).
fn drop_of(value: &Value) -> Result<byard_core::DropData, String> {
    const KEYS: &[&str] = &["files", "urls", "text", "image", "at"];
    let Value::Table(t) = value else {
        return Err("`drop` takes a table, like { files = [\"a.txt\"], at = [10, 20] }".into());
    };
    for k in t.keys() {
        if !KEYS.contains(&k.as_str()) {
            let near = byard_compiler::util::closest_match(k, KEYS.iter().copied());
            return Err(match near {
                Some(n) => format!("unknown key `{k}` in `drop`; did you mean `{n}`?"),
                None => format!(
                    "unknown key `{k}` in `drop`; the keys are {}",
                    KEYS.join(", ")
                ),
            });
        }
    }
    let files = t
        .get("files")
        .map_or_else(|| Ok(Vec::new()), |v| strings_of(v, "drop.files"))?;
    let urls = t
        .get("urls")
        .map_or_else(|| Ok(Vec::new()), |v| strings_of(v, "drop.urls"))?;
    let text = t
        .get("text")
        .map(|v| string_of(v, "drop.text"))
        .transpose()?;
    let image = t
        .get("image")
        .map(|v| {
            let Value::Array(items) = v else {
                return Err("`drop.image` must be a list of byte values".to_string());
            };
            items
                .iter()
                .map(|x| {
                    x.as_integer()
                        .and_then(|n| u8::try_from(n).ok())
                        .ok_or_else(|| {
                            "`drop.image` must hold whole numbers from 0 to 255".to_string()
                        })
                })
                .collect::<Result<Vec<u8>, String>>()
        })
        .transpose()?;
    let at = t
        .get("at")
        .map(|v| target_of(v, "drop.at"))
        .transpose()?
        .map_or(Ok((0.0, 0.0)), |target| match target {
            Target::Point(x, y) => Ok((x, y)),
            Target::Line(_) => Err("`drop.at` takes [x, y] numbers".to_string()),
        })?;
    Ok(byard_core::DropData {
        files,
        urls,
        text,
        image,
        at,
    })
}

/// `"120, 340"` as a point.
fn parse_xy(s: &str) -> Option<(f32, f32)> {
    let (x, y) = s.split_once(',')?;
    Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
}

fn check_of(t: &Table) -> Result<Check, String> {
    let get = |k: &str| {
        t.get(k)
            .map_or_else(|| Ok(Vec::new()), |v| strings_of(v, k))
    };
    Ok(Check {
        expect: get("expect")?,
        exact: get("exact")?,
        not: get("not")?,
        not_exact: get("not_exact")?,
    })
}

fn step_of(t: &Table) -> Result<TestStep, String> {
    for k in t.keys() {
        if !ACT_KEYS.contains(&k.as_str())
            && !CHECK_KEYS.contains(&k.as_str())
            && !VIEW_KEYS.contains(&k.as_str())
        {
            return Err(unknown_key(k, &[ACT_KEYS, CHECK_KEYS, VIEW_KEYS].concat()));
        }
    }
    let acts: Vec<&str> = ACT_KEYS
        .iter()
        .copied()
        .filter(|k| t.contains_key(*k))
        .collect();
    let views: Vec<&str> = VIEW_KEYS
        .iter()
        .copied()
        .filter(|k| t.contains_key(*k))
        .collect();
    let has_check = CHECK_KEYS.iter().any(|k| t.contains_key(*k));
    match (acts.as_slice(), views.as_slice(), has_check) {
        ([], [], true) => Ok(TestStep::Check(check_of(t)?)),
        ([], [], false) => Err("an empty step".into()),
        ([_], [], true) | ([_, _, ..], _, _) | (_, [_, _, ..], _) | ([_], [_], _) => Err(
            "a step does one thing: one of tap, hold, release, hover, drag, key, type, wait, \
             pinch, rotate, swipe, smart_zoom, answer_dialog, emit, expect_commands, desktop, \
             expect_calls, or checks (expect, exact, not, not_exact)"
                .into(),
        ),
        ([act], [], false) => {
            let v = &t[*act];
            Ok(TestStep::Act(match *act {
                "tap" => Act::Tap(target_of(v, act)?),
                "hold" => Act::Hold(target_of(v, act)?),
                "release" => Act::Release(target_of(v, act)?),
                "hover" => Act::Hover(target_of(v, act)?),
                "drag" => {
                    let (from, to) = drag_of(v)?;
                    Act::Drag(from, to)
                }
                "drop" => Act::Drop(drop_of(v)?),
                "key" => {
                    let chord = string_of(v, act)?;
                    let (mods, name) = byard_core::KeyModifiers::parse_chord(&chord)
                        .map_err(|e| format!("`key`: {e}"))?;
                    Act::Key(Key { name, mods }, chord)
                }
                "type" => Act::Type(string_of(v, act)?),
                "pinch" => Act::Pinch(number_of(v, act)?),
                "rotate" => Act::Rotate(number_of(v, act)?),
                "swipe" => Act::Swipe(swipe_of(v)?),
                "smart_zoom" => match target_of(v, act)? {
                    Target::Point(x, y) => Act::SmartZoom(x, y),
                    Target::Line(_) => {
                        return Err("`smart_zoom` takes [x, y], a point".into());
                    }
                },
                "answer_dialog" => Act::AnswerDialog(strings_of(v, act)?),
                _ => Act::Wait(ms_of(v, act)?),
            }))
        }
        ([], ["emit"], false) => {
            let (view, event, value) = emit_of(&t["emit"])?;
            Ok(TestStep::Emit { view, event, value })
        }
        ([], ["expect_commands"], false) => {
            let (view, calls) = expect_commands_of(&t["expect_commands"])?;
            Ok(TestStep::ExpectCommands { view, calls })
        }
        ([], ["desktop"], false) => serde_json::to_value(&t["desktop"])
            .map(TestStep::Desktop)
            .map_err(|e| format!("`desktop`: {e}")),
        ([], ["expect_calls"], false) => strings_of(&t["expect_calls"], "expect_calls")?
            .iter()
            .map(|call| Expected::parse(call))
            .collect::<Result<_, _>>()
            .map(TestStep::ExpectCalls)
            .map_err(|e| format!("`expect_calls`: {e}")),
        _ => Err("a step does one thing".into()),
    }
}

/// `emit = { view = "web", event = "title", value = "Docs" }`: one platform
/// view's event and the value it carries.
fn emit_of(v: &Value) -> Result<(String, String, Value), String> {
    let t = v
        .as_table()
        .ok_or("`emit` takes { view = \"web\", event = \"title\", value = \"Docs\" }")?;
    for k in t.keys() {
        if !matches!(k.as_str(), "view" | "event" | "value") {
            return Err(format!(
                "unknown key `{k}` in `emit`; the keys are view, event, value"
            ));
        }
    }
    let get = |k: &str| t.get(k).ok_or_else(|| format!("`emit` needs `{k}`"));
    let view = string_of(get("view")?, "emit.view")?;
    let event = string_of(get("event")?, "emit.event")?;
    let value = t
        .get("value")
        .cloned()
        .unwrap_or_else(|| Value::String(String::new()));
    Ok((view, event, value))
}

/// `expect_commands = { view = "web", calls = ["goBack()"] }`: what a platform
/// view must have been sent, in order.
fn expect_commands_of(v: &Value) -> Result<(String, Vec<String>), String> {
    let t = v
        .as_table()
        .ok_or("`expect_commands` takes { view = \"web\", calls = [\"goBack()\"] }")?;
    for k in t.keys() {
        if !matches!(k.as_str(), "view" | "calls") {
            return Err(format!(
                "unknown key `{k}` in `expect_commands`; the keys are view, calls"
            ));
        }
    }
    let view = string_of(
        t.get("view").ok_or("`expect_commands` needs `view`")?,
        "expect_commands.view",
    )?;
    let calls = strings_of(
        t.get("calls").ok_or("`expect_commands` needs `calls`")?,
        "expect_commands.calls",
    )?;
    Ok((view, calls))
}

/// A TOML value as a platform event or command argument carries it.
fn host_of(v: &Value) -> Result<byard_core::bridge::HostValue, String> {
    use byard_core::bridge::HostValue;
    Ok(match v {
        Value::String(s) => HostValue::Str(s.clone()),
        Value::Integer(n) => HostValue::Int(*n),
        Value::Float(f) => HostValue::Float(*f),
        Value::Boolean(b) => HostValue::Bool(*b),
        Value::Array(items) => {
            HostValue::List(items.iter().map(host_of).collect::<Result<Vec<_>, _>>()?)
        }
        Value::Table(fields) => HostValue::Record(
            fields
                .iter()
                .map(|(k, v)| Ok((k.clone(), host_of(v)?)))
                .collect::<Result<Vec<_>, String>>()?,
        ),
        Value::Datetime(_) => return Err("a date is not a platform event value".into()),
    })
}

/// The tests of one scenario file. Every mistake in it, not the first.
#[allow(clippy::too_many_lines)]
fn parse_file(file: &str, text: &str) -> Result<Vec<Test>, Vec<String>> {
    let table: Table = text
        .parse()
        .map_err(|e: toml::de::Error| vec![format!("{file}.toml: {e}")])?;
    let errors = std::cell::RefCell::new(Vec::<String>::new());
    let err = |where_: &str, msg: String| {
        errors
            .borrow_mut()
            .push(format!("{file}.toml: {where_}{msg}"));
    };
    for k in table.keys() {
        if !FILE_KEYS.contains(&k.as_str()) {
            err("", unknown_key(k, FILE_KEYS));
        }
    }
    // The file's own defaults, which a test overrides key by key.
    let mut base = Table::new();
    for k in [
        "view",
        "preview",
        "size",
        "screens",
        "scheme",
        "reduced_motion",
        "at",
        "now",
        "desktop",
    ] {
        if let Some(v) = table.get(k) {
            base.insert(k.into(), v.clone());
        }
    }
    let tests = match table.get("test") {
        Some(Value::Array(a)) => a.as_slice(),
        Some(_) => {
            err("", "`test` must be written `[[test]]`".into());
            &[]
        }
        None => &[],
    };
    if tests.is_empty() && errors.borrow().is_empty() {
        err("", "no `[[test]]` in this file".into());
    }
    let mut out: Vec<Test> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (n, t) in tests.iter().enumerate() {
        let Some(t) = t.as_table() else {
            err("", format!("test {}: not a table", n + 1));
            continue;
        };
        let name = t.get("name").and_then(Value::as_str).map(str::to_string);
        let label = name.as_deref().map_or_else(
            || format!("test {}: ", n + 1),
            |n| format!("test \"{n}\": "),
        );
        for k in t.keys() {
            if !TEST_KEYS.contains(&k.as_str()) {
                err(&label, unknown_key(k, TEST_KEYS));
            }
        }
        let Some(name) = name else {
            err(&label, "needs a `name`".into());
            continue;
        };
        if !seen.insert(name.clone()) {
            err(&label, "another test in this file has this name".into());
            continue;
        }
        let pick = |k: &str| t.get(k).or_else(|| base.get(k));
        let mut case = Test {
            file: file.to_string(),
            name,
            view: None,
            preview: None,
            size: None,
            screens: None,
            dark: None,
            reduced_motion: false,
            at: 0,
            now: None,
            desktop: None,
            steps: Vec::new(),
            last: Check::default(),
        };
        let mut ok = true;
        let mut field = |r: Result<(), String>| {
            if let Err(m) = r {
                err(&label, m);
                ok = false;
            }
        };
        // A test starts from a view or a preview: the one it writes itself,
        // else the file's.
        let own = |k: &str| t.contains_key(k);
        let start = |k: &str| {
            if own("view") || own("preview") {
                t.get(k)
            } else {
                base.get(k)
            }
        };
        if (own("view") && own("preview"))
            || (!own("view")
                && !own("preview")
                && base.contains_key("view")
                && base.contains_key("preview"))
        {
            field(Err(
                "starts from a `view` or a `preview`, not both".to_string()
            ));
        }
        field(start("view").map_or(Ok(()), |v| {
            case.view = Some(string_of(v, "view")?);
            Ok(())
        }));
        field(start("preview").map_or(Ok(()), |v| {
            case.preview = Some(string_of(v, "preview")?);
            Ok(())
        }));
        field(pick("size").map_or(Ok(()), |v| {
            case.size = Some(size_of(v)?);
            Ok(())
        }));
        field(pick("screens").map_or(Ok(()), |v| {
            case.screens = Some(
                super::screens::parse_screens(&string_of(v, "screens")?)
                    .map_err(|e| format!("`screens`: {e}"))?,
            );
            Ok(())
        }));
        field(pick("reduced_motion").map_or(Ok(()), |v| {
            case.reduced_motion = v
                .as_bool()
                .ok_or("`reduced_motion` must be true or false")?;
            Ok(())
        }));
        field(pick("scheme").map_or(Ok(()), |v| {
            case.dark = Some(scheme_of(v)?);
            Ok(())
        }));
        field(pick("at").map_or(Ok(()), |v| {
            case.at = ms_of(v, "at")?;
            Ok(())
        }));
        field(pick("now").map_or(Ok(()), |v| {
            case.now = Some(string_of(v, "now")?);
            Ok(())
        }));
        field(pick("desktop").map_or(Ok(()), |v| {
            case.desktop = Some(string_of(v, "desktop")?);
            Ok(())
        }));
        field(check_of(t).map(|c| case.last = c));
        match t.get("steps") {
            None => {}
            Some(Value::Array(steps)) => {
                for (i, s) in steps.iter().enumerate() {
                    let step = s
                        .as_table()
                        .ok_or_else(|| "not a table".to_string())
                        .and_then(step_of);
                    match step {
                        Ok(s) => case.steps.push(s),
                        Err(m) => field(Err(format!("step {}: {m}", i + 1))),
                    }
                }
            }
            Some(_) => field(Err("`steps` must be a list of tables".into())),
        }
        if ok
            && case.last.is_empty()
            && !case.steps.iter().any(|s| match s {
                TestStep::Check(c) => !c.is_empty(),
                TestStep::ExpectCommands { .. } | TestStep::ExpectCalls(_) => true,
                TestStep::Act(_) | TestStep::Emit { .. } | TestStep::Desktop(_) => false,
            })
        {
            err(
                &label,
                "checks nothing; a test that cannot fail is not a test (add `expect`, `exact`, \
                 `not` or `not_exact`)"
                    .into(),
            );
            ok = false;
        }
        if ok {
            out.push(case);
        }
    }
    let errors = errors.into_inner();
    if errors.is_empty() {
        Ok(out)
    } else {
        Err(errors)
    }
}

/// A line of the tree text without its indent.
fn lines_of(text: &str) -> Vec<&str> {
    text.lines().map(str::trim_start).collect()
}

/// A line without the ` @ x,y WxH` that ends it.
fn without_bounds(line: &str) -> &str {
    line.rsplit_once(" @ ").map_or(line, |(head, _)| head)
}

/// What of `check` the tree does not satisfy.
fn unmet(check: &Check, tree: &str) -> Vec<String> {
    let lines = lines_of(tree);
    let mut out = Vec::new();
    for s in &check.expect {
        if !lines.iter().any(|l| l.contains(s.as_str())) {
            out.push(format!("expected a line containing\n    {s}"));
        }
    }
    for s in &check.exact {
        if !lines.iter().any(|l| without_bounds(l) == s) {
            out.push(format!("expected a line equal to\n    {s}"));
        }
    }
    for s in &check.not {
        if let Some(l) = lines.iter().find(|l| l.contains(s.as_str())) {
            out.push(format!(
                "expected no line containing\n    {s}\n  but there is\n    {l}"
            ));
        }
    }
    for s in &check.not_exact {
        if let Some(l) = lines.iter().find(|l| without_bounds(l) == s) {
            out.push(format!(
                "expected no line equal to\n    {s}\n  but there is\n    {l}"
            ));
        }
    }
    out
}

fn describe(act: &Act) -> String {
    let target = |t: &Target| match t {
        Target::Point(x, y) => format!("{x},{y}"),
        Target::Line(l) => format!("{l:?}"),
    };
    match act {
        Act::Tap(t) => format!("tap {}", target(t)),
        Act::Hold(t) => format!("hold {}", target(t)),
        Act::Release(t) => format!("release {}", target(t)),
        Act::Hover(t) => format!("hover {}", target(t)),
        Act::Drag(a, b) => format!("drag {} to {}", target(a), target(b)),
        Act::Drop(d) => format!(
            "drop {} at {},{}",
            if !d.files.is_empty() {
                format!("{:?}", d.files)
            } else if !d.urls.is_empty() {
                format!("{:?}", d.urls)
            } else if d.text.is_some() {
                "text".to_string()
            } else {
                "image".to_string()
            },
            d.at.0,
            d.at.1
        ),
        Act::Key(_, chord) => format!("key {chord}"),
        Act::Type(s) => format!("type {s:?}"),
        Act::Wait(ms) => format!("wait {ms}"),
        Act::Pinch(scale) => format!("pinch {scale}"),
        Act::Rotate(degrees) => format!("rotate {degrees}"),
        Act::Swipe(direction) => format!("swipe {}", direction.as_str()),
        Act::SmartZoom(x, y) => format!("smart zoom at {x},{y}"),
        Act::AnswerDialog(paths) => format!("answer_dialog {paths:?}"),
    }
}

/// Why a test failed, and with what on screen.
struct Failure {
    at: String,
    reasons: Vec<String>,
    tree: String,
}

/// The centre of the one node whose line contains `sel`, and the window it is
/// on: a step that names an element finds it on whichever window it is
/// (RFC-0068 §9), and a tap on it goes to that window.
fn resolve(scene: &Scene, sel: &str) -> Result<(byard_core::SurfaceId, f32, f32), Vec<String>> {
    if scene.access().is_none() && !scene.has_windows() {
        return Err(vec!["no accessibility tree".to_string()]);
    }
    let lines = scene.access_lines();
    let hits: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.text.trim_start().contains(sel))
        .map(|(i, _)| i)
        .collect();
    match hits.as_slice() {
        [] => Err(vec![format!("no line of the tree contains\n    {sel}")]),
        [i] => {
            let line = &lines[*i];
            // A window's own line is not an element to press.
            let b = line.bounds.ok_or_else(|| {
                vec![format!(
                    "`{}` is a surface, not an element: name something inside it",
                    line.text.trim_start()
                )]
            })?;
            Ok((line.surface, b.x + b.width / 2.0, b.y + b.height / 2.0))
        }
        many => {
            let mut m = vec![format!(
                "{} lines of the tree contain `{sel}`; say which:",
                many.len()
            )];
            m.extend(
                many.iter()
                    .map(|&i| format!("    {}", lines[i].text.trim_start())),
            );
            Err(m)
        }
    }
}

/// A step ready to apply, and the window it is for (`None` is the one that has
/// the keyboard).
fn shot_step(
    scene: &Scene,
    act: &Act,
) -> Result<(Option<byard_core::SurfaceId>, Step), Vec<String>> {
    let point = |t: &Target| match t {
        Target::Point(x, y) => Ok((None, *x, *y)),
        Target::Line(l) => resolve(scene, l).map(|(s, x, y)| (Some(s), x, y)),
    };
    Ok(match act {
        Act::Tap(t) => {
            let (s, x, y) = point(t)?;
            (s, Step::Tap(x, y))
        }
        Act::Hold(t) => {
            let (s, x, y) = point(t)?;
            (s, Step::Hold(x, y))
        }
        Act::Release(t) => {
            let (s, x, y) = point(t)?;
            (s, Step::Release(x, y))
        }
        Act::Hover(t) => {
            let (s, x, y) = point(t)?;
            (s, Step::Hover(x, y))
        }
        Act::Drag(a, b) => {
            let (s, x0, y0) = point(a)?;
            let (_, x1, y1) = point(b)?;
            (s, Step::Drag((x0, y0), (x1, y1)))
        }
        Act::Drop(d) => (None, Step::Drop(d.clone())),
        Act::Key(k, _) => (None, Step::Key(k.clone())),
        Act::Type(s) => (None, Step::Type(s.clone())),
        Act::Wait(ms) => (None, Step::Wait(*ms)),
        Act::Pinch(scale) => (None, Step::Pinch(*scale)),
        Act::Rotate(degrees) => (None, Step::Rotate(*degrees)),
        Act::Swipe(direction) => (None, Step::Swipe(*direction)),
        Act::SmartZoom(x, y) => (None, Step::SmartZoom(*x, *y)),
        Act::AnswerDialog(_) => {
            return Err(vec![
                "`answer_dialog` is not an input: it answers the next panel".to_string(),
            ]);
        }
    })
}

fn tree_text(scene: &Scene) -> String {
    scene.access_text()
}

/// What a test starts from.
struct Start<'p> {
    /// The view to lower: the named view, or the preview's root.
    view: &'p ViewDecl,
    /// The preview the test starts from, if it names one.
    preview: Option<&'p Preview>,
    /// The size to draw at.
    size: (u32, u32),
    /// The scheme, `None` for the manifest's.
    dark: Option<bool>,
}

/// What `test` starts from. A scenario's own `size` and `scheme` win over the
/// preview's (RFC-0077 §7).
fn start_of<'p>(project: &'p Project, test: &Test) -> Result<Start<'p>, String> {
    let preview = test
        .preview
        .as_deref()
        .map(|address| project.preview(address))
        .transpose()?;
    let view = match preview {
        Some(preview) => &preview.root,
        None => project.view(test.view.as_deref())?,
    };
    let size = test
        .size
        .or_else(|| preview.map(|p| p.size))
        .unwrap_or(super::shot::DEFAULT_SIZE);
    let dark = test.dark.or_else(|| {
        preview
            .and_then(|p| p.scheme)
            .map(byard_compiler::preview::Scheme::is_dark)
    });
    Ok(Start {
        view,
        preview,
        size,
        dark,
    })
}

/// The desktop `test` runs in: the one it names, or else the command line's.
/// One of its own, since what a test says and calls is no other's.
fn desktop_of(
    project: &Project,
    test: &Test,
    given: Option<&str>,
) -> Result<Option<byard_desktop::Scene>, String> {
    match (&test.desktop, given) {
        (Some(name), _) => project.desktop(name, project.root()).map(Some),
        (None, Some(name)) => project.desktop(name, Path::new("")).map(Some),
        (None, None) if test.steps.iter().any(TestStep::is_of_the_desktop) => Err(
            "`desktop` and `expect_calls` steps are about the desktop the test runs in: name one, \
             as in `desktop = \"sample\"`"
                .into(),
        ),
        (None, None) => Ok(None),
    }
}

/// Whether the test's desktop is there and can say what the steps have it say.
fn check_desktop(project: &Project, test: &Test, given: Option<&str>) -> Result<(), String> {
    let Some(desktop) = desktop_of(project, test, given)? else {
        return Ok(());
    };
    for (i, step) in test.steps.iter().enumerate() {
        if let TestStep::Desktop(says) = step {
            desktop
                .say(says)
                .map_err(|e| format!("step {}: `desktop`: {e}", i + 1))?;
        }
    }
    Ok(())
}

/// Runs one test. `Ok` carries the scene, for its picture.
#[allow(clippy::too_many_lines)]
fn run_test(
    project: &Project,
    test: &Test,
    desktop: Option<&str>,
) -> (Option<Failure>, Option<Scene>) {
    let Start {
        view,
        preview,
        size,
        dark,
    } = match start_of(project, test) {
        Ok(start) => start,
        Err(e) => {
            return (
                Some(Failure {
                    at: "starting".to_string(),
                    reasons: vec![e],
                    tree: String::new(),
                }),
                None,
            );
        }
    };
    let desktop = match desktop_of(project, test, desktop) {
        Ok(desktop) => desktop,
        Err(e) => {
            return (
                Some(Failure {
                    at: "starting".to_string(),
                    reasons: vec![e],
                    tree: String::new(),
                }),
                None,
            );
        }
    };
    let mut scene = match Scene::new(
        project,
        view,
        &SceneOptions {
            size,
            dark,
            reduced_motion: test.reduced_motion,
            wall_clock: test.now.as_deref(),
            access: true,
            screens: test.screens.clone(),
            dialog_answers: test
                .steps
                .iter()
                .any(|s| matches!(s, TestStep::Act(Act::AnswerDialog(_))))
                .then(byard_core::cap::system::DialogAnswers::new),
            preview,
            desktop: desktop.as_ref().map(byard_desktop::Scene::shared),
        },
    ) {
        Ok(scene) => scene,
        Err(e) => {
            let at = "starting".to_string();
            return (
                Some(Failure {
                    at,
                    reasons: vec![e],
                    tree: String::new(),
                }),
                None,
            );
        }
    };
    // What the last input was, for saying where a check ran.
    let mut prev: Option<String> = None;
    if let Some(failure) = faulted(project, &mut scene, "on the first frame".to_string()) {
        return (Some(failure), Some(scene));
    }
    for (i, step) in test.steps.iter().enumerate() {
        let failed = match step {
            TestStep::Act(act) => {
                let desc = describe(act);
                let failed = if let Act::AnswerDialog(paths) = act {
                    scene.answer_dialog(paths.clone());
                    None
                } else {
                    match shot_step(&scene, act) {
                        Ok((surface, s)) => {
                            scene.apply_on(surface, &s);
                            None
                        }
                        Err(reasons) => {
                            Some((format!("step {} ({desc}) could not run", i + 1), reasons))
                        }
                    }
                };
                prev = Some(desc);
                failed
            }
            TestStep::Check(check) => {
                // One frame with no input, so a late-landing text is in.
                scene.apply(&Step::Wait(1));
                let reasons = unmet(check, &tree_text(&scene));
                let when = prev
                    .as_ref()
                    .map_or("before any input".to_string(), |d| format!("after {d}"));
                (!reasons.is_empty())
                    .then(|| (format!("step {} (a check, {when})", i + 1), reasons))
            }
            TestStep::Emit { view, event, value } => {
                let desc = format!("emit {event} on {view}");
                let failed = match host_of(value)
                    .and_then(|value| scene.emit_platform(view, event, value))
                {
                    Ok(()) => None,
                    Err(e) => Some((format!("step {} ({desc}) could not run", i + 1), vec![e])),
                };
                prev = Some(desc);
                failed
            }
            TestStep::ExpectCommands { view, calls } => {
                let desc = format!("expect_commands on {view}");
                let failed = match scene.platform_commands(view) {
                    Err(e) => Some((format!("step {} ({desc}) could not run", i + 1), vec![e])),
                    Ok(actual) if actual == *calls => None,
                    Ok(actual) => Some((
                        format!("step {} ({desc})", i + 1),
                        vec![format!(
                            "expected the commands\n    {}\n  but the view was sent\n    {}",
                            calls.join("\n    "),
                            if actual.is_empty() {
                                "(none)".to_string()
                            } else {
                                actual.join("\n    ")
                            }
                        )],
                    )),
                };
                prev = Some(desc);
                failed
            }
            TestStep::Desktop(says) => {
                let desc = "the desktop changed".to_string();
                let said = desktop.as_ref().map_or(Ok(()), |desktop| desktop.say(says));
                scene.hear_desktop();
                scene.apply(&Step::Wait(1));
                let failed = said
                    .err()
                    .map(|e| (format!("step {} ({desc}) could not run", i + 1), vec![e]));
                prev = Some(desc);
                failed
            }
            TestStep::ExpectCalls(calls) => {
                let made = desktop
                    .as_ref()
                    .map_or(Ok(()), |desktop| desktop.was_called(calls));
                let desc = "expect_calls".to_string();
                let failed = made
                    .err()
                    .map(|e| (format!("step {} ({desc})", i + 1), vec![e]));
                prev = Some(desc);
                failed
            }
        };
        if let Some((at, reasons)) = failed {
            let tree = tree_text(&scene);
            return (Some(Failure { at, reasons, tree }), Some(scene));
        }
        let at = prev.as_ref().map_or_else(
            || format!("step {}", i + 1),
            |d| format!("step {} (after {d})", i + 1),
        );
        if let Some(failure) = faulted(project, &mut scene, at) {
            return (Some(failure), Some(scene));
        }
    }
    scene.settle(test.at);
    if let Some(failure) = faulted(project, &mut scene, "as the scene settled".to_string()) {
        return (Some(failure), Some(scene));
    }
    let tree = tree_text(&scene);
    let reasons = unmet(&test.last, &tree);
    if reasons.is_empty() {
        return (None, Some(scene));
    }
    let at = prev.map_or("on the first frame".to_string(), |d| {
        format!("after the last step ({d})")
    });
    (Some(Failure { at, reasons, tree }), Some(scene))
}

/// The failure a fault is: the program did something with no right answer
/// while it was driven, whatever it then drew.
fn faulted(project: &Project, scene: &mut Scene, at: String) -> Option<Failure> {
    let faults = scene.take_faults();
    if faults.is_empty() {
        return None;
    }
    let text = byard_compiler::diagnostics::render(
        &faults,
        project.source_map(),
        byard_compiler::diagnostics::Style::PLAIN,
    );
    Some(Failure {
        at,
        reasons: vec![text.trim_end().to_string()],
        tree: tree_text(scene),
    })
}

/// `file-name` for a picture: the name's letters and digits, lowercased, with
/// anything else between them one `-`.
fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_end_matches('-').to_string()
}

fn scenario_files(root: &Path) -> Result<Vec<PathBuf>, String> {
    let dir = root.join("tests");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .map_err(|_| {
            format!(
                "no tests: {} does not exist (scenarios are `tests/*.toml` in the project)",
                dir.display()
            )
        })?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "toml"))
        .collect();
    files.sort();
    if files.is_empty() {
        return Err(format!("no tests: {} has no `.toml` files", dir.display()));
    }
    Ok(files)
}

/// Every test of the project's scenario files, or all the mistakes in them.
fn load_tests(project: &Project, desktop: Option<&str>) -> Result<Vec<Test>, String> {
    let mut tests = Vec::new();
    let mut errors = Vec::new();
    for file in scenario_files(project.root())? {
        let stem = file
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("tests")
            .to_string();
        let text =
            std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        match parse_file(&stem, &text) {
            Ok(t) => tests.extend(t),
            Err(e) => errors.extend(e),
        }
    }
    for t in &tests {
        let ready = start_of(project, t).and_then(|_| check_desktop(project, t, desktop));
        if let Err(e) = ready {
            errors.push(format!("{}.toml: test \"{}\": {e}", t.file, t.name));
        }
    }
    if !errors.is_empty() {
        for e in &errors {
            style::err(e);
        }
        return Err(format!(
            "{} mistake{} in the scenario files; no test run",
            errors.len(),
            if errors.len() == 1 { "" } else { "s" }
        ));
    }
    Ok(tests)
}

fn print_failures(failures: &[(String, Failure)]) {
    if failures.is_empty() {
        return;
    }
    println!("\nfailures:");
    for (id, f) in failures {
        println!("\n---- {id} ----");
        println!("{}:", f.at);
        for r in &f.reasons {
            println!("  {r}");
        }
        if !f.tree.is_empty() {
            println!("the tree was:");
            for l in f.tree.lines() {
                println!("    {l}");
            }
        }
    }
}

pub fn run(args: &TestArgs<'_>) -> Result<(), String> {
    if args
        .path
        .is_some_and(|p| p.extension().is_some_and(|x| x == "byd"))
    {
        return Err(
            "`byard test` takes a project, not a `.byd` file: name the project directory \
             (a file path reads no manifest, so none of its packages)"
                .into(),
        );
    }
    let project = Project::load(args.path, "test")?;
    let mut tests = load_tests(&project, args.desktop)?;
    let total = tests.len();
    if let Some(f) = args.filter {
        tests.retain(|t| t.id().contains(f));
        if tests.is_empty() {
            return Err(format!("no test of the {total} matches `{f}`"));
        }
    }
    let filtered = total - tests.len();
    if let Some(dir) = args.shots {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }

    println!(
        "running {} test{}",
        tests.len(),
        if tests.len() == 1 { "" } else { "s" }
    );
    // The GPU is opened on the first picture, once; no adapter is one note.
    let mut gpu: Option<Result<Gpu, ()>> = None;
    let mut failures: Vec<(String, Failure)> = Vec::new();
    let mut passed = 0_usize;
    for test in &tests {
        let (outcome, scene) = run_test(&project, test, args.desktop);
        println!(
            "test {} ... {}",
            test.id(),
            if outcome.is_none() { "ok" } else { "FAILED" }
        );
        if let (Some(dir), Some(scene)) = (args.shots, scene) {
            let gpu = gpu.get_or_insert_with(|| match Gpu::open() {
                Ok(g) => Ok(g),
                Err(e) => {
                    style::info(&format!("{e}; the pictures are skipped"));
                    Err(())
                }
            });
            if let Ok(gpu) = gpu {
                let out = dir.join(format!("{}-{}.png", test.file, slug(&test.name)));
                let size = start_of(&project, test).map_or(super::shot::DEFAULT_SIZE, |s| s.size);
                write_picture(gpu, &scene, size, &out)?;
            }
        }
        match outcome {
            None => passed += 1,
            Some(f) => failures.push((test.id(), f)),
        }
    }
    print_failures(&failures);
    println!(
        "\ntest result: {}. {passed} passed; {} failed; {filtered} filtered out",
        if failures.is_empty() { "ok" } else { "FAILED" },
        failures.len()
    );
    if failures.is_empty() {
        Ok(())
    } else {
        Err(String::new())
    }
}

fn write_picture(gpu: &Gpu, scene: &Scene, size: (u32, u32), out: &Path) -> Result<(), String> {
    let scale = 2.0;
    // A program with surfaces has the screens as one picture, `name.png`, and a
    // picture of each surface at its own size, `name-surface.png` (RFC-0068 §9).
    if scene.has_windows() {
        let stem = out.with_extension("");
        let all = scene.surfaces();
        if !scene.is_lone_window() {
            let (pixels, w, h) = scene.composite(gpu, scale, None)?;
            image::save_buffer(out, &pixels, w, h, image::ColorType::Rgba8)
                .map_err(|e| format!("{}: {e}", out.display()))?;
        }
        for s in &all {
            // A surface made once per screen is told apart by the screen.
            let twin = all.iter().filter(|o| o.name == s.name).count() > 1;
            let name = if twin {
                format!("{}-{}", slug(s.name), slug(s.screen))
            } else {
                slug(s.name)
            };
            let path = PathBuf::from(format!("{}-{name}.png", stem.display()));
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let size = (s.size.0.round() as u32, s.size.1.round() as u32);
            save_png(gpu, s.frame, size, scale, s.transparent, &path)?;
        }
        return Ok(());
    }
    save_png(gpu, scene.frame(), size, scale, false, out)
}

fn save_png(
    gpu: &Gpu,
    frame: &byard_core::frame::RenderFrame,
    size: (u32, u32),
    scale: f32,
    transparent: bool,
    out: &Path,
) -> Result<(), String> {
    let pixels = gpu.paint(frame, size, scale, transparent)?;
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    let (pw, ph) = (
        (size.0 as f32 * scale).round() as u32,
        (size.1 as f32 * scale).round() as u32,
    );
    image::save_buffer(out, &pixels, pw, ph, image::ColorType::Rgba8)
        .map_err(|e| format!("{}: {e}", out.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TREE: &str = "Label \"Switches\" @ 24,24 392x24\n  Switch \"Wi-Fi\" = on [focusable] @ 24,64 52x30\n  Label \"1 on\" @ 24,100 40x17\n";

    fn parse(text: &str) -> Result<Vec<Test>, Vec<String>> {
        parse_file("f", text)
    }

    #[test]
    fn a_file_gives_defaults_and_a_test_overrides_them() {
        let tests = parse(
            "view = \"A\"\nsize = \"100x200\"\nscheme = \"dark\"\n\
             [[test]]\nname = \"one\"\nexpect = \"x\"\n\
             [[test]]\nname = \"two\"\nview = \"B\"\nscheme = \"light\"\nat = 300\nexpect = [\"x\"]\n",
        )
        .unwrap();
        assert_eq!(tests[0].view.as_deref(), Some("A"));
        assert_eq!(tests[0].size, Some((100, 200)));
        assert_eq!(tests[0].dark, Some(true));
        assert_eq!(tests[0].last.expect, ["x"]);
        assert_eq!(tests[1].view.as_deref(), Some("B"));
        assert_eq!(tests[1].dark, Some(false));
        assert_eq!(tests[1].at, 300);
    }

    /// RFC-0077 §7: a test starts from a view or a preview, not both, and
    /// its own one wins over the file's.
    #[test]
    fn a_test_starts_from_a_view_or_a_preview() {
        let tests = parse(
            "preview = \"Main/empty\"\n\
             [[test]]\nname = \"one\"\nexpect = \"x\"\n\
             [[test]]\nname = \"two\"\nview = \"B\"\nexpect = \"x\"\n",
        )
        .unwrap();
        assert_eq!(tests[0].preview.as_deref(), Some("Main/empty"));
        assert_eq!(tests[0].view, None);
        assert_eq!(tests[0].size, None, "the preview's own size counts");
        assert_eq!(tests[1].preview, None);
        assert_eq!(tests[1].view.as_deref(), Some("B"));
        let errs =
            parse("[[test]]\nname = \"both\"\nview = \"A\"\npreview = \"A/x\"\nexpect = \"x\"\n")
                .unwrap_err();
        assert!(
            errs[0].contains("starts from a `view` or a `preview`, not both"),
            "{errs:?}"
        );
    }

    #[test]
    fn steps_are_the_inputs_of_shot_and_checks_in_order() {
        let t = &parse(
            "[[test]]\nname = \"t\"\nsteps = [\n { tap = [1, 2.5] },\n { hover = 'Button \"A\"' },\n \
             { key = \"mod+a\" },\n { type = \"hi\" },\n { wait = 200 },\n { hold = [3, 4] },\n \
             { expect = [\"a\"], not = \"b\" },\n]\n",
        )
        .unwrap()[0];
        assert_eq!(t.steps.len(), 7);
        assert_eq!(t.steps[0], TestStep::Act(Act::Tap(Target::Point(1.0, 2.5))));
        assert_eq!(
            t.steps[1],
            TestStep::Act(Act::Hover(Target::Line("Button \"A\"".into())))
        );
        assert_eq!(t.steps[4], TestStep::Act(Act::Wait(200)));
        let TestStep::Check(c) = &t.steps[6] else {
            panic!("a check")
        };
        assert_eq!(
            (c.expect.as_slice(), c.not.as_slice()),
            (&["a".to_string()][..], &["b".to_string()][..])
        );
    }

    /// RFC-0073 §3: a scenario can script each gesture, like it scripts a tap.
    #[test]
    fn gestures_are_steps_of_their_own() {
        let t = &parse(
            "[[test]]\nname = \"t\"\nexpect = [\"x\"]\nsteps = [\n { pinch = 1.2 },\n { rotate = 30 },\n \
             { swipe = \"right\" },\n { smart_zoom = [10, 20] },\n]\n",
        )
        .unwrap()[0];
        assert_eq!(
            t.steps,
            [
                TestStep::Act(Act::Pinch(1.2)),
                TestStep::Act(Act::Rotate(30.0)),
                TestStep::Act(Act::Swipe(byard_core::SwipeDirection::Right)),
                TestStep::Act(Act::SmartZoom(10.0, 20.0)),
            ]
        );
        let errs =
            parse("[[test]]\nname = \"t\"\nexpect = [\"x\"]\nsteps = [{ swipe = \"sideways\" }]\n")
                .unwrap_err();
        assert!(errs[0].contains("left, right, up or down"), "{errs:?}");
    }

    #[test]
    fn every_mistake_is_reported_with_its_file_test_and_step() {
        let errs = parse(
            "[[test]]\nname = \"t\"\nexpect = \"x\"\nsteps = [{ tap = [1] }, { key = \"Flibber\" }, \
             { tap = [1, 2], wait = 3 }, { tapp = [1, 2] }, {}]\nsize = \"big\"\n\
             [[test]]\nname = \"t\"\nexpect = \"x\"\n\
             [[test]]\nname = \"empty\"\n\
             [[test]]\nexpect = \"x\"\nscheme = \"blue\"\n",
        )
        .unwrap_err();
        let all = errs.join("\n");
        assert!(
            all.contains("f.toml: test \"t\": step 1: `tap` takes [x, y] or text"),
            "{all}"
        );
        assert!(all.contains("step 2: `key`"), "{all}");
        assert!(all.contains("step 3: a step does one thing"), "{all}");
        assert!(
            all.contains("step 4: unknown key `tapp`; did you mean `tap`?"),
            "{all}"
        );
        assert!(all.contains("step 5: an empty step"), "{all}");
        assert!(all.contains("`size` must be \"WIDTHxHEIGHT\""), "{all}");
        assert!(
            all.contains("another test in this file has this name"),
            "{all}"
        );
        assert!(all.contains("test \"empty\": checks nothing"), "{all}");
        assert!(all.contains("test 4: needs a `name`"), "{all}");
    }

    #[test]
    fn an_unknown_key_suggests_the_near_one() {
        let errs = parse("[[test]]\nname = \"t\"\nexpet = \"x\"\n").unwrap_err();
        assert!(
            errs[0].contains("unknown key `expet`; did you mean `expect`?"),
            "{errs:?}"
        );
        let errs = parse("veiw = \"A\"\n").unwrap_err();
        assert!(
            errs.iter().any(|e| e.contains("did you mean `view`?")),
            "{errs:?}"
        );
    }

    #[test]
    fn a_file_with_no_tests_or_bad_toml_is_an_error() {
        assert!(parse("view = \"A\"\n").unwrap_err()[0].contains("no `[[test]]`"));
        assert!(parse("[[test\n").unwrap_err()[0].starts_with("f.toml:"));
    }

    #[test]
    fn expect_is_a_substring_and_exact_ignores_indent_and_bounds() {
        let check = |c: Check| unmet(&c, TREE);
        let c = Check {
            expect: vec!["Wi-Fi\" = on".into(), "@ 24,64".into()],
            exact: vec!["Switch \"Wi-Fi\" = on [focusable]".into()],
            not: vec!["= off".into()],
            not_exact: vec!["Label \"0 on\"".into()],
        };
        assert_eq!(check(c), Vec::<String>::new());
        // A substring is not an exact line.
        let r = check(Check {
            exact: vec!["Switch \"Wi-Fi\"".into()],
            ..Check::default()
        });
        assert_eq!(r.len(), 1);
        let r = check(Check {
            expect: vec!["= off".into()],
            not: vec!["Wi-Fi".into()],
            not_exact: vec!["Label \"1 on\"".into()],
            ..Check::default()
        });
        assert_eq!(r.len(), 3, "{r:?}");
        assert!(r[1].contains("Switch \"Wi-Fi\" = on"), "{r:?}");
    }

    #[test]
    fn a_picture_is_named_from_letters_and_digits() {
        assert_eq!(
            slug("A tap turns the switch on!"),
            "a-tap-turns-the-switch-on"
        );
        assert_eq!(slug("  --x__y "), "x-y");
    }
}
