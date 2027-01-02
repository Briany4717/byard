//! Where each window is, which is in front and which has the keyboard.
//!
//! Nothing here knows of Wayland or of Byard: windows are numbers, so the rules
//! a person feels are tested by themselves.

mod places;
mod tree;

pub use places::{Part, Small};
use tree::{Path, Tree};

/// A window, for as long as the compositor runs. Never given twice.
pub type WindowId = u64;

/// A desktop, of which a screen shows one at a time. Never given twice.
pub type SpaceId = u64;

/// A screen, for as long as it is connected.
pub type ScreenId = u64;

/// A rectangle in the logical pixels of all the screens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    /// Its left side.
    pub x: i32,
    /// Its top.
    pub y: i32,
    /// How wide it is.
    pub w: i32,
    /// How high it is.
    pub h: i32,
}

impl Rect {
    /// A rectangle by its corner and its size.
    #[must_use]
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    /// This one with `by` taken from every side, never under one pixel.
    #[must_use]
    pub fn inset(self, by: i32) -> Self {
        Self {
            x: self.x + by,
            y: self.y + by,
            w: (self.w - 2 * by).max(1),
            h: (self.h - 2 * by).max(1),
        }
    }

    /// Whether the point is in it.
    #[must_use]
    pub fn contains(self, x: f64, y: f64) -> bool {
        x >= f64::from(self.x)
            && y >= f64::from(self.y)
            && x < f64::from(self.x + self.w)
            && y < f64::from(self.y + self.h)
    }

    fn middle(self) -> (i32, i32) {
        (self.x + self.w / 2, self.y + self.h / 2)
    }

    /// How far a point is from it, zero inside.
    fn away(self, (x, y): (i32, i32)) -> i32 {
        let out = |at: i32, from: i32, size: i32| (from - at).max(at - (from + size - 1)).max(0);
        out(x, self.x, self.w).max(out(y, self.y, self.h))
    }
}

/// A side of something.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// The left one.
    Left,
    /// The right one.
    Right,
    /// The top.
    Top,
    /// The bottom.
    Bottom,
}

/// How the windows of a desktop share the screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sharing {
    /// Each is where it was left, over the others.
    #[default]
    Float,
    /// They split the screen, and a new one takes half of the one in use.
    Tile,
    /// The ones in use are in the middle, and the rest wait small at a side.
    Stage,
}

/// What a window fills.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fill {
    /// Its own place.
    #[default]
    Place,
    /// A part of the room the bars leave.
    Part(Part),
    /// All of that room.
    Room,
    /// The whole screen, over the bars.
    Screen,
}

/// The sides of a window that a resize moves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Edges {
    /// -1 for the left side, 1 for the right one, 0 for neither.
    pub x: i8,
    /// -1 for the top, 1 for the bottom, 0 for neither.
    pub y: i8,
}

/// What surrounds the windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dress {
    /// How high the bar over a window is, for one that draws none itself.
    pub bar: i32,
    /// The room between two windows that split the screen.
    pub gap: i32,
    /// The side where the ones that wait are, left or right.
    pub waiting: Side,
}

impl Default for Dress {
    fn default() -> Self {
        Self {
            bar: 34,
            gap: 10,
            waiting: Side::Left,
        }
    }
}

/// How a window is shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Look {
    /// At its size, for its program.
    #[default]
    Own,
    /// Small, among those that wait at a side.
    Waiting,
    /// Small, with all the others apart from it.
    Spread,
}

/// Where a window is seen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Seen {
    /// The corner of its contents, and the size of them before they are made small.
    pub rect: Rect,
    /// How large it is shown, of its own size.
    pub zoom: f64,
    /// Why.
    pub look: Look,
}

/// The smallest a person can make a window that says no size of its own.
const LEAST: (i32, i32) = (160, 90);

/// How much of a window stays on the screen, however far it is pulled.
const KEPT: i32 = 48;

/// How far a window that has a place given by others is pulled before it leaves it.
const LOOSE: i32 = 10;

/// How near a side of the screen the pointer is for a window to take that part.
const NEAR: i32 = 14;

/// How high the row of desktops over the windows that are spread is.
const SPACES: i32 = 150;

#[derive(Debug)]
#[allow(clippy::struct_excessive_bools)]
struct Window {
    id: WindowId,
    space: SpaceId,
    /// The ones that are in use together have the same.
    group: WindowId,
    /// Where its contents are when it floats, without the bar.
    place: Rect,
    /// The size its program last drew, which may not be the one it was asked.
    drawn: (i32, i32),
    /// The sides the last resize moved, so the others stay still while the
    /// program catches up.
    edges: Edges,
    fill: Fill,
    /// Whether the bar over it is ours.
    barred: bool,
    /// A dialog of another window: it floats over it, also in a split screen.
    parent: Option<WindowId>,
    /// It floats where the others split the screen.
    loose: bool,
    /// It is over all the others.
    above: bool,
    /// It was put away, and is not seen until somebody asks for it.
    hidden: bool,
    /// The sizes its program allows, zero for one it does not say.
    least: (i32, i32),
    most: (i32, i32),
}

/// A window in a person's hand.
#[derive(Clone, Debug)]
struct Held {
    id: WindowId,
    /// The sides that move, or none when all of it does.
    edges: Option<Edges>,
    /// Where it was when it was taken.
    from: Rect,
    /// Where the pointer was.
    at: (i32, i32),
    /// It left the place that others gave it.
    lifted: bool,
    /// The lines that move when it splits the screen, and where each was.
    lines: [Option<(Path, f32)>; 2],
    drop: Option<Drop>,
}

/// What happens to a window when it is let go where the hand is.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Drop {
    /// It takes a side of another, or all of the screen when it is the first.
    Beside(Option<(WindowId, Side)>, Rect),
    /// It fills that.
    Fill(Fill, Rect),
    /// It goes with those that wait.
    Waits,
}

#[derive(Debug)]
struct Space {
    id: SpaceId,
    sharing: Sharing,
    /// How those that split the screen do it.
    tree: Tree,
    /// The group that is in use, where the others wait.
    stage: WindowId,
}

#[derive(Debug)]
struct Screen {
    id: ScreenId,
    whole: Rect,
    /// What the bars of the desktop leave of it.
    room: Rect,
    spaces: Vec<Space>,
    /// Which of them it shows.
    shown: usize,
}

impl Screen {
    fn current(&self) -> &Space {
        &self.spaces[self.shown]
    }
}

/// A desktop as it is told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpaceSeen {
    /// Which one.
    pub id: SpaceId,
    /// The screen it is on.
    pub screen: ScreenId,
    /// Whether the screen shows it.
    pub shown: bool,
    /// How its windows share the screen.
    pub sharing: Sharing,
}

