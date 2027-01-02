//! The graphics card: its screens, and what each shows.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use rustix::fs::OFlags;
use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::allocator::gbm::GbmDevice;
use smithay::backend::allocator::{Format, Fourcc};
use smithay::backend::drm::{
    DrmDevice, DrmDeviceFd, DrmEvent, DrmNode, DrmSurface, NodeType, PlaneConfig, PlaneState,
};
use smithay::backend::renderer::utils::{Buffer, with_renderer_surface_state};
use smithay::backend::session::Session as _;
use smithay::backend::udev::{all_gpus, primary_gpu};
use smithay::output::{Mode, Output, PhysicalProperties, Scale, Subpixel};
use smithay::reexports::drm::control::{
    Device as _, Mode as Timing, ModeFlags, ModeTypeFlags, connector, crtc, plane,
};
use smithay::reexports::wayland_server::DisplayHandle;
use smithay::reexports::wayland_server::backend::GlobalId;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{DeviceFd, Logical, Physical, Point, Rectangle, Size, Transform};
use smithay::wayland::dmabuf::{DmabufFeedbackBuilder, get_dmabuf};
use smithay::wayland::drm_syncobj::{DrmSyncobjState, supports_syncobj_eventfd};

use super::Console;
use super::picture::{Arrow, Maker, Picture};
use super::wish::{self, Wish};
use crate::StartError;

/// The card whose screens are used, when it is not the one that has them.
const CARD: &str = "BYARD_CARD";

/// What is wanted of the screens.
const SCREENS: &str = "BYARD_SCREENS";

/// How long a screen that refused a picture is left alone.
const AGAIN: Duration = Duration::from_millis(250);

/// The card that is used.
pub(super) struct Card {
    device: DrmDevice,
    gbm: GbmDevice<DrmDeviceFd>,
    pub(super) screens: Vec<Screen>,
    wishes: Vec<Wish>,
    /// Shows a buffer of the app or says that it cannot, before one is shown.
    tries: Maker,
}

/// A picture, and where its corner is on a screen.
type Placed = (Picture, Point<i32, Physical>);

/// What is on a screen, or is about to be.
struct Seen {
    picture: Picture,
    cursor: Option<Placed>,
}

/// One screen.
pub(super) struct Screen {
    pub(super) output: Output,
    global: GlobalId,
    /// Where it is among all, and its size, as programs count.
    pub(super) at: Point<i32, Logical>,
    pub(super) size: Size<i32, Logical>,
    pixels: (u16, u16),
    connector: connector::Handle,
    surface: DrmSurface,
    /// The plane of the pointer and the size its pictures have, when there is one.
    /// Without it the pointer is drawn into the copies.
    cursor: Option<(plane::Handle, (u32, u32))>,
    maker: Maker,

    /// What the app gave last, and the picture of it once there is one.
    given: Option<Buffer>,
    picture: Option<Picture>,
    /// The pointer, when it is on this screen, and where.
    arrow: Option<(Rc<Arrow>, Point<i32, Physical>)>,
    /// The picture of it, for its plane.
    drawn: Option<(Rc<Arrow>, Picture)>,
    /// What is seen, and what will be at the next refresh.
    shown: Option<Seen>,
    going: Option<Seen>,
    /// There is something newer than what is going.
    behind: bool,
    /// It was said already that it refuses pictures.
    told: bool,
}

impl Card {
    pub(super) fn is(&self, id: u64) -> bool {
        self.device.device_id() == id
    }

    /// Whether a buffer can be shown as it is.
    pub(super) fn takes(&mut self, dmabuf: &Dmabuf) -> bool {
        self.tries.takes(dmabuf)
    }

    /// Lets go of the screens, which are of another session now.
    pub(super) fn rest(&mut self) {
        self.device.pause();
    }

    /// Takes them again.
    pub(super) fn wake(&mut self) -> Result<(), String> {
        self.device.activate(false).map_err(|why| why.to_string())?;
        for screen in &mut self.screens {
            // No answer comes for what was going when they were let go.
            screen.going = None;
            screen
                .surface
                .reset_state()
                .map_err(|why| why.to_string())?;
        }
        Ok(())
    }

