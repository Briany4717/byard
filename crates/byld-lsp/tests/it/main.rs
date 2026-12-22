//! Integration tests of `byld-lsp`, in one binary: the server is started as
//! the editor starts it, spoken to over its standard input and output, and
//! asked what it says about real files.

mod aura_weather;
mod bindable_params;
mod client;
mod colors;
mod examples;
mod folding;
mod glowjar;
mod package_language;
mod package_names;
mod previews;
mod project;
mod references;
mod signature_help;
mod sync;
