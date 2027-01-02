//! `Aurora`, the mark of Byard's tools and their loader.
//!
//! At rest it is the mark of the tool it is in, the one of its icon: for Iris an
//! eye, for Estela a drop and the echoes of its way, and for one with no form of
//! its own Byard's mark. While there is work it goes through the six forms of the
//! home page's hero (`site/aurora.js`), with the same springs and the same light,
//! drawn by a shader of its own. It comes home before it stops. At rest it asks
//! for no frame.

use std::time::Instant;

use byard::render::{Lane, Layout, NativeView, RenderCtx, Shader, bytemuck};

/// How long a form stays, in seconds.
const STEP: f32 = 1.05;
/// How long the light of a change stays up, in seconds.
const FLASH: f32 = 0.52;
/// The drawing in marks: the room the glow needs round it.
const ROOM: f32 = 2.3;

/// Corners as shares of half the side, from the top left, clockwise.
type Corners = [f32; 4];

/// One of the mark's forms: its two halves' corners, its lobes and how deep
/// they are, the size of each half, how far apart they are, how much they melt
/// and how far up and to the right of the middle they stand.
struct Form {
    corners: [Corners; 2],
    lobes: f32,
    depth: f32,
    size: f32,
    gap: f32,
    fuse: f32,
    lead: f32,
}

const ROUND: [Corners; 2] = [[1.0; 4]; 2];

/// How wide the pupil is and the light in it, as radii in marks: 39 and 16
/// of the icon's 180.
const PUPIL: f32 = 39.0 / 180.0 * 0.94;

/// The form of Iris, which it only rests in.
const EYE: usize = 0;
/// The form of Byard's own mark, and the first it works through.
const AURORA: usize = 1;
/// The form of Estela, which it only rests in.
const ECHOES: usize = 7;

/// One unit of Estela's icon in marks: its 201 are as wide as the other forms.
const UNIT: f32 = 0.96 / 201.0;
/// How far down its way each echo of the drop is, and the gap that keeps each
/// clear of the one before it: 35, 61 and 11 of the icon's units.
const TRAIL: [f32; 3] = [35.0 * UNIT, 61.0 * UNIT, 11.0 * UNIT];

/// The eye, the forms it works through, and Estela's drop.
const FORMS: [Form; 8] = [
    // The eye.
    Form {
        corners: [[1.0, 0.18, 1.0, 0.18]; 2],
        lobes: 0.0,
        depth: 0.0,
        size: 0.94,
        gap: 0.0,
        fuse: 0.1,
        lead: 0.0,
    },
    // Aurora, Byard's mark.
    Form {
        corners: ROUND,
        lobes: 5.0,
        depth: 0.1,
        size: 0.94,
        gap: 0.0,
        fuse: 0.1,
        lead: 0.0,
    },
    // Two drops that touch.
    Form {
        corners: [[1.0, 0.1, 1.0, 1.0], [1.0, 1.0, 1.0, 0.1]],
        lobes: 0.0,
        depth: 0.0,
        size: 0.5,
        gap: 0.25,
        fuse: 0.1,
        lead: 0.0,
    },
    // Two that have melted.
    Form {
        corners: ROUND,
        lobes: 0.0,
        depth: 0.0,
        size: 0.5,
        gap: 0.2,
        fuse: 0.4,
        lead: 0.0,
    },
    Form {
        corners: ROUND,
        lobes: 4.0,
        depth: 0.13,
        size: 0.9,
        gap: 0.0,
        fuse: 0.1,
        lead: 0.0,
    },
    // The window.
    Form {
        corners: [[0.56; 4]; 2],
        lobes: 0.0,
        depth: 0.0,
        size: 0.5,
        gap: 0.235,
        fuse: 0.1,
        lead: 0.0,
    },
    Form {
        corners: ROUND,
        lobes: 9.0,
        depth: 0.055,
        size: 0.84,
        gap: 0.0,
        fuse: 0.1,
        lead: 0.0,
    },
    // The drop its echoes come out of.
    Form {
        corners: [[1.0, 0.16, 1.0, 1.0]; 2],
        lobes: 0.0,
        depth: 0.0,
        size: 140.0 * UNIT,
        gap: 0.0,
        fuse: 0.1,
        lead: 26.0 * UNIT,
    },
];

/// A value on its way to another.
#[derive(Debug, Clone, Copy, Default)]
struct Spring {
    now: f32,
    to: f32,
    speed: f32,
    stiffness: f32,
    damping: f32,
}

