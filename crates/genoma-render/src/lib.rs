//! Genoma's renderer.
//!
//! One `wgpu` device for the whole process, on the compositor's GPU, and every
//! surface drawn through it (PRD §5.1). Shapes are distance fields evaluated in
//! the fragment shader: the CPU sends a rectangle's parameters, never its
//! outline (PRD §5.2).
//!
//! The device lives on a render thread of its own (PRD §4). The main thread
//! builds a [`DrawList`] for a surface and hands it over; the render thread
//! draws it and presents. Nothing flows back but the adapter's description.

use std::{
    collections::{HashMap, VecDeque},
    ffi::c_void,
    ptr::NonNull,
    sync::{Arc, Mutex, mpsc},
    thread,
};

pub use glyphon::cosmic_text;
use raw_window_handle::{
    RawDisplayHandle, RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle,
};

mod blur;
pub mod external;
mod gpu;
mod encode;
mod formats;
mod frost;
mod icc;
mod image;
mod lift;
pub mod path;
pub mod wire;
mod write;
pub mod particles;
mod recolour;
mod rect;
pub mod shader;
pub mod sim;

pub use particles::{Emitter, EmitterParams};
pub use path::{Gradient, GradientKind, Path, PathVertex, Spread};
pub use rect::Rect;
pub use encode::{Colour, Encoding, Transfer, pq};
pub use icc::Profile;
pub use shader::Shader;
pub use image::resident;

/// Fonts, shared by the main thread (which shapes text to lay it out) and the
/// render thread (which rasterises the glyphs). Shaping and drawing never run
/// for long, so they rarely wait on each other.
pub type Fonts = Arc<Mutex<cosmic_text::FontSystem>>;

#[derive(Debug)]
pub enum Error {
    NoAdapter,
    Device(wgpu::RequestDeviceError),
    Surface(wgpu::CreateSurfaceError),
    NoAlpha,
    Thread,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NoAdapter => write!(f, "no Vulkan adapter"),
            Error::Device(e) => write!(f, "device: {e}"),
            Error::Surface(e) => write!(f, "surface: {e}"),
            Error::NoAlpha => write!(f, "the surface offers no premultiplied alpha"),
            Error::Thread => write!(f, "the render thread is gone"),
        }
    }
}

impl std::error::Error for Error {}

/// One run of shaped text, already laid out by the main thread.
#[derive(Clone)]
pub struct Text {
    pub buffer: Arc<cosmic_text::Buffer>,
    /// Top-left corner, physical pixels.
    pub origin: [f32; 2],
    /// Logical to physical: the buffer is shaped in logical units and drawn
    /// at this scale, so glyphs are rasterised at the size they are seen.
    pub scale: f32,
    /// Straight sRGB-encoded RGBA, as everything else.
    pub color: [f32; 4],
    /// Drawn only inside this rectangle, physical pixels: x0, y0, x1, y1.
    pub clip: [f32; 4],
}

/// A rasterised image, premultiplied RGBA at its physical size. The render
/// thread keeps one texture per `key`; the pixels travel with every list but
/// are uploaded only the first time a key is seen.
#[derive(Clone)]
pub struct Image {
    pub key: u64,
    pub pixels: Arc<Vec<u8>>,
    pub width: u32,
    pub height: u32,
    /// Top-left corner, physical pixels, on whole pixels.
    pub origin: [f32; 2],
    /// The size it is drawn at, physical pixels: the texture's, or smaller
    /// for a part of it (`uv`).
    pub size: [f32; 2],
    /// The part of the texture drawn, 0…1: u0, v0, u1, v1.
    pub uv: [f32; 4],
    /// Corners rounded as it is drawn, physical pixels: the texture keeps
    /// square ones, so one decode serves every width it is shown at.
    pub radius: f32,
    /// Multiplies the image's own alpha: a subtree fading in.
    pub alpha: f32,
    /// Drawn only inside this rectangle, physical pixels: x0, y0, x1, y1.
    pub clip: [f32; 4],
    /// Faded toward a clip's foot, as a rect's (see [`Rect::fade`]).
    pub fade: [f32; 4],
    /// Depth, as a rect's (see [`Rect::transform`]).
    pub transform: [[f32; 4]; 4],
    /// Saturation, contrast, brightness (1 each changes nothing), grain
    /// (0 none: each pixel lightened or darkened by up to half of it, a
    /// frost's defence against banding), then a tint's red, green, blue and
    /// strength (0 none): see [`Image::NO_FILTER`].
    pub filter: [f32; 8],
    /// Another texture (a group's, or a picture's) laid over the same
    /// rectangle whose alpha this one's is multiplied by: a mask. `None`
    /// draws it whole. With [`Image::OVERLAY`], what is under instead.
    pub mask: Option<Mask>,
    /// How it meets what is under: 0 normal, 1 multiply, 2 screen, 3 add,
    /// 4 overlay (against `mask`, which then holds what is under).
    pub blend: u8,
}

/// A mask over an image (see [`Image::mask`]): the texture of `key`, the
/// part of it `uv` says laid over the image's rectangle (`None`: the same
/// part as the image's own `uv`, for a texture of the image's size), and
/// the mask's alpha at which the image is whole (`full_at`, 1: the alpha
/// multiplies; less: a ramp reaching whole there, so a mask only faintly
/// there still lets the image through all).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mask {
    pub key: u64,
    pub uv: Option<[f32; 4]>,
    pub full_at: f32,
}

impl Mask {
    /// The texture of `key`, over the image as its own picture is: its
    /// alpha multiplying.
    pub fn of(key: u64) -> Mask {
        Mask { key, uv: None, full_at: 1.0 }
    }
}

impl std::hash::Hash for Mask {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        self.key.hash(h);
        self.uv.map(|u| u.map(f32::to_bits)).hash(h);
        self.full_at.to_bits().hash(h);
    }
}

impl Image {
    /// The picture as it is.
    pub const NO_FILTER: [f32; 8] = [1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0];
    pub const OVERLAY: u8 = 4;
    /// Its alpha means nothing: drawn as if it were 1 everywhere.
    pub const OPAQUE: u8 = 5;
}

/// What one surface shows, in layers drawn one after the other. Inside a
/// layer every rect is drawn, then every image, every shader node, the
/// particles and every text: one draw call per kind. A shape that comes
/// later in the tree than something of a later kind it overlaps starts a
/// new layer, so it lies over it (a scrim over a picture); shapes that do
/// not overlap stay batched whatever their order. What is raised over all
/// of it (a list a dropdown opened) is a layer of its own, last.
/// The outline of a text or a path as a distance field, for a shape to be
/// combined with (`combine_with` naming it): one byte a pixel, read as
/// coverage is, 0.5 on the edge, 1 inside and 0 outside at the spread the
/// shape's entry gives, physical pixels.
#[derive(Clone)]
pub struct Field {
    /// What the pixels show: the same key is the same field.
    pub key: u64,
    pub width: u32,
    pub height: u32,
    pub data: Arc<Vec<u8>>,
}

#[derive(Clone, Default)]
pub struct DrawList {
    /// The distance fields its rects' shapes read, by place (a shape's entry
    /// names its field by index here).
    pub fields: Vec<Field>,
    /// Subtrees drawn blurred (see [`Group`]), inner ones first: each is
    /// drawn into a texture of its own and shows in this list as an image
    /// of its key.
    pub groups: Vec<Group>,
    /// Where each layer but the last ends.
    pub breaks: Vec<Layer>,
    pub rects: Vec<Rect>,
    /// Vector outlines, drawn over a layer's rects and under its images.
    pub paths: Vec<Path>,
    pub images: Vec<Image>,
    pub shaders: Vec<Shader>,
    pub texts: Vec<Text>,
    pub emitters: Vec<Emitter>,
    /// What the current layer holds that is drawn over its rects: the kind's
    /// rank and its bounds, physical pixels.
    over: Vec<(u8, [f32; 4])>,
    /// What those of each rank span together: an item clear of it all, as a
    /// list's next row is, is not held against each of them.
    span: [Option<[f32; 4]>; 6],
    /// Where each item can leave paint, physical pixels, x0, y0, x1, y1, by
    /// kind as `order`'s ranks: what a frame that redraws only what changed
    /// has to clear and draw again (see [`DrawList::damage`]).
    paint: [Vec<[f32; 4]>; 6],
    /// How the target stands, as wl_output's transform numbers it (0
    /// normal; 1, 2, 3 turned 90, 180, 270 degrees counter-clockwise; 4 to
    /// 7 the same, flipped first): the list is composed upright, at
    /// [`upright`] of the target's size, and drawn onto it turned so. A
    /// screen standing on its side.
    pub turn: u8,
    /// The part of it shown, over the whole target: x0, y0, x1, y1, as
    /// fractions of its size. None, the usual: all of it. A screen zoomed
    /// in: the list is drawn as ever, at its own size, and this much of it
    /// grown to fill the target.
    pub part: Option<[f32; 4]>,
    /// With `part`, pictures drawn over it on the target itself, at their
    /// own size, in the upright target's pixels: what is not grown with the
    /// rest, a compositor's pointer drawn sharp. Nothing without a part.
    pub above: Vec<Image>,
    /// The whole frame's colours changed, everything on it (and `above`
    /// it) alike. None, the usual: as drawn. A compositor's colour filter.
    pub recolour: Option<Recolour>,
}

/// How a whole frame's colours are changed ([`DrawList::recolour`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Recolour {
    /// Linear RGB to linear RGB, by rows, applied to a column.
    pub matrix: [[f32; 3]; 3],
    /// What the matrix leaves then inverted, as it is encoded: white is
    /// black, and the greys between look as far apart as they did.
    pub inverted: bool,
}

/// The size a list is composed at for a target of `size` pixels turned by
/// `turn` (see [`DrawList::turn`]): its sides swapped a quarter turn.
pub fn upright(turn: u8, size: [u32; 2]) -> [u32; 2] {
    if turn % 2 == 1 { [size[1], size[0]] } else { size }
}

/// The matrix (by rows, applied to a column: see [`Rect::transform`])
/// taking a point of an upright picture `size` large to where it lands on
/// a target turned by `turn`: wl_output's transforms, counter-clockwise,
/// flipped (left for right) before turning for 4 to 7.
pub fn turn_matrix(turn: u8, size: [f32; 2]) -> [[f32; 4]; 4] {
    let [w, h] = size;
    // Flipped first: x to w − x.
    let flip: [[f32; 3]; 2] = if turn >= 4 { [[-1.0, 0.0, w], [0.0, 1.0, 0.0]] } else { [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] };
    // Then turned counter-clockwise: (x, y) to (y, w − x), (w − x, h − y)
    // or (h − y, x) for a quarter, a half and three quarters.
    let turned: [[f32; 3]; 2] = match turn % 4 {
        1 => [[0.0, 1.0, 0.0], [-1.0, 0.0, w]],
        2 => [[-1.0, 0.0, w], [0.0, -1.0, h]],
        3 => [[0.0, -1.0, h], [1.0, 0.0, 0.0]],
        _ => [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
    };
    // turned · flip, both affine.
    let mut m = Rect::IDENTITY;
    for r in 0..2 {
        m[r][0] = turned[r][0] * flip[0][0] + turned[r][1] * flip[1][0];
        m[r][1] = turned[r][0] * flip[0][1] + turned[r][1] * flip[1][1];
        m[r][3] = turned[r][0] * flip[0][2] + turned[r][1] * flip[1][2] + turned[r][2];
    }
    m
}

/// A subtree drawn blurred: its own list drawn into a texture over
/// `bounds`, blurred over `sigma`, and shown where it was as the image whose
/// key is `key`. The key is the list's fingerprint with the blur's: the same
/// key is the same picture, so one at rest is never drawn or blurred again.
#[derive(Clone)]
pub struct Group {
    pub key: u64,
    pub list: DrawList,
    /// x0, y0, x1, y1, physical pixels, whole: what the texture covers.
    pub bounds: [f32; 4],
    /// The Gaussian's standard deviation, physical pixels.
    pub sigma: f32,
    /// Post-processing, in order: each pass a shader node drawn over its own
    /// box in the texture (origin and clip measured from the bounds'
    /// corner), its `g_backdrop` reading what the passes before it left,
    /// the subtree as drawn for the first. Outside a pass's box what was
    /// there stays. The renderer names the texture read: a pass's
    /// `backdrop` brings only where it lies from the pass's corner.
    pub passes: Vec<Shader>,
    /// Frosted glass: what is under it is not listed but read from the
    /// surface itself, at the point its image is drawn, over `bounds`, and
    /// blurred there (`list` is empty, `passes` none). Its key names the
    /// glass, not what it shows: the frost is made again only when what is
    /// drawn under it changed, which the frame's damage says.
    pub live: bool,
}

impl Group {
    /// Its list as its texture takes it: the bounds' corner at the
    /// texture's.
    pub(crate) fn list_for_texture(&self, x0: f32, y0: f32) -> DrawList {
        self.list.clone().shifted(x0, y0)
    }
}

/// What changed between two frames of one surface.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Damage {
    /// Nothing at all.
    None,
    /// Only inside these rectangles.
    Within(Rects),
    /// Too much, or the layers themselves: the whole surface.
    Whole,
}

impl Damage {
    /// What either changed.
    pub(crate) fn and(self, other: Damage) -> Damage {
        match (self, other) {
            (Damage::None, d) | (d, Damage::None) => d,
            (Damage::Within(mut a), Damage::Within(b)) => {
                for r in b.as_slice() {
                    a.add(*r);
                }
                Damage::Within(a)
            }
            _ => Damage::Whole,
        }
    }
}

/// What changed from one picture of somebody's to the next under another
/// key (`Renderer::changed`).
pub(crate) struct Change {
    pub(crate) before: u64,
    /// The pictures' size, both.
    pub(crate) size: [u32; 2],
    /// Where they differ, in their own pixels; none, nowhere.
    pub(crate) rects: Option<Rects>,
}