    /// The kinds of buffer that every screen shows as they are.
    fn formats(&self) -> Vec<Format> {
        let mut planes = self
            .screens
            .iter()
            .map(|screen| &screen.surface.plane_info().formats);
        let Some(first) = planes.next() else {
            return Vec::new();
        };
        let all: Vec<_> = planes.collect();
        first
            .iter()
            .filter(|format| all.iter().all(|plane| plane.contains(format)))
            .flat_map(|format| {
                // What the app gives covers the screen, so what it says of its alpha
                // does not count, and a plane that takes none takes it.
                let same = with_alpha(format.code).map(|code| Format {
                    code,
                    modifier: format.modifier,
                });
                std::iter::once(*format).chain(same)
            })
            .collect()
    }
}

/// The same colours with their alpha.
fn with_alpha(code: Fourcc) -> Option<Fourcc> {
    Some(match code {
        Fourcc::Xrgb8888 => Fourcc::Argb8888,
        Fourcc::Xbgr8888 => Fourcc::Abgr8888,
        Fourcc::Xrgb2101010 => Fourcc::Argb2101010,
        Fourcc::Xbgr2101010 => Fourcc::Abgr2101010,
        _ => return None,
    })
}

impl Console {
    /// Takes the card that has a screen, and all of its screens.
    pub(super) fn open_card(&mut self) -> Result<(), StartError> {
        let failed = |why: String| StartError::new("the graphics card", why);
        let (path, fd) = self.choose_card().map_err(failed)?;
        let named = |why: &dyn std::fmt::Display| {
            StartError::new("the graphics card", format!("{}: {why}", path.display()))
        };
        let (device, answers) =
            DrmDevice::new(DrmDeviceFd::clone(&fd), true).map_err(|why| named(&why))?;
        let gbm = GbmDevice::new(DrmDeviceFd::clone(&fd)).map_err(|why| named(&why))?;
        self.handle
            .insert_source(answers, |answer, when, console| match answer {
                DrmEvent::VBlank(crtc) => {
                    let at = when.as_ref().and_then(|when| match when.time {
                        smithay::backend::drm::DrmEventTime::Monotonic(at) => Some(at),
                        smithay::backend::drm::DrmEventTime::Realtime(_) => None,
                    });
                    console.refreshed(crtc, at.unwrap_or_else(|| console.clock.now().into()));
                }
                DrmEvent::Error(why) => eprintln!("byard: the graphics card: {why}"),
            })
            .map_err(|why| named(&why.error))?;
        let wishes = std::env::var(SCREENS).map_or_else(|_| Vec::new(), |text| wish::read(&text));
        self.card = Some(Card {
            tries: Maker::new(fd, GbmDevice::clone(&gbm)),
            device,
            gbm,
            screens: Vec::new(),
            wishes,
        });
        self.look_at_screens();
        self.offer_buffers();
        Ok(())
    }

    /// The card that was asked for, or the first that has a screen.
    fn choose_card(&mut self) -> Result<(PathBuf, DrmDeviceFd), String> {
        if let Some(asked) = std::env::var_os(CARD) {
            let path = PathBuf::from(asked);
            return self.open(&path).map(|fd| (path, fd));
        }
        let seat = self.session.seat();
        let mut paths = all_gpus(&seat).map_err(|why| why.to_string())?;
        // The one the computer started with goes first.
        if let Ok(Some(first)) = primary_gpu(&seat) {
            paths.retain(|path| *path != first);
            paths.insert(0, first);
        }
        let mut last = "there is none".to_string();
        let mut dark = None;
        for path in paths {
            match self.open(&path) {
                Ok(fd) if has_screen(&fd) => return Ok((path, fd)),
                Ok(fd) => {
                    dark.get_or_insert((path, fd));
                }
                Err(why) => last = format!("{}: {why}", path.display()),
            }
        }
        // One may be plugged in later.
        dark.ok_or(last)
    }

    fn open(&mut self, path: &Path) -> Result<DrmDeviceFd, String> {
        let flags = OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK;
        self.session
            .open(path, flags)
            .map(|fd| DrmDeviceFd::new(DeviceFd::from(fd)))
            .map_err(|why| why.to_string())
    }

