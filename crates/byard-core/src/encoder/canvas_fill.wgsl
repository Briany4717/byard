// CanvasFill (RFC-0037): a tessellated path, filled with a colour or with the
// same gradient ramp a box is filled with.
//
// `gradient.wgsl` is prepended to this file at build time, so `gradient_color`
// below is the one the decorated box calls, not a copy of it.

// As in `fill_edges.rs`: what a vertex's way out is written over.
const EDGE_LIMIT: f32 = 4.0;

struct VertexInput {
    // Position in the canvas' logical-pixel space, as tessellated.
    @location(0) pos: vec2<f32>,
    // Which way it goes from there, over EDGE_LIMIT, and how covered it is.
    @location(1) edge: vec4<f32>,
};

struct InstanceInput {
    @location(2) color: vec4<f32>,
    @location(3) stops_low: vec4<u32>,
    @location(4) stops_high: vec4<u32>,
    @location(5) stops_at: vec4<u32>,
    @location(6) grad_axis: vec4<f32>,
    // The box the gradient is measured across, (x, y, w, h).
    @location(7) ramp: vec4<f32>,
    // (opacity, depth, line width, 0), the width 0 for a fill.
    @location(8) misc: vec4<f32>,
    // Paint-time transform (RFC-0011): (translate.xy, scale.xy) and
    // (rotate, origin.xy), packed for the same reason the decorated box packs
    // them, sixteen vertex attributes is the portable floor.
    @location(9) t_translate_scale: vec4<f32>,
    @location(10) t_rotate_origin: vec3<f32>,
    // 0 = linear, 1 = radial, 2 = conic, 3 = no gradient at all.
    @location(11) grad_kind: u32,
};

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    // Normalised position inside the ramp's box: a vertical area fade is `uv.y`.
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) @interpolate(flat) stops_low: vec4<u32>,
    @location(3) @interpolate(flat) stops_high: vec4<u32>,
    @location(4) @interpolate(flat) stops_at: vec4<u32>,
    @location(5) grad_axis: vec4<f32>,
    // How much of the pixel is drawn: the opacity, and less in the strip round it.
    @location(6) alpha: f32,
    @location(7) @interpolate(flat) grad_kind: u32,
};

@group(0) @binding(0) var<uniform> viewport: vec4<f32>;

@vertex
fn vs_main(vertex: VertexInput, instance: InstanceInput) -> VertexOutput {
    var out: VertexOutput;

    // Paint-time transform (RFC-0011): rotate and scale about the origin, then
    // translate.
    let translate = instance.t_translate_scale.xy;
    let scale = instance.t_translate_scale.zw;
    let origin = instance.t_rotate_origin.yz;
    let c = cos(instance.t_rotate_origin.x);
    let s = sin(instance.t_rotate_origin.x);

    // The strip round the path is one pixel of the screen, whatever the scale: half in
    // and half out. A line thinner than a pixel has no such half in it, so it is drawn
    // a pixel wide and as faint as it is thin.
    let wide = instance.misc.z * viewport.z * 0.5 * (abs(scale.x) + abs(scale.y));
    let line = select(1.0, min(wide, 1.0), instance.misc.z > 0.0);
    let covered = vertex.edge.z;
    let half = mix(1.0 - 0.5 * line, 0.5 * line, covered) / viewport.z;
    // A path drawn mirrored has its outside mirrored too.
    let mirrored = select(vec2<f32>(1.0), vec2<f32>(-1.0), scale < vec2<f32>(0.0));
    let outward = vertex.edge.xy * EDGE_LIMIT * half * mirrored;

    let scaled = (vertex.pos - origin) * scale + outward;
    let rotated = vec2<f32>(scaled.x * c - scaled.y * s, scaled.x * s + scaled.y * c);
    let world = rotated + origin + translate;
    out.position = vec4<f32>(
        (world.x / viewport.x) * 2.0 - 1.0,
        1.0 - (world.y / viewport.y) * 2.0,
        instance.misc.y,
        1.0
    );
    out.uv = (vertex.pos - instance.ramp.xy) / max(instance.ramp.zw, vec2<f32>(1e-3));
    out.color = instance.color;
    out.stops_low = instance.stops_low;
    out.stops_high = instance.stops_high;
    out.stops_at = instance.stops_at;
    out.grad_axis = instance.grad_axis;
    out.alpha = instance.misc.x * covered * line;
    out.grad_kind = instance.grad_kind;
    return out;
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    var surface = in.color;
    if (in.grad_kind != GRAD_NONE) {
        // The shared ramp measures a fragment in its shape's *local* space,
        // centred on the shape with a half-extent. A path's `uv` is already
        // that space, normalised: `(uv - 0.5)` centres it and a half-extent of
        // `0.5` keeps the units, so the same call that fills a box fills this.
        //
        // A line is wider than the path it follows, so its edges and its round ends
        // are outside the box. A linear ramp wraps there, and an end would take the
        // colour of the other one: they keep the nearest instead.
        let within = clamp(in.uv, vec2<f32>(0.0), vec2<f32>(1.0 - 1.0 / 4096.0));
        surface = gradient_color(
            in.grad_kind,
            in.stops_low,
            in.stops_high,
            in.stops_at,
            in.grad_axis,
            within - vec2<f32>(0.5),
            vec2<f32>(0.5),
        );
    }
    let alpha = surface.a * in.alpha;
    if (alpha <= 0.0) {
        discard;
    }
    return byard_out(vec4<f32>(surface.rgb, alpha * clip_coverage(in.position.xy)));
}