/// The last changes told, so a client's next picture is drawn again where
/// it changed and not wherever it lies. One forgotten is a whole picture.
#[derive(Default)]
pub(crate) struct News {
    of: std::collections::HashMap<u64, Change>,
    order: std::collections::VecDeque<u64>,
}

impl News {
    const MOST: usize = 2048;
    /// How many pictures back it looks: as many as may come between two
    /// frames that show them.
    const BACK: usize = 64;

    pub(crate) fn tell(&mut self, key: u64, change: Change) {
        if self.of.insert(key, change).is_none() {
            self.order.push_back(key);
        }
        if self.order.len() > News::MOST
            && let Some(old) = self.order.pop_front()
        {
            self.of.remove(&old);
        }
    }

    /// What changed from the picture `old` to `new`, however many came
    /// between; `None` when it is not known.
    fn between(&self, old: u64, new: u64) -> Option<([u32; 2], Option<Rects>)> {
        let first = self.of.get(&new)?;
        let (mut at, mut rects) = (new, None::<Rects>);
        for _ in 0..News::BACK {
            let c = self.of.get(&at)?;
            if c.size != first.size {
                return None;
            }
            for r in c.rects.iter().flat_map(|r| r.as_slice()) {
                match &mut rects {
                    Some(all) => all.add(*r),
                    None => rects = Some(Rects::one(*r)),
                }
            }
            at = c.before;
            if at == old {
                return Some((first.size, rects));
            }
        }
        None
    }

    /// Where an image differs from the one before it when all that changed
    /// is its picture, or the one it is cut to, and how is known: boxes on
    /// the surface.
    fn parts(&self, now: &Image, painted: [f32; 4], before: &Image) -> Option<Vec<[f32; 4]>> {
        if !same_image_but_its_pictures(now, before) {
            return None;
        }
        let mut out = Vec::new();
        if now.key != before.key {
            self.parts_of(now.key, before.key, now.uv, now, painted, &mut out)?;
        }
        if let (Some(m), Some(b)) = (now.mask, before.mask)
            && m.key != b.key
        {
            self.parts_of(m.key, b.key, m.uv.unwrap_or(now.uv), now, painted, &mut out)?;
        }
        Some(out)
    }

    /// Where the pictures of two keys differ, `uv` of them laid over `on`.
    fn parts_of(&self, new: u64, old: u64, uv: [f32; 4], on: &Image, painted: [f32; 4], out: &mut Vec<[f32; 4]>) -> Option<()> {
        let ([w, h], rects) = self.between(old, new)?;
        let (w, h) = (w as f32, h as f32);
        let [u0, v0, u1, v1] = uv;
        // Its pixels to one of the surface's.
        let (px, py) = ((u1 - u0) * w / on.size[0], (v1 - v0) * h / on.size[1]);
        if !(px.is_finite() && py.is_finite()) || px <= 0.0 || py <= 0.0 {
            return None;
        }
        // A pixel is mixed with its neighbours where it is not drawn one to
        // one: as far as theirs reach, and one for the rounding.
        let (mx, my) = (2.0 + 1.5 / px, 2.0 + 1.5 / py);
        let x = |v: u32| on.origin[0] + (v as f32 - u0 * w) / px;
        let y = |v: u32| on.origin[1] + (v as f32 - v0 * h) / py;
        for r in rects.iter().flat_map(|r| r.as_slice()) {
            let b = [(x(r[0]) - mx).max(painted[0]), (y(r[1]) - my).max(painted[1]), (x(r[0] + r[2]) + mx).min(painted[2]), (y(r[1] + r[3]) + my).min(painted[3])];
            if b[0] < b[2] && b[1] < b[3] {
                out.push(landed(b, &on.transform));
            }
        }
        Some(())
    }
}

/// What changed between two frames: the damage, and where each change is
/// with the layer it is in, which says what lies over it.
pub(crate) struct Changes {
    pub(crate) damage: Damage,
    /// Empty when the damage is the whole surface.
    pub(crate) at: Vec<(usize, [u32; 4])>,
}

impl Changes {
    pub(crate) const WHOLE: Changes = Changes { damage: Damage::Whole, at: Vec::new() };
}

/// A few rectangles, whole physical pixels (x, y, width, height): changes
/// far apart stay apart, so two corners moving are not the whole surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rects {
    n: u8,
    r: [[u32; 4]; Rects::MOST],
}

impl Rects {
    const MOST: usize = 8;
    /// Closer than this, two rectangles are drawn as one: each more is the
    /// layers it meets drawn again.
    const NEAR: u32 = 48;

    pub fn one(r: [u32; 4]) -> Rects {
        let mut out = Rects { n: 0, r: [[0; 4]; Rects::MOST] };
        out.add(r);
        out
    }

    /// All of them, as few as are kept; none when there is none.
    pub fn of(rects: impl IntoIterator<Item = [u32; 4]>) -> Option<Rects> {
        let mut out = Rects { n: 0, r: [[0; 4]; Rects::MOST] };
        for r in rects {
            out.add(r);
        }
        (out.n > 0).then_some(out)
    }

    pub fn as_slice(&self) -> &[[u32; 4]] {
        &self.r[..self.n as usize]
    }

    /// The one rectangle around them all.
    pub fn bounds(&self) -> [u32; 4] {
        self.as_slice().iter().copied().reduce(union).unwrap_or([0; 4])
    }

    /// Their pixels, counted once each where they are apart.
    pub fn area(&self) -> u64 {
        self.as_slice().iter().map(|r| u64::from(r[2]) * u64::from(r[3])).sum()
    }

    /// Whether one of them meets an area (x0, y0, x1, y1).
    pub fn meets(&self, b: [f32; 4]) -> bool {
        self.as_slice().iter().any(|w| (w[0] as f32) < b[2] && b[0] < (w[0] + w[2]) as f32 && (w[1] as f32) < b[3] && b[1] < (w[1] + w[3]) as f32)
    }

    /// Whether one of them holds all of `r`.
    pub fn covers(&self, r: [u32; 4]) -> bool {
        self.as_slice().iter().any(|w| w[0] <= r[0] && w[1] <= r[1] && w[0] + w[2] >= r[0] + r[2] && w[1] + w[3] >= r[1] + r[3])
    }

    /// `r` added: joined with any it touches or nearly does; with the one
    /// whose union grows least, when there are as many as are kept.
    pub fn add(&mut self, r: [u32; 4]) {
        if r[2] == 0 || r[3] == 0 {
            return;
        }
        let mut r = r;
        loop {
            match self.as_slice().iter().position(|w| near(*w, r)) {
                Some(i) => {
                    r = union(self.r[i], r);
                    self.remove(i);
                }
                None if self.n as usize == Rects::MOST => {
                    let grows = |w: &[u32; 4]| {
                        let u = union(*w, r);
                        u64::from(u[2]) * u64::from(u[3]) - u64::from(w[2]) * u64::from(w[3])
                    };
                    let i = (0..self.n as usize).min_by_key(|i| grows(&self.r[*i])).expect("full");
                    r = union(self.r[i], r);
                    self.remove(i);
                }
                None => break,
            }
        }
        self.r[self.n as usize] = r;
        self.n += 1;
    }

    fn remove(&mut self, i: usize) {
        let n = self.n as usize;
        self.r.copy_within(i + 1..n, i);
        self.n -= 1;
    }
}

fn union(a: [u32; 4], b: [u32; 4]) -> [u32; 4] {
    let (x0, y0) = (a[0].min(b[0]), a[1].min(b[1]));
    let (x1, y1) = ((a[0] + a[2]).max(b[0] + b[2]), (a[1] + a[3]).max(b[1] + b[3]));
    [x0, y0, x1 - x0, y1 - y0]
}

fn near(a: [u32; 4], b: [u32; 4]) -> bool {
    let n = Rects::NEAR;
    a[0] <= b[0] + b[2] + n && b[0] <= a[0] + a[2] + n && a[1] <= b[1] + b[3] + n && b[1] <= a[1] + a[3] + n
}

/// A surface the render thread knows, named by the main thread.
pub type SurfaceId = u32;

/// How many of each kind there are up to a layer's end.
#[derive(Clone, Copy, Debug, Default)]
pub struct Layer {
    pub rects: usize,
    pub paths: usize,
    pub images: usize,
    pub shaders: usize,
    pub emitters: usize,
    pub texts: usize,
}

impl Layer {
    fn total(&self) -> usize {
        self.rects + self.paths + self.images + self.shaders + self.emitters + self.texts
    }
}

/// Whether two rectangles (x0, y0, x1, y1) share any area.
fn meets(a: &[f32; 4], b: &[f32; 4]) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

/// Whether two items of the same kind draw the same pixels.
fn same_rect(a: &Rect, b: &Rect) -> bool {
    bytemuck::bytes_of(a) == bytemuck::bytes_of(b)
}

fn same_path(a: &Path, b: &Path) -> bool {
    a.key == b.key
        && a.origin == b.origin
        && a.color == b.color
        && a.gradient == b.gradient
        && a.alpha == b.alpha
        && a.clip == b.clip
        && a.fade == b.fade
        && a.transform == b.transform
}

fn same_image(a: &Image, b: &Image) -> bool {
    a.key == b.key && a.mask == b.mask && same_image_but_its_pictures(a, b)
}

fn same_image_but_its_pictures(a: &Image, b: &Image) -> bool {
    a.width == b.width
        && a.height == b.height
        && a.origin == b.origin
        && a.size == b.size
        && a.uv == b.uv
        && a.radius == b.radius
        && a.alpha == b.alpha
        && a.clip == b.clip
        && a.fade == b.fade
        && a.transform == b.transform
        && a.filter == b.filter
        && a.mask.map(|m| (m.uv, m.full_at)) == b.mask.map(|m| (m.uv, m.full_at))
        && a.blend == b.blend
}

fn same_shader(a: &Shader, b: &Shader) -> bool {
    a.key == b.key
        && a.origin == b.origin
        && a.size == b.size
        && a.scale == b.scale
        && a.time == b.time
        && a.alpha == b.alpha
        && a.clip == b.clip
        && a.fade == b.fade
        && a.values == b.values
        && a.transform == b.transform
        && a.pointer == b.pointer
        && a.backdrop == b.backdrop
}

fn same_emitter(a: &Emitter, b: &Emitter) -> bool {
    a.key == b.key && a.generation == b.generation && bytemuck::bytes_of(&a.params) == bytemuck::bytes_of(&b.params)
}

fn same_text(a: &Text, b: &Text) -> bool {
    Arc::ptr_eq(&a.buffer, &b.buffer) && a.origin == b.origin && a.scale == b.scale && a.color == b.color && a.clip == b.clip
}

/// A depth matrix (by rows, applied to a column: M · p, its move in the last
/// column) for a picture whose corner is at (dx, dy): T(−d) · M · T(d), so
/// what was drawn at q from p is drawn at q − d from p − d.
fn moved_matrix(m: &mut [[f32; 4]; 4], dx: f32, dy: f32) {
    // M · T(d): each row's last column gains dx and dy times its first two.
    for row in m.iter_mut() {
        row[3] += dx * row[0] + dy * row[1];
    }
    // T(−d) · …: rows 0 and 1 lose dx and dy times row 3.
    let r3 = m[3];
    for c in 0..4 {
        m[0][c] -= dx * r3[c];
        m[1][c] -= dy * r3[c];
    }
}

/// A depth matrix for a list grown `s` times about the surface's corner:
/// S · M · S⁻¹ (S scaling x and y), so what was drawn at q from p is drawn
/// at s·q from s·p. Rows 0 and 1 gain s, columns 0 and 1 lose it: the
/// turn itself stays, its move grows and its perspective is spread over
/// the larger pixels.
fn scaled_matrix(m: &mut [[f32; 4]; 4], s: f32) {
    const AXES: [bool; 4] = [true, true, false, false];
    for (i, row) in m.iter_mut().enumerate() {
        for (j, v) in row.iter_mut().enumerate() {
            match (AXES[i], AXES[j]) {
                (true, false) => *v *= s,
                (false, true) => *v /= s,
                _ => {}
            }
        }
    }
}

/// A key that names the same picture drawn `s` times larger: a group's
/// texture is drawn at its list's size, so the same group at two scales
/// is two textures.
fn scaled_key(key: u64, s: f32) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (key, s.to_bits()).hash(&mut h);
    h.finish()
}

/// A distance field `s` times larger: resampled to its new size, its values
/// kept, as a distance and its spread grow alike (0.5 is still the edge).
fn scaled_field(f: &Field, s: f32) -> Field {
    let (w, h) = (f.width as usize, f.height as usize);
    let nw = ((f.width as f32 * s).round() as usize).max(1);
    let nh = ((f.height as f32 * s).round() as usize).max(1);
    let at = |x: usize, y: usize| f32::from(f.data.get(y.min(h - 1) * w + x.min(w - 1)).copied().unwrap_or(0));
    let mut data = Vec::with_capacity(nw * nh);
    for y in 0..nh {
        let fy = ((y as f32 + 0.5) * h as f32 / nh as f32 - 0.5).max(0.0);
        let (y0, ty) = (fy.floor() as usize, fy.fract());
        for x in 0..nw {
            let fx = ((x as f32 + 0.5) * w as f32 / nw as f32 - 0.5).max(0.0);
            let (x0, tx) = (fx.floor() as usize, fx.fract());
            let top = at(x0, y0) * (1.0 - tx) + at(x0 + 1, y0) * tx;
            let foot = at(x0, y0 + 1) * (1.0 - tx) + at(x0 + 1, y0 + 1) * tx;
            data.push((top * (1.0 - ty) + foot * ty).round() as u8);
        }
    }
    Field { key: scaled_key(f.key, s), width: nw as u32, height: nh as u32, data: Arc::new(data) }
}

