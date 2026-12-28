//! A draw list encoded, decoded and encoded again comes out the same bytes:
//! nothing is lost on the way, texts shaped again included.

use std::sync::{Arc, Mutex};

use bytemuck::Zeroable;
use genoma_render::{
    DrawList, Fonts, Image, Rect, Shader,
    cosmic_text::{self as ct, FontSystem},
    path::{Mesh, Path, PathVertex},
    wire::{Decoder, Encoder},
};

fn fonts() -> Fonts {
    Arc::new(Mutex::new(FontSystem::new()))
}

fn text(fonts: &Fonts) -> genoma_render::Text {
    let mut fs = fonts.lock().unwrap();
    let mut b = ct::Buffer::new(&mut fs, ct::Metrics::new(15.0, 20.0));
    {
        let mut b = b.borrow_with(&mut fs);
        let base = ct::Attrs::new().family(ct::Family::SansSerif).letter_spacing(0.02);
        b.set_rich_text(
            [("a cell ", base.clone()), ("says", base.clone().weight(ct::Weight::BOLD).color(ct::Color::rgb(200, 40, 40))), (" something", base.clone().style(ct::Style::Italic))],
            &base,
            ct::Shaping::Advanced,
            Some(ct::Align::Center),
        );
        b.set_size(Some(180.0), None);
        b.shape_until_scroll(false);
    }
    genoma_render::Text { buffer: Arc::new(b), origin: [10.0, 40.0], scale: 1.5, color: [0.9, 0.9, 0.95, 1.0], clip: [0.0, 0.0, 400.0, 300.0] }
}

fn list(fonts: &Fonts) -> DrawList {
    let mut l = DrawList::default();
    l.push_rect(Rect { origin: [4.0, 4.0], size: [120.0, 40.0], clip: Rect::NO_CLIP, transform: Rect::IDENTITY, ..Zeroable::zeroed() });
    l.push_path(Path {
        key: 9,
        mesh: Arc::new(Mesh { vertices: vec![PathVertex::zeroed(); 3], indices: vec![0, 1, 2], bounds: [0.0, 0.0, 10.0, 10.0] }),
        origin: [20.0, 20.0],
        color: [1.0, 0.5, 0.0, 1.0],
        gradient: None,
        alpha: 1.0,
        clip: [0.0, 0.0, 400.0, 300.0],
        fade: [0.0; 4],
        transform: Rect::IDENTITY,
    });
    l.push_image(Image {
        key: 77,
        pixels: Arc::new(vec![255; 4 * 4 * 4]),
        width: 4,
        height: 4,
        origin: [50.0, 50.0],
        size: [16.0, 16.0],
        uv: [0.0, 0.0, 1.0, 1.0],
        radius: 3.0,
        alpha: 1.0,
        clip: Rect::NO_CLIP,
        fade: [0.0; 4],
        transform: Rect::IDENTITY,
        filter: Image::NO_FILTER,
        mask: None,
        blend: 0,
    });
    // Again, masked by itself at a part of it and a ramp (its pixels sent
    // once still).
    l.push_image(Image {
        key: 77,
        pixels: Arc::new(vec![255; 4 * 4 * 4]),
        width: 4,
        height: 4,
        origin: [70.0, 50.0],
        size: [16.0, 16.0],
        uv: [0.0, 0.0, 1.0, 1.0],
        radius: 0.0,
        alpha: 1.0,
        clip: Rect::NO_CLIP,
        fade: [0.0; 4],
        transform: Rect::IDENTITY,
        filter: Image::NO_FILTER,
        mask: Some(genoma_render::Mask { key: 77, uv: Some([0.25, 0.0, 0.75, 1.0]), full_at: 0.5 }),
        blend: 0,
    });
    l.push_shader(Shader {
        source: Arc::new("@fragment fn main() {}".into()),
        key: 5,
        origin: [0.0, 0.0],
        size: [100.0, 30.0],
        scale: 1.0,
        time: 0.5,
        alpha: 1.0,
        clip: Rect::NO_CLIP,
        fade: [0.0; 4],
        values: vec![1.0, 2.0],
        transform: Rect::IDENTITY,
        pointer: [0.0; 4],
        backdrop: Some((3, [0.0, 0.0, 10.0, 10.0])),
        sim: None,
        node: 12,
    });
    l.push_text(text(fonts), [180.0, 20.0]);
    l
}