/// All the windows of all the screens.
#[derive(Debug, Default)]
pub struct Arrangement {
    /// From the back to the front.
    windows: Vec<Window>,
    /// The order they came in, which is the one a person goes through them in.
    order: Vec<WindowId>,
    active: Option<WindowId>,
    dress: Dress,
    screens: Vec<Screen>,
    /// The screen that is in use, by its place.
    front: usize,
    next_space: SpaceId,
    /// How a new desktop shares the screen.
    usual: Sharing,
    /// All the windows are apart from each other, to choose one.
    spread: bool,
    held: Option<Held>,
}

/// Screens and desktops.
impl Arrangement {
    /// The place of a screen, and the part of it that bars leave. It comes with a
    /// desktop if it is new.
    ///
    /// On a screen that has another size or place its windows go along, and those that
    /// do not fit any more are made smaller, which are the ones it returns.
    pub fn set_screen(&mut self, id: ScreenId, whole: Rect, room: Rect) -> Vec<WindowId> {
        let known = self.screens.iter_mut().find(|s| s.id == id);
        let was = known.map(|screen| {
            let (all, was) = (screen.whole, screen.room);
            (screen.whole, screen.room) = (whole, room);
            (
                all,
                was,
                screen.spaces.iter().map(|s| s.id).collect::<Vec<_>>(),
            )
        });
        let mut smaller = Vec::new();
        if let Some((all, was, spaces)) = was.as_ref().filter(|(all, ..)| *all != whole) {
            for window in &mut self.windows {
                if !spaces.contains(&window.space) {
                    continue;
                }
                let bar = if window.barred { self.dress.bar } else { 0 };
                let place = &mut window.place;
                // One that a person left half out stays like that.
                let inside = place.x >= was.x
                    && place.y - bar >= was.y
                    && place.x + place.w <= was.x + was.w
                    && place.y + place.h <= was.y + was.h;
                if !inside {
                    place.x += whole.x - all.x;
                    place.y += whole.y - all.y;
                    continue;
                }
                let (w, h) = (place.w.min(room.w), place.h.min(room.h - bar));
                if w < 1 || h < 1 {
                    continue;
                }
                if (w, h) != (place.w, place.h) {
                    smaller.push(window.id);
                }
                // As far from the sides as it was, on a screen of this size.
                let along = |at: i32, free: i32, now: i32| {
                    i64::from(at) * i64::from(now) / i64::from(free.max(1))
                };
                let x = along(place.x - was.x, was.w - place.w, room.w - w);
                let y = along(
                    place.y - bar - was.y,
                    was.h - bar - place.h,
                    room.h - bar - h,
                );
                *place = Rect::new(
                    room.x + i32::try_from(x).unwrap_or_default(),
                    room.y + bar + i32::try_from(y).unwrap_or_default(),
                    w,
                    h,
                );
            }
        } else if was.is_none() {
            let space = self.new_space();
            self.screens.push(Screen {
                id,
                whole,
                room,
                spaces: vec![space],
                shown: 0,
            });
        }
        for at in 0..self.windows.len() {
            self.keep_in_reach(at);
        }
        smaller
    }

    /// Takes a screen out. Its desktops go to the first that is left.
    pub fn drop_screen(&mut self, id: ScreenId) {
        let Some(at) = self.screens.iter().position(|s| s.id == id) else {
            return;
        };
        if self.screens.len() == 1 {
            // With none there is nowhere for the windows to be, so they wait on
            // the last one until another comes.
            return;
        }
        let gone = self.screens.remove(at);
        let (used, spare): (Vec<Space>, Vec<Space>) = gone
            .spaces
            .into_iter()
            .partition(|space| self.windows.iter().any(|w| w.space == space.id));
        drop(spare);
        self.screens[0].spaces.extend(used);
        self.front = self.front.min(self.screens.len() - 1);
        for at in 0..self.windows.len() {
            self.keep_in_reach(at);
        }
        self.settle();
    }

    /// The screen that is in use.
    #[must_use]
    pub fn front(&self) -> Option<ScreenId> {
        self.screens.get(self.front).map(|s| s.id)
    }

    /// The pointer was used on a screen: what opens next opens there.
    pub fn use_screen(&mut self, id: ScreenId) {
        if let Some(at) = self.screens.iter().position(|s| s.id == id) {
            self.front = at;
        }
    }

