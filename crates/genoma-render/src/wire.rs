//! A draw list as bytes, for another process to draw: a compositor drawing a
//! shell's surfaces in its own frame (Stroma's `stroma-scene-v1`).
//!
//! What is large travels once, as a [`Resource`] named by a key: a picture's
//! pixels, a distance field, a path's mesh, a shader's source, an emitter's
//! births. Lists name them. Texts travel as what they say and how, and are
//! shaped again on the other side with the same fonts. The rest is copied
//! as it is, the list's layers and painted bounds included, so the list
//! decoded is the list encoded.

use std::{
    collections::{HashMap, HashSet},
    hash::{Hash, Hasher},
    sync::Arc,
    time::{Duration, Instant},
};

use crate::{
    DrawList, Emitter, Field, Fonts, Gradient, GradientKind, Group, Image, Layer, Path, Rect, Shader, Spread, Text,
    cosmic_text as ct,
    particles::{EmitterParams, Sprite},
    path::{Mesh, PathVertex},
    sim::Sim,
};

/// What a resource is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Kind {
    /// A distance field: width, height, then its bytes.
    Field = 1,
    /// A picture's premultiplied RGBA: width, height, then its bytes.
    Pixels = 2,
    Mesh = 3,
    /// A shader's WGSL.
    Source = 4,
    /// An emitter's births.
    Births = 5,
}

impl Kind {
    pub fn from_u8(b: u8) -> Option<Kind> {
        Some(match b {
            1 => Kind::Field,
            2 => Kind::Pixels,
            3 => Kind::Mesh,
            4 => Kind::Source,
            5 => Kind::Births,
            _ => return None,
        })
    }
}

/// A payload sent once, before the first list that names it.
pub struct Resource {
    pub kind: Kind,
    pub key: u64,
    pub bytes: Vec<u8>,
}

/// How long a resource no surface shows is kept by the receiver: what comes
/// back soon (a glyph's glow, a cell closed and opened) is not sent twice.
const KEPT: Duration = Duration::from_secs(20);
/// How often what has aged is looked for.
const SWEEP: Duration = Duration::from_secs(5);

/// Lists encoded for one receiver: it remembers what that receiver has, and
/// says what it can let go of (`stale`). An animated shape is a mesh of its
/// own at every frame, a wallpaper tens of megabytes: never let go of, they
/// were a gigabyte in the compositor after some hours (2026-12-28).
#[derive(Default)]
pub struct Encoder {
    /// What was sent, and when a surface last stopped showing it.
    sent: HashMap<(Kind, u64), Option<Instant>>,
    /// What each surface's last list names.
    shown: HashMap<u32, Vec<(Kind, u64)>>,
    swept: Option<Instant>,
}

impl Encoder {
    /// The list's bytes, and the resources the receiver needs first.
    pub fn encode(&mut self, list: &DrawList) -> (Vec<u8>, Vec<Resource>) {
        self.encode_for(0, list, Instant::now())
    }

    /// The same for one of several surfaces, whose last list this replaces.
    pub fn encode_for(&mut self, surface: u32, list: &DrawList, now: Instant) -> (Vec<u8>, Vec<Resource>) {
        let mut e = Enc { out: W::default(), sent: &mut self.sent, named: Vec::new(), new: Vec::new() };
        e.list(list);
        let (bytes, named, new) = (e.out.0, e.named, e.new);
        self.replace(surface, Some(named), now);
        (bytes, new)
    }

    /// A surface gone: it shows nothing any more.
    pub fn gone(&mut self, surface: u32, now: Instant) {
        self.replace(surface, None, now);
    }

    fn replace(&mut self, surface: u32, named: Option<Vec<(Kind, u64)>>, now: Instant) {
        let before = match named {
            Some(n) => self.shown.insert(surface, n),
            None => self.shown.remove(&surface),
        };
        for key in before.into_iter().flatten() {
            if let Some(left) = self.sent.get_mut(&key) {
                *left = Some(now);
            }
        }
    }

    /// What no surface has shown for a while, for the receiver to forget:
    /// named again, it is sent again. Looked for every few seconds at most.
    pub fn stale(&mut self, now: Instant) -> Vec<(Kind, u64)> {
        if self.swept.is_some_and(|at| now.saturating_duration_since(at) < SWEEP) {
            return Vec::new();
        }
        self.swept = Some(now);
        let shown: HashSet<&(Kind, u64)> = self.shown.values().flatten().collect();
        let old: Vec<(Kind, u64)> = self
            .sent
            .iter()
            .filter(|(key, left)| left.is_some_and(|at| now.saturating_duration_since(at) >= KEPT) && !shown.contains(key))
            .map(|(key, _)| *key)
            .collect();
        for key in &old {
            self.sent.remove(key);
        }
        old
    }

