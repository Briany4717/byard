//! The light of an element: what it holds at rest, whether its edge answers the
//! hand, and its aurora.

use std::fmt::Write as _;

use byard_core::light::Shine;

use super::effects::{Course, Parts, apart};
use super::layout::{put_while, token};
use super::{Bindings, Failure, Lower};
use crate::parser::ast::Attr;

pub(super) const GLOW: &str = r"/// The light of an element. Lengths are logical pixels, colors are linear RGBA.
/// How it goes over time is the host's to keep, by the numbers here.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glow {
    /// What its edge holds at rest.
    pub color: Option<[f32; 4]>,
    /// The color of the wide halo, when it is not that one.
    pub halo: Option<[f32; 4]>,
    /// How much of a clear edge shines away from its corners.
    pub rest: f32,
    /// Whether the edge is clear glass.
    pub clear: bool,
    /// Where the light gathers, as parts of the box, when it does.
    pub at: Option<[f32; 2]>,
    /// How far it reaches from there.
    pub reach: [f32; 2],
    /// The number of its answer to the hand, and whether it gives one now.
    pub hand: Option<(usize, bool)>,
    /// The number of its aurora, and whether that is up.
    pub aurora: Option<(usize, bool)>,
    /// The color that starts at, from 1 to 5.
    pub first: i64,
}
#[allow(dead_code)]
impl Glow {
    const DEFAULT: Self = Self {
        color: None,
        halo: None,
        rest: 0.0,
        clear: false,
        at: None,
        reach: [90.0, 60.0],
        hand: None,
        aurora: None,
        first: 1,
    };
}
";

/// Whether the attribute `name` is of what the host keeps for one element.
pub(super) fn is_kept(name: &str) -> bool {
    matches!(name, "hand_light" | "aurora")
}

/// What an element says of its light, so far.
#[derive(Default)]
pub(super) struct Lit {
    fields: Vec<(&'static str, String)>,
    /// The number of what is kept for it.
    id: Option<String>,
}

impl Lit {
    /// The statement that sends it.
    pub fn sent(self) -> String {
        if self.fields.is_empty() {
            return String::new();
        }
        let mut literal = String::from("Glow { ");
        for (name, body) in &self.fields {
            let _ = write!(literal, "{name}: {body}, ");
        }
        literal.push_str("..Glow::DEFAULT }");
        apart(&literal, |glow| format!("send(Node::Light({glow}));"))
    }
}

impl<'a> Lower<'a> {
    /// Writes down `attr` when it is of the light of its element, and says
    /// whether it is.
    pub(super) fn lit_field(
        &mut self,
        attr: &'a Attr,
        course: &Course<'a>,
        env: &Bindings<'a>,
        lit: &mut Lit,
        cond: Option<&str>,
    ) -> Result<bool, Failure> {
        let field = match attr.name.as_str() {
            "light" => "color",
            "light_halo" => "halo",
            "light_rest" => "rest",
            "light_look" => "clear",
            "light_at" => "at",
            "light_reach" => "reach",
            "hand_light" => "hand",
            "aurora" => "aurora",
            "aurora_light" => "first",
            _ => return Ok(false),
        };
        if attr.axis.is_some() {
            return Err((attr.span, "expected a plain property"));
        }
        let (value, mover) = self.said(attr, course, env)?;
        let mover = mover.as_deref();
        let body = match field {
            "color" | "halo" => format!("Some(byld_color({}))", self.packed(value, mover, env)?),
            "rest" => self.one(value, mover, env)?,
            "clear" => self.choose(value, env, &mut |_, word| match token(word) {
                Some("clear") => Ok("true".to_owned()),
                Some("lit") => Ok("false".to_owned()),
                _ => Err((word.span(), "expected one of the words of this property")),
            })?,
            "at" => {
                let at = self.pair(value, "0.5f32", env)?;
                format!("Some({})", self.moved(mover, Parts::Pair, at, env)?)
            }
            "reach" => {
                let reach = self.pair(value, "0.0f32", env)?;
                self.moved(mover, Parts::Pair, reach, env)?
            }
            "first" => {
                let first = self.number(value, env)?;
                format!("({first} as i64)")
            }
            _ => {
                let shine = if field == "hand" {
                    Shine::Hand
                } else {
                    Shine::Aurora
                };
                if !self.shines.contains(&shine) {
                    self.shines.push(shine);
                }
                let on = self.choice(value, env)?;
                let id = match &lit.id {
                    Some(id) => id,
                    None => lit.id.insert(self.motion_id()),
                };
                format!("Some(({id}, {on}))")
            }
        };
        let default = format!("Glow::DEFAULT.{field}");
        put_while(&mut lit.fields, field, body, cond, default);
        Ok(true)
    }
}
