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
