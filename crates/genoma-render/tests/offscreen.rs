//! A target drawn into a texture nobody shows (`Renderer::offscreen`): its
//! frames are drawn and counted as a surface's. Needs a Vulkan device;
//! without one there is nothing to check.

use std::{
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

use genoma_render::{DrawList, Renderer};

#[test]
fn an_offscreen_target_draws_its_frames() {
    let fonts = Arc::new(Mutex::new(glyphon::cosmic_text::FontSystem::new_with_locale_and_db("en".into(), Default::default())));
    let renderer = match Renderer::spawn(None, fonts) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("no Vulkan device, skipped: {e}");
            return;
        }
    };
    renderer.offscreen(7);
    let (tx, rx) = mpsc::channel();
    for _ in 0..3 {
        let tx = tx.clone();
        renderer.draw(7, 320, 200, DrawList::default(), Box::new(move |drawn| tx.send(drawn).unwrap()));
        // One at a time: a frame waiting behind another would replace it.
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(true), "drawn, not dropped");
    }
    // The stats are written just after the frame's commit.
    let frames = || renderer.stats().surfaces.get(&7).map_or(0, |s| s.frames);
    for _ in 0..100 {
        if frames() == 3 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(frames(), 3);
}

/// A list composed in logical units and grown to a surface of two and of
/// one and a half pixels a unit draws what the same list composed at that
/// size does: rounded corners, the lit rim, a shadow and a picture.
#[test]
fn a_grown_list_draws_as_one_composed_at_its_size() {
    use genoma_render::{Image, Rect};
    let fonts = Arc::new(Mutex::new(glyphon::cosmic_text::FontSystem::new_with_locale_and_db("en".into(), Default::default())));
    let renderer = match Renderer::spawn(None, fonts) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("no Vulkan device, skipped: {e}");
            return;
        }
    };
    let pixels: Vec<u8> = (0..16).flat_map(|i| if (i + i / 4) % 2 == 0 { [255, 64, 0, 255] } else { [0, 64, 255, 255] }).collect();
    let pixels = Arc::new(pixels);
    // The same picture at `k` pixels a unit.
    let list = |k: f32| {
        let mut list = DrawList::default();
        let base = Rect { clip: Rect::NO_CLIP, transform: Rect::IDENTITY, ..bytemuck::Zeroable::zeroed() };
        list.push_rect(Rect {
            origin: [20.0 * k, 10.0 * k],
            size: [60.0 * k, 40.0 * k],
            radius: 9.0 * k,
            rim: 1.0 * k,
            level: 1.0,
            fill: [0.2, 0.4, 0.6, 0.9],
            rim_top: [1.0, 1.0, 1.0, 1.0],
            rim_bottom: [1.0, 1.0, 1.0, 0.3],
            arc: Rect::WHOLE,
            ..base
        });
        list.push_rect(Rect {
            origin: [90.0 * k, 10.0 * k],
            size: [40.0 * k, 30.0 * k],
            radius: 6.0 * k,
            rim: 5.0 * k,
            level: 1.0,
            cut: 5.0,
            fill: [0.0, 0.0, 0.0, 0.6],
            wave: [2.0 * k, 3.0 * k, 1.0 * k, 0.0],
            arc: Rect::WHOLE,
            ..base
        });
        list.push_image(Image {
            key: 11,
            pixels: pixels.clone(),
            width: 4,
            height: 4,
            origin: [100.0 * k, 50.0 * k],
            size: [8.0 * k, 8.0 * k],
            uv: [0.0, 0.0, 1.0, 1.0],
            radius: 0.0,
            alpha: 1.0,
            clip: Rect::NO_CLIP,
            fade: [0.0; 4],
            transform: Rect::IDENTITY,
            filter: Image::NO_FILTER,
            mask: None,
            blend: 0,
        });
        list
    };
    for k in [2.0f32, 1.5] {
        let (w, h) = ((160.0 * k) as u32, (80.0 * k) as u32);
        let grown = renderer.snapshot(w, h, list(1.0).scaled(k)).expect("grown");
        let composed = renderer.snapshot(w, h, list(k)).expect("composed");
        let worst = grown.iter().zip(&composed).map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0);
        assert!(worst <= 2, "at {k}: a channel differs by {worst}");
        assert!(grown.chunks(4).filter(|p| p[3] > 0).count() > 1000, "at {k}: drawn");
    }
}

