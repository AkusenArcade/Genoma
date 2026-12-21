//! The colours of a picture: what `g.palette` gives. The picture is read
//! small (its long side `size` pixels), each pixel taken into Oklab, where
//! a distance is a difference the eye sees, and the pixels gathered into
//! `colours` groups by k-means (seeded by k-means++, from a fixed seed, so
//! the same picture gives the same colours). Run once per picture, off the
//! frame: a wallpaper's colours, to cycle them or to theme with them.

/// One colour of a picture: its Oklab lightness and axes, the share of
/// the picture's pixels nearest to it, and as sRGB.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Colour {
    pub l: f32,
    pub a: f32,
    pub b: f32,
    pub share: f32,
    pub rgb: [u8; 3],
}

/// What a picture's colours come to: its own size in pixels, and its
/// colours, the most used first.
#[derive(Debug, Clone, PartialEq)]
pub struct Palette {
    pub width: u32,
    pub height: u32,
    pub colours: Vec<Colour>,
}

/// How a picture is read.
#[derive(Debug, Clone, Copy)]
pub struct Ask {
    /// The long side it is read at, pixels: smaller is coarser and faster.
    pub size: u32,
    /// How many colours, at most (fewer when the picture has fewer).
    pub colours: usize,
}

impl Default for Ask {
    fn default() -> Self {
        Ask { size: 256, colours: 16 }
    }
}

/// A picture's colours, or `None` for one that cannot be read.
pub fn palette(source: &str, ask: Ask) -> Option<Palette> {
    let image = crate::images::picture(source)?;
    let (width, height) = (image.width(), image.height());
    if width == 0 || height == 0 {
        return None;
    }
    let small = image.thumbnail(ask.size.max(8), ask.size.max(8)).to_rgb32f();
    let lab: Vec<[f32; 3]> = small.pixels().map(|p| to_oklab([p[0], p[1], p[2]])).collect();
    Some(Palette { width, height, colours: colours_of(&lab, ask.colours) })
}

