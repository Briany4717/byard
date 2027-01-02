//! What byld knows of the windows, and what it can do with them.

use std::ffi::OsString;
use std::sync::Arc;

use tokio::sync::watch;

use crate::arrange::{Dress, Edges, Fill, Part, Sharing, Side, SpaceId, WindowId};
use crate::scene::{Act, Request, Scene};

/// A window of a program, as `ClientWindows` tells it.
#[derive(Debug, Clone, Default, PartialEq, byard::HostValue)]
#[allow(clippy::struct_excessive_bools)]
pub struct WindowInfo {
    /// Which one: the `surface` of the `ClientSurface` that draws it.
    pub id: i64,
    /// What its program calls it.
    pub title: String,
    /// The name of its program, which is that of its `.desktop` file.
    pub app: String,
    /// Where what it shows is among all the screens, without the bar over it.
    pub x: i64,
    /// Where its top is.
    pub y: i64,
    /// How wide it is at its own size.
    pub width: i64,
    /// How high it is at its own size.
    pub height: i64,
    /// Where it is when all of them are at their own size, which is where a small
    /// picture of its desktop has it.
    pub home_x: i64,
    /// Where its top is then.
    pub home_y: i64,
    /// How large it is shown, of its own size, with the bar over it.
    pub zoom: f64,
    /// How high the bar over it is, zero for one whose program draws its own or
    /// that fills the screen.
    pub bar: i64,
    /// How it is shown: at its `"own"` size, small while it is `"waiting"` at a side
    /// or `"spread"` with all the others, or not at all, when it is `"away"`.
    pub look: String,
    /// The desktop it is on.
    pub space: i64,
    /// The screen that desktop is on.
    pub screen: String,
    /// How far its desktop is from the one its screen shows, in pixels to the right.
    pub slide: i64,
    /// Whether it has the keyboard.
    pub active: bool,
    /// Whether it is where a person left it, and not where others have it be.
    pub floating: bool,
    /// Whether it floats where the others split the screen.
    pub loose: bool,
    /// Whether it stays over all the others.
    pub above: bool,
    /// Whether it was put away, and waits until somebody asks for it.
    pub hidden: bool,
    /// Whether it is being pulled, so it is to be where the hand is.
    pub held: bool,
    /// The area the window fills, such as its `"place"`, the `"room"`, the whole
    /// `"screen"` or a part of the screen such as `"left"`.
    pub filling: String,
    /// Whether it is a dialog of another one.
    pub dialog: bool,
}

/// A menu or another thing that comes out of a window.
#[derive(Debug, Clone, Default, PartialEq, byard::HostValue)]
pub struct MenuInfo {
    /// The `surface` of the `ClientSurface` that draws it.
    pub id: i64,
    /// Where it is on the screen.
    pub x: i64,
    /// Where its top is.
    pub y: i64,
    /// How wide it is.
    pub width: i64,
    /// How high it is.
    pub height: i64,
}

/// A panel, a wallpaper or a launcher that is a program of its own.
#[derive(Debug, Clone, Default, PartialEq, byard::HostValue)]
pub struct LayerInfo {
    /// The `surface` of the `ClientSurface` that draws it.
    pub id: i64,
    /// What it is over and under: `"background"` and `"bottom"` are under the
    /// windows, `"top"` and `"overlay"` over them, and `"lock"` covers all of it.
    pub layer: String,
    /// What its program calls it.
    pub namespace: String,
    /// The screen it is on.
    pub screen: String,
    /// Where it is on the screen.
    pub x: i64,
    /// Where its top is.
    pub y: i64,
    /// How wide it is.
    pub width: i64,
    /// How high it is.
    pub height: i64,
}

/// A screen that programs see.
#[derive(Debug, Clone, Default, PartialEq, byard::HostValue)]
pub struct ScreenInfo {
    /// The one that `ClientScreen` named.
    pub name: String,
    /// Where it is among all of them.
    pub x: i64,
    /// Where its top is.
    pub y: i64,
    /// How wide it is.
    pub width: i64,
    /// How high it is.
    pub height: i64,
    /// Whether it is the one in use, where what opens next goes.
    pub front: bool,
}