    /// Tells the app which buffers the screens show without a copy, so it makes those.
    fn offer_buffers(&mut self) {
        let Some(card) = &self.card else { return };
        let fd = DrmDeviceFd::clone(card.device.device_fd());
        // Programs that draw open the other node of the card, when it can draw.
        let id = card.device.device_id();
        let node = DrmNode::from_dev_id(id)
            .ok()
            .and_then(|node| node.node_with_type(NodeType::Render)?.ok())
            .map_or(id, |node| node.dev_id());
        let formats = card.formats();
        if !formats.is_empty() {
            match DmabufFeedbackBuilder::new(node, formats).build() {
                Ok(feedback) => {
                    self.dmabuf
                        .create_global_with_default_feedback::<Self>(&self.display, &feedback);
                }
                Err(why) => eprintln!("byard: every picture will be copied: {why}"),
            }
        }
        if supports_syncobj_eventfd(&fd) {
            self.syncobj = Some(DrmSyncobjState::new::<Self>(&self.display, fd));
        }
    }

    /// Sees which screens there are, and takes those that are new.
    pub(super) fn look_at_screens(&mut self) {
        let Some(card) = &mut self.card else { return };
        if !card.device.is_active() {
            return;
        }
        let fd = DrmDeviceFd::clone(card.device.device_fd());
        let Ok(all) = fd.resource_handles() else {
            return;
        };
        let here: Vec<connector::Info> = all
            .connectors()
            .iter()
            .filter_map(|handle| fd.get_connector(*handle, true).ok())
            .filter(|info| info.state() == connector::State::Connected)
            .filter(|info| !info.modes().is_empty())
            .filter(|info| !card.wishes.iter().any(|w| w.off && w.name == name(info)))
            .collect();

        let known = std::mem::take(&mut card.screens);
        for screen in known {
            if here.iter().any(|info| info.handle() == screen.connector) {
                card.screens.push(screen);
            } else {
                self.display.remove_global::<Self>(screen.global);
            }
        }
        for info in &here {
            if card.screens.iter().any(|s| s.connector == info.handle()) {
                continue;
            }
            let busy: Vec<_> = card.screens.iter().map(|s| s.surface.crtc()).collect();
            let free = info
                .encoders()
                .iter()
                .filter_map(|encoder| fd.get_encoder(*encoder).ok())
                .flat_map(|encoder| all.filter_crtcs(encoder.possible_crtcs()))
                .find(|crtc| !busy.contains(crtc));
            let Some(crtc) = free else {
                eprintln!(
                    "byard: the card has nothing left to draw {} with",
                    name(info)
                );
                continue;
            };
            match card.take_screen(info, crtc, &self.display) {
                Ok(screen) => card.screens.push(screen),
                Err(why) => eprintln!("byard: the screen {}: {why}", name(info)),
            }
        }
        card.line_up();
        self.tell_screens();
        self.place_windows();
        self.draw_cursor();
    }

    /// The screen of `crtc` shows what it was given last.
    fn refreshed(&mut self, crtc: crtc::Handle, at: Duration) {
        let Some(card) = &mut self.card else { return };
        let Some(screen) = card.screens.iter_mut().find(|s| s.surface.crtc() == crtc) else {
            return;
        };
        if let Some(going) = screen.going.take() {
            // The app hears that what was seen is free when this drops it.
            screen.shown = Some(going);
        }
        let name = screen.output.name();
        if screen.behind {
            self.show(&name);
        }
        self.shown(&name, at);
    }

    /// Gives a screen the newest of all it has to show.
    pub(super) fn show(&mut self, name: &str) {
        let Some(card) = &mut self.card else { return };
        if !card.device.is_active() {
            return;
        }
        let Some(screen) = card.screens.iter_mut().find(|s| s.output.name() == name) else {
            return;
        };
        if screen.show() {
            return;
        }
        // The app waits to hear that it was shown, so it is tried until it is.
        let name = name.to_string();
        let again = smithay::reexports::calloop::timer::Timer::from_duration(AGAIN);
        let set = self
            .handle
            .insert_source(again, move |_, &mut (), console| {
                console.show(&name);
                smithay::reexports::calloop::timer::TimeoutAction::Drop
            });
        if let Err(why) = set {
            eprintln!("byard: a screen will stay as it is: {why}");
        }
    }
}

/// Whether anything is plugged to a card.
fn has_screen(card: &DrmDeviceFd) -> bool {
    card.resource_handles().is_ok_and(|all| {
        all.connectors().iter().any(|handle| {
            card.get_connector(*handle, false)
                .is_ok_and(|info| info.state() == connector::State::Connected)
        })
    })
}

/// What a screen is called, by where it is plugged in: `DP-1`.
fn name(info: &connector::Info) -> String {
    format!("{}-{}", info.interface().as_str(), info.interface_id())
}

