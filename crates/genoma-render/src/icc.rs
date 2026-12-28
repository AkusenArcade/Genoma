//! A screen with an ICC profile: its frame, drawn in half floats as an SDR
//! screen's is, is written into its buffer in the screen's own colours, so
//! that sRGB looks as sRGB on it and a client's wider colours (tagged
//! through `color-management-v1`) reach as far as the panel does.
//!
//! The profile is read once, on the CPU, into what one pass applies to a
//! pixel: linear BT.709 to the panel's linear RGB, then a curve a channel
//! (a matrix profile); or linear BT.709 to BT.2020, a cube, then the curves
//! (a table profile). The curves carry the calibration a probe's software
//! leaves in the profile (`vcgt`), which the profile supposes is loaded.
//!
//! The intent is relative colorimetric with the black point compensated:
//! white is the panel's white, black its black, nothing between crushed.

use std::{borrow::Cow, collections::HashMap, sync::Arc};

use moxcms::{BarycentricWeightScale, ColorProfile, DataColorSpace, Layout, ProfileClass, ProfileText, RenderingIntent, ToneReprCurve, TransformOptions};

/// Entries of a channel's curve.
const CURVE: usize = 4096;
/// Nodes a side of a table profile's cube.
const CUBE: usize = 65;
/// No profile is this large: read no further.
const LARGEST: usize = 64 << 20;

/// An ICC display profile, ready to be applied.
pub struct Profile {
    /// The name its description gives.
    pub name: String,
    /// Linear BT.709 to the panel's linear RGB, or with a cube to linear
    /// BT.2020, by rows.
    matrix: [[f32; 3]; 3],
    /// The panel's signal at each node of BT.2020 encoded with gamma 2.2:
    /// red fastest, then green, then blue.
    cube: Option<Vec<[f32; 4]>>,
    /// The signal sent for each value of each channel: of a linear one
    /// encoded with gamma 2.2, or of what the cube gives.
    curves: Vec<[f32; 4]>,
}

impl std::fmt::Debug for Profile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Profile({:?}, {})", self.name, if self.cube.is_some() { "table" } else { "matrix" })
    }
}

/// Linear BT.709 to XYZ as profiles have it, adapted to D50, by rows.
const BT709_D50: [[f64; 3]; 3] = [[0.436_041_25, 0.385_112_91, 0.143_045_84], [0.222_484_54, 0.716_905_08, 0.060_610_38], [0.013_920_19, 0.097_067_24, 0.713_912_57]];
/// Linear BT.709 to linear BT.2020 (ITU-R BT.2087), by rows.
const BT709_2020: [[f32; 3]; 3] = [[0.627_404, 0.329_283, 0.043_313], [0.069_097, 0.919_540, 0.011_362], [0.016_391, 0.088_013, 0.895_595]];

impl Profile {
    /// An `.icc` or `.icm` file's bytes. Err: why it is of no use to a
    /// screen. A file that is broken in a way its reader does not expect is
    /// refused too, never a panic of the caller's.
    pub fn read(bytes: &[u8]) -> Result<Profile, String> {
        std::panic::catch_unwind(|| Profile::parse(bytes)).unwrap_or_else(|_| Err("not a readable ICC profile".into()))
    }

    fn parse(bytes: &[u8]) -> Result<Profile, String> {
        if bytes.len() > LARGEST || bytes.get(36..40) != Some(b"acsp") {
            return Err("not an ICC profile".into());
        }
        let p = ColorProfile::new_from_slice(&lab_as_read(bytes)).map_err(|e| format!("not a readable ICC profile: {e}"))?;
        if p.profile_class != ProfileClass::DisplayDevice {
            return Err("not a monitor's profile".into());
        }
        if p.color_space != DataColorSpace::Rgb {
            return Err("not an RGB profile".into());
        }
        let calibration = vcgt(bytes);
        let calibrated = |channel: usize, v: f64| calibration.as_ref().map_or(v, |c| sample(&c[channel], v)).clamp(0.0, 1.0);
        let name = name_of(&p).unwrap_or_else(|| "Unnamed profile".into());
        if p.lut_b_to_a_colorimetric.is_some() || p.lut_b_to_a_perceptual.is_some() {
            let cube = cube_of(&p)?;
            let curves = (0..CURVE).map(|i| i as f64 / (CURVE - 1) as f64).map(|v| [calibrated(0, v) as f32, calibrated(1, v) as f32, calibrated(2, v) as f32, 1.0]).collect();
            return Ok(Profile { name, matrix: BT709_2020, cube: Some(cube), curves });
        }
        let (Some(r), Some(g), Some(b)) = (&p.red_trc, &p.green_trc, &p.blue_trc) else { return Err("a profile with neither curves nor tables".into()) };
        let (x, y, z) = (p.red_colorant, p.green_colorant, p.blue_colorant);
        let panel = [[x.x, y.x, z.x], [x.y, y.y, z.y], [x.z, y.z, z.z]];
        let mut matrix = product(inverse(panel).ok_or("a profile whose primaries make no colour")?, BT709_D50);
        // White is the panel's own, whatever its colorants were rounded to.
        for row in &mut matrix {
            let white: f64 = row.iter().sum();
            if !(0.5..2.0).contains(&white) {
                return Err("a profile whose primaries do not make white".into());
            }
            row.iter_mut().for_each(|v| *v /= white);
        }
        let inverses = [inverse_curve(r)?, inverse_curve(g)?, inverse_curve(b)?];
        let curves = (0..CURVE)
            .map(|i| {
                let v = i as f64 / (CURVE - 1) as f64;
                let c = |channel: usize| calibrated(channel, sample(&inverses[channel], v)) as f32;
                [c(0), c(1), c(2), 1.0]
            })
            .collect();
        Ok(Profile { name, matrix: matrix.map(|r| r.map(|v| v as f32)), cube: None, curves })
    }

