// The light of an edge. One instance is one piece: what its edge holds at rest,
// the light inwards, the halos outside, the five colours that answer a hand and
// a press that runs round the edge.
//
// It is drawn over the piece's own background, which is another primitive, and
// under its children. Each part is composited over the ones before it in
// premultiplied alpha, in the order they are stacked: halo, inwards, press,
// edge, hand.
//
// Unlike the other pipelines' colours, these arrive already encoded for the
// screen (RFC-0060) and are mixed that way, which is how the design's ramps are
// written down. So nothing is encoded on the way out.

struct VertexInput {
    @location(0) quad_pos: vec2<f32>,
};

struct InstanceInput {
    @location(1) rect: vec4<f32>,
    @location(2) radii: vec4<f32>,
    // Paint-time transform (RFC-0011), packed as in `decorated_box.wgsl`.
    @location(3) t_translate_scale: vec4<f32>,
    @location(4) t_rotate_origin: vec3<f32>,
    // (depth, corner smoothing, opacity, spill)
    @location(5) frame: vec4<f32>,
    @location(6) color: vec4<f32>,
    @location(7) halo: vec4<f32>,
    @location(8) hot: vec4<f32>,
    // (look, edge width, rest, ring)
    @location(9) held: vec4<f32>,
    // (at.xy, reach.xy)
    @location(10) gather: vec4<f32>,
    // (hand.xy, heat, whether the scheme is dark)
    @location(11) hand: vec4<f32>,
    // (press.xy, run, alpha)
    @location(12) press: vec4<f32>,
    // The hand's five colours, eight bits a channel.
    @location(13) five: vec4<u32>,
    @location(14) fifth: u32,
};

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) local_pos: vec2<f32>,
    @location(1) @interpolate(flat) half_size: vec2<f32>,
    @location(2) @interpolate(flat) radii: vec4<f32>,
    @location(3) @interpolate(flat) frame: vec4<f32>,
    @location(4) @interpolate(flat) color: vec4<f32>,
    @location(5) @interpolate(flat) halo: vec4<f32>,
    @location(6) @interpolate(flat) hot: vec4<f32>,
    @location(7) @interpolate(flat) held: vec4<f32>,
    @location(8) @interpolate(flat) gather: vec4<f32>,
    @location(9) @interpolate(flat) hand: vec4<f32>,
    @location(10) @interpolate(flat) press: vec4<f32>,
    @location(11) @interpolate(flat) five: vec4<u32>,
    @location(12) @interpolate(flat) fifth: u32,
};

@group(0) @binding(0) var<uniform> viewport: vec4<f32>;

const QUAD_PADDING: f32 = 2.0;
const LOOK_CLEAR: f32 = 1.0;
const LOOK_GATHERED: f32 = 2.0;
const LOOK_AURORA: f32 = 3.0;

fn apply_transform(
    world: vec2<f32>,
    translate: vec2<f32>,
    scale: vec2<f32>,
    rotate: f32,
    origin: vec2<f32>,
) -> vec2<f32> {
    let p = (world - origin) * scale;
    let c = cos(rotate);
    let s = sin(rotate);
    return vec2<f32>(p.x * c - p.y * s, p.x * s + p.y * c) + origin + translate;
}