/// The way of drawing a screen that is nearest to what is wanted: the size it says it
/// has, and as often as it can.
fn timing(modes: &[Timing], wish: Option<&Wish>) -> Option<Timing> {
    let plain = || {
        modes
            .iter()
            .filter(|mode| !mode.flags().contains(ModeFlags::INTERLACE))
    };
    let own = plain()
        .find(|mode| mode.mode_type().contains(ModeTypeFlags::PREFERRED))
        .or_else(|| plain().max_by_key(|mode| u32::from(mode.size().0) * u32::from(mode.size().1)))
        .or_else(|| modes.first())?;
    let size = wish
        .and_then(|wish| wish.size)
        .filter(|size| plain().any(|mode| mode.size() == *size))
        .unwrap_or(own.size());
    let rate = wish.and_then(|wish| wish.rate);
    plain()
        .filter(|mode| mode.size() == size)
        .min_by_key(|mode| match rate {
            Some(rate) => mode.vrefresh().abs_diff(rate),
            None => u32::MAX - mode.vrefresh(),
        })
        .or(Some(own))
        .copied()
}

impl Card {
    fn take_screen(
        &mut self,
        info: &connector::Info,
        crtc: crtc::Handle,
        display: &DisplayHandle,
    ) -> Result<Screen, String> {
        let name = name(info);
        let wish = self.wishes.iter().find(|wish| wish.name == name);
        let timing = timing(info.modes(), wish).ok_or("it takes no size")?;
        let surface = self
            .device
            .create_surface(crtc, timing, &[info.handle()])
            .map_err(|why| why.to_string())?;
        if wish.is_some_and(|wish| wish.vrr)
            && let Err(why) = surface.use_vrr(true)
        {
            eprintln!("byard: {name} keeps its own rhythm: {why}");
        }
        let (w, h) = timing.size();
        let millimetres = info.size().unwrap_or_default();
        let scale = wish
            .and_then(|wish| wish.scale)
            .unwrap_or_else(|| wish::easy_scale((w, h), millimetres));
        let output = Output::new(
            name,
            PhysicalProperties {
                size: (
                    i32::try_from(millimetres.0).unwrap_or_default(),
                    i32::try_from(millimetres.1).unwrap_or_default(),
                )
                    .into(),
                subpixel: Subpixel::Unknown,
                make: "Unknown".to_string(),
                model: "Unknown".to_string(),
            },
        );
        let mode = Mode::from(timing);
        output.change_current_state(
            Some(mode),
            Some(Transform::Normal),
            Some(Scale::Fractional(scale)),
            None,
        );
        output.set_preferred(mode);
        // A part of a pixel more, and never less, for the app to cover all of it.
        #[allow(clippy::cast_possible_truncation)]
        let side = |pixels: u16| (f64::from(pixels) / scale).ceil() as i32;
        let fd = DrmDeviceFd::clone(self.device.device_fd());
        let arrow = self.device.cursor_size();
        let cursor = surface
            .planes()
            .cursor
            .iter()
            .find(|plane| plane.formats.iter().any(|f| f.code == Fourcc::Argb8888))
            .map(|plane| (plane.handle, (arrow.w, arrow.h)));
        Ok(Screen {
            global: output.create_global::<Console>(display),
            output,
            at: Point::default(),
            size: (side(w), side(h)).into(),
            pixels: (w, h),
            connector: info.handle(),
            surface,
            cursor,
            maker: Maker::new(fd, GbmDevice::clone(&self.gbm)),
            given: None,
            picture: None,
            arrow: None,
            drawn: None,
            shown: None,
            going: None,
            behind: false,
            told: false,
        })
    }

    /// Puts the screens beside each other, in the order that was asked for.
    fn line_up(&mut self) {
        let wishes = &self.wishes;
        self.screens.sort_by_key(|screen| {
            let name = screen.output.name();
            let place = wishes.iter().position(|wish| wish.name == name);
            (place.unwrap_or(usize::MAX), name)
        });
        let mut left = 0;
        for screen in &mut self.screens {
            screen.at = (left, 0).into();
            left += screen.size.w;
            screen
                .output
                .change_current_state(None, None, None, Some(screen.at));
        }
    }
}

impl Screen {
    /// Where it is among all.
    pub(super) fn rect(&self) -> Rectangle<i32, Logical> {
        Rectangle::new(self.at, self.size)
    }

