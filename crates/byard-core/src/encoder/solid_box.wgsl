struct VertexInput {
    @location(0) quad_pos: vec2<f32>,
};

struct InstanceInput {
    @location(1) rect: vec4<f32>,
    @location(2) color: vec4<f32>,
    @location(3) radii: vec4<f32>,
    // Paint-time transform (RFC-0011); identity is a free no-op below.
    @location(4) t_translate: vec2<f32>,
    @location(5) t_scale: vec2<f32>,
    @location(6) t_rotate: f32,
    @location(7) t_origin: vec2<f32>,
    @location(8) t_opacity: f32,
    // Corner smoothing 0..1 (RFC-0031 §S1); 0 is the historical circular arc.
    @location(10) smooth_amount: f32,
};

// Draw-order depth (NDC-z), fed from a separate per-instance vertex buffer so
// `BoxInstance`'s Pod layout stays unchanged. Earlier-emitted primitives get a
// value nearer 1.0 (farther); later ones nearer 0.0 (closer). See `draw_depth`.
struct DepthInput {
    @location(9) depth: f32,
};

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    /// Fragment position relative to the rectangle centre, in logical pixels.
    ///
    /// Covers the padded quad (see vertex shader), so values outside
    /// ±half_size are valid and represent the anti-alias margin. This is
    /// deliberately computed *before* the transform (RFC-0011: transforms
    /// reposition the painted quad as a rigid unit; the SDF still measures
    /// distance to the shape's own, untransformed boundary).
    @location(0) local_pos: vec2<f32>,
    /// Half-size of the *original* (un-padded) rectangle, in logical pixels.
    ///
    /// Passed unchanged to `sd_rounded_box` so the SDF always measures distance
    /// to the intended shape boundary, regardless of quad inflation.
    @location(1) half_size: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) radii: vec4<f32>,
    @location(4) opacity: f32,
    /// Lⁿ corner exponent (RFC-0031 §S1), `2 + smooth * 4`. Flat, because it is
    /// constant per instance and interpolating it would be a lie about the
    /// shape's own profile.
    @location(5) @interpolate(flat) corner_n: f32,
};

// The size, and two numbers of nothing: WebGL2 takes only uniforms of 16 bytes.
@group(0) @binding(0) var<uniform> viewport: vec4<f32>;

/// Extra pixels added on every side of the quad beyond the shape boundary.
///
/// Without padding the quad ends exactly where the SDF crosses zero, so
/// the GPU never rasterises the fragments needed to fade alpha to 0, 
/// the anti-alias fringe is clipped at the cardinal points, making circles
/// look flat-edged. Two pixels is enough for one-pixel smoothstep at 2× DPI.
const QUAD_PADDING: f32 = 2.0;

/// Applies a paint-time transform (RFC-0011) to a world-space (logical-pixel)
/// position: rotate + scale about `origin`, then translate. Identity inputs
/// (`scale = (1,1)`, `rotate = 0`, `translate = (0,0)`) collapse to `world`
/// unchanged, a few cheap ALU ops, never a relayout.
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
fn vs_main(vertex: VertexInput, instance: InstanceInput, depth: DepthInput) -> VertexOutput {
    var out: VertexOutput;

    let w = instance.rect.z;
    let h = instance.rect.w;

    // half_size stays at the original, un-padded dimensions.
    // The SDF always measures distance to this boundary.
    out.half_size = vec2<f32>(w, h) * 0.5;

    // The quad is inflated by QUAD_PADDING on every side so fragments can
    // exist beyond the shape boundary and carry out the fade-to-zero.
    let padded = vec2<f32>(w + QUAD_PADDING * 2.0, h + QUAD_PADDING * 2.0);

    // local_pos: fragment position relative to the rect centre.
    //   quad_pos = [0,0] → local_pos = -padded/2  (QUAD_PADDING px outside TL corner)
    //   quad_pos = [0.5, 0.5] → local_pos = [0, 0]  (centre, always)
    //   quad_pos = [1,1] → local_pos = +padded/2  (QUAD_PADDING px outside BR corner)
    out.local_pos = (vertex.quad_pos - 0.5) * padded;

    // world_pos: the quad top-left shifts by QUAD_PADDING so the inflation
    // is symmetric, QUAD_PADDING px of extra space on every side of the rect.
    let world_pos = instance.rect.xy - vec2<f32>(QUAD_PADDING) + vertex.quad_pos * padded;

    // Paint-time transform (RFC-0011), applied after layout placement and
    // before projection, layout itself never re-runs for this.
    let transformed = apply_transform(
        world_pos,
        instance.t_translate,
        instance.t_scale,
        instance.t_rotate,
        instance.t_origin,
    );

    // Convert logical-pixel world position to NDC.
    // viewport is in logical pixels (set from window.scale_factor() in the engine),
    // so this division is unit-consistent regardless of display density.
    out.position = vec4<f32>(
        (transformed.x / viewport.x) * 2.0 - 1.0,
        1.0 - (transformed.y / viewport.y) * 2.0,
        depth.depth,
        1.0
    );

    out.color = instance.color;
    out.radii = instance.radii;
    out.opacity = instance.t_opacity;
    // RFC-0031 §S1: `smooth: 0` must land on exactly 2.0 so the field below
    // takes its bit-identical short-circuit.
    out.corner_n = 2.0 + clamp(instance.smooth_amount, 0.0, 1.0) * 4.0;
    return out;
}

