//! Which surface is which: what a program draws into (RFC-0068 §5, §6).
//!
//! A Byard program has always drawn into one window. RFC-0068 lets it own
//! several surfaces (windows, panels, popups) that share one interpreter, and
//! this module holds the three small types the engine and the relay use to tell
//! them apart:
//!
//! - [`SurfaceId`], which surface an event, a frame or a change is about.
//!   [`SurfaceId::MAIN`] is the one implicit window every program has today and
//!   the only one anything creates yet.
//! - [`SurfaceSpec`], what a surface is made of (a `Window`'s title, size,
//!   bounds and flags).
//! - [`SurfaceChange`], a request from the logic thread to the main thread to
//!   create, reconfigure or destroy a surface, because only the main thread may
//!   touch the platform's windows.
//!
//! None of it costs a single-surface program anything: `MAIN` is a constant, and
//! the relay keeps its slot inline.

use super::panel::{InputRegion, LayerSpec};
use super::popup::PopupSpec;

/// Which surface something belongs to.
///
/// A small integer, `Copy` and cheap to compare. `0` is [`SurfaceId::MAIN`]; a
/// program that never creates another surface never sees any other value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SurfaceId(u32);

impl SurfaceId {
    /// The one implicit window of a single-surface program, and the first
    /// surface of any other.
    pub const MAIN: Self = Self(0);

    /// The surface with this number. `0` is [`SurfaceId::MAIN`].
    #[must_use]
    pub const fn new(index: u32) -> Self {
        Self(index)
    }

    /// The number this id was made from.
    #[must_use]
    pub const fn index(self) -> u32 {
        self.0
    }

    /// Whether this is [`SurfaceId::MAIN`].
    #[must_use]
    pub const fn is_main(self) -> bool {
        self.0 == 0
    }
}

/// How long a surface stays hidden before its GPU targets are released, so
/// a quick window switch does not thrash (RFC-0072 §3).
pub const HIDDEN_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// How long a surface that can be seen goes without a frame before its redraw
/// target is released. Longer than any pause between two things a person does
/// in a row, since the frame after it is drawn whole.
pub const REST_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// Whether a surface can be seen on screen (RFC-0072 §3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SurfaceVisibility {
    /// At least part of the surface is visible.
    #[default]
    Visible,
    /// Fully covered, on another workspace, app-hidden, or a Wayland surface
    /// whose frame callbacks stopped arriving. Stops drawing and drops its
    /// incremental redraw target after [`HIDDEN_GRACE`], but keeps its
    /// swapchain so window switchers (such as macOS Mission Control) still
    /// have its layer contents.
    Hidden,
    /// Minimised: shows nothing at all. After [`HIDDEN_GRACE`] it drops both
    /// its incremental redraw target and its swapchain (reconfigured to 1x1).
    Minimised,
}

impl SurfaceVisibility {
    /// Whether the surface is visible.
    #[must_use]
    pub const fn is_visible(self) -> bool {
        matches!(self, Self::Visible)
    }

    /// Whether the surface is hidden (occluded, app-hidden, stalled or minimised).
    #[must_use]
    pub const fn is_hidden(self) -> bool {
        !self.is_visible()
    }

    /// Whether the surface is minimised.
    #[must_use]
    pub const fn is_minimised(self) -> bool {
        matches!(self, Self::Minimised)
    }
}

/// Whether a window keeps the platform's title bar (RFC-0073 §1).
///
/// `.hidden` draws the app's content under where the title bar was and keeps
/// the platform's window buttons (the traffic lights on macOS, the caption
/// buttons on Windows).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Titlebar {
    /// The platform draws its title bar, as it always has.
    #[default]
    Visible,
    /// The content fills the title bar's area; the platform's buttons stay
    /// over it.
    Hidden,
}

impl Titlebar {
    /// The keyword a byld program writes it with (`.visible` or `.hidden`).
    #[must_use]
    pub const fn keyword(self) -> &'static str {
        match self {
            Self::Visible => "visible",
            Self::Hidden => "hidden",
        }
    }

    /// From the keyword a byld program writes; `None` for anything else.
    #[must_use]
    pub fn from_keyword(word: &str) -> Option<Self> {
        match word {
            "visible" => Some(Self::Visible),
            "hidden" => Some(Self::Hidden),
            _ => None,
        }
    }
}

/// Where a window's platform buttons are, in logical pixels from each edge
/// (RFC-0073 §1): what `window.safe_insets` reads so content does not sit
/// under them.
///
/// All zero in full screen, where the platform's buttons are gone, and on a
/// platform that draws none over the content. The values are the platform's
/// to say; a program only reads them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SafeInsets {
    /// Space at the top.
    pub top: f32,
    /// Space at the left (the macOS traffic lights).
    pub left: f32,
    /// Space at the bottom.
    pub bottom: f32,
    /// Space at the right (the Windows caption buttons).
    pub right: f32,
}