/// A screen the app is to have a window on, called as the screen is.
#[derive(Debug, Clone, Default, PartialEq, byard::HostValue)]
pub struct OutputInfo {
    /// What it is called, by where it is plugged in: `"DP-1"`.
    pub name: String,
    /// Where it is among all the screens.
    pub x: i64,
    /// Where its top is.
    pub y: i64,
    /// How wide it is, in logical pixels, or what it is taken for until the app has
    /// drawn on it.
    pub width: i64,
    /// How high it is.
    pub height: i64,
}

/// A desktop of a screen, which shows one of those it has.
#[derive(Debug, Clone, Default, PartialEq, byard::HostValue)]
pub struct SpaceInfo {
    /// Which one.
    pub id: i64,
    /// The screen it is on.
    pub screen: String,
    /// Its number among those of its screen, from one.
    pub place: i64,
    /// Whether its screen shows it.
    pub shown: bool,
    /// How its windows share the screen: `"float"`, `"tile"` or `"stage"`.
    pub sharing: String,
    /// How far it is from the one its screen shows, in pixels to the right.
    pub slide: i64,
}

/// Where a window would go.
#[derive(Debug, Clone, Default, PartialEq, byard::HostValue)]
pub struct HintInfo {
    /// Whether there is such a place now.
    pub shown: bool,
    /// Where it is among all the screens.
    pub x: i64,
    /// Where its top is.
    pub y: i64,
    /// How wide it is.
    pub width: i64,
    /// How high it is.
    pub height: i64,
}

/// Everything programs show, each list from the back to the front.
#[derive(Debug, Clone, Default, PartialEq, byard::HostValue)]
pub struct Desktop {
    /// The windows.
    pub windows: Vec<WindowInfo>,
    /// The menus, over all the windows.
    pub menus: Vec<MenuInfo>,
    /// The panels.
    pub layers: Vec<LayerInfo>,
    /// The screens that there are to draw on. Inside another session there is one,
    /// which is the app's own window.
    pub outputs: Vec<OutputInfo>,
    /// The screens that are drawn on, in the order they came.
    pub screens: Vec<ScreenInfo>,
    /// The desktops of all the screens, in their order.
    pub spaces: Vec<SpaceInfo>,
    /// Where a dragged window would land on release, or the area requested
    /// by the shell for a placement preview.
    pub hint: HintInfo,
    /// How the windows share the screen in use: `"float"`, `"tile"` or `"stage"`.
    pub sharing: String,
    /// Whether all the windows are apart from each other, to choose one.
    pub spread: bool,
    /// Whether the session is locked. Nothing but the panels of the layer `"lock"` is
    /// to be seen then, and black where there is none.
    pub locked: bool,
    /// How many times the Super key was let go with no other pressed meanwhile, which is
    /// a key of its own for the desktop.
    pub supers: i64,
    /// Whether it is held like that, for longer than a press takes.
    pub super_held: bool,
}

/// The windows of other programs, for byld: `inject ClientWindows as windows`.
#[byard::byard_controller]
#[derive(Clone)]
pub struct ClientWindows {
    scene: Arc<Scene>,
    desktop: watch::Receiver<Desktop>,
    socket: OsString,
    /// The display of this session for programs of X11.
    display: Option<u32>,
}

impl ClientWindows {
    pub(crate) fn new(
        scene: Arc<Scene>,
        desktop: watch::Receiver<Desktop>,
        socket: OsString,
        display: Option<u32>,
    ) -> Self {
        Self {
            scene,
            desktop,
            socket,
            display,
        }
    }

    fn act(&self, id: i64, act: Act) {
        if let Ok(id) = WindowId::try_from(id) {
            self.scene.send(Request::Act(id, act));
        }
    }
}

