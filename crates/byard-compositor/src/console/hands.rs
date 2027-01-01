//! What a person does with the keyboard, the pointers and the screen, passed on to the
//! window of the app that is there.

use std::rc::Rc;

use smithay::backend::input::{
    AbsolutePositionEvent, Axis, AxisSource, ButtonState, Event as _, GestureBeginEvent as _,
    GestureEndEvent as _, GesturePinchUpdateEvent as _, GestureSwipeUpdateEvent as _, InputBackend,
    InputEvent, KeyState, KeyboardKeyEvent as _, PointerAxisEvent, PointerButtonEvent as _,
    PointerMotionEvent as _, ProximityState, TabletToolButtonEvent, TabletToolProximityEvent as _,
    TabletToolTipEvent, TabletToolTipState, TouchEvent as _,
};
use smithay::backend::libinput::{LibinputInputBackend, LibinputSessionInterface};
use smithay::backend::renderer::utils::with_renderer_surface_state;
use smithay::backend::session::Session as _;
use smithay::backend::session::libseat::LibSeatSession;
use smithay::input::Seat;
use smithay::input::keyboard::{FilterResult, LedState, XkbConfig, keysyms};
use smithay::input::pointer::{
    AxisFrame, ButtonEvent, GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent,
    GesturePinchEndEvent, GesturePinchUpdateEvent, GestureSwipeBeginEvent, GestureSwipeEndEvent,
    GestureSwipeUpdateEvent, MotionEvent, RelativeMotionEvent,
};
use smithay::input::touch::{DownEvent, MotionEvent as TouchMotion, UpEvent};
use smithay::reexports::calloop::LoopHandle;
use smithay::reexports::input::{AccelProfile, Device, DeviceCapability, Led, Libinput};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Physical, Point, Rectangle, SERIAL_COUNTER};
use smithay::wayland::compositor::{RectangleKind, RegionAttributes};
use smithay::wayland::pointer_constraints::{PointerConstraint, with_pointer_constraint};

use super::Console;
use super::card::Screen;
use super::keys;
use super::picture::Arrow;
use crate::StartError;

/// How a mouse is to move: `flat` for no acceleration, and how fast from -1 to 1.
const MOUSE: &str = "BYARD_MOUSE";

/// The buttons, as Linux numbers them.
const LEFT: u32 = 0x110;
const RIGHT: u32 = 0x111;
const MIDDLE: u32 = 0x112;
const PEN: u32 = 0x14b;

/// The pixels that a notch of a wheel is worth.
const NOTCH: f64 = 15.0;

/// What there is to type and point with.
pub(super) struct Hands {
    input: Libinput,
    devices: Vec<Device>,
    /// The pointer of the app, and the point of it that points.
    pub(super) cursor: Option<(WlSurface, Point<i32, Logical>)>,
    arrow: Option<Rc<Arrow>>,
    /// Where the pointer is among all the screens.
    at: Point<f64, Logical>,
    /// Where the app says the pointer is, for when it is let go.
    pub(super) left_at: Option<Point<f64, Logical>>,
    /// The app held the pointer still.
    still: bool,
    /// It was asked to leave already.
    leaving: bool,
}

/// What a chord does before the app hears of it.
enum Chord {
    /// Goes to another session of the computer.
    Session(i32),
    /// Has the app close, or stop at once the second time.
    Leave,
    /// Runs the program of a key like the one for the volume.
    Run(&'static [&'static str]),
}

impl Hands {
    pub(super) fn new(
        seat: &mut Seat<Console>,
        session: &LibSeatSession,
        handle: &LoopHandle<'static, Console>,
    ) -> Result<Self, StartError> {
        let board = keys::of_this_computer();
        let names = XkbConfig {
            rules: "",
            model: &board.model,
            layout: &board.layout,
            variant: &board.variant,
            options: board.options,
        };
        seat.add_keyboard(names, 400, 30)
            .or_else(|why| {
                eprintln!("byard: the keyboard is the usual one: {why}");
                seat.add_keyboard(XkbConfig::default(), 400, 30)
            })
            .map_err(|why| StartError::new("the keyboard", why))?;
        seat.add_pointer();
        let mut input = Libinput::new_with_udev(LibinputSessionInterface::from(
            LibSeatSession::clone(session),
        ));
        input
            .udev_assign_seat(&session.seat())
            .map_err(|()| StartError::new("the keyboard and the mouse", "they were not given"))?;
        handle
            .insert_source(
                LibinputInputBackend::new(Libinput::clone(&input)),
                |event, &mut (), console| console.done(event),
            )
            .map_err(|why| StartError::new("the keyboard and the mouse", why.error))?;
        Ok(Self {
            input,
            devices: Vec::new(),
            cursor: None,
            arrow: None,
            at: Point::default(),
            left_at: None,
            still: false,
            leaving: false,
        })
    }

