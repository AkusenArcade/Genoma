//! `g.picture`: a still picture on the GPU, decoded once at its full size
//! (genoma-picture: upright, sRGB, any format Genoma reads) on a thread of
//! its own, with copies at half, a quarter… of it down to 512 pixels. A
//! `g.video` shows it; its `view` is the part seen, so zooming and panning
//! never decode again, and the copy drawn is the one nearest the size it
//! is seen at (a 50 MP photograph seen whole is not drawn from 50 MP,
//! which shimmers).
//!
//! What it does not do: animation (an animated GIF or WebP shows its first
//! frame, and says `animated`; `g.image` plays them). An SVG is drawn once,
//! 4096 on its longest side.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use genoma_core::reactive::Signal;
use mlua::{Table, UserData, UserDataFields, UserDataMethods};

use crate::io::{HostRef, Stop, expand, off_loop};

fn err(message: impl Into<String>) -> mlua::Error {
    mlua::Error::RuntimeError(message.into())
}

/// The smallest copy kept.
const LEAST: u32 = 512;

/// One copy of the picture, on the GPU.
#[derive(Clone, Copy)]
struct Level {
    buffer: u64,
    key: u64,
    width: u32,
    height: u32,
}

/// What a decode gives: each copy's premultiplied BGRA rows, largest
/// first, whether any pixel is not opaque, its file's own size (upright,
/// turned) and whether it had to be decoded smaller than that.
struct Decoded {
    levels: Vec<(u32, u32, Vec<u8>)>,
    opaque: bool,
    natural: (u32, u32),
    reduced: bool,
    taken: Option<genoma_picture::Taken>,
    animated: bool,
}

pub struct Picture {
    host: HostRef,
    stop: Rc<Stop>,
    levels: RefCell<Vec<Level>>,
    opaque: Cell<bool>,
    /// Which open the result on its way belongs to: an older one is dropped.
    generation: Cell<u64>,
    src: RefCell<String>,
    turn: Signal<u8>,
    state: Signal<&'static str>,
    size: Signal<(u32, u32)>,
    reduced: Signal<bool>,
    taken: Signal<Option<genoma_picture::Taken>>,
    animated: Signal<bool>,
    error: Signal<String>,
    /// The largest copy's source string: what a node reading it follows.
    frame: Signal<Option<String>>,
}

#[derive(Clone)]
pub struct PictureRef(pub Rc<Picture>);

impl Picture {
    fn open(self: &Rc<Self>, src: &str) -> mlua::Result<()> {
        *self.src.borrow_mut() = src.to_owned();
        self.load()
    }

    fn load(self: &Rc<Self>) -> mlua::Result<()> {
        let src = self.src.borrow().clone();
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        if src.is_empty() {
            self.clear();
            self.state.set("empty");
            return Ok(());
        }
        let path = expand(src.strip_prefix("file://").unwrap_or(&src));
        let turn = self.turn.get_untracked().unwrap_or(0);
        let largest = self.host.pictures().map_or(8192, |p| p.largest());
        self.state.set("loading");
        let me = Rc::downgrade(self);
        off_loop(
            &self.host,
            &self.stop,
            "picture",
            move || decode(&path, turn, largest),
            move |result| {
                let Some(me) = me.upgrade() else { return };
                if me.generation.get() != generation {
                    return;
                }
                match result {
                    Ok(decoded) => me.show(decoded),
                    Err(why) => {
                        me.clear();
                        log::warn!("g.picture {}: {why}", me.src.borrow());
                        me.error.set(why);
                        me.state.set("error");
                    }
                }
            },
        )
    }

    fn show(&self, decoded: Decoded) {
        let Some(pictures) = self.host.pictures() else { return };
        let before = std::mem::take(&mut *self.levels.borrow_mut());
        let mut levels = Vec::with_capacity(decoded.levels.len());
        for (width, height, data) in decoded.levels {
            let buffer = crate::video::next_id();
            if let Err(e) = pictures.bring(buffer, genoma_render::external::External::Pixels { width, height, data }) {
                log::warn!("g.picture: {e}");
                pictures.drop_buffer(buffer);
                continue;
            }
            let key = crate::video::next_id();
            pictures.name(key, buffer, None);
            levels.push(Level { buffer, key, width, height });
        }
        for old in before {
            pictures.drop_buffer(old.buffer);
        }
        let Some(first) = levels.first().copied() else {
            self.error.set("it could not be brought to the GPU".into());
            self.state.set("error");
            return;
        };
        *self.levels.borrow_mut() = levels;
        self.opaque.set(decoded.opaque);
        self.error.set(String::new());
        self.size.set(decoded.natural);
        self.reduced.set(decoded.reduced);
        self.taken.set(decoded.taken);
        self.animated.set(decoded.animated);
        self.frame.set(Some(format!("genoma:external/{}/{}/0,0,1,1/{}x{}", first.key, u8::from(decoded.opaque), first.width, first.height)));
        self.state.set("ready");
    }

