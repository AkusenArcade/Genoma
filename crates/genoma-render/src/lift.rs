//! A picture taken out of a list to be shown by the compositor itself (a
//! video in a subsurface over the surface): only one that would look the
//! same there.

use crate::{DrawList, Image, Rect, bounds};

fn meet(a: &[f32; 4], b: &[f32; 4]) -> bool {
    a[0].max(b[0]) < a[2].min(b[2]) && a[1].max(b[1]) < a[3].min(b[3])
}

impl DrawList {
    /// Takes out the first image drawn plainly (opaque, square, upright,
    /// its colours its own, nothing fading it) with nothing drawn over it
    /// that `is`, asked of it cut to its clip, says yes to. `None`, and
    /// the list as it was, when there is none.
    pub fn lift(&mut self, is: impl Fn(&Image) -> bool) -> Option<Image> {
        if self.turn != 0 || self.part.is_some() || self.recolour.is_some() {
            return None;
        }
        let (i, image) = (0..self.images.len()).find_map(|i| Some((i, self.liftable(i).filter(&is)?)))?;
        for b in &mut self.breaks {
            if b.images > i {
                b.images -= 1;
            }
        }
        self.paint[2].remove(i);
        self.images.remove(i);
        Some(image)
    }

    /// Image `i` cut to its clip, if it can be lifted.
    fn liftable(&self, i: usize) -> Option<Image> {
        let image = &self.images[i];
        let plain = image.blend == Image::OPAQUE
            && image.mask.is_none()
            && image.alpha == 1.0
            && image.radius == 0.0
            && image.filter == Image::NO_FILTER
            && image.transform == Rect::IDENTITY;
        if !plain {
            return None;
        }
        let area = bounds(image.origin, image.size, image.clip, false);
        let fades = image.fade.iter().any(|f| *f != 0.0);
        if fades || !area.iter().all(|v| v.is_finite()) || area[0] >= area[2] || area[1] >= area[3] {
            return None;
        }
        // Frosted glass reads the surface around it, where the picture
        // would be missing.
        if self.groups.iter().any(|g| {
            let r = g.sigma * 3.0;
            g.live && meet(&[g.bounds[0] - r, g.bounds[1] - r, g.bounds[2] + r, g.bounds[3] + r], &area)
        }) {
            return None;
        }
        // What is drawn after it: the rest of its layer from its own place
        // on, and every later layer.
        let end = self.layers().map(|(_, end)| end).find(|end| i < end.images)?;
        let from = [end.rects, end.paths, i + 1, 0, 0, 0];
        let start = self.layers().map(|(start, _)| start).filter(|s| s.images <= i).last().unwrap_or_default();
        let from = [from[0], from[1], from[2], start.shaders, start.emitters, start.texts];
        let covered = (0..6).any(|k| self.paint[k].get(from[k]..).unwrap_or_default().iter().any(|b| meet(b, &area)));
        if covered {
            return None;
        }
        // Its clip taken off it, the picture's part with it.
        let mut cut = image.clone();
        let (origin, size, uv) = (image.origin, image.size, image.uv);
        for a in 0..2 {
            let at = |v: f32| uv[a] + (v - origin[a]) / size[a] * (uv[a + 2] - uv[a]);
            (cut.uv[a], cut.uv[a + 2]) = (at(area[a]), at(area[a + 2]));
            (cut.origin[a], cut.size[a]) = (area[a], area[a + 2] - area[a]);
        }
        Some(cut)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn picture(key: u64, origin: [f32; 2], size: [f32; 2]) -> Image {
        Image {
            key,
            pixels: Arc::default(),
            width: size[0] as u32,
            height: size[1] as u32,
            origin,
            size,
            uv: [0.0, 0.0, 1.0, 1.0],
            radius: 0.0,
            alpha: 1.0,
            clip: [0.0, 0.0, 1000.0, 1000.0],
            fade: [0.0; 4],
            transform: Rect::IDENTITY,
            filter: Image::NO_FILTER,
            mask: None,
            blend: Image::OPAQUE,
        }
    }
    fn is(key: u64) -> impl Fn(&Image) -> bool {
        move |i| i.key == key
    }

    #[test]
    fn a_plain_picture_with_nothing_over_it_is_lifted() {
        let mut list = DrawList::default();
        list.push_image(picture(1, [0.0, 0.0], [50.0, 50.0]));
        list.push_image(picture(2, [100.0, 100.0], [200.0, 100.0]));
        list.push_image(picture(3, [400.0, 0.0], [50.0, 50.0]));
        assert_eq!(list.lift(is(2)).map(|i| i.key), Some(2));
        assert_eq!(list.images.iter().map(|i| i.key).collect::<Vec<_>>(), [1, 3]);
        assert_eq!(list.paint[2].len(), 2);
        assert!(list.lift(is(2)).is_none());
    }

    #[test]
    fn one_with_something_over_it_stays() {
        let mut list = DrawList::default();
        list.push_image(picture(1, [0.0, 0.0], [200.0, 200.0]));
        list.push_image(picture(2, [150.0, 150.0], [200.0, 200.0]));
        assert!(list.lift(is(1)).is_none(), "the second lies on its corner");
        assert!(list.lift(is(2)).is_some(), "nothing lies on the second");
        assert!(list.lift(is(1)).is_some(), "and nothing now on the first");
    }

    #[test]
    fn what_changes_a_picture_keeps_it() {
        let changes: [fn(&mut Image); 6] =
            [|i| i.alpha = 0.5, |i| i.radius = 8.0, |i| i.blend = 0, |i| i.filter[0] = 0.0, |i| i.transform[0][0] = 2.0, |i| i.clip = [0.0; 4]];
        for change in changes {
            let mut list = DrawList::default();
            let mut p = picture(1, [0.0, 0.0], [200.0, 200.0]);
            change(&mut p);
            list.push_image(p);
            assert!(list.lift(is(1)).is_none());
            assert_eq!(list.images.len(), 1);
        }
    }

    #[test]
    fn a_clip_cuts_the_picture_with_it() {
        let mut list = DrawList::default();
        let mut p = picture(1, [0.0, 100.0], [400.0, 200.0]);
        p.clip = [100.0, 0.0, 1000.0, 200.0];
        list.push_image(p);
        let p = list.lift(is(1)).unwrap();
        assert_eq!((p.origin, p.size, p.uv), ([100.0, 100.0], [300.0, 100.0], [0.25, 0.0, 1.0, 0.5]));
    }

    #[test]
    fn the_layers_after_it_count_one_less() {
        let mut list = DrawList::default();
        list.push_image(picture(1, [0.0, 0.0], [100.0, 100.0]));
        list.split();
        list.push_image(picture(2, [500.0, 0.0], [100.0, 100.0]));
        list.split();
        list.push_image(picture(3, [500.0, 500.0], [100.0, 100.0]));
        assert!(list.lift(is(2)).is_some());
        assert_eq!(list.layers().map(|(a, b)| b.images - a.images).collect::<Vec<_>>(), [1, 0, 1]);
    }
}
