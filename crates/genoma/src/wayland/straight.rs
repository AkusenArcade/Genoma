//! A video handed to the compositor as it was decoded (docs/1.0-plan.md,
//! step 5): its dmabuf in a `wl_subsurface` over the surface, instead of
//! drawn into the surface's own picture. Genoma draws nothing while it
//! plays, and a compositor may show it on a plane of its own.
//!
//! Frame by frame, and only where nobody could tell: a player's frame drawn
//! plainly with nothing over it (`DrawList::lift`), on whole logical units,
//! in a format the compositor takes. A control over it, a rounded corner, a
//! fade, and that frame is drawn with the rest as ever. The subsurface is
//! synchronised and told on the render thread right before the surface's
//! own commit, so the two ways change over in one frame.
//!
//! `GENOMA_VIDEO=drawn` turns it off.

use std::{
    any::Any,
    collections::{HashMap, HashSet},
    os::fd::AsFd,
    sync::{Arc, Mutex},
};

use genoma_render::{DrawList, Image};
use genoma_script::video;
use smithay_client_toolkit::{
    compositor::{CompositorState, Region},
    dispatch2::Dispatch2,
    dmabuf::DmabufFeedback,
    reexports::{
        client::{
            Connection, QueueHandle,
            globals::GlobalList,
            protocol::{wl_buffer, wl_region::WlRegion, wl_subcompositor::WlSubcompositor, wl_subsurface::WlSubsurface, wl_surface::WlSurface},
        },
        protocols::wp::{
            linux_dmabuf::zv1::client::{zwp_linux_buffer_params_v1::Flags, zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1},
            viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
        },
    },
};

use super::{App, Ignore, Surface};

/// The frames the compositor reads, by buffer: their memory stays out of the
/// decoder's hands until it is given back.
type Lent = Arc<Mutex<HashMap<u64, Arc<dyn Any + Send + Sync>>>>;

/// What the app knows of it, whatever the surface.
#[derive(Default)]
pub(super) struct Straights {
    subcompositor: Option<WlSubcompositor>,
    dmabuf: Option<ZwpLinuxDmabufV1>,
    /// The (DRM format, modifier) pairs the compositor takes: creating a
    /// buffer of another is a protocol error.
    formats: HashSet<(u32, u64)>,
    buffers: HashMap<u64, wl_buffer::WlBuffer>,
    lent: Lent,
    /// Buffers their player let go of while the compositor had them.
    leaving: HashSet<u64>,
}

/// A surface's subsurface, made the first time a video can be in it.
pub(super) struct Straight {
    surface: WlSurface,
    sub: WlSubsurface,
    viewport: WpViewport,
    on: Arc<Mutex<Option<Shown>>>,
}

/// Where a frame shows: x, y, width, height on the surface, logical; and
/// the part of it seen, in its own pixels.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Place {
    at: [i32; 4],
    part: [f64; 4],
}

struct Shown {
    key: u64,
    place: Place,
}

/// A frame to show with a commit.
struct Frame {
    key: u64,
    id: u64,
    buffer: wl_buffer::WlBuffer,
    held: Arc<dyn Any + Send + Sync>,
    place: Place,
    opaque: Option<WlRegion>,
}

/// What a surface's commit tells its subsurface: a frame, or nothing in it.
pub(super) struct Told {
    straight: (WlSurface, WlSubsurface, WpViewport, Arc<Mutex<Option<Shown>>>),
    frame: Option<Frame>,
    lent: Lent,
}

impl Told {
    /// A frame is in it, and none is drawn.
    pub(super) fn shows(&self) -> bool {
        self.frame.is_some()
    }

    /// Right before the surface's commit, on whichever thread makes it.
    pub(super) fn tell(self) {
        let (surface, sub, viewport, on) = self.straight;
        let Ok(mut on) = on.lock() else { return };
        let Some(frame) = self.frame else {
            if on.take().is_some() {
                surface.attach(None, 0, 0);
                surface.commit();
            }
            return;
        };
        let placed = on.as_ref().is_some_and(|s| s.place == frame.place);
        let same = on.as_ref().is_some_and(|s| s.key == frame.key);
        if !placed {
            let ([x, y, w, h], [px, py, pw, ph]) = (frame.place.at, frame.place.part);
            sub.set_position(x, y);
            viewport.set_destination(w, h);
            viewport.set_source(px, py, pw, ph);
            surface.set_opaque_region(frame.opaque.as_ref());
        }
        if let Some(region) = frame.opaque {
            region.destroy();
        }
        if !placed || !same {
            // Moved alone, the same picture is given again: Hyprland keeps
            // cutting it to its last size until it gets a buffer.
            if let Ok(mut lent) = self.lent.lock() {
                lent.insert(frame.id, frame.held);
            }
            surface.attach(Some(&frame.buffer), 0, 0);
            surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
            surface.commit();
        }
        *on = Some(Shown { key: frame.key, place: frame.place });
    }
}