    /// What the pass does, for a display engine to do in its place: a
    /// linear BT.709 colour through the matrix (by rows), encoded with
    /// gamma 2.2, then through a curve a channel, its entries evenly
    /// spaced. None for a table profile, whose cube comes between.
    pub fn stages(&self) -> Option<(&[[f32; 3]; 3], &[[f32; 4]])> {
        self.cube.is_none().then_some((&self.matrix, &self.curves[..]))
    }

    /// One pixel as the pass writes it, without its dither: SDR-encoded
    /// (gamma 2.2, or the piecewise sRGB curve when `srgb`) BT.709 to the
    /// panel's signal. For a cursor plane, and for tests.
    pub fn apply(&self, encoded: [f32; 3], srgb: bool) -> [f32; 3] {
        let linear = encoded.map(|e| {
            let a = e.abs();
            e.signum() * if !srgb { a.powf(2.2) } else if a <= 0.04045 { a / 12.92 } else { ((a + 0.055) / 1.055).powf(2.4) }
        });
        let mut v = self.matrix.map(|r| (r[0] * linear[0] + r[1] * linear[1] + r[2] * linear[2]).clamp(0.0, 1.0).powf(1.0 / 2.2));
        if let Some(cube) = &self.cube {
            v = in_cube(cube, v);
        }
        std::array::from_fn(|c| {
            let at = v[c].clamp(0.0, 1.0) * (CURVE - 1) as f32;
            let i = (at as usize).min(CURVE - 2);
            let (a, b) = (self.curves[i][c], self.curves[i + 1][c]);
            a + (b - a) * (at - i as f32)
        })
    }
}

/// The file with the version its tables' Lab is written in: 16-bit tables
/// (`mft2`) write it as version 2 did in a version 4 profile too, and every
/// other kind as version 4 does, where moxcms goes by the profile's version
/// alone (0.8.1) and tints every grey.
fn lab_as_read(bytes: &[u8]) -> Cow<'_, [u8]> {
    let Some(table) = tag(bytes, b"B2A1").or_else(|| tag(bytes, b"B2A0")).filter(|_| bytes.get(20..24) == Some(b"Lab ")) else { return Cow::Borrowed(bytes) };
    let mut out = bytes.to_vec();
    out[8..10].copy_from_slice(if table.starts_with(b"mft2") { &[2, 0x40] } else { &[4, 0x30] });
    Cow::Owned(out)
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// The file from where a tag's data starts.
fn tag<'a>(bytes: &'a [u8], name: &[u8; 4]) -> Option<&'a [u8]> {
    let count = u32_at(bytes, 128)?.min(1024) as usize;
    let entry = (0..count).map(|i| 132 + i * 12).find(|at| bytes.get(*at..at + 4) == Some(name))?;
    bytes.get(u32_at(bytes, entry + 4)? as usize..)
}

/// Its description, the English one where there are several.
fn name_of(p: &ColorProfile) -> Option<String> {
    let text = match p.description.as_ref()? {
        ProfileText::PlainString(s) => s.clone(),
        ProfileText::Localizable(all) => all.iter().find(|l| l.language == "en").or(all.first())?.value.clone(),
        ProfileText::Description(d) => d.ascii_string.clone(),
    };
    let text = text.trim_matches(|c: char| c.is_whitespace() || c == '\0').to_owned();
    (!text.is_empty()).then_some(text)
}

/// The three tetrahedral steps of a node's cell: greys stay on the cell's
/// diagonal, so the cube does not tint them.
fn in_cube(cube: &[[f32; 4]], v: [f32; 3]) -> [f32; 3] {
    let at = v.map(|c| c.clamp(0.0, 1.0) * (CUBE - 1) as f32);
    let low = at.map(|c| (c as usize).min(CUBE - 2));
    let f: [f32; 3] = std::array::from_fn(|c| at[c] - low[c] as f32);
    let mut order = [0, 1, 2];
    order.sort_by(|a, b| f[*b].total_cmp(&f[*a]));
    let node = |n: [usize; 3]| cube[n[0] + CUBE * (n[1] + CUBE * n[2])];
    let mut corner = low;
    let mut last = node(corner);
    let mut out = [last[0], last[1], last[2]];
    for axis in order {
        corner[axis] += 1;
        let next = node(corner);
        (0..3).for_each(|c| out[c] += f[axis] * (next[c] - last[c]));
        last = next;
    }
    out
}

