//! What the thread that speaks Wayland and the views that draw have in common.
//!
//! The server writes what each surface shows, whole, at every commit. A view
//! takes the newest when it draws. What goes the other way is a [`Request`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use byard::render::{
    CaptureWhen, Captured, DmaBufSupport, KeyModifiers, PointerButton, TextureAlpha, Wake,
};
use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::renderer::utils::{Buffer, DamageSnapshot};
use smithay::input::pointer::CursorIcon;
use smithay::reexports::calloop::channel::Sender;
use smithay::utils::{Buffer as BufferCoords, Logical, Point, Rectangle};

use crate::arrange::{Dress, Edges, Fill, Sharing, Side, SpaceId, WindowId};
use crate::windows::OutputInfo;

/// A window, a menu, a panel or a cursor, and each surface inside of one. Never
/// given twice.
pub(crate) type SurfaceId = u64;

/// What a surface and those inside of it show.
#[derive(Debug, Default)]
pub(crate) struct Tree {
    /// The size that what it shows is made for.
    pub size: (f32, f32),
    /// From the back to the front.
    pub layers: Vec<Layer>,
}

/// One surface of a tree.
#[derive(Debug)]
pub(crate) struct Layer {
    /// Which one: what was drawn of it stays on the GPU under this.
    pub surface: SurfaceId,
    /// Where it is from the corner of the tree, in logical pixels.
    pub rect: [f32; 4],
    /// The part of its picture that is shown, of a whole of one by one.
    pub source: [f32; 4],
    pub picture: Picture,
}

/// Where the pixels of a surface are.
#[derive(Debug)]
pub(crate) enum Picture {
    /// In memory the program shares.
    Memory {
        /// The program does not touch it while somebody has this.
        buffer: Buffer,
        /// Width and height in pixels.
        size: (u32, u32),
        alpha: TextureAlpha,
        /// What changed, commit by commit.
        damage: DamageSnapshot<i32, BufferCoords>,
    },
    /// On the GPU already.
    Gpu {
        buffer: Buffer,
        dmabuf: Dmabuf,
        alpha: TextureAlpha,
    },
    /// One colour, `0xAARRGGBB`.
    Colour(u32),
}

/// What the pointer looks like over the windows.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) enum Pointer {
    /// One of those every desktop has.
    Named(CursorIcon),
    /// Drawn by the program, with the point of it that points.
    Drawn(SurfaceId, (f32, f32)),
    #[default]
    Hidden,
}

/// What a person did with the pointer on a surface.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Gesture {
    Move,
    Leave,
    Press(PointerButton),
    Release(PointerButton),
    /// Wheel lines, or pixels when it is `fine`.
    Scroll {
        dx: f32,
        dy: f32,
        fine: bool,
    },
}

/// How the pointer is held for a program.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) enum Grip {
    /// It goes wherever the hand does.
    #[default]
    Free,
    /// It stays where it is, and only how far the hand goes is told.
    Still,
    /// It does not leave this part of all the screens.
    Within(Rectangle<i32, Logical>),
}

/// How far the hand went.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Motion {
    /// As the pointer goes.
    pub by: (f64, f64),
    /// As the mouse told it.
    pub raw: (f64, f64),
    pub micros: u64,
}

/// What holds the pointer: the session this one runs in, or what moves it.
type Hand = Box<dyn FnMut(Grip) + Send>;