#[test]
fn a_list_comes_back_the_same() {
    let fonts = fonts();
    let original = list(&fonts);
    let (bytes, resources) = Encoder::default().encode(&original);
    let mut d = Decoder::new(fonts.clone());
    for r in resources {
        d.take(r).unwrap();
    }
    let back = d.decode(&bytes).unwrap();
    let (again, _) = Encoder::default().encode(&back);
    assert_eq!(bytes, again);
    assert_eq!(back.images[1].mask, original.images[1].mask);
    assert_eq!(back.layers().count(), original.layers().count());
    // The text was shaped again into the same lines.
    let lines = |l: &DrawList| l.texts[0].buffer.layout_runs().map(|r| (r.glyphs.len(), r.line_w.round() as i32)).collect::<Vec<_>>();
    assert_eq!(lines(&back), lines(&original));
}

#[test]
fn what_is_large_travels_once() {
    let fonts = fonts();
    let mut e = Encoder::default();
    let (_, first) = e.encode(&list(&fonts));
    // Pixels, a mesh and a source.
    assert_eq!(first.len(), 3);
    let (_, second) = e.encode(&list(&fonts));
    assert!(second.is_empty());
}

#[test]
fn a_text_that_stays_is_shaped_once() {
    let fonts = fonts();
    let (bytes, resources) = Encoder::default().encode(&list(&fonts));
    let mut d = Decoder::new(fonts);
    for r in resources {
        d.take(r).unwrap();
    }
    let a = d.decode(&bytes).unwrap();
    let b = d.decode(&bytes).unwrap();
    assert!(Arc::ptr_eq(&a.texts[0].buffer, &b.texts[0].buffer));
}

#[test]
fn a_resource_never_sent_is_said() {
    let fonts = fonts();
    let (bytes, _) = Encoder::default().encode(&list(&fonts));
    let e = Decoder::new(fonts).decode(&bytes).map(|_| ()).unwrap_err();
    assert!(e.contains("before it was sent"), "{e}");
}

#[test]
fn a_list_cut_short_is_an_error_not_a_panic() {
    let fonts = fonts();
    let (bytes, resources) = Encoder::default().encode(&list(&fonts));
    let mut d = Decoder::new(fonts);
    for r in resources {
        d.take(r).unwrap();
    }
    for cut in [0, 1, 7, bytes.len() / 2, bytes.len() - 1] {
        assert!(d.decode(&bytes[..cut]).is_err());
    }
}

/// What no surface shows any more is told to go, once and not at once; what
/// one still shows stays however old, and what was let go is sent again.
#[test]
fn what_no_surface_shows_is_let_go() {
    use std::time::{Duration, Instant};
    let fonts = fonts();
    let (full, empty) = (list(&fonts), DrawList::default());
    let mut e = Encoder::default();
    let t = Instant::now();
    let at = |s: u64| t + Duration::from_secs(s);
    let sent = e.encode_for(1, &full, at(0)).1.len();
    assert!(sent > 0);
    assert!(e.encode_for(2, &full, at(0)).1.is_empty());
    e.encode_for(1, &empty, at(1));
    assert!(e.stale(at(60)).is_empty(), "the other still shows it");
    e.gone(2, at(61));
    assert!(e.stale(at(70)).is_empty(), "too soon");
    assert_eq!(e.stale(at(90)).len(), sent);
    assert!(e.stale(at(120)).is_empty(), "told once");
    assert_eq!(e.encode_for(1, &full, at(121)).1.len(), sent, "named again, sent again");
    assert!(e.stale(at(200)).is_empty());
}
