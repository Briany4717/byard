// The shadow of a rounded box, shared by the pipelines that draw one.

fn corner_radius(p: vec2<f32>, r: vec4<f32>) -> f32 {
    if (p.y < 0.0) {
        return select(r.x, r.y, p.x > 0.0);
    }
    return select(r.w, r.z, p.x > 0.0);
}

fn erf2(x: vec2<f32>) -> vec2<f32> {
    let s = sign(x);
    let a = abs(x);
    var r = 1.0 + (0.278393 + (0.230389 + 0.078108 * (a * a)) * a) * a;
    r = r * r;
    return s - s / (r * r);
}

/// How much of a Gaussian of deviation `sigma` falls on a rounded box: closed
/// form across, four samples down. It is what a blurred `box-shadow` draws.
fn blurred(p: vec2<f32>, b: vec2<f32>, radii: vec4<f32>, sigma: f32) -> f32 {
    let low = p.y - b.y;
    let high = p.y + b.y;
    let start = clamp(-3.0 * sigma, low, high);
    let end = clamp(3.0 * sigma, low, high);
    let step = (end - start) / 4.0;
    var y = start + step * 0.5;
    var sum = 0.0;
    for (var i = 0; i < 4; i++) {
        let r = min(corner_radius(vec2<f32>(p.x, p.y - y), radii), min(b.x, b.y));
        let d = min(b.y - r - abs(p.y - y), 0.0);
        let half_width = b.x - r + sqrt(max(r * r - d * d, 0.0));
        let e = 0.5 + 0.5 * erf2((p.x + vec2<f32>(-half_width, half_width)) * (0.70710678 / sigma));
        sum += (e.y - e.x) * exp(-(y * y) / (2.0 * sigma * sigma)) * 0.39894228 / sigma * step;
        y += step;
    }
    return clamp(sum, 0.0, 1.0);
}
