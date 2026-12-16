//! What of a surface's frosted glass a frame makes again.
//!
//! A glass shows the layers under it, blurred. Where those changed, the
//! blur changes as far as it reaches, and to blur there what lies as far
//! again has to be under it, without the glass: that much of the surface is
//! drawn again, not the glass's whole area. Everything else keeps the frost
//! made before.

use crate::{Damage, DrawList, Rect, Rects, blur};
use std::collections::HashMap;

/// x0, y0, x1, y1.
pub(crate) type Area = [u32; 4];

/// A glass of a frame.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Frost {
    /// Its image's key.
    pub key: u64,
    /// The area its image's uv are parts of, physical pixels.
    pub bounds: [f32; 4],
    /// How many times it is halved, and its blur after that.
    pub level: usize,
    pub sigma: f32,
    /// Which of its level's sheets holds it: two that overlap are never on
    /// the same one, so each keeps its own.
    pub slot: usize,
    /// What of it this frame makes, texels of its sheet; none keeps it all.
    pub make: Vec<Area>,
}

impl Frost {
    /// What of the surface making `make` reads, physical pixels.
    pub fn reads(&self, size: [u32; 2]) -> Option<[f32; 4]> {
        let all = self.make.iter().copied().reduce(around)?;
        let r = read_for(all, self.level, self.sigma, size);
        Some([r[0] as f32, r[1] as f32, r[2] as f32, r[3] as f32])
    }
}

/// A frost a sheet holds, from frames before.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Held {
    shows: Area,
    level: usize,
    sigma: f32,
    slot: usize,
}

/// More pieces of one glass than this are made as one.
const PIECES: usize = 3;

fn around(a: Area, b: Area) -> Area {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

fn shared(a: Area, b: Area) -> Option<Area> {
    let r = [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])];
    (r[0] < r[2] && r[1] < r[3]).then_some(r)
}

fn grown(a: Area, by: u32) -> Area {
    [a[0].saturating_sub(by), a[1].saturating_sub(by), a[2] + by, a[3] + by]
}

/// Texels of a sheet `level` times halved, as pixels of the surface.
fn pixels(a: Area, level: usize, size: [u32; 2]) -> Area {
    [a[0] << level, a[1] << level, (a[2] << level).min(size[0]), (a[3] << level).min(size[1])]
}

/// The pixels of the surface that blurring `texels` reads.
fn read_for(texels: Area, level: usize, sigma: f32, size: [u32; 2]) -> Area {
    pixels(grown(texels, blur::reach(sigma)), level, size)
}

fn corners(r: [u32; 4]) -> Area {
    [r[0], r[1], r[0] + r[2], r[1] + r[3]]
}

fn sides(a: Area) -> [u32; 4] {
    [a[0], a[1], a[2].saturating_sub(a[0]), a[3].saturating_sub(a[1])]
}

/// A glass as the list has it.
struct Glass {
    image: usize,
    frost: Frost,
    /// The texels of its sheet its image is drawn from.
    shows: Area,
    /// Where its image leaves paint, when that is not where its frost lies
    /// (a window on its way, tilted or grown): a change anywhere under it
    /// is then all of it.
    elsewhere: Option<Area>,
    /// Nothing of it is on a sheet.
    new: bool,
}

