// The mark of Byard's tools: the forms of the home page's hero (site/aurora.js),
// drawn by the engine, the eye of Iris's icon and the echoes of Estela's. Two
// rounded squares that can melt into one, with lobes, lit by five lights and with
// their glow outside. Lengths are in marks: 1 is as wide as the mark, and the quad
// is `ROOM` of them.

const ROOM: f32 = 2.3;

// What the pupil is, in sRGB, and how much of it its light takes: 16 of 39.
const NIGHT = vec3<f32>(0.0431, 0.0549, 0.0745);
const SPARK: f32 = 0.41;

// The five lights and their halos, in OKLab, so two of them mix without a grey.
const LIGHT = array<vec3<f32>, 5>(
    vec3<f32>(0.62603, -0.05332, -0.19784),
    vec3<f32>(0.80321, -0.18954, 0.10590),
    vec3<f32>(0.82985, 0.02598, 0.16932),
    vec3<f32>(0.64726, 0.22518, 0.08196),
    vec3<f32>(0.56072, 0.12445, -0.24852),
);
const HALO_DARK = array<vec3<f32>, 5>(
    vec3<f32>(0.52321, -0.03218, -0.26406),
    vec3<f32>(0.71767, -0.16390, 0.08209),
    vec3<f32>(0.74928, 0.09531, 0.15210),
    vec3<f32>(0.63460, 0.23937, 0.08101),
    vec3<f32>(0.50790, 0.08456, -0.28084),
);
const HALO_LIGHT = array<vec3<f32>, 5>(
    vec3<f32>(0.79901, -0.04859, -0.09853),
    vec3<f32>(0.84174, -0.11515, 0.03928),
    vec3<f32>(0.88322, 0.01603, 0.11576),
    vec3<f32>(0.79269, 0.10276, 0.06252),
    vec3<f32>(0.78855, 0.05386, -0.10888),
);

struct Out {
    @builtin(position) position: vec4<f32>,
    @location(0) at: vec2<f32>,
    // Where each half is and its half side. The last number is how much the two
    // melt in the first, and the pupil's radius in the second.
    @location(1) @interpolate(flat) body_a: vec4<f32>,
    @location(2) @interpolate(flat) body_b: vec4<f32>,
    @location(3) @interpolate(flat) corner_a: vec4<f32>,
    @location(4) @interpolate(flat) corner_b: vec4<f32>,
    @location(5) @interpolate(flat) lobe: vec4<f32>,
    // The middle of the two halves, how far they melt and where the lights are.
    @location(6) @interpolate(flat) place: vec4<f32>,
    // How much the lights stand round the middle, how bright they are, how long
    // the line they stand on is otherwise, and whether the ground is dark.
    @location(7) @interpolate(flat) look: vec4<f32>,
    // One pixel of the screen, in marks.
    @location(8) @interpolate(flat) px: f32,
    // How far down its way each echo of the first half is, and the gap between
    // each and the one before it. Both at 0 is none.
    @location(9) @interpolate(flat) trail: vec3<f32>,
};

@vertex
fn vs_main(
    @location(0) quad: vec2<f32>,
    @location(1) rect: vec4<f32>,
    @location(2) body_a: vec4<f32>,
    @location(3) body_b: vec4<f32>,
    @location(4) corner_a: vec4<f32>,
    @location(5) corner_b: vec4<f32>,
    @location(6) lobe: vec4<f32>,
    @location(7) place: vec4<f32>,
    @location(8) look: vec4<f32>,
    @location(9) trail: vec3<f32>,
    @location(15) depth: f32,
) -> Out {
    var out: Out;
    out.position = to_clip(rect.xy + quad * rect.zw, depth);
    out.at = (quad - 0.5) * ROOM;
    out.body_a = body_a;
    out.body_b = body_b;
    out.corner_a = corner_a;
    out.corner_b = corner_b;
    out.lobe = lobe;
    out.place = place;
    out.look = look;
    out.trail = trail;
    out.px = ROOM / max(rect.z * viewport.z, 1.0);
    return out;
}

