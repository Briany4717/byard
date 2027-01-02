//! The services as an app takes them (RFC-0083 §2).

use std::sync::Arc;

use byard_core::bridge::contract::Descriptor;
use byard_core::bridge::{Controller, Described as _};
use byard_project::desktop::{self, DesktopConfig};
use byard_project::extension::{Extension, Setup, StandsIn};

use crate::Scene;

/// The desktop's services, for `App::with`. Which of them are made is what
/// `[desktop] services` in the project's `byard.toml` says.
#[must_use]
pub fn services() -> Desktop {
    link();
    Desktop::default()
}

/// Tells this process which services it links, which is what a project's
/// manifest and views are checked against.
///
/// Compiled into its caller, so that a program that only checks projects takes
/// this crate's descriptors and none of its object files: a linker keeps the
/// unwind tables of every function in the ones it reads.
#[inline]
pub fn link() {
    desktop::link(offered());
    #[cfg(feature = "terminal")]
    byard_core::render::registry::announce::<crate::TerminalView>();
    #[cfg(all(unix, feature = "guest"))]
    byard_core::render::registry::announce::<crate::AppView>();
    #[cfg(feature = "video")]
    byard_core::render::registry::announce::<crate::Video>();
}

/// What each service offers, by name. None is made to say it, so a program that
/// checks projects and runs none, as an editor does, links no service.
const OFFERED: &[&Descriptor] = &[
    #[cfg(feature = "apps")]
    crate::Apps::DESCRIPTOR,
    #[cfg(feature = "audio")]
    crate::Audio::DESCRIPTOR,
    #[cfg(feature = "bluetooth")]
    crate::Bluetooth::DESCRIPTOR,
    #[cfg(feature = "clock")]
    crate::Clock::DESCRIPTOR,
    #[cfg(feature = "commands")]
    crate::Commands::DESCRIPTOR,
    #[cfg(feature = "files")]
    crate::Files::DESCRIPTOR,
    #[cfg(feature = "login")]
    crate::Login::DESCRIPTOR,
    #[cfg(feature = "mail")]
    crate::Mail::DESCRIPTOR,
    #[cfg(feature = "media")]
    crate::Media::DESCRIPTOR,
    #[cfg(feature = "network")]
    crate::Network::DESCRIPTOR,
    #[cfg(feature = "notifications")]
    crate::Notifications::DESCRIPTOR,
    #[cfg(feature = "windows")]
    crate::OpenWindows::DESCRIPTOR,
    #[cfg(feature = "power")]
    crate::Power::DESCRIPTOR,
    #[cfg(feature = "processes")]
    crate::Processes::DESCRIPTOR,
    #[cfg(feature = "sockets")]
    crate::Sockets::DESCRIPTOR,
    #[cfg(feature = "windows")]
    crate::Workspaces::DESCRIPTOR,
];

/// What each service this crate was built with offers.
#[must_use]
#[inline]
pub const fn offered() -> &'static [&'static Descriptor] {
    OFFERED
}

/// The service `name` for the app of `setup`, unless this crate was built
/// without it.
#[allow(
    unused_variables,
    unreachable_code,
    reason = "a build with one service uses what that one needs, and with none nothing"
)]
fn make(name: &str, config: &DesktopConfig, setup: &Setup<'_>) -> Option<Arc<dyn Controller>> {
    Some(match name {
        #[cfg(feature = "apps")]
        "Apps" => Arc::new(crate::Apps::new(setup.app_id)),
        #[cfg(feature = "audio")]
        "Audio" => Arc::new(crate::Audio::default()),
        #[cfg(feature = "bluetooth")]
        "Bluetooth" => Arc::new(crate::Bluetooth::default()),
        #[cfg(feature = "clock")]
        "Clock" => Arc::new(crate::Clock::default()),
        #[cfg(feature = "commands")]
        "Commands" => Arc::new(crate::Commands::new(setup.app_id)),
        #[cfg(feature = "files")]
        "Files" => Arc::new(crate::Files::new(config, setup.project)),
        #[cfg(feature = "network")]
        "Network" => Arc::new(crate::Network::default()),
        #[cfg(feature = "notifications")]
        "Notifications" => Arc::new(crate::Notifications::new(
            config.notifications,
            setup.app_id,
        )),
        #[cfg(feature = "login")]
        "Login" => Arc::new(crate::Login),
        #[cfg(feature = "mail")]
        "Mail" => Arc::new(crate::Mail::default()),
        #[cfg(feature = "media")]
        "Media" => Arc::new(crate::Media::new(config)),
        #[cfg(feature = "power")]
        "Power" => Arc::new(crate::Power::new()),
        #[cfg(feature = "processes")]
        "Processes" => Arc::new(crate::Processes::new(config, setup.project)),
        #[cfg(feature = "sockets")]
        "Sockets" => Arc::new(crate::Sockets::new(config, setup.project)),
        #[cfg(feature = "windows")]
        "OpenWindows" => Arc::new(crate::OpenWindows::default()),
        #[cfg(feature = "windows")]
        "Workspaces" => Arc::new(crate::Workspaces::default()),
        _ => return None,
    })
}

/// What [`services`] gives.
#[derive(Default)]
pub struct Desktop {
    #[cfg(feature = "commands")]
    instance: Option<crate::Instance>,
}

#[cfg(feature = "commands")]
impl Desktop {
    /// For a program that has shown already that it is the only instance of
    /// its app.
    #[must_use]
    pub fn of(mut self, instance: crate::Instance) -> Self {
        self.instance = Some(instance);
        self
    }
}

impl Desktop {
    /// For a program that plays `scene`: no service is started, and it answers
    /// for all of them.
    #[must_use]
    pub const fn playing(self, scene: Scene) -> Played {
        Played {
            desktop: self,
            scene,
        }
    }
}