/// What a window is asked to fill, by its name in byld.
fn fill(name: &str) -> Result<Fill, String> {
    match name {
        "place" => Ok(Fill::Place),
        "room" => Ok(Fill::Room),
        "screen" => Ok(Fill::Screen),
        _ => Part::named(name).map(Fill::Part).ok_or_else(|| {
            format!(
                "a window fills its \"place\", the \"room\", the \"screen\" or a part as \
                 \"left\", and not \"{name}\""
            )
        }),
    }
}

/// The name in byld of what a window fills.
pub(crate) fn fill_name(fill: Fill) -> &'static str {
    match fill {
        Fill::Place => "place",
        Fill::Room => "room",
        Fill::Screen => "screen",
        Fill::Part(part) => part.name(),
    }
}

/// How windows share a screen, by its name in byld.
fn sharing(name: &str) -> Result<Sharing, String> {
    match name {
        "float" => Ok(Sharing::Float),
        "tile" => Ok(Sharing::Tile),
        "stage" => Ok(Sharing::Stage),
        _ => Err(format!(
            "windows \"float\", \"tile\" or are on a \"stage\", and not \"{name}\""
        )),
    }
}

/// The name in byld of how windows share a screen.
pub(crate) fn sharing_name(sharing: Sharing) -> &'static str {
    match sharing {
        Sharing::Float => "float",
        Sharing::Tile => "tile",
        Sharing::Stage => "stage",
    }
}

/// A side of a window or of the screen, by its name in byld.
fn towards(name: &str) -> Result<Side, String> {
    match name {
        "left" => Ok(Side::Left),
        "right" => Ok(Side::Right),
        "up" => Ok(Side::Top),
        "down" => Ok(Side::Bottom),
        _ => Err(format!(
            "it is towards \"left\", \"right\", \"up\" or \"down\", and not \"{name}\""
        )),
    }
}

/// The number of a desktop, which byld has from [`SpaceInfo`].
fn space(id: i64) -> Result<SpaceId, String> {
    SpaceId::try_from(id).map_err(|_| format!("there is no desktop {id}"))
}

/// A place in pixels, from where byld has it.
#[allow(clippy::cast_possible_truncation)]
fn pixels((x, y): (f64, f64)) -> (i32, i32) {
    (x.round() as i32, y.round() as i32)
}

/// A side as a resize takes it: under zero, over zero or neither.
fn side(towards: i64) -> i8 {
    match towards {
        0 => 0,
        1.. => 1,
        _ => -1,
    }
}

#[byard::byard_controller]
impl ClientWindows {
    /// What there is now, and again each time it changes.
    #[byard(latest)]
    fn watch(&self) -> impl byard::Stream<Item = Desktop> + use<> {
        let mut desktop = watch::Receiver::clone(&self.desktop);
        byard::feed(move |tx| async move {
            loop {
                let now = Desktop::clone(&desktop.borrow_and_update());
                if tx.send(now).await.is_err() || desktop.changed().await.is_err() {
                    return;
                }
            }
        })
    }

    /// Brings a window to the front and gives it the keyboard.
    fn focus(&self, id: i64) {
        self.act(id, Act::Focus);
    }

    /// Asks a program to close its window. It may ask first whether to save.
    fn close(&self, id: i64) {
        self.act(id, Act::Close);
    }

    /// Takes hold of a window, to [`pull`](Self::pull) it: of all of it with zero and
    /// zero, or of sides, where `x` and `y` are -1 for the left and the top, and 1 for
    /// the right and the bottom. `at_x` and `at_y` are where the pointer is among all
    /// the screens.
    fn hold(&self, id: i64, x: i64, y: i64, at_x: f64, at_y: f64) {
        let edges = Edges {
            x: side(x),
            y: side(y),
        };
        let some = edges != Edges::default();
        self.act(id, Act::Hold(some.then_some(edges), pixels((at_x, at_y))));
    }

    /// Pulls what is held so many pixels from where it was taken, as a drag tells
    /// them.
    fn pull(&self, dx: f64, dy: f64) {
        self.scene.send(Request::Pull(dx, dy));
    }

    /// Lets go of what is held.
    fn release(&self) {
        self.scene.send(Request::Release);
    }