impl Drop for Straight {
    fn drop(&mut self) {
        self.viewport.destroy();
        self.sub.destroy();
        self.surface.destroy();
    }
}

struct BufferOf(u64);

impl Dispatch2<wl_buffer::WlBuffer, App> for BufferOf {
    fn event(&self, app: &mut App, _: &wl_buffer::WlBuffer, event: wl_buffer::Event, _: &Connection, _: &QueueHandle<App>) {
        if let wl_buffer::Event::Release = event {
            if let Ok(mut lent) = app.straights.lent.lock() {
                lent.remove(&self.0);
            }
            if app.straights.leaving.remove(&self.0)
                && let Some(b) = app.straights.buffers.remove(&self.0)
            {
                b.destroy();
            }
        }
    }
}

/// The place on the surface of a picture drawn at `origin`, `size` physical
/// pixels, `uv` of a buffer `whole` pixels large: only when it is on whole
/// logical units, as a subsurface has to be, and on the surface.
fn place(origin: [f32; 2], size: [f32; 2], uv: [f32; 4], whole: (u32, u32), scale: f64, logical: (u32, u32)) -> Option<Place> {
    let mut at = [0; 4];
    for (i, v) in [origin[0], origin[1], size[0], size[1]].into_iter().enumerate() {
        // An edge the pixel nearest a unit: a scale such as 1.25 has few
        // units on whole pixels, and a compositor rounds the same way.
        let edge = if i < 2 { f64::from(v) } else { f64::from(origin[i - 2] + v) };
        let unit = (edge / scale).round();
        if (edge - unit * scale).abs() > 0.51 {
            return None;
        }
        at[i] = unit as i32 - if i < 2 { 0 } else { at[i - 2] };
    }
    if at[0] < 0 || at[1] < 0 || at[2] < 1 || at[3] < 1 || at[0] + at[2] > logical.0 as i32 || at[1] + at[3] > logical.1 as i32 {
        return None;
    }
    // In 256ths, as the protocol counts them, and never past the buffer.
    let (w, h) = (f64::from(whole.0), f64::from(whole.1));
    let fixed = |v: f64| (v * 256.0).round() / 256.0;
    let (x, y) = (fixed(f64::from(uv[0]) * w).clamp(0.0, w), fixed(f64::from(uv[1]) * h).clamp(0.0, h));
    let (pw, ph) = (fixed(f64::from(uv[2] - uv[0]) * w).min(w - x), fixed(f64::from(uv[3] - uv[1]) * h).min(h - y));
    (pw > 0.0 && ph > 0.0).then_some(Place { at, part: [x, y, pw, ph] })
}

impl Straights {
    pub(super) fn bind(&mut self, globals: &GlobalList, qh: &QueueHandle<App>) {
        if std::env::var("GENOMA_VIDEO").is_ok_and(|v| v == "drawn") {
            return;
        }
        self.subcompositor = globals.bind(qh, 1..=1, Ignore).ok();
        // The version whose buffers are made at once; the formats come from
        // the feedback of the toolkit's own.
        self.dmabuf = globals.bind(qh, 3..=3, Ignore).ok();
    }

    pub(super) fn take_formats(&mut self, feedback: &DmabufFeedback) {
        let table = feedback.format_table();
        self.formats = feedback
            .tranches()
            .iter()
            .flat_map(|t| t.formats.iter())
            .filter_map(|i| table.get(*i as usize))
            .map(|f| (f.format, f.modifier))
            .collect();
    }

    /// Buffers no player has any more.
    fn let_go(&mut self) {
        for id in video::gone() {
            if self.lent.lock().is_ok_and(|l| l.contains_key(&id)) {
                self.leaving.insert(id);
            } else if let Some(b) = self.buffers.remove(&id) {
                b.destroy();
            }
        }
    }
}

/// What making a subsurface takes.
pub(super) struct Hands<'a> {
    pub(super) compositor: &'a CompositorState,
    pub(super) viewporter: Option<&'a WpViewporter>,
    pub(super) qh: &'a QueueHandle<App>,
}