/// What an item covers, clipped: everything its clip allows when it is
/// tilted (`anywhere`), as its own corners no longer say where it lands.
fn bounds(origin: [f32; 2], size: [f32; 2], clip: [f32; 4], anywhere: bool) -> [f32; 4] {
    if anywhere {
        return clip;
    }
    [
        origin[0].max(clip[0]),
        origin[1].max(clip[1]),
        (origin[0] + size[0]).min(clip[2]),
        (origin[1] + size[1]).min(clip[3]),
    ]
}

/// Where `b` lands once turned by an item's matrix: the box around its
/// corners. Everything, when one is at the eye or behind it.
fn landed(b: [f32; 4], transform: &[[f32; 4]; 4]) -> [f32; 4] {
    if *transform == Rect::IDENTITY || b[0] >= b[2] || b[1] >= b[3] {
        return b;
    }
    let mut out = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
    for [x, y] in [[b[0], b[1]], [b[2], b[1]], [b[0], b[3]], [b[2], b[3]]] {
        let on = |r: usize| transform[r][0] * x + transform[r][1] * y + transform[r][3];
        let w = on(3);
        let (x, y) = (on(0) / w, on(1) / w);
        if w < 1e-3 || !x.is_finite() || !y.is_finite() {
            return Rect::NO_CLIP;
        }
        out = [out[0].min(x), out[1].min(y), out[2].max(x), out[3].max(y)];
    }
    out
}

impl DrawList {
    /// Where the item `i` of a kind leaves paint on the surface. `paint`
    /// says it before the item's matrix, as its clip is measured: a tilted
    /// one's was redrawn where it would have been untilted.
    pub(crate) fn lands(&self, kind: usize, i: usize) -> [f32; 4] {
        let transform = match kind {
            0 => &self.rects[i].transform,
            1 => &self.paths[i].transform,
            2 => &self.images[i].transform,
            3 => &self.shaders[i].transform,
            4 => &self.emitters[i].params.transform,
            _ => &Rect::IDENTITY,
        };
        landed(self.paint[kind][i], transform)
    }

