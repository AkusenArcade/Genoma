//! `stroma-scene-v1`: on Stroma, a layer surface's frames go to the
//! compositor as draw lists instead of being drawn here. The surface keeps a
//! 1×1 transparent buffer stretched to its size, so it stays mapped and takes
//! the pointer and the keys as before. Anywhere else nothing of this is used.
//! `GENOMA_NO_SCENE=1` draws here even on Stroma.

use std::{io::Write, os::fd::OwnedFd};

use genoma_render::{DrawList, wire::Encoder};
use genoma_scene::Blur;
use smithay_client_toolkit::reexports::client::{
    Proxy, QueueHandle,
    globals::GlobalList,
    protocol::{wl_buffer::WlBuffer, wl_shm, wl_shm::WlShm, wl_surface::WlSurface},
};

use super::{App, Ignore};

#[allow(non_upper_case_globals, non_camel_case_types, unused_imports, missing_docs, clippy::all)]
pub mod protocol {
    use smithay_client_toolkit::reexports::client as wayland_client;
    use smithay_client_toolkit::reexports::client::protocol::*;
    pub mod __interfaces {
        use smithay_client_toolkit::reexports::client::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocols/stroma-scene-v1.xml");
    }
    use self::__interfaces::*;
    wayland_scanner::generate_client_code!("protocols/stroma-scene-v1.xml");
}

pub use protocol::{stroma_scene_manager_v1::StromaSceneManagerV1, stroma_scene_v1::StromaSceneV1};

/// What sending lists takes, for the whole connection.
pub struct SceneOut {
    pub manager: StromaSceneManagerV1,
    encoder: Encoder,
    /// The surfaces lists were sent for.
    surfaces: Vec<(StromaSceneV1, WlSurface)>,
    /// The 1×1 transparent picture every listed surface shows.
    pub pixel: WlBuffer,
    /// The timing entries told to the compositor, as told (version 2):
    /// milliseconds, the curve, and a spring's stiffness, damping, mass.
    told: [Option<(u32, [f64; 4], [f64; 3])>; TIMED.len()],
    /// The windows' look told to the compositor (version 3).
    told_look: Option<genoma_core::window_look::WindowLook>,
    /// How far out of focus the windows on each monitor were told to go
    /// (version 5).
    told_soften: std::collections::BTreeMap<String, f64>,
}

/// The interface's timing entries the compositor's own motion keeps pace
/// with (`timing` in the protocol), when the interface defines them.
/// `soften` is the windows going out of focus behind the interface and
/// back (version 5; an older compositor ignores a name it does not know).
const TIMED: [&str; 4] = ["window_open", "window_close", "window_move", "soften"];

impl SceneOut {
    /// There when the compositor offers the protocol and it is not refused.
    pub fn bind(globals: &GlobalList, qh: &QueueHandle<App>) -> Option<SceneOut> {
        if std::env::var_os("GENOMA_NO_SCENE").is_some() {
            return None;
        }
        let manager: StromaSceneManagerV1 = globals.bind(qh, 1..=6, Ignore).ok()?;
        let shm: WlShm = globals.bind(qh, 1..=1, Ignore).ok()?;
        // Not sealed: the compositor maps a pool to write as well as read.
        let fd = memfd(&[0; 4]).ok()?;
        let pool = shm.create_pool(std::os::fd::AsFd::as_fd(&fd), 4, qh, Ignore);
        let pixel = pool.create_buffer(0, 1, 1, 4, wl_shm::Format::Argb8888, qh, Ignore);
        pool.destroy();
        log::info!("the compositor draws the layer surfaces' lists (stroma-scene-v1)");
        Some(SceneOut { manager, encoder: Encoder::default(), surfaces: Vec::new(), pixel, told: [None; TIMED.len()], told_look: None, told_soften: Default::default() })
    }