/// Lⁿ norm of a **non-negative** 2-vector, paired with the magnitude of its own
/// gradient (RFC-0031 §S1–S2).
///
/// `n == 2` is the Euclidean norm and its gradient is exactly 1, the circular
/// corner every pipeline drew before RFC-0031. Above 2 the norm is *not* a true
/// signed distance: on the corner diagonal its gradient is `2^(1/n - 1/2)`,
/// which falls to ≈0.79 at `n = 6`, so the corner's anti-aliased fringe would
/// come out ~26 % wider than the edge's, a smeared corner on exactly the
/// shapes the property exists to sharpen the *profile* of. Returning the
/// gradient alongside the value lets the caller normalise the field once, at
/// the source, so *every* consumer of it (edge coverage, the border band,
/// shadow blur falloff, clip masks) is corrected by the same division.
fn lp_norm(v: vec2<f32>, n: f32) -> vec2<f32> {
    let a = pow(v.x, n) + pow(v.y, n);
    if (a <= 0.0) {
        return vec2<f32>(0.0, 1.0);
    }
    let f = pow(a, 1.0 / n);
    let g = vec2<f32>(pow(v.x / f, n - 1.0), pow(v.y / f, n - 1.0));
    return vec2<f32>(f, max(length(g), 1e-4));
}

