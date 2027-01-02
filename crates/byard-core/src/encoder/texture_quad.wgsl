// The `texture_quad` core pipeline (RFC-0069 §10a): one persistent texture
// per draw, sampled with the fit transform the view resolved on the CPU.
//
// The texture and sampler are the engine's group 1, the same layout the image
// pipeline uses; the batch names which persistent texture it drew and the
// encoder binds that one before this draw.

struct VertexInput {
    @location(0) quad_pos: vec2<f32>,
};

struct InstanceInput {
    // [x, y, width, height] in logical pixels.
    @location(1) rect: vec4<f32>,
    // (uv_scale_x, uv_scale_y, uv_offset_x, uv_offset_y), the fit transform.
    @location(2) uv_xform: vec4<f32>,
    // (opacity, how the alpha channel is read): `TextureAlpha`'s numbers.
    @location(3) paint: vec2<f32>,
    // The rounded box the quad is cut to, in logical pixels, or all zero.
    @location(4) cut: vec4<f32>,
    // Its corners, `[tl, tr, br, bl]`.
    @location(5) cut_radii: vec4<f32>,
};

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) paint: vec2<f32>,
    @location(2) at: vec2<f32>,
    @location(3) @interpolate(flat) cut: vec4<f32>,
    @location(4) @interpolate(flat) cut_radii: vec4<f32>,
};

@group(0) @binding(0) var<uniform> viewport: vec4<f32>;
@group(1) @binding(0) var tex: texture_2d<f32>;
@group(1) @binding(1) var samp: sampler;

@vertex
fn vs_main(
    vertex: VertexInput,
    instance: InstanceInput,
    // The batch's draw-order depth, staged beside its instances.
    @location(15) depth: f32,
) -> VertexOutput {
    var out: VertexOutput;
    let world_pos = instance.rect.xy + vertex.quad_pos * instance.rect.zw;
    out.position = vec4<f32>(
        (world_pos.x / viewport.x) * 2.0 - 1.0,
        1.0 - (world_pos.y / viewport.y) * 2.0,
        depth,
        1.0,
    );
    out.uv = vertex.quad_pos * instance.uv_xform.xy + instance.uv_xform.zw;
    out.paint = instance.paint;
    out.at = world_pos;
    out.cut = instance.cut;
    out.cut_radii = instance.cut_radii;
    return out;
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    // Outside the source texture, possible under `contain` or `none`.
    if (in.uv.x < 0.0 || in.uv.x > 1.0 || in.uv.y < 0.0 || in.uv.y > 1.0) {
        discard;
    }
    let drawn = byard_out(textureSample(tex, samp, in.uv));
    // The gradient is asked for out of the branch: it has to be the same for
    // every fragment of a quad.
    let edge = clip_box_sdf(in.at, in.cut, in.cut_radii);
    let soft = max(fwidth(edge), 1e-5);
    var coverage = in.paint.x;
    if (in.cut.z > 0.0) {
        coverage *= saturate(0.5 - edge / soft);
    }
    if (in.paint.y > 1.5) {
        // Premultiplied. What made it multiplied the bytes as they are kept,
        // so they are divided as they are kept, and not as light.
        let rgb = min(drawn.rgb / max(drawn.a, 1.0 / 255.0), vec3<f32>(1.0));
        return vec4<f32>(rgb, drawn.a * coverage);
    }
    if (in.paint.y > 0.5) {
        // Opaque: the fourth byte of an `X` format is anything at all.
        return vec4<f32>(drawn.rgb, coverage);
    }
    return vec4<f32>(drawn.rgb, drawn.a * coverage);
}
