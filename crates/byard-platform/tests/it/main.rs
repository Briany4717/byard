//! Every integration test of `byard-platform`, in one binary.
//!
//! One file per subject, as before, but compiled and linked once: each
//! `tests/*.rs` used to be its own executable linking the whole engine, and
//! relinking all of them was most of the time an edit spent before a test
//! could run.

mod aot_surfaces;
mod backdrop_readback;
mod border_gap_readback;
mod canvas_fill_readback;
mod canvas_shape_readback;
mod capture_readback;
mod clip_mask_readback;
mod clip_path_readback;
mod colour_truth_readback;
mod corner_smoothing_readback;
mod cursor_host;
mod example;
mod font_families_example_readback;
mod font_family_readback;
mod frame_budget;
mod frame_texture_readback;
mod fringe_readback;
mod fused_elements_readback;
mod gradient_kinds_readback;
mod group_opacity_example_readback;
mod group_opacity_readback;
mod hidden_surfaces;
mod icon_variation_readback;
mod late_mark_keeps_dirty_bits;
mod light_readback;
mod looping_animation_readback;
mod memory;
mod memory_pressure;
mod nav_transition_readback;
mod paint_details_readback;
mod pipeline_registry;
mod promoted_overlay_readback;
mod render_readback;
mod retained_layout_parity;
mod ripple_readback;
mod rotated_clip_readback;
mod srgb_blending_readback;
mod text_colour_readback;
mod text_editing_readback;
mod text_transform_readback;
mod text_weight_readback;
mod transparent_alpha_readback;
mod z_order_readback;