    /// The desktops of all the screens, in their order.
    pub fn spaces(&self) -> impl Iterator<Item = SpaceSeen> + '_ {
        self.screens.iter().flat_map(|screen| {
            screen
                .spaces
                .iter()
                .enumerate()
                .map(move |(at, space)| SpaceSeen {
                    id: space.id,
                    screen: screen.id,
                    shown: at == screen.shown,
                    sharing: space.sharing,
                })
        })
    }

    fn new_space(&mut self) -> Space {
        self.next_space += 1;
        Space {
            id: self.next_space,
            sharing: self.usual,
            tree: Tree::default(),
            stage: 0,
        }
    }

    /// Adds a desktop after the last one of a screen, or of the one in use.
    pub fn add_space(&mut self, screen: Option<ScreenId>) -> Option<SpaceId> {
        let space = self.new_space();
        let id = space.id;
        let at = screen
            .and_then(|id| self.screens.iter().position(|s| s.id == id))
            .unwrap_or(self.front);
        self.screens.get_mut(at)?.spaces.push(space);
        Some(id)
    }

    /// Takes a desktop out. Its windows go to the one beside it, and the last one of
    /// a screen stays.
    pub fn drop_space(&mut self, id: SpaceId) {
        let Some((screen, at)) = self.find_space(id) else {
            return;
        };
        if self.screens[screen].spaces.len() == 1 {
            return;
        }
        let to = self.screens[screen].spaces[if at == 0 { 1 } else { at - 1 }].id;
        let moved: Vec<WindowId> = self
            .windows
            .iter()
            .filter(|w| w.space == id)
            .map(|w| w.id)
            .collect();
        for window in moved {
            self.send(window, to);
        }
        let screen = &mut self.screens[screen];
        screen.spaces.remove(at);
        if at < screen.shown || screen.shown == screen.spaces.len() {
            screen.shown -= 1;
        }
        self.settle();
    }

    /// Has its screen show a desktop.
    pub fn go(&mut self, id: SpaceId) {
        if let Some((screen, at)) = self.find_space(id) {
            self.screens[screen].shown = at;
            self.front = screen;
            self.settle();
        }
    }

    /// Goes to the next desktop of the screen in use, or to the one before. The ends
    /// do not meet.
    pub fn step(&mut self, back: bool) {
        if let Some(screen) = self.screens.get_mut(self.front) {
            screen.shown = if back {
                screen.shown.saturating_sub(1)
            } else {
                (screen.shown + 1).min(screen.spaces.len() - 1)
            };
            self.settle();
        }
    }

    /// Sends a window and its dialogs to another desktop.
    pub fn send(&mut self, id: WindowId, to: SpaceId) {
        let (Some(at), Some((screen, _))) = (self.find(id), self.find_space(to)) else {
            return;
        };
        let was = self.windows[at].space;
        if was == to {
            return;
        }
        let from = self.find_space(was).map(|(screen, _)| screen);
        for id in self.with_dialogs(id) {
            self.leave_tree(id);
            if let Some(at) = self.find(id) {
                if let Some(from) = from.filter(|from| *from != screen) {
                    let (from, to) = (self.screens[from].whole, self.screens[screen].whole);
                    let place = &mut self.windows[at].place;
                    place.x += to.x - from.x;
                    place.y += to.y - from.y;
                }
                self.windows[at].space = to;
                self.join(at, None, None);
                self.keep_in_reach(at);
            }
        }
        self.settle();
    }

    /// How the windows of the desktop in use share the screen.
    #[must_use]
    pub fn sharing(&self) -> Sharing {
        self.screens
            .get(self.front)
            .map_or(self.usual, |s| s.current().sharing)
    }

    /// Has the windows of the desktop in use share the screen in another way, and
    /// those of the next ones that are made.
    pub fn share(&mut self, sharing: Sharing) {
        self.usual = sharing;
        let front = self.front;
        let Some(screen) = self.screens.get_mut(front) else {
            return;
        };
        let shown = screen.shown;
        let space = &mut screen.spaces[shown];
        space.sharing = sharing;
        space.tree = Tree::default();
        let id = space.id;
        let here: Vec<WindowId> = self
            .order
            .iter()
            .copied()
            .filter(|w| self.find(*w).is_some_and(|at| self.windows[at].space == id))
            .collect();
        for window in here {
            if let Some(at) = self.find(window) {
                if self.windows[at].fill != Fill::Screen {
                    self.windows[at].fill = Fill::Place;
                }
                let owner = self.owner(window);
                self.windows[at].group = owner;
                self.join(at, None, None);
                self.keep_in_reach(at);
            }
        }
        self.stage_active();
    }

    /// Shows all the windows apart from each other, or each in its place.
    pub fn spread(&mut self, spread: bool) {
        self.spread = spread;
        self.held = None;
    }

    /// Whether they are shown so.
    #[must_use]
    pub const fn is_spread(&self) -> bool {
        self.spread
    }

    fn find_space(&self, id: SpaceId) -> Option<(usize, usize)> {
        self.screens.iter().enumerate().find_map(|(screen, s)| {
            let at = s.spaces.iter().position(|space| space.id == id)?;
            Some((screen, at))
        })
    }

    fn space(&self, id: SpaceId) -> Option<&Space> {
        let (screen, at) = self.find_space(id)?;
        Some(&self.screens[screen].spaces[at])
    }

    fn space_mut(&mut self, id: SpaceId) -> Option<&mut Space> {
        let (screen, at) = self.find_space(id)?;
        Some(&mut self.screens[screen].spaces[at])
    }

    fn screen_of(&self, at: usize) -> Option<&Screen> {
        let (screen, _) = self.find_space(self.windows[at].space)?;
        Some(&self.screens[screen])
    }

    /// The screen a point is on, or the nearest to it.
    fn screen_at(&self, point: (i32, i32)) -> Option<usize> {
        (0..self.screens.len()).min_by_key(|at| self.screens[*at].whole.away(point))
    }

    /// The part of a screen that windows have in one of its desktops.
    fn room_in(&self, screen: &Screen, space: &Space) -> Rect {
        let room = screen.room;
        if space.sharing != Sharing::Stage {
            return room;
        }
        let taken = self.strip_in(screen).w + self.dress.gap;
        let x = match self.dress.waiting {
            Side::Right => room.x,
            _ => room.x + taken,
        };
        Rect::new(x, room.y, (room.w - taken).max(1), room.h)
    }

    /// Where the ones that wait are.
    fn strip_in(&self, screen: &Screen) -> Rect {
        let room = screen.room.inset(self.dress.gap);
        let w = (room.w / 9).clamp(96, 230);
        let x = match self.dress.waiting {
            Side::Right => room.x + room.w - w,
            _ => room.x,
        };
        Rect::new(x, room.y, w, room.h)
    }

    fn room_of(&self, at: usize) -> Rect {
        let window = &self.windows[at];
        self.find_space(window.space)
            .map_or_else(Rect::default, |(screen, space)| {
                let screen = &self.screens[screen];
                self.room_in(screen, &screen.spaces[space])
            })
    }
}

/// Windows that come, go and change.
impl Arrangement {
    /// The windows from the back to the front, of every desktop.
    #[must_use]
    pub fn ids(&self) -> Vec<WindowId> {
        let mut order: Vec<usize> = (0..self.windows.len()).collect();
        // Those that split the screen are under the ones that float, and a window
        // that is over all stays there whichever is used.
        order.sort_by_key(|at| {
            let window = &self.windows[*at];
            match () {
                () if window.above => 2,
                () if self.splits(window) && window.fill == Fill::Place => 0,
                () => 1,
            }
        });
        order.into_iter().map(|at| self.windows[at].id).collect()
    }

    /// The window that has the keyboard.
    #[must_use]
    pub const fn active(&self) -> Option<WindowId> {
        self.active
    }

    /// What surrounds them.
    pub fn dress(&mut self, dress: Dress) {
        self.dress = dress;
    }

    /// The part of the screen in use that windows have.
    #[must_use]
    pub fn room(&self) -> Rect {
        self.screens
            .get(self.front)
            .map_or_else(Rect::default, |screen| {
                self.room_in(screen, screen.current())
            })
    }

    /// The part of its screen that a window has, or of the screen in use for one that
    /// is not here.
    #[must_use]
    pub fn room_for(&self, id: WindowId) -> Rect {
        self.find(id)
            .map_or_else(|| self.room(), |at| self.room_of(at))
    }

    /// Puts in a window that drew itself at `size`, in front and active. It goes to
    /// the desktop of its parent, or to the one in use.
    pub fn open(&mut self, id: WindowId, size: (i32, i32), parent: Option<WindowId>, barred: bool) {
        self.close(id);
        let parent = parent.filter(|parent| self.find(*parent).is_some());
        let Some(space) = parent
            .and_then(|parent| self.find(parent))
            .map(|at| self.windows[at].space)
            .or_else(|| Some(self.screens.get(self.front)?.current().id))
        else {
            return;
        };
        let was = self.active.filter(|active| {
            self.find(*active)
                .is_some_and(|at| self.windows[at].space == space)
        });
        self.windows.push(Window {
            id,
            space,
            group: id,
            place: Rect::new(0, 0, size.0.max(1), size.1.max(1)),
            drawn: size,
            edges: Edges::default(),
            fill: Fill::Place,
            barred,
            parent,
            loose: false,
            above: false,
            hidden: false,
            least: (0, 0),
            most: (0, 0),
        });
        let at = self.windows.len() - 1;
        self.windows[at].group = self.owner(id);
        let room = self.room_of(at);
        let bar = if barred { self.dress.bar } else { 0 };
        let size = (size.0.min(room.w).max(1), size.1.min(room.h - bar).max(1));
        self.windows[at].drawn = size;
        self.windows[at].place = self.berth(size, bar, parent, room, space);
        // Beside the one that was active: what comes out of a window is next
        // to it.
        let after = was
            .and_then(|a| self.order.iter().position(|o| *o == a))
            .map_or(self.order.len(), |at| at + 1);
        self.order.insert(after, id);
        self.join(at, was, None);
        self.active = Some(id);
        self.stage_active();
    }