impl SafeInsets {
    /// Nothing is covered: the full-screen answer, and the one on a platform
    /// with no buttons over the content.
    pub const ZERO: Self = Self {
        top: 0.0,
        left: 0.0,
        bottom: 0.0,
        right: 0.0,
    };

    /// Whether every edge is zero.
    #[must_use]
    pub fn is_zero(&self) -> bool {
        *self == Self::ZERO
    }
}

/// What kind of surface a [`SurfaceSpec`] describes.
///
/// A window, a panel, or a popup of a panel (RFC-0068 §7).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum SurfaceKind {
    /// A top-level window (RFC-0068 §2).
    #[default]
    Window,
    /// A layer surface: a bar, a dock, a launcher (RFC-0068 §3). Its
    /// [`SurfaceSpec::layer`] says how it is placed.
    Panel,
    /// An `xdg_popup`: an `Overlay` of a panel that is anchored to an element
    /// (RFC-0068 §7). Its [`SurfaceSpec::popup`] says where it goes.
    Popup,
}

/// What a surface is made of: its kind, its size, its title, everything the
/// platform needs to create it (RFC-0068 §2).
///
/// Sizes are logical pixels. `width` and `height` are only the size the window
/// opens at: after that the size is the user's, and the interpreter is told it
/// through `Interpreter::set_surface_size`, never the other way round.
/// `title`, the bounds, `resizable` and `decorations` are reactive, so a change
/// of one arrives as a [`SurfaceChange::Configure`] with the whole spec.
///
/// `#[non_exhaustive]`: build one with [`SurfaceSpec::window`] and set the
/// fields.
// The flags are the ones a platform's window takes, each its own switch.
#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct SurfaceSpec {
    /// What kind of surface it is.
    pub kind: SurfaceKind,
    /// The title bar and the task list.
    pub title: String,
    /// The name `byard shot --surface` and an extension find it by: the `as`
    /// name when the element has one, else the title.
    pub name: String,
    /// The size it opens at, in logical pixels.
    pub size: (f32, f32),
    /// Where it opens on screen, in logical screen coordinates (RFC-0073 §2).
    /// Ignored on Wayland, where the compositor places windows.
    pub position: Option<(f32, f32)>,
    /// The smallest size a user may resize it to, per axis.
    pub min_size: (Option<f32>, Option<f32>),
    /// The largest size a user may resize it to, per axis.
    pub max_size: (Option<f32>, Option<f32>),
    /// Whether the user may resize it.
    pub resizable: bool,
    /// Whether the platform draws its title bar and borders.
    pub decorations: bool,
    /// Whether the app's content is drawn under the title bar while the
    /// platform's window buttons stay over it (RFC-0073 §1).
    pub titlebar: Titlebar,
    /// Where the window buttons sit relative to their platform default, in
    /// logical pixels (RFC-0073 §1). Positive `y` moves them down. macOS only
    /// for now.
    pub titlebar_buttons_offset: (f32, f32),
    /// Whether undrawn pixels show what is behind the window.
    pub transparent: bool,
    /// The layer-shell values of a [`SurfaceKind::Panel`]; `None` for a window.
    /// For a panel, `size` is the size it asks for (0 on an axis the compositor
    /// stretches), `name` its `as` name or its namespace, `title` its namespace,
    /// and it is transparent, undecorated and not resizable.
    pub layer: Option<LayerSpec>,
    /// The positioner data and the grab of a [`SurfaceKind::Popup`]; `None`
    /// for a window or a panel. For a popup, `size` is what its content
    /// measured, laid out unbounded, `name` its `as` name (else `popup`), and
    /// it is transparent, undecorated and not resizable.
    pub popup: Option<PopupSpec>,
    /// Whether the element has a `close =>`. Without one the platform's close
    /// request ends the program, and a host may say so before it asks.
    pub handles_close: bool,
}

impl SurfaceSpec {
    /// The size a window opens at when it says nothing, the one the implicit
    /// window has always had.
    pub const DEFAULT_SIZE: (f32, f32) = (1280.0, 720.0);

    /// A decorated, resizable, opaque window of the default size.
    #[must_use]
    pub fn window(title: impl Into<String>) -> Self {
        let title = title.into();
        Self {
            kind: SurfaceKind::Window,
            name: title.clone(),
            title,
            size: Self::DEFAULT_SIZE,
            position: None,
            min_size: (None, None),
            max_size: (None, None),
            resizable: true,
            decorations: true,
            titlebar: Titlebar::Visible,
            titlebar_buttons_offset: (0.0, 0.0),
            transparent: false,
            layer: None,
            popup: None,
            handles_close: false,
        }
    }

