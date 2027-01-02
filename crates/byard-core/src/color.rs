//! Colour, and the one place its transfer function lives.
//!
//! # Why this is in core
//!
//! Because it is a fact about the engine, not about the language. A colour is
//! *written* the way a designer reads it (`0x5B8DEF` is the number out of the
//! design tool, an sRGB-encoded triple), and everything downstream of this
//! module is linear: `RenderFrame`'s colours are documented as linear, and each
//! fragment shader encodes its colour once, on write, into a `Unorm` target
//! (RFC-0060), so the blend mixes sRGB bytes like the tools a design comes
//! from. [`wgsl_transfer`] is that encode, generated from the same constants.
//!
//! It used to live in the compiler, which was fine while `byld` was the only
//! thing that produced colours. A package's native view produces them too
//! (RFC-0039), and a second implementation of a transfer function is a second
//! chance to get it wrong: the engine already spent a release displaying every
//! colour lighter than it was written, because one path encoded twice.

/// Where the sRGB → linear curve leaves its straight segment.
const DECODE_KNEE: f32 = 0.040_45;
/// Where the linear → sRGB curve leaves its straight segment.
const ENCODE_KNEE: f32 = 0.003_130_8;
/// The slope of both straight segments' encoded side.
const LINEAR_SLOPE: f32 = 12.92;
/// The curve's offset.
const OFFSET: f32 = 0.055;
/// The curve's scale, `1 + OFFSET`.
const SCALE: f32 = 1.055;
/// The curve's exponent.
const GAMMA: f32 = 2.4;

/// One channel of sRGB gamma → linear.
///
/// The IEC 61966-2-1 piecewise transfer, not a `powf(2.2)` approximation: the
/// approximation is visibly wrong in the darkest few percent, which is exactly
/// where a dark UI spends most of its range.
#[must_use]
pub fn srgb_to_linear(c: f32) -> f32 {
    if c <= DECODE_KNEE {
        c / LINEAR_SLOPE
    } else {
        ((c + OFFSET) / SCALE).powf(GAMMA)
    }
}

/// One channel of linear → sRGB gamma, the inverse of [`srgb_to_linear`].
#[must_use]
pub fn linear_to_srgb(c: f32) -> f32 {
    if c <= ENCODE_KNEE {
        c * LINEAR_SLOPE
    } else {
        SCALE * c.powf(1.0 / GAMMA) - OFFSET
    }
}

/// `c`, linear and straight alpha, as the bytes of its sRGB colour and its
/// alpha, red in the lowest: what `unpack4x8unorm` reads.
#[must_use]
pub fn pack_srgb(c: [f32; 4]) -> u32 {
    let encoded = [
        linear_to_srgb(c[0]),
        linear_to_srgb(c[1]),
        linear_to_srgb(c[2]),
        c[3],
    ];
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let bytes = encoded.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8);
    u32::from_le_bytes(bytes)
}

/// The linear straight-alpha colour that [`pack_srgb`] packed.
#[must_use]
pub fn unpack_srgb(packed: u32) -> [f32; 4] {
    let [r, g, b, a] = packed.to_le_bytes().map(|v| f32::from(v) / 255.0);
    [srgb_to_linear(r), srgb_to_linear(g), srgb_to_linear(b), a]
}

/// The WGSL every colour-writing fragment shader ends with (RFC-0060),
/// generated from the constants above so the curve is written once.
///
/// It defines `byard_encode(c: f32) -> f32`, its inverse `byard_decode`, `byard_out(c: vec4<f32>)` (a
/// straight-alpha colour in, the encoded one out) and `byard_out_premul`
/// (premultiplied in, premultiplied encoded out, zero alpha kept as zero).
/// The render targets are `Unorm`, so what a shader writes is the sRGB byte,
/// and the fixed-function blend mixes encoded values like a design tool does.
#[must_use]
pub fn wgsl_transfer() -> &'static str {
    static SOURCE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    SOURCE.get_or_init(|| {
        format!(
            "// Linear to sRGB, generated from byard_core::color (RFC-0060).
fn byard_encode(c: f32) -> f32 {{
    let v = clamp(c, 0.0, 1.0);
    if (v <= {ENCODE_KNEE:?}) {{
        return v * {LINEAR_SLOPE:?};
    }}
    return {SCALE:?} * pow(v, {inv:?}) - {OFFSET:?};
}}

fn byard_decode(c: f32) -> f32 {{
    if (c <= {DECODE_KNEE:?}) {{
        return c / {LINEAR_SLOPE:?};
    }}
    return pow((c + {OFFSET:?}) / {SCALE:?}, {GAMMA:?});
}}

fn byard_out(c: vec4<f32>) -> vec4<f32> {{
    return vec4<f32>(byard_encode(c.r), byard_encode(c.g), byard_encode(c.b), c.a);
}}

fn byard_out_premul(c: vec4<f32>) -> vec4<f32> {{
    if (!(c.a > 0.0)) {{
        return vec4<f32>(0.0);
    }}
    let straight = c.rgb / c.a;
    return vec4<f32>(
        byard_encode(straight.r) * c.a,
        byard_encode(straight.g) * c.a,
        byard_encode(straight.b) * c.a,
        c.a,
    );
}}
",
            inv = 1.0 / GAMMA
        )
    })
}