    /// What the app gives for it, which is shown when its turn comes.
    pub(super) fn give(&mut self, surface: &WlSurface) {
        let buffer = with_renderer_surface_state(surface, |state| state.buffer().cloned());
        let Some(buffer) = buffer.flatten() else {
            return;
        };
        // A commit with the same buffer again may have another picture in it.
        self.picture = None;
        self.given = Some(buffer);
    }

    /// Its window is gone, and what it gave stays until there is another.
    pub(super) fn forget(&mut self) {
        self.given = None;
    }

    /// Where the pointer is, in pixels of this screen, or nowhere.
    pub(super) fn point(&mut self, arrow: Option<(&Rc<Arrow>, Point<i32, Physical>)>) -> bool {
        let same = match (&self.arrow, &arrow) {
            (None, None) => true,
            (Some((was, at)), Some((is, to))) => Rc::ptr_eq(was, is) && at == to,
            _ => false,
        };
        if same {
            return false;
        }
        self.arrow = arrow.map(|(arrow, at)| (Rc::clone(arrow), at));
        if self.cursor.is_none() {
            self.picture = None;
        }
        true
    }

    /// Gives the screen the newest it has, and says whether it took it.
    fn show(&mut self) -> bool {
        self.behind = self.going.is_some();
        if self.behind {
            return true;
        }
        match self.next().and_then(|next| match next {
            Some(next) => self.put(&next).map(|()| Some(next)),
            None => Ok(None),
        }) {
            Ok(next) => {
                self.going = next;
                self.told = false;
                true
            }
            Err(why) => {
                if !std::mem::replace(&mut self.told, true) {
                    eprintln!("byard: the screen {}: {why}", self.output.name());
                }
                false
            }
        }
    }

    /// All that it is to show.
    fn next(&mut self) -> Result<Option<Seen>, String> {
        if self.picture.is_none() {
            let Some(buffer) = &self.given else {
                return Ok(None);
            };
            self.picture = Some(if let Ok(dmabuf) = get_dmabuf(buffer) {
                self.maker.given(buffer, dmabuf)?
            } else {
                let inside = self.arrow.as_ref().filter(|_| self.cursor.is_none());
                let inside = inside.map(|(arrow, at)| (&**arrow, *at));
                self.maker.copied(buffer, inside)?
            });
        }
        let picture = Option::clone(&self.picture);
        let cursor = self.pointer()?;
        Ok(picture.map(|picture| Seen { picture, cursor }))
    }

    /// The pointer on its own plane.
    fn pointer(&mut self) -> Result<Option<Placed>, String> {
        let (Some((_, size)), Some((arrow, at))) = (self.cursor, &self.arrow) else {
            return Ok(None);
        };
        let drawn = match &self.drawn {
            Some((of, drawn)) if Rc::ptr_eq(of, arrow) => Picture::clone(drawn),
            _ => {
                let drawn = arrow.picture(self.maker.card(), size)?;
                self.drawn = Some((Rc::clone(arrow), Picture::clone(&drawn)));
                drawn
            }
        };
        Ok(Some((drawn, *at)))
    }

    /// Has the card show all of it at the next refresh.
    fn put(&self, seen: &Seen) -> Result<(), String> {
        let side = |pixels: u32| i32::try_from(pixels).unwrap_or(i32::MAX);
        let (w, h) = seen.picture.size();
        let (w, h) = (
            side(w).min(i32::from(self.pixels.0)),
            side(h).min(i32::from(self.pixels.1)),
        );
        let on = |picture: &Picture, at: Point<i32, Physical>, (w, h): (i32, i32)| PlaneConfig {
            src: Rectangle::from_size((f64::from(w), f64::from(h)).into()),
            dst: Rectangle::new(at, (w, h).into()),
            transform: Transform::Normal,
            alpha: 1.0,
            damage_clips: None,
            fb: picture.frame(),
            fence: None,
        };
        let mut planes = vec![PlaneState {
            handle: self.surface.plane(),
            config: Some(on(&seen.picture, Point::default(), (w, h))),
        }];
        if let Some((handle, _)) = self.cursor {
            let config = seen.cursor.as_ref().map(|(picture, at)| {
                let (w, h) = picture.size();
                on(picture, *at, (side(w), side(h)))
            });
            planes.push(PlaneState { handle, config });
        }
        if self.surface.commit_pending() {
            self.surface.commit(planes, true)
        } else {
            self.surface.page_flip(planes, true)
        }
        .map_err(|why| why.to_string())
    }
}
