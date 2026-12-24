//! The fonts installed on this machine (RFC-0034): scanned once per process,
//! or read back from the index an earlier process left (RFC-0076 Phase 1).

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::OnceLock;

use byard_shared::font_index::{DirFingerprint, FontIndex, FontStyleTag, IndexedFace};
use glyphon::FontSystem;
use glyphon::fontdb::{self, Database};

use super::prepare_system_fonts;

/// The system's fonts and locale, scanned and prepared once per process, or
/// reconstructed from the validated binary `FontIndex` cache (RFC-0076 Phase 1).
pub(super) fn fonts() -> &'static (String, Database) {
    static FONTS: OnceLock<(String, Database)> = OnceLock::new();
    FONTS.get_or_init(|| {
        let locale = sys_locale::get_locale().unwrap_or_else(|| "en-US".to_string());
        if std::env::var_os("BYARD_DISABLE_FONT_CACHE").is_none()
            && let Some(index) = FontIndex::load_default()
            && index.locale == locale
            && !index.dirs.is_empty()
            && font_directories(&index.faces) == index.dirs
            && !index.faces.is_empty()
            && let Some(db) = reconstruct_font_db(&index)
        {
            return (index.locale, db);
        }

        let (locale, db) = prepare_system_fonts(FontSystem::new()).into_locale_and_db();
        if std::env::var_os("BYARD_DISABLE_FONT_CACHE").is_none() {
            let Some(index) = capture_font_index(&locale, &db) else {
                return (locale, db);
            };
            if !index.faces.is_empty() {
                let _ = index.save_default();
            }
        }
        (locale, db)
    })
}

/// Snapshot the directories searched by fontdb, including directories which
/// currently contain no faces. Existing face parents also cover custom locations.
fn font_directories(faces: &[IndexedFace]) -> Vec<DirFingerprint> {
    let mut roots = Vec::<PathBuf>::new();
    #[cfg(target_os = "macos")]
    {
        roots.extend(
            [
                "/Library/Fonts",
                "/System/Library/Fonts",
                "/Network/Library/Fonts",
            ]
            .map(PathBuf::from),
        );
        if let Some(home) = std::env::var_os("HOME") {
            roots.push(PathBuf::from(home).join("Library/Fonts"));
        }
        if let Ok(assets) = std::fs::read_dir("/System/Library/AssetsV2") {
            roots.extend(
                assets
                    .filter_map(Result::ok)
                    .filter(|entry| {
                        entry
                            .file_name()
                            .to_string_lossy()
                            .starts_with("com_apple_MobileAsset_Font")
                    })
                    .map(|entry| entry.path()),
            );
        }
    }
    #[cfg(target_os = "windows")]
    {
        roots.push(
            std::env::var_os("SYSTEMROOT")
                .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from)
                .join("Fonts"),
        );
        if let Some(home) = std::env::var_os("USERPROFILE") {
            let home = PathBuf::from(home);
            roots.push(home.join("AppData/Local/Microsoft/Windows/Fonts"));
            roots.push(home.join("AppData/Roaming/Microsoft/Windows/Fonts"));
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        roots.extend(
            ["/usr/share/fonts", "/usr/local/share/fonts", "/etc/fonts"].map(PathBuf::from),
        );
        if let Some(home) = std::env::var_os("HOME") {
            let home = PathBuf::from(home);
            roots.push(home.join(".fonts"));
            roots.push(home.join(".local/share/fonts"));
            roots.push(home.join(".config/fontconfig"));
        }
        if let Some(path) = std::env::var_os("XDG_DATA_HOME") {
            roots.push(PathBuf::from(path).join("fonts"));
        }
        if let Some(path) = std::env::var_os("XDG_CONFIG_HOME") {
            roots.push(PathBuf::from(path).join("fontconfig"));
        }
        if let Some(path) = std::env::var_os("FONTCONFIG_FILE")
            && let Some(parent) = std::path::Path::new(&path).parent()
        {
            roots.push(parent.to_path_buf());
        }
        if let Some(path) = std::env::var_os("FONTCONFIG_PATH") {
            roots.extend(std::env::split_paths(&path));
        }
    }
    let mut pending = roots;
    let mut seen = BTreeSet::new();
    while let Some(path) = pending.pop() {
        if !path.is_dir() || !seen.insert(path.clone()) {
            continue;
        }
        if let Ok(entries) = std::fs::read_dir(&path) {
            for entry in entries.filter_map(Result::ok) {
                // Do not follow directory symlinks into cycles.
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    pending.push(entry.path());
                }
            }
        }
    }
    for face in faces {
        if let Some(parent) = face.path.parent() {
            seen.insert(parent.to_path_buf());
        }
    }
    seen.iter()
        .filter_map(|path| DirFingerprint::capture(path))
        .collect()
}