// OKLab to sRGB, as the screen shows it.
fn shown(c: vec3<f32>) -> vec3<f32> {
    let l = mat3x3<f32>(1.0, 1.0, 1.0, 0.3963, -0.1056, -0.0895, 0.2158, -0.0639, -1.2915) * c;
    let m = l * l * l;
    let rgb = mat3x3<f32>(4.0767, -1.2684, -0.0042, -3.3077, 2.6098, -0.7034, 0.2310, -0.3413, 1.7076) * m;
    return pow(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(1.0 / 2.2));
}

// sRGB to the linear colour the engine takes.
fn linear(c: vec3<f32>) -> vec3<f32> {
    return select(pow((c + 0.055) / 1.055, vec3<f32>(2.4)), c / 12.92, c <= vec3<f32>(0.04045));
}

// How far `at` is from one half: a square with corners of their own, which are
// a circle's when they reach the middle and a softer curve before that.
fn half_at(body: vec4<f32>, corner: vec4<f32>, lobe: vec4<f32>, at: vec2<f32>) -> f32 {
    let p = at - body.xy;
    let amp = (lobe.y + lobe.w) * body.z;
    let h = max(body.z - amp, 0.004);
    let r = min(corner * body.z, vec4<f32>(h));
    let q = select(select(r.x, r.w, p.y > 0.0), select(r.y, r.z, p.y > 0.0), p.x > 0.0);
    let e = mix(2.7, 2.0, smoothstep(0.62, 1.0, q / h));
    let d = abs(p) - h + q;
    let m = max(d, vec2<f32>(1e-4));
    var f = min(max(d.x, d.y), 0.0) + pow(pow(m.x, e) + pow(m.y, e), 1.0 / e) - q;
    if (amp > 0.0004) {
        let l = length(p);
        let t = atan2(p.y, p.x) + 1.5708;
        let wave = (lobe.y * cos(lobe.x * t) + lobe.w * cos(lobe.z * t)) * body.z * smoothstep(0.15, 0.9, l / h);
        let g = (lobe.y * lobe.x + lobe.w * lobe.z) * body.z / max(l, h * 0.55);
        f = (f - wave) / sqrt(1.0 + g * g * 0.5);
    }
    return f;
}

