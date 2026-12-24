//! The system's settings a program follows on Linux: light or dark, for
//! `scheme = "system"` (RFC-0071 §5), and whether to move less.
//!
//! winit reads neither here, on Wayland or on X11. The desktop's settings portal
//! has both, as `color-scheme` and `reduced-motion` of
//! `org.freedesktop.appearance`, and says when they change, so it is asked over
//! the program's own connection to the session bus (RFC-0083 §10). The task that
//! asks runs on the pool of the program's controllers and sleeps until the
//! portal speaks: no process, no thread and no wake while nothing changes.

use std::future::Future;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

use byard_core::bridge::BoxFuture;
use byard_core::platform::PlatformHost;
use byard_core::relay::FrameWaker;
use byard_dbus::{Connection, Error, Event, Message, PATIENCE, RETRIES, Rule, Value};

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const SETTINGS: &str = "org.freedesktop.portal.Settings";
const APPEARANCE: &str = "org.freedesktop.appearance";
const COLOR_SCHEME: &str = "color-scheme";
const REDUCED_MOTION: &str = "reduced-motion";
/// Where a desktop whose portal is older than `reduced-motion` keeps the same
/// answer, the other way round.
const INTERFACE: &str = "org.gnome.desktop.interface";
const ANIMATIONS: &str = "enable-animations";

/// One setting, and what it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Setting {
    Dark(bool),
    ReducedMotion(bool),
}

/// Whether the portal's `value` asks for dark, or for less motion: 1 does. 0
/// says nothing, 2 asks for light, and any other is to be taken for 0.
fn asks(value: &Value) -> bool {
    value.as_int() == Some(1)
}

/// What the portal has said and the program has not been told.
pub(crate) struct SystemSettings(Receiver<Setting>);

impl SystemSettings {
    /// Gives `host` the work of following the settings, which calls `waker`
    /// each time there is something to [`tell`](Self::tell).
    ///
    /// Called as early as a backend can: the answer then comes while the
    /// graphics are being started, and the first frame has it.
    pub(crate) fn follow<H: PlatformHost + ?Sized>(host: &mut H, waker: FrameWaker) -> Self {
        let (work, settings) = Self::work(waker);
        host.follow_system_settings(work);
        settings
    }

    /// Apart from [`follow`](Self::follow), which is compiled once for each
    /// kind of host: the work is the same for all.
    fn work(waker: FrameWaker) -> (BoxFuture<'static, ()>, Self) {
        let (said, heard) = channel();
        let work = follow(byard_dbus::session, move |setting| {
            if said.send(setting).is_ok() {
                waker();
            }
        });
        (Box::pin(work), Self(heard))
    }

    /// Tells `host` what the portal has said since the last time.
    pub(crate) fn tell<H: PlatformHost + ?Sized>(&self, host: &mut H) {
        let (mut dark, mut reduced) = (None, None);
        for setting in self.0.try_iter() {
            match setting {
                Setting::Dark(is) => dark = Some(is),
                Setting::ReducedMotion(is) => reduced = Some(is),
            }
        }
        if let Some(dark) = dark {
            host.on_system_scheme(dark);
        }
        if let Some(reduced) = reduced {
            host.on_reduced_motion(reduced);
        }
    }
}

/// Follows the settings on the bus that `open` finds, and says each new value.
/// A bus that goes is looked for again a few times; without one there is
/// nobody to ask.
async fn follow<F, B>(open: F, mut say: impl FnMut(Setting) + Send)
where
    F: Fn() -> B + Send,
    B: Future<Output = Result<Arc<Connection>, Error>> + Send,
{
    let (mut scheme, mut motion) = (None, None);
    let mut say = |setting| {
        let last = match setting {
            Setting::Dark(_) => &mut scheme,
            Setting::ReducedMotion(_) => &mut motion,
        };
        if last.replace(setting) != Some(setting) {
            say(setting);
        }
    };
    let mut retries = RETRIES.iter();
    loop {
        if let Ok(bus) = open().await {
            if follow_on(&bus, &mut say).await {
                retries = RETRIES.iter();
            }
        }
        let Some(&wait) = retries.next() else {
            return;
        };
        tokio::time::sleep(wait).await;
    }
}

/// Follows the settings until `bus` ends. Says whether anything was heard.
async fn follow_on(bus: &Arc<Connection>, say: &mut (impl FnMut(Setting) + Send)) -> bool {
    let Ok(mut changes) = bus.subscribe(
        Rule::new(SETTINGS, "SettingChanged")
            .sender(PORTAL)
            .path(PORTAL_PATH)
            .first(APPEARANCE),
    ) else {
        return false;
    };
    let mut heard = false;
    // Who answered last: a portal that has just been asked is not asked again
    // because it has started.
    let mut answered = None;
    while let Ok(event) = changes.next().await {
        let ask = match event {
            // Asking starts a portal that is not running, which is done once.
            // One that ends later is not started again: it was somebody's
            // choice, or it will be started by who needs it.
            Event::Owner(None) => !heard,
            Event::Owner(Some(owner)) => answered.as_deref() != Some(&*owner),
            Event::Missed => true,
            Event::Signal(signal) => {
                if let [_, key, value] = &signal.body[..] {
                    match key.as_str() {
                        Some(COLOR_SCHEME) => say(Setting::Dark(asks(value))),
                        Some(REDUCED_MOTION) => say(Setting::ReducedMotion(asks(value))),
                        _ => {}
                    }
                }
                false
            }
        };
        heard = true;
        if ask {
            if let Some((scheme, portal)) = read(bus, APPEARANCE, COLOR_SCHEME).await {
                answered = portal;
                say(Setting::Dark(asks(&scheme)));
            }
            if let Some((reduced, portal)) = read_motion(bus).await {
                answered = portal;
                say(Setting::ReducedMotion(reduced));
            }
        }
    }
    heard
}

