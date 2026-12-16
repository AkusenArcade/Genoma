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