    /// Where a new window goes: over its parent, or in the middle, each a little
    /// further than the one it would cover.
    fn berth(
        &self,
        size: (i32, i32),
        bar: i32,
        parent: Option<WindowId>,
        room: Rect,
        space: SpaceId,
    ) -> Rect {
        let over = parent.and_then(|p| self.rect(p)).unwrap_or(room);
        let (w, h) = size;
        let mut x = over.x + (over.w - w) / 2;
        let mut y = over.y + (over.h - h + bar) / 2;
        let step = bar.max(24);
        let alone = self
            .space(space)
            .is_some_and(|space| space.sharing == Sharing::Stage);
        while !alone
            && self.windows.iter().any(|o| {
                o.space == space
                    && (o.place.x - x).abs() < step / 2
                    && (o.place.y - y).abs() < step / 2
            })
            && x + step + w <= room.x + room.w
            && y + step + h <= room.y + room.h
        {
            x += step;
            y += step;
        }
        Rect::new(x.max(room.x), y.max(room.y + bar), w, h)
    }

    /// Takes a window out. The keyboard goes to the one that comes to the front.
    pub fn close(&mut self, id: WindowId) {
        self.leave_tree(id);
        self.windows.retain(|w| w.id != id);
        self.held.take_if(|held| held.id == id);
        self.order.retain(|o| *o != id);
        self.settle();
    }

    /// Brings a window to the front with its dialogs over it, and gives it the
    /// keyboard. Its desktop is shown, and it comes back if it was put away.
    pub fn focus(&mut self, id: WindowId) {
        let Some(at) = self.find(id) else { return };
        self.spread = false;
        let space = self.windows[at].space;
        if let Some((screen, at)) = self.find_space(space) {
            self.screens[screen].shown = at;
            self.front = screen;
        }
        if std::mem::take(&mut self.windows[at].hidden) {
            let beside = self.active;
            self.join(at, beside, None);
        }
        let with = self.with_dialogs(id);
        // Stable, so those that go up keep the order they had among them.
        self.windows
            .sort_by_key(|w| with.iter().position(|i| *i == w.id).map_or(0, |at| at + 1));
        self.active = Some(id);
        self.stage_active();
    }

    /// A window, and what hangs from it.
    fn with_dialogs(&self, id: WindowId) -> Vec<WindowId> {
        let mut with = vec![id];
        let mut seen = 0;
        while let Some(of) = with.get(seen).copied() {
            let more: Vec<WindowId> = self
                .windows
                .iter()
                .filter(|w| w.parent == Some(of) && !with.contains(&w.id))
                .map(|w| w.id)
                .collect();
            with.extend(more);
            seen += 1;
        }
        with
    }

    /// The window a dialog is of, and of that one, up to one that is no dialog.
    fn owner(&self, id: WindowId) -> WindowId {
        let mut of = id;
        for _ in 0..self.windows.len() {
            match self.find(of).and_then(|at| self.windows[at].parent) {
                Some(parent) if self.find(parent).is_some() => of = parent,
                _ => break,
            }
        }
        of
    }

    /// Puts a window away until somebody asks for it.
    pub fn hide(&mut self, id: WindowId) {
        for id in self.with_dialogs(id) {
            self.leave_tree(id);
            if let Some(at) = self.find(id) {
                self.windows[at].hidden = true;
            }
        }
        self.settle();
    }

    /// Gives the keyboard to the window in front of what is shown, when the one that
    /// had it is not there any more.
    fn settle(&mut self) {
        let fits = |id: WindowId| {
            self.find(id).is_some_and(|at| {
                self.is_shown(at)
                    && self
                        .screen_of(at)
                        .is_some_and(|s| Some(s.id) == self.front())
            })
        };
        if self.active.is_none_or(|active| !fits(active)) {
            self.active = self.ids().into_iter().rfind(|id| fits(*id)).or_else(|| {
                // Of those that wait, when none is in use.
                self.windows
                    .iter()
                    .rev()
                    .filter(|w| !w.hidden)
                    .find(|w| {
                        self.screens
                            .get(self.front)
                            .is_some_and(|s| s.current().id == w.space)
                    })
                    .map(|w| w.id)
            });
        }
        self.stage_active();
    }

    /// The group of the active window is the one in use.
    fn stage_active(&mut self) {
        if let Some(at) = self.active.and_then(|id| self.find(id)) {
            let (space, group) = (self.windows[at].space, self.windows[at].group);
            if let Some(space) = self.space_mut(space) {
                space.stage = group;
            }
        }
    }

    /// Takes a window to those that split the screen, when its desktop is so.
    fn join(&mut self, at: usize, beside: Option<WindowId>, side: Option<Side>) {
        let window = &self.windows[at];
        if !self.splits(window) || window.hidden {
            return;
        }
        let (id, space, area) = (window.id, window.space, self.tiles_of(at));
        let gap = self.dress.gap;
        let Some(tree) = self.space_mut(space).map(|space| &mut space.tree) else {
            return;
        };
        if tree.contains(id) {
            return;
        }
        let beside = beside
            .filter(|other| tree.contains(*other))
            .or_else(|| tree.ids().last().copied());
        let side = side.unwrap_or_else(|| {
            // Across the longer side of what is split, so none gets too narrow.
            let wide = tree
                .rects(area, gap)
                .into_iter()
                .find(|(other, _)| Some(*other) == beside)
                .is_none_or(|(_, rect)| rect.w >= rect.h);
            if wide { Side::Right } else { Side::Bottom }
        });
        tree.add(id, beside, side);
    }

    fn leave_tree(&mut self, id: WindowId) {
        for space in self.screens.iter_mut().flat_map(|s| &mut s.spaces) {
            space.tree.remove(id);
        }
    }

    /// The window a person goes to from the active one: the next of its desktop, or
    /// the one before.
    pub fn cycle(&mut self, back: bool) {
        let here: Vec<WindowId> = self
            .order
            .iter()
            .copied()
            .filter(|id| {
                self.find(*id).is_some_and(|at| {
                    let window = &self.windows[at];
                    !window.hidden
                        && self
                            .screen_of(at)
                            .is_some_and(|s| s.current().id == window.space)
                })
            })
            .collect();
        let count = here.len();
        let Some(at) = here.iter().position(|id| Some(*id) == self.active) else {
            return;
        };
        self.focus(here[if back { at + count - 1 } else { at + 1 } % count]);
    }