    /// The receiver lost everything (it reconnected): send it all again.
    pub fn reset(&mut self) {
        self.sent.clear();
        self.shown.clear();
    }
}

/// Lists decoded from one sender, with what it has sent so far.
pub struct Decoder {
    fonts: Fonts,
    fields: HashMap<u64, (u32, u32, Arc<Vec<u8>>)>,
    pixels: HashMap<u64, (u32, u32, Arc<Vec<u8>>)>,
    meshes: HashMap<u64, Arc<Mesh>>,
    sources: HashMap<u64, Arc<String>>,
    births: HashMap<u64, Arc<Vec<f32>>>,
    /// Texts shaped, by their encoding: one that stays is shaped once.
    texts: HashMap<u64, (Arc<ct::Buffer>, u32)>,
    frame: u32,
}

impl Decoder {
    pub fn new(fonts: Fonts) -> Decoder {
        Decoder {
            fonts,
            fields: HashMap::new(),
            pixels: HashMap::new(),
            meshes: HashMap::new(),
            sources: HashMap::new(),
            births: HashMap::new(),
            texts: HashMap::new(),
            frame: 0,
        }
    }

    pub fn take(&mut self, r: Resource) -> Result<(), String> {
        let mut b = R::new(&r.bytes);
        match r.kind {
            Kind::Field => {
                let (w, h) = (b.u32()?, b.u32()?);
                self.fields.insert(r.key, (w, h, Arc::new(b.rest().to_vec())));
            }
            Kind::Pixels => {
                let (w, h) = (b.u32()?, b.u32()?);
                self.pixels.insert(r.key, (w, h, Arc::new(b.rest().to_vec())));
            }
            Kind::Mesh => {
                let vertices = b.pods::<PathVertex>()?;
                let indices = b.pods::<u32>()?;
                let bounds = b.f4()?;
                self.meshes.insert(r.key, Arc::new(Mesh { vertices, indices, bounds }));
            }
            Kind::Source => {
                self.sources.insert(r.key, Arc::new(b.str()?));
            }
            Kind::Births => {
                self.births.insert(r.key, Arc::new(b.pods::<f32>()?));
            }
        }
        Ok(())
    }

    /// A resource the sender says it will not name again.
    pub fn forget(&mut self, kind: Kind, key: u64) {
        match kind {
            Kind::Field => drop(self.fields.remove(&key)),
            Kind::Pixels => drop(self.pixels.remove(&key)),
            Kind::Mesh => drop(self.meshes.remove(&key)),
            Kind::Source => drop(self.sources.remove(&key)),
            Kind::Births => drop(self.births.remove(&key)),
        }
    }

    pub fn decode(&mut self, bytes: &[u8]) -> Result<DrawList, String> {
        self.frame = self.frame.wrapping_add(1);
        let list = Dec { r: R::new(bytes), d: self }.list()?;
        // Texts unseen for a while are shaped again if they come back.
        let frame = self.frame;
        self.texts.retain(|_, (_, seen)| frame.wrapping_sub(*seen) < 600);
        Ok(list)
    }
}

fn hash<T: Hash + ?Sized>(t: &T) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    t.hash(&mut h);
    h.finish()
}

fn hash_bytes(b: &[u8]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    h.write(b);
    h.finish()
}

// Writing.

#[derive(Default)]
struct W(Vec<u8>);

impl W {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn f32(&mut self, v: f32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn len(&mut self, n: usize) {
        self.u32(n as u32);
    }
    fn f2(&mut self, v: [f32; 2]) {
        v.iter().for_each(|x| self.f32(*x));
    }
    fn f4(&mut self, v: [f32; 4]) {
        v.iter().for_each(|x| self.f32(*x));
    }
    fn m4(&mut self, m: [[f32; 4]; 4]) {
        m.iter().for_each(|r| self.f4(*r));
    }
    fn str(&mut self, s: &str) {
        self.len(s.len());
        self.0.extend_from_slice(s.as_bytes());
    }
    fn pods<T: bytemuck::Pod>(&mut self, v: &[T]) {
        self.len(v.len());
        self.0.extend_from_slice(bytemuck::cast_slice(v));
    }
    fn opt_f32(&mut self, v: Option<f32>) {
        match v {
            Some(x) => {
                self.u8(1);
                self.f32(x);
            }
            None => self.u8(0),
        }
    }
}

struct Enc<'a> {
    out: W,
    sent: &'a mut HashMap<(Kind, u64), Option<Instant>>,
    named: Vec<(Kind, u64)>,
    new: Vec<Resource>,
}