// OpenType Windows IDs in ttf-parser 0.25 Language discriminant order.
// Name::language performs the inverse conversion. The decoder checks the
// round trip so an incompatible parser change cannot silently alter a face.
#[rustfmt::skip]
const LANGUAGE_IDS: [u16; 206] = [
    0x0000, 0x0436, 0x041C, 0x0484, 0x045E, 0x1401, 0x3C01, 0x0C01, 0x0801, 0x2C01, 0x3401, 0x3001,
    0x1001, 0x1801, 0x2001, 0x4001, 0x0401, 0x2801, 0x1C01, 0x3801, 0x2401, 0x042B, 0x044D, 0x082C,
    0x042C, 0x046D, 0x042D, 0x0423, 0x0845, 0x0445, 0x201A, 0x141A, 0x047E, 0x0402, 0x0403, 0x0C04,
    0x1404, 0x0804, 0x1004, 0x0404, 0x0483, 0x041A, 0x101A, 0x0405, 0x0406, 0x048C, 0x0465, 0x0813,
    0x0413, 0x0C09, 0x2809, 0x1009, 0x2409, 0x4009, 0x1809, 0x2009, 0x4409, 0x1409, 0x3409, 0x4809,
    0x1C09, 0x2C09, 0x0809, 0x0409, 0x3009, 0x0425, 0x0438, 0x0464, 0x040B, 0x080C, 0x0C0C, 0x040C,
    0x140c, 0x180C, 0x100C, 0x0462, 0x0456, 0x0437, 0x0C07, 0x0407, 0x1407, 0x1007, 0x0807, 0x0408,
    0x046F, 0x0447, 0x0468, 0x040D, 0x0439, 0x040E, 0x040F, 0x0470, 0x0421, 0x045D, 0x085D, 0x083C,
    0x0434, 0x0435, 0x0410, 0x0810, 0x0411, 0x044B, 0x043F, 0x0453, 0x0486, 0x0487, 0x0441, 0x0457,
    0x0412, 0x0440, 0x0454, 0x0426, 0x0427, 0x082E, 0x046E, 0x042F, 0x083E, 0x043E, 0x044C, 0x043A,
    0x0481, 0x047A, 0x044E, 0x047C, 0x0450, 0x0850, 0x0461, 0x0414, 0x0814, 0x0482, 0x0448, 0x0463,
    0x0415, 0x0416, 0x0816, 0x0446, 0x046B, 0x086B, 0x0C6B, 0x0418, 0x0417, 0x0419, 0x243B, 0x103B,
    0x143B, 0x0C3B, 0x043B, 0x083B, 0x203B, 0x183B, 0x1C3B, 0x044F, 0x1C1A, 0x0C1A, 0x181A, 0x081A,
    0x046C, 0x0432, 0x045B, 0x041B, 0x0424, 0x2C0A, 0x400A, 0x340A, 0x240A, 0x140A, 0x1C0A, 0x300A,
    0x440A, 0x100A, 0x480A, 0x080A, 0x4C0A, 0x180A, 0x3C0A, 0x280A, 0x500A, 0x0C0A, 0x040A, 0x540A,
    0x380A, 0x200A, 0x081D, 0x041D, 0x045A, 0x0428, 0x085F, 0x0449, 0x0444, 0x044A, 0x041E, 0x0451,
    0x041F, 0x0442, 0x0480, 0x0422, 0x042E, 0x0420, 0x0843, 0x0443, 0x042A, 0x0452, 0x0488, 0x0485,
    0x0478, 0x046A,
];