    /// The nearest window of what is shown towards a side of another.
    #[must_use]
    pub fn neighbour(&self, id: WindowId, side: Side) -> Option<WindowId> {
        let from = self.rect(id)?;
        let (x, y) = from.middle();
        (0..self.windows.len())
            .filter(|at| {
                let window = &self.windows[*at];
                window.id != id && self.is_shown(*at) && self.look(*at) == Look::Own
            })
            .filter_map(|at| {
                let to = self.rect_at(at);
                let (tx, ty) = to.middle();
                let (along, across) = match side {
                    Side::Left => (x - tx, ty - y),
                    Side::Right => (tx - x, ty - y),
                    Side::Top => (y - ty, tx - x),
                    Side::Bottom => (ty - y, tx - x),
                };
                // One that is more beside than towards there is not there.
                // Of two as near, the one that came first.
                (along > 0).then(|| ((along + 2 * across.abs()) / 16, self.windows[at].id))
            })
            .min()
            .map(|(_, id)| id)
    }

    /// Takes a window one place towards a side: it trades with the one there when
    /// they split the screen, and takes that half when it floats.
    pub fn shift(&mut self, id: WindowId, side: Side) {
        let Some(at) = self.find(id) else { return };
        if self.splits(&self.windows[at]) && self.windows[at].fill == Fill::Place {
            let to = self.neighbour(id, side).filter(|to| self.in_tree(*to));
            let space = self.windows[at].space;
            if let (Some(to), Some(space)) = (to, self.space_mut(space)) {
                space.tree.swap(id, to);
            }
            return;
        }
        self.windows[at].fill = halved(self.windows[at].fill, side);
    }

    fn in_tree(&self, id: WindowId) -> bool {
        self.find(id)
            .and_then(|at| self.space(self.windows[at].space))
            .is_some_and(|space| space.tree.contains(id))
    }

    /// Trades the places of a window and the largest of a split screen.
    pub fn promote(&mut self, id: WindowId) {
        let Some(at) = self.find(id) else { return };
        let (space, area, gap) = (self.windows[at].space, self.tiles_of(at), self.dress.gap);
        if let Some(space) = self.space_mut(space) {
            let mut rects = space.tree.rects(area, gap);
            // The largest has no better place, so the next one takes its own.
            rects.sort_by_key(|(_, r)| std::cmp::Reverse(i64::from(r.w) * i64::from(r.h)));
            let with = match &rects[..] {
                [(first, _), (second, _), ..] if *first == id => *second,
                [(first, _), ..] => *first,
                [] => return,
            };
            space.tree.swap(id, with);
        }
    }

    /// What was beside a window in a split screen goes under it, or back.
    pub fn turn(&mut self, id: WindowId) {
        if let Some(at) = self.find(id) {
            let space = self.windows[at].space;
            if let Some(space) = self.space_mut(space) {
                space.tree.turn(id);
            }
        }
    }

    /// Gives all that split the screen in use the same room.
    pub fn even(&mut self) {
        if let Some(screen) = self.screens.get_mut(self.front) {
            let shown = screen.shown;
            screen.spaces[shown].tree.even();
        }
    }

    /// Has a window float where the others split the screen, or split it again.
    pub fn loosen(&mut self, id: WindowId, loose: bool) {
        let Some(at) = self.find(id) else { return };
        if loose {
            let seen = self.rect_at(at);
            self.leave_tree(id);
            self.windows[at].loose = true;
            self.windows[at].fill = Fill::Place;
            // Over where it was, and smaller, so it shows that it is loose.
            let (x, y) = seen.middle();
            let (w, h) = (
                self.windows[at].place.w.min(seen.w),
                self.windows[at].place.h.min(seen.h),
            );
            self.windows[at].place = Rect::new(x - w / 2, y - h / 2, w, h);
            self.keep_in_reach(at);
        } else {
            self.windows[at].loose = false;
            self.windows[at].fill = Fill::Place;
            self.join(at, None, None);
        }
    }

    /// Whether a window floats where the others split the screen.
    #[must_use]
    pub fn is_loose(&self, id: WindowId) -> bool {
        self.find(id).is_some_and(|at| self.windows[at].loose)
    }

    /// Has a window be over all the others, or not any more.
    pub fn raise(&mut self, id: WindowId, above: bool) {
        if let Some(at) = self.find(id) {
            self.windows[at].above = above;
        }
    }

    /// Whether a window is over all the others.
    #[must_use]
    pub fn is_above(&self, id: WindowId) -> bool {
        self.find(id).is_some_and(|at| self.windows[at].above)
    }
}

/// The half at a side, or what a second time there makes of it: from the top half to
/// all of the room, and from a half at a side to a corner of it.
fn halved(fill: Fill, side: Side) -> Fill {
    let now = match fill {
        Fill::Part(part) => part.name(),
        _ => "",
    };
    let to = match (side, now) {
        (Side::Top, "top" | "") if fill != Fill::Room => return Fill::Room,
        (Side::Top, "left") | (Side::Left, "top") => "top_left",
        (Side::Top, "right") | (Side::Right, "top") => "top_right",
        (Side::Bottom, "left") | (Side::Left, "bottom") => "bottom_left",
        (Side::Bottom, "right") | (Side::Right, "bottom") => "bottom_right",
        (Side::Bottom, _) if fill == Fill::Room => return Fill::Place,
        (Side::Left, _) => "left",
        (Side::Right, _) => "right",
        (Side::Top, _) => "top",
        (Side::Bottom, _) => "bottom",
    };
    Part::named(to).map_or(fill, Fill::Part)
}

/// A window in the hand.
impl Arrangement {
    /// Takes hold of a window with the pointer at a place: of all of it, or of some
    /// of its sides. Whether there was something to take.
    pub fn hold(&mut self, id: WindowId, edges: Option<Edges>, at: (i32, i32)) -> bool {
        let Some(window) = self.find(id) else {
            return false;
        };
        if self.windows[window].fill == Fill::Screen || self.look(window) != Look::Own {
            return false;
        }
        // From where it is seen, so that one still catching up does not jump.
        let seen = self.rect_at(window);
        let floats = self.floats(window);
        let mut lines = [None, None];
        if let Some(edges) = edges {
            if self.windows[window].fill != Fill::Place || floats {
                // One that filled a part has a size of its own from now on.
                self.windows[window].fill = Fill::Place;
                self.windows[window].edges = edges;
                self.windows[window].place = seen;
            } else if let Some(space) = self.space(self.windows[window].space) {
                lines = space.tree.lines(id, edges);
            }
        } else if floats {
            self.windows[window].edges = Edges::default();
            self.windows[window].place = seen;
        }
        self.held = Some(Held {
            id,
            edges,
            from: seen,
            at,
            lifted: floats,
            lines,
            drop: None,
        });
        true
    }

    /// Pulls what is held so many pixels from where it was taken.
    pub fn pull(&mut self, dx: i32, dy: i32) {
        let Some(mut held) = self.held.take() else {
            return;
        };
        if let Some(at) = self.find(held.id) {
            match held.edges {
                Some(edges) => self.stretch(at, &held, edges, (dx, dy)),
                None => self.carry(at, &mut held, (dx, dy)),
            }
            self.held = Some(held);
        }
    }

