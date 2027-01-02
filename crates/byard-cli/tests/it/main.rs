//! Every integration test of `byard-cli`, in one binary.
//!
//! One file per subject, as before, but compiled and linked once: each
//! `tests/*.rs` used to be its own executable linking the whole engine, and
//! relinking all of them was most of the time an edit spent before a test
//! could run.

mod accessibility_example;
mod answer_dialog;
mod aot;
mod aot_package;
mod broken_app;
mod bundle;
mod check_scales;
mod colour_example;
mod conformance;
mod controllers;
mod desk_bar_example;
mod desktop;
mod diagnostics_shape;
mod drag_step;
mod drop_step;
mod example;
mod example_roots;
mod examples;
mod fmt;
mod focus_ring;
mod fusion_strokes;
mod fuzz_targets;
mod gesture_step;
mod guide;
mod icon_font_bundle;
mod inspect;
mod iris;
mod library_check;
mod migration;
mod motion_tokens_check;
mod native_view_accessibility;
mod native_views_declared;
mod notifications_example;
mod package_builtin_names;
mod package_distribution;
mod package_testing;
mod packages_example;
mod performance_example;
mod platform_views_declared;
mod platform_views_headless;
mod process_controllers;
mod registry_http;
mod shape_morph_example;
mod shell_example;
mod shortcuts;
mod shot;
mod shot_clock;
mod shot_idle;
mod shot_surfaces;
mod shot_timers;
mod text_example;
mod theme_example;
mod windows_example;
mod zero_text_size;