/// Whether the desktop asks for less motion now, and which connection said so.
async fn read_motion(bus: &Connection) -> Option<(bool, Option<String>)> {
    if let Some((value, portal)) = read(bus, APPEARANCE, REDUCED_MOTION).await {
        return Some((asks(&value), portal));
    }
    let (moves, portal) = read(bus, INTERFACE, ANIMATIONS).await?;
    Some((!moves.as_bool()?, portal))
}

/// A setting now, and which connection said so. `None` when there is no
/// portal, or the desktop has no such setting: the program stays as it is.
async fn read(bus: &Connection, namespace: &str, key: &str) -> Option<(Value, Option<String>)> {
    let question = Message::call(PORTAL, PORTAL_PATH, SETTINGS, "Read")
        .arg(namespace)
        .arg(key);
    let answer = bus.call_within(question, PATIENCE).await.ok()?;
    let value = answer.body.into_iter().next()?;
    Some((value, answer.sender))
}

#[cfg(test)]
mod tests {
    use super::*;
    use byard_dbus::testing::PrivateBus;
    use byard_dbus::{Ask, Fault, OwnedName, Ownership, Served};
    use std::sync::atomic::{AtomicU32, Ordering};
    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

    /// A portal on a connection of its own, and how often it was asked.
    struct Portal {
        bus: Arc<Connection>,
        scheme: Arc<AtomicU32>,
        motion: Arc<AtomicU32>,
        asked: Arc<AtomicU32>,
        _served: Served,
        _name: OwnedName,
    }

    impl Portal {
        async fn start(address: &str, scheme: u32) -> Self {
            let bus = Connection::open(address).await.unwrap();
            let scheme = Arc::new(AtomicU32::new(scheme));
            let motion = Arc::new(AtomicU32::new(0));
            let asked = Arc::new(AtomicU32::new(0));
            let (now, less, count) = (Arc::clone(&scheme), Arc::clone(&motion), Arc::clone(&asked));
            let served = bus
                .serve(PORTAL_PATH, SETTINGS, "", move |request| {
                    let Ask::Method("Read", arguments) = request.ask else {
                        return Err(Fault::unknown());
                    };
                    assert_eq!(arguments[0], APPEARANCE.into());
                    let setting = if arguments[1].as_str() == Some(COLOR_SCHEME) {
                        count.fetch_add(1, Ordering::Relaxed);
                        &now
                    } else {
                        assert_eq!(arguments[1], REDUCED_MOTION.into());
                        &less
                    };
                    // `Read` wraps the value twice, as the portal does.
                    let now = Value::Uint32(setting.load(Ordering::Relaxed));
                    Ok(vec![now.into_variant().into_variant()])
                })
                .unwrap();
            let mut name = bus.own(PORTAL).unwrap();
            assert_eq!(name.next().await.unwrap(), Ownership::Owned);
            Self {
                bus,
                scheme,
                motion,
                asked,
                _served: served,
                _name: name,
            }
        }

        fn change(&self, namespace: &str, key: &str, value: u32) {
            let setting = if key == REDUCED_MOTION {
                &self.motion
            } else {
                &self.scheme
            };
            setting.store(value, Ordering::Relaxed);
            let changed = Message::signal(PORTAL_PATH, SETTINGS, "SettingChanged")
                .arg(namespace)
                .arg(key)
                .arg(Value::Uint32(value).into_variant());
            self.bus.send(changed).unwrap();
        }
    }

    /// Follows the scheme on the private bus, on a task of its own.
    fn following(private: &PrivateBus) -> UnboundedReceiver<bool> {
        following_what(private, |setting| match setting {
            Setting::Dark(dark) => Some(dark),
            Setting::ReducedMotion(_) => None,
        })
    }

    /// Follows the setting that `which` picks.
    fn following_what(
        private: &PrivateBus,
        which: fn(Setting) -> Option<bool>,
    ) -> UnboundedReceiver<bool> {
        let (said, heard) = unbounded_channel();
        let address = private.address();
        tokio::spawn(async move {
            let open = || Connection::open(&address);
            follow(open, |setting| {
                if let Some(is) = which(setting) {
                    said.send(is).unwrap();
                }
            })
            .await;
        });
        heard
    }