impl Enc<'_> {
    /// `key` of `kind` named; its bytes made and queued only if new.
    fn resource(&mut self, kind: Kind, key: u64, make: impl FnOnce(&mut W)) {
        self.named.push((kind, key));
        if self.sent.insert((kind, key), None).is_none() {
            let mut w = W::default();
            make(&mut w);
            self.new.push(Resource { kind, key, bytes: w.0 });
        }
        self.out.u64(key);
    }

    fn list(&mut self, l: &DrawList) {
        self.out.len(l.fields.len());
        for f in &l.fields {
            self.resource(Kind::Field, f.key, |w| {
                w.u32(f.width);
                w.u32(f.height);
                w.0.extend_from_slice(&f.data);
            });
        }
        self.out.len(l.groups.len());
        for g in &l.groups {
            self.out.u64(g.key);
            self.list(&g.list);
            self.out.f4(g.bounds);
            self.out.f32(g.sigma);
            self.out.u8(g.live as u8);
            self.out.len(g.passes.len());
            for s in &g.passes {
                self.shader(s);
            }
        }
        self.out.len(l.breaks.len());
        for b in &l.breaks {
            for n in [b.rects, b.paths, b.images, b.shaders, b.emitters, b.texts] {
                self.out.len(n);
            }
        }
        self.out.pods(&l.rects);
        self.out.len(l.paths.len());
        for p in &l.paths {
            self.path(p);
        }
        self.out.len(l.images.len());
        for i in &l.images {
            self.image(i);
        }
        self.out.len(l.shaders.len());
        for s in &l.shaders {
            self.shader(s);
        }
        self.out.len(l.texts.len());
        for t in &l.texts {
            self.text(t);
        }
        self.out.len(l.emitters.len());
        for e in &l.emitters {
            self.emitter(e);
        }
        self.out.len(l.over.len());
        for (rank, b) in &l.over {
            self.out.u8(*rank);
            self.out.f4(*b);
        }
        for kind in &l.paint {
            self.out.pods(kind);
        }
    }

    fn path(&mut self, p: &Path) {
        self.out.u64(p.key);
        let m = &p.mesh;
        let key = hash_bytes(bytemuck::cast_slice(&m.vertices)) ^ hash_bytes(bytemuck::cast_slice(&m.indices)).rotate_left(1);
        self.resource(Kind::Mesh, key, |w| {
            w.pods(&m.vertices);
            w.pods(&m.indices);
            w.f4(m.bounds);
        });
        self.out.f2(p.origin);
        self.out.f4(p.color);
        match &p.gradient {
            None => self.out.u8(0),
            Some(g) => {
                self.out.u8(1);
                self.out.u8(match g.kind {
                    GradientKind::Linear => 0,
                    GradientKind::Radial => 1,
                    GradientKind::Conic => 2,
                });
                self.out.u8(match g.spread {
                    Spread::Pad => 0,
                    Spread::Repeat => 1,
                    Spread::Reflect => 2,
                });
                g.matrix.iter().chain(&g.params).for_each(|x| self.out.f32(*x));
                self.out.len(g.stops.len());
                for (at, c) in &g.stops {
                    self.out.f32(*at);
                    self.out.f4(*c);
                }
            }
        }
        self.out.f32(p.alpha);
        self.out.f4(p.clip);
        self.out.f4(p.fade);
        self.out.m4(p.transform);
    }

    fn image(&mut self, i: &Image) {
        // Empty pixels: a picture the renderer already holds by its key
        // (a blurred group's, a client's buffer).
        if i.pixels.is_empty() {
            self.out.u8(0);
            self.out.u64(i.key);
        } else {
            self.out.u8(1);
            self.resource(Kind::Pixels, i.key, |w| {
                w.0.reserve_exact(8 + i.pixels.len());
                w.u32(i.width);
                w.u32(i.height);
                w.0.extend_from_slice(&i.pixels);
            });
        }
        self.out.u32(i.width);
        self.out.u32(i.height);
        self.out.f2(i.origin);
        self.out.f2(i.size);
        self.out.f4(i.uv);
        self.out.f32(i.radius);
        self.out.f32(i.alpha);
        self.out.f4(i.clip);
        self.out.f4(i.fade);
        self.out.m4(i.transform);
        i.filter.iter().for_each(|x| self.out.f32(*x));
        // 1: a mask as before 0.1.31 (its texture over the image as the
        // image's own); 2: with its own part and ramp.
        match i.mask {
            Some(m) if m.uv.is_none() && m.full_at == 1.0 => {
                self.out.u8(1);
                self.out.u64(m.key);
            }
            Some(m) => {
                self.out.u8(2);
                self.out.u64(m.key);
                self.out.f4(m.uv.unwrap_or(i.uv));
                self.out.f32(m.full_at);
            }
            None => self.out.u8(0),
        }
        self.out.u8(i.blend);
    }

    fn source(&mut self, s: &Arc<String>) {
        let key = hash(s.as_str());
        self.resource(Kind::Source, key, |w| w.str(s));
    }

    fn shader(&mut self, s: &Shader) {
        self.source(&s.source);
        self.out.u64(s.key);
        self.out.f2(s.origin);
        self.out.f2(s.size);
        self.out.f32(s.scale);
        self.out.f32(s.time);
        self.out.f32(s.alpha);
        self.out.f4(s.clip);
        self.out.f4(s.fade);
        self.out.pods(&s.values);
        self.out.m4(s.transform);
        self.out.f4(s.pointer);
        match s.backdrop {
            Some((k, r)) => {
                self.out.u8(1);
                self.out.u64(k);
                self.out.f4(r);
            }
            None => self.out.u8(0),
        }
        match &s.sim {
            Some(m) => {
                self.out.u8(1);
                self.out.u64(m.key);
                self.source(&m.source);
                self.out.u64(m.source_key);
                self.out.u32(m.grid[0]);
                self.out.u32(m.grid[1]);
                self.out.u32(m.agents);
                self.out.u64(m.steps);
                self.out.f32(m.dt);
                self.out.f32(m.agent_size);
                self.out.f4(m.agent_color);
                self.out.u32(m.agent_mode);
            }
            None => self.out.u8(0),
        }
        self.out.u64(s.node);
    }

    fn emitter(&mut self, e: &Emitter) {
        self.out.u64(e.key);
        self.out.u64(e.generation);
        let key = hash_bytes(bytemuck::cast_slice(&e.births));
        self.resource(Kind::Births, key, |w| w.pods(&e.births));
        self.out.pods(std::slice::from_ref(&e.params));
        match e.parent {
            Some(p) => {
                self.out.u8(1);
                self.out.u64(p);
            }
            None => self.out.u8(0),
        }
        match &e.sprite {
            Some(s) => {
                self.out.u8(1);
                self.resource(Kind::Pixels, s.key, |w| {
                    w.u32(s.width);
                    w.u32(s.height);
                    w.0.extend_from_slice(&s.pixels);
                });
            }
            None => self.out.u8(0),
        }
    }

    fn text(&mut self, t: &Text) {
        let mut w = W::default();
        buffer(&mut w, &t.buffer);
        self.out.len(w.0.len());
        self.out.0.extend_from_slice(&w.0);
        self.out.f2(t.origin);
        self.out.f32(t.scale);
        self.out.f4(t.color);
        self.out.f4(t.clip);
    }
}