    /// Another session has the keyboard and the rest.
    pub(super) fn rest(&mut self) {
        self.input.suspend();
    }

    pub(super) fn wake(&mut self) {
        if self.input.resume().is_err() {
            eprintln!("byard: the keyboard and the mouse did not come back");
        }
    }

    /// Lights what the keyboard has lit.
    pub(super) fn light(&mut self, lit: LedState) {
        let mut leds = Led::empty();
        leds.set(Led::NUMLOCK, lit.num == Some(true));
        leds.set(Led::CAPSLOCK, lit.caps == Some(true));
        leds.set(Led::SCROLLLOCK, lit.scroll == Some(true));
        for device in &mut self.devices {
            if device.has_capability(DeviceCapability::Keyboard) {
                device.led_update(leds);
            }
        }
    }
}

/// Sets a device that came as people expect it: a finger that taps clicks, what is read
/// goes with the fingers, and the palm of who types does nothing.
///
/// What one of them does not take is not a reason to do without it, so nothing is made
/// of it.
fn set_up(device: &mut Device) {
    if device.config_tap_finger_count() > 0 {
        let _ = device.config_tap_set_enabled(true);
        let _ = device.config_scroll_set_natural_scroll_enabled(true);
        let _ = device.config_dwt_set_enabled(true);
    } else if device.config_accel_is_available()
        && let Ok(text) = std::env::var(MOUSE)
    {
        for word in text.split_whitespace() {
            if word == "flat" {
                let _ = device.config_accel_set_profile(AccelProfile::Flat);
            } else if let Some(speed) = word.parse().ok().filter(|s| (-1.0..=1.0).contains(s)) {
                let _ = device.config_accel_set_speed(speed);
            } else {
                eprintln!("byard: `{word}` says nothing of a mouse");
            }
        }
    }
}

fn millis(micros: u64) -> u32 {
    // Wayland counts them round and round.
    u32::try_from((micros / 1000) & u64::from(u32::MAX)).unwrap_or_default()
}

/// How a wheel or two fingers moved.
fn scrolled<B: InputBackend>(event: &impl PointerAxisEvent<B>, time: u32) -> AxisFrame {
    let source = event.source();
    let mut frame = AxisFrame::new(time).source(source);
    for axis in [Axis::Horizontal, Axis::Vertical] {
        let steps = event.amount_v120(axis);
        let amount = event
            .amount(axis)
            .unwrap_or_else(|| steps.unwrap_or_default() * NOTCH / 120.0);
        if amount != 0.0 {
            frame = frame
                .relative_direction(axis, event.relative_direction(axis))
                .value(axis, amount);
            #[allow(clippy::cast_possible_truncation)]
            if let Some(steps) = steps {
                frame = frame.v120(axis, steps as i32);
            }
        } else if source == AxisSource::Finger && event.amount(axis) == Some(0.0) {
            frame = frame.stop(axis);
        }
    }
    frame
}