    /// The counts now: what is pushed after this is in the next layer.
    pub fn mark(&self) -> Layer {
        Layer {
            rects: self.rects.len(),
            paths: self.paths.len(),
            images: self.images.len(),
            shaders: self.shaders.len(),
            emitters: self.emitters.len(),
            texts: self.texts.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.mark().total() == 0
    }

    /// Ends the current layer: what is pushed after this is drawn over all
    /// of it.
    pub fn split(&mut self) {
        let mark = self.mark();
        if self.breaks.last().is_none_or(|b| b.total() < mark.total()) && mark.total() > 0 {
            self.breaks.push(mark);
        }
        self.over.clear();
        self.span = [None; 6];
    }

    /// Where an item of kind `rank` (rects 0, paths 1, images 2, shaders 3,
    /// particles 4, text 5) covering `bounds` goes: a new layer when the current one
    /// already holds something of a later kind under it.
    fn order(&mut self, rank: u8, bounds: [f32; 4]) {
        let under = |b: &[f32; 4]| b[0] < bounds[2] && bounds[0] < b[2] && b[1] < bounds[3] && bounds[1] < b[3];
        let near = self.span[rank as usize + 1..].iter().flatten().any(under);
        if near && self.over.iter().any(|(r, b)| *r > rank && under(b)) {
            self.split();
        }
        if rank > 0 {
            let _ = self.hold(rank, bounds);
        }
    }

    /// The current layer holds an item of kind `rank` there. An error for a
    /// kind there is not (a list off the wire).
    fn hold(&mut self, rank: u8, bounds: [f32; 4]) -> Result<(), String> {
        let s = self.span.get_mut(rank as usize).ok_or("no such kind of item")?;
        *s = Some(s.map_or(bounds, |s| [s[0].min(bounds[0]), s[1].min(bounds[1]), s[2].max(bounds[2]), s[3].max(bounds[3])]));
        self.over.push((rank, bounds));
        Ok(())
    }

    /// A distance field for a shape to read: its place in the list, the
    /// same field once however many shapes read it.
    pub fn push_field(&mut self, field: Field) -> usize {
        match self.fields.iter().position(|f| f.key == field.key) {
            Some(i) => i,
            None => {
                self.fields.push(field);
                self.fields.len() - 1
            }
        }
    }

    pub fn push_rect(&mut self, r: Rect) {
        let tilted = r.transform != Rect::IDENTITY;
        self.order(0, bounds(r.origin, r.size, r.clip, tilted));
        // The quad the GPU covers: a pixel past every side for the
        // antialiased edge, and a bud's parent box (rect.rs, `vs`).
        let (mut lo, mut hi) = (r.origin, [r.origin[0] + r.size[0], r.origin[1] + r.size[1]]);
        if r.bud_shape[1] > 0.0 {
            // A negative radius: no shape in the bud's place, only more.
            if r.bud_shape[0] >= 0.0 {
                let centre = [r.origin[0] + r.size[0] * 0.5 + r.bud[0], r.origin[1] + r.size[1] * 0.5 + r.bud[1]];
                lo = [lo[0].min(centre[0] - r.bud[2]), lo[1].min(centre[1] - r.bud[3])];
                hi = [hi[0].max(centre[0] + r.bud[2]), hi[1].max(centre[1] + r.bud[3])];
            }
            // And the more shapes it is combined with.
            for i in 0..4 {
                let (b, present) = (r.shapes[i * 2], r.shapes[i * 2 + 1][1] > 0.5);
                if present {
                    let c = [r.origin[0] + r.size[0] * 0.5 + b[0], r.origin[1] + r.size[1] * 0.5 + b[1]];
                    lo = [lo[0].min(c[0] - b[2]), lo[1].min(c[1] - b[3])];
                    hi = [hi[0].max(c[0] + b[2]), hi[1].max(c[1] + b[3])];
                }
            }
        }
        let quad = [lo[0] - 1.0, lo[1] - 1.0];
        let size = [hi[0] - lo[0] + 2.0, hi[1] - lo[1] + 2.0];
        self.paint[0].push(bounds(quad, size, r.clip, tilted));
        self.rects.push(r);
    }

    pub fn push_path(&mut self, p: Path) {
        let tilted = p.transform != Rect::IDENTITY;
        let b = p.mesh.bounds;
        let origin = [p.origin[0] + b[0], p.origin[1] + b[1]];
        let size = [b[2] - b[0], b[3] - b[1]];
        let painted = bounds(origin, size, p.clip, tilted);
        self.order(1, painted);
        self.paint[1].push(bounds([origin[0] - 1.0, origin[1] - 1.0], [size[0] + 2.0, size[1] + 2.0], p.clip, tilted));
        self.paths.push(p);
    }

    pub fn push_image(&mut self, i: Image) {
        let tilted = i.transform != Rect::IDENTITY;
        let painted = bounds(i.origin, i.size, i.clip, tilted);
        self.order(2, painted);
        self.paint[2].push(bounds([i.origin[0] - 1.0, i.origin[1] - 1.0], [i.size[0] + 2.0, i.size[1] + 2.0], i.clip, tilted));
        self.images.push(i);
    }

    pub fn push_shader(&mut self, s: Shader) {
        let size = [s.size[0] * s.scale, s.size[1] * s.scale];
        let tilted = s.transform != Rect::IDENTITY;
        let painted = bounds(s.origin, size, s.clip, tilted);
        self.order(3, painted);
        self.paint[3].push(bounds([s.origin[0] - 1.0, s.origin[1] - 1.0], [size[0] + 2.0, size[1] + 2.0], s.clip, tilted));
        self.shaders.push(s);
    }

    /// Particles go anywhere their emitter throws them: they count as
    /// covering all of their clip.
    pub fn push_emitter(&mut self, e: Emitter) {
        let painted = bounds([0.0; 2], [0.0; 2], e.params.clip, true);
        self.order(4, painted);
        self.paint[4].push(painted);
        self.emitters.push(e);
    }

    /// `size` is the laid-out text's, physical pixels.
    pub fn push_text(&mut self, t: Text, size: [f32; 2]) {
        // Glyphs reach past the line box: italics, accents, descenders.
        let slack = 4.0 * t.scale;
        let origin = [t.origin[0] - slack, t.origin[1] - slack];
        let size = [size[0] + slack * 2.0, size[1] + slack * 2.0];
        let painted = bounds(origin, size, t.clip, false);
        self.order(5, painted);
        self.paint[5].push(painted);
        self.texts.push(t);
    }

    /// What has to be drawn again to turn `before` into this list, on a
    /// surface `viewport` physical pixels large: every item that changed,
    /// where it was and where it is. Different layers, or a different
    /// count of anything, is the whole surface; so is a change over more
    /// than half of it, which a whole frame draws as cheaply.
    pub fn damage(&self, before: &DrawList, viewport: [u32; 2]) -> Damage {
        self.changes_told(before, viewport, &News::default()).damage
    }

    /// `damage`, what changed in the pictures of somebody else's told.
    pub(crate) fn changes_told(&self, before: &DrawList, viewport: [u32; 2], news: &News) -> Changes {
        if self.turn != before.turn || self.part != before.part || self.recolour != before.recolour {
            return Changes::WHOLE;
        }
        self.changes(before, viewport, news)
    }

    /// `damage` of the upright picture alone: how it is then turned, shown
    /// in part or recoloured is done from it at every frame.
    pub(crate) fn changes(&self, before: &DrawList, viewport: [u32; 2], news: &News) -> Changes {
        let counts = |l: &DrawList| [l.rects.len(), l.paths.len(), l.images.len(), l.shaders.len(), l.emitters.len(), l.texts.len()];
        if counts(self) != counts(before) || self.breaks.len() != before.breaks.len() {
            return Changes::WHOLE;
        }
        let same_breaks = self.breaks.iter().zip(&before.breaks).all(|(a, b)| {
            a.rects == b.rects && a.paths == b.paths && a.images == b.images && a.shaders == b.shaders && a.emitters == b.emitters && a.texts == b.texts
        });
        if !same_breaks {
            return Changes::WHOLE;
        }
        // Each change where it was and is, out to whole pixels inside the
        // surface; changes far apart kept apart.
        let (w, h) = (viewport[0] as f32, viewport[1] as f32);
        let mut at: Vec<(usize, [u32; 4])> = Vec::new();
        for (l, (from, to)) in self.layers().enumerate() {
            let mut add = |b: [f32; 4]| {
                let x0 = b[0].floor().clamp(0.0, w);
                let y0 = b[1].floor().clamp(0.0, h);
                let x1 = b[2].ceil().clamp(0.0, w);
                let y1 = b[3].ceil().clamp(0.0, h);
                if x1 > x0 && y1 > y0 {
                    at.push((l, [x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32]));
                }
            };
            for i in from.images..to.images {
                let (now, was) = (&self.images[i], &before.images[i]);
                if same_image(now, was) {
                    continue;
                }
                // Another picture in the same place: where it changed, if told.
                match news.parts(now, self.paint[2][i], was) {
                    Some(parts) => parts.into_iter().for_each(&mut add),
                    None => {
                        add(self.lands(2, i));
                        add(before.lands(2, i));
                    }
                }
            }
            let mut changed = |kind: usize, i: usize| {
                add(self.lands(kind, i));
                add(before.lands(kind, i));
            };
            for i in from.rects..to.rects {
                if !same_rect(&self.rects[i], &before.rects[i]) {
                    changed(0, i);
                }
            }
            for i in from.paths..to.paths {
                if !same_path(&self.paths[i], &before.paths[i]) {
                    changed(1, i);
                }
            }
            for i in from.shaders..to.shaders {
                if !same_shader(&self.shaders[i], &before.shaders[i]) {
                    changed(3, i);
                }
            }
            for i in from.emitters..to.emitters {
                if !same_emitter(&self.emitters[i], &before.emitters[i]) {
                    changed(4, i);
                }
            }
            for i in from.texts..to.texts {
                if !same_text(&self.texts[i], &before.texts[i]) {
                    changed(5, i);
                }
            }
        }
        let Some(rects) = Rects::of(at.iter().map(|(_, r)| *r)) else { return Changes { damage: Damage::None, at } };
        // With glass, drawn whole is blurred whole too: worth it only for
        // nearly all of it.
        let most = if self.groups.iter().any(|g| g.live) { 0.95 } else { 0.5 };
        if rects.area() as f32 > most * w * h {
            return Changes::WHOLE;
        }
        Changes { damage: Damage::Within(rects), at }
    }

    /// Only what can leave paint inside `area` (x, y, width, height), in the
    /// same layers and order: what a frame drawn again within it needs.
    pub fn within(&self, area: [u32; 4]) -> DrawList {
        let r = [area[0] as f32, area[1] as f32, (area[0] + area[2]) as f32, (area[1] + area[3]) as f32];
        // The fields whole: the rects kept name them by place.
        let mut out = DrawList { fields: self.fields.clone(), ..DrawList::default() };
        for (from, to) in self.layers() {
            for i in from.rects..to.rects {
                if meets(&self.lands(0, i), &r) {
                    out.rects.push(self.rects[i]);
                    out.paint[0].push(self.paint[0][i]);
                }
            }
            for i in from.paths..to.paths {
                if meets(&self.lands(1, i), &r) {
                    out.paths.push(self.paths[i].clone());
                    out.paint[1].push(self.paint[1][i]);
                }
            }
            for i in from.images..to.images {
                if meets(&self.lands(2, i), &r) {
                    out.images.push(self.images[i].clone());
                    out.paint[2].push(self.paint[2][i]);
                }
            }
            for i in from.shaders..to.shaders {
                if meets(&self.lands(3, i), &r) {
                    out.shaders.push(self.shaders[i].clone());
                    out.paint[3].push(self.paint[3][i]);
                }
            }
            for i in from.emitters..to.emitters {
                if meets(&self.lands(4, i), &r) {
                    out.emitters.push(self.emitters[i].clone());
                    out.paint[4].push(self.paint[4][i]);
                }
            }
            for i in from.texts..to.texts {
                if meets(&self.lands(5, i), &r) {
                    out.texts.push(self.texts[i].clone());
                    out.paint[5].push(self.paint[5][i]);
                }
            }
            let mark = out.mark();
            if mark.total() > out.breaks.last().map_or(0, |b| b.total()) {
                out.breaks.push(mark);
            }
        }
        // The last layer ends at the list's end, not at a break.
        if out.breaks.last().is_some_and(|b| b.total() == out.mark().total()) {
            out.breaks.pop();
        }
        out
    }

    /// Where anything in it leaves paint, physical pixels, x0, y0, x1, y1;
    /// none when it is empty.
    pub fn paint_bounds(&self) -> Option<[f32; 4]> {
        self.paint.iter().flatten().fold(None, |acc: Option<[f32; 4]>, b| {
            if b[2] <= b[0] || b[3] <= b[1] {
                return acc;
            }
            Some(match acc {
                Some(a) => [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])],
                None => *b,
            })
        })
    }

    /// Where the items between two marks leave paint (x0, y0, x1, y1,
    /// physical pixels); none when they are none.
    pub fn paint_between(&self, from: Layer, to: Layer) -> Option<[f32; 4]> {
        let ranges = [from.rects..to.rects, from.paths..to.paths, from.images..to.images, from.shaders..to.shaders, from.emitters..to.emitters, from.texts..to.texts];
        let mut out: Option<[f32; 4]> = None;
        for (kind, range) in ranges.into_iter().enumerate() {
            for i in range {
                let b = self.lands(kind, i);
                out = Some(match out {
                    Some(a) => [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])],
                    None => b,
                });
            }
        }
        out
    }

    /// Whether it lands on its target as it is drawn: neither turned nor
    /// shown in part, its colours its own.
    pub(crate) fn is_straight(&self) -> bool {
        self.turn == 0 && self.part.is_none() && self.recolour.is_none()
    }

    /// Whether anything drawn so far may leave paint in `area` (x0, y0,
    /// x1, y1, physical pixels): a frosted glass over nothing is none.
    pub fn paints_within(&self, area: [f32; 4]) -> bool {
        self.paint.iter().flatten().any(|b| b[0] < area[2] && area[0] < b[2] && b[1] < area[3] && area[1] < b[3])
    }

    /// A number that is the same for two lists that draw the same pixels:
    /// what a blurred group is cached by.
    pub fn fingerprint(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.turn.hash(&mut h);
        self.part.map(|p| p.map(f32::to_bits)).hash(&mut h);
        self.recolour.map(|r| (r.matrix.map(|row| row.map(f32::to_bits)), r.inverted)).hash(&mut h);
        for i in &self.above {
            (i.key, i.origin.map(f32::to_bits), i.size.map(f32::to_bits), i.alpha.to_bits()).hash(&mut h);
        }
        for b in &self.breaks {
            (b.rects, b.paths, b.images, b.shaders, b.emitters, b.texts).hash(&mut h);
        }
        for r in &self.rects {
            bytemuck::bytes_of(r).hash(&mut h);
        }
        for f in &self.fields {
            f.key.hash(&mut h);
        }
        for p in &self.paths {
            p.key.hash(&mut h);
            for v in p.origin.iter().chain(&p.color).chain(&p.clip).chain(&p.fade).chain(p.transform.iter().flatten()) {
                v.to_bits().hash(&mut h);
            }
            p.alpha.to_bits().hash(&mut h);
            if let Some(g) = &p.gradient {
                format!("{g:?}").hash(&mut h);
            }
        }
        for i in &self.images {
            i.key.hash(&mut h);
            for v in i.origin.iter().chain(&i.size).chain(&i.uv).chain(&i.clip).chain(&i.fade).chain(i.transform.iter().flatten()) {
                v.to_bits().hash(&mut h);
            }
            (i.width, i.height, i.radius.to_bits(), i.alpha.to_bits()).hash(&mut h);
            i.filter.map(f32::to_bits).hash(&mut h);
            (i.mask, i.blend).hash(&mut h);
        }
        for sh in &self.shaders {
            sh.key.hash(&mut h);
            for v in sh.origin.iter().chain(&sh.size).chain(&sh.clip).chain(&sh.fade).chain(&sh.values).chain(&sh.pointer).chain(sh.transform.iter().flatten()) {
                v.to_bits().hash(&mut h);
            }
            (sh.scale.to_bits(), sh.time.to_bits(), sh.alpha.to_bits()).hash(&mut h);
            sh.backdrop.map(|(k, b)| (k, b.map(f32::to_bits))).hash(&mut h);
        }
        for e in &self.emitters {
            (e.key, e.generation).hash(&mut h);
            bytemuck::bytes_of(&e.params).hash(&mut h);
        }
        for t in &self.texts {
            (Arc::as_ptr(&t.buffer) as usize).hash(&mut h);
            for v in t.origin.iter().chain(&t.color).chain(&t.clip) {
                v.to_bits().hash(&mut h);
            }
            t.scale.to_bits().hash(&mut h);
        }
        for g in &self.groups {
            g.key.hash(&mut h);
        }
        h.finish()
    }

    /// The same list moved by `-dx, -dy`: drawn into a texture whose corner
    /// is that point of the surface. The move is composed after each item's
    /// own matrix, so what depth turned stays turned; clips are measured
    /// before the matrix and are moved with it.
    pub fn shifted(mut self, dx: f32, dy: f32) -> DrawList {
        let clip = |c: &mut [f32; 4]| {
            c[0] -= dx;
            c[1] -= dy;
            c[2] -= dx;
            c[3] -= dy;
        };
        for r in &mut self.rects {
            r.origin[0] -= dx;
            r.origin[1] -= dy;
            clip(&mut r.clip);
            r.fade[0] -= dy;
        }
        for p in &mut self.paths {
            p.origin[0] -= dx;
            p.origin[1] -= dy;
            clip(&mut p.clip);
            p.fade[0] -= dy;
        }
        for i in &mut self.images {
            i.origin[0] -= dx;
            i.origin[1] -= dy;
            clip(&mut i.clip);
            i.fade[0] -= dy;
        }
        for sh in &mut self.shaders {
            sh.origin[0] -= dx;
            sh.origin[1] -= dy;
            clip(&mut sh.clip);
            sh.fade[0] -= dy;
        }
        for e in &mut self.emitters {
            e.params.points[0] -= dx;
            e.params.points[1] -= dy;
            e.params.points[2] -= dx;
            e.params.points[3] -= dy;
            e.params.bend[0] -= dx;
            e.params.bend[1] -= dy;
            // A sub-emitter's parent's points and bend, the same way.
            let [points, _, _, bend] = &mut e.params.parent;
            points[0] -= dx;
            points[1] -= dy;
            points[2] -= dx;
            points[3] -= dy;
            bend[0] -= dx;
            bend[1] -= dy;
            // Its forces and walls, the same way.
            for f in &mut e.params.forces {
                f[0] -= dx;
                f[1] -= dy;
            }
            for w in e.params.walls.iter_mut().step_by(2) {
                clip(w);
            }
            clip(&mut e.params.clip);
        }
        for t in &mut self.texts {
            t.origin[0] -= dx;
            t.origin[1] -= dy;
            clip(&mut t.clip);
        }
        for p in self.paint.iter_mut().flatten() {
            clip(p);
        }
        // Its groups with it: a frost reads the surface where its bounds
        // say, and a drawn group's list is in the same coordinates as its
        // bounds. Left behind, a frost read off the surface and its image
        // had no picture.
        for g in &mut self.groups {
            clip(&mut g.bounds);
            g.list = std::mem::take(&mut g.list).shifted(dx, dy);
        }
        // The matrices turn about surface points; moved with everything else,
        // they turn the same way about the moved ones.
        for r in &mut self.rects {
            if r.transform != Rect::IDENTITY {
                moved_matrix(&mut r.transform, dx, dy);
            }
        }
        for p in &mut self.paths {
            if p.transform != Rect::IDENTITY {
                moved_matrix(&mut p.transform, dx, dy);
            }
        }
        for i in &mut self.images {
            if i.transform != Rect::IDENTITY {
                moved_matrix(&mut i.transform, dx, dy);
            }
        }
        for sh in &mut self.shaders {
            if sh.transform != Rect::IDENTITY {
                moved_matrix(&mut sh.transform, dx, dy);
            }
        }
        for e in &mut self.emitters {
            if e.params.transform != Rect::IDENTITY {
                moved_matrix(&mut e.params.transform, dx, dy);
            }
        }
        self
    }

    /// The same list `s` times larger, about the surface's corner: a list
    /// composed in logical units drawn on a surface of `s` physical pixels
    /// a unit. Every length grows (positions, sizes, radii, rims, clips,
    /// fades, blurs, threads, shadows, particles' speeds and sizes); texts
    /// through their `scale`, so glyphs are rasterised at the size they are
    /// seen; shader nodes through theirs, their size staying logical.
    /// Pictures land on whole pixels, edge to edge, so a buffer drawn at
    /// the surface's scale is sampled 1:1. A path's mesh is not rebuilt:
    /// the growth goes in its matrix, its clip and fade staying where they
    /// were measured, before it. Distance fields are resampled, and groups
    /// are keyed anew, as their textures are drawn at the new size.
    pub fn scaled(mut self, s: f32) -> DrawList {
        if s == 1.0 || !s.is_finite() || s <= 0.0 {
            return self;
        }
        let mut groups = std::collections::HashSet::new();
        fn keys(list: &DrawList, into: &mut std::collections::HashSet<u64>) {
            for g in &list.groups {
                into.insert(g.key);
                keys(&g.list, into);
            }
        }
        keys(&self, &mut groups);
        self.grow(s, &groups);
        self
    }

    fn grow(&mut self, s: f32, groups: &std::collections::HashSet<u64>) {
        let key = |k: u64| if groups.contains(&k) { scaled_key(k, s) } else { k };
        let quad = |c: &mut [f32; 4]| c.iter_mut().for_each(|v| *v *= s);
        let pair = |c: &mut [f32], from: usize| {
            c[from] *= s;
            c[from + 1] *= s;
        };
        let fields: Vec<Field> = self.fields.iter().map(|f| scaled_field(f, s)).collect();
        for r in &mut self.rects {
            pair(&mut r.origin, 0);
            pair(&mut r.size, 0);
            r.radius *= s;
            r.rim *= s;
            // A shadow's offset and spread; anything else's wave amplitude
            // and length, its phase and flags kept.
            if r.cut > 3.5 {
                r.wave[0] *= s;
                r.wave[1] *= s;
                r.wave[2] *= s;
            } else {
                pair(&mut r.wave, 0);
            }
            pair(&mut r.arc, 2);
            quad(&mut r.clip);
            quad(&mut r.path);
            r.path_end[0] *= s;
            r.path_end[1] *= s;
            r.path_end[2] *= s;
            pair(&mut r.fade, 0);
            quad(&mut r.bud);
            pair(&mut r.bud_shape, 0);
            for i in 0..4 {
                let (b, e) = (i * 2, i * 2 + 1);
                if r.shapes[e][1] > 1.5 {
                    // A field's box is its texels, one a pixel: its centre
                    // moves, its half size is the resampled field's.
                    let f = fields.get(r.shapes[e][2] as usize);
                    pair(&mut r.shapes[b], 0);
                    if let Some(f) = f {
                        r.shapes[b][2] = f.width as f32 * 0.5;
                        r.shapes[b][3] = f.height as f32 * 0.5;
                    }
                    r.shapes[e][0] *= s;
                } else {
                    quad(&mut r.shapes[b]);
                    r.shapes[e][0] *= s;
                }
            }
            if r.transform != Rect::IDENTITY {
                scaled_matrix(&mut r.transform, s);
            }
        }
        self.fields = fields;
        for p in &mut self.paths {
            // Its points stay where its mesh has them; the matrix grows them.
            for row in &mut p.transform[..2] {
                row.iter_mut().for_each(|v| *v *= s);
            }
        }
        for i in &mut self.images {
            let x0 = (i.origin[0] * s).round();
            let y0 = (i.origin[1] * s).round();
            if i.uv == [0.0, 0.0, 1.0, 1.0] {
                // A whole picture, as a window's (a client's buffer drawn
                // at round(size × scale), as fractional-scale-v1 has it):
                // its size grown and rounded on its own, so its pixels
                // land one to one on the screen's. Rounded at both edges,
                // 750 at 1.25 came out 937 for a buffer of 938, and the
                // whole window was resampled soft (Obsidian, 2026-12-09).
                i.origin = [x0, y0];
                i.size = [(i.size[0] * s).round(), (i.size[1] * s).round()];
            } else if i.pixels.is_empty() && !groups.contains(&i.key) && i.uv[2] > i.uv[0] && i.uv[3] > i.uv[1] {
                // Part of a client's picture: its window without the shadow
                // around it (`round_off`), or a viewport's source. The whole
                // is placed as above and the part cut out of it by whole
                // pixels. Its edges rounded alone, Chrome's 10 units of
                // shadow were 12.5 pixels at 1.25: the window was drawn
                // half a pixel off and soft, and jumped whenever it was
                // drawn whole for a frame (a user's video, 2026-12-27).
                for a in 0..2 {
                    let whole = i.size[a] / (i.uv[a + 2] - i.uv[a]);
                    let from = ((i.origin[a] - i.uv[a] * whole) * s).round();
                    let grown = (whole * s).round().max(1.0);
                    let lo = (i.origin[a] * s).round().max(from);
                    let hi = ((i.origin[a] + i.size[a]) * s).round().min(from + grown).max(lo);
                    i.origin[a] = lo;
                    i.size[a] = hi - lo;
                    i.uv[a] = (lo - from) / grown;
                    i.uv[a + 2] = (hi - from) / grown;
                }
            } else {
                // Parts of one picture (a nine-slice) meet edge to edge.
                let x1 = ((i.origin[0] + i.size[0]) * s).round();
                let y1 = ((i.origin[1] + i.size[1]) * s).round();
                i.origin = [x0, y0];
                i.size = [x1 - x0, y1 - y0];
            }
            i.radius *= s;
            quad(&mut i.clip);
            pair(&mut i.fade, 0);
            i.key = key(i.key);
            if let Some(m) = &mut i.mask {
                m.key = key(m.key);
            }
            if i.transform != Rect::IDENTITY {
                scaled_matrix(&mut i.transform, s);
            }
        }
        let shader = |sh: &mut Shader| {
            pair(&mut sh.origin, 0);
            sh.scale *= s;
            quad(&mut sh.clip);
            pair(&mut sh.fade, 0);
            if let Some((k, _)) = &mut sh.backdrop {
                *k = key(*k);
            }
            if sh.transform != Rect::IDENTITY {
                scaled_matrix(&mut sh.transform, s);
            }
        };
        self.shaders.iter_mut().for_each(&shader);
        for e in &mut self.emitters {
            let p = &mut e.params;
            quad(&mut p.points);
            p.motion[2] *= s;
            pair(&mut p.shape, 1);
            quad(&mut p.clip);
            pair(&mut p.bend, 0);
            p.life[0] *= s;
            let [points, motion, shape, bend] = &mut p.parent;
            quad(points);
            motion[2] *= s;
            pair(shape, 1);
            pair(bend, 0);
            p.forces.iter_mut().for_each(quad);
            for (n, w) in p.walls.iter_mut().enumerate() {
                if n % 2 == 0 {
                    quad(w);
                } else {
                    w[0] *= s;
                }
            }
            if p.transform != Rect::IDENTITY {
                scaled_matrix(&mut p.transform, s);
            }
        }
        for t in &mut self.texts {
            pair(&mut t.origin, 0);
            t.scale *= s;
            quad(&mut t.clip);
        }
        self.paint.iter_mut().flatten().for_each(quad);
        self.over.iter_mut().for_each(|(_, b)| quad(b));
        self.span.iter_mut().flatten().for_each(quad);
        for g in &mut self.groups {
            let corner = [g.bounds[0], g.bounds[1]];
            g.bounds = [(g.bounds[0] * s).floor(), (g.bounds[1] * s).floor(), (g.bounds[2] * s).ceil(), (g.bounds[3] * s).ceil()];
            g.sigma *= s;
            g.key = key(g.key);
            g.list.grow(s, groups);
            // A pass is placed and clipped from the bounds' corner, which
            // landed on a whole pixel: measured from where that corner went.
            let (dx, dy) = (corner[0] * s - g.bounds[0], corner[1] * s - g.bounds[1]);
            for sh in &mut g.passes {
                shader(sh);
                sh.origin[0] += dx;
                sh.origin[1] += dy;
                sh.clip[0] += dx;
                sh.clip[1] += dy;
                sh.clip[2] += dx;
                sh.clip[3] += dy;
                sh.fade[0] += dy;
            }
        }
    }

    /// `other`'s layers after all of these.
    pub fn append(&mut self, other: DrawList) {
        self.groups.extend(other.groups);
        self.split();
        let base = self.mark();
        for b in other.breaks {
            self.breaks.push(Layer {
                rects: base.rects + b.rects,
                paths: base.paths + b.paths,
                images: base.images + b.images,
                shaders: base.shaders + b.shaders,
                emitters: base.emitters + b.emitters,
                texts: base.texts + b.texts,
            });
        }
        // Its fields join these: a shape that names one by place names it
        // by its place here.
        let places: Vec<usize> = other.fields.into_iter().map(|f| self.push_field(f)).collect();
        self.rects.extend(other.rects.into_iter().map(|mut r| {
            for i in 0..4 {
                let entry = &mut r.shapes[i * 2 + 1];
                if entry[1] > 1.5 {
                    entry[2] = places.get(entry[2] as usize).copied().unwrap_or(0) as f32;
                }
            }
            r
        }));
        self.paths.extend(other.paths);
        self.images.extend(other.images);
        self.shaders.extend(other.shaders);
        self.emitters.extend(other.emitters);
        self.texts.extend(other.texts);
        for (mine, theirs) in self.paint.iter_mut().zip(other.paint) {
            mine.extend(theirs);
        }
        self.over = other.over;
        self.span = other.span;
    }

    /// The list with `depth` taken off every item that carries exactly it:
    /// drawn flat, for a picture that is then shown through that matrix
    /// itself. An item turned further by a matrix of its own keeps it.
    pub fn flattened(mut self, depth: [[f32; 4]; 4]) -> DrawList {
        let flat = |m: &mut [[f32; 4]; 4]| {
            if *m == depth {
                *m = Rect::IDENTITY;
            }
        };
        self.rects.iter_mut().for_each(|r| flat(&mut r.transform));
        self.paths.iter_mut().for_each(|p| flat(&mut p.transform));
        self.images.iter_mut().for_each(|i| flat(&mut i.transform));
        self.shaders.iter_mut().for_each(|s| flat(&mut s.transform));
        self.emitters.iter_mut().for_each(|e| flat(&mut e.params.transform));
        self
    }

    /// Where what was pushed after `mark` leaves paint, as `paint_bounds`
    /// gives it for the whole list.
    pub fn paint_bounds_since(&self, mark: Layer) -> Option<[f32; 4]> {
        let from = [mark.rects, mark.paths, mark.images, mark.shaders, mark.emitters, mark.texts];
        self.paint.iter().zip(from).flat_map(|(p, n)| p.get(n..).unwrap_or_default()).fold(None, |acc: Option<[f32; 4]>, b| {
            if b[2] <= b[0] || b[3] <= b[1] {
                return acc;
            }
            Some(match acc {
                Some(a) => [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])],
                None => *b,
            })
        })
    }

    /// What was pushed after `mark` kept within the rounded rectangle `c`
    /// (x0, y0, x1, y1) of corners `radius` by rounding the one image that
    /// reaches them, which covers it all (a window's picture): no texture
    /// between. False, and nothing done, when anything else reaches a
    /// corner.
    pub fn round_off(&mut self, mark: Layer, c: [f32; 4], radius: f32) -> bool {
        let at_a_corner = |b: &[f32; 4]| {
            let (left, right, top, bottom) = (b[0] < c[0] + radius, b[2] > c[2] - radius, b[1] < c[1] + radius, b[3] > c[3] - radius);
            b[0] < b[2] && b[1] < b[3] && (left || right) && (top || bottom)
        };
        let from = [mark.rects, mark.paths, mark.images, mark.shaders, mark.emitters, mark.texts];
        if (0..6).filter(|k| *k != 2).any(|k| self.paint[k][from[k]..].iter().any(at_a_corner)) {
            return false;
        }
        let mut reach = (mark.images..self.images.len()).filter(|i| {
            let image = &self.images[*i];
            let [x, y] = image.origin;
            at_a_corner(&bounds(image.origin, image.size, image.clip, false)) || image.transform != Rect::IDENTITY && at_a_corner(&self.paint[2][*i]) || !(x.is_finite() && y.is_finite())
        });
        let (Some(i), None) = (reach.next(), reach.next()) else { return false };
        let image = &self.images[i];
        if image.transform != Rect::IDENTITY || image.radius != 0.0 || image.mask.is_some() || !matches!(image.blend, 0 | Image::OPAQUE) {
            return false;
        }
        // Cut to the rectangle by whole pixels, so its own stay on the
        // surface's: a picture that covers it, to a pixel.
        let (mut origin, mut size, mut uv) = (image.origin, image.size, image.uv);
        for a in 0..2 {
            let (lo, hi) = ((c[a] - origin[a]).round().max(0.0), (c[a + 2] - origin[a]).round().min(size[a]));
            if hi <= lo || (origin[a] + lo - c[a]).abs() > 1.0 || (origin[a] + hi - c[a + 2]).abs() > 1.0 {
                return false;
            }
            if (lo, hi) != (0.0, size[a]) {
                let (u0, u1, all) = (uv[a], uv[a + 2], size[a]);
                (uv[a], uv[a + 2]) = (u0 + lo / all * (u1 - u0), u0 + hi / all * (u1 - u0));
                origin[a] += lo;
                size[a] = hi - lo;
            }
        }
        let image = &mut self.images[i];
        (image.origin, image.size, image.uv, image.radius) = (origin, size, uv, radius);
        self.paint[2][i] = bounds([origin[0] - 1.0, origin[1] - 1.0], [size[0] + 2.0, size[1] + 2.0], image.clip, false);
        true
    }

    /// What was pushed after `mark`, taken out as a list of its own in the
    /// same order; this one is left as it was at the mark, its layer
    /// ended. The groups stay here: they are drawn before everything.
    pub fn split_off(&mut self, mark: Layer) -> DrawList {
        let mut tail = DrawList::default();
        for b in self.breaks.iter().filter(|b| b.total() > mark.total()) {
            tail.breaks.push(Layer {
                rects: b.rects - mark.rects,
                paths: b.paths - mark.paths,
                images: b.images - mark.images,
                shaders: b.shaders - mark.shaders,
                emitters: b.emitters - mark.emitters,
                texts: b.texts - mark.texts,
            });
        }
        self.breaks.retain(|b| b.total() <= mark.total());
        let mut rects = self.rects.split_off(mark.rects);
        // A shape that names a field by its place names it by its place there.
        for r in &mut rects {
            for i in 0..4 {
                let entry = &mut r.shapes[i * 2 + 1];
                if entry[1] > 1.5
                    && let Some(field) = self.fields.get(entry[2] as usize)
                {
                    entry[2] = tail.push_field(field.clone()) as f32;
                }
            }
        }
        tail.rects = rects;
        tail.paths = self.paths.split_off(mark.paths);
        tail.images = self.images.split_off(mark.images);
        tail.shaders = self.shaders.split_off(mark.shaders);
        tail.emitters = self.emitters.split_off(mark.emitters);
        tail.texts = self.texts.split_off(mark.texts);
        let from = [mark.rects, mark.paths, mark.images, mark.shaders, mark.emitters, mark.texts];
        for ((mine, theirs), n) in self.paint.iter_mut().zip(&mut tail.paint).zip(from) {
            *theirs = mine.split_off(n.min(mine.len()));
        }
        self.over.clear();
        self.split();
        tail
    }

    /// Each layer's start and end, in drawing order.
    pub fn layers(&self) -> impl Iterator<Item = (Layer, Layer)> + '_ {
        let ends = self.breaks.iter().copied().chain(std::iter::once(self.mark()));
        let starts = std::iter::once(Layer::default()).chain(self.breaks.iter().copied());
        starts.zip(ends)
    }
}