/// A table profile's cube, through its colorimetric table.
fn cube_of(p: &ColorProfile) -> Result<Vec<[f32; 4]>, String> {
    let said = |e| format!("a profile whose tables do not read: {e}");
    let options = TransformOptions { rendering_intent: RenderingIntent::RelativeColorimetric, barycentric_weight_scale: BarycentricWeightScale::High, ..Default::default() };
    let mut wide = ColorProfile::new_bt2020();
    let curve = |g: f32| Some(ToneReprCurve::Parametric(vec![g]));
    (wide.red_trc, wide.green_trc, wide.blue_trc) = (curve(2.2), curve(2.2), curve(2.2));
    wide.cicp = None;
    // How bright its black is, as a share of its white: what is darker
    // would all be black, so the range is taken onto it.
    let black = p
        .create_transform_f32(Layout::Rgb, &wide, Layout::Rgb, options)
        .ok()
        .and_then(|t| {
            let mut out = [0.0f32; 3];
            t.transform(&[0.0; 3], &mut out).ok()?;
            Some(out.iter().map(|v| v.max(0.0).powf(2.2)).sum::<f32>() / 3.0)
        })
        .filter(|b| b.is_finite())
        .unwrap_or(0.0)
        .min(0.1);
    let to = wide.create_transform_f32(Layout::Rgb, p, Layout::Rgb, options).map_err(said)?;
    let axis: Vec<f32> = (0..CUBE).map(|i| ((i as f32 / (CUBE - 1) as f32).powf(2.2) * (1.0 - black) + black).powf(1.0 / 2.2).min(1.0)).collect();
    let mut nodes = Vec::with_capacity(CUBE * CUBE * CUBE * 3);
    for b in &axis {
        for g in &axis {
            for r in &axis {
                nodes.extend_from_slice(&[*r, *g, *b]);
            }
        }
    }
    let mut out = vec![0.0f32; nodes.len()];
    to.transform(&nodes, &mut out).map_err(said)?;
    if out.iter().any(|v| !v.is_finite()) {
        return Err("a profile whose tables give no colour".into());
    }
    // Black is sent as none: what coarse tables leave of it (a few steps of
    // 255, not always grey) is taken off, less and less up to a tenth.
    let left = [out[0], out[1], out[2]];
    Ok(out
        .chunks_exact(3)
        .enumerate()
        .map(|(i, c)| {
            let top = (i % CUBE).max(i / CUBE % CUBE).max(i / CUBE / CUBE) as f32 / (CUBE - 1) as f32;
            let fade = (1.0 - top / 0.1).max(0.0);
            let v = |k: usize| (c[k] - left[k] * fade).clamp(0.0, 1.0);
            [v(0), v(1), v(2), 1.0]
        })
        .collect())
}

/// `table`, evenly spaced over 0…1, at `v`.
fn sample(table: &[f64], v: f64) -> f64 {
    let at = v.clamp(0.0, 1.0) * (table.len() - 1) as f64;
    let i = (at as usize).min(table.len().saturating_sub(2));
    let b = table.get(i + 1).copied().unwrap_or(table[i]);
    table[i] + (b - table[i]) * (at - i as f64)
}

/// A tone curve (signal to light) at `v`, as ICC.1 writes them.
fn tone(curve: &ToneReprCurve, v: f64) -> f64 {
    match curve {
        ToneReprCurve::Lut(t) if t.is_empty() => v,
        // One entry: a gamma, in eighths of a byte (u8Fixed8).
        ToneReprCurve::Lut(t) if t.len() == 1 => v.powf(f64::from(t[0]) / 256.0),
        ToneReprCurve::Lut(t) => {
            let at = v.clamp(0.0, 1.0) * (t.len() - 1) as f64;
            let i = (at as usize).min(t.len() - 2);
            let (a, b) = (f64::from(t[i]), f64::from(t[i + 1]));
            (a + (b - a) * (at - i as f64)) / 65535.0
        }
        ToneReprCurve::Parametric(p) => {
            let p: Vec<f64> = p.iter().map(|v| f64::from(*v)).collect();
            let power = |base: f64, g: f64| base.max(0.0).powf(g);
            match p[..] {
                [g] => power(v, g),
                [g, a, b] => if v >= -b / a { power(a * v + b, g) } else { 0.0 },
                [g, a, b, c] => if v >= -b / a { power(a * v + b, g) + c } else { c },
                [g, a, b, c, d] => if v >= d { power(a * v + b, g) } else { c * v },
                [g, a, b, c, d, e, f] => if v >= d { power(a * v + b, g) + e } else { c * v + f },
                _ => f64::NAN,
            }
        }
    }
}

