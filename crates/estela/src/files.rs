//! What goes to the disk and comes from it: documents, what is brought in, what goes
//! out, the ones that were opened before and copies of the ones that are not saved.

use std::ffi::OsStr;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::UNIX_EPOCH;

use estela_core::byld;
use estela_core::doc::{Board, Document, Family};
use estela_core::eval::Evaluator;
use estela_core::family;
use estela_core::format;
use estela_core::geom::Region;
use estela_core::icon::Icon;
use estela_core::paint::Ink;
use estela_core::raster;
use estela_core::svg;
use serde::{Deserialize, Serialize};

use crate::trace;

/// How many files that were opened are kept in mind.
const RECENT: usize = 24;

/// A file as large as this is no drawing.
const MOST: u64 = 64 * 1024 * 1024;

/// A document that was read, and what of its file was not known.
pub struct Opened {
    /// The document.
    pub document: Document,
    /// What was left out, a line for each.
    pub notes: Vec<String>,
    /// Whether it can be saved to the file it came from.
    pub own: bool,
}

/// The name of `path` without its folder and its ending.
#[must_use]
pub fn stem(path: &Path) -> String {
    path.file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// Reads the file at `path`: a document of Estela's, a family of icons or an SVG.
///
/// # Errors
/// When it can't be read, or is none of them.
pub fn open(path: &Path, evaluator: &mut Evaluator) -> Result<Opened, String> {
    open_marked(path, evaluator).map(|(opened, _)| opened)
}

/// Reads the file at `path`, and says the [`Mark`] of what it has.
///
/// # Errors
/// When it can't be read, or is none of them.
pub fn open_marked(path: &Path, evaluator: &mut Evaluator) -> Result<(Opened, Mark), String> {
    let bytes = bytes_of(path)?;
    let mark = Mark::of(&bytes);
    let text = String::from_utf8(bytes).map_err(|_| format!("{} is not text", name(path)))?;
    let mut opened =
        read(&text, &stem(path), evaluator).map_err(|e| format!("{}: {e}", name(path)))?;
    trace::resolve(&mut opened.document, path);
    Ok((opened, mark))
}

fn bytes_of(path: &Path) -> Result<Vec<u8>, String> {
    let size = fs::metadata(path).map_err(|e| said(path, &e))?.len();
    if size > MOST {
        return Err(format!("{} is too large to be a drawing", name(path)));
    }
    fs::read(path).map_err(|e| said(path, &e))
}

/// What tells a file from the same one with something else in it. The file itself is not
/// kept for that.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mark(u64, usize);

impl Mark {
    fn of(bytes: &[u8]) -> Self {
        use std::hash::Hasher as _;
        let mut hasher = std::hash::DefaultHasher::new();
        hasher.write(bytes);
        Self(hasher.finish(), bytes.len())
    }

    /// The one of what the file at `path` has now.
    ///
    /// # Errors
    /// When it can't be read.
    pub fn at(path: &Path) -> Result<Self, String> {
        bytes_of(path).map(|bytes| Self::of(&bytes))
    }
}

/// Reads `text`, which is what a file called `name` has.
///
/// # Errors
/// When it is no document, no family and no SVG.
pub fn read(text: &str, name: &str, evaluator: &mut Evaluator) -> Result<Opened, String> {
    if svg::is_svg(text) {
        let mut document = Document {
            name: name.to_string(),
            ..Document::default()
        };
        let (board, notes) = svg::read(&mut document, text, name, evaluator)?;
        document.boards.push(std::sync::Arc::new(board));
        return Ok(Opened {
            document,
            notes,
            own: false,
        });
    }
    let (document, notes) = if family::is_family(text) {
        family::read(text, name)?
    } else {
        format::read(text)?
    };
    Ok(Opened {
        document,
        notes,
        own: true,
    })
}

fn name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn said(path: &Path, e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::NotFound => format!("{} is not there", path.display()),
        io::ErrorKind::PermissionDenied => format!("{} may not be touched", path.display()),
        io::ErrorKind::InvalidData => format!("{} is not text", name(path)),
        _ => format!("{}: {e}", path.display()),
    }
}

/// Writes `bytes` to `path` whole or not at all: beside it first, and then in its
/// place.
///
/// # Errors
/// When the disk says no.
pub fn put(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let folder = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(folder).map_err(|e| said(folder, &e))?;
    let mut beside = path.as_os_str().to_owned();
    beside.push(format!(".{}.part", std::process::id()));
    let beside = PathBuf::from(beside);
    let write = || {
        let mut file = fs::File::create(&beside)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&beside, path)
    };
    write().map_err(|e: io::Error| {
        // It may not have got as far as being there.
        let _ = fs::remove_file(&beside);
        said(path, &e)
    })
}