impl Spring {
    fn new(at: f32, stiffness: f32, ratio: f32) -> Self {
        Self {
            now: at,
            to: at,
            speed: 0.0,
            stiffness,
            damping: 2.0 * ratio * stiffness.sqrt(),
        }
    }

    /// Moves it on by `dt` seconds. Says whether it was moving.
    fn step(&mut self, dt: f32) -> bool {
        #[allow(clippy::float_cmp)]
        if self.now == self.to && self.speed == 0.0 {
            return false;
        }
        let mut left = dt;
        while left > 0.0 {
            let h = left.min(0.004);
            self.speed += (self.stiffness * (self.to - self.now) - self.damping * self.speed) * h;
            self.now += self.speed * h;
            left -= 0.004;
        }
        if (self.to - self.now).abs() < 2e-4 && self.speed.abs() < 4e-3 {
            self.land();
        }
        true
    }

    /// Puts it where it was going.
    fn land(&mut self) {
        self.now = self.to;
        self.speed = 0.0;
    }
}

/// Where one of the two halves is, its half side and its corners.
#[derive(Debug, Clone, Copy, Default)]
struct Half {
    x: Spring,
    y: Spring,
    side: Spring,
    corners: [Spring; 4],
}

/// The mark between its forms. Lengths are in marks.
#[derive(Debug)]
struct Morph {
    halves: [Half; 2],
    /// Two sets of lobes, one leaving as the other comes.
    depth: [Spring; 2],
    lobes: [f32; 2],
    slot: usize,
    phase: Spring,
    around: Spring,
    glow: Spring,
    length: Spring,
    fuse: Spring,
    melt: Spring,
    /// How far the eye is open, from 0 to 1.
    eye: Spring,
    /// How far its echoes are along their way, from 0 to 1.
    trail: Spring,
    /// The light it keeps at rest.
    rest: f32,
    form: usize,
    /// The form it rests in.
    home: usize,
    /// Seconds to the next form, while something works.
    next: Option<f32>,
    /// Seconds until the light of the last change goes down.
    flash: Option<f32>,
}

impl Default for Morph {
    fn default() -> Self {
        Self::resting(EYE)
    }
}

impl Morph {
    /// One at rest in form `at`.
    fn resting(at: usize) -> Self {
        let home = &FORMS[at];
        let half = |stiffness| Half {
            x: Spring::new(home.lead, stiffness, 0.8),
            y: Spring::new(-home.lead, stiffness, 0.8),
            side: Spring::new(home.size / 2.0, 230.0, 0.6),
            corners: home.corners[0].map(|corner| Spring::new(corner, 230.0, 0.6)),
        };
        Self {
            // The second half is a little quicker, so they never move as one.
            halves: [half(150.0), half(174.0)],
            depth: [
                Spring::new(home.depth, 230.0, 0.6),
                Spring::new(0.0, 230.0, 0.6),
            ],
            lobes: [home.lobes, 0.0],
            slot: 0,
            phase: Spring::new(0.0, 60.0, 0.9),
            around: Spring::new(1.0, 260.0, 1.0),
            glow: Spring::new(0.62, 1600.0, 1.0),
            length: Spring::new(home.size / 2.0 * 1.72, 150.0, 0.8),
            fuse: Spring::new(home.fuse, 230.0, 0.8),
            melt: Spring::new(0.0, 230.0, 0.8),
            eye: Spring::new(if at == EYE { 1.0 } else { 0.0 }, 260.0, 0.7),
            trail: Spring::new(if at == ECHOES { 1.0 } else { 0.0 }, 150.0, 0.7),
            rest: 0.62,
            form: at,
            home: at,
            next: None,
            flash: None,
        }
    }

    /// Rests it in form `home` from now on, which is where it is when it has not
    /// moved yet.
    fn live_in(&mut self, home: usize) {
        if home == self.home {
            return;
        }
        if self.form == self.home && self.next.is_none() {
            let rest = self.rest;
            *self = Self::resting(home);
            self.rest = rest;
            self.glow = Spring::new(rest, 1600.0, 1.0);
        }
        self.home = home;
    }

    fn springs(&mut self) -> impl Iterator<Item = &mut Spring> {
        self.halves
            .iter_mut()
            .flat_map(|h| {
                [&mut h.x, &mut h.y, &mut h.side]
                    .into_iter()
                    .chain(&mut h.corners)
            })
            .chain(&mut self.depth)
            .chain([
                &mut self.phase,
                &mut self.around,
                &mut self.glow,
                &mut self.length,
                &mut self.fuse,
                &mut self.melt,
                &mut self.eye,
                &mut self.trail,
            ])
    }