    fn clear(&self) {
        if let Some(pictures) = self.host.pictures() {
            for old in self.levels.borrow_mut().drain(..) {
                pictures.drop_buffer(old.buffer);
            }
        }
        self.frame.set(None);
        self.size.set((0, 0));
        self.reduced.set(false);
        self.taken.set(None);
        self.animated.set(false);
    }

    /// The source string of the part `view` (x, y, w, h, fractions of the
    /// picture) drawn from the copy nearest `scale` (the screen's pixels one
    /// of the picture's takes; None, the largest).
    pub(crate) fn source(&self, view: [f64; 4], scale: Option<f64>) -> Option<String> {
        self.frame.get()?;
        let levels = self.levels.borrow();
        let full = *levels.first()?;
        // The smallest copy still at least as large as it is seen.
        let k = match scale {
            Some(s) if s.is_finite() && s > 0.0 && s < 1.0 => ((1.0 / s).log2().floor().max(0.0) as usize).min(levels.len() - 1),
            _ => 0,
        };
        let level = levels[k];
        let [x, y, w, h] = view;
        let (w_px, h_px) = ((full.width as f64 * w).round().max(1.0) as u32, (full.height as f64 * h).round().max(1.0) as u32);
        Some(format!("genoma:external/{}/{}/{},{},{},{}/{}x{}", level.key, u8::from(self.opaque.get()), x, y, x + w, y + h, w_px, h_px))
    }

    pub(crate) fn size_untracked(&self) -> (u32, u32) {
        self.size.get_untracked().unwrap_or_default()
    }

    fn close(&self) {
        self.generation.set(self.generation.get() + 1);
        self.src.borrow_mut().clear();
        self.clear();
        self.state.set("empty");
    }
}

/// Decoded, turned `turn` quarters clockwise, and halved down to `LEAST`.
fn decode(path: &std::path::Path, turn: u8, largest: u32) -> Result<Decoded, String> {
    let natural = genoma_picture::size(path).ok_or("not a picture Genoma reads")?;
    let mut image = genoma_picture::read(path, Some(largest))?;
    let reduced = image.width().max(image.height()) < natural.0.max(natural.1);
    let mut natural = natural;
    image = match turn % 4 {
        1 => image::imageops::rotate90(&image),
        2 => image::imageops::rotate180(&image),
        3 => image::imageops::rotate270(&image),
        _ => image,
    };
    if turn % 2 == 1 {
        natural = (natural.1, natural.0);
    }
    let opaque = image.pixels().all(|p| p.0[3] == 255);
    let mut levels = Vec::new();
    let mut current = image;
    loop {
        let (w, h) = current.dimensions();
        let next = (w.max(h) / 2 >= LEAST).then(|| image::imageops::resize(&current, (w / 2).max(1), (h / 2).max(1), image::imageops::FilterType::Triangle));
        levels.push((w, h, bgra_premultiplied(current.into_raw())));
        match next {
            Some(n) => current = n,
            None => break,
        }
    }
    Ok(Decoded { levels, opaque, natural, reduced, taken: genoma_picture::taken(path), animated: genoma_picture::animated(path) })
}

/// RGBA rows to premultiplied BGRA, in place.
fn bgra_premultiplied(mut data: Vec<u8>) -> Vec<u8> {
    for px in data.chunks_exact_mut(4) {
        let a = px[3] as u16;
        let (r, g, b) = (px[0] as u16, px[1] as u16, px[2] as u16);
        let m = |c: u16| ((c * a + 127) / 255) as u8;
        px[0] = m(b);
        px[1] = m(g);
        px[2] = m(r);
    }
    data
}