    /// Moves all of a window, which leaves the place that others gave it.
    fn carry(&mut self, at: usize, held: &mut Held, (dx, dy): (i32, i32)) {
        let pointer = (held.at.0 + dx, held.at.1 + dy);
        if !held.lifted {
            if dx.abs().max(dy.abs()) < LOOSE {
                return;
            }
            held.lifted = true;
            self.leave_tree(held.id);
            let window = &mut self.windows[at];
            window.fill = Fill::Place;
            window.edges = Edges::default();
            let (w, h) = (window.place.w, window.place.h);
            // The hand stays over the same part of its bar.
            let along = (held.at.0 - held.from.x) * w / held.from.w.max(1);
            held.from = Rect::new(held.at.0 - along, held.from.y, w, h);
            window.place = held.from;
            window.drawn = (w, h);
        }
        if let Some(screen) = self.screen_at(pointer) {
            let to = self.screens[screen].current().id;
            if self.windows[at].space != to {
                for id in self.with_dialogs(held.id) {
                    if let Some(at) = self.find(id) {
                        self.windows[at].space = to;
                    }
                }
                self.front = screen;
            }
        }
        let from = held.from;
        self.windows[at].place = Rect::new(from.x + dx, from.y + dy, from.w, from.h);
        self.keep_in_reach(at);
        held.drop = self.drop_at(at, pointer);
    }

    /// Moves some sides of a window, or the lines it shares with others.
    fn stretch(&mut self, at: usize, held: &Held, edges: Edges, (dx, dy): (i32, i32)) {
        if held.lines.iter().any(Option::is_some) {
            let (space, area, gap) = (self.windows[at].space, self.tiles_of(at), self.dress.gap);
            if let Some(space) = self.space_mut(space) {
                for (path, share) in held.lines.iter().flatten() {
                    space.tree.move_line(path, *share, (dx, dy), area, gap);
                }
            }
            return;
        }
        if !self.floats(at) {
            return;
        }
        let from = held.from;
        let window = &mut self.windows[at];
        let side = |size: i32, edge: i8, by: i32, least: i32, most: i32| {
            if edge == 0 {
                return size;
            }
            let most = if most > 0 { most } else { i32::MAX };
            (size + i32::from(edge) * by).clamp(least.max(1), most.max(least).max(1))
        };
        let least = |asked: i32, usual: i32, was: i32| {
            if asked > 0 { asked } else { usual.min(was) }
        };
        let w = side(
            from.w,
            edges.x,
            dx,
            least(window.least.0, LEAST.0, from.w),
            window.most.0,
        );
        let h = side(
            from.h,
            edges.y,
            dy,
            least(window.least.1, LEAST.1, from.h),
            window.most.1,
        );
        window.place = Rect::new(
            if edges.x < 0 {
                from.x + from.w - w
            } else {
                from.x
            },
            if edges.y < 0 {
                from.y + from.h - h
            } else {
                from.y
            },
            w,
            h,
        );
    }

    /// What becomes of a window that is let go with the pointer there.
    fn drop_at(&self, at: usize, pointer: (i32, i32)) -> Option<Drop> {
        let window = &self.windows[at];
        if window.parent.is_some() {
            return None;
        }
        let screen = self.screen_of(at)?;
        let space = screen.current();
        let (x, y) = (f64::from(pointer.0), f64::from(pointer.1));
        if space.sharing == Sharing::Tile && !window.loose {
            let area = self.tiles_in(screen, space);
            let rects = space.tree.rects(area, self.dress.gap);
            if rects.is_empty() {
                return Some(Drop::Beside(None, area));
            }
            let (id, rect) = rects.iter().find(|(_, rect)| rect.contains(x, y))?;
            let side = nearest(*rect, pointer);
            return Some(Drop::Beside(Some((*id, side)), half(*rect, side)));
        }
        if space.sharing == Sharing::Stage && self.strip_in(screen).contains(x, y) {
            return Some(Drop::Waits);
        }
        let whole = screen.whole;
        let room = self.room_in(screen, space);
        let near = |at: i32, from: i32, size: i32| {
            i32::from(at >= from + size - NEAR) - i32::from(at < from + NEAR)
        };
        // A corner is easier to reach than it is small.
        let far = |at: i32, from: i32, size: i32| {
            i32::from(at >= from + size - size / 5) - i32::from(at < from + size / 5)
        };
        let name = match (
            near(pointer.0, whole.x, whole.w),
            near(pointer.1, whole.y, whole.h),
        ) {
            (0, -1) if far(pointer.0, whole.x, whole.w) == 0 => {
                return Some(Drop::Fill(Fill::Room, room.inset(self.dress.gap)));
            }
            (0, 0) => return None,
            (0, down) => match (far(pointer.0, whole.x, whole.w), down) {
                (-1, -1) => "top_left",
                (1, -1) => "top_right",
                (-1, _) => "bottom_left",
                (1, _) => "bottom_right",
                _ => "bottom",
            },
            (across, _) => match (across, far(pointer.1, whole.y, whole.h)) {
                (-1, -1) => "top_left",
                (-1, 1) => "bottom_left",
                (-1, _) => "left",
                (_, -1) => "top_right",
                (_, 1) => "bottom_right",
                _ => "right",
            },
        };
        let part = Part::named(name)?;
        Some(Drop::Fill(Fill::Part(part), part.of(room, self.dress.gap)))
    }

    /// Lets go of what is held, which goes to the place that was marked.
    pub fn release(&mut self) {
        let Some(held) = self.held.take() else { return };
        let Some(at) = self.find(held.id) else { return };
        match held.drop {
            Some(Drop::Beside(beside, _)) => {
                let (beside, side) = beside.unzip();
                self.join(at, beside, side);
            }
            Some(Drop::Fill(fill, _)) => {
                // Its place is where it was before the hand took it to the side.
                self.windows[at].fill = fill;
                if !self.screens.is_empty() {
                    let room = self.room_of(at);
                    let place = &mut self.windows[at].place;
                    place.x = place
                        .x
                        .clamp(room.x, (room.x + room.w - place.w).max(room.x));
                }
            }
            Some(Drop::Waits) => {
                let id = held.id;
                let was = std::mem::replace(&mut self.windows[at].group, id);
                let space = self.windows[at].space;
                // Who it was used with goes on, or the last one that waited comes.
                let next = self
                    .windows
                    .iter()
                    .filter(|w| w.space == space && w.group != id && !w.hidden)
                    .max_by_key(|w| w.group == was)
                    .map(|w| w.id);
                if let Some(next) = next {
                    self.active = Some(next);
                    self.stage_active();
                }
            }
            None if held.edges.is_none() && held.lifted => {
                // Left in the middle of others that wait, it is used with the ones
                // that are in use.
                self.join(at, None, None);
            }
            None => {}
        }
    }