    /// Sets the light it keeps at rest.
    fn rest_at(&mut self, light: f32) {
        #[allow(clippy::float_cmp)]
        if self.rest == light {
            return;
        }
        self.rest = light;
        if self.is_home() && self.flash.is_none() {
            self.glow.to = light;
        }
    }

    /// Whether it is where it rests, with nothing to do.
    fn is_home(&self) -> bool {
        self.form == self.home && self.next.is_none()
    }

    /// Sends it to form `next`.
    fn go(&mut self, next: usize) {
        if next == self.form {
            return;
        }
        self.form = next;
        let form = &FORMS[next];
        for ((half, corners), side) in self.halves.iter_mut().zip(&form.corners).zip([-1.0, 1.0]) {
            half.x.to = side * form.gap + form.lead;
            half.y.to = -half.x.to;
            half.side.to = form.size / 2.0;
            for (spring, corner) in half.corners.iter_mut().zip(corners) {
                spring.to = *corner;
            }
        }
        let parted = form.gap > 0.0;
        self.around.to = if parted { 0.0 } else { 1.0 };
        self.melt.to = if parted { 1.0 } else { 0.0 };
        self.eye.to = if next == EYE { 1.0 } else { 0.0 };
        self.trail.to = if next == ECHOES { 1.0 } else { 0.0 };
        self.fuse.to = form.fuse;
        self.length.to = (form.gap * std::f32::consts::SQRT_2 + form.size / 2.0) * 1.72;
        #[allow(clippy::float_cmp)]
        if form.lobes > 0.0 && self.lobes[self.slot] != form.lobes {
            self.depth[self.slot].to = 0.0;
            self.slot = 1 - self.slot;
            self.lobes[self.slot] = form.lobes;
        }
        self.depth[self.slot].to = form.depth;
        if form.depth == 0.0 {
            self.depth[1 - self.slot].to = 0.0;
        }
        self.phase.to = if self.is_home() {
            0.0
        } else {
            self.phase.to + 1.0
        };
        self.glow.to = 0.95;
        self.flash = Some(FLASH);
    }

    /// The form after this one while something works. The eye and the echoes
    /// are only where it rests.
    fn following(&self) -> usize {
        if self.form + 1 < ECHOES {
            self.form + 1
        } else {
            AURORA
        }
    }

    /// Goes through its forms while `on`, and comes home when it is over.
    fn work(&mut self, on: bool) {
        if on == self.next.is_some() {
            return;
        }
        if on {
            let next = self.following();
            self.next = Some(STEP);
            self.go(next);
        } else {
            self.next = None;
            self.go(self.home);
        }
    }

    /// Moves everything on by `dt` seconds. Says whether another frame would
    /// show something new. A person who asked for less motion sees each
    /// change made at once.
    fn advance(&mut self, dt: f32, calm: bool) -> bool {
        if let Some(left) = self.next.as_mut() {
            *left -= dt;
            if *left <= 0.0 {
                *left = (*left + STEP).max(0.0);
                self.go(self.following());
            }
        }
        if let Some(left) = self.flash.as_mut() {
            *left -= dt;
            if *left <= 0.0 {
                self.flash = None;
                self.glow.to = if self.is_home() { self.rest } else { 0.62 };
            }
        }
        // A frame that came late moves it as far as one that did not.
        let dt = dt.min(0.034);
        let mut moving = false;
        for spring in self.springs() {
            if calm {
                spring.land();
            } else {
                moving |= spring.step(dt);
            }
        }
        moving || self.next.is_some() || self.flash.is_some()
    }

