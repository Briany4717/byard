// Backdrop composite pipeline (RFC-0023 §2): draws one frosted-glass pane
// inside the main UI pass, sampling the blurred copy of the scene behind it.
//
// The UV is derived from the *framebuffer position* of each fragment mapped
// into the copied region, "what is behind this pixel" is by definition the
// same physical pixel of the colour target, so the sample stays perfectly
// aligned regardless of the pane's transform. Near the edge of a pane with
// `refract` it is one from further in, as through the rounded rim of thick
// glass. The fragment then boosts
// saturation (the iOS vibrancy look), blends `backdrop_tint` on top, and
// clips everything to the element's rounded rect with the same SDF as
// `DecoratedBox`.

struct VertexInput {
    @location(0) quad_pos: vec2<f32>,
};

struct InstanceInput {
    // Element rect (x, y, w, h) in logical px.
    @location(1) rect: vec4<f32>,
    // Per-corner clip radii (tl, tr, br, bl).
    @location(2) radii: vec4<f32>,
    // backdrop_tint colour; `a = 0` disables.
    @location(3) tint: vec4<f32>,
    // (saturation, opacity, depth, smooth), `params.w` is the RFC-0031 §S1
    // corner smoothing, so the pane's clip follows the element's own profile.
    @location(4) params: vec4<f32>,
    // Copied region mapping: (origin_x, origin_y, 1/width, 1/height), all in
    // physical pixels of the colour target.
    @location(5) region: vec4<f32>,
    // Paint-time transform (RFC-0011).
    @location(6) t_translate: vec2<f32>,
    @location(7) t_scale: vec2<f32>,
    @location(8) t_rotate: f32,
    @location(9) t_origin: vec2<f32>,
    // How far the edge bends what is behind, in logical px.
    @location(10) refract: f32,
};

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) local_pos: vec2<f32>,
    @location(1) half_size: vec2<f32>,
    @location(2) radii: vec4<f32>,
    @location(3) tint: vec4<f32>,
    @location(4) params: vec4<f32>,
    @location(5) region: vec4<f32>,
    @location(6) @interpolate(flat) refract: f32,
};

@group(0) @binding(0) var<uniform> viewport: vec4<f32>;
@group(1) @binding(0) var blurred_tex: texture_2d<f32>;
@group(1) @binding(1) var blurred_smp: sampler;

const QUAD_PADDING: f32 = 2.0;

// Identical helper to `decorated_box.wgsl`, a transformed pane carries its
// glass with it.
fn apply_transform(
    world: vec2<f32>,
    translate: vec2<f32>,
    scale: vec2<f32>,
    rotate: f32,
    origin: vec2<f32>,
) -> vec2<f32> {
    let p = world - origin;
    let scaled = vec2<f32>(p.x * scale.x, p.y * scale.y);
    let c = cos(rotate);
    let s = sin(rotate);
    let rotated = vec2<f32>(scaled.x * c - scaled.y * s, scaled.x * s + scaled.y * c);
    return rotated + origin + translate;
}

@vertex
fn vs_main(vertex: VertexInput, instance: InstanceInput) -> VertexOutput {
    var out: VertexOutput;

    let w = instance.rect.z;
    let h = instance.rect.w;
    out.half_size = vec2<f32>(w, h) * 0.5;

    let padded = vec2<f32>(w, h) + vec2<f32>(QUAD_PADDING) * 2.0;
    out.local_pos = (vertex.quad_pos - 0.5) * padded;
    let world_pos = instance.rect.xy - vec2<f32>(QUAD_PADDING) + vertex.quad_pos * padded;

    let transformed = apply_transform(
        world_pos,
        instance.t_translate,
        instance.t_scale,
        instance.t_rotate,
        instance.t_origin,
    );

    out.position = vec4<f32>(
        (transformed.x / viewport.x) * 2.0 - 1.0,
        1.0 - (transformed.y / viewport.y) * 2.0,
        instance.params.z,
        1.0
    );

    out.radii = instance.radii;
    out.tint = instance.tint;
    out.params = instance.params;
    out.region = instance.region;
    out.refract = instance.refract;
    return out;
}

// Rounded-box SDF, shared shape with `decorated_box.wgsl` / `ripple.wgsl`.
/// Lⁿ norm of a **non-negative** 2-vector, paired with the magnitude of its own
/// gradient (RFC-0031 §S1–S2). `n == 2` is the Euclidean norm, whose gradient is
/// exactly 1, the circular corner this pipeline clipped to before RFC-0031, and
/// the reason an unset `smooth` is bit-identical. Above 2 the norm is not a true
/// signed distance: on the corner diagonal its gradient is `2^(1/n - 1/2)`,
/// ≈0.79 at `n = 6`. Normalising by the returned gradient keeps the clip's
/// anti-aliased fringe the same width at the corners as along the edges.
fn lp_norm(v: vec2<f32>, n: f32) -> vec2<f32> {
    let a = pow(v.x, n) + pow(v.y, n);
    if (a <= 0.0) {
        return vec2<f32>(0.0, 1.0);
    }
    let f = pow(a, 1.0 / n);
    let g = vec2<f32>(pow(v.x / f, n - 1.0), pow(v.y / f, n - 1.0));
    return vec2<f32>(f, max(length(g), 1e-4));
}