/// The glasses of `list` in the order they are drawn, each with the texels
/// it is drawn from; those wholly outside the surface left out.
fn glasses(list: &DrawList, size: [u32; 2]) -> Vec<Glass> {
    let mut out: Vec<Glass> = Vec::new();
    for g in list.groups.iter().filter(|g| g.live) {
        if out.iter().any(|o| o.frost.key == g.key) {
            continue;
        }
        let Some(image) = list.images.iter().position(|i| i.key == g.key) else { continue };
        let img = &list.images[image];
        let (level, sigma) = blur::levels(g.sigma);
        let b = g.bounds;
        let part = |u: f32, lo: f32, hi: f32| lo + u * (hi - lo);
        let (x, y) = ([part(img.uv[0], b[0], b[2]), part(img.uv[2], b[0], b[2])], [part(img.uv[1], b[1], b[3]), part(img.uv[3], b[1], b[3])]);
        // Read between two texels: the one before and the one after too.
        let texel = (1u32 << level) as f32;
        let side = |v: [f32; 2], most: u32| {
            let (lo, hi) = (v[0].min(v[1]), v[0].max(v[1]));
            let most = most.div_ceil(1 << level);
            let first = (lo / texel - 0.5).floor().max(0.0) as u32;
            let last = ((hi / texel - 0.5).floor() + 2.0).max(0.0) as u32;
            (first.min(most), last.min(most))
        };
        let ((x0, x1), (y0, y1)) = (side(x, size[0]), side(y, size[1]));
        if x0 >= x1 || y0 >= y1 {
            continue;
        }
        let near = |a: f32, b: f32| (a - b).abs() < 0.51;
        let in_place = img.transform == Rect::IDENTITY && near(img.origin[0], x[0]) && near(img.origin[1], y[0]) && near(img.origin[0] + img.size[0], x[1]) && near(img.origin[1] + img.size[1], y[1]);
        let elsewhere = (!in_place).then(|| {
            let p = list.lands(2, image);
            let on = |v: f32, most: u32| v.clamp(0.0, most as f32);
            [on(p[0], size[0]).floor() as u32, on(p[1], size[1]).floor() as u32, on(p[2], size[0]).ceil() as u32, on(p[3], size[1]).ceil() as u32]
        });
        let frost = Frost { key: g.key, bounds: b, level, sigma, slot: 0, make: Vec::new() };
        out.push(Glass { image, frost, shows: [x0, y0, x1, y1], elsewhere, new: true });
    }
    out.sort_by_key(|g| g.image);
    out
}

/// Each glass given its sheet: the one it had if it is as it was, else the
/// first on which it overlaps none.
fn seat(held: &mut HashMap<u64, Held>, glasses: &mut [Glass]) {
    for g in glasses.iter_mut() {
        if let Some(h) = held.get(&g.frost.key)
            && h.shows == g.shows
            && h.level == g.frost.level
            && h.sigma == g.frost.sigma
        {
            g.frost.slot = h.slot;
            g.new = false;
        }
    }
    let mut taken: Vec<(usize, usize, Area)> = glasses.iter().filter(|g| !g.new).map(|g| (g.frost.level, g.frost.slot, g.shows)).collect();
    for g in glasses.iter_mut().filter(|g| g.new) {
        let level = g.frost.level;
        g.frost.slot = (0..).find(|s| !taken.iter().any(|(l, t, a)| *l == level && t == s && shared(*a, g.shows).is_some())).expect("one is free");
        taken.push((level, g.frost.slot, g.shows));
    }
    held.clear();
    held.extend(glasses.iter().map(|g| (g.frost.key, Held { shows: g.shows, level: g.frost.level, sigma: g.frost.sigma, slot: g.frost.slot })));
}