/// Saves `document` to `path`: as a family when that is what the file is, and else as a
/// document. Says what does not fit in a family.
///
/// # Errors
/// When the disk says no.
pub fn save(
    path: &Path,
    document: &Document,
    evaluator: &mut Evaluator,
) -> Result<Vec<String>, String> {
    save_marked(path, document, evaluator).map(|(notes, _)| notes)
}

/// As [`save`], and says the [`Mark`] of what the file has then.
///
/// # Errors
/// When the disk says no.
pub fn save_marked(
    path: &Path,
    document: &Document,
    evaluator: &mut Evaluator,
) -> Result<(Vec<String>, Mark), String> {
    let is_toml = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("toml"));
    let (text, notes) = if is_toml {
        family::write(document, evaluator)
    } else {
        let text = format::write_with(document, |picture| trace::from_file(picture, path));
        (text, Vec::new())
    };
    put(path, text.as_bytes())?;
    Ok((notes, Mark::of(text.as_bytes())))
}

/// What goes out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// An SVG.
    Svg,
    /// A picture, or one that moves.
    Png,
    /// A picture that moves.
    Moving,
    /// A byld view.
    Byld,
    /// The document's colours as Byard's theme has them.
    Theme,
    /// A family's file, which `byard icons` reads.
    Family,
}

impl Kind {
    /// The one called `word`.
    #[must_use]
    pub fn named(word: &str) -> Option<Self> {
        Some(match word {
            "svg" => Self::Svg,
            "png" => Self::Png,
            "apng" => Self::Moving,
            "byld" => Self::Byld,
            "theme" => Self::Theme,
            "family" => Self::Family,
            _ => return None,
        })
    }

    /// How its files end.
    #[must_use]
    pub const fn ending(self) -> &'static str {
        match self {
            Self::Svg => "svg",
            Self::Png | Self::Moving => "png",
            Self::Byld => "byd",
            Self::Theme | Self::Family => "toml",
        }
    }
}

/// How something goes out.
#[derive(Debug, Clone, Copy, PartialEq)]
#[allow(clippy::struct_excessive_bools, reason = "switches one by one")]
pub struct How {
    /// As what.
    pub kind: Kind,
    /// How much larger than drawn.
    pub scale: f64,
    /// With the colours of a dark ground.
    pub dark: bool,
    /// With what is behind the board.
    pub ground: bool,
    /// The weight of an icon.
    pub weight: f64,
    /// Whether the drop of an icon has its light.
    pub lit: bool,
    /// Whether byld has the colours by their names in the theme.
    pub names: bool,
    /// Only the drop of an icon, which is what lights over it.
    pub drop: bool,
}

impl Default for How {
    fn default() -> Self {
        Self {
            kind: Kind::Svg,
            scale: 1.0,
            dark: true,
            ground: true,
            weight: 400.0,
            lit: false,
            names: false,
            drop: false,
        }
    }
}

fn body(evaluator: &mut Evaluator, board: &Board, family: &Family) -> Icon {
    Icon::of(evaluator, board, family)
}

/// `board` as the bytes of a file.
///
/// # Errors
/// When there is nothing in it to write as `how` says.
pub fn board(
    document: &Document,
    board: &std::sync::Arc<Board>,
    how: How,
    evaluator: &mut Evaluator,
) -> Result<Vec<u8>, String> {
    let ink = |name: &str| document.color(&Ink::Named(name.into(), 255), how.dark);
    match how.kind {
        Kind::Svg if board.icon => {
            let mut drawn = body(evaluator, board, &document.family).at(how.weight);
            if how.drop {
                drawn.ink = std::mem::replace(&mut drawn.drop, Region::empty(0.01));
            }
            let drop = how.lit.then(|| ink("azure"));
            Ok(svg::write_icon(&board.name, &drawn, board.width, drop).into_bytes())
        }
        Kind::Svg => {
            let options = svg::Options {
                dark: how.dark,
                ground: how.ground,
                ..svg::Options::default()
            };
            Ok(svg::write(document, board, evaluator, options).into_bytes())
        }
        Kind::Png if board.icon => {
            let drawn = body(evaluator, board, &document.family).at(how.weight);
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "held to what a picture may be"
            )]
            let size = (board.width * how.scale).round().clamp(1.0, 16_384.0) as u32;
            let drop = if how.lit { ink("azure") } else { ink("ink") };
            let picture = raster::draw_icon(&drawn, board.width, size, ink("ink"), drop);
            raster::png(&picture)
        }
        Kind::Png => {
            let picture = raster::draw(document, board, evaluator, picture_of(how));
            raster::png(&picture)
        }
        Kind::Moving => {
            if board.motion.steps.len() < 2 {
                return Err(format!("{} has no poses to move between", board.name));
            }
            let frames = raster::frames(document, board, evaluator, picture_of(how), 30.0);
            raster::pngs(&frames, 33)
        }
        Kind::Byld => Ok(byld::write(document, board, evaluator, byld_of(how)).into_bytes()),
        Kind::Theme => Ok(byld::theme(document).into_bytes()),
        Kind::Family => {
            let (text, _) = family::write(document, evaluator);
            Ok(text.into_bytes())
        }
    }
}

