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
    // 1 when the texture's colour carries its alpha already, 0 when it does not.
    @location(3) premultiplied: f32,
};

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) premultiplied: f32,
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
    out.premultiplied = instance.premultiplied;
    return out;
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    // Outside the source texture, possible under `contain` or `none`.
    if (in.uv.x < 0.0 || in.uv.x > 1.0 || in.uv.y < 0.0 || in.uv.y > 1.0) {
        discard;
    }
    let color = byard_out(textureSample(tex, samp, in.uv));
    // The blend multiplies by the alpha. A frame's colours were multiplied by it when
    // they were blended over nothing, as they are stored, so that is taken off them here.
    if (in.premultiplied > 0.0 && color.a > 0.0) {
        return vec4<f32>(min(color.rgb / color.a, vec3<f32>(1.0)), color.a);
    }
    return color;
}