    /// What the shader draws of it over `mark`, the square it stands in.
    fn drawn(&self, mark: Layout, dark: bool) -> Drawn {
        let size = mark.width().min(mark.height());
        let room = size * ROOM;
        let [a, b] = &self.halves;
        let body = |h: &Half, last: f32| [h.x.now, h.y.now, h.side.now.max(0.01), last];
        let corners = |h: &Half| h.corners.map(|c| c.now.max(0.0));
        let trail = self.trail.now.max(0.0);
        // With its echoes, the lights stand round the whole of it and not only
        // round the drop.
        let middle = 1.0 - trail.min(1.0);
        Drawn {
            rect: [
                mark.rect[0] + (mark.width() - room) / 2.0,
                mark.rect[1] + (mark.height() - room) / 2.0,
                room,
                room,
            ],
            bodies: [
                body(a, self.melt.now),
                body(b, self.eye.now.max(0.0) * PUPIL),
            ],
            corners: [corners(a), corners(b)],
            lobes: [
                self.lobes[0],
                self.depth[0].now.abs(),
                self.lobes[1],
                self.depth[1].now.abs(),
            ],
            place: [
                f32::midpoint(a.x.now, b.x.now) * middle,
                f32::midpoint(a.y.now, b.y.now) * middle,
                self.fuse.now.max(0.01),
                self.phase.now,
            ],
            look: [
                self.around.now.clamp(0.0, 1.0),
                self.glow.now.max(0.0),
                self.length.now,
                f32::from(u8::from(dark)),
            ],
            trail: [trail * TRAIL[0], trail * TRAIL[1], TRAIL[2]],
        }
    }
}

/// The record the shader draws one mark from. `aurora.wgsl` says what each
/// number is.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
#[bytemuck(crate = "byard::render::bytemuck")]
pub struct Drawn {
    rect: [f32; 4],
    bodies: [[f32; 4]; 2],
    corners: [[f32; 4]; 2],
    lobes: [f32; 4],
    place: [f32; 4],
    look: [f32; 4],
    trail: [f32; 3],
}

/// The shader of [`Aurora`].
pub struct AuroraShader;

impl Shader for AuroraShader {
    const NAME: &'static str = "byard_tools_aurora";
    type Instance = Drawn;

    fn lanes() -> &'static [Lane] {
        const LANES: [Lane; 9] = {
            let mut lanes = [Lane::Vec4; 9];
            lanes[8] = Lane::Vec3;
            lanes
        };
        &LANES
    }

    fn wgsl() -> &'static str {
        include_str!("aurora.wgsl")
    }
}

/// The mark, which is also the loader. The element's box is the mark's; its
/// glow goes past it.
#[byard::native_view(name = "Aurora")]
#[derive(Default)]
pub struct Aurora {
    /// Whether something works.
    #[prop]
    working: bool,
    /// How much light it keeps while nothing does, from 0 to 1.
    #[prop]
    rest: f32,
    /// Whether the ground under it is dark.
    #[prop]
    dark: bool,
    /// Whether the person asked for less motion.
    #[prop]
    calm: bool,
    /// The form it rests in: `aurora` for Byard's mark, `echoes` for Estela's, or
    /// Iris's eye.
    #[prop]
    home: String,
    morph: Morph,
    last: Option<Instant>,
}

impl NativeView for Aurora {
    fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
        self.morph.live_in(match self.home.as_str() {
            "aurora" => AURORA,
            "echoes" => ECHOES,
            _ => EYE,
        });
        self.morph.rest_at(self.rest);
        // Its forms are motion, so without motion it stays the mark: what
        // works is said in words beside it.
        self.morph.work(self.working && !self.calm);
        let now = Instant::now();
        let dt = self
            .last
            .map_or(0.0, |last| now.duration_since(last).as_secs_f32());
        if self.morph.advance(dt, self.calm) {
            self.last = Some(now);
            cx.request_repaint();
        } else {
            self.last = None;
        }
        let shader = cx.shader::<AuroraShader>();
        cx.emit(shader, &[self.morph.drawn(layout, self.dark)]);
    }
}

#[cfg(test)]
mod tests {
    use super::{AURORA, ECHOES, FORMS, Morph, TRAIL, UNIT};

    /// Runs it at 60 frames a second for `seconds`, and says whether it was
    /// still moving at the end.
    fn run(morph: &mut Morph, seconds: f32) -> bool {
        let mut left = seconds;
        let mut moving = false;
        while left > 0.0 {
            moving = morph.advance(1.0 / 60.0, false);
            left -= 1.0 / 60.0;
        }
        moving
    }

    #[test]
    fn at_rest_it_asks_for_no_frame() {
        let mut morph = Morph::default();
        assert!(!morph.advance(0.0, false));
        assert!(!run(&mut morph, 1.0));
        assert_eq!(morph.form, 0);
    }

    #[test]
    fn while_something_works_it_goes_through_every_form() {
        let mut morph = Morph::default();
        morph.work(true);
        let mut seen = vec![morph.form];
        for _ in 0..420 {
            assert!(morph.advance(1.0 / 60.0, false));
            if seen.last() != Some(&morph.form) {
                seen.push(morph.form);
            }
        }
        assert_eq!(seen, [1, 2, 3, 4, 5, 6, 1]);
    }