const fn picture_of(how: How) -> raster::Options {
    raster::Options {
        scale: how.scale,
        dark: how.dark,
        ground: how.ground,
    }
}

/// How `how` writes byld.
#[must_use]
pub const fn byld_of(how: How) -> byld::Options {
    byld::Options {
        dark: how.dark,
        names: how.names,
        scale: how.scale,
        motion: true,
    }
}

/// `name` as a file's: what no system minds.
#[must_use]
pub fn file_name(name: &str) -> String {
    let clean: String = name
        .trim()
        .chars()
        .map(|c| {
            if c.is_control() || r#"/\:*?"<>|"#.contains(c) {
                '-'
            } else {
                c
            }
        })
        .collect();
    let clean = clean.trim_matches(['.', ' ']);
    if clean.is_empty() {
        "untitled".into()
    } else {
        clean.into()
    }
}

/// Writes every board of `document` into `folder`, a file for each, and says how many.
/// Those of a part of the list go in a folder of its name.
///
/// # Errors
/// When one can't be written.
pub fn every(
    document: &Document,
    how: How,
    folder: &Path,
    evaluator: &mut Evaluator,
) -> Result<usize, String> {
    let mut done = 0;
    for b in &document.boards {
        if how.kind == Kind::Moving && b.motion.steps.len() < 2 {
            continue;
        }
        if how.drop && !body(evaluator, b, &document.family).has_drop() {
            continue;
        }
        let bytes = board(document, b, how, evaluator)?;
        let mut to = folder.to_path_buf();
        if !b.group.is_empty() && how.kind != Kind::Byld {
            to.push(file_name(&b.group));
        }
        let word = if how.kind == Kind::Byld {
            byld::view_name(&b.name)
        } else {
            file_name(&b.name)
        };
        to.push(format!("{word}.{}", how.kind.ending()));
        put(&to, &bytes)?;
        done += 1;
    }
    Ok(done)
}

/// A file that was opened before.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, byard::IntoHostValue)]
pub struct Recent {
    /// Its name.
    pub name: String,
    /// Where it is.
    pub path: String,
    /// The same as a person reads it.
    pub shown: String,
}

/// What Estela keeps between runs, in a folder of its own.
pub struct Shelf {
    folder: PathBuf,
    recent: Mutex<Vec<Recent>>,
    draft: Mutex<Option<Draft>>,
}