/// Parses a colour integer into **linear-space** RGBA (6-digit ⇒ opaque,
/// 8-digit ⇒ alpha-first `0xAARRGGBB`), RFC-0005 §1.
///
/// Alpha is **not** transferred: it is a coverage fraction, not a colour, and
/// has never been gamma-encoded.
#[must_use]
#[allow(
    clippy::cast_precision_loss,
    reason = "a masked byte is 0..=255, which every f32 represents exactly"
)]
pub fn to_rgba(hex: i64, alpha_byte: bool) -> [f32; 4] {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let v = hex as u32;
    let f = |b: u32| srgb_to_linear((b & 0xFF) as f32 / 255.0);
    let a = |b: u32| (b & 0xFF) as f32 / 255.0;
    if alpha_byte {
        [f(v >> 16), f(v >> 8), f(v), a(v >> 24)]
    } else {
        [f(v >> 16), f(v >> 8), f(v), 1.0]
    }
}

/// What marks a packed colour as one with an alpha byte, whatever that is: the
/// bit above `0xAARRGGBB`, which tells `0x00FFFFFF` from `0xFFFFFF`.
pub const ALPHA_TAG: i64 = 1 << 32;

/// Whether a packed colour carries an alpha byte: it is tagged as one that does
/// ([`ALPHA_TAG`]) or, when no literal wrote it, is above `0xFFFFFF`.
#[must_use]
pub fn has_alpha(hex: i64) -> bool {
    #[allow(clippy::cast_sign_loss)]
    let magnitude = (hex as u64) & 0xFFFF_FFFF;
    hex & ALPHA_TAG != 0 || magnitude > 0x00FF_FFFF
}

/// Linear sRGB as `OKLab` `[L, a, b]`, where equal steps look equal.
#[must_use]
#[allow(clippy::many_single_char_names)] // standard colour-space notation
pub fn oklab([r, g, b]: [f32; 3]) -> [f32; 3] {
    // Björn Ottosson's linear-sRGB → OKLab.
    let l = 0.412_221_47 * r + 0.536_332_55 * g + 0.051_445_995 * b;
    let m = 0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b;
    let s = 0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b;
    let (l_, m_, s_) = (l.cbrt(), m.cbrt(), s.cbrt());
    [
        0.210_454_26 * l_ + 0.793_617_8 * m_ - 0.004_072_047 * s_,
        1.977_998_5 * l_ - 2.428_592_2 * m_ + 0.450_593_7 * s_,
        0.025_904_037 * l_ + 0.782_771_77 * m_ - 0.808_675_77 * s_,
    ]
}

/// `OKLab` as linear sRGB, unclamped: a spring can overshoot a channel out of
/// gamut, and what to do then is the caller's.
#[must_use]
#[allow(clippy::many_single_char_names)] // standard colour-space notation
pub fn from_oklab([big_l, a, b]: [f32; 3]) -> [f32; 3] {
    let l_ = big_l + 0.396_337_78 * a + 0.215_803_76 * b;
    let m_ = big_l - 0.105_561_346 * a - 0.063_854_17 * b;
    let s_ = big_l - 0.089_484_18 * a - 1.291_485_5 * b;
    let (l, m, s) = (l_ * l_ * l_, m_ * m_ * m_, s_ * s_ * s_);
    [
        4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s,
        -1.268_438 * l + 2.609_757_4 * m - 0.341_319_38 * s,
        -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s,
    ]
}

