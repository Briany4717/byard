//! What a program draws, as bytes, for a process other than its own to show
//! (RFC-0097).
//!
//! A program in a panel of another has no graphics card. It evaluates and lays
//! out as any other, and where a window would encode its [`RenderFrame`], it
//! [writes](Writer) it. The program around it [reads](Guest) those bytes into
//! a frame of its own, inside the box they are for.
//!
//! A frame keeps a pool for each kind of primitive, with the order in which
//! they are painted as a depth beside each. Here they are one list in that
//! order, and the reader pushes each one into its frame. So depths, clips and
//! groups are always the reader's, and there is no way to write one that is
//! outside the box. Every number is looked at on the way in.
//!
//! [`RenderFrame`]: crate::frame::RenderFrame

mod bytes;
mod guest;
pub mod talk;
mod write;

pub use guest::Guest;
pub use write::Writer;

/// Two programs that do not say the same number do not understand each other.
/// It is for the two ends of one pair: nothing keeps these bytes.
pub const VERSION: u32 = 1;

/// The most a message may take.
pub const MAX_BYTES: usize = 64 << 20;

/// Why bytes were not taken for what they should be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refused(pub &'static str);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Refused {}

const END: u8 = 0;
const CLIP: u8 = 1;
const NO_CLIP: u8 = 2;
const GROUP: u8 = 3;
const GROUP_END: u8 = 4;
const LAYER: u8 = 5;
/// The first that draws something.
const SOLID: u8 = 10;
const DECORATED: u8 = 11;
const LIT: u8 = 12;
const TEXT: u8 = 13;
const VECTOR: u8 = 14;
const CANVAS: u8 = 15;
const RIPPLE: u8 = 16;
const BACKDROP: u8 = 17;
const FILL: u8 = 18;
const PICTURE: u8 = 19;
const BOXES: u8 = 20;
const TEXTURE: u8 = 21;

/// What is told once, and not with each drawing.
const FACE: u8 = 30;
const ICON: u8 = 31;
const MAKE: u8 = 32;
const WRITE: u8 = 33;
const RELEASE: u8 = 34;
const RELEASE_VIEW: u8 = 35;
/// The drawing, which is all of the rest.
const DRAWING: u8 = 36;

#[cfg(test)]
mod tests;