pub(super) fn capture_font_index(locale: &str, db: &Database) -> Option<FontIndex> {
    let mut faces = Vec::new();
    for face in db.faces() {
        let path = match &face.source {
            fontdb::Source::File(p) | fontdb::Source::SharedFile(p, _) => p.clone(),
            fontdb::Source::Binary(_) => return None,
        };
        let style = match face.style {
            fontdb::Style::Normal => FontStyleTag::Normal,
            fontdb::Style::Italic => FontStyleTag::Italic,
            fontdb::Style::Oblique => FontStyleTag::Oblique,
        };
        let families = face
            .families
            .iter()
            .map(|(name, lang)| Some((name.clone(), *LANGUAGE_IDS.get(*lang as usize)?)))
            .collect::<Option<_>>()?;
        faces.push(IndexedFace {
            path,
            face_index: face.index,
            post_script_name: face.post_script_name.clone(),
            families,
            style,
            weight: face.weight.0,
            stretch: face.stretch.to_number(),
            monospaced: face.monospaced,
        });
    }

    let dirs = font_directories(&faces);
    let generic_families = [
        fontdb::Family::Serif,
        fontdb::Family::SansSerif,
        fontdb::Family::Cursive,
        fontdb::Family::Fantasy,
        fontdb::Family::Monospace,
    ]
    .map(|family| db.family_name(&family).to_string());

    Some(FontIndex {
        locale: locale.to_string(),
        generic_families,
        dirs,
        faces,
    })
}

pub(super) fn reconstruct_font_db(index: &FontIndex) -> Option<Database> {
    let mut db = Database::new();
    for face in &index.faces {
        let style = match face.style {
            FontStyleTag::Normal => fontdb::Style::Normal,
            FontStyleTag::Italic => fontdb::Style::Italic,
            FontStyleTag::Oblique => fontdb::Style::Oblique,
        };
        let stretch = match face.stretch {
            1 => fontdb::Stretch::UltraCondensed,
            2 => fontdb::Stretch::ExtraCondensed,
            3 => fontdb::Stretch::Condensed,
            4 => fontdb::Stretch::SemiCondensed,
            6 => fontdb::Stretch::SemiExpanded,
            7 => fontdb::Stretch::Expanded,
            8 => fontdb::Stretch::ExtraExpanded,
            9 => fontdb::Stretch::UltraExpanded,
            _ => fontdb::Stretch::Normal,
        };
        let families = face
            .families
            .iter()
            .map(|(name, id)| {
                let lang = ttf_parser::name::Name {
                    platform_id: ttf_parser::PlatformId::Windows,
                    encoding_id: 1,
                    language_id: *id,
                    name_id: 0,
                    name: &[],
                }
                .language();
                if LANGUAGE_IDS.get(lang as usize) != Some(id) {
                    return None;
                }
                Some((name.clone(), lang))
            })
            .collect::<Option<Vec<_>>>()?;
        db.push_face_info(fontdb::FaceInfo {
            id: fontdb::ID::dummy(),
            source: fontdb::Source::File(face.path.clone()),
            index: face.face_index,
            families,
            post_script_name: face.post_script_name.clone(),
            style,
            weight: fontdb::Weight(face.weight),
            stretch,
            monospaced: face.monospaced,
        });
    }
    let [serif, sans, cursive, fantasy, mono] = &index.generic_families;
    db.set_serif_family(serif.clone());
    db.set_sans_serif_family(sans.clone());
    db.set_cursive_family(cursive.clone());
    db.set_fantasy_family(fantasy.clone());
    db.set_monospace_family(mono.clone());
    Some(db)
}