    /// The window that is held, and by which sides when not by all of it.
    #[must_use]
    pub fn held(&self) -> Option<(WindowId, Option<Edges>)> {
        self.held.as_ref().map(|held| (held.id, held.edges))
    }

    /// The place that what is held takes when it is let go.
    #[must_use]
    pub fn hint(&self) -> Option<Rect> {
        match self.held.as_ref()?.drop? {
            Drop::Beside(_, rect) | Drop::Fill(_, rect) => Some(rect),
            Drop::Waits => None,
        }
    }

    /// Where a window would be if it filled that.
    #[must_use]
    pub fn would_be(&self, id: WindowId, fill: Fill) -> Option<Rect> {
        let at = self.find(id)?;
        Some(match fill {
            Fill::Screen => self.screen_of(at)?.whole,
            Fill::Room => self.room_of(at).inset(self.dress.gap),
            Fill::Part(part) => part.of(self.room_of(at), self.dress.gap),
            Fill::Place => self.rect_at(at),
        })
    }

    /// Has a window of those that wait be used with the ones in use.
    pub fn bring(&mut self, id: WindowId) {
        let Some(at) = self.find(id) else { return };
        let Some(stage) = self.space(self.windows[at].space).map(|s| s.stage) else {
            return;
        };
        for id in self.with_dialogs(id) {
            if let Some(at) = self.find(id) {
                self.windows[at].group = stage;
            }
        }
        self.focus(id);
    }
}

/// What a window is asked and what is seen of it.
impl Arrangement {
    /// Has a window fill something else, or go back to its place.
    pub fn fill(&mut self, id: WindowId, fill: Fill) {
        if let Some(at) = self.find(id) {
            self.windows[at].fill = fill;
            // A part of the screen is given by hand, so it is not one of those that
            // split it.
            if matches!(fill, Fill::Part(_)) && self.splits(&self.windows[at]) {
                self.leave_tree(id);
                self.windows[at].loose = true;
            }
        }
    }

    /// What a window fills.
    #[must_use]
    pub fn filling(&self, id: WindowId) -> Fill {
        self.find(id)
            .map_or(Fill::Place, |at| self.windows[at].fill)
    }

    /// The size a program drew its window at. One that floats and was not asked
    /// for another keeps it.
    pub fn drew(&mut self, id: WindowId, size: (i32, i32), asked: bool) {
        let Some(at) = self.find(id) else { return };
        let floats = self.floats(at);
        let window = &mut self.windows[at];
        window.drawn = size;
        if floats && !asked && window.edges == Edges::default() {
            (window.place.w, window.place.h) = size;
        }
    }

    /// The sizes a program allows, zero for one it does not say. One that has only
    /// one size does not split the screen.
    pub fn limit(&mut self, id: WindowId, least: (i32, i32), most: (i32, i32)) {
        if let Some(at) = self.find(id) {
            let window = &mut self.windows[at];
            let new = window.least != least || window.most != most;
            (window.least, window.most) = (least, most);
            if new && most.0 > 0 && most.1 > 0 && least == most && !window.loose {
                window.loose = true;
                self.leave_tree(id);
            }
        }
    }

    /// Whether the bar over a window is ours.
    pub fn bar(&mut self, id: WindowId, barred: bool) {
        if let Some(at) = self.find(id) {
            self.windows[at].barred = barred;
        }
    }

    /// How high the bar over a window is now: none on the whole screen.
    #[must_use]
    pub fn bar_of(&self, id: WindowId) -> i32 {
        self.find(id).map_or(0, |at| self.bar_at(at))
    }

    /// Whether a window is where a person left it, and not where others have it be.
    #[must_use]
    pub fn is_floating(&self, id: WindowId) -> bool {
        self.find(id).is_some_and(|at| self.floats(at))
    }

    /// The desktop of a window.
    #[must_use]
    pub fn space_of(&self, id: WindowId) -> Option<SpaceId> {
        self.find(id).map(|at| self.windows[at].space)
    }

    /// Whether a window was put away.
    #[must_use]
    pub fn is_hidden(&self, id: WindowId) -> bool {
        self.find(id).is_some_and(|at| self.windows[at].hidden)
    }

    /// Where the contents of a window are, without the bar.
    #[must_use]
    pub fn rect(&self, id: WindowId) -> Option<Rect> {
        self.find(id).map(|at| self.rect_at(at))
    }

    /// The size a window is to be drawn at, which its program is asked for.
    #[must_use]
    pub fn wanted(&self, id: WindowId) -> Option<(i32, i32)> {
        let at = self.find(id)?;
        let rect = self.target(at);
        Some((rect.w, rect.h))
    }

    /// Where each window that is shown is, and how large.
    #[must_use]
    pub fn seen(&self) -> Vec<(WindowId, Seen)> {
        let mut seen: Vec<(WindowId, Seen)> = Vec::new();
        let ids = self.ids();
        for screen in &self.screens {
            let space = screen.current();
            let here: Vec<usize> = ids
                .iter()
                .filter_map(|id| self.find(*id))
                .filter(|at| {
                    let window = &self.windows[*at];
                    window.space == space.id && !window.hidden
                })
                .collect();
            if self.spread {
                let frames: Vec<Rect> = here.iter().map(|at| self.frame_at(*at)).collect();
                let mut area = screen.room.inset(3 * self.dress.gap);
                let over = SPACES.min(area.h / 4);
                area.y += over;
                area.h -= over;
                let places = places::spread(&frames, area, 4 * self.dress.gap);
                seen.extend(
                    here.iter()
                        .zip(places)
                        .map(|(at, small)| self.made_small(*at, small, Look::Spread)),
                );
                continue;
            }
            let waiting = self.waiting(space, &here);
            let groups: Vec<Vec<Rect>> = waiting
                .iter()
                .map(|group| group.iter().map(|at| self.frame_at(*at)).collect())
                .collect();
            let strip = self.strip_in(screen);
            let places = places::strip(&groups, strip, self.dress.waiting, 2 * self.dress.gap);
            for (group, places) in waiting.iter().zip(places) {
                for (at, small) in group.iter().zip(places) {
                    if let Some(small) = small {
                        seen.push(self.made_small(*at, small, Look::Waiting));
                    }
                }
            }
            seen.extend(
                here.iter()
                    .filter(|at| self.look(**at) == Look::Own)
                    .map(|at| {
                        let rect = self.rect_at(*at);
                        let (zoom, look) = (1.0, Look::Own);
                        (self.windows[*at].id, Seen { rect, zoom, look })
                    }),
            );
        }
        // The one in the hand is over them all.
        if let Some(held) = self.held.as_ref().filter(|held| held.edges.is_none())
            && let Some(at) = seen.iter().position(|(id, _)| *id == held.id)
        {
            let held = seen.remove(at);
            seen.push(held);
        }
        seen
    }

