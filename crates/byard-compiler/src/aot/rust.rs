//! Emit platform-independent state and a shared visitor for both targets.
use super::Lower;
use super::controls::ControlKind;
use std::fmt::Write as _;

pub(super) const SCHEMA: u32 = 22;

// One byte string per asset keeps rustc from building an expression for
// each sample. The emitted module remains usable without sidecar files.
pub(super) fn byte_literal(out: &mut String, bytes: &[u8]) {
    out.push_str("b\"");
    for (index, &byte) in bytes.iter().enumerate() {
        match byte {
            0 if bytes.get(index + 1).is_some_and(u8::is_ascii_digit) => out.push_str("\\x00"),
            0 => out.push_str("\\0"),
            b'\'' => out.push('\''),
            _ => out.extend(byte.escape_ascii().map(char::from)),
        }
    }
    out.push('"');
}

const NAV_HELPER: &str = r#"
#[allow(dead_code)]
#[derive(Default)]
struct ByldNavShared {
    paths: Vec<String>,
    current: usize,
    replace_next: bool,
    reflected: Option<String>,
}
// What the navigation containers of the view share.
#[allow(dead_code)]
#[derive(Default)]
struct ByldNavs {
    shared: std::collections::HashMap<(usize, usize), ByldNavShared>,
    // Whether one screen goes over another on its way in.
    moves: bool,
    // What became of the screens of one, by its number.
    asked: Option<(usize, Turn)>,
    // Whether the path of one was written back, and what reads it is to know.
    again: bool,
    // Incoming deep-link path for the current sync pass.
    deep_link: Option<String>,
    // Whether any mounted deep_link stack matched the incoming path.
    deep_link_accepted: bool,
}
#[allow(dead_code)]
struct ByldNavEntry<B> {
    path: String,
    body: B,
}
// One screen that gives way to another, and whether it goes back.
#[allow(dead_code)]
#[derive(Clone, Copy)]
struct ByldTurn {
    from: usize,
    to: usize,
    back: bool,
}
#[allow(dead_code)]
struct ByldNav<B> {
    entries: Vec<ByldNavEntry<B>>,
    // The ones that are gone, until what they do as they go has run.
    retired: Vec<ByldNavEntry<B>>,
    current: usize,
    last_path: Option<String>,
    turn: Option<ByldTurn>,
    turns: u32,
}
#[allow(dead_code)]
impl<B> ByldNav<B> {
    fn new() -> Self {
        Self { entries: Vec::new(), retired: Vec::new(), current: 0, last_path: None, turn: None, turns: 0 }
    }
    // The screens that show, the one behind first.
    fn on_screen(&self) -> std::iter::Flatten<std::array::IntoIter<Option<usize>, 2>> {
        let (behind, over) = match self.turn {
            None => (None, self.current),
            Some(turn) if turn.back => (Some(turn.to), turn.from),
            Some(turn) => (Some(turn.from), turn.to),
        };
        [behind, Some(over)].into_iter().flatten()
    }
    fn drop_from(&mut self, at: usize) {
        let at = at.min(self.entries.len());
        if NAV_RETIRES { self.retired.extend(self.entries.drain(at..)); } else { self.entries.truncate(at); }
    }
    fn arrive(&mut self) {
        if let Some(turn) = self.turn.take() { self.settle(turn.back); }
    }
    // What was gone back from is no more.
    fn settle(&mut self, back: bool) {
        if back { self.drop_from(self.current + 1); }
    }
    fn go(&mut self, to: usize, back: bool, moves: bool) {
        let from = std::mem::replace(&mut self.current, to);
        if moves && from != to {
            self.turns = self.turns.wrapping_add(1);
            self.turn = Some(ByldTurn { from, to, back });
        } else {
            self.settle(back);
        }
    }
    // Says whether its path is now another by the hand of a person.
    fn told(&mut self, turn: Turn) -> bool {
        match (turn, self.turn) {
            (Turn::Arrived, _) => self.arrive(),
            (Turn::Back, None) if self.current > 0 => self.go(self.current - 1, true, true),
            (Turn::Keep, Some(turn)) => return turn.back,
            (Turn::Undo, Some(turn)) => {
                self.go(turn.from, false, true);
            }
            _ => {}
        }
        false
    }
    fn share(&self, shared: &mut ByldNavShared) {
        shared.paths.clear();
        shared.paths.extend(self.entries.iter().map(|e| String::from(e.path.as_str())));
        shared.current = self.current;
    }
}
#[allow(dead_code)]
fn byld_match_route<'a>(path: &'a str, pattern: &[&str]) -> Option<Vec<&'a str>> {
    let mut params = Vec::new();
    let mut actual = path.split('/').filter(|s| !s.is_empty());
    for &seg in pattern {
        if seg == "*" {
            return Some(params);
        } else if seg.starts_with(':') {
            params.push(actual.next()?);
        } else if actual.next()? != seg {
            return None;
        }
    }
    actual.next().is_none().then_some(params)
}
#[allow(dead_code)]
fn byld_deep_link_path(url: &str) -> String {
    let path = match url.split_once("://") {
        Some((scheme, rest)) => {
            let authority = rest.split('/').next().unwrap_or("");
            let has_host = matches!(scheme, "http" | "https")
                || authority.contains('.')
                || authority.contains(':');
            if has_host {
                rest.find('/').map_or("/", |i| &rest[i..])
            } else {
                rest
            }
        }
        None => url.split_once(':').map_or(url, |(_, p)| p),
    };
    let path = path
        .split(['?', '#'])
        .next()
        .unwrap_or(path)
        .trim_end_matches('/');
    if path.is_empty() {
        String::from("/")
    } else if path.starts_with('/') {
        String::from(path)
    } else {
        format!("/{path}")
    }
}
"#;

const EFFECTS_HELPER: &str = r"
#[allow(dead_code)]
#[derive(Clone, Copy)]
struct EffectSlot {
    order: u64,
    mounted: bool,
    timer: u64,
    effect: usize,
}
#[allow(dead_code)]
struct ByldTimer {
    id: u64,
    effect: usize,
    token: usize,
    due_ms: u64,
    period_ms: u64,
    every: bool,
}
#[allow(dead_code)]
fn byld_collect_slot(
    slot: &mut EffectSlot,
    token: usize,
    live: bool,
    unmounted: &mut Vec<(u64, usize, usize, u64)>,
    mounted: &mut Vec<(u64, usize, usize)>,
) {
    if slot.mounted && !live {
        slot.mounted = false;
        unmounted.push((slot.order, slot.effect, token, slot.timer));
        slot.timer = 0;
    } else if !slot.mounted && live {
        slot.mounted = true;
        mounted.push((slot.order, slot.effect, token));
    }
}
#[allow(dead_code)]
fn byld_dur_ms_int(n: i64) -> u64 {
    u64::try_from(n).unwrap_or(0)
}
#[allow(dead_code, clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn byld_dur_ms_float(f: f64) -> u64 {
    if f >= 0.0 { f as u64 } else { 0 }
}
";

const CLOCK_HELPER: &str = r#"
#[allow(dead_code)]
#[derive(Clone, Copy)]
enum ByldClock {
    Fixed { base_secs: i64, anchor_ms: u64 },
    Fn(fn() -> String),
}
#[allow(dead_code)]
impl ByldClock {
    const DEFAULT: Self = Self::Fixed { base_secs: 0, anchor_ms: 0 };
    fn local(self, now_ms: u64) -> String {
        match self {
            Self::Fixed { base_secs, anchor_ms } => {
                let elapsed_secs = i64::try_from(now_ms.saturating_sub(anchor_ms) / 1000).unwrap_or(i64::MAX);
                byld_format_iso_secs(base_secs.saturating_add(elapsed_secs))
            }
            Self::Fn(f) => f(),
        }
    }
}
#[allow(dead_code)]
fn byld_is_leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}
#[allow(dead_code)]
fn byld_days_in(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if byld_is_leap(y) => 29,
        2 => 28,
        _ => 0,
    }
}
#[allow(dead_code)]
fn byld_days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(m);
    let d = i64::from(d);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}
#[allow(dead_code)]
fn byld_civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (y + i64::from(m <= 2), u32::try_from(m).unwrap_or(1), u32::try_from(d).unwrap_or(1))
}
#[allow(dead_code)]
fn byld_parse_iso_secs(text: &str) -> Result<i64, String> {
    let bad = || format!("`{text}` is not a date and time; write it as 2026-11-05T09:00:00");
    let bytes = text.as_bytes();
    let num = |range: std::ops::Range<usize>| -> Option<u32> {
        let part = text.get(range)?;
        if !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        part.parse().ok()
    };
    if bytes.len() < 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return Err(bad());
    }
    let year = i64::from(num(0..4).ok_or_else(bad)?);
    let month = num(5..7).ok_or_else(bad)?;
    let day = num(8..10).ok_or_else(bad)?;
    if !(1..=12).contains(&month) || day == 0 || day > byld_days_in(year, month) {
        return Err(bad());
    }
    let (h, m, s) = if bytes.len() >= 16 && (bytes[10] == b'T' || bytes[10] == b' ') {
        if bytes[13] != b':' {
            return Err(bad());
        }
        let h = num(11..13).ok_or_else(bad)?;
        let m = num(14..16).ok_or_else(bad)?;
        if h > 23 || m > 59 {
            return Err(bad());
        }
        let s = if bytes.get(16) == Some(&b':') {
            let s = num(17..19).ok_or_else(bad)?;
            if s > 59 {
                return Err(bad());
            }
            s
        } else {
            0
        };
        (h, m, s)
    } else if bytes.len() == 10 {
        (0, 0, 0)
    } else {
        return Err(bad());
    };
    let days = byld_days_from_civil(year, month, day);
    Ok(days * 86_400 + i64::from(h) * 3600 + i64::from(m) * 60 + i64::from(s))
}
#[allow(dead_code)]
fn byld_format_iso_secs(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = byld_civil_from_days(days);
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let ss = rem % 60;
    format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}")
}
"#;

const SLIDER_HELPER: &str = r#"
fn byld_step_decimals(step: f64) -> i32 {
    match format!("{}", step.abs()).split_once('.') {
        Some((_, frac)) => i32::try_from(frac.len().min(10)).unwrap_or(0),
        None => 0,
    }
}
fn byld_round_to_decimals(val: f64, decimals: i32) -> f64 {
    let factor = 10f64.powi(decimals);
    (val * factor).round() / factor
}
fn byld_slider_value(raw: f64, min: f64, max: f64, step: Option<f64>) -> f64 {
    let (lo, hi) = if min <= max { (min, max) } else { (max, min) };
    let clamped = if raw.is_finite() { raw.clamp(lo, hi) } else { lo };
    let val = match step {
        Some(s) if s.is_finite() && s > 0.0 => {
            byld_round_to_decimals((clamped / s).round() * s, byld_step_decimals(s))
        }
        _ => byld_round_to_decimals(clamped, 3),
    };
    val.clamp(lo, hi)
}
"#;

const FORMAT_HELPER: &str = r#"
#[allow(dead_code)]
enum ByldArg<'a> {
    None,
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(&'a str),
}
struct ByldSpec {
    group: bool,
    decimals: Option<u8>,
    width: Option<u16>,
    zero: bool,
    align: Option<char>,
    fill: Option<char>,
    percent: bool,
}
#[allow(clippy::cast_precision_loss)]
fn byld_format(value: ByldArg<'_>, spec: ByldSpec) -> String {
    let number = matches!(value, ByldArg::Int(_) | ByldArg::Float(_));
    let mut text = match value {
        ByldArg::None => String::new(),
        ByldArg::Int(n) if spec.percent => {
            let f = n as f64 * 100.0;
            match spec.decimals {
                Some(d) => byld_format_fixed(f, d),
                None => f.to_string(),
            }
        }
        ByldArg::Int(n) => match spec.decimals {
            Some(d) => byld_format_fixed(n as f64, d),
            None => n.to_string(),
        },
        ByldArg::Float(f) if spec.percent => {
            let f = f * 100.0;
            match spec.decimals {
                Some(d) => byld_format_fixed(f, d),
                None => f.to_string(),
            }
        }
        ByldArg::Float(f) => match spec.decimals {
            Some(d) => byld_format_fixed(f, d),
            None => f.to_string(),
        },
        ByldArg::Bool(b) => b.to_string(),
        ByldArg::Str(s) => s.to_string(),
    };
    if spec.group && number {
        text = byld_group_thousands(&text);
    }
    if spec.percent && number {
        text.push('%');
    }
    byld_pad_to_width(text, spec, number)
}
fn byld_format_fixed(f: f64, decimals: u8) -> String {
    let s = format!("{f:.*}", usize::from(decimals));
    match s.strip_prefix('-') {
        Some(abs) if abs.bytes().all(|b| matches!(b, b'0' | b'.')) => abs.to_string(),
        _ => s,
    }
}
fn byld_pad_to_width(text: String, spec: ByldSpec, number: bool) -> String {
    let Some(width) = spec.width.map(usize::from) else {
        return text;
    };
    let len = text.chars().count();
    if len >= width {
        return text;
    }
    let gap = width - len;
    if spec.zero && number && spec.align.is_none() {
        let (sign, digits) = match text.strip_prefix('-') {
            Some(rest) => ("-", rest),
            None => ("", text.as_str()),
        };
        return format!("{sign}{}{digits}", "0".repeat(gap));
    }
    let align = spec.align.unwrap_or(if number { '>' } else { '<' });
    let (left, right) = match align {
        '<' => (0, gap),
        '^' => (gap / 2, gap - gap / 2),
        _ => (gap, 0),
    };
    let fill = spec.fill.unwrap_or(' ').to_string();
    format!("{}{text}{}", fill.repeat(left), fill.repeat(right))
}
fn byld_group_thousands(text: &str) -> String {
    let (sign, unsigned) = match text.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", text),
    };
    let digits = unsigned.bytes().take_while(u8::is_ascii_digit).count();
    if digits < 4 {
        return text.to_string();
    }
    let (whole, fraction) = unsigned.split_at(digits);
    let mut out = String::with_capacity(text.len() + digits / 3);
    out.push_str(sign);
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (digits - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out.push_str(fraction);
    out
}
"#;

/// A list of a few items is looked through again for each, which allocates
/// nothing; a longer one is remembered.
const REPEATS_HELPER: &str = r"
fn byld_repeats<'k, T>(
    seen: &mut std::collections::HashSet<Key<'k>>,
    items: &'k [T],
    at: usize,
    key: impl Fn(&'k T) -> Key<'k>,
) -> bool {
    let this = key(&items[at]);
    if at < 16 {
        return items[..at].iter().any(|item| key(item) == this);
    }
    if seen.is_empty() {
        seen.extend(items[..at].iter().map(&key));
    }
    !seen.insert(this)
}
";

const COLOR_HELPER: &str = r"
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss, clippy::cast_sign_loss)]
fn byld_color(hex: i64) -> [f32; 4] {
    fn linear(byte: u32) -> f32 {
        let c = (byte & 0xFF) as f32 / 255.0;
        if c <= 0.040_45 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    }
    let v = hex as u32;
    let alpha = hex & (1 << 32) != 0 || (hex as u64 & 0xFFFF_FFFF) > 0x00FF_FFFF;
    [
        linear(v >> 16),
        linear(v >> 8),
        linear(v),
        if alpha { (v >> 24) as f32 / 255.0 } else { 1.0 },
    ]
}
";

const ROWS: &str = r"
#[allow(dead_code)]
enum OwnedKey {
    Str(Box<str>),
    Int(i64),
}
#[allow(dead_code)]
impl OwnedKey {
    fn borrowed(&self) -> Key<'_> {
        match self {
            Self::Str(key) => Key::Str(key),
            Self::Int(key) => Key::Int(*key),
        }
    }
}
#[allow(dead_code)]
struct WhenState<T> {
    mounted: bool,
    // Whether it has gone and is still drawn.
    leaving: bool,
    state: Option<Box<T>>,
}
#[allow(dead_code)]
impl<T> WhenState<T> {
    fn new() -> Self {
        Self { mounted: false, leaving: false, state: None }
    }