fn buffer(w: &mut W, b: &ct::Buffer) {
    let m = b.metrics();
    w.f32(m.font_size);
    w.f32(m.line_height);
    let (width, height) = b.size();
    w.opt_f32(width);
    w.opt_f32(height);
    w.u8(match b.wrap() {
        ct::Wrap::None => 0,
        ct::Wrap::Glyph => 1,
        ct::Wrap::Word => 2,
        ct::Wrap::WordOrGlyph => 3,
    });
    let limit = |w: &mut W, l: ct::EllipsizeHeightLimit| match l {
        ct::EllipsizeHeightLimit::Lines(n) => {
            w.u8(0);
            w.len(n);
        }
        ct::EllipsizeHeightLimit::Height(h) => {
            w.u8(1);
            w.f32(h);
        }
    };
    match b.ellipsize() {
        ct::Ellipsize::None => w.u8(0),
        ct::Ellipsize::Start(l) => {
            w.u8(1);
            limit(w, l);
        }
        ct::Ellipsize::Middle(l) => {
            w.u8(2);
            limit(w, l);
        }
        ct::Ellipsize::End(l) => {
            w.u8(3);
            limit(w, l);
        }
    }
    w.u8(matches!(b.hinting(), ct::Hinting::Enabled) as u8);
    w.opt_f32(b.monospace_width());
    w.u32(b.tab_width().into());
    let s = b.scroll();
    w.len(s.line);
    w.f32(s.vertical);
    w.f32(s.horizontal);
    w.len(b.lines.len());
    for line in &b.lines {
        w.str(line.text());
        w.u8(match line.ending() {
            ct::LineEnding::Lf => 0,
            ct::LineEnding::CrLf => 1,
            ct::LineEnding::Cr => 2,
            ct::LineEnding::LfCr => 3,
            ct::LineEnding::None => 4,
        });
        w.u8(match line.align() {
            None => 0,
            Some(ct::Align::Left) => 1,
            Some(ct::Align::Right) => 2,
            Some(ct::Align::Center) => 3,
            Some(ct::Align::Justified) => 4,
            Some(ct::Align::End) => 5,
        });
        let list = line.attrs_list();
        attrs(w, &ct::AttrsOwned::new(&list.defaults()));
        let spans = list.spans();
        w.len(spans.len());
        for (range, a) in spans {
            w.len(range.start);
            w.len(range.end);
            attrs(w, a);
        }
    }
}

