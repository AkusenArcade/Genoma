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

/// Two glasses, one over the other's layer, share the surface's frost: each
/// blurs what is under it where it is, the upper one the lower one too.
#[test]
fn two_glasses_share_the_frost_each_its_own_area() {
    let Some(r) = renderer() else { return };
    r.bring(41, pixels([0, 0, 255, 255])).expect("bring");
    r.bring(42, pixels([255, 0, 0, 255])).expect("bring");
    r.name(31, 41, None);
    r.name(32, 42, None);
    let mut list = DrawList::default();
    list.push_image(Image { key: 31, origin: [0.0, 0.0], size: [64.0, 128.0], ..picture(0, 0) });
    list.push_image(Image { key: 32, origin: [64.0, 0.0], size: [64.0, 128.0], ..picture(0, 0) });
    let glass = |list: &mut DrawList, key: u64, y: f32| {
        list.groups.push(genoma_render::Group { key, list: DrawList::default(), bounds: [32.0, y, 96.0, y + 64.0], sigma: 6.0, passes: Vec::new(), live: true });
        list.split();
        list.push_image(Image { key, origin: [40.0, y + 8.0], size: [48.0, 48.0], uv: [0.125, 0.125, 0.875, 0.875], ..picture(0, 0) });
    };
    glass(&mut list, 1 << 63 | 1, 0.0);
    glass(&mut list, 1 << 63 | 2, 64.0);
    let rgba = r.snapshot(128, 128, list).expect("snapshot");
    let at = |x: usize, y: usize| -> [u8; 4] { rgba[(y * 128 + x) * 4..(y * 128 + x) * 4 + 4].try_into().unwrap() };
    for y in [32, 96] {
        let m = at(64, y);
        assert!(m[0] > 60 && m[2] > 60, "both colours under the glass at y {y}: {m:?}");
        assert!(at(44, y)[0] > at(44, y)[2] && at(84, y)[2] > at(84, y)[0], "each side its own at y {y}");
    }
    assert_eq!(at(2, 2), [255, 0, 0, 255]);
}

/// Grain (`Image::filter`'s fourth) lightens and darkens a flat picture
/// pixel by pixel, by up to half of it, around its colour, and the same at
/// every frame; none leaves it flat.
#[test]
fn grain_speckles_a_flat_picture_and_holds_still() {
    let Some(r) = renderer() else { return };
    // Mid grey, in BGRA.
    r.bring(1, pixels([128, 128, 128, 255])).expect("bring");
    r.name(7, 1, None);
    let shot = |grain: f32| {
        let mut list = DrawList::default();
        let mut filter = Image::NO_FILTER;
        filter[3] = grain;
        list.push_image(Image { size: [64.0, 64.0], filter, ..picture(7, 0) });
        r.snapshot(64, 64, list).expect("snapshot")
    };
    let flat = shot(0.0);
    assert!(flat.chunks_exact(4).all(|p| p[0] == 128), "no grain, no speckle");
    let grained = shot(0.08);
    let reds: Vec<i32> = grained.chunks_exact(4).map(|p| i32::from(p[0])).collect();
    let (lo, hi) = (*reds.iter().min().unwrap(), *reds.iter().max().unwrap());
    let mean = reds.iter().sum::<i32>() as f64 / reds.len() as f64;
    assert!(hi - lo >= 12 && hi - lo <= 22, "spread {lo}…{hi}: about 0.08 of the range");
    assert!((mean - 128.0).abs() < 1.5, "around its colour: mean {mean}");
    assert_eq!(grained, shot(0.08), "the same at every frame");
}

/// A frost masked by a client's picture that the list itself does not draw
/// (the window is drawn elsewhere, or not this frame) is still masked by
/// it, not left out: Floema's frost came and went with its commits.
#[test]
fn a_frost_masked_by_a_picture_not_drawn_is_shown() {
    let Some(r) = renderer() else { return };
    // Opaque white: the mask lets all of the frost through.
    r.bring(1, pixels([255, 255, 255, 255])).expect("bring");
    r.name(9, 1, None);
    let mut list = DrawList::default();
    // Red left, blue right, under the glass.
    list.push_image(Image { key: 31, origin: [0.0, 0.0], size: [64.0, 128.0], ..picture(0, 0) });
    list.push_image(Image { key: 32, origin: [64.0, 0.0], size: [64.0, 128.0], ..picture(0, 0) });
    r.bring(2, pixels([0, 0, 255, 255])).expect("bring");
    r.bring(3, pixels([255, 0, 0, 255])).expect("bring");
    r.name(31, 2, None);
    r.name(32, 3, None);
    list.groups.push(genoma_render::Group { key: 1 << 63 | 5, list: DrawList::default(), bounds: [32.0, 32.0, 96.0, 96.0], sigma: 8.0, passes: Vec::new(), live: true });
    list.split();
    list.push_image(Image {
        key: 1 << 63 | 5,
        origin: [32.0, 32.0],
        size: [64.0, 64.0],
        mask: Some(genoma_render::Mask::of(9)),
        ..picture(0, 0)
    });
    let rgba = r.snapshot(128, 128, list).expect("snapshot");
    let m = &rgba[(64 * 128 + 64) * 4..(64 * 128 + 64) * 4 + 4];
    assert!(m[0] > 60 && m[2] > 60, "the frost, both colours blurred together at the seam: {m:?}");
}

#[test]
fn pictures_bring_and_rename_from_another_thread() {
    let Some(r) = renderer() else { return };
    // A video player's handle, kept by somebody with no renderer: the same
    // buffer brought again holds the newer frame, under a new key.
    let pictures = r.pictures();
    std::thread::spawn(move || {
        pictures.bring(3, pixels([0, 0, 255, 255])).expect("bring");
        pictures.name(9, 3, None);
        pictures.bring(3, pixels([255, 0, 0, 255])).expect("bring");
        pictures.name(10, 3, Some(9));
    })
    .join()
    .unwrap();
    assert_eq!(centre(&r, picture(10, 0)), [0, 0, 255, 255]);
    assert_eq!(centre(&r, picture(9, 0))[3], 0, "the key before shows nothing");
}