/// What [`Desktop::playing`] gives: a type of its own, so an app that plays no
/// scene does not carry what plays them.
pub struct Played {
    desktop: Desktop,
    scene: Scene,
}

impl Extension for Played {
    #[cfg(feature = "commands")]
    fn answer(&self, app_id: &str, args: &[String]) -> Option<u8> {
        self.desktop.answer(app_id, args)
    }

    fn extend(self: Box<Self>, setup: &mut Setup<'_>) -> Result<(), String> {
        #[cfg(feature = "icons")]
        crate::icons::register();
        #[cfg(feature = "commands")]
        keep(self.desktop.instance);
        let scene = self.scene;
        setup.stand_in(StandsIn {
            who: scene.stand_in(),
            file: scene.file(),
            read_again: Arc::new(move || {
                if let Err(wrong) = scene.read_again() {
                    eprintln!("byard: the scene stays as it was:\n{wrong}");
                }
            }),
        });
        Ok(())
    }
}

impl Extension for Desktop {
    /// `desk --call volume 0.05`.
    #[cfg(feature = "commands")]
    fn answer(&self, app_id: &str, args: &[String]) -> Option<u8> {
        called(args).map(|words| crate::call(app_id, words))
    }

    fn extend(self: Box<Self>, setup: &mut Setup<'_>) -> Result<(), String> {
        #[cfg(feature = "icons")]
        crate::icons::register();
        #[cfg(feature = "commands")]
        let mut instance = self.instance;
        let Some(config) = setup.desktop else {
            #[cfg(feature = "commands")]
            keep(instance);
            return Ok(());
        };
        #[cfg(feature = "terminal")]
        crate::terminal::bring(config, setup);
        #[cfg(all(unix, feature = "guest"))]
        crate::guest::bring(config, setup);
        #[cfg(feature = "video")]
        crate::video::bring(config, setup);
        for name in &config.services {
            // What they start or call comes to the front with one.
            #[cfg(all(any(feature = "apps", feature = "notifications"), target_os = "linux"))]
            if matches!(name.as_str(), "Apps" | "Notifications") {
                byard_core::activation::enable();
            }
            #[cfg(feature = "commands")]
            if name == "Commands"
                && let Some(instance) = instance.take()
            {
                setup.provide(Arc::new(crate::Commands::of(setup.app_id, instance)));
                continue;
            }
            let Some(service) = make(name, config, setup) else {
                return Err(format!(
                    "this program was built without the service `{name}`: turn on its feature of \
                     `byard-desktop`"
                ));
            };
            setup.provide(service);
        }
        #[cfg(feature = "commands")]
        keep(instance);
        Ok(())
    }
}

/// The words of a call, when that is what the arguments of an app are.
#[cfg(feature = "commands")]
fn called(args: &[String]) -> Option<&[String]> {
    let (first, words) = args.split_first()?;
    (first == "--call").then_some(words)
}

/// An app that takes no commands is still the only one of its name for as long
/// as it runs.
#[cfg(feature = "commands")]
fn keep(instance: Option<crate::Instance>) {
    std::mem::forget(instance);
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use byard_project::extension::Parts;

    use super::*;

    #[test]
    fn every_service_that_is_offered_can_be_made() {
        let named: Vec<&str> = offered().iter().map(|service| service.name).collect();
        assert!(named.is_sorted(), "{named:?}");
        let config = DesktopConfig {
            services: named.iter().map(|name| String::from(*name)).collect(),
            ..DesktopConfig::default()
        };
        let mut setup = Setup::new("desk", Path::new("/"), Some(&config));
        Box::new(services()).extend(&mut setup).unwrap();
        let Parts {
            controllers: made,
            stands_in,
            ..
        } = setup.into_parts();
        assert!(stands_in.is_none());
        let made: Vec<&str> = made.iter().map(|service| service.type_name()).collect();
        assert_eq!(made, named);
    }

    #[test]
    fn a_service_nobody_named_is_not_made() {
        for config in [None, Some(&DesktopConfig::default())] {
            let mut setup = Setup::new("desk", Path::new("/"), config);
            Box::new(services()).extend(&mut setup).unwrap();
            assert!(setup.into_parts().controllers.is_empty());
        }
    }

    #[test]
    fn with_a_scene_no_service_is_made_and_it_answers_for_them() {
        let scene = Scene::open(crate::scene::SAMPLE, Path::new("/"), []).unwrap();
        let config = DesktopConfig {
            services: vec!["Clock".into(), "Processes".into()],
            ..DesktopConfig::default()
        };
        let mut setup = Setup::new("desk", Path::new("/"), Some(&config));
        let services = services().playing(scene);
        Box::new(services).extend(&mut setup).unwrap();
        let Parts {
            controllers: made,
            stands_in,
            ..
        } = setup.into_parts();
        assert!(made.is_empty());
        let stands_in = stands_in.unwrap();
        assert!(stands_in.who.controllers().contains(&"Processes"));
        assert_eq!(stands_in.file, None);
    }

    #[cfg(feature = "commands")]
    #[test]
    fn only_a_call_is_answered() {
        let args = |args: &[&str]| args.iter().map(|a| String::from(*a)).collect::<Vec<_>>();
        assert_eq!(called(&[]), None);
        assert_eq!(called(&args(&["https://a.b"])), None);
        assert_eq!(called(&args(&["x", "--call"])), None);
        assert_eq!(called(&args(&["--call"])), Some(&[][..]), "to list them");
        assert_eq!(
            called(&args(&["--call", "x", "1"])),
            Some(&args(&["x", "1"])[..])
        );
    }
}