/// A pointer the main thread vouches for: a `wl_display` or `wl_surface`
/// that outlives the target made from it.
struct Raw(NonNull<c_void>);
// Safety: libwayland objects may be used from any thread; the caller of
// `Renderer::create_target` guarantees the lifetime.
unsafe impl Send for Raw {}

/// What a frame's commit carries, requested on the render thread right
/// before it presents (`true`), so it goes with that frame's buffer and not
/// with one still waiting behind it. `false` when there was no buffer to
/// present: whatever commits the rest is then its own to do. A frame a later
/// one replaced never calls it.
pub type Commit = Box<dyn FnOnce(bool) + Send>;

/// What [`Renderer::copy_kept`] calls: the frame's sync_file, if it has
/// one, and whether it was copied rather than drawn.
type Copied = Box<dyn FnOnce(Result<(Option<std::os::fd::OwnedFd>, bool), String>) + Send>;

enum Message {
    Create { id: SurfaceId, display: Raw, surface: Raw },
    Offscreen(SurfaceId),
    /// `quiet`: nothing changed, nothing is presented (`commit(false)`).
    Draw { id: SurfaceId, width: u32, height: u32, list: Box<DrawList>, commit: Commit, quiet: bool },
    /// With a sender, answered once the swapchain is gone.
    Destroy { id: SurfaceId, done: Option<std::sync::mpsc::Sender<()>> },
    Bring { buffer: u64, what: external::External, reply: mpsc::Sender<Result<(), String>> },
    Name { key: u64, buffer: u64, before: Option<u64> },
    Changed { key: u64, change: Change },
    DropBuffer(u64),
    WhenDone(Box<dyn FnOnce() + Send>),
    DrawInto { buffer: external::Dmabuf, list: Box<DrawList>, reply: mpsc::Sender<Result<std::time::Duration, String>> },
    KeepTarget { key: u64, buffer: external::Dmabuf, owner: u32, reply: mpsc::Sender<Result<(), String>> },
    Encode { owner: u32, encoding: Encoding },
    Describe { key: u64, colour: Option<Colour> },
    ForgetTarget(u64),
    /// What waits to be taken again let go now: nothing is being drawn.
    Trim,
    DrawKept { key: u64, list: Box<DrawList>, done: Box<dyn FnOnce(Result<std::time::Duration, String>) + Send> },
    DrawKeptFenced { key: u64, list: Box<DrawList>, done: Box<dyn FnOnce(Result<Option<std::os::fd::OwnedFd>, String>) + Send> },
    CopyKept { key: u64, from: Vec<u32>, list: Box<DrawList>, fenced: bool, done: Copied },
    Formats(mpsc::Sender<Vec<(u32, u64)>>),
    /// Drawn into a texture of its own and read back: straight RGBA.
    Snapshot { width: u32, height: u32, list: Box<DrawList>, reply: mpsc::Sender<Result<Vec<u8>, String>> },
    SnapshotEncoded { width: u32, height: u32, list: Box<DrawList>, encoding: Encoding, reply: mpsc::Sender<Result<Vec<u32>, String>> },
}

