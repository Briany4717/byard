//! A source written in the page, made into what a page runs (RFC-0082 §10).
//!
//! It goes through the steps of `byard check` and comes out as the bundle
//! `byard build --web` would write, so there is one way to run a program and
//! what the page says of a mistake is what the command says.

#[cfg(target_family = "wasm")]
use std::sync::Arc;

use byard_compiler::check::check_program;
use byard_compiler::diagnostics::{Style, render};
use byard_compiler::edition::Edition;
use byard_compiler::interp::theme::Theme;
use byard_compiler::resolve::{PackageProvider, SourceFile, resolve_program_in};
use byard_compiler::surfaces::surface_shape;
use byard_compiler::wire::Views;

use crate::bundle::{Bundle, BundleError, Sources};

/// The face of a program that declares none: every one written in a page.
const FACE: &[u8] = include_bytes!("../../byard-cli/examples/assets/fonts/Manrope-Variable.ttf");

/// What the programs of the playground keep things under.
const ID: &str = "dev.byard.playground";

/// A source that was checked.
#[derive(Debug)]
pub struct Compiled {
    /// The program, if it has no error.
    pub bundle: Option<Bundle>,
    /// What `byard check` says of it: nothing when there is nothing wrong.
    pub said: String,
}

/// A file on its own has no `byard.toml` to name a package in.
struct NoPackages;

impl PackageProvider for NoPackages {
    fn package_files(&mut self, _: &str, _: &str) -> Result<Vec<SourceFile>, String> {
        Err("the playground has no packages".to_string())
    }
}

/// A program with nothing in it: the built-in theme and the face above.
fn plain() -> Bundle {
    Bundle {
        id: ID.to_string(),
        theme: Theme::byard_base(),
        face: Some(FACE.into()),
        ..Bundle::default()
    }
}

/// Checks `source`, the whole of a `main.byd` written in `edition`. The
/// program takes its theme, its fonts and its `[http]` from the bundle in
/// `like`, or goes without.
///
/// # Errors
///
/// When `like` is not a bundle this version can read.
pub fn compile(
    source: String,
    edition: Edition,
    like: Option<&[u8]>,
) -> Result<Compiled, BundleError> {
    let dressed = || like.map_or_else(|| Ok(plain()), Bundle::from_bytes);
    let base = dressed()?;
    // Checking lays text out, so it needs the fonts too.
    #[cfg(target_family = "wasm")]
    byard_core::text::set_page_fonts(base.faces().map(|face| Arc::new(Arc::clone(face)) as _));
    let program = resolve_program_in(
        vec![SourceFile {
            name: "main.byd".to_string(),
            source,
        }],
        &mut NoPackages,
        edition,
    );
    let found = check_program(&program, dressed()?.theme);
    let mut said = render(&found, &program.source_map, Style::PLAIN);
    let mut runs = found.iter().all(byard_compiler::CompileError::is_warning);
    if runs && surface_shape(&program.views).is_multi() {
        runs = false;
        said = "this program writes its own windows, and a page is one: `byard dev` runs it"
            .to_string();
    }
    let bundle = runs.then(|| Bundle {
        sources: Sources::new(&program.source_map),
        views: Views(program.views),
        ..base
    });
    Ok(Compiled { bundle, said })
}

#[cfg(target_family = "wasm")]
mod page {
    use byard_compiler::edition::Edition;
    use wasm_bindgen::JsError;
    use wasm_bindgen::prelude::wasm_bindgen;

    /// What came of a source: the bytes to run, or why there are none.
    #[wasm_bindgen]
    #[derive(Debug)]
    pub struct Checked {
        bundle: Option<Vec<u8>>,
        said: String,
    }

    #[wasm_bindgen]
    impl Checked {
        /// The program, for `run` or `replace`, if it has no error. Given once.
        pub fn bundle(&mut self) -> Option<Vec<u8>> {
            self.bundle.take()
        }

        /// What `byard check` says of the source.
        pub fn said(&mut self) -> String {
            std::mem::take(&mut self.said)
        }
    }

    /// Checks `source`, written in the newest edition, dressed as the bundle
    /// in `like` is.
    ///
    /// # Errors
    ///
    /// When `like` is not a bundle this module can read.
    #[wasm_bindgen]
    // What a page passes arrives as a value of its own.
    #[allow(clippy::needless_pass_by_value)]
    pub fn compile(source: String, like: Option<Vec<u8>>) -> Result<Checked, JsError> {
        crate::page::report_panics();
        let compiled = super::compile(source, Edition::LATEST, like.as_deref())?;
        Ok(Checked {
            bundle: compiled.bundle.map(|bundle| bundle.to_bytes()),
            said: compiled.said,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compiled(source: &str) -> Compiled {
        compile(source.to_string(), Edition::LATEST, None).unwrap()
    }

    #[test]
    fn a_source_is_dressed_as_the_bundle_it_is_given() {
        let mut theme = Theme::byard_base();
        theme.set_color("light", "ember", 0x00AB_1234);
        let like = Bundle {
            id: "dev.byard.dress".to_string(),
            theme,
            ..Bundle::default()
        };
        let source =
            "View Main() {\n    inject Theme as t\n    Text(\"hi\") #[color: t.ember]\n}\n";
        assert!(compiled(source).bundle.is_none());

        let made = compile(source.to_string(), Edition::LATEST, Some(&like.to_bytes())).unwrap();
        assert_eq!(made.said, "");
        let bundle = made.bundle.unwrap();
        assert_eq!(bundle.id, "dev.byard.dress");
        assert_eq!(bundle.theme.color("ember", false), Some(0x00AB_1234));

        let wrong = compile(source.to_string(), Edition::LATEST, Some(b"a page"));
        assert_eq!(wrong.unwrap_err(), BundleError::NotABundle);
    }

    #[test]
    fn a_source_with_no_error_is_a_program() {
        let made = compiled("View Main() {\n    Text(\"hi\")\n}\n");
        assert_eq!(made.said, "");
        let bundle = made.bundle.unwrap();
        assert_eq!(bundle.views.0[0].name.as_str(), "Main");
        assert_eq!(bundle.faces().count(), 1);
    }

    #[test]
    fn a_mistake_is_told_as_the_command_tells_it() {
        let made = compiled("View Main() {\n    Text(\"hi\") #[colour: #101114]\n}\n");
        assert!(made.bundle.is_none());
        let said = made.said;
        assert!(
            said.starts_with("main.byd:2:18: error[UnknownAttribute]"),
            "{said}"
        );
        assert!(said.contains("^^^^^^"), "{said}");
    }

    #[test]
    fn a_program_of_windows_is_left_to_the_desktop() {
        let made = compiled(
            "View Main() {\n    Window #[title: \"a\"] { Text(\"a\") }\n    \
             Window #[title: \"b\"] { Text(\"b\") }\n}\n",
        );
        assert!(made.bundle.is_none());
        assert!(made.said.contains("byard dev"), "{}", made.said);
    }
}