/// What a frame of `list` draws again and what of its glass it makes, given
/// what changed since the one before and, for each change, its layer: only
/// what lies under a glass is seen through it, and a window's content does
/// not blur again the glass it stands on. `held` says what the sheets hold,
/// and after it what they will once this frame is drawn.
pub(crate) fn plan(held: &mut HashMap<u64, Held>, list: &DrawList, damage: Damage, at: &[(usize, [u32; 4])], size: [u32; 2]) -> (Damage, Vec<Frost>) {
    // Nothing drawn, nothing made: what is held stays so.
    if damage == Damage::None {
        return (damage, Vec::new());
    }
    let mut glasses = glasses(list, size);
    seat(held, &mut glasses);
    let Damage::Within(changed) = damage else {
        let all = |g: Glass| Frost { make: vec![g.shows], ..g.frost };
        return (damage, glasses.into_iter().map(all).collect());
    };
    // From the lowest up: what one glass shows anew is a change under those
    // over it.
    let mut again = changed;
    let layers: Vec<usize> = list.layers().map(|(_, to)| to.images).collect();
    let mut at = at.to_vec();
    for g in &mut glasses {
        let layer = layers.partition_point(|to| *to <= g.image);
        let under = Rects::of(at.iter().filter(|(l, _)| *l < layer).map(|(_, r)| *r));
        let f = &mut g.frost;
        let reach = blur::reach(f.sigma);
        if g.new {
            f.make = vec![g.shows];
        } else {
            let anew = |r: &[u32; 4]| {
                let [x0, y0, x1, y1] = corners(*r);
                let texels = [x0 >> f.level, y0 >> f.level, x1.div_ceil(1 << f.level), y1.div_ceil(1 << f.level)];
                shared(grown(texels, reach), g.shows)
            };
            f.make = under.iter().flat_map(|u| u.as_slice()).filter_map(anew).collect();
            if f.make.len() > PIECES || (g.elsewhere.is_some() && !f.make.is_empty()) {
                f.make = match g.elsewhere {
                    Some(_) => vec![g.shows],
                    None => f.make.iter().copied().reduce(around).into_iter().collect(),
                };
            }
        }
        for m in &f.make {
            again.add(sides(read_for(*m, f.level, f.sigma, size)));
            // Drawn between two texels: one further than those made.
            if g.elsewhere.is_none()
                && let Some(seen) = shared(grown(*m, 1), g.shows)
            {
                at.push((layer, sides(pixels(seen, f.level, size))));
            }
        }
        if let Some(place) = g.elsewhere.filter(|_| !f.make.is_empty()) {
            let shown = sides(place);
            at.push((layer, shown));
            again.add(shown);
        }
    }
    (Damage::Within(again), glasses.into_iter().map(|g| g.frost).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: [u32; 2] = [1920, 1080];

    fn glass(l: &mut DrawList, key: u64, [x0, y0, x1, y1]: [f32; 4], sigma: f32) {
        l.groups.push(crate::Group { key, list: DrawList::default(), bounds: [x0, y0, x1, y1], sigma, passes: Vec::new(), live: true });
        l.split();
        l.push_image(crate::Image {
            key,
            pixels: Default::default(),
            width: 2,
            height: 2,
            origin: [x0, y0],
            size: [x1 - x0, y1 - y0],
            uv: [0.0, 0.0, 1.0, 1.0],
            radius: 0.0,
            alpha: 1.0,
            clip: Rect::NO_CLIP,
            fade: [0.0; 4],
            transform: Rect::IDENTITY,
            filter: crate::Image::NO_FILTER,
            mask: None,
            blend: 0,
        });
    }

    fn within(r: [u32; 4]) -> Damage {
        Damage::Within(Rects::one(r))
    }

    /// A wallpaper under every glass, where what changes is.
    fn wallpaper() -> DrawList {
        let mut l = DrawList::default();
        glass(&mut l, 0, [0.0, 0.0, 1920.0, 1080.0], 18.0);
        l.groups.clear();
        l
    }

    fn under(held: &mut HashMap<u64, Held>, list: &DrawList, damage: Damage, size: [u32; 2]) -> (Damage, Vec<Frost>) {
        let at: Vec<_> = match &damage {
            Damage::Within(r) => r.as_slice().iter().map(|r| (0, *r)).collect(),
            _ => Vec::new(),
        };
        plan(held, list, damage, &at, size)
    }

    /// What changes over a glass, or beside it in its own layer, is drawn
    /// again and blurs nothing again.
    #[test]
    fn a_change_over_a_glass_leaves_its_frost_alone() {
        let mut l = wallpaper();
        glass(&mut l, 1, [100.0, 100.0, 1700.0, 1000.0], 18.0);
        glass(&mut l, 2, [600.0, 400.0, 900.0, 700.0], 18.0);
        let mut held = HashMap::new();
        under(&mut held, &l, Damage::Whole, SIZE);
        for (layer, made) in [(0, [1, 1]), (1, [0, 1]), (2, [0, 0])] {
            let (d, f) = plan(&mut held, &l, within([700, 500, 20, 20]), &[(layer, [700, 500, 20, 20])], SIZE);
            assert_eq!([f[0].make.len(), f[1].make.len()], made, "changed in layer {layer}");
            assert_eq!(d == within([700, 500, 20, 20]), made == [0, 0], "changed in layer {layer}: {d:?}");
        }
    }

    /// A small change under a large glass is a small part drawn again, with
    /// room around it for the blur to read; one far from any makes none.
    #[test]
    fn a_change_under_a_glass_is_not_all_of_it() {
        let mut l = wallpaper();
        glass(&mut l, 1, [100.0, 100.0, 1700.0, 1000.0], 18.0);
        let mut held = HashMap::new();
        let (_, all) = under(&mut held, &l, Damage::Whole, SIZE);
        assert_eq!(all[0].make.len(), 1);
        let (d, f) = under(&mut held, &l, within([800, 500, 20, 20]), SIZE);
        let Damage::Within(r) = d else { panic!("still a part") };
        assert!(r.area() < 400 * 400, "{r:?}");
        assert!(r.covers([700, 400, 220, 220]), "{r:?}");
        let reads = f[0].reads(SIZE).expect("made");
        assert!(r.covers([reads[0] as u32, reads[1] as u32, (reads[2] - reads[0]) as u32, (reads[3] - reads[1]) as u32]), "read only where drawn again");
        let (d, f) = under(&mut held, &l, within([1900, 10, 5, 5]), SIZE);
        assert_eq!((d, f[0].make.len()), (within([1900, 10, 5, 5]), 0));
    }

    /// Two glasses one over the other keep a sheet each, and the same ones
    /// while they stay; a glass that moved is made whole.
    #[test]
    fn glasses_that_overlap_are_on_sheets_of_their_own() {
        let list = |x: f32| {
            let mut l = wallpaper();
            glass(&mut l, 1, [100.0, 100.0, 700.0, 700.0], 18.0);
            glass(&mut l, 2, [x, 400.0, x + 300.0, 900.0], 18.0);
            l
        };
        let mut held = HashMap::new();
        let (_, f) = under(&mut held, &list(600.0), Damage::Whole, SIZE);
        assert_ne!(f[0].slot, f[1].slot);
        let (_, g) = under(&mut held, &list(600.0), within([1800, 10, 4, 4]), SIZE);
        assert_eq!((g[0].slot, g[1].slot), (f[0].slot, f[1].slot));
        assert!(g.iter().all(|f| f.make.is_empty()));
        let (_, g) = under(&mut held, &list(1000.0), within([600, 400, 700, 500]), SIZE);
        assert_eq!((g[0].slot, g[1].slot), (0, 0), "apart, they share one");
        assert_eq!(g[1].make, vec![held[&2].shows]);
    }

    /// Past the surface's edge nothing is drawn again: a scissor past the
    /// target is a wgpu error, and the render thread's end.
    #[test]
    fn a_glass_past_the_edge_grows_the_damage_to_the_edge() {
        let mut l = wallpaper();
        glass(&mut l, 1, [-30.0, -30.0, 957.0, 1122.0], 18.0);
        glass(&mut l, 2, [-500.0, 0.0, -100.0, 100.0], 18.0);
        let mut held = HashMap::new();
        let (d, f) = under(&mut held, &l, within([0, 1070, 10, 10]), SIZE);
        let Damage::Within(r) = d else { panic!("still a part") };
        let [x, y, w, h] = r.bounds();
        assert!(x + w <= SIZE[0] && y + h <= SIZE[1], "{:?}", r.bounds());
        assert_eq!(f.len(), 1, "the one wholly outside is none");
    }

    /// Glass shown where its frost does not lie (a window tilted on its
    /// way) is drawn again wherever it shows.
    #[test]
    fn a_glass_shown_elsewhere_is_drawn_again_there() {
        let mut l = wallpaper();
        glass(&mut l, 1, [100.0, 100.0, 300.0, 300.0], 18.0);
        l.images[1].origin = [1200.0, 600.0];
        l.paint[2][1] = [1200.0, 600.0, 1400.0, 800.0];
        let mut held = HashMap::new();
        under(&mut held, &l, Damage::Whole, SIZE);
        let (d, f) = under(&mut held, &l, within([150, 150, 4, 4]), SIZE);
        let Damage::Within(r) = d else { panic!("still a part") };
        assert!(r.covers([1200, 600, 200, 200]), "{r:?}");
        assert_eq!(f[0].make, vec![held[&1].shows]);
    }
}