impl Straights {
    /// The video of a surface's next frame taken out of its list, if one
    /// can go to the compositor as it is; or its subsurface emptied, if one
    /// was there. `None`: nothing to tell with the commit.
    pub(super) fn straighten(&mut self, s: &mut Surface, list: &mut DrawList, hands: Hands) -> Option<Told> {
        self.let_go();
        let (Some(subcompositor), Some(dmabuf), Some(viewporter)) = (&self.subcompositor, &self.dmabuf, hands.viewporter) else { return None };
        let qh = hands.qh;
        let (scale, logical) = (s.scale, s.logical);
        let mut frame = None;
        // On Stroma a layer surface's list is drawn by Stroma itself.
        if s.listed.is_none() && !s.asleep && video::any_straight() {
            let placed = |image: &Image| {
                video::straight(image.key, |v| {
                    self.formats.contains(&(v.fourcc, v.modifier)).then(|| place(image.origin, image.size, image.uv, (v.width, v.height), scale, logical))?
                })
                .flatten()
            };
            if let Some(image) = list.lift(|image| placed(image).is_some())
                && let Some(place) = placed(&image)
            {
                let buffers = &mut self.buffers;
                frame = video::straight(image.key, |v| {
                    let buffer = buffers.entry(v.buffer).or_insert_with(|| {
                        let params = dmabuf.create_params(qh, Ignore);
                        params.add(v.fd.as_fd(), 0, v.offset, v.stride, (v.modifier >> 32) as u32, v.modifier as u32);
                        let buffer = params.create_immed(v.width as i32, v.height as i32, v.fourcc, Flags::empty(), qh, BufferOf(v.buffer));
                        params.destroy();
                        buffer
                    });
                    Frame { key: image.key, id: v.buffer, buffer: buffer.clone(), held: v.held.clone(), place, opaque: None }
                });
            }
        }
        if s.straight.is_none() {
            frame.as_ref()?;
            let parent = s.role.wl_surface()?.clone();
            let surface = hands.compositor.wl_compositor().create_surface(qh, Ignore);
            let sub = subcompositor.get_subsurface(&surface, &parent, qh, Ignore);
            let viewport = viewporter.get_viewport(&surface, qh, Ignore);
            // The pointer passes to the surface under it.
            if let Ok(none) = Region::new(hands.compositor) {
                surface.set_input_region(Some(none.wl_region()));
            }
            log::debug!("surface {}: a video goes straight to the compositor", s.id);
            s.straight = Some(Straight { surface, sub, viewport, on: Arc::default() });
        }
        let to = s.straight.as_ref()?;
        if let Some(f) = &mut frame
            && to.on.lock().ok()?.as_ref().is_none_or(|on| on.place != f.place)
        {
            let region = hands.compositor.wl_compositor().create_region(qh, Ignore);
            region.add(0, 0, f.place.at[2], f.place.at[3]);
            f.opaque = Some(region);
        }
        Some(Told { straight: (to.surface.clone(), to.sub.clone(), to.viewport.clone(), to.on.clone()), frame, lent: self.lent.clone() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_video_is_placed_on_whole_units_or_not_at_all() {
        let whole = (3440, 1440);
        let at = |origin, size, scale, logical| place(origin, size, [0.0, 0.0, 1.0, 1.0], whole, scale, logical);
        assert_eq!(at([0.0, 0.0], [3440.0, 1440.0], 1.25, (2752, 1152)), Some(Place { at: [0, 0, 2752, 1152], part: [0.0, 0.0, 3440.0, 1440.0] }));
        assert_eq!(at([0.0, 0.0], [1701.0, 703.0], 1.25, (1361, 562)).map(|p| p.at), Some([0, 0, 1361, 562]), "a window's odd size");
        assert_eq!(at([1.0, 0.0], [100.0, 50.0], 2.0, (1000, 1000)), None, "half a unit in");
        assert_eq!(at([0.0, 0.0], [200.0, 100.0], 1.0, (150, 100)), None, "past the surface");
    }

    #[test]
    fn its_part_never_leaves_the_buffer() {
        let p = place([0.0, 0.0], [300.0, 200.0], [1.0 / 3.0, 0.1, 1.0, 1.0], (1279, 719), 1.0, (300, 200)).unwrap();
        assert!(p.part[0] + p.part[2] <= 1279.0 && p.part[1] + p.part[3] <= 719.0);
        assert!(p.part.iter().all(|v| (v * 256.0).fract() == 0.0));
    }
}
