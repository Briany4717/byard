//! The fonts of a page (RFC-0082 §4). A browser does not let a program read
//! the ones the system has installed, so what stands in for them is a face
//! that came with the program.

use std::sync::{Arc, OnceLock};

use glyphon::FontSystem;
use glyphon::fontdb::{Database, Source};

use super::prepare_system_fonts;

/// The bytes of a font file.
type Face = Arc<dyn AsRef<[u8]> + Send + Sync>;

static FONTS: OnceLock<(String, Database)> = OnceLock::new();

/// Makes `faces` what stands in for the system's fonts: text with no font of
/// its own is drawn in the first, and what a face lacks is looked for in the
/// others. Called once, before any text is measured; without it such text is
/// not drawn.
pub fn set_fonts(faces: impl IntoIterator<Item = Face>) {
    let _ = FONTS.set(prepared(faces));
}

/// The faces given to [`set_fonts`], and the language the browser is set to.
pub(super) fn fonts() -> &'static (String, Database) {
    FONTS.get_or_init(|| prepared([]))
}

fn prepared(faces: impl IntoIterator<Item = Face>) -> (String, Database) {
    let locale = sys_locale::get_locale().unwrap_or_else(|| "en-US".to_string());
    let mut db = Database::new();
    for face in faces {
        for id in db.load_font_source(Source::Binary(face)) {
            super::declare_axis_weights(&mut db, id);
        }
    }
    // No face is called what a sans-serif is by default.
    let first = db.faces().next().and_then(|face| face.families.first());
    if let Some((family, _)) = first {
        let family = String::from(family.as_str());
        db.set_sans_serif_family(family);
    }
    prepare_system_fonts(FontSystem::new_with_locale_and_db(locale, db)).into_locale_and_db()
}