/// A tone curve undone: the signal for each light, the light encoded with
/// gamma 2.2 so the darks have as many entries as they need. Its own black
/// and white are 0 and 1 (the black point compensated), and where a
/// measured curve dips it is held, so there is one signal for each light.
fn inverse_curve(curve: &ToneReprCurve) -> Result<Vec<f64>, String> {
    const STEPS: usize = 16384;
    let mut light: Vec<f64> = (0..=STEPS).map(|i| tone(curve, i as f64 / STEPS as f64)).collect();
    let (black, white) = (light[0], light[STEPS]);
    if light.iter().any(|v| !v.is_finite()) || white - black < 0.1 {
        return Err("a profile whose curves do not rise".into());
    }
    let mut top = 0.0f64;
    for v in &mut light {
        top = top.max(((*v - black) / (white - black)).clamp(0.0, 1.0));
        *v = top;
    }
    Ok((0..CURVE)
        .map(|i| {
            if i == 0 {
                return 0.0;
            }
            let want = (i as f64 / (CURVE - 1) as f64).powf(2.2);
            let above = light.partition_point(|v| *v < want).clamp(1, STEPS);
            let (a, b) = (light[above - 1], light[above]);
            let part = if b > a { ((want - a) / (b - a)).clamp(0.0, 1.0) } else { 1.0 };
            ((above - 1) as f64 + part) / STEPS as f64
        })
        .collect())
}

/// The calibration left in the profile by what measured the screen (the
/// private `vcgt` tag: what it would load into the graphics card), a table
/// a channel. None without one, or with one that does not read.
fn vcgt(bytes: &[u8]) -> Option<[Vec<f64>; 3]> {
    let tag = tag(bytes, b"vcgt")?;
    if tag.get(..4) != Some(b"vcgt") {
        return None;
    }
    if u32_at(tag, 8)? == 1 {
        // A formula: gamma, minimum and maximum a channel (s15Fixed16).
        let n = |i: usize| Some(f64::from(u32_at(tag, 12 + i * 4)? as i32) / 65536.0);
        let channel = |c: usize| {
            let (gamma, min, max) = (n(c * 3)?, n(c * 3 + 1)?, n(c * 3 + 2)?);
            (gamma > 0.0).then(|| (0..1024).map(|i| min + (max - min) * (f64::from(i) / 1023.0).powf(gamma)).collect())
        };
        return Some([channel(0)?, channel(1)?, channel(2)?]);
    }
    let (channels, entries, size) = (u16_at(tag, 12)? as usize, u16_at(tag, 14)? as usize, u16_at(tag, 16)? as usize);
    if !matches!(channels, 1 | 3) || entries < 2 || !matches!(size, 1 | 2) {
        return None;
    }
    let data = tag.get(18..18 + channels * entries * size)?;
    let channel = |c: usize| {
        let from = if channels == 3 { c * entries } else { 0 };
        (0..entries).map(|i| if size == 1 { f64::from(data[from + i]) / 255.0 } else { f64::from(u16_at(data, (from + i) * 2).unwrap_or(0)) / 65535.0 }).collect()
    };
    Some([channel(0), channel(1), channel(2)])
}

fn inverse(m: [[f64; 3]; 3]) -> Option<[[f64; 3]; 3]> {
    let c = |a: usize, b: usize, d: usize, e: usize| m[a][b] * m[d][e] - m[a][e] * m[d][b];
    let det = m[0][0] * c(1, 1, 2, 2) - m[0][1] * c(1, 0, 2, 2) + m[0][2] * c(1, 0, 2, 1);
    if !det.is_finite() || det.abs() < 1e-6 {
        return None;
    }
    let rows = [[c(1, 1, 2, 2), -c(0, 1, 2, 2), c(0, 1, 1, 2)], [-c(1, 0, 2, 2), c(0, 0, 2, 2), -c(0, 0, 1, 2)], [c(1, 0, 2, 1), -c(0, 0, 2, 1), c(0, 0, 1, 1)]];
    Some(rows.map(|r| r.map(|v| v / det)))
}

fn product(a: [[f64; 3]; 3], b: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
    std::array::from_fn(|r| std::array::from_fn(|c| (0..3).map(|k| a[r][k] * b[k][c]).sum()))
}

const SOURCE: &str = r#"
struct Params {
    // Linear BT.709 to what the curves (or the cube) are read with, by
    // rows; the fourth of the first is 1 for SDR decoded with the
    // piecewise sRGB curve, of the second the cube's side (0: none), of
    // the third one step of the buffer.
    r: vec4<f32>,
    g: vec4<f32>,
    b: vec4<f32>,
};

@group(0) @binding(0) var canvas: texture_2d<f32>;
@group(0) @binding(1) var<uniform> p: Params;
@group(0) @binding(2) var curves: texture_2d<f32>;
@group(0) @binding(3) var cube: texture_3d<f32>;

@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let q = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(q * 2.0 - 1.0, 0.0, 1.0);
}

// As the pass for HDR decodes it, the sign kept.
fn decode(e: vec3<f32>) -> vec3<f32> {
    let a = abs(e);
    var l = pow(a, vec3<f32>(2.2));
    if p.r.w > 0.5 {
        l = select(pow((a + 0.055) / 1.055, vec3<f32>(2.4)), a / 12.92, a <= vec3<f32>(0.04045));
    }
    return sign(e) * l;
}

