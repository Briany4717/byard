//! # byard-compiler
//!
//! Compiler and developer-mode interpreter pipeline for the Byard UI framework.

#![allow(
    clippy::must_use_candidate,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::too_many_lines,
    clippy::unused_self,
    clippy::elidable_lifetime_names,
    clippy::module_name_repetitions,
    clippy::doc_markdown,
    clippy::missing_panics_doc,
    clippy::ptr_as_ptr,
    clippy::wildcard_imports,
    clippy::uninlined_format_args
)]

pub mod aot;
pub mod check;
#[cfg(feature = "code-editor")]
pub mod code;
pub mod consts;
pub(crate) mod desugar;
pub mod diagnostics;
pub mod doc;
pub mod edit;
pub mod edition;
pub mod explain;
pub mod fmt;
pub mod highlight;
pub mod icons;
pub mod infer;
pub mod interp;
pub mod lexer;
pub mod menus;
pub mod names;
mod order;
pub mod parser;
pub mod preview;
pub mod resolve;
pub mod surfaces;
pub mod symbol;
pub mod util;
pub mod vector;
pub mod wire;
pub mod words;

pub use diagnostics::{CompileError, Span};
pub use lexer::Token;
pub use symbol::Symbol;