    /// A popup with this positioner data: transparent, undecorated, not
    /// resizable, of no size yet (the caller sets `size`).
    #[must_use]
    pub fn popup(name: impl Into<String>, popup: PopupSpec) -> Self {
        let name = name.into();
        Self {
            kind: SurfaceKind::Popup,
            title: name.clone(),
            name,
            size: (0.0, 0.0),
            resizable: false,
            decorations: false,
            transparent: true,
            popup: Some(popup),
            ..Self::window(String::new())
        }
    }

    /// A panel of this namespace: transparent, undecorated, anchored nowhere,
    /// of no size yet (the caller sets `size` and `layer`).
    #[must_use]
    pub fn panel(namespace: impl Into<String>) -> Self {
        let namespace = namespace.into();
        Self {
            kind: SurfaceKind::Panel,
            name: namespace.clone(),
            title: namespace.clone(),
            size: (0.0, 0.0),
            resizable: false,
            decorations: false,
            transparent: true,
            layer: Some(LayerSpec::new(namespace)),
            ..Self::window(String::new())
        }
    }

    /// A spec with nothing set: an untitled window.
    #[must_use]
    pub fn new() -> Self {
        Self::window(String::new())
    }
}

impl Default for SurfaceSpec {
    fn default() -> Self {
        Self::new()
    }
}

/// A request from the logic thread to the main thread about one surface.
///
/// The logic thread cannot create a platform surface (only the main thread may),
/// so it appends one of these to the relay
/// ([`Relay::push_surface_change`](crate::relay::Relay::push_surface_change))
/// and wakes the main thread, which applies them in order
/// ([`Relay::drain_surface_changes`](crate::relay::Relay::drain_surface_changes)).
#[derive(Clone, Debug, PartialEq)]
pub enum SurfaceChange {
    /// A surface came into being and needs a platform surface made for it.
    Create {
        /// The new surface.
        id: SurfaceId,
        /// What it is made of.
        spec: SurfaceSpec,
    },
    /// A surface's reactive attributes changed.
    Configure {
        /// The surface.
        id: SurfaceId,
        /// What it is made of now.
        spec: SurfaceSpec,
    },
    /// A surface is gone and its platform surface is to be destroyed.
    Destroy {
        /// The surface.
        id: SurfaceId,
    },
    /// The part of a panel that takes the pointer changed (RFC-0068 §6): the
    /// host sets the surface's input region to it, with `wl_surface.set_input_region`.
    /// Sent only when it differs from the last one sent, after the frame that
    /// moved it; never for a window.
    InputRegion {
        /// The surface.
        id: SurfaceId,
        /// The part of it that takes the pointer.
        region: InputRegion,
    },
}

impl SurfaceChange {
    /// The surface this change is about.
    #[must_use]
    pub const fn id(&self) -> SurfaceId {
        match self {
            Self::Create { id, .. }
            | Self::Configure { id, .. }
            | Self::Destroy { id }
            | Self::InputRegion { id, .. } => *id,
        }
    }
}

/// One `T` per surface, for the state a host keeps for each of its surfaces (an
/// accessibility adapter, a platform window).
///
/// The value of [`SurfaceId::MAIN`] is held inline and the others in a vector
/// that allocates only when a second surface is inserted, so a single-surface
/// program pays one `Option` and no lookup (RFC-0068 §10).
#[derive(Debug)]
pub struct PerSurface<T> {
    main: Option<T>,
    others: Vec<(SurfaceId, T)>,
}