fn sd_rounded_box(p: vec2<f32>, b: vec2<f32>, r: vec4<f32>, n: f32) -> f32 {
    var r_corner = r.x;
    if (p.x > 0.0 && p.y < 0.0) { r_corner = r.y; }
    if (p.x > 0.0 && p.y > 0.0) { r_corner = r.z; }
    if (p.x < 0.0 && p.y > 0.0) { r_corner = r.w; }

    // A corner radius may never exceed half the box (RFC-0001 §3.1: the
    // rounded-rect SDF is only well-defined for `r <= min(half)`; beyond it the
    // field folds in on itself and the corners visibly deform, a `radius: 20`
    // pill on a 33px-tall button is the everyday case). Clamping here, at the
    // one place the radius is consumed, keeps every pipeline honest and matches
    // the CSS rule that an over-large radius is reduced to fit.
    r_corner = min(r_corner, min(b.x, b.y));
    let q = abs(p) - b + vec2<f32>(r_corner);
    let corner = max(q, vec2<f32>(0.0));
    let inner = min(max(q.x, q.y), 0.0);
    // RFC-0031 §S1: the L² path, verbatim and unconditional at `smooth: 0`.
    if (n == 2.0) {
        return inner + length(corner) - r_corner;
    }
    // `inner` is non-zero only where one of `corner`'s components is zero, and
    // there `lp.y == 1`, so dividing the whole expression normalises exactly
    // the corner arc and leaves the straight edges untouched.
    let lp = lp_norm(corner, n);
    return (inner + lp.x - r_corner) / lp.y;
}

// How far from a fragment, in physical pixels of the target, is what it shows.
//
// The rim is twice as wide as what it bends. What shows at the distance `d` from
// the edge is from `d + refract * (1 - d / rim)^2`, which goes ever inwards and
// never back, so nothing behind is seen twice, and is stretched the most where
// the glass is the steepest.
//
// `field` is the distance to the outline with its corners no sharper than the
// rim, so its gradient has no crease where two sides meet, and in a small pane
// the rims end at the middle. `slope` is the gradient in the target's pixels:
// it points out of the pane however the pane is turned, and its length is how
// many logical pixels one of them is.
fn bent(field: f32, slope: vec2<f32>, half_size: vec2<f32>, refract: f32) -> vec2<f32> {
    let rim = min(2.0 * refract, min(half_size.x, half_size.y));
    let steep = dot(slope, slope);
    if (rim <= 0.0 || steep <= 1e-8) {
        return vec2<f32>(0.0);
    }
    let left = clamp(1.0 + field / rim, 0.0, 1.0);
    return -slope / steep * (0.5 * rim * left * left);
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    // Clip to the element's rounded rect. `smoothstep` edges are kept in
    // ascending order (`1 - smoothstep(0, soft, d)` rather than the inverted
    // trick), descending edges are undefined per the spec and DX12/HLSL
    // resolves them differently from Metal/Vulkan. The `!(x > y)` form of
    // the discard is deliberate: it also discards on NaN.
    let dist = sd_rounded_box(
        in.local_pos,
        in.half_size,
        in.radii,
        2.0 + clamp(in.params.w, 0.0, 1.0) * 4.0,
    );
    let soft = max(length(vec2<f32>(dpdx(dist), dpdy(dist))), 1e-5);
    // Derivatives are taken before anything is discarded.
    let field = sd_rounded_box(
        in.local_pos,
        in.half_size,
        max(in.radii, vec4<f32>(2.0 * in.refract)),
        2.0,
    );
    let slope = vec2<f32>(dpdx(field), dpdy(field));
    let coverage = 1.0 - smoothstep(0.0, soft, dist);
    if (!(coverage > 0.001)) {
        discard;
    }

    // "What is behind this pixel": the fragment's own framebuffer position
    // mapped into the copied region (bilinear upscale from the downsampled
    // blur, the smoothing the RFC's resolution answer relies on).
    let at = in.position.xy + bent(field, slope, in.half_size, in.refract);
    let uv = (at - in.region.xy) * in.region.zw;
    var color = textureSampleLevel(blurred_tex, blurred_smp, uv, 0.0).rgb;

    // Saturation boost (RFC-0023 `blur_saturation`, the vibrancy cast).
    let luma = dot(color, vec3<f32>(0.2126, 0.7152, 0.0722));
    color = mix(vec3<f32>(luma), color, in.params.x);

    // `backdrop_tint` blended on top of the blurred sample.
    // The blurred sample is the target's own encoded byte (RFC-0060 section 3:
    // sRGB blur, nothing decoded, nothing re-encoded). The tint is a linear
    // colour like every other the frame carries, so it is encoded to meet it.
    let tint = vec3<f32>(
        byard_encode(in.tint.r),
        byard_encode(in.tint.g),
        byard_encode(in.tint.b),
    );
    color = mix(color, tint, in.tint.a);

    return vec4<f32>(color, coverage * in.params.y);
}