impl UserData for PictureRef {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("state", |_, this| Ok(this.0.state.get()));
        fields.add_field_method_get("width", |_, this| Ok(this.0.size.get().0));
        fields.add_field_method_get("height", |_, this| Ok(this.0.size.get().1));
        fields.add_field_method_get("reduced", |_, this| Ok(this.0.reduced.get()));
        fields.add_field_method_get("animated", |_, this| Ok(this.0.animated.get()));
        fields.add_field_method_get("error", |_, this| Ok(this.0.error.get()));
        fields.add_field_method_get("taken", |lua, this| {
            let Some(t) = this.0.taken.get() else { return Ok(mlua::Value::Nil) };
            let out = lua.create_table()?;
            out.set("make", t.make)?;
            out.set("model", t.model)?;
            out.set("lens", t.lens)?;
            out.set("exposure", t.exposure)?;
            out.set("aperture", t.aperture)?;
            out.set("iso", t.iso)?;
            out.set("focal", t.focal)?;
            out.set("when", t.when)?;
            out.set("latitude", t.latitude)?;
            out.set("longitude", t.longitude)?;
            Ok(mlua::Value::Table(out))
        });
        fields.add_field_method_get("frame", |_, this| Ok(this.0.frame.get()));
        fields.add_field_method_get("src", |_, this| Ok(this.0.src.borrow().clone()));
        fields.add_field_method_get("turn", |_, this| Ok(this.0.turn.get()));
        fields.add_field_function_set("turn", |_, ud: mlua::AnyUserData, turn: i64| {
            let this = PictureRef(ud.borrow::<PictureRef>()?.0.clone());
            let turn = turn.rem_euclid(4) as u8;
            if this.0.turn.get_untracked() != Some(turn) {
                this.0.turn.set(turn);
                this.0.load()?;
            }
            Ok(())
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_function("open", |_, (ud, src): (mlua::AnyUserData, String)| {
            let this = PictureRef(ud.borrow::<PictureRef>()?.0.clone());
            this.0.turn.set(0);
            this.0.open(&src)
        });
        methods.add_function("close", |_, ud: mlua::AnyUserData| {
            let this = PictureRef(ud.borrow::<PictureRef>()?.0.clone());
            this.0.close();
            Ok(())
        });
    }
}

/// `g.picture { src = "~/Pictures/a.jpg", turn = 0 }`.
pub fn picture(host: &HostRef, t: Table) -> mlua::Result<PictureRef> {
    if host.pictures().is_none() {
        return Err(err("g.picture: no renderer to show pictures with"));
    }
    let stop = Stop::new(host);
    let picture = Rc::new(Picture {
        host: host.clone(),
        stop: stop.clone(),
        levels: RefCell::default(),
        opaque: Cell::new(true),
        generation: Cell::new(0),
        src: RefCell::default(),
        turn: Signal::new(t.get::<Option<i64>>("turn")?.unwrap_or(0).rem_euclid(4) as u8),
        state: Signal::new("empty"),
        size: Signal::new((0, 0)),
        reduced: Signal::new(false),
        taken: Signal::new(None),
        animated: Signal::new(false),
        error: Signal::new(String::new()),
        frame: Signal::new(None),
    });
    let me = Rc::downgrade(&picture);
    *stop.also.borrow_mut() = Some(Box::new(move || {
        if let Some(p) = me.upgrade() {
            p.close();
        }
    }));
    if let Some(src) = t.get::<Option<String>>("src")?.filter(|s| !s.is_empty()) {
        picture.open(&src)?;
    }
    Ok(PictureRef(picture))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_kept_in_halves_down_to_the_least() {
        let dir = std::env::temp_dir().join(format!("genoma-picture-levels-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.png");
        image::RgbaImage::from_pixel(2400, 1200, image::Rgba([255, 0, 0, 128])).save(&file).unwrap();
        let d = decode(&file, 1, 8192).unwrap();
        assert!(decode(&file, 0, 1000).unwrap().reduced);
        let sizes: Vec<(u32, u32)> = d.levels.iter().map(|l| (l.0, l.1)).collect();
        assert_eq!(sizes, vec![(1200, 2400), (600, 1200), (300, 600)]);
        assert_eq!(d.natural, (1200, 2400));
        assert!(!d.opaque && !d.reduced);
        // Premultiplied BGRA: red at half is (0, 0, 128, 128).
        assert_eq!(&d.levels[0].2[..4], &[0, 0, 128, 128]);
        let _ = std::fs::remove_dir_all(dir);
    }
}
