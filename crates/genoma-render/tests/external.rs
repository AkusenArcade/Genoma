//! Pictures brought in from elsewhere (`Renderer::bring`), drawn by key and
//! read back. Needs a Vulkan device; without one there is nothing to check.

use std::sync::{Arc, Mutex};

use genoma_render::{DrawList, Image, Rect, Renderer, external::External};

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

/// Four pixels of one colour, as `wl_shm` hands them over (BGRA rows).
fn pixels(bgra: [u8; 4]) -> External {
    External::Pixels { width: 2, height: 2, data: bgra.repeat(4) }
}

fn picture(key: u64, blend: u8) -> Image {
    Image {
        key,
        pixels: Arc::default(),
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
        blend,
    }
}

fn centre(renderer: &Renderer, image: Image) -> [u8; 4] {
    let mut list = DrawList::default();
    list.push_image(image);
    let rgba = renderer.snapshot(8, 8, list).expect("snapshot");
    let at = (4 * 8 + 4) * 4;
    rgba[at..at + 4].try_into().unwrap()
}

#[test]
fn a_picture_brought_in_is_drawn_by_its_key() {
    let Some(r) = renderer() else { return };
    // Opaque red, in BGRA.
    r.bring(1, pixels([0, 0, 255, 255])).expect("bring");
    r.name(7, 1, None);
    assert_eq!(centre(&r, picture(7, 0)), [255, 0, 0, 255]);
}

#[test]
fn a_key_named_again_shows_the_new_buffer() {
    let Some(r) = renderer() else { return };
    r.bring(1, pixels([0, 0, 255, 255])).expect("bring");
    r.bring(2, pixels([255, 0, 0, 255])).expect("bring");
    r.name(7, 1, None);
    assert_eq!(centre(&r, picture(7, 0)), [255, 0, 0, 255]);
    // A client's next buffer: the same key, the other picture.
    r.name(8, 2, Some(7));
    assert_eq!(centre(&r, picture(8, 0)), [0, 0, 255, 255]);
}

#[test]
fn an_opaque_picture_ignores_its_alpha() {
    let Some(r) = renderer() else { return };
    // XRGB: the fourth byte is whatever the client left there.
    r.bring(1, pixels([0, 255, 0, 0])).expect("bring");
    r.name(7, 1, None);
    assert_eq!(centre(&r, picture(7, Image::OPAQUE))[3], 255);
}

#[test]
fn a_dropped_buffer_is_drawn_no_more() {
    let Some(r) = renderer() else { return };
    r.bring(1, pixels([0, 0, 255, 255])).expect("bring");
    r.name(7, 1, None);
    r.drop_buffer(1);
    assert_eq!(centre(&r, picture(7, 0))[3], 0);
}

/// Frosted glass read from what is drawn under it, in the same frame: half
/// red, half blue under a glass across the line; the middle of the glass is
/// both, its edges each their own.
#[test]
fn a_live_frost_blurs_what_is_drawn_under_it() {
    let Some(r) = renderer() else { return };
    let mut list = DrawList::default();
    r.bring(41, pixels([0, 0, 255, 255])).expect("bring");
    r.bring(42, pixels([255, 0, 0, 255])).expect("bring");
    r.name(31, 41, None);
    r.name(32, 42, None);
    list.push_image(Image { key: 31, origin: [0.0, 0.0], size: [32.0, 64.0], ..picture(0, 0) });
    list.push_image(Image { key: 32, origin: [32.0, 0.0], size: [32.0, 64.0], ..picture(0, 0) });
    let key = 1 << 63 | 7;
    list.groups.push(genoma_render::Group { key, list: DrawList::default(), bounds: [0.0, 0.0, 64.0, 64.0], sigma: 6.0, passes: Vec::new(), live: true });
    list.split();
    list.push_image(Image { key, origin: [8.0, 8.0], size: [48.0, 48.0], uv: [0.125, 0.125, 0.875, 0.875], ..picture(0, 0) });
    let rgba = r.snapshot(64, 64, list).expect("snapshot");
    let at = |x: usize, y: usize| -> [u8; 4] { rgba[(y * 64 + x) * 4..(y * 64 + x) * 4 + 4].try_into().unwrap() };
    let middle = at(32, 32);
    assert!(middle[0] > 60 && middle[2] > 60, "red and blue mixed under the glass: {middle:?}");
    let left = at(12, 32);
    assert!(left[0] > left[2], "nearer the red, more red: {left:?}");
    // Outside the glass, untouched.
    assert_eq!(at(2, 2), [255, 0, 0, 255]);
}