/// SDF for a rounded rectangle with per-corner radii.
///
/// `p`, fragment position relative to the rectangle centre (logical pixels).
/// `b`, half-size of the rectangle (width/2, height/2) (logical pixels).
/// `r`, corner radii [top_left, top_right, bottom_right, bottom_left].
///
/// Returns a negative value inside the shape, zero on the boundary, and a
/// positive value outside. Screen Y increases downward, so the top half has
/// y < 0 in local space.
///
/// The default case (p.x <= 0 && p.y <= 0) covers the top-left quadrant and
/// the coordinate axes, where the top-left radius applies.
fn sd_rounded_box(p: vec2<f32>, b: vec2<f32>, r: vec4<f32>, n: f32) -> f32 {
    var r_corner = r.x; // Top-Left (default, also covers axes p.x == 0 or p.y == 0)
    if (p.x > 0.0 && p.y < 0.0) { r_corner = r.y; } // Top-Right
    if (p.x > 0.0 && p.y > 0.0) { r_corner = r.z; } // Bottom-Right
    if (p.x < 0.0 && p.y > 0.0) { r_corner = r.w; } // Bottom-Left

    // A corner radius may never exceed half the box (RFC-0001 §3.1: the
    // rounded-rect SDF is only well-defined for `r <= min(half)`; beyond it the
    // field folds in on itself and the corners visibly deform, a `radius: 20`
    // pill on a 33px-tall button is the everyday case). Clamping here, at the
    // one place the radius is consumed, keeps every pipeline honest and matches
    // the CSS rule that an over-large radius is reduced to fit. The clamp is
    // norm-independent: the fold happens past half the extent whatever `n` is.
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

/// The paint this fragment would produce, straight alpha: the shape's colour
/// with its edge coverage, the instance's opacity and the clip's coverage folded
/// into `a`. One function for both fragment stages below, so the two cannot
/// disagree about which pixels are whole and which are partial.
fn shade(in: VertexOutput) -> vec4<f32> {
    let distance = sd_rounded_box(in.local_pos, in.half_size, in.radii, in.corner_n);

    // Anti-alias the edge over one pixel using the Euclidean gradient magnitude.
    // We use length([dpdx, dpdy]) instead of fwidth (Manhattan norm) to get a
    // uniform anti-alias band in every direction, fwidth is up to √2 wider at
    // diagonals, which makes circles look slightly diamond-shaped.
    //
    // The floor is for the places where both derivatives are 0. Inside the
    // top-left quadrant the distance is `max(q.x, q.y)`, and for a pixel on
    // that diagonal the neighbour to its right and the one below it are the
    // same distance away as it is. A softness of 0 makes `smoothstep(0, 0, d)`
    // divide by zero: Metal and Vulkan drivers answer 1 for a pixel inside the
    // shape, D3D12 answers 0, and a line of pixels from the corner to the
    // centre vanished. WARP, Windows' software adapter, also gives 0 along the
    // diagonal the quad's two triangles share. Everywhere else the softness is
    // about a pixel's worth of distance, far above the floor.
    let edge_softness = max(length(vec2<f32>(dpdx(distance), dpdy(distance))), 1e-4);
    let alpha = smoothstep(edge_softness, 0.0, distance);
    return vec4<f32>(in.color.rgb, in.color.a * alpha * in.opacity * clip_coverage(in.position.xy));
}

/// A fragment at least this covered is drawn by the opaque pass (and writes
/// depth); a fragment below it is the *fringe*, drawn by `fs_fringe`. The two
/// stages overlap in the sliver between this and 1.0 on purpose: both are the
/// same arithmetic, so the only way a pixel could belong to neither is a
/// rounding difference between two compilations of it, and the overlap (half an
/// 8-bit step wide, drawn once, by the opaque pass, because the fringe pass
/// loses its depth test against what the opaque pass wrote) is what rules that
/// out.
const WHOLE: f32 = 0.998;

/// The opaque pass (RFC-0017): only fragments the shape fully covers. They
/// write depth, which is what lets a later pass cull what they hide, and
/// nothing a partial fragment does can do that, because a partial fragment
/// hides nothing: whatever is behind it shows through in proportion, and that
/// is the transparent pass's to draw, in paint order.
@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let c = shade(in);
    if (c.a < WHOLE) {
        discard;
    }
    return byard_out(c);
}

/// The fringe: the partially covered fragments the opaque pass left, the
/// anti-aliased edge of an opaque shape and the whole body of a translucent one.
/// Drawn in the transparent pass, in paint order against the decorated boxes
/// (see `DecoratedBoxPipeline::draw`), blending over whatever is behind and
/// writing depth so what is drawn after it, but was painted before it, stays
/// hidden. Its depth test is `Less`, so a pixel the opaque pass already drew
/// (whose depth is this instance's own) is rejected before the shader runs.
@fragment
fn fs_fringe(in: VertexOutput) -> @location(0) vec4<f32> {
    let c = shade(in);
    if (c.a >= WHOLE || c.a <= 0.0) {
        discard;
    }
    return byard_out(c);
}

// The clear quad's fragment stage (`EncoderSubsystem::clear_pipeline`): wipe
// every pixel the quad covers to the frame's ground, whose colour is already the
// one the pixels hold. No distance field, no
// derivatives and no `discard`: `fs_main` drops a fragment whose coverage
// comes out as zero, and on the diagonal two triangles share, WARP's
// derivatives made that happen to pixels inside the quad, which left a
// one-pixel line of the previous frame's ink across a redrawn region.
@fragment
fn fs_clear(in: VertexOutput) -> @location(0) vec4<f32> {
    return in.color;
}
