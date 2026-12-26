//! What Estela draws with: shapes, icons, effects, motion and the files they are kept
//! in.
//!
//! Nothing here opens a window, starts a thread or reads a file, so it runs the same
//! in the app, in a test and in a page.
#![allow(
    clippy::many_single_char_names,
    clippy::similar_names,
    reason = "points, radii and turns go by the names geometry gives them"
)]
#![allow(
    clippy::too_many_lines,
    reason = "a table with an arm for each kind of shape reads better whole"
)]

pub mod bend;
pub mod byld;
pub mod doc;
pub mod effect;
pub mod eval;
pub mod family;
pub mod format;
pub mod geom;
pub mod icon;
pub mod letters;
pub mod motion;
pub mod ops;
pub mod paint;
pub mod raster;
pub mod session;
pub mod shape;
pub mod snap;
pub mod svg;
pub mod write;
