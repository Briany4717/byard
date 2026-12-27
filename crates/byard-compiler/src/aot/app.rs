//! What goes round a compiled view to make it an app: its window, and the services
//! of Byard's own that it asks for.
use super::Lower;
use std::fmt::Write as _;

/// What `byard.toml` says of the app a program is.
#[derive(Clone, Copy, Debug, Default)]
pub struct App<'a> {
    /// What its window says at its top.
    pub title: &'a str,
    /// `[bundle] id`, or empty when there is none.
    pub id: &'a str,
    /// The picture of its window, a PNG or a JPEG, or empty.
    pub icon: &'a [u8],
    /// `[http] base_url`.
    pub base_url: Option<&'a str>,
    /// `[http.hosts]`.
    pub hosts: &'a [(String, String)],
    /// `[system] open_schemes`.
    pub open_schemes: &'a [String],
}

/// `bytes` as a literal.
pub(super) fn literal(bytes: &[u8], out: &mut String) {
    out.push_str("b\"");
    for &byte in bytes {
        match byte {
            b' '..=b'~' if !matches!(byte, b'"' | b'\\') => out.push(char::from(byte)),
            _ => {
                let _ = write!(out, "\\x{byte:02x}");
            }
        }
    }
    out.push('"');
}

impl App<'_> {
    /// Writes `APP` and `services`, and a `main` when nothing else has to be given to
    /// the view.
    pub(super) fn emit(&self, lower: &Lower<'_>, out: &mut String) {
        let _ = write!(
            out,
            "/// The window of this app, from the project's `byard.toml`.\n#[allow(dead_code)]\npub const APP: byard_platform::aot::App = byard_platform::aot::App {{ title: {:?}, id: {:?}, size: (1280, 720), icon: ",
            self.title, self.id,
        );
        literal(self.icon, out);
        out.push_str(
            " };\n\n/// The services of Byard's own that the view asks for.\n#[allow(dead_code)]\npub fn services() -> byard_platform::aot::ControllerRegistry {\n    #[allow(unused_mut)]\n    let mut registry = byard_platform::aot::ControllerRegistry::new();\n",
        );
        for name in lower.calls.services() {
            let _ = write!(
                out,
                "    registry.insert(std::sync::Arc::new(byard_platform::aot::services::{name}"
            );
            match name {
                "Store" => out.push_str("::for_app(&APP.data_name())"),
                "Http" => {
                    let _ = write!(
                        out,
                        "::with_base_url({:?})",
                        self.base_url.unwrap_or_default()
                    );
                    for (name, origin) in self.hosts {
                        let _ = write!(out, ".with_host({name:?}, {origin:?})");
                    }
                }
                "System" if self.open_schemes.is_empty() => out.push_str("::new()"),
                "System" => {
                    let _ = write!(
                        out,
                        "::new().with_open_schemes({:?}.map(str::to_owned))",
                        self.open_schemes
                    );
                }
                _ => {}
            }
            out.push_str("));\n");
        }
        out.push_str("    registry\n}\n");
        if lower.calls.own.is_none() {
            out.push_str(MAIN);
        }
    }
}

const MAIN: &str = "
fn main() -> Result<(), Box<dyn std::error::Error>> {
    APP.run(View::with_clock(byard_platform::aot::local_now), services())?;
    Ok(())
}
";