impl Shelf {
    /// The one in `folder`.
    #[must_use]
    pub fn at(folder: PathBuf) -> Self {
        // One that is not there or can't be read is an empty one.
        let recent = fs::read_to_string(folder.join("recent.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        Self {
            folder,
            recent: Mutex::new(recent),
            draft: Mutex::default(),
        }
    }

    fn list(&self) -> MutexGuard<'_, Vec<Recent>> {
        self.recent.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The files that were opened before and are still there, the last first.
    #[must_use]
    pub fn recent(&self) -> Vec<Recent> {
        let list = self.list();
        let there = list.iter().filter(|r| Path::new(&r.path).exists());
        there.cloned().collect()
    }

    /// Keeps in mind that `path` was opened.
    pub fn opened(&self, path: &Path) {
        let row = Recent {
            name: stem(path),
            path: path.to_string_lossy().into_owned(),
            shown: shown(path),
        };
        let mut list = self.list();
        list.retain(|r| r.path != row.path);
        list.insert(0, row);
        list.truncate(RECENT);
        self.keep(&list);
    }

    /// Takes `path` off the list.
    pub fn forget(&self, path: &str) {
        let mut list = self.list();
        list.retain(|r| r.path != path);
        self.keep(&list);
    }

    fn keep(&self, list: &[Recent]) {
        if let Ok(text) = serde_json::to_string_pretty(list) {
            // A list that can't be kept is no reason to stop anybody.
            let _ = put(&self.folder.join("recent.json"), text.as_bytes());
        }
    }

    fn owned_draft(&self) -> MutexGuard<'_, Option<Draft>> {
        self.draft.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn drafts(&self) -> Vec<PathBuf> {
        let Ok(entries) = fs::read_dir(&self.folder) else {
            return Vec::new();
        };
        let mut paths: Vec<_> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension().is_some_and(|ext| ext == "estela")
                    && path
                        .file_stem()
                        .and_then(OsStr::to_str)
                        .is_some_and(|stem| stem == "draft" || stem.starts_with("draft-"))
            })
            .collect();
        paths.sort_by_key(|path| {
            std::cmp::Reverse(fs::metadata(path).and_then(|meta| meta.modified()).ok())
        });
        paths
    }

    /// Keeps `document`, which is of `file` when it has one, for when the program ends
    /// before it is saved. Each running instance owns its own draft.
    ///
    /// # Errors
    /// When the disk says no.
    pub fn draft(&self, document: &Document, file: Option<&Path>) -> Result<(), String> {
        let mut owned = self.owned_draft();
        if owned.is_none() {
            *owned = Some(Draft::new(&self.folder)?);
        }
        if let Some(draft) = owned.as_ref() {
            let of = file.map_or(String::new(), |f| f.to_string_lossy().into_owned());
            put(&draft.path.with_extension("of"), of.as_bytes())?;
            put(&draft.path, format::write(document).as_bytes())?;
        }
        Ok(())
    }

    /// Lets go of this instance's draft, since what it had is saved.
    pub fn saved(&self) {
        if let Some(draft) = self.owned_draft().take() {
            let path = draft.path.clone();
            let _ = fs::remove_file(&path);
            let _ = fs::remove_file(path.with_extension("of"));
            drop(draft);
            let _ = fs::remove_file(path.with_extension("lock"));
        }
    }

    /// What was not saved the last time, with its file. Active instances are skipped.
    #[must_use]
    pub fn left(&self) -> Option<(Document, Option<PathBuf>)> {
        let owned = self.owned_draft();
        if let Some(draft) = owned.as_ref() {
            return read_draft(&draft.path);
        }
        self.drafts().iter().find_map(|path| {
            let draft = Draft::claim(path)?;
            read_draft(&draft.path)
        })
    }

    /// Claims an abandoned draft for this instance, keeping it safe until saved.
    #[must_use]
    pub fn recover(&self) -> Option<(Document, Option<PathBuf>)> {
        let mut owned = self.owned_draft();
        if let Some(draft) = owned.as_ref() {
            return read_draft(&draft.path);
        }
        for path in self.drafts() {
            if let Some(draft) = Draft::claim(&path) {
                if let Some(document) = read_draft(&draft.path) {
                    *owned = Some(draft);
                    return Some(document);
                }
            }
        }
        None
    }

    /// Whether there is a draft that can be recovered.
    #[must_use]
    pub fn has_draft(&self) -> bool {
        self.left().is_some()
    }
}

/// The lock remains open while an instance owns a draft. An abandoned lock file
/// can be reused after the operating system releases its lock on process exit.
struct Draft {
    path: PathBuf,
    _lock: fs::File,
}

impl Draft {
    fn new(folder: &Path) -> Result<Self, String> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        fs::create_dir_all(folder).map_err(|e| said(folder, &e))?;
        let time = UNIX_EPOCH.elapsed().unwrap_or_default().as_nanos();
        let serial = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = folder.join(format!(
            "draft-{}-{time}-{serial}.estela",
            std::process::id()
        ));
        let lock_path = path.with_extension("lock");
        let lock = fs::File::options()
            .write(true)
            .create_new(true)
            .open(&lock_path)
            .map_err(|e| said(&lock_path, &e))?;
        lock.try_lock()
            .map_err(|e| format!("{}: {e}", lock_path.display()))?;
        Ok(Self { path, _lock: lock })
    }

    fn claim(path: &Path) -> Option<Self> {
        let lock = fs::File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(path.with_extension("lock"))
            .ok()?;
        lock.try_lock().ok()?;
        Some(Self {
            path: path.to_path_buf(),
            _lock: lock,
        })
    }
}

fn read_draft(path: &Path) -> Option<(Document, Option<PathBuf>)> {
    let text = fs::read_to_string(path).ok()?;
    let (document, _) = format::read(&text).ok()?;
    let of = fs::read_to_string(path.with_extension("of")).unwrap_or_default();
    let file = (!of.is_empty()).then(|| PathBuf::from(of));
    Some((document, file))
}

/// `path` as a person reads it, from their own folder.
#[must_use]
pub fn shown(path: &Path) -> String {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    let rest = home
        .as_deref()
        .and_then(|h: &OsStr| path.strip_prefix(h).ok());
    rest.map_or_else(
        || path.display().to_string(),
        |rest| format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
    )
}
