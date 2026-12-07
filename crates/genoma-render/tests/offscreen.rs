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