const STRETCHES: [ct::Stretch; 9] = [
    ct::Stretch::UltraCondensed,
    ct::Stretch::ExtraCondensed,
    ct::Stretch::Condensed,
    ct::Stretch::SemiCondensed,
    ct::Stretch::Normal,
    ct::Stretch::SemiExpanded,
    ct::Stretch::Expanded,
    ct::Stretch::ExtraExpanded,
    ct::Stretch::UltraExpanded,
];

fn opt_color(w: &mut W, c: Option<ct::Color>) {
    match c {
        Some(c) => {
            w.u8(1);
            w.u32(c.0);
        }
        None => w.u8(0),
    }
}

fn attrs(w: &mut W, a: &ct::AttrsOwned) {
    opt_color(w, a.color_opt);
    match &a.family_owned {
        ct::FamilyOwned::Name(n) => {
            w.u8(0);
            w.str(n);
        }
        ct::FamilyOwned::Serif => w.u8(1),
        ct::FamilyOwned::SansSerif => w.u8(2),
        ct::FamilyOwned::Cursive => w.u8(3),
        ct::FamilyOwned::Fantasy => w.u8(4),
        ct::FamilyOwned::Monospace => w.u8(5),
    }
    w.u8(STRETCHES.iter().position(|s| *s == a.stretch).unwrap_or(4) as u8);
    w.u8(match a.style {
        ct::Style::Normal => 0,
        ct::Style::Italic => 1,
        ct::Style::Oblique => 2,
    });
    w.u32(a.weight.0.into());
    w.u64(a.metadata as u64);
    w.u32(a.cache_key_flags.bits());
    match a.metrics_opt {
        Some(m) => {
            w.u8(1);
            let m: ct::Metrics = m.into();
            w.f32(m.font_size);
            w.f32(m.line_height);
        }
        None => w.u8(0),
    }
    w.opt_f32(a.letter_spacing_opt.map(|l| l.0));
    w.len(a.font_features.features.len());
    for f in &a.font_features.features {
        w.0.extend_from_slice(f.tag.as_bytes());
        w.u32(f.value);
    }
    let d = &a.text_decoration;
    w.u8(match d.underline {
        ct::UnderlineStyle::None => 0,
        ct::UnderlineStyle::Single => 1,
        ct::UnderlineStyle::Double => 2,
    });
    opt_color(w, d.underline_color_opt);
    w.u8(d.strikethrough as u8);
    opt_color(w, d.strikethrough_color_opt);
    w.u8(d.overline as u8);
    opt_color(w, d.overline_color_opt);
}

// Reading.

struct R<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> R<'a> {
    fn new(b: &'a [u8]) -> R<'a> {
        R { b, at: 0 }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.at.checked_add(n).filter(|e| *e <= self.b.len()).ok_or("a list cut short")?;
        let s = &self.b[self.at..end];
        self.at = end;
        Ok(s)
    }
    fn rest(&mut self) -> &'a [u8] {
        let s = &self.b[self.at..];
        self.at = self.b.len();
        s
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().expect("four bytes")))
    }
    fn u64(&mut self) -> Result<u64, String> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().expect("eight bytes")))
    }
    fn f32(&mut self) -> Result<f32, String> {
        Ok(f32::from_le_bytes(self.take(4)?.try_into().expect("four bytes")))
    }
    fn len(&mut self) -> Result<usize, String> {
        Ok(self.u32()? as usize)
    }
    fn f2(&mut self) -> Result<[f32; 2], String> {
        Ok([self.f32()?, self.f32()?])
    }
    fn f4(&mut self) -> Result<[f32; 4], String> {
        Ok([self.f32()?, self.f32()?, self.f32()?, self.f32()?])
    }
    fn m4(&mut self) -> Result<[[f32; 4]; 4], String> {
        Ok([self.f4()?, self.f4()?, self.f4()?, self.f4()?])
    }
    fn str(&mut self) -> Result<String, String> {
        let n = self.len()?;
        String::from_utf8(self.take(n)?.to_vec()).map_err(|_| "a text not UTF-8".to_owned())
    }
    fn pods<T: bytemuck::Pod>(&mut self) -> Result<Vec<T>, String> {
        let n = self.len()?;
        let bytes = self.take(n.checked_mul(std::mem::size_of::<T>()).ok_or("a count too large")?)?;
        Ok(bytemuck::pod_collect_to_vec(bytes))
    }
    fn opt_f32(&mut self) -> Result<Option<f32>, String> {
        Ok(if self.u8()? == 1 { Some(self.f32()?) } else { None })
    }
}

