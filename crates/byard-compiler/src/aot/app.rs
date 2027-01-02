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
        if lower.model.windows {
            out.push_str("impl byard_platform::aot::WindowModel for View {\n");
            if lower.model.panels {
                out.push_str("    const HAS_PANELS: bool = true;\n");
            }
            out.push_str(WINDOW_MODEL);
        }
        if lower.calls.own.is_none() {
            out.push_str(if lower.model.windows {
                WINDOWS_MAIN
            } else {
                MAIN
            });
        }
    }
}

const MAIN: &str = "
fn main() -> Result<(), Box<dyn std::error::Error>> {
    APP.run(View::with_clock(byard_platform::aot::local_now), services())?;
    Ok(())
}
";
const WINDOW_MODEL: &str = r"
    fn roots(&self, mut visit: impl FnMut(usize, byard_platform::aot::SurfaceSpec)) {
        use byard_platform::aot::{SurfaceSpec,Titlebar};
        self.windows(|window| {
            let mut spec = if let Some((edges,reserve,margins))=window.panel {
                byard_platform::aot::panel_spec(window.title,edges,reserve,margins)
            } else { SurfaceSpec::window(if window.explicit_title {window.title} else {APP.title.to_owned()}) };
            if let Some(layer)=&mut spec.layer {layer.screen=window.screen;}
            if let Some(name) = window.name {name.clone_into(&mut spec.name);}
            spec.size = window.size;
            spec.position = window.position;
            spec.min_size = window.min_size;
            spec.max_size = window.max_size;
            spec.transparent = window.transparent;
            spec.resizable = window.resizable;
            spec.decorations = window.decorations;
            spec.titlebar_buttons_offset = window.titlebar_buttons_offset;
            spec.titlebar = if window.hidden {Titlebar::Hidden} else {Titlebar::Visible};
            spec.handles_close = window.handles_close;
            visit(window.key, spec);
        });
    }
    fn outputs(&mut self, screens:&[byard_platform::aot::ScreenInfo])->Option<byard_platform::aot::Update> {
        self.set_screens(screens.iter().map(|s|(s.name.to_owned(),s.description.to_owned(),[s.x,s.y,s.width,s.height,s.scale].map(f64::from)))).map(|u|byard_platform::aot::Update{changed:u.changed,overflow:u.overflow})
    }
    fn select(&mut self, key: usize) { self.select_window(key); }
}

/// The shared model for all declared windows.
pub fn program() -> byard_platform::aot::SharedProgram<View> {
    byard_platform::aot::SharedProgram::new(View::with_clock(byard_platform::aot::local_now))
}
";

const WINDOWS_MAIN: &str = r"
fn main() -> Result<(), Box<dyn std::error::Error>> {
    APP.run_windows(program(), services())?;
    Ok(())
}
";