/// What the views and the app ask the server.
#[derive(Debug)]
pub(crate) enum Request {
    /// A screen is there, at this place among all, with this size in logical pixels
    /// and this scale.
    Screen {
        name: String,
        at: (i32, i32),
        size: (f32, f32),
        scale: f64,
    },
    /// A screen is not there any more.
    ScreenGone(String),
    /// These are the screens there are to draw on.
    #[cfg_attr(not(feature = "console"), allow(dead_code))]
    Outputs(Vec<OutputInfo>),
    /// What the app keeps of each side of every screen: left, top, right, bottom.
    Reserve([i32; 4]),
    /// The GPU that draws takes these buffers.
    Gpu(Arc<DmaBufSupport>),
    /// A view drew this surface.
    Drawn(SurfaceId),
    /// A buffer was let go, and its program is to hear of it.
    Flush,
    Pointer {
        /// The surface it was on, or none for the screen behind them.
        on: Option<SurfaceId>,
        /// Where on that surface.
        local: (f32, f32),
        /// Where on the screen.
        at: (f32, f32),
        gesture: Gesture,
        /// The finger it was done with, or none for the mouse.
        finger: Option<u32>,
        time: u32,
    },
    /// How far the hand went, also when the pointer does not.
    Moved(Motion),
    Key {
        /// The key's place on the board, as Linux numbers it.
        code: u32,
        pressed: bool,
        mods: KeyModifiers,
        time: u32,
    },
    /// A key of the board went down or up, whoever has it here. Only Super is told, and
    /// the others while it is held.
    Board {
        code: u32,
        pressed: bool,
    },
    /// Somebody is there, and did something with any of what they have.
    Stirred,
    /// The keyboard has these keys, as xkb writes them.
    Keymap(String),
    /// It is this one of the layouts of the keyboard.
    Layout(u32),
    /// The screen is drawn so many times in a thousand seconds.
    Refresh(i32),
    /// The keyboard went to another program, so nothing is held here.
    KeysLost,
    Act(WindowId, Act),
    /// What is held is so many pixels from where it was taken.
    Pull(f64, f64),
    /// What was held is let go.
    Release,
    Cycle {
        back: bool,
    },
    /// Goes to the nearest window towards a side.
    Towards(Side),
    Share(Sharing),
    /// Gives all that split the screen the same room.
    Even,
    /// Has its screen show a desktop.
    Go(SpaceId),
    /// Goes to the next desktop, or to the one before.
    Step {
        back: bool,
    },
    /// Adds a desktop to a screen, or to the one in use.
    AddSpace(Option<String>),
    DropSpace(SpaceId),
    /// Shows all the windows apart from each other.
    Spread(bool),
    /// Marks where a window would be, or nothing.
    Preview(Option<(WindowId, Fill)>),
    Dress(Dress),
    Stop,
}

/// What a person does with a window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Act {
    Focus,
    Close,
    Promote,
    Fill(Fill),
    /// Fills that, or goes back to its place when it does already.
    Toggle(Fill),
    /// Takes hold of it, or of the sides that are to move, with the pointer there.
    Hold(Option<Edges>, (i32, i32)),
    /// Puts it away until somebody asks for it.
    Hide,
    /// Sends it to another desktop.
    Send(SpaceId),
    /// Takes it one place towards a side.
    Shift(Side),
    /// What was beside it goes under it, or back.
    Turn,
    /// Has it float where the others split the screen, or split it again.
    Loosen,
    /// Has it be over all the others, or not any more.
    Raise,
    /// Uses it with the ones that are in use.
    Bring,
}

#[derive(Default)]
struct Shown {
    tree: Option<Arc<Tree>>,
    /// The views that draw it, each by a number of its own.
    viewers: Vec<(u64, Wake)>,
}

/// A screen, as the views that draw on it need it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Screen {
    /// Where it is among all.
    pub at: (f32, f32),
    pub size: (f32, f32),
    /// How many of its pixels a logical one is.
    pub scale: f32,
}

impl Default for Screen {
    fn default() -> Self {
        Self {
            at: (0.0, 0.0),
            size: (f32::INFINITY, f32::INFINITY),
            scale: 1.0,
        }
    }
}

impl Screen {
    /// Whether some of a rectangle that was laid out on it is seen.
    pub(crate) fn shows(&self, [x, y, w, h]: [f32; 4]) -> bool {
        x < self.size.0 && y < self.size.1 && x + w > 0.0 && y + h > 0.0
    }
}