@fragment
fn fs_main(in: Out) -> @location(0) vec4<f32> {
    let p = in.at;
    let fuse = in.place.z;
    let phase = in.place.w;
    let around = in.look.x;
    let glow = in.look.y;

    let a = half_at(in.body_a, in.corner_a, in.lobe, p);
    let b = half_at(in.body_b, in.corner_b, in.lobe, p);
    let k = clamp(0.5 + 0.5 * (a - b) / fuse, 0.0, 1.0);
    let d = mix(a, b, k) - fuse * k * (1.0 - k) * in.body_a.w;

    // The eye's pupil: `edge` is how far this is from what is lit, outside it or
    // in the pupil.
    let c = length(p - in.place.xy);
    let pupil = in.body_b.w - c;
    var edge = select(d, max(d, pupil), in.body_b.w > 0.0);

    // The echoes: the same body further down its way, each less the one before it
    // and the gap round that. `whole` is all of them with the gaps filled.
    var whole = d;
    if (in.trail.y > 0.0) {
        let down = vec2<f32>(1.0, -1.0);
        let near_one = half_at(in.body_a, in.corner_a, in.lobe, p + down * in.trail.x);
        let far_one = half_at(in.body_a, in.corner_a, in.lobe, p + down * in.trail.y);
        edge = min(edge, max(near_one, in.trail.z - d));
        edge = min(edge, max(far_one, in.trail.z - min(d, near_one)));
        whole = min(d, min(near_one, far_one));
    }
    // A gap shows the ground, with none of the glow.
    let clear = 1.0 - clamp(-whole / in.px, 0.0, 1.0) * step(0.0001, in.trail.y);

    let x = max(edge, 0.0);
    let near = exp(-x * 118.0 / (4.0 + 5.0 * glow));
    let away = exp(-x * 118.0 / (10.0 + 24.0 * glow));
    if (min(d, edge) > in.px && away * glow < 0.004) {
        discard;
    }

    // Each light's share here: five of them round the middle, or on a line
    // across the two halves.
    let q = p - in.place.xy;
    let far = max(length(q) - 0.4, 0.0) * 6.0;
    let fall = 26.0 / (1.0 + far * far);
    var s = clamp(dot(q, vec2<f32>(0.70711, -0.70711)) / in.look.z + 0.5, 0.0, 1.0) + phase + 1.0;
    s = abs(s - 2.0 * floor(s / 2.0) - 1.0) * 4.0;
    var light = LIGHT;
    var halo_dark = HALO_DARK;
    var halo_light = HALO_LIGHT;
    var total = 0.0;
    var ring = vec3<f32>(0.0);
    var ring_halo = vec3<f32>(0.0);
    var line = vec3<f32>(0.0);
    var line_halo = vec3<f32>(0.0);
    for (var i = 0; i < 5; i++) {
        let turn = (f32(i) - phase) * 1.25664 - 1.5708;
        let to = q - vec2<f32>(cos(turn), sin(turn)) * 0.36;
        let r = exp(-dot(to, to) * fall) + 1e-5 / (1.0 + dot(to, to));
        let n = max(1.0 - abs(s - f32(i)), 0.0);
        let w = n * n * (3.0 - 2.0 * n);
        let spread = mix(halo_light[i], halo_dark[i], in.look.w);
        total += r;
        ring += light[i] * r;
        ring_halo += spread * r;
        line += light[i] * w;
        line_halo += spread * w;
    }
    let core = shown(mix(line, ring / total, around));
    let soft = shown(mix(line_halo, ring_halo / total, around));

    let inside = clamp(0.5 - edge / in.px, 0.0, 1.0);
    let rim = smoothstep(1.15, 0.62, length(p));
    let lit = (core * near * 1.24 + soft * away) * glow * rim;
    let veil = min((near * 0.76 + away * 0.68) * glow, 0.92) * rim;
    // On a dark ground the glow is added light, on a light one a tint.
    let added = vec4<f32>(lit, min(max(lit.r, max(lit.g, lit.b)), 1.0));
    let tint = vec4<f32>(min(lit / max(veil * 1.35, 0.001), vec3<f32>(1.0)) * veil, veil);
    let halo = mix(tint, added, in.look.w) * clear;

    var skin = mix(core, vec3<f32>(1.0), around * 0.18 * exp(min(edge, 0.0) * 45.0));
    skin = mix(skin, vec3<f32>(1.0), smoothstep(1.7, 0.3, abs(edge / in.px + 0.85)) * 0.22);
    // The pupil is night on any ground, with a little of the light round it.
    let deep = clamp(0.5 + pupil / in.px, 0.0, 1.0) * step(0.0001, in.body_b.w);
    let spark = clamp(0.5 - (c - in.body_b.w * SPARK) / in.px, 0.0, 1.0);
    let well = vec4<f32>(mix(NIGHT + core * near * glow * 0.4, vec3<f32>(1.0), spark), 1.0);
    var out = vec4<f32>(skin, 1.0) * inside + mix(halo, well, deep) * (1.0 - inside);
    // Less than one step of a channel, so a long fade has no bands.
    let grain = fract(sin(dot(in.position.xy, vec2<f32>(12.9898, 78.233))) * 43758.5453) - 0.5;
    out = clamp(out + grain / 255.0 * step(0.004, out.a), vec4<f32>(0.0), vec4<f32>(1.0));
    let rgb = min(out.rgb, vec3<f32>(out.a)) / max(out.a, 0.0001);
    return vec4<f32>(linear(rgb), out.a);
}