impl Console {
    /// A person did something, or has something new to do it with.
    #[allow(clippy::too_many_lines, reason = "one kind after another")]
    fn done(&mut self, event: InputEvent<LibinputInputBackend>) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let serial = SERIAL_COUNTER.next_serial();
        match event {
            InputEvent::DeviceAdded { mut device } => {
                set_up(&mut device);
                if device.has_capability(DeviceCapability::Touch) && self.seat.get_touch().is_none()
                {
                    self.seat.add_touch();
                }
                self.hands.devices.push(device);
            }
            InputEvent::DeviceRemoved { device } => {
                self.hands.devices.retain(|known| *known != device);
            }
            InputEvent::Keyboard { event } => {
                self.key(event.key_code(), event.state(), millis(event.time()));
            }
            InputEvent::PointerMotion { event } => {
                let raw = event.delta_unaccel();
                self.move_by(event.delta(), raw, event.time());
            }
            InputEvent::PointerMotionAbsolute { event } => {
                let all = self.all_screens();
                let to = all.loc.to_f64() + event.position_transformed(all.size);
                self.move_to(to, millis(event.time()));
            }
            InputEvent::PointerButton { event } => {
                self.press(event.button_code(), event.state(), millis(event.time()));
            }
            InputEvent::PointerAxis { event } => {
                let frame = scrolled(&event, millis(event.time()));
                pointer.axis(self, frame);
                pointer.frame(self);
            }
            InputEvent::GestureSwipeBegin { event } => {
                let (time, fingers) = (millis(event.time()), event.fingers());
                pointer.gesture_swipe_begin(
                    self,
                    &GestureSwipeBeginEvent {
                        serial,
                        time,
                        fingers,
                    },
                );
            }
            InputEvent::GestureSwipeUpdate { event } => {
                let (time, delta) = (millis(event.time()), event.delta());
                pointer.gesture_swipe_update(self, &GestureSwipeUpdateEvent { time, delta });
            }
            InputEvent::GestureSwipeEnd { event } => {
                let (time, cancelled) = (millis(event.time()), event.cancelled());
                pointer.gesture_swipe_end(
                    self,
                    &GestureSwipeEndEvent {
                        serial,
                        time,
                        cancelled,
                    },
                );
            }
            InputEvent::GesturePinchBegin { event } => {
                let (time, fingers) = (millis(event.time()), event.fingers());
                pointer.gesture_pinch_begin(
                    self,
                    &GesturePinchBeginEvent {
                        serial,
                        time,
                        fingers,
                    },
                );
            }
            InputEvent::GesturePinchUpdate { event } => {
                let update = GesturePinchUpdateEvent {
                    time: millis(event.time()),
                    delta: event.delta(),
                    scale: event.scale(),
                    rotation: event.rotation(),
                };
                pointer.gesture_pinch_update(self, &update);
            }
            InputEvent::GesturePinchEnd { event } => {
                let (time, cancelled) = (millis(event.time()), event.cancelled());
                pointer.gesture_pinch_end(
                    self,
                    &GesturePinchEndEvent {
                        serial,
                        time,
                        cancelled,
                    },
                );
            }
            InputEvent::GestureHoldBegin { event } => {
                let (time, fingers) = (millis(event.time()), event.fingers());
                pointer.gesture_hold_begin(
                    self,
                    &GestureHoldBeginEvent {
                        serial,
                        time,
                        fingers,
                    },
                );
            }
            InputEvent::GestureHoldEnd { event } => {
                let (time, cancelled) = (millis(event.time()), event.cancelled());
                pointer.gesture_hold_end(
                    self,
                    &GestureHoldEndEvent {
                        serial,
                        time,
                        cancelled,
                    },
                );
            }
            InputEvent::TouchDown { event } => {
                let Some(location) = self.on_screen_of(&event.device(), &event) else {
                    return;
                };
                let (slot, time) = (event.slot(), millis(event.time()));
                let under = self.under(location);
                self.type_in(under.as_ref().map(|(surface, _)| surface));
                if let Some(touch) = self.seat.get_touch() {
                    let down = DownEvent {
                        slot,
                        location,
                        serial,
                        time,
                    };
                    touch.down(self, under, &down);
                }
            }
            InputEvent::TouchMotion { event } => {
                let Some(location) = self.on_screen_of(&event.device(), &event) else {
                    return;
                };
                let under = self.under(location);
                let motion = TouchMotion {
                    slot: event.slot(),
                    location,
                    time: millis(event.time()),
                };
                if let Some(touch) = self.seat.get_touch() {
                    touch.motion(self, under, &motion);
                }
            }
            InputEvent::TouchUp { event } => {
                let (slot, time) = (event.slot(), millis(event.time()));
                if let Some(touch) = self.seat.get_touch() {
                    touch.up(self, &UpEvent { slot, serial, time });
                }
            }
            InputEvent::TouchCancel { .. } => {
                if let Some(touch) = self.seat.get_touch() {
                    touch.cancel(self);
                }
            }
            InputEvent::TouchFrame { .. } => {
                if let Some(touch) = self.seat.get_touch() {
                    touch.frame(self);
                }
            }
            // A pen is a pointer that knows where it is on the screen.
            InputEvent::TabletToolAxis { event } => {
                if let Some(to) = self.on_screen_of(&event.device(), &event) {
                    self.move_to(to, millis(event.time()));
                }
            }
            InputEvent::TabletToolProximity { event } => {
                if event.state() == ProximityState::In
                    && let Some(to) = self.on_screen_of(&event.device(), &event)
                {
                    self.move_to(to, millis(event.time()));
                }
            }
            InputEvent::TabletToolTip { event } => {
                let state = match TabletToolTipEvent::<LibinputInputBackend>::tip_state(&event) {
                    TabletToolTipState::Down => ButtonState::Pressed,
                    TabletToolTipState::Up => ButtonState::Released,
                };
                self.press(LEFT, state, millis(event.time()));
            }
            InputEvent::TabletToolButton { event } => {
                let button = if event.button() == PEN { RIGHT } else { MIDDLE };
                let state = TabletToolButtonEvent::<LibinputInputBackend>::button_state(&event);
                self.press(button, state, millis(event.time()));
            }
            InputEvent::SwitchToggle { .. } | InputEvent::Special(_) => {}
        }
    }

    fn key(&mut self, code: smithay::input::keyboard::Keycode, state: KeyState, time: u32) {
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        let serial = SERIAL_COUNTER.next_serial();
        let chord = keyboard.input(self, code, state, serial, time, |_, mods, key| {
            let sym = key.modified_sym().raw();
            let sessions = keysyms::KEY_XF86Switch_VT_1..=keysyms::KEY_XF86Switch_VT_12;
            let chord = if sessions.contains(&sym) {
                i32::try_from(sym - keysyms::KEY_XF86Switch_VT_1)
                    .ok()
                    .map(|before| Chord::Session(before + 1))
            } else if mods.ctrl && mods.alt && sym == keysyms::KEY_BackSpace {
                Some(Chord::Leave)
            } else {
                keys::does(sym).map(Chord::Run)
            };
            // The release of what was not heard is not heard either.
            match chord {
                Some(chord) if state == KeyState::Pressed => FilterResult::Intercept(chord),
                _ => FilterResult::Forward,
            }
        });
        match chord {
            Some(Chord::Session(number)) => {
                if let Err(why) = self.session.change_vt(number) {
                    eprintln!("byard: the session {number} was not reached: {why}");
                }
            }
            Some(Chord::Leave) => self.leave(),
            Some(Chord::Run(command)) => keys::run(command),
            None => {}
        }
    }

    /// Ends the session: the app is asked to close, and the second time it does not
    /// get to answer.
    fn leave(&mut self) {
        if std::mem::replace(&mut self.hands.leaving, true) {
            std::process::exit(0);
        }
        for window in &self.windows {
            window.role.send_close();
        }
    }

    /// All the screens as one.
    fn all_screens(&self) -> Rectangle<i32, Logical> {
        self.screens()
            .map(Screen::rect)
            .reduce(Rectangle::merge)
            .unwrap_or_default()
    }

    /// Where something is that only knows where it is on one screen, which is the one
    /// its device says or the first.
    fn on_screen_of(
        &self,
        device: &Device,
        event: &impl AbsolutePositionEvent<LibinputInputBackend>,
    ) -> Option<Point<f64, Logical>> {
        let named = device.output_name();
        let screen = self
            .screens()
            .find(|screen| Some(screen.output.name().as_str()) == named)
            .or_else(|| self.screens().next())?;
        Some(screen.at.to_f64() + event.position_transformed(screen.size))
    }

    /// The window of the app at a place, and the place of its corner.
    fn under(&self, at: Point<f64, Logical>) -> Option<(WlSurface, Point<f64, Logical>)> {
        let screen = self
            .screens()
            .find(|screen| screen.rect().to_f64().contains(at))?;
        let window = self.window_on(&screen.output.name())?;
        Some((WlSurface::clone(window), screen.at.to_f64()))
    }

    fn move_by(&mut self, delta: Point<f64, Logical>, raw: Point<f64, Logical>, micros: u64) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let under = self.under(self.hands.at);
        let motion = RelativeMotionEvent {
            delta,
            delta_unaccel: raw,
            utime: micros,
        };
        pointer.relative_motion(self, under, &motion);
        if self.hands.still {
            pointer.frame(self);
        } else {
            self.move_to(self.hands.at + delta, millis(micros));
        }
    }

    /// Takes the pointer to a place, or as near as there is a screen.
    fn move_to(&mut self, to: Point<f64, Logical>, time: u32) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let screens: Vec<_> = self.screens().map(Screen::rect).collect();
        let mut to = onto(&screens, self.hands.at, to);
        if let Some(within) = self.hold() {
            to = inside(within, to);
        }
        self.hands.at = to;
        let under = self.under(to);
        let motion = MotionEvent {
            location: to,
            serial: SERIAL_COUNTER.next_serial(),
            time,
        };
        pointer.motion(self, under, &motion);
        pointer.frame(self);
        self.mind_hold();
        self.draw_cursor();
    }

    fn press(&mut self, button: u32, state: ButtonState, time: u32) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        if state == ButtonState::Pressed {
            let under = self.under(self.hands.at).map(|(surface, _)| surface);
            self.type_in(under.as_ref());
        }
        let event = ButtonEvent {
            button,
            state,
            serial: SERIAL_COUNTER.next_serial(),
            time,
        };
        pointer.button(self, &event);
        pointer.frame(self);
    }

    /// Gives the keyboard to a window of the app.
    fn type_in(&mut self, window: Option<&WlSurface>) {
        if let Some(keyboard) = self.seat.get_keyboard()
            && window.is_some()
            && keyboard.current_focus().as_ref() != window
        {
            keyboard.set_focus(self, window.cloned(), SERIAL_COUNTER.next_serial());
        }
    }

    /// The screens or the windows are others: the pointer stays on one, and the
    /// keyboard has who hears it.
    pub(super) fn look_for_pointer(&mut self) {
        let has = self.seat.get_keyboard().and_then(|k| k.current_focus());
        let there = |surface: &WlSurface| {
            self.windows
                .iter()
                .any(|window| window.on.is_some() && window.role.wl_surface() == surface)
        };
        if !has.as_ref().is_some_and(there) {
            let first = self.windows.iter().find(|window| window.on.is_some());
            let first = first.map(|window| WlSurface::clone(window.role.wl_surface()));
            self.type_in(first.as_ref());
        }
        // In the middle of the first one, before anybody moved it.
        let first = self.screens().next().map(Screen::rect);
        if self.hands.at == Point::default()
            && let Some(first) = first
        {
            let rect = first.to_f64();
            self.hands.at = rect.loc + rect.size.downscale(2.0).to_point();
        }
        let now: std::time::Duration = self.clock.now().into();
        let micros = u64::try_from(now.as_micros()).unwrap_or_default();
        self.move_to(self.hands.at, millis(micros));
    }

    /// Holds the pointer as the app asks, or lets it go.
    pub(super) fn mind_hold(&mut self) {
        let was = self.hands.still;
        let (Some((surface, corner)), Some(pointer)) =
            (self.under(self.hands.at), self.seat.get_pointer())
        else {
            self.hands.still = false;
            return;
        };
        self.hands.still = with_pointer_constraint(&surface, &pointer, |constraint| {
            let Some(constraint) = constraint else {
                return false;
            };
            if !constraint.is_active() {
                constraint.activate();
            }
            matches!(&*constraint, PointerConstraint::Locked(_))
        });
        if was
            && !self.hands.still
            && let Some(at) = self.hands.left_at.take()
        {
            self.hands.at = corner + at;
            self.look_for_pointer();
        }
    }

    /// The part of the screens the app keeps the pointer in.
    fn hold(&self) -> Option<Rectangle<f64, Logical>> {
        let (surface, corner) = self.under(self.hands.at)?;
        let pointer = self.seat.get_pointer()?;
        with_pointer_constraint(&surface, &pointer, |constraint| {
            let constraint = constraint.filter(|constraint| constraint.is_active())?;
            let PointerConstraint::Confined(held) = &*constraint else {
                return None;
            };
            let mut part = held.region().and_then(whole)?.to_f64();
            part.loc += corner;
            Some(part)
        })
    }

    /// The app drew the pointer again.
    pub(super) fn cursor_committed(&mut self, surface: &WlSurface) {
        let Some((cursor, _)) = &self.hands.cursor else {
            return;
        };
        if cursor == surface {
            self.hands.arrow = arrow(surface);
            self.draw_cursor();
        }
    }

    /// The app has another pointer, or none.
    pub(super) fn change_cursor(&mut self, cursor: Option<(WlSurface, Point<i32, Logical>)>) {
        let same = match (&self.hands.cursor, &cursor) {
            (Some((was, _)), Some((is, _))) => was == is,
            _ => false,
        };
        if !same {
            self.hands.arrow = cursor.as_ref().and_then(|(surface, _)| arrow(surface));
        }
        self.hands.cursor = cursor;
        self.draw_cursor();
    }

    /// Puts the pointer where it is, on the screen it is on.
    pub(super) fn draw_cursor(&mut self) {
        let at = self.hands.at;
        let arrow = Option::clone(&self.hands.arrow);
        let hot = self.hands.cursor.as_ref().map(|(surface, hot)| {
            let scale = with_renderer_surface_state(surface, |state| state.buffer_scale());
            hot.to_physical(scale.unwrap_or(1))
        });
        let Some(card) = &mut self.card else { return };
        let mut changed = Vec::new();
        for screen in &mut card.screens {
            let here = screen.rect().to_f64().contains(at);
            let pointer = arrow
                .as_ref()
                .zip(hot)
                .filter(|_| here)
                .map(|(arrow, hot)| {
                    let scale = screen.output.current_scale().fractional_scale();
                    let place: Point<i32, Physical> =
                        (at - screen.at.to_f64()).to_physical(scale).to_i32_round();
                    (arrow, place - hot)
                });
            if screen.point(pointer) {
                changed.push(screen.output.name());
            }
        }
        for name in changed {
            self.show(&name);
        }
    }
}

