//! Desktop entry groups, localised fields and launch arguments.
use super::{App, AppAction};
use std::collections::HashMap;
use std::path::Path;

pub struct Settings {
    languages: Vec<String>,
    desktops: Vec<String>,
}

impl Settings {
    pub fn environment() -> Self {
        let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
            .into_iter()
            .find_map(|k| std::env::var(k).ok().filter(|s| !s.is_empty()))
            .unwrap_or_default();
        Self::new(
            &locale,
            &std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(),
        )
    }

    pub fn new(locale: &str, desktops: &str) -> Self {
        let (locale, modifier) = locale.split_once('@').unwrap_or((locale, ""));
        let locale = locale.split('.').next().unwrap_or_default();
        let language = locale.split('_').next().unwrap_or_default();
        let mut languages = Vec::new();
        for name in [locale, language] {
            if !modifier.is_empty() {
                languages.push(format!("{name}@{modifier}"));
            }
            languages.push(name.into());
        }
        Self {
            languages,
            desktops: desktops
                .split(':')
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect(),
        }
    }
}

#[derive(PartialEq, Debug)]
pub struct Entry {
    pub app: App,
    pub words: Vec<String>,
    pub actions: HashMap<String, Vec<String>>,
    pub terminal: bool,
    pub dbus: bool,
    pub cwd: String,
    pub wm_class: String,
    pub folded: String,
    pub other: String,
}

type Fields<'a> = HashMap<&'a str, &'a str>;

fn unescape(value: &str) -> String {
    let mut out = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        out.push(match chars.next() {
            Some('s') => ' ',
            Some('n') => '\n',
            Some('t') => '\t',
            Some('r') => '\r',
            Some(c) => c,
            None => break,
        });
    }
    out
}

fn label(value: &str) -> String {
    let mut s = unescape(value);
    s.retain(|c| !c.is_control() && !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'));
    if let Some((end, _)) = s.char_indices().nth(512) {
        s.truncate(end);
        s.pop();
        s.push('…');
    }
    s
}

fn icon(name: &str) -> String {
    if name.is_empty() {
        return String::new();
    }
    if Path::new(name).is_absolute() {
        return super::super::icons::file(Path::new(name), 0);
    }
    format!("icon:{name}")
}

pub fn executable(name: &str) -> bool {
    let runs = |p: &Path| p.is_file() && rustix::fs::access(p, rustix::fs::Access::EXEC_OK).is_ok();
    if name.contains('/') {
        return Path::new(name).is_absolute() && runs(Path::new(name));
    }
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .any(|d| d.is_absolute() && runs(&d.join(name)))
}

fn sections(text: &str) -> HashMap<&str, Fields<'_>> {
    let mut groups = HashMap::new();
    let mut group = "";
    for line in text.lines().map(str::trim).filter(|l| !l.starts_with('#')) {
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            group = name;
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            groups
                .entry(group)
                .or_insert_with(Fields::new)
                .insert(k.trim(), v.trim());
        }
    }
    groups
}