    /// A frame's list sent for `scene`, `surface`'s, with the resources it names that
    /// the compositor has not had yet. Applied on the surface's next commit.
    #[allow(clippy::too_many_arguments)]
    pub fn send(&mut self, scene: &StromaSceneV1, surface: &WlSurface, list: &DrawList, blurs: &[Blur], glass: genoma_script::Glass, scale: f64) -> Result<(), String> {
        self.tell_timing();
        self.tell_look();
        self.tell_soften();
        let now = std::time::Instant::now();
        // Surfaces gone since: what they alone showed ages from here.
        let encoder = &mut self.encoder;
        self.surfaces.retain(|(s, of)| {
            let there = of.is_alive();
            if !there {
                encoder.gone(s.id().protocol_id(), now);
                s.destroy();
            }
            there
        });
        if !self.surfaces.iter().any(|(s, _)| s == scene) {
            self.surfaces.push((scene.clone(), surface.clone()));
        }
        let (bytes, resources) = self.encoder.encode_for(scene.id().protocol_id(), list, now);
        for (kind, key) in self.encoder.stale(now) {
            self.manager.forget(kind as u32, (key >> 32) as u32, key as u32);
        }
        for r in resources {
            let fd = sealed(&r.bytes).map_err(|e| e.to_string())?;
            self.manager.resource(r.kind as u32, (r.key >> 32) as u32, r.key as u32, std::os::fd::AsFd::as_fd(&fd), r.bytes.len() as u32);
        }
        let shapes: Vec<[f32; 5]> = blurs
            .iter()
            .filter_map(|b| match b {
                Blur::Rounded(r) => Some(*r),
                // A turned shape's outline: its bounds, until Stroma takes outlines.
                Blur::Outline(points) => {
                    let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
                    for p in points {
                        lo = [lo[0].min(p[0]), lo[1].min(p[1])];
                        hi = [hi[0].max(p[0]), hi[1].max(p[1])];
                    }
                    (lo[0] < hi[0]).then_some([lo[0], lo[1], hi[0] - lo[0], hi[1] - lo[1], 0.0])
                }
            })
            .collect();
        let mut body = Vec::with_capacity(4 + shapes.len() * 20 + 20 + bytes.len());
        body.extend_from_slice(&(shapes.len() as u32).to_le_bytes());
        for s in &shapes {
            for v in s {
                body.extend_from_slice(&v.to_le_bytes());
            }
        }
        for v in [glass.blur, glass.saturation, glass.contrast, glass.brightness, glass.noise] {
            body.extend_from_slice(&v.to_le_bytes());
        }
        body.extend_from_slice(&bytes);
        let fd = sealed(&body).map_err(|e| e.to_string())?;
        scene.set_list(std::os::fd::AsFd::as_fd(&fd), body.len() as u32, scale);
        Ok(())
    }
}

impl SceneOut {
    /// The windows' look, told when first said and again when it changes
    /// (the theme retinted, the radius or the ring's width set).
    fn tell_look(&mut self) {
        if self.manager.version() < 3 {
            return;
        }
        let Some(look) = genoma_core::window_look::get() else { return };
        if self.told_look != Some(look) {
            self.manager.window_look(look.ring_from, look.ring_to, look.ring, look.ring_width, look.ring_angle, look.radius);
            if let Some(tint) = look.tint
                && self.manager.version() >= 4
                && self.told_look.and_then(|t| t.tint) != Some(tint)
            {
                self.manager.glass_tint(tint);
            }
            if let Some((opacity, padding)) = look.tissue
                && self.manager.version() >= 6
                && self.told_look.and_then(|t| t.tissue) != Some((opacity, padding))
            {
                self.manager.tissue_look(opacity, padding);
            }
            self.told_look = Some(look);
        }
    }

    /// How far out of focus the windows on each monitor go, told for a
    /// monitor when it changes.
    fn tell_soften(&mut self) {
        if self.manager.version() < 5 {
            return;
        }
        for (output, blur) in genoma_core::soften::get() {
            if self.told_soften.get(&output) != Some(&blur) {
                self.manager.soften(output.clone(), blur);
                self.told_soften.insert(output, blur);
            }
        }
    }

    /// The timing entries the compositor keeps pace with, told when first
    /// defined and again when they change (the speed setting, performance
    /// mode's instant motion): a curve over a duration, or a spring.
    fn tell_timing(&mut self) {
        if self.manager.version() < 2 {
            return;
        }
        for (i, name) in TIMED.iter().enumerate() {
            let Some(t) = genoma_core::timing::get(name) else { continue };
            let spring = t.spring.map_or([0.0; 3], |s| [s.stiffness, s.damping, s.mass]);
            let now = ((t.duration * 1000.0).round().max(0.0) as u32, [t.curve.x1, t.curve.y1, t.curve.x2, t.curve.y2], spring);
            if self.told[i] != Some(now) {
                let ([x1, y1, x2, y2], [k, d, m]) = (now.1, now.2);
                self.manager.timing(name.to_string(), now.0, x1, y1, x2, y2, k, d, m);
                self.told[i] = Some(now);
            }
        }
    }
}

/// `bytes` in a memfd sealed against change: the compositor reads it as
/// sent, and no one can shrink it under its reading.
fn sealed(bytes: &[u8]) -> std::io::Result<OwnedFd> {
    use rustix::fs::SealFlags;
    let fd = memfd(bytes)?;
    rustix::fs::fcntl_add_seals(&fd, SealFlags::SHRINK | SealFlags::GROW | SealFlags::WRITE | SealFlags::SEAL)?;
    Ok(fd)
}

fn memfd(bytes: &[u8]) -> std::io::Result<OwnedFd> {
    use rustix::fs::MemfdFlags;
    let fd = rustix::fs::memfd_create(c"genoma-scene", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING)?;
    let mut file = std::fs::File::from(fd);
    file.write_all(bytes)?;
    Ok(OwnedFd::from(file))
}