@vertex
fn vs_main(vertex: VertexInput, instance: InstanceInput) -> VertexOutput {
    var out: VertexOutput;
    let size = instance.rect.zw;
    let margin = QUAD_PADDING + instance.frame.w;
    let padded = size + vec2<f32>(margin * 2.0);
    out.local_pos = (vertex.quad_pos - 0.5) * padded;
    let world = instance.rect.xy - vec2<f32>(margin) + vertex.quad_pos * padded;
    let p = apply_transform(
        world,
        instance.t_translate_scale.xy,
        instance.t_translate_scale.zw,
        instance.t_rotate_origin.x,
        instance.t_rotate_origin.yz,
    );
    out.position = vec4<f32>(
        (p.x / viewport.x) * 2.0 - 1.0,
        1.0 - (p.y / viewport.y) * 2.0,
        instance.frame.x,
        1.0,
    );
    out.half_size = size * 0.5;
    out.radii = min(instance.radii, vec4<f32>(min(size.x, size.y) * 0.5));
    out.frame = instance.frame;
    out.color = instance.color;
    out.halo = instance.halo;
    out.hot = instance.hot;
    out.held = instance.held;
    out.gather = instance.gather;
    out.hand = instance.hand;
    out.press = instance.press;
    out.five = instance.five;
    out.fifth = instance.fifth;
    return out;
}

/// The distance to the piece's outline and the way out of it.
///
/// The gradient is written down rather than differenced, so the edge has a
/// direction where a derivative across a pixel quad would not be steady. `n` is
/// the corner exponent of RFC-0031.
fn outline(p: vec2<f32>, b: vec2<f32>, radii: vec4<f32>, n: f32) -> vec3<f32> {
    let r = corner_radius(p, radii);
    let q = abs(p) - b + vec2<f32>(r);
    let side = select(vec2<f32>(-1.0), vec2<f32>(1.0), p >= vec2<f32>(0.0));
    if (q.x <= 0.0 || q.y <= 0.0) {
        let across = q.x > q.y;
        let g = select(vec2<f32>(0.0, side.y), vec2<f32>(side.x, 0.0), across);
        return vec3<f32>(max(q.x, q.y) - r, g);
    }
    if (n == 2.0) {
        let f = max(length(q), 1e-4);
        return vec3<f32>(f - r, q / f * side);
    }
    let f = pow(pow(q.x, n) + pow(q.y, n), 1.0 / n);
    let g = pow(q / f, vec2<f32>(n - 1.0));
    let m = max(length(g), 1e-4);
    return vec3<f32>((f - r) / m, g / m * side);
}

/// `over` on top of `under`, `over` as a straight colour and its coverage.
fn lay(under: vec4<f32>, rgb: vec3<f32>, a: f32) -> vec4<f32> {
    return vec4<f32>(rgb * a, a) + under * (1.0 - a);
}

fn unpack(c: u32) -> vec3<f32> {
    return unpack4x8unorm(c).rgb;
}

fn hand_color(in: VertexOutput, i: u32) -> vec3<f32> {
    switch (i % 5u) {
        case 0u: { return unpack(in.five.x); }
        case 1u: { return unpack(in.five.y); }
        case 2u: { return unpack(in.five.z); }
        case 3u: { return unpack(in.five.w); }
        default: { return unpack(in.fifth); }
    }
}

/// The five colours, round the centre of the piece from its top left.
fn round_the_piece(in: VertexOutput, p: vec2<f32>) -> vec3<f32> {
    let turn = fract(atan2(p.x, -p.y) / 6.28318530718 + 0.125) * 5.0;
    let i = u32(turn);
    return mix(hand_color(in, i), hand_color(in, i + 1u), fract(turn));
}

fn to_lab(c: vec3<f32>) -> vec3<f32> {
    let l = pow(c, vec3<f32>(2.2));
    let m = pow(max(vec3<f32>(
        dot(l, vec3<f32>(0.4122, 0.5363, 0.0514)),
        dot(l, vec3<f32>(0.2119, 0.6807, 0.1074)),
        dot(l, vec3<f32>(0.0883, 0.2817, 0.63)),
    ), vec3<f32>(0.0)), vec3<f32>(1.0 / 3.0));
    return vec3<f32>(
        dot(m, vec3<f32>(0.2105, 0.7936, -0.0041)),
        dot(m, vec3<f32>(1.978, -2.4286, 0.4506)),
        dot(m, vec3<f32>(0.0259, 0.7828, -0.8087)),
    );
}

