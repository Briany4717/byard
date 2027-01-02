//! `byard run`: a project with no Rust of its own, run as an app is.

use std::time::Duration;

use byard::App;
use byard_cli::Run;
use byard_desktop::Instance;

/// How long an instance that was asked to end has to do it.
const PATIENCE: Duration = Duration::from_secs(5);

/// Runs the project until its last window closes.
///
/// # Errors
///
/// When it does not check, an instance of it is running already, or no window
/// can be opened.
pub(crate) fn project(run: Run) -> Result<(), String> {
    let Run {
        entry,
        name,
        replace,
        desktop,
    } = run;
    let mut services = byard_desktop::services();
    // In panels there may be several of one project.
    if !byard::is_inside()
        && let Some(instance) = only_one(&name, replace)?
    {
        services = services.of(instance);
    }
    let app = App::new(&entry).hot_reload(true).of_project(name);
    let app = match desktop {
        Some(scene) => app.with(services.playing(scene)),
        None => app.with(services),
    };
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
