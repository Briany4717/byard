//! `App::with`: what an app takes from a crate that is not `byard`.

use std::path::Path;

use byard_project::ProjectError;
use byard_project::desktop::DesktopConfig;
use byard_project::extension::{Extension, Setup};

use crate::{App, ByardError};

impl App {
    /// Gives the app what a crate of its own has for it: the services of the
    /// desktop, for one (RFC-0083 §2).
    ///
    /// ```ignore
    /// byard::App::new("desk").with(byard_desktop::services()).run()
    /// ```
    ///
    /// Which services are made is what `[desktop] services` in the project's
    /// `byard.toml` says. A program started with `--call` as its first
    /// argument, `desk --call volume 0.05`, does not run the app: it asks the
    /// one that is running, prints what it answers, and ends.
    #[must_use]
    pub fn with(mut self, extension: impl Extension + 'static) -> Self {
        self.extensions.push(Box::new(extension));
        self
    }

    /// Ends the process when it was started to ask something of the app and
    /// not to run it.
    pub(crate) fn answer_arguments(&self) {
        if self.extensions.is_empty() {
            return;
        }
        let args: Vec<String> = std::env::args().skip(1).collect();
        let mut answers = self.extensions.iter();
        if let Some(code) = answers.find_map(|e| e.answer(&self.app_id, &args)) {
            std::process::exit(i32::from(code));
        }
    }

    /// Takes the controllers of the app's extensions, for the project that
    /// `program` was read from.
    pub(crate) fn extend(
        &mut self,
        project: &Path,
        desktop: Option<&DesktopConfig>,
    ) -> Result<(), ByardError> {
        for own in &self.provided {
            let name = own.type_name();
            if desktop.is_some_and(|desktop| desktop.services.iter().any(|s| s == name)) {
                let manifest = project.join("byard.toml");
                return Err(ByardError::project(ProjectError::Manifest {
                    path: manifest,
                    line: None,
                    message: format!(
                        "byard.toml: `[desktop] services` names `{name}`, and the app provides a \
                         controller of its own by that name: rename it, or take the service out \
                         of the list"
                    ),
                }));
            }
        }
        let mut setup = Setup::new(&self.app_id, project, desktop);
        for extension in std::mem::take(&mut self.extensions) {
            extension.extend(&mut setup).map_err(ByardError::Platform)?;
        }
        let parts = setup.into_parts();
        self.provided.extend(parts.controllers);
        self.stands_in = parts.stands_in;
        self.shared.join(parts.shared);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use byard_core::bridge::{BoxFuture, Controller, HostValue};

    use super::*;

    /// A controller called `Files`, as an app may have had before there was a
    /// service by that name.
    struct Files;

    impl Controller for Files {
        fn type_name(&self) -> &'static str {
            "Files"
        }

        fn invoke(
            &self,
            _: &str,
            _: Vec<HostValue>,
        ) -> BoxFuture<'static, Result<HostValue, HostValue>> {
            Box::pin(async { Ok(HostValue::Unit) })
        }
    }

    fn desktop(services: &[&str]) -> DesktopConfig {
        DesktopConfig {
            services: services.iter().map(|name| String::from(*name)).collect(),
            ..DesktopConfig::default()
        }
    }

    fn provided(app: &App) -> Vec<&'static str> {
        app.provided.iter().map(|own| own.type_name()).collect()
    }

    #[test]
    fn an_app_has_the_services_its_manifest_names_and_no_other() {
        let mut app = App::new("nowhere").with(byard_desktop::services());
        assert!(provided(&app).is_empty(), "nothing is made before it runs");
        let config = desktop(&["Clock", "Processes"]);
        app.extend(Path::new("/"), Some(&config)).unwrap();
        assert_eq!(provided(&app), ["Clock", "Processes"]);

        let mut none = App::new("nowhere").with(byard_desktop::services());
        none.extend(Path::new("/"), None).unwrap();
        assert_eq!(provided(&none), [""; 0]);
    }

    #[test]
    fn a_controller_of_the_app_cannot_have_the_name_of_a_service_it_uses() {
        let mut app = App::new("nowhere")
            .provide(Files)
            .with(byard_desktop::services());
        app.extend(Path::new("/"), Some(&desktop(&["Clock"])))
            .unwrap();
        assert_eq!(provided(&app), ["Files", "Clock"], "its own is its own");

        let mut app = App::new("nowhere").provide(Files);
        let taken = app.extend(Path::new("/"), Some(&desktop(&["Files"])));
        let said = taken.unwrap_err().to_string();
        assert!(said.contains("names `Files`"), "{said}");
    }

    #[test]
    fn an_app_that_cannot_be_extended_says_why() {
        struct Broken(Arc<str>);
        impl Extension for Broken {
            fn extend(self: Box<Self>, _: &mut Setup<'_>) -> Result<(), String> {
                Err(String::from(&*self.0))
            }
        }
        let mut app = App::new("nowhere").with(Broken("no such thing".into()));
        let said = app.extend(Path::new("/"), None).unwrap_err().to_string();
        assert!(said.contains("no such thing"), "{said}");
    }
}