fn from_lab(c: vec3<f32>) -> vec3<f32> {
    var l = vec3<f32>(
        c.x + 0.3963 * c.y + 0.2158 * c.z,
        c.x - 0.1056 * c.y - 0.0639 * c.z,
        c.x - 0.0895 * c.y - 1.2915 * c.z,
    );
    l = l * l * l;
    let rgb = vec3<f32>(
        dot(l, vec3<f32>(4.0767, -3.3077, 0.2310)),
        dot(l, vec3<f32>(-1.2684, 2.6098, -0.3413)),
        dot(l, vec3<f32>(-0.0042, -0.7034, 1.7076)),
    );
    return pow(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(1.0 / 2.2));
}

/// The five colours round the pointer, mixed in `OKLab` so that no two of them
/// meet in grey: what clear glass bends along its edge.
fn round_the_hand(in: VertexOutput, q: vec2<f32>) -> vec3<f32> {
    let turn = fract(atan2(q.y, q.x) / 6.28318530718 + 0.25) * 5.0;
    let i = u32(turn);
    let f = fract(turn);
    let t = f * f * (3.0 - 2.0 * f);
    return from_lab(mix(to_lab(hand_color(in, i)), to_lab(hand_color(in, i + 1u)), t));
}

/// The ramp of a lit edge, along the diagonal: hot, the light, 42% of it in the
/// middle, the light, hot.
fn rim(in: VertexOutput, p: vec2<f32>) -> vec4<f32> {
    let t = clamp((p.x + p.y) / (2.0 * (in.half_size.x + in.half_size.y)) + 0.5, 0.0, 1.0);
    let hot = vec4<f32>(in.hot.rgb, 1.0);
    let own = vec4<f32>(in.color.rgb, 1.0);
    let faint = own * 0.42;
    if (t < 0.24) { return mix(hot, own, t / 0.24); }
    if (t < 0.5) { return mix(own, faint, (t - 0.24) / 0.26); }
    if (t < 0.78) { return mix(faint, own, (t - 0.5) / 0.28); }
    return mix(own, hot, (t - 0.78) / 0.22);
}

/// Clear glass: the corners that face the light split it, and the edge nearest
/// the pointer takes the five colours.
fn clear_glass(in: VertexOutput, d: f32, n: vec2<f32>, inside: f32) -> vec4<f32> {
    let p = in.local_pos;
    let dark = in.hand.w;
    let deep = 1.0 - clamp(-d / 22.0, 0.0, 1.0);
    let lens = deep * deep * deep;
    let line = 1.0 - smoothstep(0.35, 1.6, abs(d + 0.8));
    let in_ = max(dot(n, vec2<f32>(-0.55, -0.835)), 0.0);
    let out_ = max(dot(n, vec2<f32>(0.55, 0.835)), 0.0);
    let rest = mix(pow(in_, 9.0) + 0.6 * pow(out_, 11.0), 1.0, in.held.z) * in.color.a;

    var reach = 0.0;
    var five = vec3<f32>(0.0);
    if (in.hand.z > 0.0) {
        let q = p - in.hand.xy;
        reach = 0.95 * min(in.hand.z, 1.2) * exp(-dot(q, q) / 26000.0);
        five = round_the_hand(in, q + n * lens * 64.0);
    }

    var glass = vec4<f32>(0.0);
    glass = lay(glass, in.color.rgb, min(rest * (lens * 0.5 + line), 0.95));
    glass = lay(glass, five, min(reach * (lens * 0.62 + line), 0.96));
    let hot_dark = line * (0.13 + 0.30 * in_ * in_ * in_ + 0.16 * out_ * out_ * out_ + 0.3 * reach)
        + lens * 0.05 * in_;
    let hot_light = line * (0.6 * in_ * in_ + 0.4 * reach);
    glass = lay(glass, vec3<f32>(1.0), clamp(mix(hot_light, hot_dark, dark), 0.0, 1.0));
    if (dark < 0.5) {
        glass = lay(glass, vec3<f32>(0.0), 0.13 * line * (1.0 - min(rest, 1.0)) * (1.0 - min(reach, 1.0)));
    }

    // What spills out of the edge.
    let x = max(d, 0.0);
    let near = exp(-x / 5.0);
    let away = exp(-x / 15.0);
    let s1 = rest * (near * 0.26 + away * 0.12);
    let s2 = reach * (near * 0.5 + away * 0.34);
    var veil = min(s1 + s2, 0.9) * (1.0 - smoothstep(20.0, 38.0, x));
    var spill = (in.color.rgb * s1 + five * s2) / max(s1 + s2, 1e-4);
    var air = vec4<f32>(0.0);
    if (dark < 0.5) {
        spill = mix(spill, vec3<f32>(1.0), 0.35);
        veil *= 0.8;
        air.a = 0.07 * exp(-max(d - 1.0, 0.0) / 9.0) * max(n.y, 0.0) * (1.0 - smoothstep(20.0, 38.0, x));
    }
    air = lay(air, spill, veil);
    return glass * inside + air * (1.0 - inside);
}