/// A list composed upright and drawn onto a target on its side is the
/// upright picture turned pixel for pixel, for each of wl_output's eight
/// transforms: shapes, a picture and a text.
#[test]
fn a_turned_list_is_the_upright_picture_turned() {
    use genoma_render::{Image, Rect};
    let fonts = Arc::new(Mutex::new(glyphon::cosmic_text::FontSystem::new_with_locale_and_db("en".into(), Default::default())));
    let renderer = match Renderer::spawn(None, fonts) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("no Vulkan device, skipped: {e}");
            return;
        }
    };
    let (w, h) = (64u32, 40u32);
    let pixels: Vec<u8> = (0..16).flat_map(|i| if (i + i / 4) % 2 == 0 { [255, 64, 0, 255] } else { [0, 64, 255, 255] }).collect();
    let mut list = DrawList::default();
    let base = Rect { clip: Rect::NO_CLIP, transform: Rect::IDENTITY, ..bytemuck::Zeroable::zeroed() };
    list.push_rect(Rect { origin: [0.0, 0.0], size: [64.0, 40.0], level: 1.0, fill: [0.1, 0.1, 0.1, 1.0], arc: Rect::WHOLE, ..base });
    list.push_rect(Rect { origin: [4.0, 4.0], size: [20.0, 12.0], radius: 4.0, rim: 1.0, level: 1.0, fill: [0.9, 0.2, 0.1, 1.0], rim_top: [1.0; 4], rim_bottom: [1.0, 1.0, 1.0, 0.3], arc: Rect::WHOLE, ..base });
    list.push_image(Image {
        key: 21,
        pixels: Arc::new(pixels),
        width: 4,
        height: 4,
        origin: [40.0, 20.0],
        size: [16.0, 16.0],
        uv: [0.0, 0.0, 1.0, 1.0],
        radius: 0.0,
        alpha: 1.0,
        clip: Rect::NO_CLIP,
        fade: [0.0; 4],
        transform: Rect::IDENTITY,
        filter: Image::NO_FILTER,
        mask: None,
        blend: 0,
    });
    let upright = renderer.snapshot(w, h, list.clone()).expect("upright");
    let at = |x: u32, y: u32| &upright[((y * w + x) * 4) as usize..((y * w + x) * 4 + 4) as usize];
    for turn in 0..8u8 {
        let mut turned = list.clone();
        turned.turn = turn;
        let size = if turn % 2 == 1 { (h, w) } else { (w, h) };
        let got = renderer.snapshot(size.0, size.1, turned).expect("turned");
        let m = genoma_render::turn_matrix(turn, [w as f32, h as f32]);
        let mut worst = 0u8;
        for y in 0..h {
            for x in 0..w {
                // The upright pixel's centre, where it lands.
                let (cx, cy) = (x as f32 + 0.5, y as f32 + 0.5);
                let tx = (m[0][0] * cx + m[0][1] * cy + m[0][3]).floor() as u32;
                let ty = (m[1][0] * cx + m[1][1] * cy + m[1][3]).floor() as u32;
                let i = ((ty * size.0 + tx) * 4) as usize;
                for c in 0..3 {
                    worst = worst.max(got[i + c].abs_diff(at(x, y)[c]));
                }
            }
        }
        assert!(worst <= 1, "turn {turn}: a channel differs by {worst}");
    }
}