fn node(at: vec3<i32>) -> vec3<f32> {
    return textureLoad(cube, at, 0).rgb;
}

// Tetrahedral: along the cell's edges, the farthest axis first.
fn in_cube(v: vec3<f32>, side: f32) -> vec3<f32> {
    let at = v * (side - 1.0);
    let low = min(floor(at), vec3<f32>(side - 2.0));
    let f = at - low;
    let o = vec3<i32>(low);
    var first = vec3<i32>(0, 0, 1);
    var last = vec3<i32>(1, 0, 0);
    var s = vec3<f32>(f.b, f.g, f.r);
    if f.r >= f.g && f.g >= f.b {
        first = vec3<i32>(1, 0, 0); last = vec3<i32>(0, 0, 1); s = f.rgb;
    } else if f.r >= f.b && f.b >= f.g {
        first = vec3<i32>(1, 0, 0); last = vec3<i32>(0, 1, 0); s = f.rbg;
    } else if f.b >= f.r && f.r >= f.g {
        first = vec3<i32>(0, 0, 1); last = vec3<i32>(0, 1, 0); s = f.brg;
    } else if f.g >= f.r && f.r >= f.b {
        first = vec3<i32>(0, 1, 0); last = vec3<i32>(0, 0, 1); s = f.grb;
    } else if f.g >= f.b && f.b >= f.r {
        first = vec3<i32>(0, 1, 0); last = vec3<i32>(1, 0, 0); s = f.gbr;
    }
    let one = vec3<i32>(1);
    return (1.0 - s.x) * node(o) + (s.x - s.y) * node(o + first) + (s.y - s.z) * node(o + one - last) + s.z * node(o + one);
}

fn curve(v: vec3<f32>) -> vec3<f32> {
    let n = f32(textureDimensions(curves).x) - 1.0;
    let at = clamp(v, vec3<f32>(0.0), vec3<f32>(1.0)) * n;
    let low = min(floor(at), vec3<f32>(n - 1.0));
    let i = vec3<i32>(low);
    let a = vec3<f32>(textureLoad(curves, vec2<i32>(i.r, 0), 0).r, textureLoad(curves, vec2<i32>(i.g, 0), 0).g, textureLoad(curves, vec2<i32>(i.b, 0), 0).b);
    let b = vec3<f32>(textureLoad(curves, vec2<i32>(i.r + 1, 0), 0).r, textureLoad(curves, vec2<i32>(i.g + 1, 0), 0).g, textureLoad(curves, vec2<i32>(i.b + 1, 0), 0).b);
    return mix(a, b, at - low);
}

@fragment fn fs(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let c = textureLoad(canvas, vec2<i32>(at.xy), 0);
    let l = decode(c.rgb);
    let m = vec3<f32>(dot(p.r.xyz, l), dot(p.g.xyz, l), dot(p.b.xyz, l));
    var v = pow(clamp(m, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(1.0 / 2.2));
    if p.g.w > 0.5 {
        v = in_cube(v, p.g.w);
    }
    v = curve(v);
    // What falls between two steps of the buffer is spread over neighbours,
    // always the same ones: a gradient corrected in 8 bits shows no bands.
    // Less than half a step, so a value that has a step keeps it.
    let noise = fract(52.9829189 * fract(dot(floor(at.xy), vec2<f32>(0.06711056, 0.00583715))));
    return vec4<f32>(v + (noise - 0.5) * 0.98 * p.b.w, 1.0);
}
"#;

/// The pass that applies profiles, one pipeline per buffer format, and what
/// each owner's profile needs on the GPU.
pub(crate) struct Correct {
    module: wgpu::ShaderModule,
    layout: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
    pipelines: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    ready: HashMap<crate::SurfaceId, Ready>,
}

struct Ready {
    /// What it was made for.
    profile: Arc<Profile>,
    srgb: bool,
    format: wgpu::TextureFormat,
    params: wgpu::Buffer,
    curves: wgpu::TextureView,
    cube: wgpu::TextureView,
}

impl Correct {
    pub(crate) fn new(device: &wgpu::Device) -> Correct {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("icc"), source: wgpu::ShaderSource::Wgsl(SOURCE.into()) });
        let texture = |binding: u32, view_dimension: wgpu::TextureViewDimension| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: false }, view_dimension, multisampled: false },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("icc"),
            entries: &[
                texture(0, wgpu::TextureViewDimension::D2),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
                texture(2, wgpu::TextureViewDimension::D2),
                texture(3, wgpu::TextureViewDimension::D3),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("icc"), bind_group_layouts: &[Some(&layout)], ..Default::default() });
        Correct { module, layout, pipeline_layout, pipelines: HashMap::new(), ready: HashMap::new() }
    }

    /// `canvas` written through `profile` into `to`, a buffer of `format`,
    /// the whole of it or, when it holds an older one, only `parts`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn pass(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        owner: crate::SurfaceId,
        profile: &Arc<Profile>,
        srgb: bool,
        canvas: &wgpu::TextureView,
        to: &wgpu::TextureView,
        format: wgpu::TextureFormat,
        parts: Option<&[[u32; 4]]>,
    ) {
        let (module, layout) = (&self.module, &self.pipeline_layout);
        let pipeline = self.pipelines.entry(format).or_insert_with(|| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("icc"),
                layout: Some(layout),
                vertex: wgpu::VertexState { module, entry_point: Some("vs"), buffers: &[], compilation_options: Default::default() },
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some("fs"),
                    targets: &[Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        });
        if self.ready.get(&owner).is_none_or(|r| !Arc::ptr_eq(&r.profile, profile) || r.srgb != srgb || r.format != format) {
            self.ready.insert(owner, Ready::new(device, queue, profile, srgb, format));
        }
        let ready = &self.ready[&owner];
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("icc"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(canvas) },
                wgpu::BindGroupEntry { binding: 1, resource: ready.params.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&ready.curves) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&ready.cube) },
            ],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("icc"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: to,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: if parts.is_some() { wgpu::LoadOp::Load } else { wgpu::LoadOp::Clear(wgpu::Color::BLACK) }, store: wgpu::StoreOp::Store },
            })],
            ..Default::default()
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &group, &[]);
        let Some(parts) = parts else {
            pass.draw(0..3, 0..1);
            return;
        };
        for &[x, y, w, h] in parts {
            pass.set_scissor_rect(x, y, w, h);
            pass.draw(0..3, 0..1);
        }
    }

    /// `owner` gone, or without a profile now: its textures too.
    pub(crate) fn forget(&mut self, owner: crate::SurfaceId) {
        self.ready.remove(&owner);
    }
}

