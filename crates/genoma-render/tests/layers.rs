//! Each layer drawn where the list puts it, whatever is missing from it.
//! Needs a Vulkan device; without one there is nothing to check.

use std::sync::{Arc, Mutex};

use genoma_render::{DrawList, Image, Rect, Renderer};

fn renderer() -> Option<Renderer> {
    let fonts = Arc::new(Mutex::new(glyphon::cosmic_text::FontSystem::new_with_locale_and_db("en".into(), Default::default())));
    match Renderer::spawn(None, fonts) {
        Ok(r) => Some(r),
        Err(e) => {
            eprintln!("no Vulkan device, skipped: {e}");
            None
        }
    }
}

/// A 2 × 2 picture of one colour over the whole 8 × 8 frame; `pixels`
/// empty, one named by its key alone.
fn picture(key: u64, pixels: Vec<u8>) -> Image {
    Image {
        key,
        pixels: Arc::new(pixels),
        width: 2,
        height: 2,
        origin: [0.0, 0.0],
        size: [8.0, 8.0],
        uv: [0.0, 0.0, 1.0, 1.0],
        radius: 0.0,
        alpha: 1.0,
        clip: Rect::NO_CLIP,
        fade: [0.0; 4],
        transform: Rect::IDENTITY,
        filter: Image::NO_FILTER,
        mask: None,
        blend: 0,
    }
}

/// A picture the renderer does not hold (a frosted glass read out of its
/// surface, as a lens reads what is under it) is not drawn, and those after
/// it stay in their layers: a window over its own ground, here white over
/// black, was drawn under it (Akusen, 2026-12-16: the scratchpad's lens lost
/// its transparency over a window at full opacity).
#[test]
fn a_picture_not_held_moves_no_other_to_another_layer() {
    let Some(r) = renderer() else { return };
    for missing in [false, true] {
        let mut list = DrawList::default();
        if missing {
            list.push_image(picture(0x6e07_4e1d, Vec::new()));
            list.split();
        }
        let base = Rect { clip: Rect::NO_CLIP, transform: Rect::IDENTITY, arc: Rect::WHOLE, level: 1.0, ..bytemuck::Zeroable::zeroed() };
        list.push_rect(Rect { origin: [0.0, 0.0], size: [8.0, 8.0], fill: [0.0, 0.0, 0.0, 1.0], ..base });
        list.split();
        list.push_image(picture(0x3717e, [255; 16].to_vec()));
        let p = r.snapshot(8, 8, list).expect("drawn");
        let at = (4 * 8 + 4) * 4;
        assert_eq!(p[at..at + 4], [255; 4], "a picture missing before it: {missing}");
    }
}

/// A picture over the whole of a rounded shape, cut by its own corners
/// (`DrawList::round_off`), is the one shown through the shape as a mask:
/// larger than the shape too, and see-through.
#[test]
fn a_picture_rounded_itself_is_the_one_seen_through_the_shape() {
    let Some(r) = renderer() else { return };
    // Many colours, so a picture a pixel off is seen.
    let (w, h) = (48u32, 40u32);
    let pixels: Vec<u8> = (0..w * h).flat_map(|i| [(i % w * 5) as u8, (i / w * 6) as u8, (i * 7 % 251) as u8, 255]).collect();
    let corners = [8.0, 6.0, 48.0, 38.0];
    for (n, (origin, alpha, blend)) in [([8.0, 6.0], 1.0, Image::OPAQUE), ([4.0, 2.0], 1.0, 0), ([4.0, 2.0], 0.6, 0)].into_iter().enumerate() {
        // A group is kept by its key: one each.
        let (content, cut) = (1 << 63 | (2 * n as u64 + 5), 1 << 63 | (2 * n as u64 + 6));
        // The first as large as the shape, the others past it on every side.
        let size = if origin == [8.0, 6.0] { [40.0, 32.0] } else { [48.0, 40.0] };
        let image = Image { width: w, height: h, origin, size, uv: [0.0, 0.0, size[0] / w as f32, size[1] / h as f32], alpha, blend, clip: corners, ..picture(0x0c0, pixels.clone()) };
        let base = Rect { clip: Rect::NO_CLIP, transform: Rect::IDENTITY, arc: Rect::WHOLE, level: 1.0, ..bytemuck::Zeroable::zeroed() };
        let mut own = DrawList::default();
        assert!(!{
            let mut two = DrawList::default();
            two.push_image(image.clone());
            two.push_image(image.clone());
            two.round_off(Default::default(), corners, 9.0)
        }, "two at a corner are not one picture");
        own.push_image(image.clone());
        assert!(own.round_off(Default::default(), corners, 9.0));
        assert_eq!(own.images[0].radius, 9.0);
        let itself = r.snapshot(56, 44, own).expect("drawn").to_vec();
        let mut through = DrawList::default();
        let (mut inside, mut shape) = (DrawList::default(), DrawList::default());
        inside.push_image(image);
        shape.push_rect(Rect { origin: [8.0, 6.0], size: [40.0, 32.0], radius: 9.0, fill: [1.0; 4], ..base });
        let bounds = [8.0, 6.0, 48.0, 38.0];
        for (key, list) in [(content, inside), (cut, shape)] {
            through.groups.push(genoma_render::Group { key, list, bounds, sigma: 0.0, passes: Vec::new(), live: false });
        }
        through.push_image(Image { width: 40, height: 32, origin: [8.0, 6.0], size: [40.0, 32.0], mask: Some(genoma_render::Mask::of(cut)), ..picture(content, Vec::new()) });
        let masked = r.snapshot(56, 44, through).expect("drawn").to_vec();
        assert!(itself.iter().any(|v| *v != 0), "nothing drawn");
        // The two smooth a curve's edge a little differently; everywhere else
        // they are one picture.
        for (i, (a, b)) in itself.chunks_exact(4).zip(masked.chunks_exact(4)).enumerate() {
            let (x, y) = (i as f32 % 56.0 + 0.5, (i / 56) as f32 + 0.5);
            let (dx, dy) = ((17.0 - x).max(x - 39.0).max(0.0), (15.0 - y).max(y - 29.0).max(0.0));
            let edge = dx > 0.0 && dy > 0.0 && (dx.hypot(dy) - 9.0).abs() < 1.0;
            let most = a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
            assert!(most <= if edge { 8 } else { 1 }, "{origin:?} at {alpha}, pixel {x} {y}: {a:?} and {b:?}");
        }
    }
}