/// What the pointer of the app looks like now.
fn arrow(surface: &WlSurface) -> Option<Rc<Arrow>> {
    let buffer = with_renderer_surface_state(surface, |state| state.buffer().cloned());
    Arrow::new(&buffer??).map(Rc::new)
}

/// A region as one rectangle.
fn whole(region: &RegionAttributes) -> Option<Rectangle<i32, Logical>> {
    region
        .rects
        .iter()
        .filter(|(kind, _)| matches!(kind, RectangleKind::Add))
        .map(|(_, rect)| *rect)
        .reduce(Rectangle::merge)
}

/// The nearest to a place that is inside of a rectangle.
fn inside(part: Rectangle<f64, Logical>, at: Point<f64, Logical>) -> Point<f64, Logical> {
    // The last pixel is inside, and where it ends is not.
    let end = |start: f64, long: f64| (start + long - 1.0).max(start);
    Point::from((
        at.x.clamp(part.loc.x, end(part.loc.x, part.size.w)),
        at.y.clamp(part.loc.y, end(part.loc.y, part.size.h)),
    ))
}

/// Where the pointer gets from one place towards another: there when a screen has it,
/// and else to the edge of the screen it was on.
fn onto(
    screens: &[Rectangle<i32, Logical>],
    from: Point<f64, Logical>,
    to: Point<f64, Logical>,
) -> Point<f64, Logical> {
    let has = |at| screens.iter().find(|screen| screen.to_f64().contains(at));
    if has(to).is_some() {
        return to;
    }
    has(from)
        .or_else(|| screens.first())
        .map_or(from, |screen| inside(screen.to_f64(), to))
}

#[cfg(test)]
mod tests {
    use super::onto;
    use smithay::utils::Rectangle;

    #[test]
    fn the_pointer_goes_from_a_screen_to_the_next_and_not_out_of_them() {
        // The second one is lower than the first.
        let screens = [
            Rectangle::new((0, 0).into(), (1000, 800).into()),
            Rectangle::new((1000, 0).into(), (500, 400).into()),
        ];
        let go = |from: (f64, f64), to: (f64, f64)| {
            let at = onto(&screens, from.into(), to.into());
            (at.x, at.y)
        };
        assert_eq!(go((990.0, 300.0), (1010.0, 300.0)), (1010.0, 300.0));
        assert_eq!(
            go((990.0, 700.0), (1010.0, 700.0)),
            (999.0, 700.0),
            "a wall"
        );
        assert_eq!(go((1400.0, 390.0), (1600.0, 500.0)), (1499.0, 399.0));
        assert_eq!(go((5.0, 5.0), (-20.0, -3.0)), (0.0, 0.0));
        // The screen it was on was unplugged.
        assert_eq!(go((3000.0, 10.0), (3001.0, 10.0)), (999.0, 10.0));
    }
}