/// A list shown in part (`DrawList::part`): that much of it fills the
/// target, upright or turned; drawn whole again once the part is none.
#[test]
fn a_part_of_a_list_fills_the_target() {
    use genoma_render::Rect;
    let fonts = Arc::new(Mutex::new(glyphon::cosmic_text::FontSystem::new_with_locale_and_db("en".into(), Default::default())));
    let renderer = match Renderer::spawn(None, fonts) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("no Vulkan device, skipped: {e}");
            return;
        }
    };
    // Four quarters, each its own colour.
    let base = Rect { clip: Rect::NO_CLIP, transform: Rect::IDENTITY, ..bytemuck::Zeroable::zeroed() };
    let mut list = DrawList::default();
    for (x, y, fill) in [(0.0, 0.0, [1.0, 0.0, 0.0, 1.0]), (32.0, 0.0, [0.0, 1.0, 0.0, 1.0]), (0.0, 32.0, [0.0, 0.0, 1.0, 1.0]), (32.0, 32.0, [1.0, 1.0, 1.0, 1.0])] {
        list.push_rect(Rect { origin: [x, y], size: [32.0, 32.0], level: 1.0, fill, arc: Rect::WHOLE, ..base });
    }
    let colour = |got: &[u8], x: usize, y: usize| [got[(y * 64 + x) * 4], got[(y * 64 + x) * 4 + 1], got[(y * 64 + x) * 4 + 2]];
    // The bottom right quarter alone, twice as large: white everywhere.
    list.part = Some([0.5, 0.5, 1.0, 1.0]);
    let got = renderer.snapshot(64, 64, list.clone()).expect("in part");
    for (x, y) in [(2, 2), (61, 2), (2, 61), (61, 61), (32, 32)] {
        assert_eq!(colour(&got, x, y), [255, 255, 255], "{x},{y}");
    }
    // The middle: the four quarters meet there still, upside down on a
    // screen turned by a half.
    list.part = Some([0.25, 0.25, 0.75, 0.75]);
    let got = renderer.snapshot(64, 64, list.clone()).expect("the middle");
    assert_eq!([colour(&got, 8, 8), colour(&got, 56, 8), colour(&got, 8, 56), colour(&got, 56, 56)], [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 255]]);
    list.turn = 2;
    let got = renderer.snapshot(64, 64, list.clone()).expect("the middle, turned");
    assert_eq!([colour(&got, 8, 8), colour(&got, 56, 8), colour(&got, 8, 56), colour(&got, 56, 56)], [[255, 255, 255], [0, 0, 255], [0, 255, 0], [255, 0, 0]]);
    // What is above it: at its own size, in its own place, turned with the
    // screen.
    let black = genoma_render::Image {
        key: 0xb1ac,
        pixels: Arc::new(vec![0, 0, 0, 255]),
        width: 1,
        height: 1,
        origin: [4.0, 4.0],
        size: [8.0, 8.0],
        uv: [0.0, 0.0, 1.0, 1.0],
        radius: 0.0,
        alpha: 1.0,
        clip: Rect::NO_CLIP,
        fade: [0.0; 4],
        transform: Rect::IDENTITY,
        filter: genoma_render::Image::NO_FILTER,
        mask: None,
        blend: 0,
    };
    list.above.push(black);
    let got = renderer.snapshot(64, 64, list.clone()).expect("with something above, turned");
    assert_eq!([colour(&got, 55, 55), colour(&got, 50, 55), colour(&got, 8, 8)], [[0, 0, 0], [255, 0, 0], [255, 255, 255]]);
    list.turn = 0;
    let got = renderer.snapshot(64, 64, list.clone()).expect("with something above");
    assert_eq!([colour(&got, 8, 8), colour(&got, 13, 8), colour(&got, 2, 2)], [[0, 0, 0], [255, 0, 0], [255, 0, 0]]);
    list.part = None;
    let got = renderer.snapshot(64, 64, list).expect("whole");
    assert_eq!(colour(&got, 2, 2), [255, 0, 0]);
}