/// One surface's last frames as the render thread measured them, for the
/// profiling overlay.
#[derive(Clone, Debug, Default)]
pub struct SurfaceStats {
    pub frames: u64,
    /// Frames drawn in the last second.
    pub fps: f32,
    /// The last frame's drawing, and its wait for a buffer, milliseconds.
    pub render_ms: f32,
    pub wait_ms: f32,
    /// What the last frame drew again, physical pixels (x, y, width,
    /// height); the whole surface for a whole frame, none for nothing.
    pub damage: Option<[u32; 4]>,
    /// Drawn into a canvas of its own, only what changes.
    pub canvas: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub surfaces: HashMap<SurfaceId, SurfaceStats>,
    /// Textures kept (pictures, blurred subtrees) and the bytes of those,
    /// the distance fields' atlas and the canvases together.
    pub textures: usize,
    pub texture_bytes: u64,
}

pub(crate) type SharedStats = Arc<Mutex<Stats>>;

/// Whether the frame of `id` at the head of the line is already replaced: a
/// later one of the same surface waits behind it, with the surface neither
/// made nor destroyed in between. Drawn late it would only show what is no
/// longer so, and hold up the one that is.
fn replaced(id: SurfaceId, waiting: &VecDeque<Message>) -> bool {
    for message in waiting {
        match message {
            Message::Draw { id: other, .. } if *other == id => return true,
            Message::Create { id: other, .. } | Message::Offscreen(other) | Message::Destroy { id: other, .. } if *other == id => return false,
            _ => {}
        }
    }
    false
}

/// Pictures handed to the render thread from anywhere: what
/// [`Renderer::bring`], [`Renderer::name`] and [`Renderer::drop_buffer`] do,
/// for a part of the program that has no renderer of its own (a video
/// player's frames, `genoma-script`).
#[derive(Clone)]
pub struct Pictures {
    tx: mpsc::Sender<Message>,
    /// The PCI bus id of the GPU that draws ("0000:03:00.0"), if known.
    pci: String,
    largest: u32,
}

impl Pictures {
    /// The GPU that draws, by its PCI bus id: what makes a picture there
    /// (a video decoder) should be on the same one.
    pub fn pci(&self) -> &str {
        &self.pci
    }

    /// The longest side a picture brought may have: past it, `bring`
    /// refuses it.
    pub fn largest(&self) -> u32 {
        self.largest
    }

    /// The (DRM format, modifier) pairs `bring` takes as dmabufs.
    pub fn formats(&self) -> Vec<(u32, u64)> {
        let (reply, answer) = mpsc::channel();
        let _ = self.tx.send(Message::Formats(reply));
        answer.recv().unwrap_or_default()
    }

    /// A picture made elsewhere, kept as `buffer` (replacing what it held).
    pub fn bring(&self, buffer: u64, what: external::External) -> Result<(), String> {
        let (reply, answer) = mpsc::channel();
        let _ = self.tx.send(Message::Bring { buffer, what, reply });
        answer.recv().unwrap_or_else(|e| Err(e.to_string()))
    }

    /// Images of `key` show `buffer` from now on, and `before` nothing.
    pub fn name(&self, key: u64, buffer: u64, before: Option<u64>) {
        let _ = self.tx.send(Message::Name { key, buffer, before });
    }

    /// `list` drawn at this size and read back, as [`Renderer::snapshot`]
    /// does, without waiting here: the answer comes by itself.
    pub fn snapshot(&self, width: u32, height: u32, list: DrawList) -> mpsc::Receiver<Result<Vec<u8>, String>> {
        let (reply, answer) = mpsc::channel();
        let _ = self.tx.send(Message::Snapshot { width, height, list: Box::new(list), reply });
        answer
    }

    /// The buffer is done with, and every key that showed it.
    pub fn drop_buffer(&self, buffer: u64) {
        let _ = self.tx.send(Message::DropBuffer(buffer));
    }
}

/// The main thread's handle on the render thread.
pub struct Renderer {
    tx: mpsc::Sender<Message>,
    info: wgpu::AdapterInfo,
    /// The longest side a texture may have.
    largest: u32,
    stats: SharedStats,
}

impl Renderer {
    /// Starts the render thread and opens the device there, on the adapter at
    /// `pci_bus_id` when one matches (see [`gpu::Gpu::new`]).
    pub fn spawn(pci_bus_id: Option<String>, fonts: Fonts) -> Result<Renderer, Error> {
        let (tx, rx) = mpsc::channel::<Message>();
        let (ready_tx, ready_rx) = mpsc::channel();
        let stats: SharedStats = Arc::default();
        let shared = stats.clone();
        thread::Builder::new()
            .name("genoma-render".into())
            .spawn(move || {
                // The driver runs here: its crash is told from this stack.
                genoma_crash::roomy_stack();
                let mut gpu = match gpu::Gpu::new(pci_bus_id.as_deref(), fonts, shared) {
                    Ok(gpu) => {
                        let _ = ready_tx.send(Ok((gpu.adapter_info(), gpu.largest_texture())));
                        gpu
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                // Blocks between messages: no message, no work. What waits
                // is looked at before each is taken, so a surface asked for
                // faster than it can be drawn skips frames rather than
                // falling behind.
                let mut waiting: VecDeque<Message> = VecDeque::new();
                loop {
                    if waiting.is_empty() {
                        match rx.recv() {
                            Ok(message) => waiting.push_back(message),
                            Err(_) => return,
                        }
                    }
                    waiting.extend(rx.try_iter());
                    let Some(message) = waiting.pop_front() else { continue };
                    match message {
                        Message::Create { id, display, surface } => {
                            if let Err(e) = unsafe { gpu.create_target(id, display.0, surface.0) } {
                                log::error!("surface {id}: {e}");
                            }
                        }
                        Message::Offscreen(id) => gpu.create_offscreen(id),
                        Message::Draw { id, .. } if replaced(id, &waiting) => {}
                        Message::Draw { id, width, height, list, commit, quiet } => {
                            gpu.draw(id, width, height, *list, commit, quiet)
                        }
                        Message::Bring { buffer, what, reply } => {
                            let _ = reply.send(gpu.bring(buffer, what));
                        }
                        Message::Changed { key, change } => gpu.changed(key, change),
                        Message::Name { key, buffer, before } => {
                            gpu.name(key, buffer, before);
                        }
                        Message::DropBuffer(b) => gpu.externals().drop_buffer(b),
                        Message::WhenDone(f) => gpu.when_done(f),
                        Message::DrawInto { buffer, list, reply } => {
                            let _ = reply.send(gpu.draw_into(buffer, *list));
                        }
                        Message::KeepTarget { key, buffer, owner, reply } => {
                            let _ = reply.send(gpu.keep_target(key, buffer, owner));
                        }
                        Message::ForgetTarget(key) => gpu.forget_target(key),
                        Message::Trim => gpu.trim(),
                        Message::Encode { owner, encoding } => gpu.set_encoding(owner, encoding),
                        Message::Describe { key, colour } => gpu.describe(key, colour),
                        Message::DrawKept { key, list, done } => done(gpu.draw_kept(key, *list)),
                        Message::DrawKeptFenced { key, list, done } => done(gpu.draw_kept_fenced(key, *list)),
                        Message::CopyKept { key, from, list, fenced, done } => done(gpu.copy_kept(key, &from, *list, fenced)),
                        Message::Formats(reply) => {
                            let _ = reply.send(gpu.formats());
                        }
                        Message::Snapshot { width, height, list, reply } => {
                            let _ = reply.send(gpu.snapshot(width, height, &list));
                        }
                        Message::SnapshotEncoded { width, height, list, encoding, reply } => {
                            let _ = reply.send(gpu.snapshot_encoded(width, height, &list, encoding));
                        }
                        Message::Destroy { id, done } => {
                            gpu.destroy_target(id);
                            if let Some(done) = done {
                                let _ = done.send(());
                            }
                        }
                    }
                }
            })
            .map_err(|_| Error::Thread)?;
        let (info, largest) = ready_rx.recv().map_err(|_| Error::Thread)??;
        Ok(Renderer { tx, info, largest, stats })
    }

    /// What the render thread last measured, for the profiling overlay.
    pub fn stats(&self) -> Stats {
        self.stats.lock().unwrap().clone()
    }

    pub fn adapter_info(&self) -> &wgpu::AdapterInfo {
        &self.info
    }

    /// Makes a swapchain for a Wayland surface.
    ///
    /// # Safety
    /// `display` and `surface` must be a live `wl_display` and `wl_surface`
    /// that outlive the target, which lasts until [`Renderer::destroy_target`].
    pub unsafe fn create_target(&self, id: SurfaceId, display: NonNull<c_void>, surface: NonNull<c_void>) {
        let _ = self.tx.send(Message::Create { id, display: Raw(display), surface: Raw(surface) });
    }

    /// A target `id` drawn into a texture nobody shows: frames are drawn as
    /// a surface's, nothing is presented. A compositor without a screen
    /// draws there, so its tests measure real drawing.
    pub fn offscreen(&self, id: SurfaceId) {
        let _ = self.tx.send(Message::Offscreen(id));
    }

    /// Draws `list` on the surface at `width`×`height` physical pixels.
    /// What the surface's state must say with exactly this frame (a frame
    /// callback, a viewport) is requested by `commit`. A frame still waiting
    /// when the next one comes is dropped, `commit` and all.
    pub fn draw(&self, id: SurfaceId, width: u32, height: u32, list: DrawList, commit: Commit) {
        let _ = self.tx.send(Message::Draw { id, width, height, list: Box::new(list), commit, quiet: false });
    }

    /// [`Renderer::draw`], but a list the same as the last one drawn there
    /// presents nothing: only its commit is made (`commit(false)`). For a
    /// surface whose moving part somebody else shows (a video in a
    /// subsurface).
    pub fn draw_changes(&self, id: SurfaceId, width: u32, height: u32, list: DrawList, commit: Commit) {
        let _ = self.tx.send(Message::Draw { id, width, height, list: Box::new(list), commit, quiet: true });
    }

    /// `list` drawn at this size into a texture rather than a surface, and
    /// read back: RGBA, straight alpha, a row after another. What
    /// `genoma snapshot` writes as a picture; it waits for the GPU.
    pub fn snapshot(&self, width: u32, height: u32, list: DrawList) -> Result<Vec<u8>, String> {
        let (reply, answer) = mpsc::channel();
        self.tx.send(Message::Snapshot { width, height, list: Box::new(list), reply }).map_err(|_| "the render thread is gone".to_owned())?;
        answer.recv().map_err(|_| "the render thread is gone".to_owned())?
    }

    /// `list` drawn as a screen in `encoding` is, into a 10-bit picture,
    /// and read back: one word a pixel, red in the lowest ten bits, then
    /// green, blue, and two of alpha.
    pub fn snapshot_encoded(&self, width: u32, height: u32, list: DrawList, encoding: Encoding) -> Result<Vec<u32>, String> {
        let (reply, answer) = mpsc::channel();
        self.tx.send(Message::SnapshotEncoded { width, height, list: Box::new(list), encoding, reply }).map_err(|_| "the render thread is gone".to_owned())?;
        answer.recv().map_err(|_| "the render thread is gone".to_owned())?
    }

    /// The (DRM format, modifier) pairs [`Renderer::bring`] takes.
    pub fn formats(&self) -> Vec<(u32, u64)> {
        let (reply, answer) = mpsc::channel();
        let _ = self.tx.send(Message::Formats(reply));
        answer.recv().unwrap_or_default()
    }

    /// A handle that brings and names pictures, for others to keep.
    pub fn pictures(&self) -> Pictures {
        Pictures { tx: self.tx.clone(), pci: self.info.device_pci_bus_id.clone(), largest: self.largest }
    }

    /// A picture made elsewhere, kept as `buffer`.
    pub fn bring(&self, buffer: u64, what: external::External) -> Result<(), String> {
        let (reply, answer) = mpsc::channel();
        let _ = self.tx.send(Message::Bring { buffer, what, reply });
        answer.recv().unwrap_or_else(|e| Err(e.to_string()))
    }

    /// Images of `key` show `buffer` from now on, and `before` nothing.
    pub fn name(&self, key: u64, buffer: u64, before: Option<u64>) {
        let _ = self.tx.send(Message::Name { key, buffer, before });
    }

    /// The picture of `key`, `size` pixels, differs from the one of `before`
    /// (as large, decoded the same) only inside `rects`, in its own pixels:
    /// a frame that shows it where the last showed that one is drawn again
    /// there alone. Told before the frame; untold, the whole picture is.
    pub fn changed(&self, key: u64, before: u64, size: [u32; 2], rects: &[[u32; 4]]) {
        let change = Change { before, size, rects: Rects::of(rects.iter().copied()) };
        let _ = self.tx.send(Message::Changed { key, change });
    }

    pub fn drop_buffer(&self, buffer: u64) {
        let _ = self.tx.send(Message::DropBuffer(buffer));
    }

    /// `f` once the GPU is done with all that was sent before.
    pub fn when_done(&self, f: impl FnOnce() + Send + 'static) {
        let _ = self.tx.send(Message::WhenDone(Box::new(f)));
    }

    /// `list` drawn into a buffer of somebody else's (a screen's), and how
    /// long it took. Waits for the GPU before answering: enough for trials;
    /// a compositor's frames will hand the display a fence instead.
    pub fn draw_into(&self, buffer: external::Dmabuf, list: DrawList) -> Result<std::time::Duration, String> {
        let (reply, answer) = mpsc::channel();
        let _ = self.tx.send(Message::DrawInto { buffer, list: Box::new(list), reply });
        answer.recv().unwrap_or_else(|e| Err(e.to_string()))
    }

    /// A buffer of somebody else's (one of a screen's few) kept as a target
    /// under `key`, imported once: `draw_kept` draws into it. `owner` says
    /// whose it is (a screen, a cast; below 2^24): the buffers of one owner
    /// share what it draws with (blur, frosts, groups' sheets, a canvas),
    /// two owners never do. Between two frames it is the renderer's alone to
    /// write: the next one changes only what is older in it. Written by
    /// somebody else, it is kept anew.
    pub fn keep_target(&self, key: u64, buffer: external::Dmabuf, owner: u32) -> Result<(), String> {
        let (reply, answer) = mpsc::channel();
        let _ = self.tx.send(Message::KeepTarget { key, buffer, owner, reply });
        answer.recv().unwrap_or_else(|e| Err(e.to_string()))
    }

    /// What the picture named `key` (`name`) is, when it is not SDR in
    /// sRGB primaries: an HDR client's buffer, decoded as it is drawn. It
    /// goes with the key (`name` with it as `before`, or None, forgets it).
    pub fn describe(&self, key: u64, colour: Option<Colour>) {
        let _ = self.tx.send(Message::Describe { key, colour });
    }

    /// `owner`'s buffers (a screen's) encoded as `encoding` from its next
    /// frame: [`Encoding::Pq`] for a screen in HDR, whose buffers are then
    /// 10-bit (`AB30`, `XB30`); [`Encoding::Profile`] for one whose ICC
    /// profile is known.
    pub fn encode(&self, owner: u32, encoding: Encoding) {
        let _ = self.tx.send(Message::Encode { owner, encoding });
    }

    /// Textures kept to be taken again (groups' and frosts' sheets, which
    /// wait a number of frames drawn) let go at once: for a caller that
    /// has stopped drawing, whose frames would never come to free them
    /// (a compositor at rest after a window's animation).
    pub fn trim(&self) {
        let _ = self.tx.send(Message::Trim);
    }

    /// The target kept under `key` let go of.
    pub fn forget_target(&self, key: u64) {
        let _ = self.tx.send(Message::ForgetTarget(key));
    }

    /// `list` drawn into the target kept under `key`, without waiting:
    /// `done` is called on the render thread once the GPU has finished it,
    /// with how long that took. The caller's loop goes on meanwhile (a
    /// compositor's input and clients), where `draw_into` held it.
    pub fn draw_kept(&self, key: u64, list: DrawList, done: impl FnOnce(Result<std::time::Duration, String>) + Send + 'static) {
        let _ = self.tx.send(Message::DrawKept { key, list: Box::new(list), done: Box::new(done) });
    }

    /// `list` drawn into the target kept under `key`, and not waited for
    /// at all: `done` is called on the render thread once it is submitted,
    /// with a sync_file the GPU signals when it has finished (a screen's
    /// flip waits on it itself, `IN_FENCE_FD`). None when it is finished
    /// already, or when the device cannot export one (then it was waited
    /// for, as `draw_kept` does).
    pub fn draw_kept_fenced(&self, key: u64, list: DrawList, done: impl FnOnce(Result<Option<std::os::fd::OwnedFd>, String>) + Send + 'static) {
        let _ = self.tx.send(Message::DrawKeptFenced { key, list: Box::new(list), done: Box::new(done) });
    }

    /// What `list` shows put into the target kept under `key` by copying a
    /// frame already drawn instead of drawing it again: the last one of the
    /// first of the owners `from` (`keep_target`) that has one of this size
    /// and is not in HDR. The caller answers for it being the same picture,
    /// but for `list`'s part and what is above it, which are its own: a
    /// screen's cast, copied from the frame the screen was just sent. With
    /// none to copy `list` is drawn, so it is always whole. `fenced`: as
    /// `draw_kept_fenced`; else `done` comes once the GPU has finished.
    pub fn copy_kept(&self, key: u64, from: Vec<u32>, list: DrawList, fenced: bool, done: impl FnOnce(Result<(Option<std::os::fd::OwnedFd>, bool), String>) + Send + 'static) {
        let _ = self.tx.send(Message::CopyKept { key, from, list: Box::new(list), fenced, done: Box::new(done) });
    }

    pub fn destroy_target(&self, id: SurfaceId) {
        let _ = self.tx.send(Message::Destroy { id, done: None });
    }

    /// Destroys the target and waits until the renderer has let go of the
    /// surface, every frame sent before included: the surface itself can
    /// then be destroyed. A surface destroyed while the renderer still
    /// presents to it is a protocol error, and the end of the connection.
    pub fn destroy_target_now(&self, id: SurfaceId) {
        let (done, wait) = std::sync::mpsc::channel();
        if self.tx.send(Message::Destroy { id, done: Some(done) }).is_ok() {
            let _ = wait.recv_timeout(std::time::Duration::from_secs(2));
        }
    }
}

pub(crate) fn raw_handles(
    display: NonNull<c_void>,
    surface: NonNull<c_void>,
) -> wgpu::SurfaceTargetUnsafe {
    wgpu::SurfaceTargetUnsafe::RawHandle {
        raw_display_handle: Some(RawDisplayHandle::Wayland(WaylandDisplayHandle::new(display))),
        raw_window_handle: RawWindowHandle::Wayland(WaylandWindowHandle::new(surface)),
    }
}

#[cfg(test)]
mod tests {
    /// Layers end where they would if every item were held against each one
    /// before it, in lists that are scaled and joined too.
    #[test]
    fn what_is_skipped_changes_no_layer() {
        let mut seed = 7u32;
        let mut next = |n: u32| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 8) % n
        };
        let mut splits = 0;
        for _ in 0..200 {
            let (mut quick, mut whole) = (super::DrawList::default(), super::DrawList::default());
            for step in 0..60 {
                if step == 20 {
                    quick = quick.scaled(1.5);
                    whole = whole.scaled(1.5);
                } else if step == 40 {
                    let (mut a, mut b) = (super::DrawList::default(), super::DrawList::default());
                    a.append(quick);
                    b.append(whole);
                    (quick, whole) = (a, b);
                }
                let (rank, x, y) = (next(6) as u8, next(300) as f32, next(300) as f32);
                let b = [x, y, x + 1.0 + next(40) as f32, y + 1.0 + next(40) as f32];
                whole.span = [Some([f32::NEG_INFINITY, f32::NEG_INFINITY, f32::INFINITY, f32::INFINITY]); 6];
                quick.order(rank, b);
                whole.order(rank, b);
                assert_eq!(quick.over, whole.over);
                if step == 50 {
                    // Off the wire, it goes on the same.
                    let (bytes, _) = crate::wire::Encoder::default().encode(&quick);
                    let fonts = std::sync::Arc::new(std::sync::Mutex::new(cosmic_text::FontSystem::new_with_fonts(std::iter::empty())));
                    quick = crate::wire::Decoder::new(fonts).decode(&bytes).unwrap();
                }
                splits += usize::from(quick.over.len() < 2);
            }
        }
        assert!(splits > 200, "layers did end");
    }