    fn leave(&mut self, gone: impl Fn(&T) -> bool) {
        self.leaving |= self.mounted;
        self.leaving &= self.state.as_deref().is_some_and(|state| !gone(state));
        self.mounted = false;
    }
}
#[allow(dead_code)]
struct Rows<T> {
    keys: Vec<OwnedKey>,
    visible: Vec<(usize, usize)>,
    state: Vec<T>,
}
#[allow(dead_code)]
impl<T> Rows<T> {
    fn new() -> Self {
        Self { keys: Vec::new(), visible: Vec::new(), state: Vec::new() }
    }

    fn sync<'k, I>(
        &mut self,
        next_token: &mut usize,
        items: &'k [I],
        key: impl Fn(usize, &'k I) -> Key<'k>,
        mut init: impl FnMut(usize, &I) -> T,
    ) {
        if self.keys.len() == items.len()
            && self.keys.iter().zip(items).enumerate().all(|(at, (old, item))| old.borrowed() == key(at, item))
        {
            return;
        }
        // Move retained state into the new list order and discard retired keys.
        let mut previous: std::collections::HashMap<_, _> = self.visible.drain(..)
            .zip(self.state.drain(..))
            .map(|((item_index, token), state)| (self.keys[item_index].borrowed(), (token, state)))
            .collect();
        let mut seen = std::collections::HashSet::new();
        let mut keys = Vec::with_capacity(items.len());
        for (item_index, item) in items.iter().enumerate() {
            let key = key(item_index, item);
            if seen.insert(key) {
                let (token, state) = previous.remove(&key).unwrap_or_else(|| {
                    let token = *next_token;
                    *next_token += 1;
                    let row_index = self.visible.len();
                    (token, init(row_index, item))
                });
                self.visible.push((item_index, token));
                self.state.push(state);
            }
            keys.push(match key {
                Key::Int(value) => OwnedKey::Int(value),
                Key::Str(value) => OwnedKey::Str(value.into()),
            });
        }
        self.keys = keys;
    }
}
";

const ROWS_TOK: &str = r"
#[allow(dead_code)]
enum OwnedKey {
    Str(Box<str>),
    Int(i64),
}
#[allow(dead_code)]
impl OwnedKey {
    fn borrowed(&self) -> Key<'_> {
        match self {
            Self::Str(key) => Key::Str(key),
            Self::Int(key) => Key::Int(*key),
        }
    }
}
#[allow(dead_code)]
struct WhenState<T> {
    mounted: bool,
    // Whether it has gone and is still drawn.
    leaving: bool,
    state: Option<Box<T>>,
}
#[allow(dead_code)]
impl<T> WhenState<T> {
    fn new() -> Self {
        Self { mounted: false, leaving: false, state: None }
    }

    fn leave(&mut self, gone: impl Fn(&T) -> bool) {
        self.leaving |= self.mounted;
        self.leaving &= self.state.as_deref().is_some_and(|state| !gone(state));
        self.mounted = false;
    }
}
#[allow(dead_code)]
struct Rows<T> {
    keys: Vec<OwnedKey>,
    visible: Vec<(usize, usize)>,
    state: Vec<T>,
}
#[allow(dead_code)]
impl<T> Rows<T> {
    fn new() -> Self {
        Self { keys: Vec::new(), visible: Vec::new(), state: Vec::new() }
    }

    fn sync<'k, I>(
        &mut self,
        next_token: &mut usize,
        items: &'k [I],
        key: impl Fn(usize, &'k I) -> Key<'k>,
        mut init: impl FnMut(usize, &I, usize) -> T,
    ) {
        if self.keys.len() == items.len()
            && self.keys.iter().zip(items).enumerate().all(|(at, (old, item))| old.borrowed() == key(at, item))
        {
            return;
        }
        // Move retained state into the new list order and discard retired keys.
        let mut previous: std::collections::HashMap<_, _> = self.visible.drain(..)
            .zip(self.state.drain(..))
            .map(|((item_index, token), state)| (self.keys[item_index].borrowed(), (token, state)))
            .collect();
        let mut seen = std::collections::HashSet::new();
        let mut keys = Vec::with_capacity(items.len());
        for (item_index, item) in items.iter().enumerate() {
            let key = key(item_index, item);
            if seen.insert(key) {
                let (token, state) = previous.remove(&key).unwrap_or_else(|| {
                    let token = *next_token;
                    *next_token += 1;
                    let row_index = self.visible.len();
                    (token, init(row_index, item, token))
                });
                self.visible.push((item_index, token));
                self.state.push(state);
            }
            keys.push(match key {
                Key::Int(value) => OwnedKey::Int(value),
                Key::Str(value) => OwnedKey::Str(value.into()),
            });
        }
        self.keys = keys;
    }
}
";

const ROWS_FX: &str = r"
#[allow(dead_code)]
enum OwnedKey {
    Str(Box<str>),
    Int(i64),
}
#[allow(dead_code)]
impl OwnedKey {
    fn borrowed(&self) -> Key<'_> {
        match self {
            Self::Str(key) => Key::Str(key),
            Self::Int(key) => Key::Int(*key),
        }
    }
}
#[allow(dead_code)]
struct WhenState<T> {
    mounted: bool,
    // Whether it has gone and is still drawn.
    leaving: bool,
    state: Option<Box<T>>,
}
#[allow(dead_code)]
impl<T> WhenState<T> {
    fn new() -> Self {
        Self { mounted: false, leaving: false, state: None }
    }

    fn leave(&mut self, gone: impl Fn(&T) -> bool) {
        self.leaving |= self.mounted;
        self.leaving &= self.state.as_deref().is_some_and(|state| !gone(state));
        self.mounted = false;
    }
}
#[allow(dead_code)]
struct Rows<T> {
    keys: Vec<OwnedKey>,
    visible: Vec<(usize, usize)>,
    state: Vec<T>,
    retired: Vec<(usize, T)>,
}
#[allow(dead_code)]
impl<T> Rows<T> {
    fn new() -> Self {
        Self { keys: Vec::new(), visible: Vec::new(), state: Vec::new(), retired: Vec::new() }
    }

    fn sync<'k, I>(
        &mut self,
        next_token: &mut usize,
        items: &'k [I],
        key: impl Fn(usize, &'k I) -> Key<'k>,
        mut init: impl FnMut(usize, &I, usize) -> T,
    ) {
        if self.keys.len() == items.len()
            && self.keys.iter().zip(items).enumerate().all(|(at, (old, item))| old.borrowed() == key(at, item))
        {
            return;
        }
        // Move retained state into the new list order and hold retired keys until unmount settles.
        let mut previous: std::collections::HashMap<_, _> = self.visible.drain(..)
            .zip(self.state.drain(..))
            .map(|((item_index, token), state)| (self.keys[item_index].borrowed(), (token, state)))
            .collect();
        let mut seen = std::collections::HashSet::new();
        let mut keys = Vec::with_capacity(items.len());
        for (item_index, item) in items.iter().enumerate() {
            let key = key(item_index, item);
            if seen.insert(key) {
                let (token, state) = previous.remove(&key).unwrap_or_else(|| {
                    let token = *next_token;
                    *next_token += 1;
                    let row_index = self.visible.len();
                    (token, init(row_index, item, token))
                });
                self.visible.push((item_index, token));
                self.state.push(state);
            }
            keys.push(match key {
                Key::Int(value) => OwnedKey::Int(value),
                Key::Str(value) => OwnedKey::Str(value.into()),
            });
        }
        for (_, (token, state)) in previous {
            self.retired.push((token, state));
        }
        self.keys = keys;
    }
}
";