impl Ready {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue, profile: &Arc<Profile>, srgb: bool, format: wgpu::TextureFormat) -> Ready {
        let texture = |label: &str, size: [u32; 3], dimension: wgpu::TextureDimension, texels: &[[f32; 4]]| {
            let size = wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: size[2] };
            let t = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension,
                format: wgpu::TextureFormat::Rgba32Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            queue.write_texture(
                t.as_image_copy(),
                bytemuck::cast_slice(texels),
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(size.width * 16), rows_per_image: Some(size.height) },
                size,
            );
            t.create_view(&Default::default())
        };
        let curves = texture("icc curves", [CURVE as u32, 1, 1], wgpu::TextureDimension::D2, &profile.curves);
        let side = if profile.cube.is_some() { CUBE as u32 } else { 1 };
        let cube = texture("icc cube", [side; 3], wgpu::TextureDimension::D3, profile.cube.as_deref().unwrap_or(&[[0.0; 4]]));
        let step = match format {
            wgpu::TextureFormat::Rgb10a2Unorm => 1.0 / 1023.0,
            _ => 1.0 / 255.0,
        };
        let m = profile.matrix;
        let last = [if srgb { 1.0 } else { 0.0 }, if profile.cube.is_some() { CUBE as f32 } else { 0.0 }, step];
        let rows: [[f32; 4]; 3] = std::array::from_fn(|r| [m[r][0], m[r][1], m[r][2], last[r]]);
        let params = device.create_buffer(&wgpu::BufferDescriptor { label: Some("icc params"), size: 48, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        queue.write_buffer(&params, 0, bytemuck::cast_slice(&rows));
        Ready { profile: profile.clone(), srgb, format, params, curves, cube }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEPS: [f32; 6] = [0.0, 0.1, 0.25, 0.5, 0.8, 1.0];

    fn gamma22(mut p: ColorProfile) -> ColorProfile {
        let curve = || Some(ToneReprCurve::Parametric(vec![2.2]));
        (p.red_trc, p.green_trc, p.blue_trc) = (curve(), curve(), curve());
        p.cicp = None;
        p
    }

    /// A profile's file with one more tag in it.
    fn with_tag(file: &[u8], name: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let count = u32::from_be_bytes(file[128..132].try_into().unwrap()) as usize;
        let table = 132 + count * 12;
        let mut out = file[..128].to_vec();
        out.extend((count as u32 + 1).to_be_bytes());
        for e in file[132..table].chunks_exact(12) {
            out.extend(&e[..4]);
            out.extend((u32::from_be_bytes(e[4..8].try_into().unwrap()) + 12).to_be_bytes());
            out.extend(&e[8..]);
        }
        out.extend(name);
        out.extend((file.len() as u32 + 12).to_be_bytes());
        out.extend((data.len() as u32).to_be_bytes());
        out.extend(&file[table..]);
        out.extend(data);
        let len = out.len() as u32;
        out[..4].copy_from_slice(&len.to_be_bytes());
        out
    }

    fn near(a: [f32; 3], b: [f32; 3], by: f32) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() <= by)
    }

    /// A screen that is what the desktop is drawn for shows it untouched.
    #[test]
    fn the_desktops_own_profile_changes_nothing() {
        let mut own = gamma22(ColorProfile::new_srgb());
        let column = |c: usize| moxcms::Xyzd { x: BT709_D50[0][c], y: BT709_D50[1][c], z: BT709_D50[2][c] };
        (own.red_colorant, own.green_colorant, own.blue_colorant) = (column(0), column(1), column(2));
        let p = Profile::read(&own.encode().unwrap()).unwrap();
        for r in STEPS {
            for g in STEPS {
                for b in STEPS {
                    let got = p.apply([r, g, b], false);
                    // In light: the colorants are rounded to a 65536th.
                    assert!(near(got.map(|v| v.powf(2.2)), [r, g, b].map(|v: f32| v.powf(2.2)), 1e-4), "{:?} became {got:?}", [r, g, b]);
                }
            }
        }
        let p = Profile::read(&ColorProfile::new_srgb().encode().unwrap()).unwrap();
        assert!(near(p.apply([0.5, 0.2, 0.7], true), [0.5, 0.2, 0.7], 0.0015));
    }

    /// sRGB red is a duller red on a wide screen, white stays white, and a
    /// colour only the wide screen has is the one it has.
    #[test]
    fn a_wide_screen_shows_srgb_as_srgb() {
        let p = Profile::read(&gamma22(ColorProfile::new_display_p3()).encode().unwrap()).unwrap();
        let red = p.apply([1.0, 0.0, 0.0], false);
        assert!(near(red, [0.9150, 0.2127, 0.1574], 0.002), "{red:?}");
        assert!(near(p.apply([1.0; 3], false), [1.0; 3], 1e-4));
        // P3's own red, in BT.709: above 1, the others below 0.
        let encode = |v: f32| v.signum() * v.abs().powf(1.0 / 2.2);
        let own = p.apply([encode(1.2249), encode(-0.0421), encode(-0.0196)], false);
        assert!(near(own, [1.0, 0.0, 0.0], 0.03), "{own:?}");
    }

    /// The probe's calibration is applied after the profile.
    #[test]
    fn the_calibration_in_a_profile_is_applied() {
        let mut tag = b"vcgt\0\0\0\0\0\0\0\0\0\x03\0\x02\0\x02".to_vec();
        for (low, high) in [(0.0, 1.0), (0.0, 0.9), (0.1, 0.8)] {
            tag.extend(((low * 65535.0) as u16).to_be_bytes());
            tag.extend(((high * 65535.0) as u16).to_be_bytes());
        }
        let p = Profile::read(&with_tag(&gamma22(ColorProfile::new_srgb()).encode().unwrap(), b"vcgt", &tag)).unwrap();
        assert!(near(p.apply([1.0; 3], false), [1.0, 0.9, 0.8], 0.002));
        assert!(near(p.apply([0.0; 3], false), [0.0, 0.0, 0.1], 0.002));
        assert!(near(p.apply([0.5; 3], false), [0.5, 0.45, 0.45], 0.002));
    }

    /// A P3 panel of gamma 2.2 whose black is `BLACK` of its white, as a
    /// probe's software writes it in tables (Lab, 16 bits).
    const BLACK: f64 = 0.004;
    const GRID: usize = 33;
    fn in_tables() -> Vec<u8> {
        let p3 = ColorProfile::new_display_p3();
        let (r, g, b) = (p3.red_colorant, p3.green_colorant, p3.blue_colorant);
        let to_xyz = [[r.x, g.x, b.x], [r.y, g.y, b.y], [r.z, g.z, b.z]];
        let from_xyz = inverse(to_xyz).unwrap();
        let white: [f64; 3] = to_xyz.map(|r| r.iter().sum());
        let times = |m: [[f64; 3]; 3], v: [f64; 3]| m.map(|r| r[0] * v[0] + r[1] * v[1] + r[2] * v[2]);
        let word = |v: f64| (v.clamp(0.0, 1.0) * 65535.0).round() as u16;
        let at = |i: usize| i as f64 / (GRID - 1) as f64;
        let lab = |v: [f64; 3]| {
            let f: [f64; 3] = std::array::from_fn(|c| {
                let t = v[c] / white[c];
                if t > 216.0 / 24389.0 { t.cbrt() } else { (24389.0 / 27.0 * t + 16.0) / 116.0 }
            });
            [116.0 * f[1] - 16.0, 500.0 * (f[0] - f[1]), 200.0 * (f[1] - f[2])]
        };
        let xyz = |l: [f64; 3]| {
            let y = (l[0] + 16.0) / 116.0;
            let f = [y + l[1] / 500.0, y, y - l[2] / 200.0];
            std::array::from_fn(|c| white[c] * if f[c] > 6.0 / 29.0 { f[c].powi(3) } else { (116.0 * f[c] - 16.0) * 27.0 / 24389.0 })
        };
        let table = |node: &dyn Fn([f64; 3]) -> [u16; 3]| {
            let mut t = b"mft2\0\0\0\0\x03\x03".to_vec();
            t.extend([GRID as u8, 0]);
            for i in 0..9 {
                t.extend((if i % 4 == 0 { 65536i32 } else { 0 }).to_be_bytes());
            }
            t.extend([0, 2, 0, 2]);
            let straight = [0u16, 65535, 0, 65535, 0, 65535];
            let mut words = straight.to_vec();
            for i in 0..GRID * GRID * GRID {
                words.extend(node([at(i / GRID / GRID), at(i / GRID % GRID), at(i % GRID)]));
            }
            words.extend(straight);
            words.iter().for_each(|w| t.extend(w.to_be_bytes()));
            t
        };
        // 16-bit tables write Lab as version 2 did: 100 is 0xff00.
        const FULL: f64 = 65535.0 / 65280.0;
        let seen = table(&|signal| {
            let l = lab(times(to_xyz, signal.map(|s| s.powf(2.2) * (1.0 - BLACK) + BLACK)));
            [word(l[0] / 100.0 / FULL), word((l[1] + 128.0) / 255.0 / FULL), word((l[2] + 128.0) / 255.0 / FULL)]
        });
        let sent = table(&|p| {
            let light = times(from_xyz, xyz([p[0] * 100.0 * FULL, p[1] * 255.0 * FULL - 128.0, p[2] * 255.0 * FULL - 128.0]));
            light.map(|v| word(((v - BLACK) / (1.0 - BLACK)).max(0.0).powf(1.0 / 2.2)))
        });
        let mut file = gamma22(p3).encode().unwrap();
        file[20..24].copy_from_slice(b"Lab ");
        for (name, data) in [(b"A2B0", &seen), (b"A2B1", &seen), (b"B2A0", &sent), (b"B2A1", &sent)] {
            file = with_tag(&file, name, data);
        }
        file
    }

    /// Through its tables, a panel is sent what its curves would send it,
    /// the darks included.
    #[test]
    fn a_profile_in_tables_says_what_one_in_curves_does() {
        let file = in_tables();
        if let Some(to) = std::env::var_os("GENOMA_ICC_OUT") {
            std::fs::write(to, &file).unwrap();
        }
        // The same tables in a profile of either version.
        for version in [2, 4] {
            let mut file = file.clone();
            file[8] = version;
            let (tables, curves) = (Profile::read(&file).unwrap(), Profile::read(&gamma22(ColorProfile::new_display_p3()).encode().unwrap()).unwrap());
            assert!(tables.cube.is_some() && curves.cube.is_none());
            for v in [[1.0; 3], [0.5; 3], [0.2; 3], [0.1; 3], [0.05; 3], [0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.2, 0.4, 0.8], [0.9, 0.7, 0.6]] {
                let (a, b) = (tables.apply(v, false), curves.apply(v, false));
                println!("{v:?}: tables {a:.4?}, curves {b:.4?}");
                assert!(near(a, b, 0.025), "{v:?}: tables {a:?}, curves {b:?}");
            }
        }
    }

    /// `GENOMA_ICC`'s colours, for checking against another engine: a line
    /// a colour, what is drawn and what is sent.
    #[test]
    #[ignore = "a tool: GENOMA_ICC=<profile>"]
    fn say_what_a_profile_sends() {
        let p = Profile::read(&std::fs::read(std::env::var_os("GENOMA_ICC").expect("GENOMA_ICC")).unwrap()).unwrap();
        println!("= {p:?}");
        for i in 0..216 {
            let v = [i % 6, i / 6 % 6, i / 36].map(|c| (c * 51) as f32 / 255.0);
            let o = p.apply(v, false);
            println!("= {} {} {} {} {} {}", v[0], v[1], v[2], o[0], o[1], o[2]);
        }
    }

    /// Greys through a cube stay on its diagonal, its corners are its own.
    #[test]
    fn a_cube_keeps_its_nodes_and_its_greys() {
        let axis = |i: usize| i as f32 / (CUBE - 1) as f32;
        let cube: Vec<[f32; 4]> = (0..CUBE * CUBE * CUBE).map(|i| [axis(i % CUBE), axis(i / CUBE % CUBE), axis(i / CUBE / CUBE), 1.0]).collect();
        for v in [[0.0; 3], [1.0; 3], [0.333; 3], [0.9, 0.1, 0.4], [0.1, 0.7, 0.3], [0.2, 0.3, 0.9], [1.0, 0.0, 0.5]] {
            assert!(near(in_cube(&cube, v), v, 1e-5), "{v:?}");
        }
    }

    /// What is no monitor's profile is said so, and a broken one is refused
    /// wherever it breaks.
    #[test]
    fn what_is_no_monitors_profile_is_refused() {
        assert_eq!(Profile::read(b"hello").unwrap_err(), "not an ICC profile");
        let file = ColorProfile::new_display_p3().encode().unwrap();
        let mut printer = file.clone();
        printer[12..16].copy_from_slice(b"prtr");
        assert_eq!(Profile::read(&printer).unwrap_err(), "not a monitor's profile");
        for cut in (0..file.len()).step_by(7) {
            let _ = Profile::read(&file[..cut]);
        }
        for at in 0..file.len() {
            let mut broken = file.clone();
            broken[at] ^= 0xff;
            let _ = Profile::read(&broken);
        }
    }
}