/// The aurora: a soft field that falls from the top of the piece. At two fifths
/// of its height a fifth of it is left, at three fifths nothing. Its lower edge
/// drifts, and its colour crosses on the diagonal, mixed in `OKLab`.
///
/// `gather` is the colour it is at and its seconds, the light's alpha how much
/// of it is up.
fn aurora(in: VertexOutput) -> vec4<f32> {
    let p = in.local_pos / (in.half_size * 2.0) + vec2<f32>(0.5);
    let time = in.gather.y;
    let power = in.color.a;
    let dark = in.hand.w;
    let wide = min(in.half_size.x / max(in.half_size.y, 1e-3), 2.6);
    let x = p.x * wide;
    let fall = 0.34 * (1.0
        + 0.13 * sin(x * 3.3 + time * 0.55)
        + 0.08 * sin(x * 6.1 - time * 0.41 + 1.3)
        + 0.04 * sin(x * 10.7 + time * 0.3));
    var a = exp(-pow(max(p.y, 0.0) / fall, 1.6));
    let side = min(p.x, 1.0 - p.x) * wide;
    a *= mix(1.0, smoothstep(-0.12, 0.34, side), smoothstep(0.0, 0.5, p.y) * 0.8 + 0.2);
    a *= 1.0 - 0.1 * sin(x * 2.1 - time * 0.6) * sin(x * 1.3 + time * 0.35);
    // It goes up from the top edge and out the same way.
    a *= power * smoothstep(0.0, 1.0, power + 1.0 - p.y * (1.0 - power) * 2.0);

    let hue = in.gather.x + (p.x - 0.5) * 0.62 - p.y * 0.7 + 0.16 * sin(x * 2.7 + time * 0.5);
    let turn = fract(hue / 5.0) * 5.0;
    let i = u32(turn);
    let f = smoothstep(0.0, 1.0, fract(turn));
    let c = from_lab(mix(to_lab(hand_color(in, i)), to_lab(hand_color(in, i + 1u)), f));

    // A field this soft shows its steps without a little noise.
    let noise = fract(sin(dot(in.position.xy, vec2<f32>(12.9898, 78.233))) * 43758.5453) - 0.5;
    a = clamp(a * mix(0.72, 0.8, dark) + noise / 200.0 * step(0.003, a), 0.0, 1.0);
    let veil = a * mix(1.0, 0.86, dark);
    return vec4<f32>(min(c * a, vec3<f32>(veil)), veil);
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let p = in.local_pos;
    let corner_n = 2.0 + clamp(in.frame.y, 0.0, 1.0) * 4.0;
    let o = outline(p, in.half_size, in.radii, corner_n);
    let d = o.x;
    let soft = max(fwidth(d), 1e-5);
    let inside = 1.0 - smoothstep(-0.5 * soft, 0.5 * soft, d);
    let look = in.held.x;
    var c = vec4<f32>(0.0);

    if (look == LOOK_AURORA) {
        c = aurora(in) * inside;
    } else if (look == LOOK_CLEAR) {
        c = clear_glass(in, d, o.yz, inside);
    } else if (in.color.a > 0.0) {
        let band = inside * smoothstep(-in.held.y - 0.5 * soft, -in.held.y + 0.5 * soft, d);
        if (look == LOOK_GATHERED) {
            let e = length((p - in.gather.xy) / max(in.gather.zw, vec2<f32>(1e-3)));
            c = lay(c, in.color.rgb, 0.27 * max(1.0 - e, 0.0) * inside * in.color.a);
            // Hot at the middle, the light at 60% of the way and then nothing.
            let own = vec4<f32>(in.color.rgb, 1.0);
            let far = e / 1.04;
            var edge = mix(vec4<f32>(in.hot.rgb, 1.0), own, clamp((far - 0.2) / 0.4, 0.0, 1.0));
            edge *= 1.0 - clamp((far - 0.6) / 0.4, 0.0, 1.0);
            c = edge * band * in.color.a + c * (1.0 - edge.a * band * in.color.a);
        } else {
            if (inside < 1.0) {
                let wide = blurred(p, max(in.half_size - vec2<f32>(2.0), vec2<f32>(0.5)),
                    max(in.radii - vec4<f32>(2.0), vec4<f32>(0.0)), 13.0);
                let near = blurred(p, in.half_size, in.radii, 3.5);
                let out_a = (1.0 - inside) * in.color.a;
                c = lay(c, in.halo.rgb, 0.38 * wide * in.halo.a * out_a);
                c = lay(c, in.color.rgb, 0.34 * near * out_a);
            }
            if (inside > 0.0) {
                if (d > -21.0) {
                    let within = 1.0 - blurred(p, in.half_size, in.radii, 7.0);
                    c = lay(c, in.color.rgb, 0.40 * within * inside * in.color.a);
                }
                let edge = rim(in, p) * band * in.color.a;
                c = edge + c * (1.0 - edge.a);
            }
        }
    }

    // A press: light enters where the finger is and the five colours run round
    // the edge from there.
    if (in.press.w > 0.0 && inside > 0.0) {
        let gone = p - in.press.xy;
        let far = length(abs(in.press.xy) + in.half_size);
        let run = in.press.z;
        let near = max(1.0 - length(gone) / (far * (0.35 + 0.75 * run)), 0.0);
        c = lay(c, in.color.rgb, 0.42 * near * in.press.w * inside);
        let e = length(gone) / max(far * 1.5 * run, 1e-3);
        var front = mix(0.2, 1.0, clamp((e - 0.45) / 0.37, 0.0, 1.0));
        front *= 1.0 - clamp((e - 0.82) / 0.18, 0.0, 1.0);
        let ring = inside * smoothstep(-2.0 - 0.5 * soft, -2.0 + 0.5 * soft, d);
        c = lay(c, round_the_piece(in, p), front * ring * in.press.w);
    }

    // The hand: the five colours on the edge near the pointer, or all round it
    // for the keyboard's focus.
    let heat = select(in.hand.z, 0.0, look == LOOK_CLEAR);
    if ((heat > 0.0 || in.held.w > 0.0) && inside > 0.0) {
        let near = 1.0 - clamp((length(p - in.hand.xy) / 84.0 - 0.1) / 0.9, 0.0, 1.0);
        let band = inside * smoothstep(-1.5 - 0.5 * soft, -1.5 + 0.5 * soft, d);
        c = lay(c, round_the_piece(in, p), max(heat * near, in.held.w) * band);
    }

    let a = in.frame.z * clip_coverage(in.position.xy);
    if (!(c.a * a > 0.0)) {
        discard;
    }
    return c * a;
}