/// The four channels a packed colour moves by: `OKLab` **premultiplied by alpha**,
/// then alpha as `0..=1` (RFC-0010 A3, RFC-0057 §2).
///
/// Premultiplied, so a fade from or to a translucent colour keeps the other
/// end's hue the whole way: halfway from `0x00000000` to `0xFF5B8DEF` is half
/// of the blue, not a darker colour that is turning blue.
#[must_use]
pub fn channels(hex: i64) -> [f32; 4] {
    let [red, green, blue, alpha] = to_rgba(hex, has_alpha(hex));
    let [l, a, b] = oklab([red, green, blue]);
    [l * alpha, a * alpha, b * alpha, alpha]
}

/// The packed colour of four [`channels`], tagged as one with alpha so that one
/// that has faded to nothing is not read as an opaque one.
#[must_use]
pub fn from_channels(channels: [f32; 4]) -> i64 {
    let alpha = channels[3];
    #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
    let alpha_byte = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
    // Nothing is visible below half a step of alpha, and the colour of nothing
    // is undefined: the division below would amplify noise.
    let rgb = if alpha_byte == 0 {
        0
    } else {
        #[allow(clippy::cast_possible_truncation)]
        let byte = |c: f32| (linear_to_srgb(c).clamp(0.0, 1.0) * 255.0).round() as i64;
        let lab = [channels[0], channels[1], channels[2]].map(|c| c / alpha);
        let [r, g, b] = from_oklab(lab);
        (byte(r) << 16) | (byte(g) << 8) | byte(b)
    };
    ALPHA_TAG | (i64::from(alpha_byte) << 24) | rgb
}

/// The packed colour `t` of the way from one to another, as a fade between
/// them goes.
#[must_use]
pub fn mix(from: i64, to: i64, t: f32) -> i64 {
    let (from, to) = (channels(from), channels(to));
    from_channels(std::array::from_fn(|i| from[i] + (to[i] - from[i]) * t))
}

/// [`mix`] of two linear straight-alpha colours, without going through bytes.
/// What an overshooting spring takes out of gamut is clamped.
#[must_use]
pub fn mix_linear(from: [f32; 4], to: [f32; 4], t: f32) -> [f32; 4] {
    if t <= 0.0 {
        return from;
    }
    if (t - 1.0).abs() < f32::EPSILON {
        return to;
    }
    let premultiplied = |c: [f32; 4]| {
        let [l, a, b] = oklab([c[0], c[1], c[2]]);
        [l * c[3], a * c[3], b * c[3], c[3]]
    };
    let (from, to) = (premultiplied(from), premultiplied(to));
    let mixed: [f32; 4] = std::array::from_fn(|i| from[i] + (to[i] - from[i]) * t);
    if mixed[3] <= 1e-6 {
        return [0.0; 4];
    }
    let lab = [mixed[0], mixed[1], mixed[2]].map(|c| c / mixed[3]);
    let [r, g, b] = from_oklab(lab).map(|c| c.clamp(0.0, 1.0));
    [r, g, b, mixed[3].clamp(0.0, 1.0)]
}

/// The colour a package widget writes: `0xRRGGBB` opaque, `0xAARRGGBB` with an
/// alpha byte, decoded to the linear RGBA the engine paints in (RFC-0039).
///
/// The magnitude is what distinguishes the two forms here, because a value
/// reaching Rust has no lexer tag on it: above `0x00FF_FFFF` is alpha-first.
/// A widget wanting a fully transparent colour writes `0x00_00_00_00`, which
/// is opaque black at zero alpha either way.
#[must_use]
pub fn rgba(hex: u32) -> [f32; 4] {
    to_rgba(i64::from(hex), hex > 0x00FF_FFFF)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_written_colour_survives_the_round_trip() {
        // The defect this module exists to make impossible: mid grey written
        // as 0x808080 reached the screen as 0xBC, because it was encoded
        // twice. Decoding and re-encoding must land back on the byte that was
        // written.
        for byte in [0u32, 1, 64, 128, 200, 255] {
            let linear = rgba(byte << 16 | byte << 8 | byte);
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let back = (linear_to_srgb(linear[0]) * 255.0).round() as u32;
            assert_eq!(back, byte, "{byte} did not survive the round trip");
        }
    }

    #[test]
    fn an_alpha_byte_is_a_coverage_fraction_not_a_colour() {
        let half = rgba(0x8000_0000);
        assert!(
            (half[3] - 128.0 / 255.0).abs() < 1e-6,
            "alpha is linear coverage, never gamma-encoded: {half:?}"
        );
    }

    #[test]
    fn six_digits_are_opaque() {
        assert!((rgba(0x00FF_FFFF)[3] - 1.0).abs() < f32::EPSILON);
        assert!((rgba(0x0000_0000)[3] - 1.0).abs() < f32::EPSILON);
    }
}
