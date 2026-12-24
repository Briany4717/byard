// Off-screen passes of the RFC-0023 backdrop pipeline. `fs_down` shrinks the
// region behind a pane, and `fs_main`, run along x and then along y, is one
// 21-tap 1-D Gaussian of the shrunk picture.
//
// `sigma` follows the CSS `backdrop-filter: blur(N)` convention the RFC cites
// as its inspiration: the `blur` prop *is* the Gaussian σ. Taps span ±2.5σ
// (99% of the kernel's mass) at a spacing of σ/4. The encoder halves the
// picture until σ is at most 4 of its texels, so the taps are at most one
// texel apart: none is skipped, and the bilinear upscale of the composite
// has nothing finer than the kernel to miss.
//
// Shrinking is its own pass because it must read every pixel. A Gaussian that
// reads the full-size picture at the small one's spacing passes over what is
// between its taps, and thin things, such as letters, come out as stripes.

struct BlurParams {
    // 1 / destination (scaled) texture size.
    texel: vec2<f32>,
    // Blur direction: (1,0) or (0,1).
    dir: vec2<f32>,
    // Gaussian σ in destination texels (encoder-capped ≤ 4).
    sigma: f32,
    // `fs_down`: bilinear reads per side of a destination texel, one for
    // every two source texels.
    reads: f32,
    _pad: vec2<f32>,
};

@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var src_smp: sampler;
@group(0) @binding(2) var<uniform> params: BlurParams;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

// Fullscreen triangle from the vertex index alone, no vertex buffer.
@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> VertexOutput {
    var out: VertexOutput;
    let x = f32(i32(vi & 1u) * 4 - 1);
    let y = f32(i32(vi >> 1u) * 4 - 1);
    out.position = vec4<f32>(x, y, 0.0, 1.0);
    // Flip Y: framebuffer row 0 is the top, NDC +1 is the top.
    out.uv = vec2<f32>((x + 1.0) * 0.5, (1.0 - y) * 0.5);
    return out;
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let sigma = max(params.sigma, 0.5);
    var acc = vec4<f32>(0.0);
    var wsum = 0.0;
    for (var i = -10; i <= 10; i = i + 1) {
        let x = f32(i) / 10.0 * 2.5 * sigma;
        let w = exp(-(x * x) / (2.0 * sigma * sigma));
        let off = params.dir * params.texel * x;
        acc = acc + textureSampleLevel(src_tex, src_smp, in.uv + off, 0.0) * w;
        wsum = wsum + w;
    }
    return acc / wsum;
}

// The mean of the source texels under a destination texel.
@fragment
fn fs_down(in: VertexOutput) -> @location(0) vec4<f32> {
    let reads = max(i32(params.reads), 1);
    let step = params.texel / f32(reads);
    let first = in.uv - 0.5 * params.texel + 0.5 * step;
    var acc = vec4<f32>(0.0);
    for (var y = 0; y < reads; y = y + 1) {
        for (var x = 0; x < reads; x = x + 1) {
            let at = first + step * vec2<f32>(f32(x), f32(y));
            acc = acc + textureSampleLevel(src_tex, src_smp, at, 0.0);
        }
    }
    return acc / f32(reads * reads);
}