/// A whole frame recoloured (`DrawList::recolour`): by its matrix, in light
/// and not in its encoding, inverted, and turned or in part as well.
#[test]
fn a_frame_is_recoloured() {
    use genoma_render::{Recolour, Rect};
    let fonts = Arc::new(Mutex::new(glyphon::cosmic_text::FontSystem::new_with_locale_and_db("en".into(), Default::default())));
    let renderer = match Renderer::spawn(None, fonts) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("no Vulkan device, skipped: {e}");
            return;
        }
    };
    const SAME: [[f32; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    let base = Rect { clip: Rect::NO_CLIP, transform: Rect::IDENTITY, ..bytemuck::Zeroable::zeroed() };
    let mut list = DrawList::default();
    for (x, fill) in [(0.0, [1.0, 0.0, 0.0, 1.0]), (32.0, [0.2, 0.6, 0.8, 1.0])] {
        list.push_rect(Rect { origin: [x, 0.0], size: [32.0, 64.0], level: 1.0, fill, arc: Rect::WHOLE, ..base });
    }
    let colours = |list: &DrawList| {
        let got = renderer.snapshot(64, 64, list.clone()).expect("drawn");
        [8, 56].map(|x: usize| [got[(32 * 64 + x) * 4], got[(32 * 64 + x) * 4 + 1], got[(32 * 64 + x) * 4 + 2]])
    };
    assert_eq!(colours(&list), [[255, 0, 0], [51, 153, 204]]);
    // As it is: the pass itself changes nothing.
    list.recolour = Some(Recolour { matrix: SAME, inverted: false });
    assert_eq!(colours(&list), [[255, 0, 0], [51, 153, 204]]);
    list.recolour = Some(Recolour { matrix: SAME, inverted: true });
    assert_eq!(colours(&list), [[0, 255, 255], [204, 102, 51]]);
    // Red alone, as grey: whole light stays whole, 0.2 is 0.2's light.
    list.recolour = Some(Recolour { matrix: [[1.0, 0.0, 0.0]; 3], inverted: false });
    assert_eq!(colours(&list), [[255; 3], [51; 3]]);
    // Half the light is not half the number.
    list.recolour = Some(Recolour { matrix: [[0.5, 0.0, 0.0]; 3], inverted: false });
    assert_eq!(colours(&list)[0], [186; 3]);
    // Turned by a half, and its right half alone.
    list.recolour = Some(Recolour { matrix: [[1.0, 0.0, 0.0]; 3], inverted: false });
    list.turn = 2;
    assert_eq!(colours(&list), [[51; 3], [255; 3]]);
    list.turn = 0;
    list.part = Some([0.5, 0.0, 1.0, 0.5]);
    assert_eq!(colours(&list), [[51; 3], [51; 3]]);
}

/// A mask read at its own part of another picture, reaching whole at its
/// `full_at`: a window's frost cut to where its picture is there
/// (Stroma, a see-through X11 window whose client empties it as it
/// closes). The mask's four columns hold alphas 0, 32, 64 and 255.
#[test]
fn a_mask_is_read_at_its_own_part_and_ramp() {
    use genoma_render::{Image, Mask, Rect};
    let fonts = Arc::new(Mutex::new(glyphon::cosmic_text::FontSystem::new_with_locale_and_db("en".into(), Default::default())));
    let renderer = match Renderer::spawn(None, fonts) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("no Vulkan device, skipped: {e}");
            return;
        }
    };
    let image = |key: u64, pixels: Vec<u8>, width: u32, origin: [f32; 2], mask: Option<Mask>| Image {
        key,
        pixels: Arc::new(pixels),
        width,
        height: 1,
        origin,
        size: [40.0, 10.0],
        uv: [0.0, 0.0, 1.0, 1.0],
        radius: 0.0,
        alpha: 1.0,
        clip: Rect::NO_CLIP,
        fade: [0.0; 4],
        transform: Rect::IDENTITY,
        filter: Image::NO_FILTER,
        mask,
        blend: 0,
    };
    let alphas = [0u8, 32, 64, 255];
    let mask: Vec<u8> = alphas.iter().flat_map(|a| [*a, *a, *a, *a]).collect();
    let (w, h) = (40u32, 30u32);
    let mut list = DrawList::default();
    // The mask's picture, on the GPU once drawn: here, off the target.
    list.push_image(image(31, mask, 4, [-100.0, -100.0], None));
    // Its alpha multiplying, over its whole picture.
    list.push_image(image(32, vec![255; 4], 1, [0.0, 0.0], Some(Mask::of(31))));
    // Its right half, whole from 0.5.
    list.push_image(image(33, vec![255; 4], 1, [0.0, 15.0], Some(Mask { key: 31, uv: Some([0.5, 0.0, 1.0, 1.0]), full_at: 0.5 })));
    let got = renderer.snapshot(w, h, list).expect("drawn");
    // A texel's centre falls between two pixels (sampled linearly): the
    // two read together, their unequal neighbours leaning on them a little.
    let alpha = |x: u32, y: u32| (u32::from(got[((y * w + x - 1) * 4 + 3) as usize]) + u32::from(got[((y * w + x) * 4 + 3) as usize])) / 2;
    for (k, a) in alphas.iter().enumerate() {
        let x = 5 + 10 * k as u32;
        assert!(alpha(x, 5).abs_diff(u32::from(*a)) <= 6, "column {k}: {} for {a}", alpha(x, 5));
    }
    // 64 of 255 at a ramp to 0.5: about half; 255: whole.
    assert!(alpha(10, 20).abs_diff(128) <= 6, "ramped: {}", alpha(10, 20));
    assert!(alpha(30, 20) >= 253, "whole: {}", alpha(30, 20));
}