fn linear(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn encoded(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

/// sRGB (0 to 1, as stored) into Oklab.
pub fn to_oklab([r, g, b]: [f32; 3]) -> [f32; 3] {
    let (r, g, b) = (linear(r), linear(g), linear(b));
    let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

/// Oklab into sRGB (0 to 1, as stored), clamped to what sRGB holds.
pub fn from_oklab([l, a, b]: [f32; 3]) -> [f32; 3] {
    let l_ = (l + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
    let m_ = (l - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
    let s_ = (l - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
    [
        encoded(4.076_741_7 * l_ - 3.307_711_6 * m_ + 0.230_969_94 * s_),
        encoded(-1.268_438 * l_ + 2.609_757_4 * m_ - 0.341_319_38 * s_),
        encoded(-0.004_196_086_3 * l_ - 0.703_418_6 * m_ + 1.707_614_7 * s_),
    ]
}

fn distance(p: &[f32; 3], q: &[f32; 3]) -> f32 {
    let (d0, d1, d2) = (p[0] - q[0], p[1] - q[1], p[2] - q[2]);
    d0 * d0 + d1 * d1 + d2 * d2
}

/// A small generator of its own: the same picture, the same colours.
struct Seed(u64);

impl Seed {
    fn next(&mut self) -> f32 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 40) as f32 / (1u64 << 24) as f32
    }
}

fn nearest(p: &[f32; 3], centres: &[[f32; 3]]) -> usize {
    let mut best = (0, f32::MAX);
    for (i, c) in centres.iter().enumerate() {
        let d = distance(p, c);
        if d < best.1 {
            best = (i, d);
        }
    }
    best.0
}

/// `k` colours of the pixels `lab`, the most used first.
pub fn colours_of(lab: &[[f32; 3]], k: usize) -> Vec<Colour> {
    let k = k.clamp(1, 256).min(lab.len());
    if k == 0 {
        return Vec::new();
    }
    // k-means++: each next centre drawn with a chance as its distance
    // squared from the nearest one already chosen.
    let mut seed = Seed(0x9e37_79b9_7f4a_7c15);
    let mut centres = vec![lab[lab.len() / 2]];
    let mut far: Vec<f32> = lab.iter().map(|p| distance(p, &centres[0])).collect();
    while centres.len() < k {
        let total: f32 = far.iter().sum();
        if total <= 0.0 {
            break;
        }
        let mut pick = seed.next() * total;
        let mut chosen = lab.len() - 1;
        for (i, d) in far.iter().enumerate() {
            pick -= d;
            if pick <= 0.0 {
                chosen = i;
                break;
            }
        }
        let c = lab[chosen];
        centres.push(c);
        for (d, p) in far.iter_mut().zip(lab) {
            *d = d.min(distance(p, &c));
        }
    }
    let mut owner = vec![0usize; lab.len()];
    for _ in 0..16 {
        let mut sums = vec![[0f64; 4]; centres.len()];
        let mut moved = false;
        for (i, p) in lab.iter().enumerate() {
            let n = nearest(p, &centres);
            moved |= owner[i] != n;
            owner[i] = n;
            let s = &mut sums[n];
            s[0] += p[0] as f64;
            s[1] += p[1] as f64;
            s[2] += p[2] as f64;
            s[3] += 1.0;
        }
        for (c, s) in centres.iter_mut().zip(&sums) {
            if s[3] > 0.0 {
                *c = [(s[0] / s[3]) as f32, (s[1] / s[3]) as f32, (s[2] / s[3]) as f32];
            }
        }
        if !moved {
            break;
        }
    }
    let mut count = vec![0usize; centres.len()];
    for p in lab {
        count[nearest(p, &centres)] += 1;
    }
    let mut out: Vec<Colour> = centres
        .iter()
        .zip(&count)
        .filter(|(_, n)| **n > 0)
        .map(|(c, n)| {
            let rgb = from_oklab(*c);
            Colour {
                l: c[0],
                a: c[1],
                b: c[2],
                share: *n as f32 / lab.len() as f32,
                rgb: rgb.map(|v| (v * 255.0).round() as u8),
            }
        })
        .collect();
    out.sort_by(|x, y| y.share.total_cmp(&x.share));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oklab_goes_there_and_back() {
        for rgb in [[1.0, 0.0, 0.0], [0.2, 0.6, 0.9], [0.5, 0.5, 0.5], [1.0, 1.0, 1.0]] {
            let back = from_oklab(to_oklab(rgb));
            for (x, y) in rgb.iter().zip(back) {
                assert!((x - y).abs() < 1e-3, "{rgb:?} came back as {back:?}");
            }
        }
        // White is lightness 1, without hue.
        let w = to_oklab([1.0, 1.0, 1.0]);
        assert!((w[0] - 1.0).abs() < 1e-3 && w[1].abs() < 1e-3 && w[2].abs() < 1e-3);
    }

    #[test]
    fn two_colours_are_found_with_their_shares() {
        let red = to_oklab([1.0, 0.0, 0.0]);
        let blue = to_oklab([0.0, 0.0, 1.0]);
        let mut lab = vec![red; 300];
        lab.extend(vec![blue; 100]);
        let colours = colours_of(&lab, 4);
        assert_eq!(colours.len(), 2, "{colours:?}");
        assert_eq!(colours[0].rgb, [255, 0, 0]);
        assert!((colours[0].share - 0.75).abs() < 1e-6);
        assert_eq!(colours[1].rgb, [0, 0, 255]);
    }

    #[test]
    fn the_same_pixels_give_the_same_colours() {
        let lab: Vec<[f32; 3]> = (0..2000).map(|i| to_oklab([(i % 37) as f32 / 36.0, (i % 11) as f32 / 10.0, (i % 5) as f32 / 4.0])).collect();
        assert_eq!(colours_of(&lab, 12), colours_of(&lab, 12));
    }
}
