//! `byard run`: a project with no Rust of its own, run as an app is.

use std::time::Duration;

use byard_cli::Run;
use byard_desktop::Instance;

use crate::App;
use crate::system::Parts;

/// How long an instance that was asked to end has to do it.
const PATIENCE: Duration = Duration::from_secs(5);

/// Runs the project until its last window closes.
///
/// # Errors
///
/// When it does not check, an instance of it is running already, or no window
/// can be opened.
pub fn project(run: Run) -> Result<(), String> {
    let Run {
        entry,
        name,
        replace,
        desktop,
    } = run;
    let mut services = byard_desktop::services();
    if let Some(instance) = only_one(&name, replace)? {
        services = services.of(instance);
    }
    let mut app = App::new(&entry)
        .app_id(name.as_str())
        .title(name.as_str())
        .hot_reload(true);
    app = match desktop {
        Some(scene) => app.with(services.playing(scene)),
        None => app.with(services),
    };
    app.checked = true;
    app.system = Some(Parts::ALL);
    app.runs_as = Some(name);
    app.run().map_err(|e| e.to_string())
}

/// Makes this process the only instance of the project (RFC-0083 §12): two of
/// them are two bars on the screen.
fn only_one(name: &str, replace: bool) -> Result<Option<Instance>, String> {
    let claimed = if replace {
        Instance::replace(name, PATIENCE).map(Ok)
    } else {
        Instance::claim(name)
    };
    match claimed {
        Ok(Ok(instance)) => Ok(Some(instance)),
        Ok(Err(pid)) => Err(format!(
            "`{name}` is running already, as process {pid}: `byard run --replace` ends it and \
             takes its place"
        )),
        Err(e) if replace => Err(format!("`{name}` was not replaced: {e}")),
        Err(e) => {
            // Nobody can be told, and it is no reason not to have a bar.
            eprintln!("byard: this may not be the only `{name}` running: {e}");
            Ok(None)
        }
    }
}