struct Dec<'a, 'b> {
    r: R<'a>,
    d: &'b mut Decoder,
}

fn missing(kind: &str, key: u64) -> String {
    format!("a {kind} named before it was sent ({key:#x})")
}

impl Dec<'_, '_> {
    fn list(&mut self) -> Result<DrawList, String> {
        let mut l = DrawList::default();
        for _ in 0..self.r.len()? {
            let key = self.r.u64()?;
            let (width, height, data) = self.d.fields.get(&key).cloned().ok_or_else(|| missing("field", key))?;
            l.fields.push(Field { key, width, height, data });
        }
        for _ in 0..self.r.len()? {
            let key = self.r.u64()?;
            let list = self.list()?;
            let bounds = self.r.f4()?;
            let sigma = self.r.f32()?;
            let live = self.r.u8()? == 1;
            let passes = (0..self.r.len()?).map(|_| self.shader()).collect::<Result<_, _>>()?;
            l.groups.push(Group { key, list, bounds, sigma, passes, live });
        }
        for _ in 0..self.r.len()? {
            let mut n = [0usize; 6];
            for x in &mut n {
                *x = self.r.len()?;
            }
            l.breaks.push(Layer { rects: n[0], paths: n[1], images: n[2], shaders: n[3], emitters: n[4], texts: n[5] });
        }
        l.rects = self.r.pods::<Rect>()?;
        for _ in 0..self.r.len()? {
            let p = self.path()?;
            l.paths.push(p);
        }
        for _ in 0..self.r.len()? {
            let i = self.image()?;
            l.images.push(i);
        }
        for _ in 0..self.r.len()? {
            let s = self.shader()?;
            l.shaders.push(s);
        }
        for _ in 0..self.r.len()? {
            let t = self.text()?;
            l.texts.push(t);
        }
        for _ in 0..self.r.len()? {
            let e = self.emitter()?;
            l.emitters.push(e);
        }
        for _ in 0..self.r.len()? {
            let rank = self.r.u8()?;
            let bounds = self.r.f4()?;
            l.hold(rank, bounds)?;
        }
        for kind in &mut l.paint {
            *kind = self.r.pods()?;
        }
        Ok(l)
    }

    fn path(&mut self) -> Result<Path, String> {
        let key = self.r.u64()?;
        let mesh_key = self.r.u64()?;
        let mesh = self.d.meshes.get(&mesh_key).cloned().ok_or_else(|| missing("mesh", mesh_key))?;
        let origin = self.r.f2()?;
        let color = self.r.f4()?;
        let gradient = match self.r.u8()? {
            1 => {
                let kind = match self.r.u8()? {
                    0 => GradientKind::Linear,
                    1 => GradientKind::Radial,
                    _ => GradientKind::Conic,
                };
                let spread = match self.r.u8()? {
                    0 => Spread::Pad,
                    1 => Spread::Repeat,
                    _ => Spread::Reflect,
                };
                let mut matrix = [0.0; 6];
                let mut params = [0.0; 6];
                for x in matrix.iter_mut().chain(params.iter_mut()) {
                    *x = self.r.f32()?;
                }
                let stops = (0..self.r.len()?).map(|_| Ok((self.r.f32()?, self.r.f4()?))).collect::<Result<_, String>>()?;
                Some(Gradient { kind, spread, matrix, params, stops })
            }
            _ => None,
        };
        Ok(Path { key, mesh, origin, color, gradient, alpha: self.r.f32()?, clip: self.r.f4()?, fade: self.r.f4()?, transform: self.r.m4()? })
    }

    fn image(&mut self) -> Result<Image, String> {
        let carried = self.r.u8()? == 1;
        let key = self.r.u64()?;
        let pixels = if carried {
            self.d.pixels.get(&key).map(|p| p.2.clone()).ok_or_else(|| missing("picture", key))?
        } else {
            Arc::default()
        };
        let (width, height) = (self.r.u32()?, self.r.u32()?);
        let (origin, size, uv) = (self.r.f2()?, self.r.f2()?, self.r.f4()?);
        let (radius, alpha) = (self.r.f32()?, self.r.f32()?);
        let (clip, fade, transform) = (self.r.f4()?, self.r.f4()?, self.r.m4()?);
        let mut filter = [0.0; 8];
        for x in &mut filter {
            *x = self.r.f32()?;
        }
        let mask = match self.r.u8()? {
            1 => Some(crate::Mask::of(self.r.u64()?)),
            2 => {
                let key = self.r.u64()?;
                let (uv, full_at) = (self.r.f4()?, self.r.f32()?);
                Some(crate::Mask { key, uv: Some(uv), full_at })
            }
            _ => None,
        };
        let blend = self.r.u8()?;
        Ok(Image { key, pixels, width, height, origin, size, uv, radius, alpha, clip, fade, transform, filter, mask, blend })
    }

