//! A screen in HDR (`Renderer::encode`): its frame, drawn as an SDR
//! screen's, written as PQ over BT.2020 with SDR white at the luminance
//! asked. Needs a Vulkan device; without one there is nothing to check.

use std::sync::{Arc, Mutex};

use genoma_render::{DrawList, Encoding, Rect, Renderer, pq};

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

/// Left half white, right half grey at 0.5, both opaque.
fn halves(turn: u8) -> DrawList {
    let mut list = DrawList::default();
    let base = Rect { clip: Rect::NO_CLIP, transform: Rect::IDENTITY, arc: Rect::WHOLE, level: 1.0, ..bytemuck::Zeroable::zeroed() };
    list.push_rect(Rect { origin: [0.0, 0.0], size: [8.0, 8.0], fill: [1.0, 1.0, 1.0, 1.0], ..base });
    list.push_rect(Rect { origin: [8.0, 0.0], size: [8.0, 8.0], fill: [0.5, 0.5, 0.5, 1.0], ..base });
    list.turn = turn;
    list
}

fn channels(word: u32) -> [u32; 4] {
    [word & 0x3ff, (word >> 10) & 0x3ff, (word >> 20) & 0x3ff, word >> 30]
}

/// The code a grey of `encoded` gets with SDR white at `white` cd/m²:
/// grey stays grey through BT.2020, whose white is BT.709's.
fn expected(encoded: f64, white: f64, srgb: bool) -> u32 {
    let linear = if srgb { ((encoded + 0.055) / 1.055).powf(2.4) } else { encoded.powf(2.2) };
    (pq(linear * white / 10_000.0) * 1023.0).round() as u32
}

#[test]
fn sdr_white_is_written_at_the_luminance_asked() {
    let Some(r) = renderer() else { return };
    for (white, srgb) in [(345.0, false), (203.0, false), (203.0, true)] {
        let words = r.snapshot_encoded(16, 8, halves(0), Encoding::Pq { sdr_white: white as f32, srgb }).expect("drawn");
        let [wr, wg, wb, wa] = channels(words[4 * 16 + 4]);
        let [gr, gg, gb, _] = channels(words[4 * 16 + 12]);
        let (w, g) = (expected(1.0, white, srgb), expected(0.5, white, srgb));
        for (got, want) in [(wr, w), (wg, w), (wb, w), (gr, g), (gg, g), (gb, g)] {
            assert!(got.abs_diff(want) <= 1, "white {white} srgb {srgb}: {got} for {want}");
        }
        assert_eq!(wa, 3, "opaque");
    }
}

#[test]
fn a_screen_on_its_side_is_turned_before_it_is_encoded() {
    let Some(r) = renderer() else { return };
    // A quarter turn: the 16 × 8 frame lies in an 8 × 16 buffer, white on
    // one end, grey on the other.
    let words = r.snapshot_encoded(8, 16, halves(1), Encoding::Pq { sdr_white: 345.0, srgb: false }).expect("drawn");
    let ends = [channels(words[2 * 8 + 4])[0], channels(words[13 * 8 + 4])[0]];
    let (w, g) = (expected(1.0, 345.0, false), expected(0.5, 345.0, false));
    assert!(ends.iter().any(|c| c.abs_diff(w) <= 1) && ends.iter().any(|c| c.abs_diff(g) <= 1), "{ends:?}: white {w}, grey {g}");
}

#[test]
fn an_sdr_screen_is_written_as_drawn() {
    let Some(r) = renderer() else { return };
    let words = r.snapshot_encoded(16, 8, halves(0), Encoding::Sdr).expect("drawn");
    assert_eq!(channels(words[4 * 16 + 4]), [1023, 1023, 1023, 3]);
    assert!(channels(words[4 * 16 + 12])[0].abs_diff(512) <= 1);
}
