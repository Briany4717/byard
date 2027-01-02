//! What one can start from: something empty, or a drawing to take apart.

use std::sync::Arc;

use estela_core::doc::{Board, Body, Document, Id, Node};
use estela_core::effect::{Effect, Kind};
use estela_core::family;
use estela_core::motion::{Ease, Pose, REST, Step};
use estela_core::paint::{Gradient, Ink, Paint, Stop, Stroke, Sweep};
use estela_core::shape::Shape;
use kurbo::Point;

use crate::controller::Start;

/// Byard's own icons, drawn as a family.
const ICONS: &str = include_str!("../assets/samples/byard-icons.toml");

/// What one can start from: its key, name, what it is and its icon.
pub const STARTS: [(&str, &str, &str, &str); 5] = [
    ("drawing", "Drawing", "An empty board", "image"),
    (
        "icons",
        "Icons",
        "A family that shares its lines, with weights and a drop",
        "design",
    ),
    ("wide", "Wide picture", "1600 by 900", "monitor"),
    (
        "wake",
        "A light and its wake",
        "Lobes, gradients, a trail and two poses to take apart",
        "aurora",
    ),
    (
        "byard",
        "Byard's icons",
        "The 186 of them, to look at",
        "byld",
    ),
];

/// Every one there is.
#[must_use]
pub fn starts() -> Vec<Start> {
    STARTS
        .iter()
        .map(|(key, name, says, icon)| Start {
            key: (*key).into(),
            name: (*name).into(),
            says: (*says).into(),
            icon: (*icon).into(),
        })
        .collect()
}

/// The document called `key`, or an empty one.
#[must_use]
pub fn make(key: &str) -> Document {
    match key {
        "icons" => {
            let mut document = Document {
                name: "Icons".into(),
                ..Document::default()
            };
            let grid = document.family.grid;
            let id = document.fresh();
            let mut board = Board::new(id, "icon-1", grid, grid);
            board.icon = true;
            document.boards.push(Arc::new(board));
            document
        }
        "wide" => empty("Picture", 1600.0, 900.0),
        "wake" => wake(),
        // It is part of the program, and a test reads it.
        "byard" => family::read(ICONS, "Byard's icons").map_or_else(
            |_| empty("Drawing", 1024.0, 1024.0),
            |(document, _)| document,
        ),
        _ => empty("Drawing", 1024.0, 1024.0),
    }
}

fn empty(name: &str, width: f64, height: f64) -> Document {
    let mut document = Document {
        name: name.into(),
        ..Document::default()
    };
    let id = document.fresh();
    let board = Board::new(id, name, width, height);
    document.boards.push(Arc::new(board));
    document
}

fn ink(name: &str) -> Ink {
    Ink::Named(name.into(), 255)
}

fn ramp(sweep: Sweep, angle: f64, of: &[(&str, f64)]) -> Paint {
    let stops = of.iter().map(|(name, at)| Stop {
        at: *at,
        ink: ink(name),
    });
    Paint::Gradient(Gradient {
        sweep,
        angle,
        center: (0.5, 0.5),
        radius: 1.0,
        stops: stops.collect(),
    })
}

/// A light with lobes that leaves its wake as it opens.
#[allow(clippy::too_many_lines, reason = "a drawing, layer by layer")]
fn wake() -> Document {
    let mut d = empty("Wake", 1024.0, 1024.0);
    d.name = "A light and its wake".into();
    let ids: [Id; 5] = std::array::from_fn(|_| d.fresh());
    let pose = d.fresh();
    let c = Point::new(512.0, 512.0);
    let lobes = |id, name: &str, radius, n, depth| {
        let shape = Shape::Lobes {
            center: c,
            radius,
            n,
            depth,
        };
        Node::new(id, name, Body::Shape(shape))
    };

    let mut trail = lobes(ids[0], "Wake", 300.0, 5, 0.1);
    trail.stroke = Some(Stroke {
        paint: ramp(
            Sweep::Along,
            0.0,
            &[
                ("azure", 0.0),
                ("verdant", 0.25),
                ("amber", 0.5),
                ("coral", 0.75),
                ("violet", 0.9),
                ("azure", 1.0),
            ],
        ),
        ..Stroke::new(ink("azure"), 3.0)
    });
    let mut effect = Effect::new(Kind::Trail, c);
    for (key, value) in [
        ("count", 14.0),
        ("dx", 0.0),
        ("dy", 0.0),
        ("turn", 7.0),
        ("scale", 106.0),
        ("fade", 84.0),
    ] {
        effect.set(key, value);
    }
    trail.effects.push(effect);

    let mut body = lobes(ids[1], "Light", 236.0, 5, 0.1);
    body.fill = ramp(
        Sweep::Linear,
        120.0,
        &[("azure", 0.0), ("violet", 0.55), ("coral", 1.0)],
    );
    body.glow = 60.0;

    let mut inner = lobes(ids[2], "Heart", 130.0, 5, 0.12);
    inner.fill = Paint::Flat(ink("ground"));
    inner.opacity = 0.9;

    let drop = Shape::Tear {
        center: Point::new(512.0, 86.0),
        radius: 26.0,
        tip: 0.12,
    };
    let mut drops = Node::new(ids[3], "Drops", Body::Shape(drop));
    drops.turn = -45.0;
    drops.fill = Paint::Flat(ink("amber"));
    let mut around = Effect::new(Kind::Around, c);
    around.set("count", 5.0);
    drops.effects.push(around);

    let mut eye = lobes(ids[4], "Eye", 46.0, 5, 0.1);
    eye.fill = Paint::Flat(ink("azure"));
    eye.glow = 18.0;

    let mut open = std::collections::BTreeMap::new();
    let mut put = |node: &Node, change: &dyn Fn(&mut Node)| {
        let mut n = estela_core::motion::kept(node);
        change(&mut n);
        open.insert(n.id, Arc::new(n));
    };
    put(&trail, &|n| {
        n.turn = 36.0;
        n.effects[0].set("scale", 109.0);
    });
    put(&body, &|n| {
        n.turn = 36.0;
        n.scale = 1.08;
    });
    put(&inner, &|n| n.scale = 1.35);
    put(&eye, &|n| n.scale = 1.7);

    if let Some(board) = d.boards.first_mut().map(Arc::make_mut) {
        board.ground = Paint::Flat(ink("ground"));
        board.nodes = [trail, body, inner, drops, eye].map(Arc::new).into();
        board.motion.poses.push(Pose {
            id: pose,
            name: "Open".into(),
            nodes: open,
        });
        let spring = Ease::Spring {
            stiffness: 120.0,
            damping: 0.6,
        };
        board.motion.steps = [REST, pose]
            .map(|pose| Step {
                ease: spring,
                hold: 500.0,
                ..Step::to(pose)
            })
            .into();
        board.motion.loops = true;
    }
    d
}

#[cfg(test)]
mod tests {
    use super::{STARTS, make};
    use estela_core::format;

    #[test]
    fn each_opens_and_is_kept_whole_in_a_file() {
        for (key, ..) in STARTS {
            let document = make(key);
            assert!(!document.boards.is_empty(), "{key}");
            let text = format::write(&document);
            let (back, notes) = format::read(&text).unwrap();
            assert_eq!(notes, Vec::<String>::new(), "{key}");
            let again = format::write(&back);
            let other = again.lines().zip(text.lines()).find(|(a, b)| a != b);
            assert_eq!(other, None, "{key}");
            assert_eq!(again.len(), text.len(), "{key}");
        }
        assert_eq!(make("byard").boards.len(), 186);
        assert_eq!(make("wake").boards[0].motion.poses.len(), 1);
    }
}