    /// Has a window fill its `"place"`, the `"room"` the bars leave, the `"screen"`, or
    /// a part of the room: `"left"`, `"right"`, `"top"`, `"bottom"`, `"top_left"`,
    /// `"top_right"`, `"bottom_left"`, `"bottom_right"`, `"first_third"`,
    /// `"middle_third"`, `"last_third"`, `"first_two_thirds"`, `"last_two_thirds"` or
    /// `"middle"`. One that does already goes back to its place.
    #[allow(
        clippy::needless_pass_by_value,
        reason = "what byld gives a controller is the controller's"
    )]
    fn fill(&self, id: i64, what: String) -> Result<(), String> {
        let fill = fill(&what)?;
        self.act(id, Act::Toggle(fill));
        Ok(())
    }

    /// Marks in `hint` where a window would be if it filled that, or nothing with
    /// `""`.
    #[allow(
        clippy::needless_pass_by_value,
        reason = "what byld gives a controller is the controller's"
    )]
    fn preview(&self, id: i64, what: String) -> Result<(), String> {
        let preview = match WindowId::try_from(id) {
            Ok(id) if !what.is_empty() => Some((id, fill(&what)?)),
            _ => None,
        };
        self.scene.send(Request::Preview(preview));
        Ok(())
    }

    /// Gives a window the largest part of a split screen.
    fn promote(&self, id: i64) {
        self.act(id, Act::Promote);
    }

    /// Puts a window away until somebody asks for it with [`focus`](Self::focus).
    fn hide(&self, id: i64) {
        self.act(id, Act::Hide);
    }

    /// Has a window float where the others split the screen, or split it again.
    fn loosen(&self, id: i64) {
        self.act(id, Act::Loosen);
    }

    /// Has a window stay over all the others, or not any more.
    fn raise(&self, id: i64) {
        self.act(id, Act::Raise);
    }

    /// Puts what is beside a window that splits the screen under it, or back.
    fn turn(&self, id: i64) {
        self.act(id, Act::Turn);
    }

    /// Uses a window that waits with the ones that are in use.
    fn bring(&self, id: i64) {
        self.act(id, Act::Bring);
    }

    /// Takes a window one place towards `"left"`, `"right"`, `"up"` or `"down"`.
    #[allow(
        clippy::needless_pass_by_value,
        reason = "what byld gives a controller is the controller's"
    )]
    fn shift(&self, id: i64, side: String) -> Result<(), String> {
        self.act(id, Act::Shift(towards(&side)?));
        Ok(())
    }

    /// Sends a window to another desktop.
    fn send(&self, id: i64, to: i64) -> Result<(), String> {
        self.act(id, Act::Send(space(to)?));
        Ok(())
    }

    /// Goes to the next window, or to the one before.
    fn next(&self, back: bool) {
        self.scene.send(Request::Cycle { back });
    }

    /// Goes to the nearest window towards `"left"`, `"right"`, `"up"` or `"down"`.
    #[allow(
        clippy::needless_pass_by_value,
        reason = "what byld gives a controller is the controller's"
    )]
    fn go_to(&self, side: String) -> Result<(), String> {
        self.scene.send(Request::Towards(towards(&side)?));
        Ok(())
    }

    /// Has the windows of the desktop in use `"float"` over each other, `"tile"` it, or
    /// be on a `"stage"`: the ones in use in the middle, and the others small at a
    /// side.
    #[allow(
        clippy::needless_pass_by_value,
        reason = "what byld gives a controller is the controller's"
    )]
    fn share(&self, how: String) -> Result<(), String> {
        self.scene.send(Request::Share(sharing(&how)?));
        Ok(())
    }

    /// Gives all the windows that split the screen the same room.
    fn even(&self) {
        self.scene.send(Request::Even);
    }

    /// Shows all the windows apart from each other, to choose one, or not any more.
    fn spread(&self, spread: bool) {
        self.scene.send(Request::Spread(spread));
    }

    /// Has its screen show a desktop.
    fn go(&self, to: i64) -> Result<(), String> {
        self.scene.send(Request::Go(space(to)?));
        Ok(())
    }

    /// Goes to the next desktop of the screen in use, or to the one before.
    fn step(&self, back: bool) {
        self.scene.send(Request::Step { back });
    }

    /// Adds a desktop to a screen, or to the one in use with `""`.
    fn add_space(&self, screen: String) {
        let screen = Some(screen).filter(|name| !name.is_empty());
        self.scene.send(Request::AddSpace(screen));
    }

    /// Takes a desktop out. Its windows go to the one beside it, and the last one
    /// stays.
    fn drop_space(&self, id: i64) -> Result<(), String> {
        self.scene.send(Request::DropSpace(space(id)?));
        Ok(())
    }

    /// How high the bar over a window is, the room between two, and the side, `"left"`
    /// or `"right"`, where the ones that are not in use wait on a stage.
    #[allow(
        clippy::needless_pass_by_value,
        reason = "what byld gives a controller is the controller's"
    )]
    fn dress(&self, bar: i32, gap: i32, waiting: String) -> Result<(), String> {
        let waiting = match towards(&waiting)? {
            side @ (Side::Left | Side::Right) => side,
            Side::Top | Side::Bottom => {
                return Err(format!(
                    "windows wait at the left or the right, not \"{waiting}\""
                ));
            }
        };
        self.scene.send(Request::Dress(Dress {
            bar: bar.max(0),
            gap: gap.max(0),
            waiting,
        }));
        Ok(())
    }

    /// Keeps the sides of every screen that the app draws on, so that windows are
    /// not put there.
    fn reserve(&self, left: i32, top: i32, right: i32, bottom: i32) {
        self.scene.send(Request::Reserve(
            [left, top, right, bottom].map(|side| side.max(0)),
        ));
    }

    /// Runs a command of the shell as a program of this desktop.
    #[allow(
        clippy::unused_async,
        reason = "a program is started on the pool, which then waits for its end"
    )]
    async fn run(&self, command: String) -> Result<(), String> {
        let mut shell = tokio::process::Command::new("sh");
        shell
            .arg("-c")
            .arg(format!("exec {command}"))
            .env("WAYLAND_DISPLAY", &self.socket)
            .env("XDG_SESSION_TYPE", "wayland")
            .env_remove("WAYLAND_SOCKET")
            .stdin(std::process::Stdio::null())
            // Its own group, so Ctrl+C in the terminal of the compositor does not
            // reach it before the compositor says goodbye.
            .process_group(0);
        // One that does not find Wayland would otherwise open in the session this one
        // runs in.
        match self.display {
            Some(number) => shell.env("DISPLAY", format!(":{number}")),
            None => shell.env_remove("DISPLAY"),
        };
        // The pool waits for it when it ends, so it leaves nothing behind.
        shell
            .spawn()
            .map(drop)
            .map_err(|why| format!("`{command}` did not run: {why}"))
    }
}

#[cfg(test)]
mod tests {
    use super::{fill, fill_name, sharing, sharing_name, side, space, towards};
    use crate::arrange::Fill;

    #[test]
    fn what_byld_writes_is_read_and_a_mistake_is_said() {
        assert_eq!(fill("room"), Ok(Fill::Room));
        assert!(fill("rom").is_err_and(|why| why.contains("rom")));
        assert!(sharing("tiles").is_err_and(|why| why.contains("tiles")));
        assert!(towards("top").is_err_and(|why| why.contains("top")));
        assert_eq!([side(-7), side(0), side(2)], [-1, 0, 1]);
        assert_eq!(space(3), Ok(3));
        assert!(space(-3).is_err());
    }

    #[test]
    fn what_byld_is_told_is_what_it_writes() {
        for name in [
            "place",
            "room",
            "screen",
            "left",
            "last_two_thirds",
            "middle",
        ] {
            assert_eq!(fill(name).map(fill_name), Ok(name));
        }
        for name in ["float", "tile", "stage"] {
            assert_eq!(sharing(name).map(sharing_name), Ok(name));
        }
    }
}