#[derive(Default)]
struct State {
    surfaces: HashMap<SurfaceId, Shown>,
    pointer: Pointer,
    /// Where the pointer is among all the screens while it is over a program's
    /// surface.
    at: Option<(f32, f32)>,
    /// The surface it is over.
    over: Option<SurfaceId>,
    /// What is being dragged under the pointer, and how far from it its corner is.
    dragged: Option<(SurfaceId, (f32, f32))>,
    /// The views that draw the pointer.
    cursors: Vec<(u64, Wake)>,
    screens: HashMap<String, Screen>,
    /// The view that stands for each screen, and who waits for a picture of it.
    lenses: HashMap<String, Lens>,
    /// The modifier whose chords are the app's and not the programs'.
    own: String,
    /// The program that has the keyboard asked for those chords too.
    given: bool,
    /// The session is locked, and no chord does anything.
    locked: bool,
    grip: Grip,
    hand: Option<Hand>,
    /// Where the pointer is to be when it is let go.
    left_at: Option<(f64, f64)>,
    next_viewer: u64,
}

/// Gets what a screen shows.
pub(crate) type Look = Box<dyn FnOnce(Captured<'_>) + Send>;

/// What pictures of a screen are taken through.
#[derive(Default)]
struct Lens {
    wake: Option<Wake>,
    waiting: Vec<(CaptureWhen, Look)>,
}

/// What is shown, and the way back to the server.
pub(crate) struct Scene {
    state: Mutex<State>,
    requests: Sender<Request>,
}

impl Scene {
    pub(crate) fn new(requests: Sender<Request>) -> Self {
        Self {
            state: Mutex::default(),
            requests,
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        // Nothing here is left half written by a panic: every change is one
        // assignment.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Asks the server for something. With the server gone there is nobody to
    /// answer, and the app is on its way out too.
    pub(crate) fn send(&self, request: Request) {
        let _ = self.requests.send(request);
    }

    /// Puts what a surface shows now, and has its views draw it.
    pub(crate) fn show(&self, id: SurfaceId, tree: Tree) {
        // What was shown is let go outside of the lock: dropping the last hold of
        // a buffer speaks to the program it is of.
        let _old = {
            let mut state = self.state();
            let shown = state.surfaces.entry(id).or_default();
            for (_, wake) in &shown.viewers {
                wake.view();
            }
            let old = shown.tree.replace(Arc::new(tree));
            if state.pointer_shows(id) {
                state.wake_cursors();
            }
            old
        };
    }

    /// A surface shows nothing any more. Its views keep what they drew last, so
    /// it can go away with a motion.
    pub(crate) fn forget(&self, id: SurfaceId) {
        let _old = {
            let mut state = self.state();
            match state.surfaces.get_mut(&id) {
                Some(shown) if !shown.viewers.is_empty() => shown.tree.take(),
                _ => state.surfaces.remove(&id).and_then(|shown| shown.tree),
            }
        };
    }

    /// What a surface shows.
    pub(crate) fn tree(&self, id: SurfaceId) -> Option<Arc<Tree>> {
        self.state()
            .surfaces
            .get(&id)?
            .tree
            .as_ref()
            .map(Arc::clone)
    }

    /// Has `wake` called when a surface changes, and says under what number.
    pub(crate) fn watch(&self, id: SurfaceId, wake: Wake) -> u64 {
        let mut state = self.state();
        let viewer = state.viewer();
        state
            .surfaces
            .entry(id)
            .or_default()
            .viewers
            .push((viewer, wake));
        viewer
    }

    /// Ends what [`watch`](Self::watch) began.
    pub(crate) fn unwatch(&self, id: SurfaceId, viewer: u64) {
        let _old = {
            let mut state = self.state();
            match state.surfaces.get_mut(&id) {
                Some(shown) => {
                    shown.viewers.retain(|(v, _)| *v != viewer);
                    if shown.viewers.is_empty() && shown.tree.is_none() {
                        state.surfaces.remove(&id)
                    } else {
                        None
                    }
                }
                None => None,
            }
        };
    }

    /// Whether some view draws the surface.
    pub(crate) fn is_watched(&self, id: SurfaceId) -> bool {
        let state = self.state();
        state
            .surfaces
            .get(&id)
            .is_some_and(|shown| !shown.viewers.is_empty())
            || (state.pointer_shows(id) && !state.cursors.is_empty())
    }

    /// Has `wake` called when the pointer a program drew changes or moves.
    pub(crate) fn watch_pointer(&self, wake: Wake) -> u64 {
        let mut state = self.state();
        let viewer = state.viewer();
        state.cursors.push((viewer, wake));
        viewer
    }

    pub(crate) fn unwatch_pointer(&self, viewer: u64) {
        self.state().cursors.retain(|(v, _)| *v != viewer);
    }

    /// What the pointer looks like.
    pub(crate) fn pointer(&self) -> Pointer {
        Pointer::clone(&self.state().pointer)
    }

    pub(crate) fn set_pointer(&self, pointer: Pointer) {
        let mut state = self.state();
        if state.pointer != pointer {
            state.pointer = pointer;
            state.wake_cursors();
            // The view under it says what the session outside draws in its place.
            let under = state.over.and_then(|id| state.surfaces.get(&id));
            for (_, wake) in under.into_iter().flat_map(|shown| &shown.viewers) {
                wake.view();
            }
        }
    }

    /// Where the pointer is, or none when it is not over a program.
    pub(crate) fn pointer_at(&self) -> Option<(f32, f32)> {
        self.state().at
    }

    /// Whether the pointer is over a surface.
    pub(crate) fn is_over(&self, id: SurfaceId) -> bool {
        self.state().over == Some(id)
    }

    /// The pointer is at a place over a surface, or left it.
    pub(crate) fn move_pointer(&self, on: SurfaceId, at: Option<(f32, f32)>) {
        let mut state = self.state();
        if at.is_none() && state.over != Some(on) {
            // It is over another one already.
            return;
        }
        state.over = at.map(|_| on);
        let drawn = state.dragged.is_some() || matches!(state.pointer, Pointer::Drawn(..));
        if state.at != at {
            state.at = at;
            if drawn {
                state.wake_cursors();
            }
        }
    }

    /// What is being dragged, and how far from the pointer its corner is.
    pub(crate) fn dragged(&self) -> Option<(SurfaceId, (f32, f32))> {
        self.state().dragged
    }

    /// The program that draws the pointer, or what is being dragged, began its picture
    /// further than the one before, so that it does not move with it.
    pub(crate) fn shift_picture(&self, id: SurfaceId, by: (f32, f32)) {
        let mut state = self.state();
        if let Some((_, from)) = state.dragged.as_mut().filter(|(it, _)| *it == id) {
            *from = (from.0 + by.0, from.1 + by.1);
        } else if let Pointer::Drawn(it, hot) = &mut state.pointer
            && *it == id
        {
            *hot = (hot.0 - by.0, hot.1 - by.1);
        }
    }

    pub(crate) fn set_dragged(&self, dragged: Option<SurfaceId>) {
        let mut state = self.state();
        state.dragged = dragged.map(|id| (id, (0.0, 0.0)));
        state.wake_cursors();
    }

    /// The screen called `name`, or one at the corner of everything before it is
    /// told.
    pub(crate) fn screen(&self, name: &str) -> Screen {
        self.state().screens.get(name).copied().unwrap_or_default()
    }

    pub(crate) fn set_screen(&self, name: &str, screen: Screen) {
        self.state().screens.insert(name.to_string(), screen);
    }

    pub(crate) fn drop_screen(&self, name: &str) {
        let waiting = {
            let mut state = self.state();
            state.screens.remove(name);
            state.lenses.remove(name)
        };
        // Who waits for a picture hears that there will be none when this goes.
        drop(waiting);
    }

    /// Has `look` get a picture of a screen, of the frame that `when` says.
    ///
    /// Every frame is asked of the view of its screen, so who waits for something new is
    /// not a reason to draw one.
    pub(crate) fn capture(
        &self,
        name: &str,
        when: CaptureWhen,
        look: impl FnOnce(Captured<'_>) + Send + 'static,
    ) {
        let wake = {
            let mut state = self.state();
            let lens = state.lenses.entry(name.to_string()).or_default();
            lens.waiting.push((when, Box::new(look)));
            let now = lens.wake.as_ref().filter(|_| when == CaptureWhen::Now);
            now.cloned()
        };
        if let Some(wake) = wake {
            wake.view();
        }
    }

    /// Who waits for a picture of the screen that is about to be drawn, by the view that
    /// `wake` wakes.
    pub(crate) fn looks(&self, name: &str, wake: &Wake) -> Vec<(CaptureWhen, Look)> {
        let mut state = self.state();
        let Some(lens) = state.lenses.get_mut(name) else {
            let wake = Some(Wake::clone(wake));
            let waiting = Vec::new();
            state
                .lenses
                .insert(name.to_string(), Lens { wake, waiting });
            return Vec::new();
        };
        if lens.wake.is_none() {
            lens.wake = Some(Wake::clone(wake));
        }
        std::mem::take(&mut lens.waiting)
    }

    /// Whether a key pressed with `mods` is a chord of the app.
    pub(crate) fn is_own_chord(&self, mods: KeyModifiers) -> bool {
        let state = self.state();
        if state.given || state.locked {
            return false;
        }
        match state.own.as_str() {
            "alt" => mods.alt,
            "ctrl" => mods.ctrl,
            "super" => mods.meta,
            _ => false,
        }
    }

    pub(crate) fn set_own(&self, own: &str) {
        own.clone_into(&mut self.state().own);
    }

    /// Whether a program has the chords of the app as well.
    pub(crate) fn give_chords(&self, given: bool) {
        self.state().given = given;
    }

    pub(crate) fn set_locked(&self, locked: bool) {
        self.state().locked = locked;
    }

    /// Has `hand` hold the pointer, each time how it is held changes.
    pub(crate) fn hold_with(&self, hand: Hand) {
        let mut state = self.state();
        let grip = state.grip;
        state.hand.insert(hand)(grip);
    }

    pub(crate) fn grip(&self) -> Grip {
        self.state().grip
    }

    pub(crate) fn set_grip(&self, grip: Grip) {
        let mut state = self.state();
        if state.grip != grip {
            state.grip = grip;
            if let Some(hand) = &mut state.hand {
                hand(grip);
            }
        }
    }

    /// Where the pointer is to be when it is let go.
    pub(crate) fn leave_pointer_at(&self, at: Point<f64, Logical>) {
        self.state().left_at = Some((at.x, at.y));
    }
}

impl State {
    fn viewer(&mut self) -> u64 {
        self.next_viewer += 1;
        self.next_viewer
    }

    fn pointer_shows(&self, id: SurfaceId) -> bool {
        self.dragged.is_some_and(|(it, _)| it == id)
            || matches!(self.pointer, Pointer::Drawn(drawn, _) if drawn == id)
    }

    fn wake_cursors(&self) {
        for (_, wake) in &self.cursors {
            wake.view();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Pointer, Request, Scene, Screen, Tree};
    use byard::render::KeyModifiers;
    use byard_core::relay::{WakeHub, WakeSlot};
    use std::sync::Arc;

    fn scene() -> Scene {
        Scene::new(smithay::reexports::calloop::channel::channel::<Request>().0)
    }

    #[test]
    fn a_view_is_woken_by_what_it_draws_and_nothing_else() {
        let scene = scene();
        let hub = Arc::new(WakeHub::standalone());
        let slots = [(); 2].map(|()| Arc::new(WakeSlot::new()));
        let one = scene.watch(1, hub.wake_for(&slots[0]));
        scene.watch(2, hub.wake_for(&slots[1]));

        scene.show(1, Tree::default());
        assert!(slots[0].take_dirty());
        assert!(!slots[1].take_dirty());
        assert!(scene.tree(1).is_some());
        assert!(scene.tree(2).is_none());

        scene.unwatch(1, one);
        scene.show(1, Tree::default());
        assert!(!slots[0].take_dirty(), "it looks at another");
    }

    #[test]
    fn what_closed_is_kept_only_while_a_view_shows_it() {
        let scene = scene();
        let hub = Arc::new(WakeHub::standalone());
        let slot = Arc::new(WakeSlot::new());
        let viewer = scene.watch(1, hub.wake_for(&slot));
        scene.show(1, Tree::default());
        scene.show(2, Tree::default());
        scene.forget(1);
        scene.forget(2);
        assert!(scene.tree(1).is_none());
        assert_eq!(scene.state().surfaces.len(), 1);
        scene.unwatch(1, viewer);
        assert!(scene.state().surfaces.is_empty());
    }

    #[test]
    fn moving_wakes_who_draws_the_pointer_only_when_a_program_drew_it() {
        let scene = scene();
        let hub = Arc::new(WakeHub::standalone());
        let slot = Arc::new(WakeSlot::new());
        scene.watch_pointer(hub.wake_for(&slot));
        scene.move_pointer(1, Some((1.0, 1.0)));
        assert!(!slot.take_dirty());
        scene.set_pointer(Pointer::Drawn(7, (0.0, 0.0)));
        assert!(slot.take_dirty());
        scene.move_pointer(1, Some((2.0, 1.0)));
        assert!(slot.take_dirty());
        scene.move_pointer(1, Some((2.0, 1.0)));
        assert!(!slot.take_dirty(), "it did not move");
        scene.show(7, Tree::default());
        assert!(slot.take_dirty(), "its picture changed");
        scene.show(8, Tree::default());
        assert!(!slot.take_dirty());
    }

    #[test]
    fn a_picture_that_begins_further_keeps_its_place_under_the_pointer() {
        let scene = scene();
        scene.set_pointer(Pointer::Drawn(7, (4.0, 4.0)));
        scene.shift_picture(7, (1.0, -2.0));
        assert_eq!(scene.pointer(), Pointer::Drawn(7, (3.0, 6.0)));
        scene.set_dragged(Some(9));
        scene.shift_picture(9, (-8.0, -6.0));
        scene.shift_picture(9, (1.0, 0.0));
        scene.shift_picture(5, (50.0, 50.0));
        assert_eq!(scene.dragged(), Some((9, (-7.0, -6.0))));
    }

    #[test]
    fn what_is_under_the_pointer_hears_that_it_looks_another_way() {
        let scene = scene();
        let hub = Arc::new(WakeHub::standalone());
        let (under, beside) = (Arc::new(WakeSlot::new()), Arc::new(WakeSlot::new()));
        scene.watch(1, hub.wake_for(&under));
        scene.watch(2, hub.wake_for(&beside));
        scene.move_pointer(1, Some((1.0, 1.0)));
        scene.set_pointer(Pointer::Drawn(7, (0.0, 0.0)));
        assert!(under.take_dirty() && !beside.take_dirty());
        scene.move_pointer(2, Some((9.0, 1.0)));
        scene.move_pointer(1, None);
        assert!(
            scene.is_over(2),
            "it went to another before it left the first"
        );
        scene.move_pointer(2, None);
        scene.set_pointer(Pointer::Named(smithay::input::pointer::CursorIcon::Text));
        assert!(!under.take_dirty() && !beside.take_dirty());
    }

    #[test]
    fn what_is_beside_a_screen_is_not_seen_on_it() {
        let scene = scene();
        assert!(
            scene.screen("one").shows([5000.0, 0.0, 1.0, 1.0]),
            "not told yet"
        );
        let screen = Screen {
            at: (100.0, 0.0),
            size: (800.0, 600.0),
            scale: 2.0,
        };
        scene.set_screen("one", screen);
        assert_eq!(scene.screen("one"), screen);
        assert!(screen.shows([-50.0, 0.0, 100.0, 100.0]));
        assert!(!screen.shows([-100.0, 0.0, 100.0, 100.0]));
        assert!(!screen.shows([0.0, 600.0, 100.0, 100.0]));
        scene.drop_screen("one");
        assert_eq!(scene.screen("one"), Screen::default());
    }

    #[test]
    fn a_chord_is_the_apps_by_its_modifier() {
        let scene = scene();
        let alt = KeyModifiers {
            alt: true,
            ..KeyModifiers::default()
        };
        assert!(!scene.is_own_chord(alt), "none is until it says which");
        scene.set_own("alt");
        assert!(scene.is_own_chord(alt));
        assert!(!scene.is_own_chord(KeyModifiers::default()));
        scene.set_own("super");
        assert!(!scene.is_own_chord(alt));
    }
}
