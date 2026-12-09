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

/// A 2 × 2 picture of one grey, given as a client's buffer (BGRA bytes)
/// encoded in PQ over BT.2020 with reference white at 203 cd/m², drawn
/// over the whole 8 × 8 frame.
fn pq_picture(r: &Renderer, key: u64, signal: f64) -> DrawList {
    let v = (signal * 255.0).round() as u8;
    r.bring(key, genoma_render::external::External::Pixels { width: 2, height: 2, data: [v, v, v, 255].repeat(4) }).expect("bring");
    r.name(key, key, None);
    let bt2020_to_709 = [[1.6605, -0.5876, -0.0728], [-0.1246, 1.1329, -0.0083], [-0.0182, -0.1006, 1.1187]];
    r.describe(key, Some(genoma_render::Colour { transfer: genoma_render::Transfer::Pq, to_bt709: bt2020_to_709, scale: 10_000.0 / 203.0 }));
    let mut list = DrawList::default();
    list.push_image(genoma_render::Image {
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
        filter: genoma_render::Image::NO_FILTER,
        mask: None,
        blend: 0,
    });
    list
}

/// PQ's luminance, cd/m², of a signal.
fn nits(signal: f64) -> f64 {
    let (m1, m2) = (0.159_301_757_812_5, 78.843_75);
    let p = signal.powf(1.0 / m2);
    ((p - 0.835_937_5).max(0.0) / (18.851_562_5 - 18.6875 * p)).powf(1.0 / m1) * 10_000.0
}

#[test]
fn an_hdr_buffer_keeps_its_light_on_an_hdr_screen() {
    let Some(r) = renderer() else { return };
    // Its reference white (203 cd/m²) shown as SDR white (345 here); 1000
    // cd/m² that much brighter, past what SDR holds.
    for (signal, key) in [(pq(0.0203), 41u64), (pq(0.1), 42)] {
        let sent = (signal * 255.0).round() / 255.0;
        let words = r.snapshot_encoded(8, 8, pq_picture(&r, key, signal), Encoding::Pq { sdr_white: 345.0, srgb: false }).expect("drawn");
        let got = nits(f64::from(channels(words[4 * 8 + 4])[1]) / 1023.0);
        let want = nits(sent) / 203.0 * 345.0;
        assert!((got / want - 1.0).abs() < 0.03, "signal {sent:.3}: {got:.0} cd/m² for {want:.0}");
    }
}

#[test]
fn an_hdr_buffer_is_compressed_on_an_sdr_screen() {
    let Some(r) = renderer() else { return };
    // Umbriel's shoulder from 0.8 of SDR white: reference white lands at
    // 0.9 (243 of 255), leaving room for what is brighter, which climbs
    // toward white without reaching it: 400 cd/m² under 1000, both under
    // full white, nothing clipped flat.
    let at = (4 * 8 + 4) * 4 + 1;
    let shown = |key, l: f64| r.snapshot(8, 8, pq_picture(&r, key, pq(l / 10_000.0))).expect("drawn")[at];
    let (white, mid, bright) = (shown(51, 203.0), shown(52, 400.0), shown(53, 1000.0));
    assert!((240..=246).contains(&white), "reference white {white}");
    assert!(white < mid && mid < bright && bright < 255, "{white} < {mid} < {bright} < 255");
}