    fn made_small(&self, at: usize, small: Small, look: Look) -> (WindowId, Seen) {
        let frame = self.frame_at(at);
        let bar = self.bar_at(at);
        #[allow(clippy::cast_possible_truncation)]
        let under = (f64::from(bar) * small.zoom).round() as i32;
        let rect = Rect::new(small.x, small.y + under, frame.w, frame.h - bar);
        let zoom = small.zoom;
        (self.windows[at].id, Seen { rect, zoom, look })
    }

    /// The groups that wait, the one that was used last before the others.
    fn waiting(&self, space: &Space, here: &[usize]) -> Vec<Vec<usize>> {
        let mut groups: Vec<(WindowId, Vec<usize>)> = Vec::new();
        for at in here.iter().rev() {
            if self.look(*at) != Look::Waiting {
                continue;
            }
            let group = self.windows[*at].group;
            match groups.iter_mut().find(|(id, _)| *id == group) {
                Some((_, windows)) => windows.insert(0, *at),
                None => groups.push((group, vec![*at])),
            }
        }
        debug_assert!(groups.iter().all(|(id, _)| *id != space.stage));
        groups.into_iter().map(|(_, windows)| windows).collect()
    }

    /// The window whose contents are at the point, the front one first.
    #[must_use]
    pub fn at(&self, x: f64, y: f64) -> Option<(WindowId, Rect)> {
        self.seen()
            .into_iter()
            .rev()
            .filter(|(_, seen)| seen.look == Look::Own)
            .map(|(id, seen)| (id, seen.rect))
            .find(|(_, rect)| rect.contains(x, y))
    }

    fn find(&self, id: WindowId) -> Option<usize> {
        self.windows.iter().position(|w| w.id == id)
    }

    /// Whether a window is among those that its screen shows at their size.
    fn is_shown(&self, at: usize) -> bool {
        let window = &self.windows[at];
        !window.hidden
            && self.look(at) != Look::Waiting
            && self
                .screen_of(at)
                .is_some_and(|screen| screen.current().id == window.space)
    }

    /// Whether it waits, without asking how all of them are shown.
    fn look(&self, at: usize) -> Look {
        let window = &self.windows[at];
        let held = self.held.as_ref().is_some_and(|held| held.id == window.id);
        match self.space(window.space) {
            _ if self.spread => Look::Spread,
            Some(space)
                if space.sharing == Sharing::Stage && window.group != space.stage && !held =>
            {
                Look::Waiting
            }
            _ => Look::Own,
        }
    }

    fn floats(&self, at: usize) -> bool {
        let window = &self.windows[at];
        window.fill == Fill::Place && (!self.splits(window) || !self.in_tree(window.id))
    }

    /// Whether a window is one of those that split the screen.
    fn splits(&self, window: &Window) -> bool {
        !window.loose
            && window.parent.is_none()
            && self
                .space(window.space)
                .is_some_and(|space| space.sharing == Sharing::Tile)
    }

    fn bar_at(&self, at: usize) -> i32 {
        let window = &self.windows[at];
        if window.barred && window.fill != Fill::Screen {
            self.dress.bar
        } else {
            0
        }
    }

    /// The part of the screen that is split.
    fn tiles_in(&self, screen: &Screen, space: &Space) -> Rect {
        self.room_in(screen, space).inset(self.dress.gap)
    }

    fn tiles_of(&self, at: usize) -> Rect {
        self.room_of(at).inset(self.dress.gap)
    }

    /// Where a window goes, when its program has drawn what it was asked.
    fn target(&self, at: usize) -> Rect {
        let window = &self.windows[at];
        let bar = self.bar_at(at);
        let under_bar = |r: Rect| Rect::new(r.x, r.y + bar, r.w, (r.h - bar).max(1));
        match window.fill {
            Fill::Screen => self.screen_of(at).map_or(window.place, |s| s.whole),
            Fill::Room => under_bar(self.room_of(at)),
            Fill::Part(part) => under_bar(part.of(self.room_of(at), self.dress.gap)),
            Fill::Place => self
                .space(window.space)
                .filter(|_| self.splits(window))
                .and_then(|space| {
                    space
                        .tree
                        .rects(self.tiles_of(at), self.dress.gap)
                        .into_iter()
                        .find(|(id, _)| *id == window.id)
                })
                .map_or(window.place, |(_, rect)| under_bar(rect)),
        }
    }

    /// Where a window is when it is at its size: where it goes, but for one that
    /// floats and whose program has not caught up with a resize, which keeps still
    /// the sides that are not being moved.
    fn rect_at(&self, at: usize) -> Rect {
        let target = self.target(at);
        if !self.floats(at) {
            return target;
        }
        let window = &self.windows[at];
        let (w, h) = window.drawn;
        Rect::new(
            if window.edges.x < 0 {
                target.x + target.w - w
            } else {
                target.x
            },
            if window.edges.y < 0 {
                target.y + target.h - h
            } else {
                target.y
            },
            w,
            h,
        )
    }

    /// The same with its bar.
    fn frame_at(&self, at: usize) -> Rect {
        let rect = self.rect_at(at);
        let bar = self.bar_at(at);
        Rect::new(rect.x, rect.y - bar, rect.w, rect.h + bar)
    }

    /// Leaves enough of a window on its screen to pull it back by.
    fn keep_in_reach(&mut self, at: usize) {
        let bar = if self.windows[at].barred {
            self.dress.bar
        } else {
            0
        };
        let room = self.room_of(at);
        if room.w <= 1 || room.h <= 1 {
            return;
        }
        let place = &mut self.windows[at].place;
        let kept = KEPT.min(place.w);
        place.x = place
            .x
            .clamp(room.x + kept - place.w, room.x + room.w - kept);
        let top = room.y + bar;
        place.y = place
            .y
            .clamp(top, (room.y + room.h - KEPT.min(place.h)).max(top));
    }
}

/// The side of a rectangle that a point in it is nearest to, for its shape.
fn nearest(rect: Rect, (x, y): (i32, i32)) -> Side {
    let along = |at: i32, from: i32, size: i32| f64::from(at - from) / f64::from(size.max(1));
    let (x, y) = (along(x, rect.x, rect.w), along(y, rect.y, rect.h));
    let sides = [
        (x, Side::Left),
        (1.0 - x, Side::Right),
        (y, Side::Top),
        (1.0 - y, Side::Bottom),
    ];
    sides
        .into_iter()
        .min_by(|one, other| one.0.total_cmp(&other.0))
        .map_or(Side::Right, |(_, side)| side)
}

/// The half of a rectangle at a side.
fn half(rect: Rect, side: Side) -> Rect {
    let Rect { x, y, w, h } = rect;
    match side {
        Side::Left => Rect::new(x, y, w / 2, h),
        Side::Right => Rect::new(x + w - w / 2, y, w / 2, h),
        Side::Top => Rect::new(x, y, w, h / 2),
        Side::Bottom => Rect::new(x, y + h - h / 2, w, h / 2),
    }
}

#[cfg(test)]
mod tests;