    /// A turned picture drawn into a texture whose corner is at (dx, dy)
    /// lands where it did on the surface, less (dx, dy): a turn and a
    /// perspective both (a rotated mask was drawn nowhere).
    #[test]
    fn a_turned_item_moved_into_a_picture_lands_where_it_did() {
        let apply = |m: &[[f32; 4]; 4], p: [f32; 2]| {
            let v = [p[0], p[1], 0.0, 1.0];
            let q: Vec<f32> = m.iter().map(|row| row.iter().zip(v).map(|(a, b)| a * b).sum()).collect();
            [q[0] / q[3], q[1] / q[3]]
        };
        let (s, c) = 30f32.to_radians().sin_cos();
        // A turn about (120, 120), then a perspective.
        let turn = [[c, -s, 0.0, 120.0 - (c * 120.0 - s * 120.0)], [s, c, 0.0, 120.0 - (s * 120.0 + c * 120.0)], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];
        let persp = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0001, 0.0002, 0.0, 1.0]];
        for m in [turn, persp] {
            let (dx, dy) = (20.0, 35.0);
            let mut moved = m;
            super::moved_matrix(&mut moved, dx, dy);
            for p in [[100.0, 10.0], [190.0, 190.0], [10.0, 190.0]] {
                let was = apply(&m, p);
                let now = apply(&moved, [p[0] - dx, p[1] - dy]);
                assert!((now[0] - (was[0] - dx)).abs() < 1e-3 && (now[1] - (was[1] - dy)).abs() < 1e-3, "{was:?} → {now:?}");
            }
        }
    }

    /// A list moved takes its groups along: a frost's bounds (where it
    /// reads the surface) and a drawn group's own list.
    #[test]
    fn a_moved_list_takes_its_groups() {
        let mut inner = super::DrawList::default();
        inner.push_image(super::Image {
            key: 3,
            pixels: Default::default(),
            width: 10,
            height: 10,
            origin: [40.0, 50.0],
            size: [10.0, 10.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            radius: 0.0,
            alpha: 1.0,
            clip: super::Rect::NO_CLIP,
            fade: [0.0; 4],
            transform: super::Rect::IDENTITY,
            filter: super::Image::NO_FILTER,
            mask: None,
            blend: 0,
        });
        let mut list = super::DrawList::default();
        list.groups.push(super::Group { key: 1, list: super::DrawList::default(), bounds: [100.0, 100.0, 200.0, 150.0], sigma: 4.0, passes: Vec::new(), live: true });
        list.groups.push(super::Group { key: 2, list: inner, bounds: [40.0, 50.0, 50.0, 60.0], sigma: 0.0, passes: Vec::new(), live: false });
        let moved = list.shifted(30.0, 20.0);
        assert_eq!(moved.groups[0].bounds, [70.0, 80.0, 170.0, 130.0]);
        assert_eq!(moved.groups[1].bounds, [10.0, 30.0, 20.0, 40.0]);
        assert_eq!(moved.groups[1].list.images[0].origin, [10.0, 30.0]);
    }

    /// A screen on its side: the upright picture's corners land where
    /// wl_output's transforms put them (counter-clockwise, flipped first).
    #[test]
    fn a_turned_picture_lands_as_wl_output_says() {
        let apply = |m: &[[f32; 4]; 4], p: [f32; 2]| [m[0][0] * p[0] + m[0][1] * p[1] + m[0][3], m[1][0] * p[0] + m[1][1] * p[1] + m[1][3]];
        let (w, h) = (40.0, 30.0);
        // The upright top-left corner, and where each transform puts it on
        // a target turned so (w × h, or h × w a quarter turn).
        let expected = [[0.0, 0.0], [0.0, w], [w, h], [h, 0.0], [w, 0.0], [0.0, 0.0], [0.0, h], [h, w]];
        for (turn, want) in expected.iter().enumerate() {
            let m = super::turn_matrix(turn as u8, [w, h]);
            assert_eq!(apply(&m, [0.0, 0.0]), *want, "turn {turn}");
            // The whole picture stays on the target.
            let [tw, th] = super::upright(turn as u8, [40, 30]).map(|v| v as f32);
            for p in [[0.0, 0.0], [w, 0.0], [0.0, h], [w, h]] {
                let q = apply(&m, p);
                assert!(q[0] >= 0.0 && q[0] <= tw && q[1] >= 0.0 && q[1] <= th, "turn {turn}: {p:?} → {q:?}");
            }
        }
    }

    /// A turned item in a list grown s times lands s times as far: a turn
    /// and a perspective both, for a rect's matrix (its points grown) and a
    /// path's (its points kept, the matrix growing them).
    #[test]
    fn a_turned_item_grown_lands_as_far_again() {
        let apply = |m: &[[f32; 4]; 4], p: [f32; 2]| {
            let v = [p[0], p[1], 0.0, 1.0];
            let q: Vec<f32> = m.iter().map(|row| row.iter().zip(v).map(|(a, b)| a * b).sum()).collect();
            [q[0] / q[3], q[1] / q[3]]
        };
        let (sn, c) = 30f32.to_radians().sin_cos();
        let turn = [[c, -sn, 0.0, 120.0 - (c * 120.0 - sn * 120.0)], [sn, c, 0.0, 120.0 - (sn * 120.0 + c * 120.0)], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];
        let persp = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0001, 0.0002, 0.0, 1.0]];
        for m in [turn, persp] {
            let s = 1.25;
            let mut list = super::DrawList::default();
            list.rects.push(super::Rect { transform: m, ..rect(0.0) });
            list.paths.push(super::Path {
                key: 0,
                mesh: Default::default(),
                origin: [0.0, 0.0],
                color: [1.0; 4],
                gradient: None,
                alpha: 1.0,
                clip: Rect::NO_CLIP,
                fade: [0.0; 4],
                transform: m,
            });
            let grown = list.scaled(s);
            for p in [[100.0, 10.0], [190.0, 190.0], [10.0, 190.0]] {
                let was = apply(&m, p);
                let rect = apply(&grown.rects[0].transform, [p[0] * s, p[1] * s]);
                let path = apply(&grown.paths[0].transform, p);
                for now in [rect, path] {
                    assert!((now[0] - was[0] * s).abs() < 1e-2 && (now[1] - was[1] * s).abs() < 1e-2, "{was:?} → {now:?}");
                }
            }
        }
    }

    /// Lengths grow with the list; what is not a length (a level, a
    /// phase, flags, colours, a sweep) stays.
    #[test]
    fn a_grown_rect_keeps_what_is_not_a_length() {
        let mut list = super::DrawList::default();
        list.rects.push(super::Rect {
            origin: [10.0, 20.0],
            size: [30.0, 40.0],
            radius: 8.0,
            rim: 1.0,
            level: 0.5,
            wave: [3.0, 40.0, 0.25, 6.0],
            arc: [0.1, 0.5, 4.0, 2.0],
            fill: [0.2, 0.3, 0.4, 1.0],
            clip: [0.0, 0.0, 100.0, 80.0],
            fade: [80.0, 10.0, 0.0, 1045.0],
            ..rect(0.0)
        });
        list.rects.push(super::Rect { cut: 5.0, wave: [2.0, 4.0, 6.0, 0.0], ..rect(0.0) });
        let grown = list.scaled(2.0);
        let r = &grown.rects[0];
        assert_eq!((r.origin, r.size, r.radius, r.rim, r.level), ([20.0, 40.0], [60.0, 80.0], 16.0, 2.0, 0.5));
        assert_eq!((r.wave, r.arc, r.fill), ([6.0, 80.0, 0.25, 6.0], [0.1, 0.5, 8.0, 4.0], [0.2, 0.3, 0.4, 1.0]));
        assert_eq!((r.clip, r.fade), ([0.0, 0.0, 200.0, 160.0], [160.0, 20.0, 0.0, 1045.0]));
        // A shadow's offset and spread.
        assert_eq!(grown.rects[1].wave, [4.0, 8.0, 12.0, 0.0]);
    }

    /// A picture lands on whole pixels edge to edge: two side by side at a
    /// fractional scale still meet, with neither gap nor overlap.
    #[test]
    fn grown_pictures_meet_on_whole_pixels() {
        let mut list = super::DrawList::default();
        list.push_image(super::Image { origin: [0.0, 0.0], size: [11.0, 7.0], ..image(0.0) });
        list.push_image(super::Image { origin: [11.0, 0.0], size: [11.0, 7.0], ..image(0.0) });
        let grown = list.scaled(1.5);
        let (a, b) = (&grown.images[0], &grown.images[1]);
        assert_eq!(a.origin, [0.0, 0.0]);
        assert_eq!(a.origin[0] + a.size[0], b.origin[0]);
        for v in [a.size[0], a.size[1], b.origin[0], b.size[0]] {
            assert_eq!(v, v.round());
        }
    }

    /// A whole picture (a window's buffer, drawn at round(size × scale) by
    /// its client) keeps that size wherever it stands, so its pixels land
    /// one to one: 750 at 1.25 from 10 is 938 wide, not 937 (950 − 13).
    #[test]
    fn a_grown_whole_picture_keeps_its_buffers_size() {
        let mut list = super::DrawList::default();
        list.push_image(super::Image { origin: [10.0, 0.0], size: [750.0, 840.0], ..image(0.0) });
        let grown = list.scaled(1.25);
        let i = &grown.images[0];
        assert_eq!((i.origin, i.size), ([13.0, 0.0], [938.0, 1050.0]));
    }

    /// A window's picture with its shadow cut off is drawn from the same
    /// pixels at the same places as the whole one, wherever it stands: a
    /// frame drawn one way and the next the other show no jump.
    #[test]
    fn a_grown_cut_picture_stays_on_the_wholes_pixels() {
        for s in [1.1, 1.25, 4.0 / 3.0, 1.5, 1.75] {
            for x in 0..40 {
                let whole = super::Image { origin: [x as f32, 2.0], size: [1026.0, 1148.0], ..image(0.0) };
                let mut list = super::DrawList::default();
                list.push_image(whole);
                let kept = list.clone().scaled(s);
                let c = [x as f32 + 10.0, 12.0, x as f32 + 1016.0, 1140.0];
                assert!(list.round_off(super::Layer::default(), c, 12.0));
                let cut = list.scaled(s);
                let (k, i) = (&kept.images[0], &cut.images[0]);
                for a in 0..2 {
                    // The whole's texel under each edge of the part.
                    for (at, uv) in [(i.origin[a], i.uv[a]), (i.origin[a] + i.size[a], i.uv[a + 2])] {
                        assert_eq!(at, at.round());
                        assert!((at - k.origin[a] - uv * k.size[a]).abs() < 0.01, "{s} {x}: {at} shows {}", uv * k.size[a]);
                    }
                }
            }
        }
    }

    /// A group is drawn at the new size, so it is a new texture: its key
    /// and every picture, mask and backdrop naming it change together;
    /// other pictures keep theirs (their pixels uploaded once).
    #[test]
    fn a_grown_group_is_named_anew_where_it_is_shown() {
        let mut list = super::DrawList::default();
        list.groups.push(super::Group { key: 7, list: super::DrawList::default(), bounds: [10.0, 10.0, 31.0, 21.0], sigma: 4.0, passes: Vec::new(), live: true });
        list.push_image(super::Image { key: 7, mask: Some(super::Mask::of(7)), ..image(10.0) });
        list.push_image(super::Image { key: 9, ..image(40.0) });
        let grown = list.scaled(1.5);
        let g = &grown.groups[0];
        assert_ne!(g.key, 7);
        assert_eq!((g.bounds, g.sigma), ([15.0, 15.0, 47.0, 32.0], 6.0));
        assert_eq!((grown.images[0].key, grown.images[0].mask.map(|m| m.key)), (g.key, Some(g.key)));
        assert_eq!(grown.images[1].key, 9);
        // At scale 1 nothing changes, keys least of all.
        assert_eq!(list_key(&super::DrawList::default().scaled(1.0)), list_key(&super::DrawList::default()));
    }

    fn list_key(list: &super::DrawList) -> u64 {
        list.groups.iter().map(|g| g.key).sum()
    }

    /// A distance field grown: its texels one a pixel again, its spread
    /// grown, its values kept (the edge still 0.5).
    #[test]
    fn a_grown_field_is_resampled() {
        let mut list = super::DrawList::default();
        let data: Vec<u8> = (0..16).map(|i| if i % 4 < 2 { 255 } else { 0 }).collect();
        list.fields.push(super::Field { key: 1, width: 4, height: 4, data: Arc::new(data) });
        let mut shapes = Rect::NO_SHAPES;
        shapes[0] = [5.0, 6.0, 2.0, 2.0];
        shapes[1] = [3.0, 2.0, 0.0, 0.0];
        list.rects.push(super::Rect { shapes, ..rect(0.0) });
        let grown = list.scaled(2.0);
        let f = &grown.fields[0];
        assert_eq!((f.width, f.height, f.data.len()), (8, 8, 64));
        assert_eq!((f.data[0], f.data[7]), (255, 0));
        assert_eq!(grown.rects[0].shapes[0], [10.0, 12.0, 4.0, 4.0]);
        assert_eq!(grown.rects[0].shapes[1][0], 6.0);
    }

    /// Text is grown through its scale, so glyphs are rasterised at the
    /// size they are seen; a shader node keeps its logical size.
    #[test]
    fn grown_text_and_shaders_take_the_scale() {
        let mut list = super::DrawList::default();
        list.texts.push(super::Text { buffer: Arc::new(cosmic_text::Buffer::new_empty(cosmic_text::Metrics::new(12.0, 16.0))), origin: [3.0, 4.0], scale: 1.0, color: [1.0; 4], clip: [0.0, 0.0, 10.0, 10.0] });
        let grown = list.scaled(1.5);
        assert_eq!((grown.texts[0].origin, grown.texts[0].scale, grown.texts[0].clip), ([4.5, 6.0], 1.5, [0.0, 0.0, 15.0, 15.0]));
    }

    /// The built-in pipelines' WGSL, checked as wgpu would at start: a
    /// mistake here otherwise shows first as a panic on the render thread.
    #[test]
    fn every_built_in_pipeline_compiles() {
        use wgpu::naga;
        for (name, source) in [
            ("rect", crate::rect::SHADER),
            ("image", crate::image::SHADER),
            ("path", crate::path::SHADER),
            ("particles", &crate::particles::draw_source()),
            ("particles step", &crate::particles::step_source()),
            ("shader agents", &crate::shader::agents_source()),
            ("blur", crate::blur::SOURCE),
        ] {
            let module = naga::front::wgsl::parse_str(source).unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(source)));
            naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all())
                .validate(&module)
                .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        }
    }

    use super::*;

    fn rect(x: f32) -> Rect {
        Rect { origin: [x, 0.0], size: [10.0, 10.0], clip: Rect::NO_CLIP, transform: Rect::IDENTITY, ..bytemuck::Zeroable::zeroed() }
    }

    fn image(x: f32) -> Image {
        Image {
            key: 0,
            pixels: Arc::new(Vec::new()),
            width: 1,
            height: 1,
            origin: [x, 0.0],
            size: [10.0, 10.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            radius: 0.0,
            alpha: 1.0,
            clip: Rect::NO_CLIP,
            fade: [0.0; 4],
            transform: Rect::IDENTITY,
            filter: Image::NO_FILTER,
            mask: None,
            blend: 0,
        }
    }

    #[test]
    fn a_frame_with_a_later_one_behind_it_is_dropped() {
        let draw = |id| Message::Draw { id, width: 1, height: 1, list: Box::default(), commit: Box::new(|_| {}), quiet: false };
        let line = |messages: Vec<Message>| VecDeque::from(messages);
        assert!(!replaced(1, &line(vec![])));
        assert!(replaced(1, &line(vec![draw(1)])));
        assert!(replaced(1, &line(vec![draw(2), draw(1)])));
        assert!(!replaced(1, &line(vec![draw(2)])));
        // A popup closed and opened again has its name: another surface.
        assert!(!replaced(1, &line(vec![Message::Destroy { id: 1, done: None }, draw(1)])));
        assert!(replaced(1, &line(vec![Message::Destroy { id: 2, done: None }, draw(1)])));
    }

    #[test]
    fn a_shape_over_a_picture_starts_a_layer() {
        let mut list = DrawList::default();
        list.push_image(image(0.0));
        list.push_rect(rect(5.0));
        assert_eq!(list.layers().count(), 2);
    }

    #[test]
    fn shapes_beside_each_other_stay_batched() {
        let mut list = DrawList::default();
        for i in 0..4 {
            list.push_rect(rect(i as f32 * 20.0));
            list.push_image(image(i as f32 * 20.0));
        }
        assert_eq!(list.layers().count(), 1);
    }

    #[test]
    fn what_is_raised_comes_last() {
        let mut list = DrawList::default();
        list.push_rect(rect(0.0));
        let mut upper = DrawList::default();
        upper.push_rect(rect(100.0));
        list.append(upper);
        let layers: Vec<_> = list.layers().collect();
        assert_eq!(layers.len(), 2);
        assert_eq!((layers[1].0.rects, layers[1].1.rects), (1, 2));
    }

    fn scene(moved: f32) -> DrawList {
        let mut list = DrawList::default();
        list.push_rect(rect(0.0));
        list.push_image(image(200.0));
        list.push_rect(rect(400.0 + moved));
        list
    }

    #[test]
    fn a_light_that_follows_the_pointer_is_drawn_again_when_it_moves() {
        let light = |x: f32| Shader {
            source: std::sync::Arc::new(String::new()),
            key: 1,
            origin: [0.0; 2],
            size: [100.0, 40.0],
            scale: 1.0,
            time: 0.0,
            alpha: 1.0,
            clip: [0.0, 0.0, 1.0e6, 1.0e6],
            fade: [0.0; 4],
            values: Vec::new(),
            transform: [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]],
            pointer: [x, 20.0, 1.0, 0.0],
            backdrop: None,
            sim: None,
            node: 1,
        };
        assert!(same_shader(&light(10.0), &light(10.0)));
        assert!(!same_shader(&light(30.0), &light(10.0)), "the pointer is part of what it draws");
    }

    #[test]
    fn the_same_frame_is_no_damage() {
        assert_eq!(scene(0.0).damage(&scene(0.0), [1000, 100]), Damage::None);
    }

    #[test]
    fn a_moved_shape_damages_where_it_was_and_is() {
        // At 400 and then 405, ten wide, a pixel past each side.
        assert_eq!(scene(5.0).damage(&scene(0.0), [1000, 100]), Damage::Within(Rects::one([399, 0, 17, 11])));
    }

    #[test]
    fn changes_far_apart_stay_apart() {
        let (mut a, mut b) = (DrawList::default(), DrawList::default());
        a.push_rect(rect(0.0));
        a.push_rect(rect(900.0));
        b.push_rect(rect(2.0));
        b.push_rect(rect(902.0));
        let Damage::Within(r) = b.damage(&a, [1000, 600]) else { panic!("two corners moving are not the whole surface") };
        assert_eq!(r.as_slice().len(), 2);
        assert!(r.area() < 1000);
    }

    #[test]
    fn rects_kept_are_few_and_hold_everything() {
        let mut r = Rects::one([0, 0, 4, 4]);
        for i in 1..20u32 {
            r.add([i * 50, i * 25, 4, 4]);
        }
        assert!(r.as_slice().len() <= 8);
        for i in 0..20u32 {
            assert!(r.covers([i * 50, i * 25, 4, 4]), "{i}");
        }
    }

    #[test]
    fn a_different_count_is_the_whole_surface() {
        let mut more = scene(0.0);
        more.push_rect(rect(600.0));
        assert_eq!(more.damage(&scene(0.0), [1000, 100]), Damage::Whole);
    }

    #[test]
    fn a_change_over_most_of_it_is_the_whole_surface() {
        let (mut a, mut b) = (DrawList::default(), DrawList::default());
        a.push_rect(rect(0.0));
        b.push_rect(rect(4.0));
        assert_eq!(b.damage(&a, [20, 12]), Damage::Whole);
    }

    #[test]
    fn within_keeps_only_what_paints_there() {
        let list = scene(0.0);
        let part = list.within([395, 0, 20, 10]);
        assert_eq!((part.rects.len(), part.images.len()), (1, 0));
        assert_eq!(part.rects[0].origin, [400.0, 0.0]);
        let part = list.within([0, 0, 1000, 10]);
        assert_eq!((part.rects.len(), part.images.len()), (2, 1));
    }

    #[test]
    fn within_keeps_the_layers_order() {
        // A shape over a picture: two layers, and both kept where they meet.
        let mut list = DrawList::default();
        list.push_image(image(0.0));
        list.push_rect(rect(5.0));
        let part = list.within([0, 0, 20, 10]);
        let layers: Vec<_> = part.layers().collect();
        assert_eq!(layers.len(), 2);
        assert_eq!((layers[0].1.images, layers[1].0.rects, layers[1].1.rects), (1, 0, 1));
    }
}