pub(super) fn emit(lower: &Lower<'_>, app: Option<&super::App<'_>>) -> String {
    let model = &lower.model;
    let controllers = lower.calls.first.is_some();
    let (wake, advance) = if controllers && lower.calls.script.is_some() {
        ("fn next_timer_ms", "fn advance_timers")
    } else {
        ("pub fn next_wake", "pub fn advance")
    };
    let theme = lower.expressions.theme;
    let faded = model.theme.filter(|_| super::theme::fades(theme));
    let changes = lower.changes();
    let memory_pressure = lower.memory_pressure_effects();
    let mp_enum = lower.memory_pressure_enum();
    let notification_clicks = lower.notification_click_effects();
    let opens = lower.effect_pattern(|kind| matches!(kind, super::EffectKind::Open));
    let shortcuts = lower.shortcuts();
    // What moves with the time keeps the time it was last told.
    let timed = lower.has_effects || model.uses_clock || faded.is_some();
    let unhandled = if controllers { ", unhandled: None" } else { "" };
    let mut out = format!(
        "/// Native interface version.\npub const SCHEMA: u32 = {SCHEMA};\n/// Byld edition.\npub const EDITION: &str = {:?};\n",
        lower.edition()
    );
    if lower.expressions.has_words() {
        out.push_str(if app.is_some() {
            "#[inline]\n#[allow(dead_code)]\nfn byld_tr(fallback: &'static str) -> Str { byard_platform::aot::words::tr(fallback) }\n\
#[inline]\n#[allow(dead_code)]\nfn byld_tr_key(key: &str, fallback: &'static str) -> Str { byard_platform::aot::words::tr_key(key, fallback) }\n\
#[inline]\n#[allow(dead_code)]\nfn byld_tr_tpl(key: &str) -> Option<std::sync::Arc<str>> { byard_platform::aot::words::template(key) }\n\
#[inline]\n#[allow(dead_code)]\nfn byld_tr_fill(template: &str, args: &[(&str, String)]) -> String { byard_platform::aot::words::fill(template, args) }\n\
#[inline]\n#[allow(dead_code)]\nfn byld_tr_plain<R>(run: impl FnOnce() -> R) -> R { byard_platform::aot::words::with_plain(run) }\n"
        } else {
            "#[inline]\n#[allow(dead_code)]\nfn byld_tr(fallback: &'static str) -> Str { Str::Borrowed(fallback) }\n\
#[inline]\n#[allow(dead_code)]\nfn byld_tr_key(_key: &str, fallback: &'static str) -> Str { Str::Borrowed(fallback) }\n\
#[inline]\n#[allow(dead_code)]\nfn byld_tr_tpl(_key: &str) -> Option<std::sync::Arc<str>> { None }\n\
#[inline]\n#[allow(dead_code)]\nfn byld_tr_fill(_template: &str, _args: &[(&str, String)]) -> String { String::new() }\n\
#[inline]\n#[allow(dead_code)]\nfn byld_tr_plain<R>(run: impl FnOnce() -> R) -> R { run() }\n"
        });
    }
    if lower.dynamic_vectors {
        out.push_str("fn byld_vector(path:&str)->(u32,&'static str,&'static [u8]){match path {\n");
        for (slot, source) in lower.vectors.iter().enumerate() {
            if let super::VectorSource::Asset(path, _) = source {
                let _ = writeln!(out, "{path:?}=>({slot},{path:?},VECTOR_{slot}),");
            }
        }
        out.push_str("_=>(0,\"\",&[]),}}\n");
    }
    for (slot, field) in lower.fields.iter().enumerate() {
        let _ = write!(out, "static VECTOR_{slot}: &[u8] = ");
        byte_literal(&mut out, field);
        out.push_str(";\n");
    }
    out.push_str(
        r#"
/// Key identifying a repeated row.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Key<'a> {
    /// A string key borrowed from the view.
    Str(&'a str),
    /// An integer key.
    Int(i64),
}
/// The kind of a layout container.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// A desktop menu rendered inside the view.
    MenuBar,
    /// A context menu owned by the enclosing element.
    ContextMenu,
    /// A title or nested menu.
    Menu,
    /// An actionable entry.
    MenuItem,
    /// A divider between entries.
    Separator,
    /// A vertical stack by default.
    Column,
    /// A horizontal stack.
    Row,
    /// A general container; vertical unless its direction says otherwise.
    Box,
    /// One child over the other.
    ZStack,
    /// A two-dimensional layout.
    Grid,
    /// A container that cuts what is in it at its edge.
    Clip,
    /// One that moves what goes past its edge.
    ScrollView,
    /// A button that holds children.
    Button,
}
/// Where a stack puts what does not fill it.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// In the middle.
    Center,
    /// At the top left.
    TopStart,
    /// At the top right.
    TopEnd,
    /// At the bottom left.
    BottomStart,
    /// At the bottom right.
    BottomEnd,
    /// In the middle of the top.
    Top,
    /// In the middle of the bottom.
    Bottom,
    /// In the middle of the left.
    Start,
    /// In the middle of the right.
    End,
}
/// Cross-axis alignment of a container's children.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    /// Pack against the start of the cross axis.
    Start,
    /// Center on the cross axis.
    Center,
    /// Pack against the end of the cross axis.
    End,
    /// Fill the cross axis.
    Stretch,
}
/// Main-axis distribution of a container's children.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Justify {
    /// Pack against the start.
    Start,
    /// Center.
    Center,
    /// Pack against the end.
    End,
    /// Even space between children.
    Between,
    /// Even space around children.
    Around,
    /// Even space including both ends.
    Evenly,
}
/// Where the lines of a text sit in its width.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextAlign {
    /// Where a line begins.
    Start,
    /// In the middle.
    Center,
    /// Where a line ends.
    End,
    /// From one edge to the other.
    Justify,
}
/// How an image is scaled and positioned inside its bounding rect.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ImageFit {
    /// Stretch to fill, ignoring aspect ratio.
    #[default]
    Fill,
    /// Scale uniformly to contain inside the rect.
    Contain,
    /// Scale uniformly to cover the rect.
    Cover,
    /// No scaling, image at natural size.
    None,
}
/// Layout and paint data of one node, with what it leaves unsaid as the theme
/// has it. Lengths are logical pixels, colors are linear RGBA, and sides go
/// from the top round to the left.
#[allow(dead_code, clippy::struct_excessive_bools)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Props<'a> {
    /// Container kind; meaningless on leaves.
    pub shape: Shape,
    /// Whether children flow horizontally.
    pub row: bool,
    /// Whether horizontal flow and spacing mirror right-to-left.
    pub rtl: Option<bool>,
    /// Where a stack puts its children.
    pub place: Place,
    /// Whether the children of a row go on to another line.
    pub wrap: bool,
    /// Whether what is in it goes past its edge and is scrolled to, sideways
    /// and down.
    pub scrolls: [bool; 2],
    /// Explicit width.
    pub width: Option<f32>,
    /// Explicit height.
    pub height: Option<f32>,
    /// Least width.
    pub min_width: Option<f32>,
    /// Least height.
    pub min_height: Option<f32>,
    /// Most width.
    pub max_width: Option<f32>,
    /// Most height.
    pub max_height: Option<f32>,
    /// Space between children.
    pub gap: f32,
    /// Space between the lines of a row that wraps, when it is not the gap.
    pub row_gap: Option<f32>,
    /// Column tracks.
    pub columns: &'a str,
    /// Row tracks.
    pub rows: &'a str,
    /// Space between columns.
    pub col_gap: Option<f32>,
    /// First column of this item.
    pub grid_col: Option<i64>,
    /// First row of this item.
    pub grid_row: Option<i64>,
    /// Columns occupied.
    pub col_span: Option<i64>,
    /// Rows occupied.
    pub row_span: Option<i64>,
    /// Space inside its edges.
    pub padding: [f32; 4],
    /// Space around it.
    pub margin: [f32; 4],
    /// Cross-axis alignment of children.
    pub align: Align,
    /// Main-axis distribution of children.
    pub justify: Justify,
    /// Its own cross-axis alignment, over its parent's.
    pub align_self: Option<Align>,
    /// Share of the parent's free main-axis space.
    pub grow: f32,
    /// Size along the parent's main axis before growing.
    pub basis: Option<f32>,
    /// Share of what does not fit that it gives up.
    pub shrink: Option<f32>,
    /// Background fill, or the accent of a control.
    pub bg: Option<[f32; 4]>,
    /// Corner radii, from the top left one round.
    pub radius: [f32; 4],
    /// How far its corners are from circular to continuous.
    pub smooth: f32,
    /// The line along its edge.
    pub border: Option<[f32; 4]>,
    /// How thick that line is.
    pub border_width: f32,
    /// Gap in the top edge of the border (`[start, length]`).
    pub border_gap: [f32; 2],
    /// Shape combine mode (0 none, 1 canvas fuse, 2 canvas morph, 3 fused element backgrounds).
    pub group_mode: u8,
    /// Canvas shape combine scalar (radius for fuse, phase for morph).
    pub group_param: f32,
    /// What the alpha of all it draws is multiplied by.
    pub opacity: f32,
    /// Whether it draws nothing but the one element in it.
    pub carries: bool,
    /// The corners of the edge what is in it is cut at, when it is.
    pub cut: Option<[f32; 4]>,
    /// Text color.
    pub color: Option<[f32; 4]>,
    /// Font size.
    pub size: f32,
    /// Font weight, from 100 to 900, or 0 for the one its axes say.
    pub weight: u16,
    /// Height of a line, as a part of the font size.
    pub line: f32,
    /// Space after each letter, as a part of the font size.
    pub tracking:f32,
    /// Index into FONTS.
    pub family:Option<usize>,
    /// Variable typeface axes, `[0; 4]`-terminated.
    pub variations: [([u8; 4], f32); 6],
    /// Whether text goes on to another line where it does not fit.
    pub text_wrap: bool,
    /// The most lines text takes, 0 for as many as there are.
    pub max_lines: u16,
    /// Whether text past the last line is cut with no ellipsis.
    pub clip: bool,
    /// Where the lines of the text sit.
    pub text_align: TextAlign,
    /// Color of a field's placeholder.
    pub hint: Option<[f32; 4]>,
    /// Color behind what is selected in a field.
    pub selection: Option<[f32; 4]>,
    /// Whether a field that has the keyboard has a line under it.
    pub indicator: bool,
    /// How an image is scaled within its rect.
    pub fit: ImageFit,
}
#[allow(dead_code)]
impl Props<'_> {
    const DEFAULT: Self = Self {
        shape: Shape::Column,
        row: false,
        rtl: None,
        place: Place::Center,
        wrap: false,
        scrolls: [false; 2],
        width: None,
        height: None,
        min_width: None,
        min_height: None,
        max_width: None,
        max_height: None,
        gap: 0.0,
        row_gap: None,
        columns: "",
        rows: "",
        col_gap: None,
        grid_col: None,
        grid_row: None,
        col_span: None,
        row_span: None,
        padding: [0.0; 4],
        margin: [0.0; 4],
        align: Align::Stretch,
        justify: Justify::Start,
        align_self: None,
        grow: 0.0,
        basis: None,
        shrink: None,
        bg: None,
        radius: [0.0; 4],
        smooth: 0.0,
        border: None,
        border_width: 2.0,
        border_gap: [0.0; 2],
        group_mode: 0,
        group_param: 0.0,
        opacity: 1.0,
        carries: false,
        cut: None,
        color: None,
        size: 16.0,
        weight: 400,
        line: 1.2,
        tracking: 0.0,
        family:None,variations:[([0; 4], 0.0); 6],
        text_wrap: true,
        max_lines: 0,
        clip: false,
        text_align: TextAlign::Start,
        hint: None,
        selection: None,
        indicator: true,
        fit: ImageFit::Fill,
    };
}
/// Shape coordinates in local logical pixels.
#[allow(dead_code)]
#[derive(Clone,Copy)]
pub enum Primitive {
    /// Center, radius, start and sweep in degrees.
    Arc([f32;5]),
    /// Endpoints.
    Line([f32;4]),
    /// Position, size, radius and smoothing.
    Rect([f32;6]),
    /// Center, radius, corner, inner ratio, rotation, sides and notch.
    Ngon([f32;8]),
    /// Endpoints with their control points between them.
    Bezier([f32;8]),
}
/// A segment in local logical pixels.
#[allow(dead_code)]
#[derive(Clone,Copy)]
pub enum Segment {
    /// Begin a subpath.
    Move([f32;2]),
    /// Straight line to a point.
    Line([f32;2]),
    /// Control point and end.
    Quad([f32;2],[f32;2]),
    /// Two control points and end.
    Cubic([f32;2],[f32;2],[f32;2]),
    /// Close the subpath.
    Close,
}
/// Ordered call to a mounted view.
#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct PlatformCommand{
    /// Rust widget success and failure actions, if this targets a widget.
    pub native:Option<[Option<usize>;2]>,
    /// The name following as.
    pub anchor:&'static str,
    /// Declared command.
    pub name:&'static str,
    /// Values in call order.
    pub args:Vec<PlatformProp>,
}
/// A property crossing the boundary to a platform view.
#[derive(Clone, Debug, PartialEq)]
#[allow(dead_code)]
pub enum PlatformProp {
    /// Named fields of a platform event.
    Record(Vec<(String,PlatformProp)>),
    /// Typed lists supplied to the editor.
    List(Vec<PlatformProp>),
    /// Numeric series.
    Floats(Vec<f64>),
    /// Integer or packed color.
    Int(i64),
    /// Fractional number.
    Float(f64),
    /// Toggle.
    Bool(bool),
    /// Owned text.
    Str(String),
}
#[allow(dead_code)]
impl PlatformProp{
    /// Look up an event field by name.
    pub fn field(&self,key:&str)->Option<&Self>{
        let Self::Record(fields)=self else{return None};
        fields.iter().find(|(k,_)|k==key).map(|(_,v)|v)
    }
}
/// One event of the compiled view tree, in source order.
#[allow(dead_code)]
pub enum Node<'a> {
"#,
    );
    if model.code_editor {
        out.push_str(
            r"    /// A document owned by the application's controllers.
    CodeEditor {
        /// Stable interaction identity.
        id: usize,
        /// Shared document key.
        document: String,
        /// Explicit line height in logical pixels.
        line_height: Option<f32>,
        /// Optional family selected by the app.
        font: Option<String>,
        /// Handlers for document and input events.
        events: Vec<(&'static str, usize)>,
        /// Editor preferences.
        values: Vec<(&'static str, PlatformProp)>,
        /// Layout and lettering.
        props: &'a Props<'a>,
    },
",
        );
    }
    out.push_str(r"
    /// A platform view, including the properties this visit provided.
    Platform {
        /// Drawn by a Rust widget in the frame.
        native: bool,
        /// Event handlers for this instance.
        events:Vec<(String,usize)>,
        /// Mounted instance.
        id: usize,
        /// Manifest type.
        name: &'static str,
        /// Byld command target.
        anchor: Option<&'static str>,
        /// Properties in declaration order.
        values: Vec<(&'static str, PlatformProp)>,
        /// Layout of the leaf.
        props: &'a Props<'a>,
    },
    /// A fixed-size drawing surface.
    Canvas {
        /// Size and appearance.
        props: &'a Props<'a>
    },
    /// Text drawn inside the next canvas.
    CanvasText {
        /// Rendered text.
        text: std::fmt::Arguments<'a>,
        /// Horizontal anchor.
        x: f32,
        /// Vertical center.
        y: f32,
        /// Horizontal alignment (0 start, 1 center, 2 end).
        align: u8,
        /// Font size in logical pixels.
        size: f32,
        /// Font weight axis value.
        weight: u16,
        /// Optional font table slot.
        family: Option<usize>,
        /// Letter tracking.
        tracking: f32,
        /// Linear RGBA color.
        color: [f32; 4],
        /// Alpha multiplier.
        opacity: f32,
    },
    /// An MSDF vector path attached to the next canvas.
    CanvasVector {
        /// Stable index of this field in the atlas.
        slot: u32,
        /// Embedded RGBA distance field.
        field: &'static [u8],
        /// Linear fill color.
        fill: [f32; 4],
        /// Alpha multiplier.
        opacity: f32,
    },
    /// Geometry and paint attached to the next canvas.
    Drawing {
        /// Built-in geometry, absent for paths.
        primitive:Option<Primitive>,
        /// Dash and gap.
        dash:[f32;2],
        /// Offset into the dash pattern.
        dash_offset:f32,
        /// Glow radius.
        halo:f32,
        /// Fill gradient.
        gradient: Option<&'a Ramp>,
        /// Stroke gradient.
        outline:Option<&'a Ramp>,
        /// Local path segments.
        commands: &'a [Segment],
        /// Linear fill color.
        fill:[f32;4],
        /// Linear outline color.
        stroke:[f32;4],
        /// Stroke width.
        width:f32,
        /// Line cap.
        cap:u8,
        /// Line join.
        join:u8,
        /// Even-odd fill rule.
        even_odd:bool,
        /// Alpha multiplier.
        opacity:f32,
    },
    /// A clip mask attached to the next container.
    ClipMask {
        /// Local path segments.
        commands: &'a [Segment],
        /// Even-odd fill rule.
        even_odd: bool,
    },
    /// What the element that comes next is besides what it draws.
    Area(&'a Area<'a>),
    /// What the element that comes next draws besides its box, and where.
    Effects(&'a Effects),
    /// The light of the element that comes next.
    Light(&'a Glow),
    /// How the element that comes next scrolls what is in it.
    Scroll {
        /// The element, from one visit to the next.
        id: usize,
        /// Sideways, and down.
        along: [Along; 2],
        /// Where it settles once scrolling stops.
        snap: Snap,
        /// Where a snapped item aligns within the viewport.
        snap_align: SnapAlign,
        /// Custom spring curve driving the snap glide, if any.
        snap_spring: Option<Curve>,
        /// Reflected page index, and the control that writes it back.
        page: Option<(i64, usize)>,
        /// Declared page count, if any.
        page_count: Option<i64>,
        /// Fraction of scrollable extent at which `end_reached` fires, if handled.
        end_threshold: Option<f32>,
        /// Action index fired when scrolling crosses `end_threshold`.
        end_reached: Option<usize>,
        /// Whether downward over-drag at the top drives pull-to-refresh.
        pull_refresh: bool,
        /// Action index fired when a pull-to-refresh drag releases past the threshold.
        refresh: Option<usize>,
        /// Whether the first child is a collapsing header pinned to the viewport top.
        collapse_header: bool,
        /// Minimum collapsed height of the header in logical pixels (default 56).
        collapse_min: Option<f32>,
        /// Where the host writes the current collapse fraction (`0.0..=1.0`).
        scroll_fraction: Option<&'a mut f64>,
    },
    /// The shadows the element that comes next casts, the first over the rest.
    Shadows {
        /// All of them.
        cast: &'a [Shadow],
        /// The number of their motion and how it goes, when they have one.
        moves: Option<(usize, Curve)>,
    },
    /// The container that comes next is one of screens. There are two while one gives
    /// way to the other, and how far it has gone is for the host to say.
    Turning {
        /// The container, from one visit to the next, for `View::turn`.
        id: usize,
        /// How a screen gives way to another.
        how: Passage,
        /// While one does, which time it is and whether it goes back.
        turn: Option<(u32, bool)>,
        /// Whether a person may go back now, from the edge and with two fingers.
        back: [bool; 2],
    },
    /// The container that comes next is a screen of the one that is open.
    Screen {
        /// Whether it is the one that arrives, or that is there. The other is over
        /// the same place.
        arrives: bool,
    },
    /// The container that comes next is a layer over the window, which takes no place
    /// where it is written. Its area says what `Event::Dismiss` runs.
    Overlay {
        /// Whether nothing under it can be used while it is there.
        modal: bool,
        /// Whether a press beside what is in it, or Escape, asks it to go.
        outside: bool,
        /// What a modal one dims the page with, when it is not the theme's scrim.
        scrim: Option<[f32; 4]>,
    },
    /// Where in the window the container that comes next is put, directly in a layer.
    Anchor(Anchor),
    /// Anchor identity declared by `as <name>` on the element that comes next.
    AnchorName(usize),
    /// The following overlay child uses a point in surface coordinates.
    AnchorPoint(f32,f32),
    /// Anchor-driven placement of the overlay child that comes next.
    AnchorTo {
        /// Target anchor identity.
        to: usize,
        /// Side of the anchor.
        edge: AnchorEdge,
        /// Cross-axis alignment.
        align: AnchorAlign,
        /// Gap in logical pixels.
        gap: f32,
        /// Whether to flip when overflowing.
        flip: bool,
        /// Optional anchor id whose width to match.
        match_width: Option<usize>,
        /// Optional light-dismiss action id.
        dismiss: Option<usize>,
    },
    /// The element that comes next has values of its own for the first frame it is
    /// drawn in, and is asked whether this is it.
    Enter {
        /// The element, from one visit to the next.
        id: usize,
        /// Where to put whether it is.
        first: &'a mut bool,
    },
    /// What comes until the matching `Left` has gone and is on its way out: it is drawn
    /// and nothing else.
    Leaving {
        /// What it is, for `View::leave`.
        id: usize,
    },
    /// The end of what is on its way out.
    Left,
    /// The rows of the list that is open come next, and only the ones in view are
    /// asked for.
    Rows {
        /// How tall each is, or none when all of them come.
        tall: Option<f32>,
        /// How tall the view is, or none for as much as the window has.
        room: Option<f32>,
        /// Which there are, and where to put which come.
        shown: &'a mut std::ops::Range<usize>,
    },
    /// Place the remaining offscreen rows before the next sibling.
    EndRows,
    /// A value of the element that comes next goes to another.
    Move {
        /// The motion, from one visit to the next.
        id: usize,
        /// Whether it changes where things are, and not only how one is drawn.
        laid: bool,
        /// How it goes.
        curve: Curve,
        /// What more there is to it, when it does not only go once.
        plays: Option<&'a Plays<'a>>,
        /// Where it goes, and where to put where it is.
        value: Moving<'a>,
    },
    /// A value of the element that comes next goes through several.
    Steps {
        /// The motion, from one visit to the next.
        id: usize,
        /// Whether it changes where things are, and not only how one is drawn.
        laid: bool,
        /// For how many milliseconds all of them go once.
        over_ms: u32,
        /// How many times they go, and when.
        plays: &'a Plays<'a>,
        /// Each of them: which part of the whole it is at, how the way to it
        /// goes and what the value is there.
        steps: &'a [(f32, Curve, Start<'a>)],
        /// Where to put where it is.
        value: Moving<'a>,
    },
    /// Start of a container; its children follow until the matching close.
    Open {
        /// Layout and paint data.
        props: &'a Props<'a>,
    },
    /// End of the innermost open container.
    Close,
    /// A square monochrome SVG icon.
    Vector {
        /// Stable index of this asset.
        slot: u32,
        /// Project-relative handle.
        path: &'static str,
        /// Embedded RGBA distance field.
        field: &'static [u8],
        /// Size, tint and layout.
        props: &'a Props<'a>,
    },
    /// A raster image or icon handle.
    Image {
        /// Source path or URI formatted during the visit.
        src: std::fmt::Arguments<'a>,
        /// Fit, radius, opacity, tint and layout.
        props: &'a Props<'a>,
    },
    /// A flexible gap.
    Spacer {
        /// Grow and basis.
        props: &'a Props<'a>,
    },
    /// A noninteractive label.
    Text {
        /// Formatted during the visit.
        label: std::fmt::Arguments<'a>,
        /// Loop site and key for repeated rows.
        row: Option<(usize, Key<'a>)>,
        /// Layout and paint data.
        props: &'a Props<'a>,
    },
    /// A tappable label.
    Button {
        /// Formatted during the visit.
        label: std::fmt::Arguments<'a>,
        /// Identifier passed to the tap handler.
        action: usize,
        /// Whether it takes a press.
        enabled: bool,
        /// Layout and paint data.
        props: &'a Props<'a>,
    },
    /// A single-line editable text field.
    TextField {
        /// Current text value.
        value: &'a str,
        /// Placeholder shown while empty.
        placeholder: std::fmt::Arguments<'a>,
        /// Line count specification: `[1, 1]` single, `[n, n]` fixed, `[min, max]` range (`0` unbounded).
        lines: [u16; 2],
        /// Whether the field is bound and accepts input.
        interactive: bool,
        /// Whether the field accepts input.
        enabled: bool,
        /// Identifier passed to the input handler.
        control: usize,
        /// Layout and paint data.
        props: &'a Props<'a>,
    },
    /// A binary switch control.
    Toggle {
        /// Current switch state.
        checked: bool,
        /// Whether the switch accepts input.
        enabled: bool,
        /// Identifier passed to the input handler.
        control: usize,
        /// Layout and paint data.
        props: &'a Props<'a>,
    },
    /// A checkbox control.
    Checkbox {
        /// Whether the box is checked.
        checked: bool,
        /// Whether the box has a binding or a controlled value.
        interactive: bool,
        /// Whether the box shows a mixed state.
        indeterminate: bool,
        /// Whether the box accepts input.
        enabled: bool,
        /// Identifier passed to the input handler.
        control: usize,
        /// Layout and paint data.
        props: &'a Props<'a>,
    },
    /// A radio button.
    Radio {
        /// Whether it is the one picked.
        picked: bool,
        /// The same for all of its group, and for no others of the visit.
        group: usize,
        /// Whether it accepts input.
        enabled: bool,
        /// Identifier passed to the input handler, as of a toggle.
        control: usize,
        /// Layout and paint data.
        props: &'a Props<'a>,
    },
    /// A numeric range slider.
    Slider {
        /// Current numeric value.
        value: f64,
        /// Lower bound.
        min: f64,
        /// Upper bound.
        max: f64,
        /// Optional step increment.
        step: Option<f64>,
        /// Whether the slider accepts input.
        enabled: bool,
        /// Identifier passed to the input handler.
        control: usize,
        /// Layout and paint data.
        props: &'a Props<'a>,
    },
}
/// Typed input delivered to a mounted control.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input<'a> {
    /// Replace a text field's value (fires `input` and `change` if changed).
    Text {
        /// Control identifier from the visit.
        control: usize,
        /// Replacement text.
        value: &'a str,
    },
    /// Submit a text field (fires `submit` with its current value).
    Submit {
        /// Control identifier from the visit.
        control: usize,
    },
    /// Flip a toggle or checkbox.
    Toggle {
        /// Control identifier from the visit.
        control: usize,
    },
    /// Set a slider's value (clamped to its range and rounded to its step).
    Slide {
        /// Control identifier from the visit.
        control: usize,
        /// Requested value.
        value: f64,
    },
}
/// Result of an action.
pub struct Update {
    /// Whether state changed.
    pub changed: bool,
    /// Source byte range of an overflowing assignment.
    pub overflow: Option<std::ops::Range<u32>>,
",
    );
    if controllers {
        out.push_str("    /// First failed call without an error arm.\n    pub unhandled: Option<std::ops::Range<u32>>,\n");
    }
    out.push_str(
        "}
/// Text that borrows literals and owns computed strings.
#[allow(dead_code)]
pub type Str = std::borrow::Cow<'static, str>;
",
    );
    out.push_str(super::window::WINDOW);
    if model.windows {
        out.push_str(super::window::SPEC);
    }
    out.push_str(super::area::AREA);
    out.push_str(super::effects::EFFECTS);
    out.push_str(super::light::GLOW);
    out.push_str(super::scroll::ALONG);
    out.push_str(super::scroll::SNAP);
    out.push_str(super::scroll::SNAP_ALIGN);
    out.push_str(super::nav::TURN);
    out.push_str(super::overlay::ANCHOR);
    out.push_str(
        "/// What a host paints with where the program names no colour, in linear RGBA.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    /// Behind all the view draws.
    pub ground: [f32; 4],
    /// Text.
    pub ink: [f32; 4],
    /// What is on, held or chosen.
    pub accent: [f32; 4],
    /// What is drawn on the accent, when the theme says so.
    pub on_accent: Option<[f32; 4]>,
    /// Over the page, under a layer that has to be answered.
    pub scrim: [f32; 4],
    /// Whether they are on a dark ground.
    pub dark: bool,
    /// What the light of a hand is made of.
    pub light: [[f32; 4]; 5],
    /// What an aurora is made of.
    pub aurora: [[f32; 4]; 5],
}
",
    );
    if model.has_dynamic() {
        if lower.has_effects {
            out.push_str(ROWS_FX);
        } else if lower.has_nav {
            out.push_str(ROWS_TOK);
        } else {
            out.push_str(ROWS);
        }
        if lower
            .scopes
            .iter()
            .any(|s| s.leaves && matches!(s.kind, super::ScopeKind::Row { .. }))
        {
            out.push_str(include_str!("leaving_rows.in"));
        }
    }
    if lower.has_nav {
        out.push_str(NAV_HELPER);
        let _ = writeln!(
            out,
            "#[allow(dead_code)]\nconst NAV_RETIRES: bool = {};\n#[allow(dead_code)]\nconst NAV_COUNT: usize = {};",
            lower.has_effects,
            lower.navs.len()
        );
    }
    if lower.has_effects {
        out.push_str(EFFECTS_HELPER);
    }
    if changes.is_some() {
        out.push_str(super::change::MOUNTED);
    }
    if shortcuts.is_some() {
        out.push_str(super::shortcut::HELPERS);
    }
    if lower.leaving_styles.is_some() {
        out.push_str(super::leaving::TEXTS);
    }
    if model.uses_clock {
        out.push_str(CLOCK_HELPER);
    }
    if lower.motions > 0 {
        let _ = writeln!(
            out,
            "#[allow(dead_code)]\nconst MOTION_COUNT: usize = {};",
            lower.motions
        );
    }
    if !model.actions.is_empty() {
        let _ = writeln!(
            out,
            "#[allow(dead_code)]\nconst ACTION_COUNT: usize = {};",
            model.actions.len()
        );
    }
    if model.anchor_count > 0 {
        let _ = writeln!(
            out,
            "#[allow(dead_code)]\nconst ANCHOR_COUNT: usize = {};",
            model.anchor_count
        );
    }
    if model
        .controls
        .iter()
        .any(|c| c.dynamic || !matches!(c.kind, ControlKind::Display))
    {
        let _ = writeln!(
            out,
            "const CONTROL_COUNT: usize = {};",
            model.controls.len()
        );
    }
    if model
        .controls
        .iter()
        .any(|c| c.code.contains("byld_slider_value("))
    {
        out.push_str(SLIDER_HELPER);
    }
    out.push_str("/// Declared name, resolved family and font data for each used face.\n#[allow(dead_code)]\npub static FONTS: &[(&str,&str,&[u8])] = &[\n");
    for name in &model.fonts {
        if let Some(font) = theme.font(name) {
            let _ = write!(out, "({name:?},{:?},", font.resolved);
            super::app::literal(&font.bytes, &mut out);
            out.push_str("),\n");
        }
    }
    out.push_str("];\n");
    out.push_str(COLOR_HELPER);
    if model.menus {
        out.push_str(super::menus::PORTABLE);
        if app.is_some() {
            out.push_str(super::menus::DESCRIPTORS);
        }
        out.push_str(if app.is_some() {
            r#"const NATIVE_MENUS:bool=cfg!(any(target_os="macos",target_os="windows"));"#
        } else {
            "const NATIVE_MENUS:bool=false;"
        });
    }
    if model.theme.is_some() {
        super::theme::emit(&lower.expressions, &mut out);
    }
    lower
        .expressions
        .emit_colors(model.theme.is_some(), &mut out);
    lower.expressions.emit_text_helpers(&mut out);
    if model.repeats {
        out.push_str(REPEATS_HELPER);
    }
    if lower.expressions.uses_float_eq() {
        out.push_str("fn byld_float_eq(a: f64, b: f64) -> bool { (a - b).abs() < f64::EPSILON }\n");
    }
    super::types::emit(&lower.expressions, &mut out);
    lower.emit_kept(&mut out);
    lower.expressions.emit_lambda_helpers(&mut out);
    out.extend(lower.expressions.statics().iter().map(String::as_str));
    if lower.expressions.uses_float_to_int() {
        out.push_str(
            r"#[allow(clippy::cast_possible_truncation)]
fn byld_float_to_int(f: f64) -> Option<i64> {
    const LIMIT: f64 = 9_223_372_036_854_775_808.0;
    if (-LIMIT..LIMIT).contains(&f) { Some(f as i64) } else { None }
}
",
        );
    }
    if lower.expressions.uses_text_to_int() {
        out.push_str(
            "fn byld_text_to_int(s: &str) -> Option<i64> { s.trim().parse::<i64>().ok() }\n",
        );
    }
    if lower.expressions.uses_text_to_float() {
        out.push_str(
            r"fn byld_text_to_float(s: &str) -> Option<f64> {
    let s = s.trim();
    if !s.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-')) {
        return None;
    }
    s.parse::<f64>().ok().filter(|f| f.is_finite())
}
",
        );
    }
    if lower.expressions.uses_format() {
        out.push_str(FORMAT_HELPER);
    }
    out.push_str(&lower.expressions.functions());
    if controllers {
        lower.calls.emit(&mut out);
    }
    out.push_str(&model.structs);
    out.push_str(&model.sync_fns);
    if lower.has_effects {
        out.push_str(&model.collect_effects_fns);
        out.push_str(&model.clear_retired_fns);
    }
    let _ = writeln!(
        out,
        "type ByldState = [i64; {}];\n/// State for one mounted application.\n#[allow(dead_code)]\npub struct View {{ state: ByldState,",
        model.integers.len()
    );
    if model.windows {
        out.push_str("selected: Option<usize>,");
    }
    if controllers {
        out.push_str("bridge: Bridge,");
    }
    if !model.fields.is_empty() {
        out.push_str("vars: ByldVars0,\n");
    }
    if model.has_dynamic() {
        out.push_str("next_token: usize,\n");
    }
    if lower.has_nav {
        out.push_str("navs: ByldNavs,\n");
    }
    if timed {
        out.push_str("now_ms: u64,\n");
    }
    if model.uses_clock {
        out.push_str("clock: ByldClock,\n");
    }
    if lower.has_effects {
        out.push_str("next_effect: u64,\nnext_timer: u64,\ntimers: Vec<ByldTimer>,\ninit_overflow: Option<std::ops::Range<u32>>,\n");
        if changes.is_some() {
            out.push_str("changes: Vec<ByldChange>,\n");
        }
        if memory_pressure.is_some() {
            out.push_str("memory_pressure: Vec<(usize, usize)>,\n");
        }
        if notification_clicks.is_some() {
            out.push_str("notification_clicks: Vec<(usize, usize)>,\n");
        }
        if opens.is_some() {
            out.push_str("opens: Vec<(usize, usize)>,\n");
        }
        if shortcuts.is_some() {
            out.push_str(
                "shortcuts: Vec<ByldShortcut>,\nheld_keys: std::collections::HashSet<String>,\n",
            );
        }
    }
    if !model.root_effects_init.is_empty() {
        let _ = writeln!(
            out,
            "effects: [EffectSlot; {}],",
            lower.scopes[0].effects.len()
        );
    }
    for slot in &lower.scopes[0].header_fractions {
        let _ = writeln!(out, "fraction_{slot}: std::cell::Cell<f64>,");
    }
    if model.has_controlled_sliders {
        out.push_str("pressed_slider: Option<usize>,");
        for id in &lower.scopes[0].controlled_sliders {
            let _ = writeln!(out, "slider_{id}: std::cell::Cell<Option<(f64, f64)>>,");
        }
    }
    for (field, ty) in &model.root_children {
        let _ = writeln!(out, "{field}: {ty},");
    }
    out.push_str("}\n#[allow(unused_parens,unused_variables,clippy::derivable_impls,clippy::double_parens,clippy::unreadable_literal,clippy::cast_precision_loss,clippy::cast_possible_truncation,clippy::needless_borrow,clippy::redundant_closure_call,clippy::used_underscore_binding,clippy::no_effect_underscore_binding)]\nimpl Default for View { fn default() -> Self {");
    if model.uses_clock {
        out.push_str("Self::build_with_clock(ByldClock::DEFAULT)");
    } else {
        out.push_str(&model.root_init);
        if model.has_dynamic() || lower.has_effects {
            out.push_str("let mut view = ");
        }
        out.push_str(if controllers {
            "Self { bridge: Bridge::default(), state: ["
        } else {
            "Self { state: ["
        });
        for (i, local) in model.integers.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(local);
        }
        out.push_str("],");
        if model.windows {
            out.push_str("selected: None,");
        }
        for slot in &lower.scopes[0].header_fractions {
            let _ = writeln!(out, "fraction_{slot}: std::cell::Cell::new(0.0),");
        }
        if model.has_controlled_sliders {
            out.push_str("pressed_slider: None,");
            for id in &lower.scopes[0].controlled_sliders {
                let _ = writeln!(out, "slider_{id}: std::cell::Cell::new(None),");
            }
        }
        if !model.fields.is_empty() {
            out.push_str("vars: ByldVars0 {");
            for (name, _, local) in &model.fields {
                let _ = write!(out, " {name}: {local},");
            }
            out.push_str(" },");
        }
        if model.has_dynamic() {
            out.push_str("next_token: 1,");
        }
        if lower.has_nav {
            out.push_str("navs: ByldNavs::default(),");
        }
        if timed {
            out.push_str("now_ms: 0,");
        }
        if lower.has_effects {
            let _ = write!(
                out,
                "next_effect: {}u64, next_timer: 1, timers: Vec::new(), init_overflow: None,",
                lower.scopes[0].effects.len()
            );
            if changes.is_some() {
                out.push_str("changes: Vec::new(),");
            }
            if memory_pressure.is_some() {
                out.push_str("memory_pressure: Vec::new(),");
            }
            if notification_clicks.is_some() {
                out.push_str("notification_clicks: Vec::new(),");
            }
            if opens.is_some() {
                out.push_str("opens: Vec::new(),");
            }
            if shortcuts.is_some() {
                out.push_str("shortcuts: Vec::new(), held_keys: std::collections::HashSet::new(),");
            }
        }
        if !model.root_effects_init.is_empty() {
            let _ = write!(out, "effects: {},", model.root_effects_init);
        }
        for (field, init) in &model.root_child_inits {
            let _ = writeln!(out, "{field}: {init},");
        }
        out.push('}');
        if lower.has_effects {
            out.push_str("; let mut _init_update = Update { changed: false, overflow: None");
            out.push_str(unhandled);
            out.push_str(" }; view.settle(&mut _init_update); view.init_overflow = _init_update.overflow; view");
        } else if model.has_dynamic() {
            out.push_str("; view.sync_rows(); view");
        }
    }
    out.push_str("\n}}\n");
    if model.visit.contains("byld_branch(") {
        out.push_str(
            "#[inline(never)]\n#[allow(dead_code)]\nfn byld_branch(run: impl FnOnce()) { run(); }\n",
        );
    }
    out.push_str("#[allow(dead_code, unused_parens)]\nimpl View {\n");
    lower.emit_scope_finders(&mut out);
    if controllers {
        lower.calls.methods(
            &mut out,
            model.uses_clock,
            lower.has_effects,
            model.has_dynamic(),
        );
    }
    if model.uses_clock {
        out.push_str(
            "#[allow(unused_parens,unused_variables,clippy::double_parens,clippy::unreadable_literal,clippy::cast_precision_loss,clippy::cast_possible_truncation,clippy::needless_borrow,clippy::redundant_closure_call,clippy::used_underscore_binding,clippy::no_effect_underscore_binding)]\nfn build_with_clock(clock: ByldClock) -> Self {",
        );
        out.push_str(&model.root_init);
        if model.has_dynamic() || lower.has_effects {
            out.push_str("let mut view = ");
        }
        out.push_str(if controllers {
            "Self { bridge: Bridge::default(), state: ["
        } else {
            "Self { state: ["
        });
        for (i, local) in model.integers.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(local);
        }
        out.push_str("],");
        if model.windows {
            out.push_str("selected: None,");
        }
        for slot in &lower.scopes[0].header_fractions {
            let _ = writeln!(out, "fraction_{slot}: std::cell::Cell::new(0.0),");
        }
        if model.has_controlled_sliders {
            out.push_str("pressed_slider: None,");
            for id in &lower.scopes[0].controlled_sliders {
                let _ = writeln!(out, "slider_{id}: std::cell::Cell::new(None),");
            }
        }
        if !model.fields.is_empty() {
            out.push_str("vars: ByldVars0 {");
            for (name, _, local) in &model.fields {
                let _ = write!(out, " {name}: {local},");
            }
            out.push_str(" },");
        }
        if model.has_dynamic() {
            out.push_str("next_token: 1,");
        }
        if lower.has_nav {
            out.push_str("navs: ByldNavs::default(),");
        }
        out.push_str("now_ms: 0, clock,");
        if lower.has_effects {
            let _ = write!(
                out,
                "next_effect: {}u64, next_timer: 1, timers: Vec::new(), init_overflow: None,",
                lower.scopes[0].effects.len()
            );
            if changes.is_some() {
                out.push_str("changes: Vec::new(),");
            }
            if memory_pressure.is_some() {
                out.push_str("memory_pressure: Vec::new(),");
            }
            if notification_clicks.is_some() {
                out.push_str("notification_clicks: Vec::new(),");
            }
            if opens.is_some() {
                out.push_str("opens: Vec::new(),");
            }
            if shortcuts.is_some() {
                out.push_str("shortcuts: Vec::new(), held_keys: std::collections::HashSet::new(),");
            }
        }
        if !model.root_effects_init.is_empty() {
            let _ = write!(out, "effects: {},", model.root_effects_init);
        }
        for (field, init) in &model.root_child_inits {
            let _ = writeln!(out, "{field}: {init},");
        }
        out.push('}');
        if lower.has_effects {
            out.push_str("; let mut _init_update = Update { changed: false, overflow: None");
            out.push_str(unhandled);
            out.push_str(" }; view.settle(&mut _init_update); view.init_overflow = _init_update.overflow; view");
        } else if model.has_dynamic() {
            out.push_str("; view.sync_rows(); view");
        }
        out.push_str("}\n");
        out.push_str(
            r"    /// Mount the view using a caller-supplied local wall clock.
    #[must_use]
    pub fn with_clock(clock: fn() -> String) -> Self { Self::build_with_clock(ByldClock::Fn(clock)) }
    /// Mount the view with its wall clock fixed at an ISO date or date-time.
    ///
    /// # Errors
    /// Returns a message when `iso` is not an ISO date or date-time.
    pub fn with_wall_clock(iso: &str) -> Result<Self, String> {
        let base_secs = byld_parse_iso_secs(iso)?;
        Ok(Self::build_with_clock(ByldClock::Fixed { base_secs, anchor_ms: 0 }))
    }
    /// Replace the wall clock callback consulted by `now()`.
    pub fn set_clock(&mut self, clock: fn() -> String) { self.clock = ByldClock::Fn(clock); }
    /// Fix the wall clock at `iso` anchored at the current monotonic time.
    ///
    /// # Errors
    /// Returns a message when `iso` is not an ISO date or date-time.
    pub fn set_wall_clock(&mut self, iso: &str) -> Result<(), String> {
        let base_secs = byld_parse_iso_secs(iso)?;
        self.clock = ByldClock::Fixed { base_secs, anchor_ms: self.now_ms };
        Ok(())
    }
",
        );
    } else {
        out.push_str(
            r"    /// Mount the view using a caller-supplied local wall clock (unused by this view).
    #[must_use]
    pub fn with_clock(_clock: fn() -> String) -> Self { Self::default() }
    /// Mount the view with a fixed wall clock (unused by this view).
    ///
    /// # Errors
    /// Never fails when this view does not read the clock.
    pub fn with_wall_clock(_iso: &str) -> Result<Self, String> { Ok(Self::default()) }
    /// Replace the wall clock callback (unused by this view).
    pub fn set_clock(&mut self, _clock: fn() -> String) {}
    /// Fix the wall clock (unused by this view).
    ///
    /// # Errors
    /// Never fails when this view does not read the clock.
    pub fn set_wall_clock(&mut self, _iso: &str) -> Result<(), String> { Ok(()) }
",
        );
    }
    out.push_str(
        "    /// Take any integer overflow reported during initial mount effects.\n    pub fn take_init_overflow(&mut self) -> Option<std::ops::Range<u32>> {\n",
    );
    if lower.has_effects {
        out.push_str("self.init_overflow.take() }\n");
    } else {
        out.push_str("let _ = self; None }\n");
    }
    out.push_str(
        r"    /// Fixed integer slots in mount order. Repeated component state is private.
    #[must_use]
    pub fn state(&self) -> &[i64] { &self.state }
    /// Visit the view tree in source order.
    // Preserve the exact round-trip representation of computed color channels.
    #[allow(unused_mut,unused_variables,unused_assignments,clippy::double_parens,clippy::unreadable_literal,clippy::cast_precision_loss,clippy::cast_possible_truncation,clippy::needless_borrow,clippy::redundant_closure_call,clippy::used_underscore_binding,clippy::no_effect_underscore_binding)]
    pub fn visit(&self, mut send: impl FnMut(Node<'_>)) {
",
    );
    if model.windows {
        out.push_str(r"
        self.visit_surface(self.selected, &mut send, |_| {});
    }
    /// Enumerate currently mounted window roots without visiting their contents.
    pub fn windows(&self, found: impl FnMut(NativeWindow)) {
        self.visit_surface(None, |_| {}, found);
    }
    /// Select the root for subsequent visits and input.
    pub fn select_window(&mut self, key: usize) { self.selected = Some(key); }

    #[allow(unused_mut,unused_variables,unused_assignments,unused_parens,clippy::double_parens,clippy::cast_precision_loss,clippy::cast_possible_truncation)]
    fn visit_surface(&self, _active: Option<usize>, mut send: impl FnMut(Node<'_>), mut _found: impl FnMut(NativeWindow)) {
");
    }
    if model.menus {
        let active = if model.windows {
            "_active, &mut _found, "
        } else {
            ""
        };
        let current = if model.windows {
            "self.selected, &mut |_| {}, "
        } else {
            ""
        };
        let params = if model.windows {
            "_active:Option<usize>,_found:&mut dyn FnMut(NativeWindow),"
        } else {
            ""
        };
        let _ = writeln!(
            out,
            "self.visit_bar({active}&mut send,false,None,&mut |_|{{}});
        }}
        pub fn menu_entries(&self)->Vec<MenuEntry>{{
            self.collect_menu(None)
        }}
        pub fn collect_menu(&self,context:Option<usize>)->Vec<MenuEntry>{{
            let mut entries=Vec::new();
            self.visit_bar({current}&mut |_|{{}},true,context,&mut |bar|entries=bar);
            entries
        }}
        #[allow(unused_variables,unused_mut,unused_assignments,unused_parens)]
        fn visit_bar(&self,{params}mut send:&mut dyn FnMut(Node<'_>),_collect:bool,_context:Option<usize>,_bar:&mut dyn FnMut(Vec<MenuEntry>)){{"
        );
    }
    if !model.integers.is_empty() {
        out.push_str("let _rstate = &self.state;\n");
    }
    if !model.fields.is_empty() {
        out.push_str("let _rvars = &self.vars;\n");
    }
    if let Some(id) = faded {
        let _ = writeln!(out, "_rvars.f{id}.draw(self.now_ms);");
    } else if let Some(id) = model.theme
        && lower.expressions.has_palette()
    {
        let _ = writeln!(out, "_rvars.f{id}.draw(0);");
    }
    out.push_str(&model.visit);
    out.push_str("}\n");
    super::theme::methods(lower, &mut out);
    lower.window_method(unhandled, &mut out);
    lower.screen_method(unhandled, &mut out);
    if model.has_dynamic() {
        let _ = writeln!(out, "fn sync_rows(&mut self) {{ {} }}", model.sync_root);
    }
    if lower.has_effects {
        out.push_str(
            "#[allow(unused_mut, unused_variables, unused_assignments, clippy::double_parens, clippy::unreadable_literal, clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::needless_borrow, clippy::redundant_closure_call, clippy::used_underscore_binding, clippy::no_effect_underscore_binding)]\nfn settle(&mut self, update: &mut Update) {\nlet mut _passes = 0usize;\nloop {\n",
        );
        if model.has_dynamic() {
            out.push_str("self.sync_rows();\n");
        }
        out.push_str(
            "let mut _unmounted_buf = Vec::new();\nlet mut _mounted_buf = Vec::new();\n{\nlet _unmounted = &mut _unmounted_buf;\nlet _mounted = &mut _mounted_buf;\n",
        );
        out.push_str(&model.collect_effects_root);
        out.push_str(
            "}\n_unmounted_buf.sort_unstable_by_key(|entry| entry.0);\n_mounted_buf.sort_unstable_by_key(|entry| entry.0);\nlet mut _pass_changed = !_unmounted_buf.is_empty() || !_mounted_buf.is_empty();\nfor (_, _eid, _tok, _tid) in _unmounted_buf {\nif _tid != 0 { self.timers.retain(|t| t.id != _tid); }\n",
        );
        if let Some(changes) = &changes {
            let _ = writeln!(
                out,
                "if matches!(_eid, {changes}) {{ self.changes.retain(|c| (c.effect, c.token) != (_eid, _tok)); }}"
            );
        }
        if let Some(mp) = &memory_pressure {
            let _ = writeln!(
                out,
                "if matches!(_eid, {mp}) {{ self.memory_pressure.retain(|&(e, t)| (e, t) != (_eid, _tok)); }}"
            );
        }
        if let Some(nc) = &notification_clicks {
            let _ = writeln!(
                out,
                "if matches!(_eid, {nc}) {{ self.notification_clicks.retain(|&(e, t)| (e, t) != (_eid, _tok)); }}"
            );
        }
        if let Some(nc) = &opens {
            let _ = writeln!(
                out,
                "if matches!(_eid, {nc}) {{ self.opens.retain(|&(e, t)| (e, t) != (_eid, _tok)); }}"
            );
        }
        if let Some(shortcuts) = &shortcuts {
            let _ = writeln!(
                out,
                "if matches!(_eid, {shortcuts}) {{ self.shortcuts.retain(|s| (s.effect, s.token) != (_eid, _tok)); }}"
            );
        }
        out.push_str("self.run_unmount(_eid, _tok, update);\n}\nfor (_, _eid, _tok) in _mounted_buf {\nself.arm_effect(_eid, _tok);\n");
        if let Some(changes) = &changes {
            let _ = writeln!(
                out,
                "if matches!(_eid, {changes}) {{ self.changes.push(ByldChange {{ effect: _eid, token: _tok, fresh: true }}); }}"
            );
        }
        if let Some(mp) = &memory_pressure {
            let _ = writeln!(
                out,
                "if matches!(_eid, {mp}) {{ self.memory_pressure.push((_eid, _tok)); }}"
            );
        }
        if let Some(nc) = &notification_clicks {
            let _ = writeln!(
                out,
                "if matches!(_eid, {nc}) {{ self.notification_clicks.push((_eid, _tok)); }}"
            );
        }
        if let Some(nc) = &opens {
            let _ = writeln!(
                out,
                "if matches!(_eid, {nc}) {{ self.opens.push((_eid, _tok)); }}"
            );
        }
        if let Some(shortcuts) = &shortcuts {
            let _ = writeln!(
                out,
                "if matches!(_eid, {shortcuts}) {{ self.shortcuts.push(ByldShortcut {{ effect: _eid, token: _tok }}); }}"
            );
        }
        out.push_str("self.run_mount(_eid, _tok, update);\n}\n");
        if changes.is_some() {
            out.push_str("for _i in 0..self.changes.len() {\nlet ByldChange { effect, token, fresh } = self.changes[_i];\nself.changes[_i].fresh = false;\n_pass_changed |= self.run_change(effect, token, fresh, update);\n}\n");
        }
        out.push_str(&model.clear_retired_root);
        out.push_str("if !_pass_changed || _passes >= 64 { break; }\n_passes += 1;\n}\n}\n");
        for (fn_name, matches_kind) in [
            ("run_mount", 0u8),
            ("run_unmount", 1u8),
            ("run_timer", 2u8),
            ("run_change", 3u8),
        ] {
            let watches = matches_kind == 3;
            if watches && changes.is_none() {
                continue;
            }
            let (more, answer) = if watches {
                ("_fresh: bool, ", " -> bool")
            } else {
                ("", "")
            };
            let arms: Vec<(usize, &str)> = model
                .effects
                .iter()
                .enumerate()
                .filter_map(|(eid, fx)| {
                    let want = match fx.kind {
                        super::EffectKind::Mount => matches_kind == 0,
                        super::EffectKind::Unmount => matches_kind == 1,
                        super::EffectKind::Timer { .. } => matches_kind == 2,
                        super::EffectKind::Change => watches,
                        super::EffectKind::MemoryPressure
                        | super::EffectKind::NotificationClick
                        | super::EffectKind::Open
                        | super::EffectKind::Shortcut => false,
                    };
                    want.then_some((eid, fx.action_code.as_str()))
                })
                .collect();
            let batch_allow = "#[allow(dead_code, unused_mut, unused_variables, unused_assignments, clippy::double_parens, clippy::unreadable_literal, clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::needless_borrow, clippy::redundant_closure_call, clippy::used_underscore_binding, clippy::no_effect_underscore_binding)]";
            if watches && arms.len() > 16 {
                for (chunk_idx, chunk) in arms.chunks(16).enumerate() {
                    let _ = writeln!(
                        out,
                        "#[inline(never)]\n{batch_allow}\nfn {fn_name}_{chunk_idx}(&mut self, effect: usize, _token: usize, _fresh: bool, update: &mut Update) -> bool {{"
                    );
                    out.push_str("let mut _fired = false;\n");
                    if model.uses_clock {
                        out.push_str("let _clock = self.clock;\nlet _now_ms = self.now_ms;\n");
                    }
                    if lower.has_nav {
                        out.push_str("let _rns = &mut self.navs;\n");
                    }
                    out.push_str("match effect {\n");
                    for &(eid, action_code) in chunk {
                        let _ = writeln!(
                            out,
                            "{eid} => {{ let _ = (|| -> Option<()> {{ {action_code} Some(()) }})(); }}"
                        );
                    }
                    out.push_str("_ => {}\n}\n_fired\n}\n");
                }
                let _ = writeln!(
                    out,
                    "{batch_allow}\nfn {fn_name}(&mut self, effect: usize, _token: usize, _fresh: bool, update: &mut Update) -> bool {{\nmatch effect {{"
                );
                for (chunk_idx, chunk) in arms.chunks(16).enumerate() {
                    let pat = chunk
                        .iter()
                        .map(|(eid, _)| eid.to_string())
                        .collect::<Vec<_>>()
                        .join(" | ");
                    let _ = writeln!(
                        out,
                        "{pat} => self.{fn_name}_{chunk_idx}(effect, _token, _fresh, update),"
                    );
                }
                out.push_str("_ => false,\n}\n}\n");
            } else {
                let _ = writeln!(
                    out,
                    "{batch_allow}\nfn {fn_name}(&mut self, effect: usize, _token: usize, {more}update: &mut Update){answer} {{"
                );
                if watches {
                    out.push_str("let mut _fired = false;\n");
                }
                if model.uses_clock {
                    out.push_str("let _clock = self.clock;\nlet _now_ms = self.now_ms;\n");
                }
                if lower.has_nav {
                    out.push_str("let _rns = &mut self.navs;\n");
                }
                out.push_str("match effect {\n");
                for &(eid, action_code) in &arms {
                    let _ = writeln!(
                        out,
                        "{eid} => {{ let _ = (|| -> Option<()> {{ {action_code} Some(()) }})(); }}"
                    );
                }
                out.push_str("_ => {}\n}\n");
                out.push_str(if watches { "_fired\n}\n" } else { "}\n" });
            }
        }
        if let (Some(_), Some((mp_id, moderate_idx, critical_idx))) = (&memory_pressure, mp_enum) {
            let _ = writeln!(
                out,
                "#[allow(dead_code, unused_mut, unused_variables, unused_assignments, clippy::double_parens, clippy::unreadable_literal, clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::needless_borrow, clippy::redundant_closure_call, clippy::used_underscore_binding, clippy::no_effect_underscore_binding)]\nfn run_memory_pressure(&mut self, effect: usize, _token: usize, _payload: ByldEnum{mp_id}, update: &mut Update) {{"
            );
            if model.uses_clock {
                out.push_str("let _clock = self.clock;\nlet _now_ms = self.now_ms;\n");
            }
            if lower.has_nav {
                out.push_str("let _rns = &mut self.navs;\n");
            }
            out.push_str("match effect {\n");
            for (eid, fx) in model.effects.iter().enumerate() {
                if matches!(fx.kind, super::EffectKind::MemoryPressure) {
                    let _ = writeln!(
                        out,
                        "{eid} => {{ let _ = (|| -> Option<()> {{ {} Some(()) }})(); }}",
                        fx.action_code
                    );
                }
            }
            out.push_str("_ => {}\n}\n}\n");
            let _ = writeln!(
                out,
                "    /// Deliver a system memory-pressure level (`\"moderate\"` or `\"critical\"`) to mounted `on memory_pressure` handlers.\n    #[allow(unused_mut, unused_variables)]\n    pub fn memory_pressure(&mut self, level: &str) -> Option<Update> {{\n        if self.memory_pressure.is_empty() {{ return None; }}\n        let _payload = match level {{\n            \"moderate\" => ByldEnum{mp_id}::V{moderate_idx},\n            \"critical\" => ByldEnum{mp_id}::V{critical_idx},\n            _ => return None,\n        }};\n        let mut update = Update {{ changed: false, overflow: None{unhandled} }};\n        for _i in 0..self.memory_pressure.len() {{\n            let (_eid, _tok) = self.memory_pressure[_i];\n            self.run_memory_pressure(_eid, _tok, _payload, &mut update);\n        }}\n        if update.changed {{ self.settle(&mut update); }}\n        Some(update)\n    }}"
            );
        }
        for (present, name, payload, args, value, is_open) in [
            (
                notification_clicks.is_some(),
                "notification_click",
                "&str",
                "id: &str",
                "id",
                false,
            ),
            (
                opens.is_some(),
                "open",
                "(Option<&str>, Option<&str>)",
                "url: Option<&str>, path: Option<&str>",
                "(url, path)",
                true,
            ),
        ] {
            if !present {
                continue;
            }
            let _ = writeln!(
                out,
                "#[allow(dead_code, unused_mut, unused_variables, unused_assignments, clippy::double_parens, clippy::unreadable_literal, clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::needless_borrow, clippy::redundant_closure_call, clippy::used_underscore_binding, clippy::no_effect_underscore_binding)]\nfn run_{name}(&mut self, effect: usize, _token: usize, _payload: {payload}, update: &mut Update) {{"
            );
            if model.uses_clock {
                out.push_str("let _clock = self.clock;\nlet _now_ms = self.now_ms;\n");
            }
            if lower.has_nav {
                out.push_str("let _rns = &mut self.navs;\n");
            }
            out.push_str("match effect {\n");
            for (eid, fx) in model.effects.iter().enumerate() {
                if matches!(
                    (&fx.kind, is_open),
                    (super::EffectKind::NotificationClick, false) | (super::EffectKind::Open, true)
                ) {
                    let _ = writeln!(
                        out,
                        "{eid} => {{ let _ = (|| -> Option<()> {{ {} Some(()) }})(); }}",
                        fx.action_code
                    );
                }
            }
            out.push_str("_ => {}\n}\n}\n");
            let _ = writeln!(
                out,
                "    /// Deliver a system event to mounted handlers.\n    #[allow(unused_mut, unused_variables)]\n    pub fn {name}(&mut self, {args}) -> Option<Update> {{\n        if self.{name}s.is_empty() {{ return None; }}\n        let mut update = Update {{ changed: false, overflow: None{unhandled} }};\n        for _i in 0..self.{name}s.len() {{\n            let (_eid, _tok) = self.{name}s[_i];\n            self.run_{name}(_eid, _tok, {value}, &mut update);\n        }}\n        if update.changed {{ self.settle(&mut update); }}\n        Some(update)\n    }}"
            );
        }
        if shortcuts.is_some() {
            let shortcut_arms: Vec<(usize, &str)> = model
                .effects
                .iter()
                .enumerate()
                .filter_map(|(eid, fx)| {
                    matches!(fx.kind, super::EffectKind::Shortcut)
                        .then_some((eid, fx.action_code.as_str()))
                })
                .collect();
            let batch_allow = "#[allow(dead_code, unused_mut, unused_variables, unused_assignments, clippy::double_parens, clippy::unreadable_literal, clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::needless_borrow, clippy::redundant_closure_call, clippy::used_underscore_binding, clippy::no_effect_underscore_binding)]";
            if shortcut_arms.len() > 16 {
                for (chunk_idx, chunk) in shortcut_arms.chunks(16).enumerate() {
                    let _ = writeln!(
                        out,
                        "#[inline(never)]\n{batch_allow}\nfn run_shortcut_{chunk_idx}(&mut self, effect: usize, _token: usize, _mods: u8, _key: &str, _held: bool, update: &mut Update) -> u8 {{\nlet mut _outcome_val = 0u8;\nlet _outcome = &mut _outcome_val;"
                    );
                    if model.uses_clock {
                        out.push_str("let _clock = self.clock;\nlet _now_ms = self.now_ms;\n");
                    }
                    if lower.has_nav {
                        out.push_str("let _rns = &mut self.navs;\n");
                    }
                    out.push_str("match effect {\n");
                    for &(eid, action_code) in chunk {
                        let _ = writeln!(
                            out,
                            "{eid} => {{ let _ = (|| -> Option<()> {{ {action_code} Some(()) }})(); }}"
                        );
                    }
                    out.push_str("_ => {}\n}\n_outcome_val\n}\n");
                }
                let _ = writeln!(
                    out,
                    "{batch_allow}\nfn run_shortcut(&mut self, effect: usize, _token: usize, _mods: u8, _key: &str, _held: bool, update: &mut Update) -> u8 {{\nmatch effect {{"
                );
                for (chunk_idx, chunk) in shortcut_arms.chunks(16).enumerate() {
                    let pat = chunk
                        .iter()
                        .map(|(eid, _)| eid.to_string())
                        .collect::<Vec<_>>()
                        .join(" | ");
                    let _ = writeln!(
                        out,
                        "{pat} => self.run_shortcut_{chunk_idx}(effect, _token, _mods, _key, _held, update),"
                    );
                }
                out.push_str("_ => 0u8,\n}\n}\n");
            } else {
                out.push_str(batch_allow);
                out.push_str(
                    "\nfn run_shortcut(&mut self, effect: usize, _token: usize, _mods: u8, _key: &str, _held: bool, update: &mut Update) -> u8 {\nlet mut _outcome_val = 0u8;\nlet _outcome = &mut _outcome_val;\n",
                );
                if model.uses_clock {
                    out.push_str("let _clock = self.clock;\nlet _now_ms = self.now_ms;\n");
                }
                if lower.has_nav {
                    out.push_str("let _rns = &mut self.navs;\n");
                }
                out.push_str("match effect {\n");
                for &(eid, action_code) in &shortcut_arms {
                    let _ = writeln!(
                        out,
                        "{eid} => {{ let _ = (|| -> Option<()> {{ {action_code} Some(()) }})(); }}"
                    );
                }
                out.push_str("_ => {}\n}\n_outcome_val\n}\n");
            }
            let _ = write!(
                out,
                "/// Fire the innermost mounted, enabled shortcut matching `(mods, key)`.\n\
                 #[allow(dead_code)]\n\
                 pub fn shortcut(&mut self, mods: u8, key: &str) -> Option<Update> {{\n\
                 let _held = self.held_keys.contains(key);\n\
                 for _i in (0..self.shortcuts.len()).rev() {{\n\
                 let ByldShortcut {{ effect, token }} = self.shortcuts[_i];\n\
                 let mut update = Update {{ changed: false, overflow: None{unhandled} }};\n\
                 let _outcome = self.run_shortcut(effect, token, mods, key, _held, &mut update);\n\
                 if _outcome == 0 {{ continue; }}\n\
                 if _outcome == 2 {{\n\
                 self.held_keys.insert(String::from(key));\n\
                 if update.changed {{ self.settle(&mut update); }}\n\
                 }}\n\
                 return Some(update);\n\
                 }}\n\
                 None\n\
                 }}\n\
                 /// Release a key from the shortcut repeat-suppression set.\n\
                 #[allow(dead_code)]\n\
                 pub fn shortcut_key_up(&mut self, key: &str) {{ self.held_keys.remove(key); }}\n\
                 /// Clear held keys from the shortcut repeat-suppression set.\n\
                 #[allow(dead_code)]\n\
                 pub fn clear_shortcut_held(&mut self) {{ self.held_keys.clear(); }}\n"
            );
        }
        let has_timers = model
            .effects
            .iter()
            .any(|fx| matches!(fx.kind, super::EffectKind::Timer { .. }));
        if has_timers {
            out.push_str(
                "#[allow(dead_code, unused_mut, unused_variables, unused_assignments, clippy::double_parens, clippy::unreadable_literal, clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::needless_borrow, clippy::redundant_closure_call, clippy::used_underscore_binding, clippy::no_effect_underscore_binding)]\nfn arm_effect(&mut self, effect: usize, _token: usize) {\nlet (_every, _dur_ms) = match effect {\n",
            );
            for (eid, fx) in model.effects.iter().enumerate() {
                if let super::EffectKind::Timer { every, .. } = fx.kind {
                    let _ = writeln!(
                        out,
                        "{eid} => ({every}, (|| -> u64 {{ {} }})()),",
                        fx.dur_setup
                    );
                }
            }
            out.push_str(
                "_ => return,\n};\nif _dur_ms == 0 { return; }\nlet _tid = self.next_timer;\nself.next_timer += 1;\nmatch effect {\n",
            );
            for (eid, fx) in model.effects.iter().enumerate() {
                if matches!(fx.kind, super::EffectKind::Timer { .. }) {
                    let _ = writeln!(out, "{eid} => {{ {} }}", fx.set_timer_code);
                }
            }
            out.push_str(
                "_ => return,\n}\nself.timers.push(ByldTimer { id: _tid, effect, token: _token, due_ms: self.now_ms.saturating_add(_dur_ms), period_ms: _dur_ms, every: _every });\n}\n",
            );
        } else {
            out.push_str(
                "#[allow(dead_code)]\nfn arm_effect(&mut self, _effect: usize, _token: usize) {}\n",
            );
        }
        out.push_str(
            r"    /// Earliest monotonic timer deadline in milliseconds, or `None` when no timer is armed.
    #[must_use]
    ");
        out.push_str(wake);
        out.push_str(
            r"(&self) -> Option<u64> { self.timers.iter().map(|t| t.due_ms).min() }
    /// Advance the monotonic clock to `now_ms`, firing due timers and settling lifecycle effects.
    #[allow(unused_mut, unused_variables)]
    ",
        );
        out.push_str(advance);
        out.push_str(
            r"(&mut self, now_ms: u64) -> Option<Update> {
        if now_ms < self.now_ms { return None; }
        self.now_ms = now_ms;
        let mut due = Vec::new();
        let mut i = 0;
        while i < self.timers.len() {
            if self.timers[i].due_ms <= now_ms {
                let timer = &mut self.timers[i];
                due.push((timer.effect, timer.token));
                if timer.every {
                    timer.due_ms = now_ms.saturating_add(timer.period_ms);
                    i += 1;
                } else {
                    self.timers.remove(i);
                }
            } else {
                i += 1;
            }
        }
        if due.is_empty() { return None; }
        let mut update = Update { changed: false, overflow: None",
        );
        out.push_str(unhandled);
        out.push_str(
            " };
        for (effect, token) in due {
            self.run_timer(effect, token, &mut update);
        }
        if update.changed { self.settle(&mut update); }
        Some(update)
    }
",
        );
    } else {
        out.push_str(
            r"    /// Earliest monotonic timer deadline in milliseconds, or `None` when no timer is armed.
    #[must_use]
    ");
        out.push_str(wake);
        out.push_str(
            r"(&self) -> Option<u64> { None }
    /// Advance the monotonic clock to `now_ms`, returning `None` when no timer fires.
    ",
        );
        out.push_str(advance);
        out.push_str(
            r"(&mut self, now_ms: u64) -> Option<Update> {
",
        );
        if timed {
            out.push_str("if now_ms >= self.now_ms { self.now_ms = now_ms; }\n");
        } else {
            out.push_str("let _ = now_ms;\n");
        }
        out.push_str("None\n}\n");
    }
    out.push_str(
        r"
    /// Apply a button action, returning None for an unknown ID.
    pub fn tap(&mut self, action: usize) -> Option<Update> {
        self.act(action, &Details::default())
    }
    /// Apply an action with what its event hands over.
    #[allow(unused_mut, unused_variables, unused_assignments, clippy::double_parens, clippy::unreadable_literal, clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::needless_borrow, clippy::redundant_closure_call, clippy::used_underscore_binding, clippy::no_effect_underscore_binding)]
    pub fn act(&mut self, action: usize, _with: &Details<'_>) -> Option<Update> {
",
    );
    // One with no code is a number and no more.
    if model.actions.iter().all(|(_, code)| code.is_empty()) {
        out.push_str("let _ = action; None\n");
    } else {
        // Bound each Rust body independently of the number of event sites.
        let group_size = super::HANDLERS_PER_FUNCTION;
        let split = model.actions.len() > group_size;
        if split {
            let _ = writeln!(out, "match (action % ACTION_COUNT) / {group_size} {{");
            for group in 0..model.actions.len().div_ceil(group_size) {
                let _ = writeln!(out, "{group} => self.act_{group}(action, _with),");
            }
            out.push_str("_ => None, }\n");
        }
        for (group, actions) in model.actions.chunks(group_size).enumerate() {
            if split {
                let _ = writeln!(out, "}}
    #[allow(unused_mut, unused_variables, unused_assignments, clippy::double_parens, clippy::unreadable_literal, clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::needless_borrow, clippy::redundant_closure_call, clippy::used_underscore_binding, clippy::no_effect_underscore_binding)]
    fn act_{group}(&mut self, action: usize, _with: &Details<'_>) -> Option<Update> {{");
            }
            if model.uses_clock {
                out.push_str("let _clock = self.clock;\nlet _now_ms = self.now_ms;\n");
            }
            if lower.has_nav {
                out.push_str("let _rns = &mut self.navs;\n");
            }
            out.push_str("let mut update=Update { changed:false, overflow:None");
            out.push_str(unhandled);
            out.push_str(" }; match action % ACTION_COUNT {\n");
            for (offset, (dynamic, code)) in actions.iter().enumerate() {
                let id = group * group_size + offset;
                if code.is_empty() {
                    continue;
                }
                if *dynamic {
                    let _ = writeln!(
                        out,
                        "{id} => {{ let _token = action / ACTION_COUNT; {code} }}"
                    );
                } else {
                    let _ = writeln!(out, "{id} if action / ACTION_COUNT == 0 => {{ {code} }}");
                }
            }
            out.push_str("_=>return None, }");
            if lower.has_effects {
                out.push_str("if update.changed { self.settle(&mut update); }");
            } else if model.has_dynamic() {
                out.push_str("if update.changed { self.sync_rows(); }");
            }
            out.push_str("Some(update)\n");
        }
    }
    out.push_str("}\n");
    super::nav::methods(lower, unhandled, &mut out);
    out.push_str("    /// Update the layout ancestors of the focused element.\n    #[allow(dead_code)]\n    pub fn focus_path(&mut self, path: impl Iterator<Item = Target>) -> bool {\n");
    out.push_str(if lower.focus_within {
        r"        let current = &mut self.vars.focus_path;
        let mut changed = false;
        let mut len = 0;
        for target in path {
            if current.get(len) != Some(&target) {
                changed = true;
                current.truncate(len);
                current.push(target);
            }
            len += 1;
        }
        changed |= current.len() != len;
        current.truncate(len);
        changed
    }
"
    } else {
        "let _ = path; false\n}\n"
    });
    out.push_str(
        "    /// Keep which elements the pointer and the keyboard are on. Says whether the view is drawn by it.\n    pub fn touch(&mut self, touch: Touch) -> bool {\n",
    );
    out.push_str(if lower.touched {
        "std::mem::replace(&mut self.vars.touch, touch) != touch\n}\n"
    } else {
        "let _ = touch; false\n}\n"
    });
    out.push_str(
        r"
    /// Apply a typed control input, returning None for an unknown, unmounted or disabled control.
    #[allow(dead_code, unused_mut, unused_variables, unused_assignments, clippy::double_parens, clippy::unreadable_literal, clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::needless_borrow, clippy::redundant_closure_call, clippy::used_underscore_binding, clippy::no_effect_underscore_binding)]
    pub fn input(&mut self, event: Input<'_>) -> Option<Update> {
        self.apply_input(event, false)
    }
    #[allow(unused_mut, unused_variables, unused_assignments, unused_parens)]
    fn apply_input(&mut self, event: Input<'_>, _exact: bool) -> Option<Update> {
",
    );
    let mut helpers = String::new();
    if model
        .controls
        .iter()
        .all(|c| matches!(c.kind, ControlKind::Display))
    {
        out.push_str("let _ = (self, event); None\n");
    } else {
        if model.uses_clock {
            out.push_str("let _clock = self.clock;\nlet _now_ms = self.now_ms;\n");
        }
        if lower.has_nav {
            out.push_str("let _rns = &mut self.navs;\n");
        }
        out.push_str("let mut update = Update { changed: false, overflow: None");
        out.push_str(unhandled);
        out.push_str(" };\nmatch event {\n");
        let mut emit_input_kind = |out: &mut String,
                                   tag: &str,
                                   extra_sig: &str,
                                   extra_call: &str,
                                   kind: ControlKind,
                                   submit: bool| {
            let arms: Vec<(usize, &super::controls::ControlCode)> = model
                .controls
                .iter()
                .enumerate()
                .filter(|(_, ctrl)| {
                    matches!(
                        (kind, &ctrl.kind),
                        (ControlKind::TextField, ControlKind::TextField)
                            | (ControlKind::Toggle, ControlKind::Toggle)
                            | (ControlKind::Slider, ControlKind::Slider)
                    )
                })
                .collect();
            if arms.len() <= 16 {
                for (id, ctrl) in arms {
                    let body = if submit { &ctrl.submit } else { &ctrl.code };
                    if ctrl.dynamic {
                        let _ = writeln!(
                            out,
                            "{id} => {{ let _token = control / CONTROL_COUNT; {body} }}"
                        );
                    } else {
                        let _ =
                            writeln!(out, "{id} if control / CONTROL_COUNT == 0 => {{ {body} }}");
                    }
                }
                return;
            }
            let batch_allow = "#[allow(dead_code, unused_mut, unused_variables, unused_assignments, clippy::double_parens, clippy::unreadable_literal, clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::needless_borrow, clippy::redundant_closure_call, clippy::used_underscore_binding, clippy::no_effect_underscore_binding)]";
            for (chunk_idx, chunk) in arms.chunks(16).enumerate() {
                let _ = writeln!(
                    helpers,
                    "#[inline(never)]\n{batch_allow}\nfn apply_input_{tag}_{chunk_idx}(&mut self, control: usize, {extra_sig}update: &mut Update) -> Option<()> {{"
                );
                if model.uses_clock {
                    helpers.push_str("let _clock = self.clock;\nlet _now_ms = self.now_ms;\n");
                }
                if lower.has_nav {
                    helpers.push_str("let _rns = &mut self.navs;\n");
                }
                helpers.push_str("match control % CONTROL_COUNT {\n");
                for &(id, ctrl) in chunk {
                    let body = if submit { &ctrl.submit } else { &ctrl.code };
                    if ctrl.dynamic {
                        let _ = writeln!(
                            helpers,
                            "{id} => {{ let _token = control / CONTROL_COUNT; {body} Some(()) }}"
                        );
                    } else {
                        let _ = writeln!(
                            helpers,
                            "{id} if control / CONTROL_COUNT == 0 => {{ {body} Some(()) }}"
                        );
                    }
                }
                helpers.push_str("_ => None,\n}\n}\n");
                let pat = chunk
                    .iter()
                    .map(|(id, _)| id.to_string())
                    .collect::<Vec<_>>()
                    .join(" | ");
                let _ = writeln!(
                    out,
                    "{pat} => {{ self.apply_input_{tag}_{chunk_idx}(control, {extra_call}&mut update)?; }},"
                );
            }
        };
        out.push_str("Input::Text { control, value: _text } => match control % CONTROL_COUNT {\n");
        emit_input_kind(
            &mut out,
            "text",
            "_text: &str, ",
            "_text, ",
            ControlKind::TextField,
            false,
        );
        out.push_str("_ => return None,\n},\n");
        out.push_str("Input::Submit { control } => match control % CONTROL_COUNT {\n");
        emit_input_kind(&mut out, "submit", "", "", ControlKind::TextField, true);
        out.push_str("_ => return None,\n},\n");
        out.push_str("Input::Toggle { control } => match control % CONTROL_COUNT {\n");
        emit_input_kind(&mut out, "toggle", "", "", ControlKind::Toggle, false);
        out.push_str("_ => return None,\n},\n");
        out.push_str("Input::Slide { control, value: _raw } => match control % CONTROL_COUNT {\n");
        emit_input_kind(
            &mut out,
            "slide",
            "_raw: f64, ",
            "_raw, ",
            ControlKind::Slider,
            false,
        );
        out.push_str("_ => return None,\n},\n");
        out.push_str("}\n");
        if lower.has_effects {
            out.push_str("if update.changed { self.settle(&mut update); }\n");
        } else if model.has_dynamic() {
            out.push_str("if update.changed { self.sync_rows(); }\n");
        }
        out.push_str("Some(update)\n");
    }
    out.push_str("}\n");
    out.push_str(&helpers);
    if model.platform_commands {
        out.push_str("    /// Drain platform commands in source order.\n    pub fn take_platform_commands(&mut self)->Vec<PlatformCommand>{std::mem::take(&mut self.vars.platform_commands)}\n");
    }
    if model.has_drag_out {
        out.push_str("    /// Take the item offered to another application.\n    pub fn take_drag_out(&mut self) -> Option<(&'static str, String)> { self.vars.drag_out.take() }\n");
    }
    out.push_str("}\n");
    if let Some(app) = app {
        out.push_str(
            "impl PlatformProp {
            fn host(self)->byard_platform::aot::HostValue{
                use byard_platform::aot::HostValue;
                match self{
                    Self::Int(n)=>HostValue::Int(n),
                    Self::Float(n)=>HostValue::Float(n),
                    Self::Record(fields)=>HostValue::Record(fields.into_iter().map(|(k,v)|(k,v.host())).collect()),
                    Self::List(v)=>HostValue::List(v.into_iter().map(Self::host).collect()),
                    Self::Floats(v)=>HostValue::List(v.into_iter().map(HostValue::Float).collect()),
                    Self::Str(s)=>HostValue::Str(s),
                    Self::Bool(v)=>HostValue::Bool(v),
                }
            }
        }",
        );
        out.push_str("impl byard_platform::aot::View for View {");
        if model.has_controlled_sliders {
            out.push_str(
                "fn pressed_slider(&mut self, id: Option<usize>) { self.pressed_slider = id; }",
            );
        }
        if model.has_drag_out {
            out.push_str("fn take_drag_out(&mut self) -> Option<(&'static str, String)> { View::take_drag_out(self) }\n");
        }
        if lower.has_effects {
            out.push_str("fn take_init_overflow(&mut self) -> Option<std::ops::Range<u32>> { View::take_init_overflow(self) }\n");
        }
        if model.platform_commands || model.platform_events {
            out.push_str("fn native_result(&mut self,action:usize,value:byard_platform::aot::HostValue)->Option<byard_platform::aot::Update>{
use byard_platform::aot::HostValue;
fn decode(value:HostValue)->Option<PlatformProp>{match value{
HostValue::Int(n)=>Some(PlatformProp::Int(n)),
HostValue::Float(n)=>Some(PlatformProp::Float(n)),
HostValue::Bool(v)=>Some(PlatformProp::Bool(v)),
HostValue::Str(s)=>Some(PlatformProp::Str(s)),
HostValue::List(values)=>Some(PlatformProp::Floats(values.into_iter().map(|v|match v{HostValue::Float(n)=>Some(n),_=>None}).collect::<Option<Vec<_>>>()?)),
HostValue::Record(fields)=>Some(PlatformProp::Record(fields.into_iter().filter_map(|(k,v)|decode(v).map(|p|(k,p))).collect())),
_=>None,
}}
let reply=decode(value);
self.act(action,&Details{reply:reply.as_ref(),..Details::default()}).map(|u|byard_platform::aot::Update{changed:u.changed,overflow:u.overflow})
}");
        }
        if model.platform_commands {
            out.push_str("fn take_platform_commands(&mut self)->Vec<byard_platform::aot::PlatformCommand>{
                View::take_platform_commands(self).into_iter().map(|c|byard_platform::aot::PlatformCommand{
                    native:c.native,anchor:c.anchor,name:c.name,args:c.args.into_iter().map(PlatformProp::host).collect()
                }).collect()
            }");
        }
        if model.menus {
            out.push_str(super::menus::HOST);
        }
        out.push_str(WINDOW);
        if model.code_editor {
            out.push_str(EDITOR);
        }
        out.push_str(WINDOW_REST);
        if memory_pressure.is_some() {
            out.push_str(
                "    fn memory_pressure(&mut self, level: byard_platform::aot::MemoryPressure) -> Option<byard_platform::aot::Update> {\n        View::memory_pressure(self, level.as_str()).map(|update| byard_platform::aot::Update {\n            changed: update.changed,\n            overflow: update.overflow,\n        })\n    }\n",
            );
        }
        if opens.is_some() {
            out.push_str("    fn open(&mut self, url: Option<&str>, path: Option<&str>) -> Option<byard_platform::aot::Update> {\n        View::open(self, url, path).map(|update| byard_platform::aot::Update { changed: update.changed, overflow: update.overflow })\n    }\n");
        }
        if lower.has_deep_links() {
            out.push_str(
                "    fn accepts_deep_links(&self) -> bool {\n        View::accepts_deep_links(self)\n    }\n    fn deep_link(&mut self, url: &str) -> Option<byard_platform::aot::Update> {\n        View::deep_link(self, url).map(|update| byard_platform::aot::Update {\n            changed: update.changed,\n            overflow: update.overflow,\n        })\n    }\n",
            );
        }
        if notification_clicks.is_some() {
            out.push_str(
                "    fn notification_click(&mut self, id: &str) -> Option<byard_platform::aot::Update> {\n        View::notification_click(self, id).map(|update| byard_platform::aot::Update {\n            changed: update.changed,\n            overflow: update.overflow,\n        })\n    }\n",
            );
        }
        if shortcuts.is_some() {
            out.push_str(
                r"
    fn shortcut(&mut self, mods: byard_platform::aot::KeyModifiers, key: &str) -> Option<byard_platform::aot::Update> {
        let bits = u8::from(mods.shift)
            | (u8::from(mods.ctrl) << 1)
            | (u8::from(mods.alt) << 2)
            | (u8::from(mods.meta) << 3);
        View::shortcut(self, bits, key).map(|update| byard_platform::aot::Update {
            changed: update.changed,
            overflow: update.overflow,
        })
    }
    fn shortcut_key_up(&mut self, key: &str) {
        View::shortcut_key_up(self, key);
    }
    fn clear_shortcut_held(&mut self) {
        View::clear_shortcut_held(self);
    }
",
            );
        }
        if controllers {
            lower.calls.window(&mut out);
        }
        out.push_str("}\n\n");
        app.emit(lower, &mut out);
    }
    out
}

const WINDOW: &str = r"
    #[allow(clippy::too_many_lines)]
    fn draw(&self, column: &mut byard_platform::aot::Column<'_>) {
        use byard_platform::aot as host;
        fn align(align: Align) -> host::Align {
            match align {
                Align::Start => host::Align::Start,
                Align::Center => host::Align::Center,
                Align::End => host::Align::End,
                Align::Stretch => host::Align::Stretch,
            }
        }
        fn place(place: Place) -> host::StackAlign {
            match place {
                Place::Center => host::StackAlign::Center,
                Place::TopStart => host::StackAlign::TopStart,
                Place::TopEnd => host::StackAlign::TopEnd,
                Place::BottomStart => host::StackAlign::BottomStart,
                Place::BottomEnd => host::StackAlign::BottomEnd,
                Place::Top => host::StackAlign::Top,
                Place::Bottom => host::StackAlign::Bottom,
                Place::Start => host::StackAlign::Start,
                Place::End => host::StackAlign::End,
            }
        }
        fn style(props: &Props) -> host::Style {
            host::Style {
                flow: match props.shape {
                    Shape::ZStack => host::Flow::Stack(place(props.place)),
                    _ if props.row => host::Flow::Row,
                    _ => host::Flow::Column,
                },
                labels: matches!(props.shape, Shape::Row),
                rtl: props.rtl.unwrap_or(false),
                layout_dir: match props.rtl {
                    Some(true) => Some(host::LayoutDirection::Rtl),
                    Some(false) => Some(host::LayoutDirection::Ltr),
                    None => None,
                },
                wrap: props.wrap,
                scrolls: props.scrolls,
                width: props.width,
                height: props.height,
                min: [props.min_width, props.min_height],
                max: [props.max_width, props.max_height],
                gap: props.gap,
                row_gap: props.row_gap,
                col_gap: props.col_gap,
                grid_item: host::GridItemPlacement::from_byld(props.grid_col, props.grid_row, props.col_span, props.row_span),
                padding: props.padding,
                margin: props.margin,
                align: align(props.align),
                justify: match props.justify {
                    Justify::Start => host::Justify::Start,
                    Justify::Center => host::Justify::Center,
                    Justify::End => host::Justify::End,
                    Justify::Between => host::Justify::Between,
                    Justify::Around => host::Justify::Around,
                    Justify::Evenly => host::Justify::Evenly,
                },
                align_self: props.align_self.map(align),
                grow: props.grow,
                basis: props.basis,
                shrink: props.shrink,
                bg: props.bg,
                radius: props.radius,
                smooth: props.smooth,
                border: props.border,
                border_width: props.border_width,
                border_gap: props.border_gap,
                group_mode: props.group_mode,
                group_param: props.group_param,
                opacity: props.opacity,
                carries: props.carries,
                cut: props.cut,
                text: host::Lettering {
                    size: props.size,
                    weight: props.weight,
                    line: props.line,
                    tracking: props.tracking,
                    family:props.family,variations:props.variations,
                    color: props.color,
                    wrap: props.text_wrap,
                    max_lines: props.max_lines,
                    clip: props.clip,
                    align: match props.text_align {
                        TextAlign::Start => host::TextAlign::Start,
                        TextAlign::Center => host::TextAlign::Center,
                        TextAlign::End => host::TextAlign::End,
                        TextAlign::Justify => host::TextAlign::Justify,
                    },
                },
                hint: props.hint,
                selection: props.selection,
                indicator: props.indicator,
                fit: match props.fit {
                    ImageFit::Fill => host::ImageFit::Fill,
                    ImageFit::Contain => host::ImageFit::Contain,
                    ImageFit::Cover => host::ImageFit::Cover,
                    ImageFit::None => host::ImageFit::None,
                },
            }
        }
        fn event(event: Event) -> host::Event {
            match event {
                Event::Tap => host::Event::Tap,
                Event::DoubleTap => host::Event::DoubleTap,
                Event::LongPress => host::Event::LongPress,
                Event::Context => host::Event::Context,
                Event::Secondary => host::Event::Secondary,
                Event::Enter => host::Event::Enter,
                Event::Leave => host::Event::Leave,
                Event::Focus => host::Event::Focus,
                Event::Blur => host::Event::Blur,
                Event::FocusIn => host::Event::FocusIn,
                Event::FocusOut => host::Event::FocusOut,
                Event::Down => host::Event::Down,
                Event::Up => host::Event::Up,
                Event::Move => host::Event::Move,
                Event::Wheel => host::Event::Wheel,
                Event::Pinch => host::Event::Pinch,
                Event::Rotate => host::Event::Rotate,
                Event::Swipe => host::Event::Swipe,
                Event::SmartZoom => host::Event::SmartZoom,
                Event::DragStart => host::Event::DragStart,
                Event::Drag => host::Event::Drag,
                Event::DragEnd => host::Event::DragEnd,
                Event::DragOut => host::Event::DragOut,
                Event::Drop => host::Event::Drop,
                Event::DragLeave => host::Event::DragLeave,
                Event::DragOver => host::Event::DragOver,
                Event::KeyDown => host::Event::KeyDown,
                Event::Chord => host::Event::Chord,
                Event::KeyUp => host::Event::KeyUp,
                Event::Dismiss => host::Event::Dismiss,
            }
        }
        fn curve(curve: Curve) -> host::MotionCurve {
            let (kind, params) = match curve {
                Curve::Linear(ms) => (host::MotionCurve::LINEAR, [ms, 0.0, 0.0]),
                Curve::EaseIn(ms) => (host::MotionCurve::EASE_IN, [ms, 0.0, 0.0]),
                Curve::EaseOut(ms) => (host::MotionCurve::EASE_OUT, [ms, 0.0, 0.0]),
                Curve::EaseInOut(ms) => (host::MotionCurve::EASE_IN_OUT, [ms, 0.0, 0.0]),
                Curve::Spring { stiffness, damping, velocity } => {
                    (host::MotionCurve::SPRING, [stiffness, damping, velocity])
                }
            };
            host::MotionCurve { kind, params }
        }
        fn start(from: Start<'_>) -> host::Start<'_> {
            match from {
                Start::Before => host::Start::Before,
                Start::Numbers(parts) => host::Start::Numbers(parts),
                Start::Color(color) => host::Start::Color(color),
            }
        }
        fn played<'p>(plays: &Plays<'p>) -> host::Plays<'p> {
            let &Plays { times, back, wait, waits_again, again, from, whole } = plays;
            host::Plays { times, back, wait, waits_again, again, from: start(from), whole }
        }
        fn moving(value: Moving<'_>) -> host::Moving<'_> {
            match value {
                Moving::Numbers(parts) => host::Moving::Numbers(parts),
                Moving::Color(color) => host::Moving::Color(color),
            }
        }
        fn shadow(shadow: &Shadow) -> host::Shadow {
            let &Shadow { x, y, blur, spread, color } = shadow;
            host::Shadow { dx: x, dy: y, blur, spread, color }
        }
        fn ramp(column: &mut host::Column<'_>, ramp: &Ramp, offset: f32) -> host::Gradient {
            let mut gradient = host::Gradient {
                kind: match ramp.kind {
                    RampKind::Linear => host::GradientKind::Linear,
                    RampKind::Radial => host::GradientKind::Radial,
                    RampKind::Conic => host::GradientKind::Conic,
                },
                angle: ramp.angle,
                center: ramp.center,
                radius: ramp.radius,
                stops: host::Stops::new(&ramp.stops[..ramp.count.min(ramp.stops.len())]),
                offset,
            };
            if let Some((id, how)) = ramp.moves {
                column.go(id, false, curve(how), None, host::Moving::Gradient(&mut gradient, ramp.count));
            }
            gradient
        }
        self.visit(|node| match node {
            Node::Effects(effects) => {
                let effects = host::Effects {
                    translate: effects.translate,
                    scale: effects.scale,
                    rotate: effects.rotate,
                    origin: effects.origin,
                    gradient: effects
                        .gradient
                        .as_ref()
                        .map(|colors| ramp(column, colors, effects.gradient_offset)),
                    blur: effects.blur,
                    refract: effects.refract,
                    backdrop_tint: effects.backdrop_tint,
                    blur_saturation: effects.blur_saturation,
                    blur_quality: effects.blur_quality,
                    cursor: effects.cursor.and_then(host::CursorIcon::from_keyword),
                    ripple: effects.ripple,
                    ripple_active: effects.ripple_active,
                    ripple_radius: effects.ripple_radius,
                    ripple_duration: effects.ripple_duration,
                    overlay: effects.overlay,
                    veil: effects.veil.as_ref().map(|colors| ramp(column, colors, 0.0)),
                    outline: effects.outline,
                    outline_width: effects.outline_width,
                    outline_offset: effects.outline_offset,
                };
                column.effects(effects);
            }
            Node::Light(&Glow { color, halo, rest, clear, at, reach, hand, aurora, first }) => {
                column.light(host::Glow { color, halo, rest, clear, at, reach, hand, aurora, first });
            }
";
const EDITOR: &str = r"
            Node::CodeEditor { id, document, line_height, font, events, values, props } => {
                let look = View::look(self);
                column.code_editor(id, host::CodeEditor {
                    document, line_height, font, events,
                    theme: host::EditorTheme::from_linear(look.accent, look.ink, look.ground),
                    props: values.into_iter().map(|(k,v)|(k.to_owned(),v.host())).collect(),
                }, &style(props));
            }
";
const WINDOW_REST: &str = r"
            Node::Platform{id,native,events,name,anchor,values,props}=>{
                let values=values.into_iter().map(|(key,v)|(key.to_owned(), v.host())).collect();
                if native { column.native_view(id,name,anchor,values,&style(props)); }
                else { column.platform_view_with_events(id,name,anchor,values,events,&style(props)); }
            }
            Node::Canvas {props}=>column.canvas(&style(props)),
            Node::Drawing {primitive,dash,dash_offset,halo,commands, gradient,outline, fill, stroke, width, cap, join, even_odd, opacity} => {
                use host::PathCommand as P;
                let gradient=gradient.map(|r|ramp(column,r,0.0));
                let outline=outline.map(|r|ramp(column,r,0.0));
                let primitive=primitive.map(|p| match p {
                    Primitive::Arc(c)=>host::Primitive::Arc(c), Primitive::Line(c)=>host::Primitive::Line(c),
                    Primitive::Rect(c)=>host::Primitive::Rect(c), Primitive::Ngon(c)=>host::Primitive::Ngon(c),
                    Primitive::Bezier(c)=>host::Primitive::Bezier(c),
                });
                column.drawing(host::CanvasPaint { primitive,dash,dash_offset,halo,gradient,outline,fill,stroke,width,cap,join,even_odd,opacity },commands.iter().map(|&c| match c {
                    Segment::Move(p)=>P::Move(p),Segment::Line(p)=>P::Line(p),Segment::Quad(a,p)=>P::Quad(a,p),
                    Segment::Cubic(a,b,p)=>P::Cubic(a,b,p),Segment::Close=>P::Close,
                }));
            }
            Node::CanvasText { text, x, y, align, size, weight, family, tracking, color, opacity } => {
                column.canvas_text(text, host::CanvasText { x, y, align, size, weight, family, tracking, color, opacity });
            }
            Node::CanvasVector { slot, field, fill, opacity } => {
                column.canvas_vector(slot, field, fill, opacity);
            }
            Node::Shadows { cast, moves } => {
                let moves = moves.map(|(id, how)| (id, curve(how)));
                column.shadows(moves, cast.iter().map(shadow));
            }
            Node::Scroll {
                id,
                along,
                snap,
                snap_align,
                snap_spring,
                page,
                page_count,
                end_threshold,
                end_reached,
                pull_refresh,
                refresh,
                collapse_header,
                collapse_min,
                scroll_fraction,
            } => {
                let along = along.map(|along| match along {
                    Along::Still => host::Along::Still,
                    Along::Own => host::Along::Own,
                    Along::At(at) => host::Along::At(at),
                    Along::Kept(at, control) => host::Along::Kept(at, control),
                });
                let snap = match snap {
                    Snap::None => host::Snap::None,
                    Snap::Page => host::Snap::Page,
                    Snap::Item => host::Snap::Item,
                };
                let snap_align = match snap_align {
                    SnapAlign::Start => host::SnapAlign::Start,
                    SnapAlign::Center => host::SnapAlign::Center,
                    SnapAlign::End => host::SnapAlign::End,
                };
                let snap_spring = snap_spring.map(curve);
                column.scroll(&host::Scroll {
                    id,
                    along,
                    snap,
                    snap_align,
                    snap_spring,
                    page,
                    page_count,
                    end_threshold,
                    end_reached,
                    pull_refresh,
                    refresh,
                    collapse_header,
                    collapse_min,
                });
                if let Some(fraction) = scroll_fraction {
                    *fraction = f64::from(column.scroll_fraction(id));
                }
            }
            Node::Turning { id, how, turn, back } => {
                let how = match how {
                    Passage::None => host::NavTransition::None,
                    Passage::Slide => host::NavTransition::Slide,
                    Passage::SlideUp => host::NavTransition::SlideUp,
                    Passage::Fade => host::NavTransition::Fade,
                };
                column.turning(&host::Turning { id, how, turn, back });
            }
            Node::Screen { arrives } => column.screen(arrives),
            Node::Overlay { modal, outside, scrim } => {
                column.overlay(host::Overlay { modal, outside, scrim });
            }
            Node::Anchor(anchor) => column.anchor(match anchor {
                Anchor::Center => host::Anchor::Center,
                Anchor::Top => host::Anchor::Top,
                Anchor::Bottom => host::Anchor::Bottom,
                Anchor::Start => host::Anchor::Start,
                Anchor::End => host::Anchor::End,
            }),
            Node::AnchorName(id) => column.anchor_name(id),
            Node::AnchorPoint(x,y) => column.anchor_point(x,y),
            Node::AnchorTo { to, edge, align, gap, flip, match_width, dismiss } => {
                let edge = match edge {
                    AnchorEdge::Above => host::AnchorEdge::Above,
                    AnchorEdge::Below => host::AnchorEdge::Below,
                    AnchorEdge::Before => host::AnchorEdge::Before,
                    AnchorEdge::After => host::AnchorEdge::After,
                };
                let align = match align {
                    AnchorAlign::Start => host::AnchorAlign::Start,
                    AnchorAlign::Center => host::AnchorAlign::Center,
                    AnchorAlign::End => host::AnchorAlign::End,
                };
                column.anchor_to(host::AnchorTo { to, edge, align, gap, flip, match_width, dismiss });
            }
            Node::Enter { id, first } => *first = column.enter(id),
            Node::Leaving { id } => column.leaving(id),
            Node::Left => column.left(),
            Node::Rows { tall, room, shown } => column.rows(tall, room, shown),
            Node::EndRows => column.end_rows(),
            Node::Move { id, laid, curve: how, plays, value } => {
                column.go(id, laid, curve(how), plays.map(played).as_ref(), moving(value));
            }
            Node::Steps { id, laid, over_ms, plays, steps, value } => {
                let mut made = [(0.0, 0, host::Start::Before); 8];
                for (made, &(at, how, value)) in made.iter_mut().zip(steps) {
                    *made = (at, curve(how).kind, start(value));
                }
                let made = &made[..steps.len().min(8)];
                column.steps(id, laid, over_ms, &played(plays), made, moving(value));
            }
            Node::Area(area) => {
                let on = area.on.iter().map(|&(what, action)| (event(what), action));
                let area = host::Area {
                    id: area.id,
                    measured: area.measured,
                    enabled: area.enabled,
                    focused: area.focused,
                    autofocus: area.autofocus,
                    tracked: area.tracked, drop_accept: area.drop_accept,
                drag_region: area.drag_region,
                    through: area.through,
                    apart: area.apart,
                    role: area.role,
                    hidden: area.hidden,
                    label: area.label,
                    description: area.description,
                    value: area.value,
                    checked: area.checked,
                    mixed: area.mixed,
                    selected: area.selected,
                    expanded: area.expanded,
                    disabled: area.disabled,
                    live: area.live,
                    range: area.range,
                    position: area.position,
                };
                column.area(&area, on);
            }
            Node::Open { props } if props.shape == Shape::Grid => column.open_grid(&style(props), props.columns, props.rows),
            Node::Open { props } => column.open(&style(props)),
            Node::Close => column.close(),
            Node::Vector {slot, field, props, ..} => column.vector(slot,field,&style(props)),
            Node::Image { src, props } => column.image(src, &style(props)),
            Node::Spacer { props } => column.spacer(&style(props)),
            Node::Text { label, props, .. } => column.text(label, &style(props)),
            Node::Button { label, action, enabled, props } => {
                column.button(label, enabled, action, &style(props));
            }
            Node::ClipMask { commands, even_odd } => {
                let path = commands.iter().map(|&segment| match segment {
                    Segment::Move(p) => host::PathCommand::Move(p),
                    Segment::Line(p) => host::PathCommand::Line(p),
                    Segment::Quad(a, p) => host::PathCommand::Quad(a, p),
                    Segment::Cubic(a, b, p) => host::PathCommand::Cubic(a, b, p),
                    Segment::Close => host::PathCommand::Close,
                });
                column.clip_mask(path, even_odd);
            }
            Node::TextField { value, placeholder, lines, interactive, enabled, control, props } => {
                if interactive {
                    column.text_field_lines(value, placeholder, lines, enabled, control, &style(props));
                } else {
                    column.text_field_sample_lines(placeholder, lines, enabled, control, &style(props));
                }
            }
            Node::Toggle { checked, enabled, control, props } => {
                column.toggle(checked, enabled, control, &style(props));
            }
            Node::Checkbox { checked, interactive, indeterminate, enabled, control, props } => {
                if interactive {
                    column.checkbox(checked, indeterminate, enabled, control, &style(props));
                } else {
                    column.checkbox_sample(indeterminate, enabled, control, &style(props));
                }
            }
            Node::Radio { picked, group, enabled, control, props } => {
                column.radio(picked, group, enabled, control, &style(props));
            }
            Node::Slider { value, min, max, step, enabled, control, props } => {
                column.slider(value, min, max, step, enabled, control, &style(props));
            }
        });
    }

    fn fonts(&self)->byard_platform::aot::FontTable {
        let mut table=byard_platform::aot::FontTable::default();
        for &(declared,resolved,bytes) in FONTS {
            table.push(byard_platform::aot::FontFace{declared:declared.into(),resolved:resolved.into(),bytes:bytes.into()});
        }
        table
    }
    fn look(&self) -> byard_platform::aot::Look {
        let Look { ground, ink, accent, on_accent, scrim, dark, light, aurora } = View::look(self);
        byard_platform::aot::Look { ground, ink, accent, on_accent, scrim, dark, light, aurora }
    }

    fn animates(&self) -> bool {
        View::animates(self)
    }

    fn focus_path(&mut self, path: &mut dyn Iterator<Item = byard_platform::aot::Target>) -> bool {
        View::focus_path(self, path.map(|target| match target {
            byard_platform::aot::Target::Action(id) => Target::Action(id),
            byard_platform::aot::Target::Control(id) => Target::Control(id),
        }))
    }

    fn touched(&mut self, touch: byard_platform::aot::Touch) -> bool {
        fn target(target: byard_platform::aot::Target) -> Target {
            match target {
                byard_platform::aot::Target::Action(id) => Target::Action(id),
                byard_platform::aot::Target::Control(id) => Target::Control(id),
            }
        }
        View::touch(self, Touch {
            hovered: touch.hovered.map(target),
            pressed: touch.pressed.map(target),
            focused: touch.focused.map(target),
            focus_visible: touch.focus_visible,
            dragging: touch.dragging,
            drop_target: touch.drop_target.map(target),
        })
    }

    fn window(&mut self, window: byard_platform::aot::Window) -> Option<byard_platform::aot::Update> {
        let byard_platform::aot::Window { width, height, focused, system_dark, reduced_motion, safe_insets } = window;
        let window = Window { width, height, focused, system_dark, reduced_motion, safe_insets };
        View::window(self, window).map(|update| byard_platform::aot::Update {
            changed: update.changed,
            overflow: update.overflow,
        })
    }

    fn turns(&mut self, moves: bool) {
        View::turns(self, moves);
    }

    fn turn(&mut self, id: usize, turn: byard_platform::aot::Turn) -> Option<byard_platform::aot::Update> {
        let turn = match turn {
            byard_platform::aot::Turn::Arrived => Turn::Arrived,
            byard_platform::aot::Turn::Back => Turn::Back,
            byard_platform::aot::Turn::Keep => Turn::Keep,
            byard_platform::aot::Turn::Undo => Turn::Undo,
        };
        View::turn(self, id, turn).map(|update| byard_platform::aot::Update {
            changed: update.changed,
            overflow: update.overflow,
        })
    }

    fn leave(&mut self, gone: &[usize]) -> Option<byard_platform::aot::Update> {
        View::leave(self, gone).map(|update| byard_platform::aot::Update {
            changed: update.changed,
            overflow: update.overflow,
        })
    }

    fn activate(&mut self, action: usize, with: &byard_platform::aot::Details<'_>) -> Option<std::ops::Range<u32>> {
        let byard_platform::aot::Details { x, y, width, height, dx, dy, key, precise, phase, direction, amount, files, urls, text, image, screen_x, screen_y, outside } = *with;
        self.act(action, &Details { reply:None,x, y, width, height, dx, dy, key, precise, phase, direction, amount, files, urls, text, image, screen_x, screen_y, outside }).and_then(|update| update.overflow)
    }

    fn set_number(&mut self, control: usize, value: f64) -> Option<std::ops::Range<u32>> {
        self.apply_input(Input::Slide { control, value }, true).and_then(|update| update.overflow)
    }

    fn input(&mut self, event: byard_platform::aot::Input<'_>) -> Option<std::ops::Range<u32>> {
        let mapped = match event {
            byard_platform::aot::Input::Text { control, value } => Input::Text { control, value },
            byard_platform::aot::Input::Submit { control } => Input::Submit { control },
            byard_platform::aot::Input::Toggle { control } => Input::Toggle { control },
            byard_platform::aot::Input::Slide { control, value } => Input::Slide { control, value },
        };
        View::input(self, mapped).and_then(|update| update.overflow)
    }

    fn next_wake(&self) -> Option<u64> {
        View::next_wake(self)
    }

    fn advance(&mut self, now_ms: u64) -> Option<byard_platform::aot::Update> {
        View::advance(self, now_ms).map(|update| byard_platform::aot::Update {
            changed: update.changed,
            overflow: update.overflow,
        })
    }
";