    /// Runs a test, which has to end by itself long before this gives up.
    fn block_on(test: impl Future<Output = ()>) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let limit = std::time::Duration::from_secs(60);
                let ended = tokio::time::timeout(limit, test).await;
                assert!(ended.is_ok(), "the test still waits after {limit:?}");
            });
    }

    #[test]
    fn it_is_read_at_the_start_and_followed() {
        block_on(async {
            let Some(private) = PrivateBus::start() else {
                return;
            };
            let portal = Portal::start(&private.address(), 1).await;
            let mut heard = following(&private);
            assert_eq!(heard.recv().await, Some(true));
            // Light has a value of its own on some desktops, and none on
            // others.
            for (value, dark) in [(2, false), (1, true), (0, false), (1, true), (9, false)] {
                portal.change(APPEARANCE, COLOR_SCHEME, value);
                assert_eq!(heard.recv().await, Some(dark), "{value}");
            }
            // Another setting is not this one, and the same value is not news.
            portal.change(APPEARANCE, "accent-color", 1);
            portal.change("org.gnome.desktop.interface", COLOR_SCHEME, 1);
            portal.change(APPEARANCE, COLOR_SCHEME, 0);
            portal.change(APPEARANCE, COLOR_SCHEME, 1);
            assert_eq!(heard.recv().await, Some(true));
            assert!(heard.try_recv().is_err());
            assert_eq!(portal.asked.load(Ordering::Relaxed), 1);
        });
    }

    #[test]
    fn less_motion_is_read_and_followed_beside_the_scheme() {
        block_on(async {
            let Some(private) = PrivateBus::start() else {
                return;
            };
            let portal = Portal::start(&private.address(), 1).await;
            let mut heard = following_what(&private, |setting| match setting {
                Setting::ReducedMotion(reduced) => Some(reduced),
                Setting::Dark(_) => None,
            });
            assert_eq!(heard.recv().await, Some(false));
            for (value, reduced) in [(1, true), (0, false), (1, true), (7, false)] {
                portal.change(APPEARANCE, REDUCED_MOTION, value);
                assert_eq!(heard.recv().await, Some(reduced), "{value}");
            }
        });
    }

    #[test]
    fn a_portal_that_starts_late_or_again_is_asked() {
        block_on(async {
            let Some(private) = PrivateBus::start() else {
                return;
            };
            let mut heard = following(&private);
            for _ in 0..3 {
                let portal = Portal::start(&private.address(), 1).await;
                assert_eq!(heard.recv().await, Some(true));
                portal.change(APPEARANCE, COLOR_SCHEME, 0);
                assert_eq!(heard.recv().await, Some(false));
                assert_eq!(portal.asked.load(Ordering::Relaxed), 1);
            }
        });
    }

    /// The bus itself ends and starts again.
    #[test]
    fn it_goes_on_after_the_bus_came_back() {
        block_on(async {
            let Some(mut private) = PrivateBus::start() else {
                return;
            };
            let first = Portal::start(&private.address(), 1).await;
            let mut heard = following(&private);
            assert_eq!(heard.recv().await, Some(true));
            private.restart();
            drop(first);
            let _second = Portal::start(&private.address(), 2).await;
            assert_eq!(heard.recv().await, Some(false));
        });
    }

    /// Without a bus the work ends by itself, and nothing is said.
    #[test]
    fn without_a_bus_it_gives_up() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .build()
            .unwrap();
        runtime.block_on(async {
            let tries = AtomicU32::new(0);
            let open = || {
                tries.fetch_add(1, Ordering::Relaxed);
                std::future::ready(Err(Error::NoBus("there is none".into())))
            };
            follow(open, |_| panic!("nobody was there to say it")).await;
            assert_eq!(tries.load(Ordering::Relaxed), 4);
        });
    }

    /// What was said between two looks is one thing to tell, the last.
    #[test]
    fn the_host_is_told_the_last_that_was_said() {
        #[derive(Default)]
        struct Host {
            dark: Vec<bool>,
            reduced: Vec<bool>,
        }
        impl PlatformHost for Host {
            fn on_resume(
                &mut self,
                _: &wgpu::Instance,
                _: wgpu::Surface<'static>,
                _: byard_core::platform::WindowSize,
                _: FrameWaker,
            ) -> Result<(), byard_core::ByardError> {
                Ok(())
            }
            fn on_resize(&mut self, _: byard_core::SurfaceId, _: byard_core::platform::WindowSize) {
            }
            fn on_redraw(
                &mut self,
                _: byard_core::SurfaceId,
            ) -> Result<(), byard_core::ByardError> {
                Ok(())
            }
            fn on_system_scheme(&mut self, dark: bool) {
                self.dark.push(dark);
            }
            fn on_reduced_motion(&mut self, reduced: bool) {
                self.reduced.push(reduced);
            }
        }
        let (said, heard) = channel();
        let settings = SystemSettings(heard);
        let mut host = Host::default();
        settings.tell(&mut host);
        for dark in [true, false, true] {
            said.send(Setting::Dark(dark)).unwrap();
        }
        said.send(Setting::ReducedMotion(false)).unwrap();
        settings.tell(&mut host);
        settings.tell(&mut host);
        assert_eq!(host.dark, [true]);
        assert_eq!(host.reduced, [false]);
    }
}
