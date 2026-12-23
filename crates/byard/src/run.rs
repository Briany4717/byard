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
    let mut services = byard_desktop::services();
    if let Some(instance) = only_one(&run)? {
        services = services.of(instance);
    }
    let mut app = App::new(&run.entry)
        .app_id(run.name.as_str())
        .title(run.name.as_str())
        .hot_reload(true)
        .with(services);
    app.checked = true;
    app.system = Some(Parts::ALL);
    app.runs_as = Some(run.name);
    app.run().map_err(|e| e.to_string())
}

/// Makes this process the only instance of the project (RFC-0083 §12): two of
/// them are two bars on the screen.
fn only_one(run: &Run) -> Result<Option<Instance>, String> {
    let claimed = if run.replace {
        Instance::replace(&run.name, PATIENCE).map(Ok)
    } else {
        Instance::claim(&run.name)
    };
    match claimed {
        Ok(Ok(instance)) => Ok(Some(instance)),
        Ok(Err(pid)) => Err(format!(
            "`{}` is running already, as process {pid}: `byard run --replace` ends it and takes \
             its place",
            run.name
        )),
        Err(e) if run.replace => Err(format!("`{}` was not replaced: {e}", run.name)),
        Err(e) => {
            // Nobody can be told, and it is no reason not to have a bar.
            eprintln!(
                "byard: this may not be the only `{}` running: {e}",
                run.name
            );
            Ok(None)
        }
    }
}
