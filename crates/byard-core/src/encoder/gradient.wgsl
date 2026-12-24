// The gradient ramp, shared verbatim by every pipeline that paints one
// (RFC-0035, RFC-0037 resolved question "share the descriptor or fork it").
//
// This file is not a shader. It is prepended to the shaders that need it
// (`decorated_box.wgsl`, `canvas_fill.wgsl`), so a box gradient and a path
// gradient are not "the same algorithm", they are the same instructions. The
// alternative, two copies that agree today, is how a fill and a border end up
// a shade apart after somebody improves one of them.
//
// Everything here takes plain parameters rather than a pipeline's own
// `VertexOutput`, which is exactly what makes it shareable: a caller supplies
// the fragment's position in its shape's local space and the shape's
// half-extent, and how it arrived at those is its own business. For a box they
// come from the quad; for a filled path they come from the `uv` interpolated
// across its mesh, which is the same normalised space measured a different way.

const GRAD_LINEAR: u32 = 0u;
const GRAD_RADIAL: u32 = 1u;
const GRAD_CONIC: u32 = 2u;
const GRAD_NONE: u32 = 3u;
const TAU: f32 = 6.28318530718;

/// The ramp's parameter at this fragment, for a **linear** gradient
/// (RFC-0001 §3.1): projects the point onto the ramp's axis, normalized so `0`
/// is the shape's leading edge along that axis and `1` the trailing one,
/// shifted by `offset` and **wrapped**, which is what makes an animated offset
/// a seamless travelling sweep.
///
/// Kept expression for expression as it was written, because every gradient in
/// every file written before this was extracted takes this path and has to
/// keep producing the same bits.
fn linear_t(axis: vec4<f32>, local: vec2<f32>, half_size: vec2<f32>) -> f32 {
    let dir = axis.xy;
    // Half-extent of the shape measured along `dir` (a box is convex, so the
    // support function is just the weighted sum of the half-sizes).
    let extent = max(abs(dir.x) * half_size.x + abs(dir.y) * half_size.y, 1e-5);
    let raw = (dot(local, dir) / extent) * 0.5 + 0.5 + axis.w;
    return fract(raw);
}

/// The ramp's parameter for a **radial** gradient (RFC-0035): distance from the
/// centre, in units of `radius` half-diagonals.
///
/// The offset from the centre is divided by the shape's half-size before it is
/// measured, so the falloff is circular in the shape's *own* aspect: a glow on
/// a 2:1 card stays a circle rather than being stretched into an ellipse by the
/// element it happens to live in.
fn radial_t(axis: vec4<f32>, local: vec2<f32>, half_size: vec2<f32>) -> f32 {
    let center = (axis.xy - vec2<f32>(0.5)) * 2.0 * half_size;
    let half = max(half_size, vec2<f32>(1e-5));
    let aspect = half / max(half.x, half.y);
    let d = (local - center) / half * aspect;
    return clamp(length(d) / max(axis.z, 1e-5), 0.0, 1.0);
}

/// The ramp's parameter for a **conic** gradient (RFC-0035): the fragment's
/// angle around the centre, measured from `start` and wrapped into `0..1`.
///
/// `fract` of a full turn is what makes the sweep meet itself: the stop
/// interpolation below is cyclic in `t`, so there is no seam at the start
/// angle as long as the first and last stops are the same colour, which is what a dial
/// that wraps means.
fn conic_t(axis: vec4<f32>, local: vec2<f32>, half_size: vec2<f32>) -> f32 {
    let center = (axis.xy - vec2<f32>(0.5)) * 2.0 * half_size;
    let d = local - center;
    return fract((atan2(d.y, d.x) - axis.z) / TAU + 1.0);
}

/// Where stop `i` is along the ramp: sixteen bits each, two to a lane.
fn stop_place(places: vec4<u32>, i: u32) -> f32 {
    let two = unpack2x16unorm(places[i >> 1u]);
    return select(two.x, two.y, (i & 1u) == 1u);
}

/// The linear colour of stop `i`, from its sRGB bytes.
fn stop_color(low: vec4<u32>, high: vec4<u32>, i: u32) -> vec4<f32> {
    let bytes = select(high[i & 3u], low[i & 3u], i < 4u);
    let c = unpack4x8unorm(bytes);
    return vec4<f32>(byard_decode(c.r), byard_decode(c.g), byard_decode(c.b), c.a);
}

/// The interpolation between a ramp's eight stops, given a ramp parameter
/// somebody else computed. A ramp with fewer repeats its last at the end, so
/// the two stops round `t` are all that is unpacked and there is no count.
///
/// Split out from `gradient_color` for the one caller whose `t` cannot come
/// from a point in a box: a conic stroke on an `arc` measures the fragment's
/// angle within *the arc's own sweep*, so that the ring's colour tracks its
/// geometry rather than the rectangle the arc happens to sit in. That caller
/// still has to interpolate the stops the same way as everything else, and
/// this is how it does that without owning a second copy of them.
fn gradient_stops(t: f32, low: vec4<u32>, high: vec4<u32>, places: vec4<u32>) -> vec4<f32> {
    var i = 0u;
    while (i < 6u && t >= stop_place(places, i + 1u)) {
        i += 1u;
    }
    let start = stop_place(places, i);
    let end = stop_place(places, i + 1u);
    let f = clamp((t - start) / max(end - start, 1e-5), 0.0, 1.0);
    return mix(stop_color(low, high, i), stop_color(low, high, i + 1u), f);
}

/// The gradient's colour at this fragment: one scalar `t` per kind, then the
/// *same* interpolation of the stops for all of them.
fn gradient_color(
    kind: u32,
    low: vec4<u32>,
    high: vec4<u32>,
    places: vec4<u32>,
    axis: vec4<f32>,
    local: vec2<f32>,
    half_size: vec2<f32>,
) -> vec4<f32> {
    var t = 0.0;
    if (kind == GRAD_LINEAR) {
        t = linear_t(axis, local, half_size);
    } else if (kind == GRAD_RADIAL) {
        t = radial_t(axis, local, half_size);
    } else {
        t = conic_t(axis, local, half_size);
    }
    return gradient_stops(t, low, high, places);
}