impl<T> Default for PerSurface<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> PerSurface<T> {
    /// An empty map.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            main: None,
            others: Vec::new(),
        }
    }

    /// The value for `id`, if it has one.
    #[must_use]
    pub fn get(&self, id: SurfaceId) -> Option<&T> {
        if id.is_main() {
            self.main.as_ref()
        } else {
            self.others.iter().find(|(i, _)| *i == id).map(|(_, v)| v)
        }
    }

    /// The value for `id`, mutably.
    pub fn get_mut(&mut self, id: SurfaceId) -> Option<&mut T> {
        if id.is_main() {
            self.main.as_mut()
        } else {
            self.others
                .iter_mut()
                .find(|(i, _)| *i == id)
                .map(|(_, v)| v)
        }
    }

    /// Sets the value for `id`, returning the one it replaced.
    pub fn insert(&mut self, id: SurfaceId, value: T) -> Option<T> {
        if id.is_main() {
            return self.main.replace(value);
        }
        if let Some((_, slot)) = self.others.iter_mut().find(|(i, _)| *i == id) {
            return Some(std::mem::replace(slot, value));
        }
        self.others.push((id, value));
        None
    }

    /// Removes and returns the value for `id`.
    pub fn remove(&mut self, id: SurfaceId) -> Option<T> {
        if id.is_main() {
            return self.main.take();
        }
        let index = self.others.iter().position(|(i, _)| *i == id)?;
        Some(self.others.swap_remove(index).1)
    }

    /// How many surfaces have a value.
    #[must_use]
    pub fn len(&self) -> usize {
        usize::from(self.main.is_some()) + self.others.len()
    }

    /// Whether no surface has a value.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Every value with its surface, [`SurfaceId::MAIN`]'s first.
    pub fn iter(&self) -> impl Iterator<Item = (SurfaceId, &T)> {
        self.main
            .iter()
            .map(|v| (SurfaceId::MAIN, v))
            .chain(self.others.iter().map(|(i, v)| (*i, v)))
    }

    /// Every value mutably with its surface, [`SurfaceId::MAIN`]'s first.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (SurfaceId, &mut T)> {
        self.main
            .iter_mut()
            .map(|v| (SurfaceId::MAIN, v))
            .chain(self.others.iter_mut().map(|(i, v)| (*i, v)))
    }

    /// Every value mutably, [`SurfaceId::MAIN`]'s first.
    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.main
            .iter_mut()
            .chain(self.others.iter_mut().map(|(_, v)| v))
    }

    /// Whether the vector for the other surfaces has allocated. `false` for a
    /// program that never had a second surface, which is what the cost
    /// assertion reads.
    #[must_use]
    pub fn has_allocated(&self) -> bool {
        self.others.capacity() != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_main_surface_is_the_default_and_the_first() {
        assert_eq!(SurfaceId::default(), SurfaceId::MAIN);
        assert_eq!(SurfaceId::new(0), SurfaceId::MAIN);
        assert!(SurfaceId::MAIN.is_main());
        assert!(!SurfaceId::new(1).is_main());
        assert_eq!(SurfaceId::new(7).index(), 7);
    }

    #[test]
    fn a_map_with_only_main_never_allocates() {
        let mut map = PerSurface::new();
        assert!(map.is_empty());
        assert_eq!(map.insert(SurfaceId::MAIN, "bar"), None);
        assert_eq!(map.insert(SurfaceId::MAIN, "dock"), Some("bar"));
        assert_eq!(map.get(SurfaceId::MAIN), Some(&"dock"));
        assert_eq!(map.len(), 1);
        assert!(!map.has_allocated(), "MAIN lives inline");
        assert_eq!(map.remove(SurfaceId::MAIN), Some("dock"));
        assert!(map.is_empty());
    }

    #[test]
    fn a_map_keeps_one_value_per_surface() {
        let mut map = PerSurface::new();
        map.insert(SurfaceId::MAIN, 0);
        map.insert(SurfaceId::new(2), 2);
        map.insert(SurfaceId::new(5), 5);
        assert_eq!(map.len(), 3);
        assert!(map.has_allocated());
        assert_eq!(map.get(SurfaceId::new(2)), Some(&2));
        assert_eq!(map.get(SurfaceId::new(3)), None);
        *map.get_mut(SurfaceId::new(5)).unwrap() += 10;
        assert_eq!(map.remove(SurfaceId::new(2)), Some(2));
        let all: Vec<_> = map.iter().map(|(i, v)| (i.index(), *v)).collect();
        assert_eq!(all, vec![(0, 0), (5, 15)]);
        for v in map.values_mut() {
            *v += 1;
        }
        assert_eq!(map.get(SurfaceId::MAIN), Some(&1));
    }

    #[test]
    fn visibility_says_who_is_seen_and_who_is_not() {
        assert!(SurfaceVisibility::default().is_visible());
        assert!(!SurfaceVisibility::default().is_hidden());
        assert!(SurfaceVisibility::Hidden.is_hidden());
        assert!(!SurfaceVisibility::Hidden.is_minimised());
        assert!(SurfaceVisibility::Minimised.is_hidden());
        assert!(SurfaceVisibility::Minimised.is_minimised());
        assert_eq!(HIDDEN_GRACE, std::time::Duration::from_secs(2));
    }

    #[test]
    fn a_change_names_its_surface() {
        let id = SurfaceId::new(3);
        assert_eq!(SurfaceChange::Destroy { id }.id(), id);
        assert_eq!(
            SurfaceChange::Create {
                id,
                spec: SurfaceSpec::new()
            }
            .id(),
            id
        );
    }
}