    fn source(&mut self) -> Result<Arc<String>, String> {
        let key = self.r.u64()?;
        self.d.sources.get(&key).cloned().ok_or_else(|| missing("shader source", key))
    }

    fn shader(&mut self) -> Result<Shader, String> {
        let source = self.source()?;
        let key = self.r.u64()?;
        let (origin, size) = (self.r.f2()?, self.r.f2()?);
        let (scale, time, alpha) = (self.r.f32()?, self.r.f32()?, self.r.f32()?);
        let (clip, fade) = (self.r.f4()?, self.r.f4()?);
        let values = self.r.pods()?;
        let transform = self.r.m4()?;
        let pointer = self.r.f4()?;
        let backdrop = if self.r.u8()? == 1 { Some((self.r.u64()?, self.r.f4()?)) } else { None };
        let sim = if self.r.u8()? == 1 {
            Some(Sim {
                key: self.r.u64()?,
                source: self.source()?,
                source_key: self.r.u64()?,
                grid: [self.r.u32()?, self.r.u32()?],
                agents: self.r.u32()?,
                steps: self.r.u64()?,
                dt: self.r.f32()?,
                agent_size: self.r.f32()?,
                agent_color: self.r.f4()?,
                agent_mode: self.r.u32()?,
            })
        } else {
            None
        };
        let node = self.r.u64()?;
        Ok(Shader { source, key, origin, size, scale, time, alpha, clip, fade, values, transform, pointer, backdrop, sim, node })
    }

    fn emitter(&mut self) -> Result<Emitter, String> {
        let key = self.r.u64()?;
        let generation = self.r.u64()?;
        let births_key = self.r.u64()?;
        let births = self.d.births.get(&births_key).cloned().ok_or_else(|| missing("births", births_key))?;
        let params: Vec<EmitterParams> = self.r.pods()?;
        let params = *params.first().ok_or("an emitter without its parameters")?;
        let parent = if self.r.u8()? == 1 { Some(self.r.u64()?) } else { None };
        let sprite = if self.r.u8()? == 1 {
            let key = self.r.u64()?;
            let (width, height, pixels) = self.d.pixels.get(&key).cloned().ok_or_else(|| missing("sprite", key))?;
            Some(Sprite { key, pixels, width, height })
        } else {
            None
        };
        Ok(Emitter { key, generation, births, params, parent, sprite })
    }

    fn text(&mut self) -> Result<Text, String> {
        let n = self.r.len()?;
        let bytes = self.r.take(n)?;
        let key = hash_bytes(bytes);
        let frame = self.d.frame;
        let buffer = match self.d.texts.get_mut(&key) {
            Some((b, seen)) => {
                *seen = frame;
                b.clone()
            }
            None => {
                let b = Arc::new(shape(&self.d.fonts, bytes)?);
                self.d.texts.insert(key, (b.clone(), frame));
                b
            }
        };
        Ok(Text { buffer, origin: self.r.f2()?, scale: self.r.f32()?, color: self.r.f4()?, clip: self.r.f4()? })
    }
}

fn opt_color_r(r: &mut R) -> Result<Option<ct::Color>, String> {
    Ok(if r.u8()? == 1 { Some(ct::Color(r.u32()?)) } else { None })
}

