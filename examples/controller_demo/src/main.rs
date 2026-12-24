//! The Rust half of a two-layer Byard app (RFC-0028).
//!
//! Run it from the repository root:
//!
//! ```text
//! cargo run -p controller-demo
//! ```
//!
//! Press the button. The view calls a Rust method that deliberately takes half
//! a second, and the window stays responsive the whole time: the spinner text
//! keeps its layout, the window keeps dragging, and the answer appears when it
//! arrives. That responsiveness is the thing being demonstrated, the work runs
//! on the Tokio pool and only its `HostValue` result crosses back to the logic
//! thread.
//!
//! Ask for `""` and the controller returns an `Err`, so the `err` arm runs
//! instead. Both arms are ordinary actions: they write a `var`, and the normal
//! reactive path repaints.

use byard::bridge::HostValue;

/// A greeter that takes its time, standing in for a network round trip.
#[byard::byard_controller]
#[derive(Clone)]
struct Greeter {
    /// Prepended to every greeting, so the view can show that the *controller*
    /// produced the answer and not the view itself.
    prefix: String,
}

#[byard::byard_controller]
impl Greeter {
    /// Greets `name` after a deliberate delay.
    ///
    /// `Err` for an empty name: the point is that a failure has its own arm at
    /// the call site, not that greeting nobody is especially dangerous.
    async fn greet(&self, name: String) -> Result<HostValue, HostValue> {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        if name.trim().is_empty() {
            return Err(HostValue::Record(vec![
                ("kind".into(), HostValue::Str("empty_name".into())),
                ("message".into(), HostValue::Str("type a name first".into())),
            ]));
        }
        Ok(HostValue::Record(vec![
            (
                "text".into(),
                HostValue::Str(format!("{}, {name}!", self.prefix)),
            ),
            (
                "length".into(),
                HostValue::Int(i64::try_from(name.chars().count()).unwrap_or(i64::MAX)),
            ),
        ]))
    }

    /// Counts down from `from` to zero, one value every 150 ms, as a stream.
    ///
    /// A stream is a method that produces values over time instead of one
    /// answer. The view writes `each n => …` for each value and `done => …`
    /// for the end; when the view goes away, this future is dropped and the
    /// `send` below fails.
    #[allow(
        clippy::unused_self,
        reason = "a controller method takes `&self` so that a view can call it"
    )]
    fn countdown(&self, from: i64) -> impl byard::Stream<Item = i64> {
        byard::feed(move |tx| async move {
            for n in (0..=from).rev() {
                if tx.send(n).await.is_err() {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            }
        })
    }
}

/// Where this app's saved data lives (RFC-0029 O5). One constant, read by
/// `App::app_id` and by `byard::data_dir`, so the two cannot disagree.
const APP_ID: &str = "dev.byard.controller-demo";

/// Writes a file beside the app's `Store`.
#[byard::byard_controller]
#[derive(Clone)]
struct Notes;

#[allow(
    clippy::unused_self,
    reason = "a controller method takes `&self` so that a view can call it"
)]
#[byard::byard_controller]
impl Notes {
    /// Writes `text` into the app's data directory and says where. A view
    /// calls it `notes.saveNote(...)`.
    fn save_note(&self, text: String) -> Result<String, String> {
        let dir = byard::data_dir(APP_ID);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let path = dir.join("note.txt");
        std::fs::write(&path, text).map_err(|e| e.to_string())?;
        Ok(path.display().to_string())
    }

    /// Named by hand: the automatic name would be `dataPath`.
    #[byard(rename = "where")]
    fn data_path(&self) -> String {
        byard::data_dir(APP_ID).display().to_string()
    }
}

/// The app: the project in this directory (its `byard.toml` brings the kit
/// the view is dressed in) and the two controllers it asks.
fn app() -> byard::App {
    byard::App::new(env!("CARGO_MANIFEST_DIR"))
        .title("Byard, controller demo")
        // Where this app's persistent state would live (RFC-0029 O5). Set
        // explicitly rather than left to the executable's name, because that
        // is the decision a shipped app should be making on purpose.
        .app_id(APP_ID)
        // A debug build can be inspected by Glowjar or a test, as under
        // `byard dev`; a release build cannot.
        .inspect(cfg!(debug_assertions))
        .provide(Greeter {
            prefix: "Hello".to_string(),
        })
        .provide(Notes)
}

fn main() -> Result<(), byard::ByardError> {
    // `cargo run -p controller-demo -- --shot out.png` draws the app to a PNG
    // instead of opening it, after a second of running.
    let mut args = std::env::args().skip(1);
    if let (Some("--shot"), Some(out)) = (args.next().as_deref(), args.next()) {
        return app().shot(out, &byard::Shot::after(1000));
    }
    app().run()
}

#[cfg(test)]
mod tests {
    /// The whole app, controllers included, drawn without a window: the
    /// project and the kit it depends on are found, the view compiles against
    /// the controllers it injects, and the first frames are drawn.
    #[test]
    fn the_app_starts_and_draws() {
        let out = std::env::temp_dir().join(format!("controller-demo-{}.png", std::process::id()));
        match super::app().shot(&out, &byard::Shot::after(100)) {
            Ok(()) => {}
            Err(e) if e.to_string().contains("no GPU") => {
                eprintln!("no GPU adapter, skipping: {e}");
                return;
            }
            Err(e) => panic!("{e}"),
        }
        let drawn = std::fs::metadata(&out).map_or(0, |m| m.len());
        let _ = std::fs::remove_file(&out);
        assert!(drawn > 0, "a picture was written");
    }
}