pub fn parse(id: String, path: &Path, text: &str, settings: &Settings) -> Option<Entry> {
    let groups = sections(text);
    let main = groups.get("Desktop Entry")?;
    let get = |key: &str| main.get(key).copied().unwrap_or_default();
    if get("Type") != "Application" || get("NoDisplay") == "true" || get("Hidden") == "true" {
        return None;
    }
    // The first desktop with an explicit rule decides visibility.
    let visible = settings.desktops.iter().find_map(|desktop| {
        let listed = |key| get(key).split(';').any(|name| name == desktop);
        if listed("OnlyShowIn") {
            Some(true)
        } else if listed("NotShowIn") {
            Some(false)
        } else {
            None
        }
    });
    if !visible.unwrap_or_else(|| !main.contains_key("OnlyShowIn")) {
        return None;
    }
    if !get("TryExec").is_empty() && !executable(&unescape(get("TryExec"))) {
        return None;
    }
    let local = |fields: &Fields<'_>, key: &str| {
        settings
            .languages
            .iter()
            .find_map(|l| fields.get(format!("{key}[{l}]").as_str()))
            .or_else(|| fields.get(key))
            .map_or_else(String::new, |s| label(s))
    };
    let name = local(main, "Name");
    if name.is_empty() {
        return None;
    }
    let raw_icon = local(main, "Icon");
    let dbus = get("DBusActivatable") == "true";
    let expand = |exec: &str| words(&unescape(exec), &name, &raw_icon, path);
    let words = expand(get("Exec")).unwrap_or_default();
    if !dbus && words.is_empty() {
        return None;
    }
    let mut actions = HashMap::new();
    let mut shown = Vec::new();
    for action in get("Actions").split(';').filter(|a| !a.is_empty()).take(64) {
        let Some(fields) = groups.get(format!("Desktop Action {action}").as_str()) else {
            continue;
        };
        if actions.contains_key(action) {
            continue;
        }
        let title = local(fields, "Name");
        let args = fields
            .get("Exec")
            .and_then(|e| expand(e))
            .unwrap_or_default();
        if title.is_empty() || (!dbus && args.is_empty()) || label(action) != action {
            continue;
        }
        actions.insert(action.into(), args);
        shown.push(AppAction {
            id: action.into(),
            name: title,
            icon: icon(&local(fields, "Icon")),
        });
    }
    let generic = local(main, "GenericName");
    let other = format!("{generic};{}", local(main, "Keywords")).to_lowercase();
    let folded = name.to_lowercase();
    let app = App {
        id,
        name,
        generic,
        icon: icon(&raw_icon),
        comment: local(main, "Comment"),
        categories: get("Categories")
            .split(';')
            .filter(|c| !c.is_empty())
            .take(64)
            .map(label)
            .collect(),
        actions: shown,
    };
    Some(Entry {
        app,
        words,
        actions,
        dbus,
        terminal: get("Terminal") == "true",
        cwd: unescape(get("Path")),
        wm_class: label(get("StartupWMClass")),
        folded,
        other,
    })
}

// Tokenise before substitution. A name with spaces or quotes stays one argument.
fn words(exec: &str, name: &str, icon: &str, path: &Path) -> Option<Vec<String>> {
    let mut result = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    let mut present = false;
    // A field code can expand to a long name or path. Reject excessive
    // expansion before allocating it, including repetitions across words.
    let mut remaining = 128 * 1024usize;
    let mut chars = exec.chars().peekable();
    while let Some(c) = chars.next() {
        if result.len() > 4096 {
            return None;
        }
        remaining = remaining.checked_sub(c.len_utf8())?;
        match c {
            '"' => {
                quoted = !quoted;
                present = true;
            }
            '\\' => {
                word.push(chars.next()?);
                present = true;
            }
            ' ' | '\t' if !quoted => {
                if present {
                    result.push(std::mem::take(&mut word));
                    present = false;
                }
            }
            '%' => {
                match chars.next()? {
                    '%' => word.push('%'),
                    'c' => {
                        remaining = remaining.checked_sub(name.len())?;
                        word.push_str(name);
                    }
                    'k' => {
                        remaining = remaining.checked_sub(path.as_os_str().len())?;
                        word.push_str(path.to_str()?);
                    }
                    'i' if !present && chars.peek().is_none_or(|c| c.is_whitespace()) => {
                        if !icon.is_empty() {
                            remaining = remaining.checked_sub(icon.len() + 6)?;
                            result.push("--icon".into());
                            result.push(icon.into());
                        }
                        continue;
                    }
                    'f' | 'F' | 'u' | 'U' | 'd' | 'D' | 'n' | 'N' | 'v' | 'm' => continue,
                    _ => return None,
                }
                present = true;
            }
            _ => {
                word.push(c);
                present = true;
            }
        }
    }
    if present {
        result.push(word);
    }
    (!quoted
        && result
            .first()
            .is_some_and(|w| !w.is_empty() && !w.contains('=')))
    .then_some(result)
}