/// Attributes read back. Owned, then borrowed as `Attrs` where set.
fn attrs_r(r: &mut R) -> Result<ct::AttrsOwned, String> {
    let color_opt = opt_color_r(r)?;
    let family_owned = match r.u8()? {
        0 => ct::FamilyOwned::Name(r.str()?.into()),
        1 => ct::FamilyOwned::Serif,
        2 => ct::FamilyOwned::SansSerif,
        3 => ct::FamilyOwned::Cursive,
        4 => ct::FamilyOwned::Fantasy,
        _ => ct::FamilyOwned::Monospace,
    };
    let stretch = STRETCHES.get(r.u8()? as usize).copied().unwrap_or(ct::Stretch::Normal);
    let style = match r.u8()? {
        1 => ct::Style::Italic,
        2 => ct::Style::Oblique,
        _ => ct::Style::Normal,
    };
    let weight = ct::Weight(r.u32()? as u16);
    let metadata = r.u64()? as usize;
    let cache_key_flags = ct::CacheKeyFlags::from_bits_truncate(r.u32()?);
    let metrics_opt = if r.u8()? == 1 { Some(ct::Metrics::new(r.f32()?, r.f32()?).into()) } else { None };
    let letter_spacing_opt = r.opt_f32()?.map(ct::LetterSpacing);
    let mut font_features = ct::FontFeatures::new();
    for _ in 0..r.len()? {
        let tag: [u8; 4] = r.take(4)?.try_into().expect("four bytes");
        font_features.features.push(ct::Feature { tag: ct::FeatureTag::new(&tag), value: r.u32()? });
    }
    let underline = match r.u8()? {
        1 => ct::UnderlineStyle::Single,
        2 => ct::UnderlineStyle::Double,
        _ => ct::UnderlineStyle::None,
    };
    let text_decoration = ct::TextDecoration {
        underline,
        underline_color_opt: opt_color_r(r)?,
        strikethrough: r.u8()? == 1,
        strikethrough_color_opt: opt_color_r(r)?,
        overline: r.u8()? == 1,
        overline_color_opt: opt_color_r(r)?,
    };
    Ok(ct::AttrsOwned {
        color_opt,
        family_owned,
        stretch,
        style,
        weight,
        metadata,
        cache_key_flags,
        metrics_opt,
        letter_spacing_opt,
        font_features,
        text_decoration,
    })
}

/// A text's buffer made again from what it says, and shaped.
fn shape(fonts: &Fonts, bytes: &[u8]) -> Result<ct::Buffer, String> {
    let mut r = R::new(bytes);
    let metrics = ct::Metrics::new(r.f32()?, r.f32()?);
    let (width, height) = (r.opt_f32()?, r.opt_f32()?);
    let wrap = match r.u8()? {
        0 => ct::Wrap::None,
        1 => ct::Wrap::Glyph,
        2 => ct::Wrap::Word,
        _ => ct::Wrap::WordOrGlyph,
    };
    let limit = |r: &mut R| -> Result<ct::EllipsizeHeightLimit, String> {
        Ok(if r.u8()? == 0 { ct::EllipsizeHeightLimit::Lines(r.len()?) } else { ct::EllipsizeHeightLimit::Height(r.f32()?) })
    };
    let ellipsize = match r.u8()? {
        1 => ct::Ellipsize::Start(limit(&mut r)?),
        2 => ct::Ellipsize::Middle(limit(&mut r)?),
        3 => ct::Ellipsize::End(limit(&mut r)?),
        _ => ct::Ellipsize::None,
    };
    let hinting = if r.u8()? == 1 { ct::Hinting::Enabled } else { ct::Hinting::Disabled };
    let monospace = r.opt_f32()?;
    let tab = r.u32()? as u16;
    let scroll = ct::Scroll { line: r.len()?, vertical: r.f32()?, horizontal: r.f32()? };
    let mut lines = Vec::new();
    for _ in 0..r.len()? {
        let text = r.str()?;
        let ending = match r.u8()? {
            1 => ct::LineEnding::CrLf,
            2 => ct::LineEnding::Cr,
            3 => ct::LineEnding::LfCr,
            4 => ct::LineEnding::None,
            _ => ct::LineEnding::Lf,
        };
        let align = match r.u8()? {
            1 => Some(ct::Align::Left),
            2 => Some(ct::Align::Right),
            3 => Some(ct::Align::Center),
            4 => Some(ct::Align::Justified),
            5 => Some(ct::Align::End),
            _ => None,
        };
        let defaults = attrs_r(&mut r)?;
        let mut list = ct::AttrsList::new(&defaults.as_attrs());
        for _ in 0..r.len()? {
            let (start, end) = (r.len()?, r.len()?);
            let a = attrs_r(&mut r)?;
            list.add_span(start..end, &a.as_attrs());
        }
        let mut line = ct::BufferLine::new(text, ending, list, ct::Shaping::Advanced);
        line.set_align(align);
        lines.push(line);
    }
    let mut fs = fonts.lock().map_err(|_| "the fonts' lock is poisoned")?;
    let mut b = ct::Buffer::new(&mut fs, metrics);
    b.lines = lines;
    b.set_wrap(wrap);
    b.set_ellipsize(ellipsize);
    b.set_hinting(hinting);
    b.set_monospace_width(monospace);
    b.set_tab_width(tab);
    b.set_size(width, height);
    b.set_scroll(scroll);
    b.shape_until_scroll(&mut fs, false);
    Ok(b)
}