    #[test]
    fn it_works_with_its_eye_closed() {
        let mut morph = Morph::default();
        morph.work(true);
        run(&mut morph, 0.9);
        assert!(morph.eye.now.abs() < 0.05, "{}", morph.eye.now);
    }

    #[test]
    fn it_comes_home_and_stops() {
        let mut morph = Morph::default();
        morph.rest_at(0.3);
        morph.work(true);
        run(&mut morph, 2.6);
        morph.work(false);
        assert!(!run(&mut morph, 4.0), "it has landed");
        let home = &FORMS[0];
        assert!((morph.halves[0].side.now - home.size / 2.0).abs() < 1e-3);
        assert!((morph.halves[1].x.now).abs() < 1e-3);
        assert!(
            (morph.phase.now).abs() < 1e-3,
            "its lights are where they were"
        );
        assert!((morph.glow.now - 0.3).abs() < 1e-3);
        // The eye again: its corners, no lobes, and open.
        for (spring, corner) in morph.halves[0].corners.iter().zip(home.corners[0]) {
            assert!((spring.now - corner).abs() < 1e-3);
        }
        assert!(morph.depth.iter().all(|depth| depth.now.abs() < 1e-3));
        assert!((morph.eye.now - 1.0).abs() < 1e-3);
    }

    #[test]
    fn one_that_lives_in_aurora_starts_and_ends_there() {
        let mut morph = Morph::default();
        morph.live_in(AURORA);
        assert!(!morph.advance(0.0, false), "it is there from the start");
        assert!((morph.depth[morph.slot].now - FORMS[AURORA].depth).abs() < 1e-6);
        assert!(morph.eye.now.abs() < 1e-6);
        morph.work(true);
        let mut seen = vec![morph.form];
        for _ in 0..400 {
            assert!(morph.advance(1.0 / 60.0, false));
            if seen.last() != Some(&morph.form) {
                seen.push(morph.form);
            }
        }
        assert_eq!(seen, [2, 3, 4, 5, 6, 1, 2]);
        morph.work(false);
        assert!(!run(&mut morph, 5.0), "it has landed");
        assert_eq!(morph.form, AURORA);
        assert!(morph.phase.now.abs() < 1e-3);
        let halves = morph.halves.iter().flat_map(|h| h.corners);
        assert!(halves.map(|c| c.now).all(|c| (c - 1.0).abs() < 1e-3));
    }

    #[test]
    fn one_that_lives_in_its_echoes_draws_them_back_while_it_works() {
        let mark = byard::render::Layout::default();
        let mut morph = Morph::default();
        morph.live_in(ECHOES);
        assert!(!morph.advance(0.0, false), "it is there from the start");
        let still = morph.drawn(mark, true);
        for (now, icon) in still.trail.iter().zip(TRAIL) {
            assert!((now - icon).abs() < 1e-6);
        }
        assert!((still.bodies[0][0] - 26.0 * UNIT).abs() < 1e-6);
        assert!((still.bodies[0][1] + 26.0 * UNIT).abs() < 1e-6);
        assert!(still.place[0].abs() < 1e-6 && still.place[1].abs() < 1e-6);

        morph.work(true);
        let mut seen = vec![morph.form];
        for _ in 0..400 {
            assert!(morph.advance(1.0 / 60.0, false));
            if seen.last() != Some(&morph.form) {
                seen.push(morph.form);
            }
        }
        assert_eq!(seen, [1, 2, 3, 4, 5, 6, 1]);
        assert!(morph.trail.now.abs() < 1e-3, "{}", morph.trail.now);

        morph.work(false);
        assert!(!run(&mut morph, 5.0), "it has landed");
        assert_eq!(morph.form, ECHOES);
        let home = morph.drawn(mark, true);
        for (now, before) in home.trail.iter().zip(still.trail) {
            assert!((now - before).abs() < 1e-3);
        }
        for (now, before) in home.bodies.iter().zip(still.bodies) {
            assert!(now.iter().zip(before).all(|(a, b)| (a - b).abs() < 1e-3));
        }
    }

    #[test]
    fn less_motion_lands_at_once() {
        let mut morph = Morph::default();
        morph.work(true);
        run(&mut morph, 1.3);
        morph.work(false);
        morph.advance(0.0, true);
        assert!((morph.halves[1].x.now).abs() < f32::EPSILON);
    }
}
