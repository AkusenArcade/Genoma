//! The device and the targets, owned by the render thread.

use std::{collections::HashMap, ffi::c_void, ptr::NonNull};

use crate::{external, Damage, DrawList, Encoding, Error, Fonts, Layer, SurfaceId, blur, encode, icc, image, particles, path, raw_handles, rect, shader};
use crate::frost::Frost;

pub(crate) struct Gpu {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    fonts: Fonts,
    rects: Option<rect::Pipeline>,
    paths: Option<path::Pipeline>,
    images: Option<image::Pipeline>,
    particles: Option<particles::Pipeline>,
    shaders: Option<shader::Pipeline>,
    clear: HashMap<wgpu::TextureFormat, Clear>,
    blur: Option<blur::Pipeline>,
    text: Option<Text>,
    targets: HashMap<SurfaceId, Target>,
    /// The last frame's wait for its buffer, and each surface's minute of
    /// frames, render time and waiting, for the debug log.
    waited: std::time::Duration,
    tallies: HashMap<SurfaceId, (u64, std::time::Duration, std::time::Duration, std::time::Instant)>,
    /// What the overlay reads (`Renderer::stats`), and each surface's
    /// recent frames, for its rate.
    stats: crate::SharedStats,
    recent: HashMap<SurfaceId, std::collections::VecDeque<std::time::Instant>>,
    /// The last frame's damage, as `draw_inner` worked it out.
    damaged: crate::Damage,
    /// What each pass that reads it (`g_previous`) drew the last time, by
    /// its node and its place among the group's passes: the picture, its
    /// size, and the pass count when it was drawn.
    previous: HashMap<(u64, usize), (wgpu::TextureView, [u32; 2], u64)>,
    passes_drawn: u64,
    /// The format the pipelines were made for, by the first drawing: every
    /// later target draws in it too.
    pipeline_format: Option<wgpu::TextureFormat>,
    /// Each surface's frosted glass: textures at its size, shared by all
    /// its glasses, made once.
    chains: HashMap<SurfaceId, blur::Chain>,
    /// Groups' textures let go, to be taken again.
    pool: blur::Pool,
    /// The textures shown as groups' pictures, by key, with their surface:
    /// back to the pool when no frame shows them.
    group_sheets: HashMap<u64, (SurfaceId, blur::Sheet)>,
    /// The groups' text viewports, one a group drawn in a frame, kept.
    group_viewports: Vec<Option<glyphon::Viewport>>,
    /// The next unused group viewport and text renderer this frame: every
    /// drawing of a frame goes in one submission, each with its own.
    viewport_cursor: usize,
    text_cursor: usize,
    /// Buffers written in the encoder, in order (`write.rs`).
    belt: wgpu::util::StagingBelt,
    /// The clusters' keys the frame being drawn shows: kept with it.
    frost_used: Vec<u64>,
    externals: external::Externals,
    /// What changed between pictures of somebody else's.
    news: crate::News,
    /// What `draw_into` draws a frame in before it goes into the buffer:
    /// frosted glass reads the frame as it is drawn, which a screen's
    /// buffer cannot be.
    /// One for each owner (crate::gpu::owned): two screens of one size
    /// never draw in each other's.
    into_canvas: HashMap<SurfaceId, IntoCanvas>,
    /// Buffers of somebody else's drawn into again and again (`keep_target`),
    /// and whose they are: a screen's few buffers are one owner's.
    kept_targets: HashMap<u64, KeptTarget>,
    /// How each owner's buffers are encoded (`Renderer::encode`): absent,
    /// as drawn.
    encodings: HashMap<SurfaceId, Encoding>,
    encode: Option<encode::Encode>,
    /// The pass of screens with an ICC profile.
    correct: Option<icc::Correct>,
    /// An HDR screen on its side: its frame turned in half floats before
    /// it is encoded.
    turned_canvas: HashMap<SurfaceId, (wgpu::Texture, wgpu::TextureView)>,
    /// What a turned surface's frame, or a part of one, is drawn into
    /// before its colours are changed (`DrawList::recolour`).
    between: HashMap<SurfaceId, (wgpu::Texture, wgpu::TextureView)>,
    recolour: Option<crate::recolour::Pass>,
    /// What the image shader is told of the screen being drawn
    /// (`Encoding::canvas_params`): SDR but while an HDR screen draws.
    canvas_now: [f32; 2],
    /// VK_KHR_external_semaphore_fd's functions, where the device has it.
    sync_fd: Option<(ash::Device, ash::khr::external_semaphore_fd::Device)>,
    /// Semaphores whose frame the GPU has finished: destroyed at the next.
    spent: std::sync::Arc<std::sync::Mutex<Vec<ash::vk::Semaphore>>>,
}

/// Glyphon's pieces: an atlas for each format drawn in.
struct Text {
    /// Each format's atlas, and its renderers: one per layer that has
    /// text, kept between frames, each drawing only its own layer's.
    atlases: HashMap<wgpu::TextureFormat, (glyphon::TextAtlas, Vec<glyphon::TextRenderer>)>,
    swash: glyphon::SwashCache,
    cache: glyphon::Cache,
}

/// Where a target's frames go: a surface's swapchain, or a texture of its
/// own that nobody shows (a compositor without a screen, for its tests).
enum Out {
    Surface(wgpu::Surface<'static>),
    Offscreen(Option<wgpu::Texture>),
}

/// A frame's picture: the swapchain's, presented once drawn, or the
/// offscreen texture.
enum Frame {
    Surface(wgpu::SurfaceTexture),
    Offscreen(wgpu::Texture),
}

impl Frame {
    fn texture(&self) -> &wgpu::Texture {
        match self {
            Frame::Surface(f) => &f.texture,
            Frame::Offscreen(t) => t,
        }
    }
}

struct Target {
    out: Out,
    format: wgpu::TextureFormat,
    present_mode: wgpu::PresentMode,
    size: Option<(u32, u32)>,
    viewport: Option<glyphon::Viewport>,
    /// Whether the swapchain's images can be copied into, which a canvas
    /// needs.
    copyable: bool,
    canvas: Option<Canvas>,
    /// The last frame's list, what the next is compared with.
    last: Option<DrawList>,
    /// Frames drawn in a row, and when the last was.
    streak: u32,
    drawn: Option<std::time::Instant>,
}

impl Target {
    fn configure(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        let mut usage = wgpu::TextureUsages::RENDER_ATTACHMENT;
        if self.copyable {
            usage |= wgpu::TextureUsages::COPY_DST;
        }
        let surface = match &mut self.out {
            Out::Surface(s) => s,
            Out::Offscreen(texture) => {
                *texture = Some(device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("offscreen"),
                    size: wgpu::Extent3d { width: width.max(1), height: height.max(1), depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: self.format,
                    usage: usage | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                }));
                return;
            }
        };
        surface.configure(
            device,
            &wgpu::SurfaceConfiguration {
                usage,
                format: self.format,
                width,
                height,
                present_mode: self.present_mode,
                desired_maximum_frame_latency: 1,
                alpha_mode: wgpu::CompositeAlphaMode::PreMultiplied,
                view_formats: vec![],
                color_space: wgpu::SurfaceColorSpace::Auto,
            },
        );
    }
}

impl Gpu {
    /// Opens the device on the adapter at `pci_bus_id` (`0000:03:00.0`), the
    /// compositor's main device when the caller knows it. Without a match it
    /// takes Vulkan's first hardware adapter and says so: drawing on another
    /// GPU than the compositor's copies every frame between the two.
    pub(crate) fn new(pci_bus_id: Option<&str>, fonts: Fonts, stats: crate::SharedStats) -> Result<Gpu, Error> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            ..wgpu::InstanceDescriptor::new_without_display_handle_from_env()
        });
        let adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN));
        for adapter in &adapters {
            let info = adapter.get_info();
            log::debug!(
                "adapter: {} ({:?}, pci {:?}, {})",
                info.name,
                info.device_type,
                info.device_pci_bus_id,
                info.driver
            );
        }

        let wanted = pci_bus_id.and_then(|id| {
            adapters
                .iter()
                .find(|a| a.get_info().device_pci_bus_id.eq_ignore_ascii_case(id))
        });
        let adapter = match (pci_bus_id, wanted) {
            (_, Some(adapter)) => adapter.clone(),
            (wanted, None) => {
                let fallback = adapters
                    .iter()
                    .find(|a| a.get_info().device_type != wgpu::DeviceType::Cpu)
                    .or(adapters.first())
                    .ok_or(Error::NoAdapter)?
                    .clone();
                log::warn!(
                    "compositor's device {:?} not among the adapters; using {}",
                    wanted,
                    fallback.get_info().name
                );
                fallback
            }
        };
        let info = adapter.get_info();
        log::info!("drawing on {} (pci {})", info.name, info.device_pci_bus_id);

        let desc = wgpu::DeviceDescriptor {
            label: Some("genoma"),
            required_features: adapter.features() & wgpu::Features::VULKAN_EXTERNAL_MEMORY_DMA_BUF,
            memory_hints: memory_hints(),
            ..Default::default()
        };
        // With VK_KHR_external_semaphore_fd where the GPU has it: a frame
        // drawn into a screen's buffer can then hand the screen a fence
        // (a sync_file) instead of being waited for (`draw_kept_fenced`).
        // wgpu does not enable it itself: the device is opened through
        // wgpu-hal with it added.
        let opened = unsafe { adapter.as_hal::<wgpu::hal::api::Vulkan>() }.and_then(|hal| {
            if !hal.physical_device_capabilities().supports_extension(ash::khr::external_semaphore_fd::NAME) {
                return None;
            }
            let add: Box<wgpu::hal::vulkan::CreateDeviceCallback> = Box::new(|args| args.extensions.push(ash::khr::external_semaphore_fd::NAME));
            unsafe { hal.open_with_callback(desc.required_features, &desc.required_limits, &desc.memory_hints, Some(add)) }.ok()
        });
        let fenced = opened.is_some();
        let (device, queue) = match opened {
            Some(open) => unsafe { adapter.create_device_from_hal(open, &desc) }.map_err(Error::Device)?,
            None => pollster::block_on(adapter.request_device(&desc)).map_err(Error::Device)?,
        };
        let sync_fd = if fenced { semaphore_fd(&instance, &device) } else { None };
        log::info!("frames for screens {}", if sync_fd.is_some() { "fenced (sync_file)" } else { "waited for" });

        let belt = wgpu::util::StagingBelt::new(device.clone(), 1 << 20);
        Ok(Gpu {
            instance,
            adapter,
            device,
            queue,
            fonts,
            rects: None,
            paths: None,
            images: None,
            particles: None,
            shaders: None,
            clear: HashMap::new(),
            blur: None,
            text: None,
            targets: HashMap::new(),
            waited: std::time::Duration::ZERO,
            tallies: HashMap::new(),
            stats,
            recent: HashMap::new(),
            damaged: crate::Damage::Whole,
            previous: HashMap::new(),
            passes_drawn: 0,
            pipeline_format: None,
            chains: HashMap::new(),
            pool: blur::Pool::default(),
            group_sheets: HashMap::new(),
            group_viewports: Vec::new(),
            viewport_cursor: 0,
            text_cursor: 0,
            belt,
            frost_used: Vec::new(),
            externals: Default::default(),
            news: Default::default(),
            into_canvas: HashMap::new(),
            kept_targets: HashMap::new(),
            encodings: HashMap::new(),
            encode: None,
            correct: None,
            turned_canvas: HashMap::new(),
            between: HashMap::new(),
            recolour: None,
            canvas_now: Encoding::Sdr.canvas_params(),
            sync_fd,
            spent: Default::default(),
        })
    }

    pub(crate) fn formats(&self) -> Vec<(u32, u64)> {
        external::formats(&self.instance, &self.adapter)
    }

    pub(crate) fn bring(&mut self, buffer: u64, what: external::External) -> Result<(), String> {
        self.externals.bring(&self.device, &self.queue, buffer, what)
    }

    pub(crate) fn externals(&mut self) -> &mut external::Externals {
        &mut self.externals
    }

    /// Called once the GPU is done with everything sent so far.
    pub(crate) fn when_done(&self, f: Box<dyn FnOnce() + Send>) {
        self.queue.on_submitted_work_done(f);
        let _ = self.device.poll(wgpu::PollType::Poll);
    }

    /// Everything recorded for this frame, in one submission: the writes
    /// staged in the encoder closed first, their chunks taken back after.
    fn submit(&mut self, encoder: wgpu::CommandEncoder) {
        self.belt.finish();
        self.queue.submit([encoder.finish()]);
        self.belt.recall();
        // The belt's chunks come back as their mappings complete, which
        // happens only when the device is polled: without it, every frame
        // would make new ones.
        let _ = self.device.poll(wgpu::PollType::Poll);
        self.viewport_cursor = 0;
        self.text_cursor = 0;
    }

    /// The picture `key` is another one now, or decoded another way, with
    /// no change in the lists that show it: their next frame is drawn whole.
    fn shown_anew(&mut self, key: u64) {
        let shows = |l: &DrawList| l.images.iter().any(|i| i.key == key || i.mask.is_some_and(|m| m.key == key));
        for c in self.into_canvas.values_mut() {
            c.last = c.last.take().filter(|l| !shows(l));
        }
        for t in self.targets.values_mut() {
            t.last = t.last.take().filter(|l| !shows(l));
        }
    }

    /// Images of `key` show `buffer` from now on, and `before` nothing.
    pub(crate) fn name(&mut self, key: u64, buffer: u64, before: Option<u64>) {
        self.externals.name(key, buffer);
        if let Some(b) = before {
            self.externals.unname(b);
        }
        self.shown_anew(key);
    }

    /// What changed in a picture (`Renderer::changed`).
    pub(crate) fn changed(&mut self, key: u64, change: crate::Change) {
        self.news.tell(key, change);
    }

    /// What the picture named `key` is (`Renderer::describe`).
    pub(crate) fn describe(&mut self, key: u64, colour: Option<crate::Colour>) {
        self.externals.describe(key, colour);
        self.shown_anew(key);
    }

    /// `list` drawn into a buffer of somebody else's (a screen's), and
    /// waited for.
    pub(crate) fn draw_into(&mut self, b: external::Dmabuf, list: DrawList) -> Result<std::time::Duration, String> {
        let texture = external::import(&self.device, b, true)?;
        self.draw_into_texture(&texture, INTO, list)
    }

    /// A buffer of somebody else's kept as a target under `key`: a screen's
    /// few buffers, imported once instead of at every frame.
    pub(crate) fn keep_target(&mut self, key: u64, b: external::Dmabuf, owner: u32) -> Result<(), String> {
        let texture = external::import(&self.device, b, true)?;
        self.kept_targets.insert(key, KeptTarget { texture, owner: owned(owner), behind: Damage::Whole });
        Ok(())
    }

    /// Its owner's last buffer gone: what the owner drew with goes too.
    pub(crate) fn forget_target(&mut self, key: u64) {
        let Some(KeptTarget { owner: id, .. }) = self.kept_targets.remove(&key) else { return };
        if !self.kept_targets.values().any(|t| t.owner == id) {
            self.into_canvas.remove(&id);
            self.turned_canvas.remove(&id);
            self.between.remove(&id);
            self.chains.remove(&id);
            self.let_go(id, std::collections::HashSet::new());
        }
    }

    /// `owner`'s buffers encoded as `encoding` from its next frame.
    pub(crate) fn set_encoding(&mut self, owner: u32, encoding: Encoding) {
        let id = owned(owner);
        match encoding {
            Encoding::Sdr => {
                self.encodings.remove(&id);
            }
            e => {
                self.encodings.insert(id, e);
            }
        }
        // What either pass kept of it is made again by the one that runs.
        if let Some(e) = &mut self.encode {
            e.forget(id);
        }
        if let Some(c) = &mut self.correct {
            c.forget(id);
        }
        self.turned_canvas.remove(&id);
        self.between.remove(&id);
        // Its pictures are decoded for the screen as it is now.
        if let Some(c) = self.into_canvas.get_mut(&id) {
            c.last = None;
        }
    }

    /// `list` drawn into the target kept under `key`, and waited for here,
    /// on the render thread.
    pub(crate) fn draw_kept(&mut self, key: u64, list: DrawList) -> Result<std::time::Duration, String> {
        let (texture, id) = self.kept_target(key)?;
        let from = std::time::Instant::now();
        self.record_into_texture(&texture, id, list, false, Some(key))?;
        Ok(from.elapsed())
    }

    /// `list` drawn into the target kept under `key`, not waited for: a
    /// sync_file the GPU signals once it has finished, for the screen to
    /// wait on itself. Without VK_KHR_external_semaphore_fd, waited for
    /// here, and none.
    pub(crate) fn draw_kept_fenced(&mut self, key: u64, list: DrawList) -> Result<Option<std::os::fd::OwnedFd>, String> {
        let (texture, id) = self.kept_target(key)?;
        let fenced = self.sync_fd.is_some();
        self.record_into_texture(&texture, id, list, fenced, Some(key))
    }

    fn kept_target(&self, key: u64) -> Result<(wgpu::Texture, SurfaceId), String> {
        self.kept_targets.get(&key).map(|t| (t.texture.clone(), t.owner)).ok_or_else(|| format!("no target kept as {key:#x}"))
    }

    /// `owner`'s canvas changed by `damage`: each of its buffers is further
    /// behind it by as much. The one kept under `key` is the next written:
    /// how far behind it is now, up to date from here on, or still to be
    /// written whole when what it gets is not the canvas as it is (`straight`).
    fn catch_up(&mut self, owner: SurfaceId, key: Option<u64>, damage: Damage, straight: bool) -> Damage {
        for t in self.kept_targets.values_mut().filter(|t| t.owner == owner) {
            t.behind = t.behind.and(damage);
        }
        let Some(t) = key.and_then(|k| self.kept_targets.get_mut(&k)).filter(|t| t.owner == owner) else { return Damage::Whole };
        if straight {
            std::mem::replace(&mut t.behind, Damage::None)
        } else {
            t.behind = Damage::Whole;
            Damage::Whole
        }
    }

    fn draw_into_texture(&mut self, texture: &wgpu::Texture, id: SurfaceId, list: DrawList) -> Result<std::time::Duration, String> {
        let from = std::time::Instant::now();
        self.record_into_texture(texture, id, list, false, None)?;
        Ok(from.elapsed())
    }

    /// `list` drawn into `texture` and submitted: with `fenced`, a
    /// sync_file of its end returned at once; else waited for.
    /// `id`: whose buffer it is. Its blur chain, its frosts, its groups'
    /// sheets and its canvas are its own: one screen's frame drawn after
    /// another's no longer let go of what the other shows (redrawn at every
    /// frame) nor made the chain again at the other's size.
    /// The canvas keeps the owner's last frame: only what changed since is
    /// drawn again, as a surface's is (`draw_inner`). A screen at rest but
    /// for one small thing moving drew all its glass at every refresh
    /// (2026-12-16). The buffer, when it is the one kept under `key`, holds
    /// an older frame: what changed since that one is put in it, encoded
    /// for an HDR screen or one with a profile; else the whole.
    fn record_into_texture(&mut self, texture: &wgpu::Texture, id: SurfaceId, list: DrawList, fenced: bool, key: Option<u64>) -> Result<Option<std::os::fd::OwnedFd>, String> {
        let target = [texture.width(), texture.height()];
        // Composed upright: drawn so in the canvas, turned onto the buffer.
        let [width, height] = crate::upright(list.turn, target);
        // The frame of a screen in HDR, or with a profile, is drawn in half
        // floats, then encoded.
        let encoding = self.encodings.get(&id).cloned().unwrap_or(Encoding::Sdr);
        let format = encoding.canvas().unwrap_or(texture.format());
        self.canvas_now = encoding.canvas_params();
        let mut encoder = self.device.create_command_encoder(&Default::default());
        self.draw_groups(id, format, &list, &mut encoder);
        let cache = &self.text.get_or_insert_with(|| Text::new(&self.device)).cache;
        let mut viewport = glyphon::Viewport::new(&self.device, cache);
        viewport.update(&self.queue, glyphon::Resolution { width, height });
        // Drawn in a canvas, as a surface with glass is: its frosts are made
        // from it (without, every glass on a terminal was missing, with what
        // only its frost shows), then the frame is copied into the buffer.
        if self.into_canvas.get(&id).is_none_or(|c| c.size != [width, height] || c.format != format) {
            let canvas = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("draw_into canvas"),
                size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let view = canvas.create_view(&Default::default());
            self.into_canvas.insert(id, IntoCanvas { size: [width, height], format, texture: canvas, view, last: None });
        }
        let kept = self.into_canvas.get_mut(&id).expect("made");
        let (canvas, view) = (kept.texture.clone(), kept.view.clone());
        // Taken: put back once this frame is submitted.
        let last = kept.last.take();
        let changes = match &last {
            Some(before) => list.changes(before, [width, height], &self.news),
            None => crate::Changes::WHOLE,
        };
        drop(last);
        let (damage, frosts) = self.plan_frosts(id, format, [width, height], &list, changes.damage, &changes.at);
        log::trace!("surface {id}: damage {damage:?}");
        self.render_damage(&mut encoder, &view, format, id, [width, height], &list, &mut viewport, damage, &canvas, &frosts);
        let behind = self.catch_up(id, key, damage, list.is_straight());
        let parts = match &behind {
            Damage::Whole => None,
            Damage::Within(rects) => Some(rects.as_slice()),
            Damage::None => Some(&[][..]),
        };
        if parts.is_some_and(|p| p.is_empty()) {
            // The frame it holds already.
        } else if encoding.canvas().is_some() {
            let from = if list.is_straight() {
                view
            } else {
                if self.turned_canvas.get(&id).is_none_or(|(t, _)| [t.width(), t.height()] != target) {
                    let t = self.device.create_texture(&wgpu::TextureDescriptor {
                        label: Some("turned canvas"),
                        size: wgpu::Extent3d { width: target[0], height: target[1], depth_or_array_layers: 1 },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format,
                        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                        view_formats: &[],
                    });
                    let v = t.create_view(&Default::default());
                    self.turned_canvas.insert(id, (t, v));
                }
                let turned = self.turned_canvas[&id].1.clone();
                self.draw_turned(&mut encoder, &view, [width, height], id, &list, &turned, target, format, &mut viewport);
                turned
            };
            let out = texture.create_view(&Default::default());
            match &encoding {
                Encoding::Sdr => {}
                Encoding::Pq { sdr_white, srgb } => {
                    let encode = self.encode.get_or_insert_with(|| encode::Encode::new(&self.device));
                    encode.pass(&self.device, &self.queue, &mut encoder, id, (*sdr_white, *srgb), &from, &out, texture.format(), parts);
                }
                Encoding::Profile { profile, srgb } => {
                    let correct = self.correct.get_or_insert_with(|| icc::Correct::new(&self.device));
                    correct.pass(&self.device, &self.queue, &mut encoder, id, profile, *srgb, &from, &out, texture.format(), parts);
                }
            }
        } else if list.is_straight() {
            for &[x, y, width, height] in parts.unwrap_or(&[[0, 0, width, height]]) {
                let at = |texture| wgpu::TexelCopyTextureInfo { texture, mip_level: 0, origin: wgpu::Origin3d { x, y, z: 0 }, aspect: wgpu::TextureAspect::All };
                encoder.copy_texture_to_texture(at(&canvas), at(texture), wgpu::Extent3d { width, height, depth_or_array_layers: 1 });
            }
        } else {
            let out = texture.create_view(&Default::default());
            self.draw_turned(&mut encoder, &view, [width, height], id, &list, &out, target, format, &mut viewport);
        }
        // Every other drawing is an SDR one's.
        self.canvas_now = Encoding::Sdr.canvas_params();
        let fence = self.submit_kept(encoder, fenced);
        // As a surface's frame: without it, every group drawn into a buffer
        // stayed, and a blur whose key changes at every frame filled the
        // GPU in a minute (Stroma headless, 2026-12-01: 16 GB, and the
        // session's compositor fell with it).
        let mut keep = shown_keys(&list);
        keep.insert(turned_key(id));
        self.let_go(id, keep);
        // A one-off drawing has no next frame to compare.
        if id != INTO
            && let Some(c) = self.into_canvas.get_mut(&id)
        {
            c.last = Some(list);
        }
        Ok(fence)
    }

    /// `encoder` submitted: with `fenced`, a sync_file of its end at once
    /// (none if one cannot be had, the GPU then waited for); else waited for.
    fn submit_kept(&mut self, encoder: wgpu::CommandEncoder, fenced: bool) -> Option<std::os::fd::OwnedFd> {
        let semaphore = if fenced { self.signal_semaphore() } else { None };
        self.submit(encoder);
        match semaphore {
            Some(sem) => self.export_fence(sem),
            None => {
                let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
                None
            }
        }
    }

    /// What `list` shows put into the target kept under `key` from a frame
    /// already drawn, by the first of the owners `from` whose last one is
    /// of that size and not in HDR; `list` drawn when there is none. Fenced
    /// as `draw_kept_fenced` is, or waited for. True when it was copied.
    ///
    /// The frame copied is the owner's canvas: upright, whole and before
    /// its encoding, so a screen turned, zoomed, recoloured or with an ICC
    /// profile is read as sRGB and as it was composed; `list`'s own part,
    /// and what is above it, are put over it here.
    pub(crate) fn copy_kept(&mut self, key: u64, from: &[u32], list: DrawList, fenced: bool) -> Result<(Option<std::os::fd::OwnedFd>, bool), String> {
        let (texture, id) = self.kept_target(key)?;
        let fenced = fenced && self.sync_fd.is_some();
        let target = [texture.width(), texture.height()];
        let upright = crate::upright(list.turn, target);
        let drawn = from.iter().map(|o| owned(*o)).filter(|o| *o != id && !matches!(self.encodings.get(o), Some(Encoding::Pq { .. }))).find_map(|o| self.into_canvas.get(&o).filter(|c| c.size == upright).map(|c| (c.format, c.texture.clone(), c.view.clone())));
        let Some((format, canvas, view)) = drawn else {
            return self.record_into_texture(&texture, id, list, fenced, Some(key)).map(|f| (f, false));
        };
        // Another owner's frame: nothing of its own canvas.
        if let Some(t) = self.kept_targets.get_mut(&key) {
            t.behind = Damage::Whole;
        }
        let mut encoder = self.device.create_command_encoder(&Default::default());
        if list.is_straight() && format == texture.format() {
            encoder.copy_texture_to_texture(canvas.as_image_copy(), texture.as_image_copy(), wgpu::Extent3d { width: target[0], height: target[1], depth_or_array_layers: 1 });
        } else {
            let cache = &self.text.get_or_insert_with(|| Text::new(&self.device)).cache;
            let mut viewport = glyphon::Viewport::new(&self.device, cache);
            viewport.update(&self.queue, glyphon::Resolution { width: target[0], height: target[1] });
            let out = texture.create_view(&Default::default());
            self.draw_turned(&mut encoder, &view, upright, id, &list, &out, target, texture.format(), &mut viewport);
        }
        let fence = self.submit_kept(encoder, fenced);
        // Nothing of its own to draw with: what it had, from frames drawn
        // before, goes, and the canvas it read is not held.
        self.into_canvas.remove(&id);
        self.chains.remove(&id);
        self.let_go(id, list.above.iter().map(|i| i.key).collect());
        Ok((fence, true))
    }

    /// A binary semaphore that can be exported as a sync_file, signalled by
    /// the next submission. Those of finished frames destroyed first.
    fn signal_semaphore(&mut self) -> Option<ash::vk::Semaphore> {
        let (raw, _) = self.sync_fd.as_ref()?;
        for sem in self.spent.lock().unwrap().drain(..) {
            unsafe { raw.destroy_semaphore(sem, None) };
        }
        let mut export = ash::vk::ExportSemaphoreCreateInfo::default().handle_types(ash::vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);
        let info = ash::vk::SemaphoreCreateInfo::default().push_next(&mut export);
        let sem = unsafe { raw.create_semaphore(&info, None) }.map_err(|e| log::warn!("an exportable semaphore: {e}")).ok()?;
        let queue = unsafe { self.queue.as_hal::<wgpu::hal::api::Vulkan>() }?;
        queue.add_signal_semaphore(sem, None);
        Some(sem)
    }

    /// The submitted semaphore as a sync_file; the semaphore kept until the
    /// GPU has finished (its signal is still pending), then destroyed. None
    /// if it could not be exported, the frame then waited for.
    fn export_fence(&mut self, sem: ash::vk::Semaphore) -> Option<std::os::fd::OwnedFd> {
        let spent = self.spent.clone();
        self.queue.on_submitted_work_done(move || spent.lock().unwrap().push(sem));
        let (_, f) = self.sync_fd.as_ref()?;
        let info = ash::vk::SemaphoreGetFdInfoKHR::default().semaphore(sem).handle_type(ash::vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);
        match unsafe { f.get_semaphore_fd(&info) } {
            // -1: signalled already.
            Ok(-1) => None,
            Ok(fd) => Some(unsafe { <std::os::fd::OwnedFd as std::os::fd::FromRawFd>::from_raw_fd(fd) }),
            Err(e) => {
                log::warn!("a frame's sync_file: {e}; waited for instead");
                let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
                None
            }
        }
    }

    /// Sheets waiting to be taken again let go (`Renderer::trim`).
    pub(crate) fn trim(&mut self) {
        let waiting = self.pool.len();
        self.pool.clear();
        // wgpu destroys what was dropped only once the device is polled
        // or a queue submits: at rest neither comes.
        let _ = self.device.poll(wgpu::PollType::Poll);
        log::debug!("trim: {waiting} waiting sheets let go");
    }

    /// The pictures drawn for `id`'s groups that this frame no longer
    /// shows (nor its frosts), let go once it is drawn.
    fn let_go(&mut self, id: SurfaceId, mut keep: std::collections::HashSet<u64>) {
        keep.extend(self.frost_used.drain(..));
        let gone: Vec<u64> = self.group_sheets.iter().filter(|(k, (owner, _))| *owner == id && !keep.contains(*k)).map(|(k, _)| *k).collect();
        for k in gone {
            if let Some((_, sheet)) = self.group_sheets.remove(&k) {
                self.pool.give(sheet);
            }
        }
        self.pool.tick();
        if let Some(images) = &mut self.images {
            images.release(id, &keep);
        }
        if let Some(shaders) = &mut self.shaders {
            shaders.release(id, &keep);
        }
    }

    pub(crate) fn adapter_info(&self) -> wgpu::AdapterInfo {
        self.adapter.get_info()
    }

    /// The longest side a texture may have on the device opened.
    pub(crate) fn largest_texture(&self) -> u32 {
        self.device.limits().max_texture_dimension_2d
    }

    /// # Safety
    /// See [`crate::Renderer::create_target`].
    pub(crate) unsafe fn create_target(
        &mut self,
        id: SurfaceId,
        display: NonNull<c_void>,
        surface: NonNull<c_void>,
    ) -> Result<(), Error> {
        let surface = unsafe { self.instance.create_surface_unsafe(raw_handles(display, surface)) }
            .map_err(Error::Surface)?;
        let caps = surface.get_capabilities(&self.adapter);
        // A shell surface is mostly transparent: the compositor must blend it
        // as premultiplied, or every soft edge gets a dark fringe.
        if !caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::PreMultiplied) {
            return Err(Error::NoAlpha);
        }
        // Non-sRGB, so the blending happens in the same space the compositor
        // and every other client blend in.
        // The pipelines' own format first, when something was drawn before.
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| Some(*f) == self.pipeline_format)
            .or_else(|| caps.formats.iter().copied().find(|f| matches!(f, wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm)))
            .unwrap_or(caps.formats[0]);
        // Mailbox: the frame callback paces the frames (one per callback),
        // and the compositor takes the latest whose drawing is done. Fifo
        // made Mesa hold each frame until the GPU had finished it, so with a
        // game filling the GPU an opening queued its frames one behind the
        // other: the compositor's blur at once, the capsules 5 s later, at
        // 0.3 s with Mailbox on the same load (2026-11-02).
        let present_mode = if caps.present_modes.contains(&wgpu::PresentMode::Mailbox) {
            wgpu::PresentMode::Mailbox
        } else {
            log::warn!("surface {id}: no mailbox presentation; frames wait in fifo behind the GPU");
            wgpu::PresentMode::Fifo
        };
        let copyable = caps.usages.contains(wgpu::TextureUsages::COPY_DST);
        self.targets.insert(
            id,
            Target { out: Out::Surface(surface), format, present_mode, size: None, viewport: None, copyable, canvas: None, last: None, streak: 0, drawn: None },
        );
        Ok(())
    }

    /// A target drawn into a texture nobody shows, in the pipelines' format
    /// (BGRA, as a compositor's screens, before anything else is drawn):
    /// every frame is drawn as a surface's would be, canvas, damage and
    /// frost included, and only the presenting is left out.
    pub(crate) fn create_offscreen(&mut self, id: SurfaceId) {
        let format = self.pipeline_format.unwrap_or(wgpu::TextureFormat::Bgra8Unorm);
        self.targets.insert(
            id,
            Target {
                out: Out::Offscreen(None),
                format,
                present_mode: wgpu::PresentMode::Mailbox,
                size: None,
                viewport: None,
                copyable: true,
                canvas: None,
                last: None,
                streak: 0,
                drawn: None,
            },
        );
    }

    pub(crate) fn destroy_target(&mut self, id: SurfaceId) {
        self.targets.remove(&id);
        self.chains.remove(&id);
        self.recent.remove(&id);
        self.stats.lock().unwrap().surfaces.remove(&id);
        if let Some(images) = &mut self.images {
            images.forget(id);
        }
    }

    pub(crate) fn draw(&mut self, id: SurfaceId, width: u32, height: u32, list: DrawList, commit: crate::Commit, quiet: bool) {
        let started = std::time::Instant::now();
        let counts = (list.rects.len(), list.images.len(), list.texts.len());
        // What this frame shows of the pictures drawn for groups: the rest
        // of this surface's are let go once it is drawn.
        let mut keep = shown_keys(&list);
        keep.insert(turned_key(id));
        self.draw_inner(id, width, height, list, commit, quiet);
        self.let_go(id, keep);
        let took = started.elapsed();
        log::trace!("render {} us", took.as_micros());
        let tally = self.tallies.entry(id).or_insert((0, Default::default(), Default::default(), std::time::Instant::now()));
        tally.0 += 1;
        tally.1 += took;
        tally.2 += self.waited;
        if tally.3.elapsed() >= std::time::Duration::from_secs(60) {
            let (n, total, waiting, _) = *tally;
            log::debug!(
                "surface {id}: {n} renders, {:.2} ms each, of which {:.2} ms waiting for a buffer",
                total.as_secs_f64() * 1000.0 / n.max(1) as f64,
                waiting.as_secs_f64() * 1000.0 / n.max(1) as f64
            );
            *tally = (0, Default::default(), Default::default(), std::time::Instant::now());
        }
        self.record(id, took, width, height);
        if took > std::time::Duration::from_millis(20) {
            log::warn!(
                "surface {id}: rendered in {} ms ({} rects, {} images, {} texts)",
                took.as_millis(),
                counts.0,
                counts.1,
                counts.2
            );
        }
    }

    /// The frame just drawn, into what the overlay reads.
    fn record(&mut self, id: SurfaceId, took: std::time::Duration, width: u32, height: u32) {
        let now = std::time::Instant::now();
        let recent = self.recent.entry(id).or_default();
        recent.push_back(now);
        while recent.front().is_some_and(|t| now.duration_since(*t) > std::time::Duration::from_secs(1)) {
            recent.pop_front();
        }
        let fps = recent.len() as f32;
        let canvas = self.targets.get(&id).is_some_and(|t| t.canvas.is_some());
        let (textures, mut bytes) = self.images.as_ref().map_or((0, 0), |i| i.memory());
        bytes += self.rects.as_ref().map_or(0, |r| r.atlas_bytes());
        bytes += self.targets.values().filter_map(|t| t.canvas.as_ref().and(t.size)).map(|(w, h)| u64::from(w) * u64::from(h) * 4).sum::<u64>();
        let mut stats = self.stats.lock().unwrap();
        let s = stats.surfaces.entry(id).or_default();
        s.frames += 1;
        s.fps = fps;
        s.render_ms = (took - self.waited.min(took)).as_secs_f32() * 1000.0;
        s.wait_ms = self.waited.as_secs_f32() * 1000.0;
        s.damage = match self.damaged {
            crate::Damage::None => None,
            crate::Damage::Within(r) => Some(r.bounds()),
            crate::Damage::Whole => Some([0, 0, width, height]),
        };
        s.canvas = canvas;
        stats.textures = textures;
        stats.texture_bytes = bytes;
    }

    fn draw_inner(&mut self, id: SurfaceId, width: u32, height: u32, list: DrawList, commit: crate::Commit, quiet: bool) {
        let now = std::time::Instant::now();
        // A canvas is kept only while its surface keeps moving: one at rest
        // gives its memory back.
        for t in self.targets.values_mut() {
            if t.canvas.is_some() && t.drawn.is_some_and(|d| now.duration_since(d) > CANVAS_IDLE) {
                t.canvas = None;
            }
        }
        // Blurred subtrees first, each drawn into a texture of its own and
        // blurred, unless one of the same key is kept: at rest, none is.
        // One encoder for the frame: its groups, its frost, the surface.
        let mut encoder = self.device.create_command_encoder(&Default::default());
        if !list.groups.is_empty()
            && let Some(format) = self.targets.get(&id).map(|t| t.format)
        {
            self.draw_groups(id, format, &list, &mut encoder);
        }
        let Some(target) = self.targets.get_mut(&id) else {
            log::warn!("draw for unknown surface {id}");
            self.submit(encoder);
            return;
        };
        if target.size != Some((width, height)) {
            target.configure(&self.device, width, height);
            target.size = Some((width, height));
            target.canvas = None;
            target.last = None;
        }

        // Frames in a row: a surface that animates is drawn into a canvas of
        // its own, and only what changed is drawn again (`Damage`). A frame
        // now and then is drawn whole, straight into the swapchain, as
        // before: the canvas costs a surface's worth of memory.
        target.streak = if target.drawn.is_some_and(|d| now.duration_since(d) < CANVAS_BEAT) { target.streak + 1 } else { 0 };
        target.drawn = Some(now);
        // Composed upright, drawn so in the canvas, turned onto the frame.
        let target_size = [width, height];
        let turn = list.turn;
        let [width, height] = crate::upright(turn, target_size);
        let changes = match &target.last {
            Some(before) => list.changes_told(before, [width, height], &self.news),
            None => crate::Changes::WHOLE,
        };
        let damage = changes.damage;
        self.damaged = damage;
        if quiet && damage == crate::Damage::None {
            self.submit(encoder);
            commit(false);
            return;
        }
        // Frosted glass reads the surface: drawn into a canvas, which can be
        // read.
        let glass = list.groups.iter().any(|g| g.live);
        // A turned frame, or one shown in part, is always drawn in a canvas:
        // it is turned, or grown, from it.
        // One of another shape is of a turn ago: the target's size is as it
        // was, the picture upright is not.
        if target.canvas.as_ref().is_some_and(|c| [c.texture.width(), c.texture.height()] != [width, height]) {
            target.canvas = None;
        }
        let use_canvas = !list.is_straight() || (target.copyable && (target.canvas.is_some() || target.streak >= CANVAS_STREAK || glass));
        if !use_canvas {
            target.canvas = None;
        } else if target.canvas.is_none() {
            let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("canvas"),
                size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: target.format,
                // Read by its own frosted glass, too.
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            log::debug!("surface {id}: drawn into a canvas, only what changes");
            target.canvas = Some(Canvas { texture, view, valid: false });
        }

        // How long the buffer took to come back: a frame the eye catches late
        // because the GPU or the compositor held it, said apart from one that
        // took long to draw.
        let asked = std::time::Instant::now();
        let frame = match &mut target.out {
            Out::Offscreen(t) => match t {
                Some(t) => Ok(Frame::Offscreen(t.clone())),
                None => Err(wgpu::CurrentSurfaceTexture::Lost),
            },
            Out::Surface(_) => {
                let acquire = |t: &Target| match &t.out {
                    Out::Surface(s) => s.get_current_texture(),
                    Out::Offscreen(_) => unreachable!("a surface's target"),
                };
                let mut acquired = acquire(target);
                if matches!(acquired, wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost) {
                    // Once more, with a new swapchain: nothing else would draw this
                    // frame again.
                    target.configure(&self.device, target_size[0], target_size[1]);
                    acquired = acquire(target);
                }
                match acquired {
                    wgpu::CurrentSurfaceTexture::Success(frame) | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => Ok(Frame::Surface(frame)),
                    other => Err(other),
                }
            }
        };
        let waited = asked.elapsed();
        self.waited = waited;
        if waited > std::time::Duration::from_millis(8) {
            log::warn!("surface {id}: waited {} ms for a buffer", waited.as_millis());
        }
        let frame = match frame {
            Ok(frame) => frame,
            Err(other) => {
                log::warn!("surface {id}: no frame to draw into: {other:?}");
                target.size = None;
                // The groups drawn are kept by their keys: what was recorded
                // goes, or they would stay empty.
                self.submit(encoder);
                // The frame callback still has to go, or nothing would ask
                // for the next frame.
                commit(false);
                return;
            }
        };
        let frame_view = frame.texture().create_view(&wgpu::TextureViewDescriptor::default());
        let format = target.format;
        let mut viewport = target
            .viewport
            .take()
            .unwrap_or_else(|| {
                let cache = &self.text.get_or_insert_with(|| Text::new(&self.device)).cache;
                glyphon::Viewport::new(&self.device, cache)
            });
        viewport.update(&self.queue, glyphon::Resolution { width, height });

        let target = self.targets.get_mut(&id).expect("target");
        match &mut target.canvas {
            Some(canvas) => {
                let region = if canvas.valid { damage } else { Damage::Whole };
                let view = canvas.view.clone();
                let texture = canvas.texture.clone();
                let (region, frosts) = self.plan_frosts(id, format, [width, height], &list, region, &changes.at);
                log::trace!("surface {id}: damage {region:?}");
                self.damaged = region;
                self.render_damage(&mut encoder, &view, format, id, [width, height], &list, &mut viewport, region, &texture, &frosts);
                let target = self.targets.get_mut(&id).expect("target");
                let canvas = target.canvas.as_mut().expect("canvas");
                canvas.valid = true;
                if list.is_straight() {
                    encoder.copy_texture_to_texture(
                        canvas.texture.as_image_copy(),
                        frame.texture().as_image_copy(),
                        wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
                    );
                } else {
                    let from = canvas.view.clone();
                    self.draw_turned(&mut encoder, &from, [width, height], id, &list, &frame_view, target_size, format, &mut viewport);
                }
            }
            None => self.render(&mut encoder, &frame_view, format, id, [width, height], &list, &mut viewport, None, None),
        }
        self.submit(encoder);
        commit(true);
        if let Frame::Surface(frame) = frame {
            self.queue.present(frame);
        }
        if let Some(text) = &mut self.text {
            for (atlas, _) in text.atlases.values_mut() {
                atlas.trim();
            }
        }
        let target = self.targets.get_mut(&id).expect("target");
        target.viewport = Some(viewport);
        target.last = Some(list);
    }

    /// Each blurred subtree of `list` not already kept: drawn into a texture
    /// its bounds' size, blurred, and kept by its key for the image that
    /// shows it. Each is submitted on its own: the pipelines hold one
    /// frame's data, and the surface's frame comes after.
    /// `list` drawn into a texture of `width` × `height` and read back as
    /// straight-alpha RGBA. Drawn in the pipelines' format when a surface
    /// came first (a compositor's screen is BGRA), swapped back on reading.
    pub(crate) fn snapshot(&mut self, width: u32, height: u32, list: &DrawList) -> Result<Vec<u8>, String> {
        const SNAPSHOT: SurfaceId = SurfaceId::MAX;
        // Not sRGB, as the surfaces are not: colours arrive encoded. The
        // pipelines' format, or the one an offscreen target takes before
        // anything is drawn: a snapshot taken first made pipelines for RGBA
        // that the offscreen frames after it, in BGRA, could not use
        // (Stroma with two screens, 2026-12-01).
        let format = match self.pipeline_format {
            Some(f @ wgpu::TextureFormat::Rgba8Unorm) => f,
            _ => wgpu::TextureFormat::Bgra8Unorm,
        };
        let bgra = format == wgpu::TextureFormat::Bgra8Unorm;
        let target = [width.max(1), height.max(1)];
        // Composed upright, drawn so, then turned onto the picture read.
        let [width, height] = crate::upright(list.turn, target);
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("snapshot"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            // Read back, and by its own frosted glass.
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        self.draw_groups(SNAPSHOT, format, list, &mut encoder);
        let cache = &self.text.get_or_insert_with(|| Text::new(&self.device)).cache;
        let mut viewport = glyphon::Viewport::new(&self.device, cache);
        viewport.update(&self.queue, glyphon::Resolution { width, height });
        let (_, frosts) = self.plan_frosts(SNAPSHOT, format, [width, height], list, Damage::Whole, &[]);
        self.render(&mut encoder, &view, format, SNAPSHOT, [width, height], list, &mut viewport, None, Some((&texture, &frosts[..])));
        let texture = if list.is_straight() {
            texture
        } else {
            let out = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("snapshot, turned"),
                size: wgpu::Extent3d { width: target[0], height: target[1], depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let out_view = out.create_view(&Default::default());
            self.draw_turned(&mut encoder, &view, [width, height], SNAPSHOT, list, &out_view, target, format, &mut viewport);
            out
        };
        let [width, height] = target;
        // Rows padded to the copy's alignment, unpadded after.
        let row = width * 4;
        let padded = row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("snapshot"),
            size: u64::from(padded) * u64::from(height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded), rows_per_image: Some(height) },
            },
            wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        );
        self.submit(encoder);
        let (done, waited) = std::sync::mpsc::channel();
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            let _ = done.send(r);
        });
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        waited.recv().map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
        let mapped = buffer.slice(..).get_mapped_range().map_err(|e| e.to_string())?;
        let mut out = Vec::with_capacity((row * height) as usize);
        for y in 0..height {
            let start = (y * padded) as usize;
            for p in mapped[start..start + row as usize].chunks_exact(4) {
                // Drawn premultiplied: straight for a picture file.
                let a = p[3];
                let un = |c: u8| if a == 0 { 0 } else { ((u32::from(c) * 255 + u32::from(a) / 2) / u32::from(a)).min(255) as u8 };
                let (r, b) = if bgra { (p[2], p[0]) } else { (p[0], p[2]) };
                out.extend_from_slice(&[un(r), un(p[1]), un(b), a]);
            }
        }
        drop(mapped);
        buffer.unmap();
        Ok(out)
    }

    /// `list` drawn as a screen in `encoding` would be, into a 10-bit
    /// texture (RGB10A2, red in the lowest bits), and its words read back.
    pub(crate) fn snapshot_encoded(&mut self, width: u32, height: u32, list: &DrawList, encoding: Encoding) -> Result<Vec<u32>, String> {
        // An owner of its own, let go of afterwards.
        const OWNER: u32 = 0x00ff_fffe;
        let id = owned(OWNER);
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("encoded snapshot"),
            size: wgpu::Extent3d { width: width.max(1), height: height.max(1), depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgb10a2Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        self.set_encoding(OWNER, encoding);
        let drawn = self.record_into_texture(&texture, id, list.clone(), false, None);
        self.set_encoding(OWNER, Encoding::Sdr);
        self.into_canvas.remove(&id);
        self.chains.remove(&id);
        self.let_go(id, std::collections::HashSet::new());
        drawn?;
        let (width, height) = (texture.width(), texture.height());
        let row = width * 4;
        let padded = row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("encoded snapshot"),
            size: u64::from(padded) * u64::from(height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo { buffer: &buffer, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded), rows_per_image: Some(height) } },
            wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        );
        self.submit(encoder);
        let (done, waited) = std::sync::mpsc::channel();
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            let _ = done.send(r);
        });
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        waited.recv().map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
        let mapped = buffer.slice(..).get_mapped_range().map_err(|e| e.to_string())?;
        let mut out = Vec::with_capacity((width * height) as usize);
        for y in 0..height {
            let start = (y * padded) as usize;
            out.extend(mapped[start..start + row as usize].chunks_exact(4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])));
        }
        drop(mapped);
        buffer.unmap();
        Ok(out)
    }

    /// The picture a surface's frame is turned into before its colours are
    /// changed, `size` large.
    fn between(&mut self, id: SurfaceId, size: [u32; 2], format: wgpu::TextureFormat) -> wgpu::TextureView {
        if self.between.get(&id).is_none_or(|(t, _)| [t.width(), t.height()] != size || t.format() != format) {
            let t = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("turned, to recolour"),
                size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let v = t.create_view(&Default::default());
            self.between.insert(id, (t, v));
        }
        self.between[&id].1.clone()
    }

    /// An upright picture (`from`, `upright` large) drawn turned by `turn`
    /// onto `to`, `size` large: a screen on its side. Pixel for pixel, as a
    /// quarter turn takes texel centres to pixel centres; with `part`, that
    /// much of it alone, grown to fill it (`DrawList::part`), and what is
    /// `above` it. Its colours changed as it asks (`DrawList::recolour`).
    #[allow(clippy::too_many_arguments)]
    fn draw_turned(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        from: &wgpu::TextureView,
        upright: [u32; 2],
        id: SurfaceId,
        shown: &DrawList,
        to: &wgpu::TextureView,
        size: [u32; 2],
        format: wgpu::TextureFormat,
        viewport: &mut glyphon::Viewport,
    ) {
        let key = turned_key(id);
        // Its colours changed: turned into a picture of its own first, when
        // it is, and that recoloured onto `to`.
        if let Some(how) = shown.recolour {
            let between = (shown.turn != 0 || shown.part.is_some()).then(|| self.between(id, size, format));
            if let Some(between) = &between {
                let plain = DrawList { turn: shown.turn, part: shown.part, above: shown.above.clone(), ..Default::default() };
                self.draw_turned(encoder, from, upright, id, &plain, between, size, format, viewport);
            }
            let pass = self.recolour.get_or_insert_with(|| crate::recolour::Pass::new(&self.device));
            pass.draw(&self.device, encoder, &how, between.as_ref().unwrap_or(from), to, format);
            return;
        }
        let images = self.images.get_or_insert_with(|| image::Pipeline::new(&self.device, &self.queue, format));
        images.adopt(id, &self.device, key, from, u64::from(upright[0]) * u64::from(upright[1]) * 4);
        let up = [upright[0] as f32, upright[1] as f32];
        let turned = crate::turn_matrix(shown.turn, up);
        let mut list = DrawList::default();
        list.push_image(crate::Image {
            key,
            pixels: Default::default(),
            width: upright[0],
            height: upright[1],
            origin: [0.0, 0.0],
            size: up,
            uv: shown.part.unwrap_or([0.0, 0.0, 1.0, 1.0]),
            radius: 0.0,
            alpha: 1.0,
            clip: crate::Rect::NO_CLIP,
            fade: [0.0; 4],
            transform: turned,
            filter: crate::Image::NO_FILTER,
            mask: None,
            blend: crate::Image::OPAQUE,
        });
        if shown.part.is_some() {
            for i in &shown.above {
                list.push_image(crate::Image { transform: turned, ..i.clone() });
            }
        }
        self.render(encoder, to, format, id, size, &list, viewport, None, None);
    }

    fn draw_groups(&mut self, id: SurfaceId, format: wgpu::TextureFormat, list: &DrawList, encoder: &mut wgpu::CommandEncoder) {
        // Frosted glass is read from the surface as it is drawn (`render`).
        for group in list.groups.iter().filter(|g| !g.live) {
            if self.images.as_ref().is_some_and(|i| i.has(group.key)) || self.shaders.as_ref().is_some_and(|s| s.has_backdrop(group.key)) {
                continue;
            }
            let [x0, y0, x1, y1] = group.bounds;
            let size = [((x1 - x0).max(1.0)) as u32, ((y1 - y0).max(1.0)) as u32];
            let sheet = self.pool.take(&self.device, format, size, "blurred subtree");
            let moved = group.list_for_texture(x0, y0);
            // A viewport of its own in this frame: its size is written
            // through the queue, before the whole submission runs.
            let slot = self.viewport_cursor;
            self.viewport_cursor += 1;
            if self.group_viewports.len() <= slot {
                self.group_viewports.push(None);
            }
            let mut viewport = self.group_viewports[slot].take().unwrap_or_else(|| {
                let cache = &self.text.get_or_insert_with(|| Text::new(&self.device)).cache;
                glyphon::Viewport::new(&self.device, cache)
            });
            viewport.update(&self.queue, glyphon::Resolution { width: size[0], height: size[1] });
            // Recorded in the frame's encoder: the pipelines' buffers are
            // written in it, in order, so this drawing reads its own data
            // and the frame after it its own.
            self.render(encoder, &sheet.view, format, id, size, &moved, &mut viewport, None, None);
            self.group_viewports[slot] = Some(viewport);
            // Unblurred, what is under a node for a shader to read.
            let done = if group.sigma > 0.0 {
                let blur = self.blur.get_or_insert_with(|| blur::Pipeline::new(&self.device, format));
                blur.choose(&self.device, format);
                blur.blur(&self.device, encoder, &mut self.pool, sheet, group.sigma)
            } else {
                sheet
            };
            let done = self.post_process(group, done, format, encoder);
            if let Some(images) = &mut self.images {
                images.adopt(id, &self.device, group.key, &done.view, u64::from(size[0]) * u64::from(size[1]) * 4);
            }
            if let Some(shaders) = &mut self.shaders {
                shaders.adopt_backdrop(id, &self.device, group.key, &done.view);
            }
            // Back to the pool when no longer shown; not one through passes,
            // whose pictures a pass may read again next frame (`g_previous`).
            if group.passes.is_empty()
                && let Some((_, old)) = self.group_sheets.insert(group.key, (id, done))
            {
                self.pool.give(old);
            }
            log::debug!("surface {id}: drew a group, {}×{} px, blurred over {:.1} px", size[0], size[1], group.sigma);
        }
    }

    /// `stage`, a group as drawn, through its passes in turn: each reads
    /// what the one before left (its `g_backdrop`) and draws over its own
    /// box in a copy of it, emptied first, so what a pass returns there
    /// replaces what was; outside its box the picture goes on as it was.
    fn post_process(&mut self, group: &crate::Group, mut stage: blur::Sheet, format: wgpu::TextureFormat, encoder: &mut wgpu::CommandEncoder) -> blur::Sheet {
        if group.passes.is_empty() {
            return stage;
        }
        let size = stage.size;
        let shaders = self.shaders.get_or_insert_with(|| shader::Pipeline::new(&self.device, format));
        shaders.choose(&self.device, format);
        let clear = self.clear.entry(format).or_insert_with(|| Clear::new(&self.device, format));
        for (i, pass) in group.passes.iter().enumerate() {
            // The picture this pass reads, named only while it draws, with
            // what it drew last time beside it when it reads that.
            let reading = group.key ^ 0x9e37_79b9_7f4a_7c15u64.wrapping_mul(i as u64 + 1);
            let remembers = pass.source.contains("g_previous");
            let before = if remembers { self.previous.get(&(pass.node, i)).filter(|p| p.1 == size).map(|p| &p.0) } else { None };
            shaders.adopt_pass(&self.device, reading, &stage.view, before);
            let mut drawn = pass.clone();
            drawn.backdrop = Some((reading, pass.backdrop.map_or([0.0; 4], |(_, at)| at)));
            let next = blur::Sheet::new(&self.device, format, size, "post-processing pass");
            encoder.copy_texture_to_texture(
                stage.texture.as_image_copy(),
                next.texture.as_image_copy(),
                wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
            );
            shaders.upload(&self.device, &mut crate::write::Write { encoder: &mut *encoder, belt: &mut self.belt }, [size[0] as f32, size[1] as f32], std::slice::from_ref(&drawn));
            // The pass's box, whole pixels, inside the texture.
            let x0 = drawn.origin[0].floor().clamp(0.0, size[0] as f32) as u32;
            let y0 = drawn.origin[1].floor().clamp(0.0, size[1] as f32) as u32;
            let x1 = (drawn.origin[0] + drawn.size[0] * drawn.scale).ceil().clamp(0.0, size[0] as f32) as u32;
            let y1 = (drawn.origin[1] + drawn.size[1] * drawn.scale).ceil().clamp(0.0, size[1] as f32) as u32;
            if x1 > x0 && y1 > y0 {
                let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("post-processing pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &next.view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                    })],
                    ..Default::default()
                });
                rp.set_scissor_rect(x0, y0, x1 - x0, y1 - y0);
                clear.draw(&mut rp);
                shaders.draw(&mut rp, 0..1);
            }
            shaders.drop_backdrop(reading);
            self.passes_drawn += 1;
            if remembers {
                self.previous.insert((pass.node, i), (next.texture.create_view(&Default::default()), size, self.passes_drawn));
            }
            stage = next;
        }
        // A pass not drawn for a while is gone, or rests: its picture goes.
        let now = self.passes_drawn;
        self.previous.retain(|_, p| now - p.2 < 4096);
        stage
    }

    /// What a frame of surface `id` draws again and makes of its frosted
    /// glass, given what changed in it (see [`crate::frost`]).
    fn plan_frosts(&mut self, id: SurfaceId, format: wgpu::TextureFormat, size: [u32; 2], list: &DrawList, damage: Damage, at: &[(usize, [u32; 4])]) -> (Damage, Vec<Frost>) {
        if !list.groups.iter().any(|g| g.live) {
            // What its glass held is of frames gone by now.
            if let Some(chain) = self.chains.get_mut(&id) {
                chain.held.clear();
            }
            return (damage, Vec::new());
        }
        let blur = self.blur.get_or_insert_with(|| blur::Pipeline::new(&self.device, format));
        blur.choose(&self.device, format);
        let chain = self.chains.entry(id).or_insert_with(|| blur::Chain::new(blur, &self.device, size));
        if chain.size != size || chain.format != format {
            *chain = blur::Chain::new(blur, &self.device, size);
        }
        chain.plan(list, damage, at)
    }

    /// `list` drawn into `view`, `canvas`'s, which holds the frame before:
    /// only what `damage` says.
    #[allow(clippy::too_many_arguments)]
    fn render_damage(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        format: wgpu::TextureFormat,
        id: SurfaceId,
        size: [u32; 2],
        list: &DrawList,
        viewport: &mut glyphon::Viewport,
        damage: Damage,
        canvas: &wgpu::Texture,
        frosts: &[Frost],
    ) {
        match damage {
            Damage::Whole => self.render(encoder, view, format, id, size, list, viewport, None, Some((canvas, frosts))),
            Damage::Within(rects) => {
                let part = list.within(rects.bounds());
                self.render(encoder, view, format, id, size, &part, viewport, Some(rects), Some((canvas, frosts)));
                if let Some(images) = &mut self.images {
                    images.showing(id, list.images.iter().map(|i| i.key));
                }
                if let Some(shaders) = &mut self.shaders {
                    shaders.touch(list.shaders.iter().map(|s| s.key));
                }
            }
            Damage::None => {}
        }
    }

    /// Draws `list` into `view`: the whole of it cleared first, or only
    /// `within` (x, y, width, height), cleared and drawn over again while
    /// the rest keeps what the view held.
    #[allow(clippy::too_many_arguments)]
    fn render(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        format: wgpu::TextureFormat,
        id: SurfaceId,
        size: [u32; 2],
        list: &DrawList,
        viewport: &mut glyphon::Viewport,
        within: Option<crate::Rects>,
        glass: Option<(&wgpu::Texture, &[Frost])>,
    ) {
        let [width, height] = size;
        // The first 8-bit format drawn in: what a snapshot or a new target
        // takes (an HDR screen's half floats are never one).
        if format != wgpu::TextureFormat::Rgba16Float {
            self.pipeline_format.get_or_insert(format);
        }
        // Frosted glass to make in this frame: each read from `view`'s
        // texture once the layers under its image are drawn, where it reads.
        let mut jobs: Vec<(usize, [f32; 4], &Frost)> = Vec::new();
        // The images as drawn: frosted glass shows its area of the surface's
        // frost, so its key and uv are the frost's.
        let mut patched: Option<Vec<crate::Image>> = None;
        if let Some((_, frosts)) = glass
            && let (Some(chain), Some(blur)) = (self.chains.get_mut(&id), &self.blur)
        {
            let layers: Vec<(Layer, Layer)> = list.layers().collect();
            let images = self.images.get_or_insert_with(|| image::Pipeline::new(&self.device, &self.queue, format));
            let mut shown = list.images.clone();
            for f in frosts {
                let Some(i) = list.images.iter().position(|i| i.key == f.key) else { continue };
                let Some(layer) = layers.iter().position(|(a, z)| i >= a.images && i < z.images) else { continue };
                let key = (1 << 62) | (u64::from(id) << 16) | ((f.level as u64) << 8) | f.slot as u64;
                let (out, made) = chain.ensure(blur, &self.device, f.level, f.slot);
                if made || !images.has(key) {
                    images.adopt(id, &self.device, key, &out.view, u64::from(out.size[0]) * u64::from(out.size[1]) * 4);
                }
                self.frost_used.push(key);
                // Its rectangle on the surface, as a part of the frost, which
                // covers the surface at 1 / 2^level.
                let img = &mut shown[i];
                let g = f.bounds;
                let px = |u: f32, lo: f32, hi: f32| lo + u * (hi - lo);
                let (x0, y0) = (px(img.uv[0], g[0], g[2]), px(img.uv[1], g[1], g[3]));
                let (x1, y1) = (px(img.uv[2], g[0], g[2]), px(img.uv[3], g[1], g[3]));
                let (w, h) = (((out.size[0] as u64) << f.level) as f32, ((out.size[1] as u64) << f.level) as f32);
                img.uv = [x0 / w, y0 / h, x1 / w, y1 / h];
                img.key = key;
                if let Some(reads) = f.reads(size) {
                    jobs.push((layer, reads, f));
                }
            }
            patched = Some(shown);
        }
        let shown: &[crate::Image] = patched.as_deref().unwrap_or(&list.images);
        let shapes = self.rects.get_or_insert_with(|| rect::Pipeline::new(&self.device, format));
        shapes.choose(&self.device, format);
        shapes.upload(&self.device, &self.queue, &mut crate::write::Write { encoder: &mut *encoder, belt: &mut self.belt }, [width as f32, height as f32], &list.rects, &list.fields);
        let paths = self.paths.get_or_insert_with(|| path::Pipeline::new(&self.device, format));
        paths.choose(&self.device, format);
        paths.upload(&self.device, &mut crate::write::Write { encoder: &mut *encoder, belt: &mut self.belt }, [width as f32, height as f32], &list.paths);
        let images = self.images.get_or_insert_with(|| image::Pipeline::new(&self.device, &self.queue, format));
        images.choose(&self.device, format);
        // A client's picture read as another's mask too (a compositor cuts
        // a see-through window's frost to its picture): brought in for the
        // mask whether or not this list draws it, else the frost was left
        // out of every frame that did not draw the window itself, and
        // flickered (Akusen, 2026-12-09: Floema).
        for key in list.images.iter().flat_map(|i| std::iter::once(i.key).chain(i.mask.map(|m| m.key))) {
            if !images.has(key)
                && let Some(view) = self.externals.view(key)
            {
                images.adopt(id, &self.device, key, view, 0);
            }
        }
        let externals = &self.externals;
        images.upload(
            id,
            &self.device,
            &self.queue,
            &mut crate::write::Write { encoder: &mut *encoder, belt: &mut self.belt },
            [width as f32, height as f32],
            shown,
            &|key| externals.decoding(key),
            self.canvas_now,
        );
        let shaders = self.shaders.get_or_insert_with(|| shader::Pipeline::new(&self.device, format));
        shaders.choose(&self.device, format);
        shaders.upload(&self.device, &mut crate::write::Write { encoder: &mut *encoder, belt: &mut self.belt }, [width as f32, height as f32], &list.shaders);
        // Shader nodes' simulations step before anything is drawn.
        shaders.simulate(encoder);
        // Sprites are kept as images are, and bound from there.
        for e in &list.emitters {
            if let Some(s) = &e.sprite {
                images.ensure(&self.device, &self.queue, s.key, &s.pixels, s.width, s.height);
            }
        }
        let particles = self.particles.get_or_insert_with(|| particles::Pipeline::new(&self.device, format, images.texture_layout()));
        particles.choose(&self.device, format);
        particles.upload(&self.device, &mut crate::write::Write { encoder: &mut *encoder, belt: &mut self.belt }, [width as f32, height as f32], &list.emitters);
        // Simulated particles stepped to this frame's time before they are
        // drawn.
        particles.simulate(encoder);
        let clear = self.clear.entry(format).or_insert_with(|| Clear::new(&self.device, format));

        let (atlas, renderers, swash) = self.text.get_or_insert_with(|| Text::new(&self.device)).of(&self.device, &self.queue, format);
        let layers: Vec<(Layer, Layer)> = list.layers().collect();
        let mut fonts = self.fonts.lock().unwrap();
        // Renderers of their own in this frame, after the ones its other
        // drawings took: each prepares its vertices through the queue.
        let mut used = self.text_cursor;
        // Which text renderer each layer's texts are in.
        let mut text_at: Vec<Option<usize>> = vec![None; layers.len()];
        for (l, (from, to)) in layers.iter().enumerate() {
            let texts = &list.texts[from.texts..to.texts];
            if texts.is_empty() {
                continue;
            }
            text_at[l] = Some(used);
            // Another format's drawings may have taken more renderers this
            // frame than this format has made.
            while renderers.len() <= used {
                renderers.push(glyphon::TextRenderer::new(
                    atlas,
                    &self.device,
                    wgpu::MultisampleState::default(),
                    None,
                ));
            }
            let renderer = &mut renderers[used];
            used += 1;
            let areas = texts.iter().map(|t| glyphon::TextArea {
                buffer: &t.buffer,
                left: t.origin[0],
                top: t.origin[1],
                scale: t.scale,
                bounds: glyphon::TextBounds {
                    left: t.clip[0].max(-1.0e9) as i32,
                    top: t.clip[1].max(-1.0e9) as i32,
                    right: t.clip[2].min(1.0e9) as i32,
                    bottom: t.clip[3].min(1.0e9) as i32,
                },
                default_color: glyphon::Color::rgba(
                    (t.color[0] * 255.0).round() as u8,
                    (t.color[1] * 255.0).round() as u8,
                    (t.color[2] * 255.0).round() as u8,
                    (t.color[3] * 255.0).round() as u8,
                ),
                custom_glyphs: &[],
            });
            if let Err(e) = renderer.prepare(
                &self.device,
                &self.queue,
                &mut fonts,
                atlas,
                viewport,
                areas,
                swash,
            ) {
                log::warn!("text: {e}");
            }
        }
        drop(fonts);
        self.text_cursor = used;

        // Where each layer leaves paint: a changed rectangle draws only the
        // layers that reach it, and a frost need wait only for those that
        // reach its area.
        let reach: Vec<Option<[f32; 4]>> = layers.iter().map(|(from, to)| list.paint_between(*from, *to)).collect();
        // A frost may be made at any point from just after the last layer
        // under its image that paints into its area up to that image: what
        // is drawn in between does not touch it. Gathered at as few points
        // as hold them all (each at the latest point that still serves the
        // ones before it), so a bar of cells, each its own layer, splits
        // the pass once instead of once a cell.
        let mut jobs: Vec<(usize, usize, &Frost)> = jobs
            .into_iter()
            .map(|(layer, a, g)| {
                let earliest = (0..layer).rev().find(|l| reach[*l].is_some_and(|b| b[0] < a[2] && a[0] < b[2] && b[1] < a[3] && a[1] < b[3])).map_or(0, |l| l + 1);
                (earliest, layer, g)
            })
            .collect();
        jobs.sort_by_key(|j| j.1);
        let mut point: Option<usize> = None;
        let jobs: Vec<(usize, &Frost)> = jobs
            .into_iter()
            .map(|(earliest, layer, g)| match point {
                Some(p) if p >= earliest => (p, g),
                _ => {
                    point = Some(layer);
                    (layer, g)
                }
            })
            .collect();
        // The layers drawn in runs: before a run whose first layer is a
        // point where frosts are made, the pass ends, the frosts are read
        // and blurred, and the next pass goes on over what was drawn.
        let mut splits: Vec<usize> = jobs.iter().map(|j| j.0).collect();
        splits.sort_unstable();
        splits.dedup();
        let mut edges = vec![0];
        edges.extend(splits.iter().copied());
        edges.push(layers.len());
        let whole = [[0, 0, width, height]];
        let rects: &[[u32; 4]] = match &within {
            Some(r) => r.as_slice(),
            None => &whole,
        };
        let meets = |l: usize, r: [u32; 4]| {
            reach[l].is_some_and(|b| b[0] < (r[0] + r[2]) as f32 && (r[0] as f32) < b[2] && b[1] < (r[1] + r[3]) as f32 && (r[1] as f32) < b[3])
        };
        for (run, w) in edges.windows(2).enumerate() {
            let (first, last) = (w[0], w[1]);
            if run > 0
                && let Some((source, _)) = glass
                && let (Some(chain), Some(blur)) = (self.chains.get_mut(&id), &self.blur)
            {
                let glasses: Vec<&Frost> = jobs.iter().filter(|j| j.0 == first).map(|j| j.1).collect();
                chain.frost(blur, &self.device, encoder, source, &glasses);
            }
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("surface"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: if within.is_some() || run > 0 { wgpu::LoadOp::Load } else { wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT) },
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            // Each changed rectangle on its own, the rest untouched: emptied
            // first, then drawn again by everything that leaves paint there.
            for &[x, y, w, h] in rects {
                if within.is_some() {
                    pass.set_scissor_rect(x, y, w, h);
                    if run == 0 {
                        clear.draw(&mut pass);
                    }
                }
                // Layer by layer, each whole: a later layer's shapes lie over
                // everything an earlier one drew, and a raised one's cut what
                // lies under them first.
                for (l, (from, to)) in layers.iter().enumerate().take(last).skip(first) {
                    if within.is_some() && !meets(l, [x, y, w, h]) {
                        continue;
                    }
                    shapes.draw(&mut pass, from.rects as u32..to.rects as u32);
                    paths.draw(&mut pass, from.paths..to.paths);
                    images.draw(&mut pass, from.images..to.images);
                    shaders.draw(&mut pass, from.shaders..to.shaders);
                    particles.draw(&mut pass, from.emitters..to.emitters, images);
                    if let Some(t) = text_at[l]
                        && let Err(e) = renderers[t].render(atlas, viewport, &mut pass)
                    {
                        log::warn!("text: {e}");
                    }
                }
            }
        }
        // The frosts' parameters, written before this frame's passes run.
        if glass.is_some()
            && let Some(chain) = self.chains.get_mut(&id)
            && !chain.flush(&self.queue)
        {
            log::warn!("surface {id}: more frost passes than a frame holds; some glass is wrong this frame");
        }
    }
}

/// VK_KHR_external_semaphore_fd's functions on wgpu's own device.
fn semaphore_fd(instance: &wgpu::Instance, device: &wgpu::Device) -> Option<(ash::Device, ash::khr::external_semaphore_fd::Device)> {
    let instance = unsafe { instance.as_hal::<wgpu::hal::api::Vulkan>() }?;
    let hal = unsafe { device.as_hal::<wgpu::hal::api::Vulkan>() }?;
    let raw = hal.raw_device().clone();
    let f = ash::khr::external_semaphore_fd::Device::new(instance.shared_instance().raw_instance(), &raw);
    Some((raw, f))
}

/// The keys of the pictures a frame shows: its images (and masks) and its
/// groups'.
/// Whose a one-off `draw_into` is.
const INTO: SurfaceId = SurfaceId::MAX - 1;

/// The id a kept target's owner draws as, out of the way of surfaces'.
fn owned(owner: u32) -> SurfaceId {
    INTO - 1 - (owner & 0x00ff_ffff)
}

fn shown_keys(list: &DrawList) -> std::collections::HashSet<u64> {
    list.images.iter().chain(&list.above).flat_map(|i| std::iter::once(i.key).chain(i.mask.map(|m| m.key))).chain(list.groups.iter().map(|g| g.key)).collect()
}

/// A surface drawn into a texture of its own, kept between frames: only
/// what changes is drawn again, and the whole is copied to the swapchain.
struct Canvas {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    /// Whether it holds the last frame whole.
    valid: bool,
}

/// A buffer of somebody else's kept as a target (`Renderer::keep_target`).
struct KeptTarget {
    texture: wgpu::Texture,
    owner: SurfaceId,
    /// What its owner's canvas changed since it was last written: a screen's
    /// buffers take turns, each two or three frames old when it comes back.
    behind: Damage,
}

/// An owner's canvas (`keep_target`): its last frame, upright and before its
/// encoding, with the list it was drawn from, what the next is compared
/// with. Without one the next is drawn whole.
struct IntoCanvas {
    size: [u32; 2],
    format: wgpu::TextureFormat,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    last: Option<DrawList>,
}

/// Frames this close together are in a row.
const CANVAS_BEAT: std::time::Duration = std::time::Duration::from_millis(50);
/// After this many in a row, the surface gets a canvas.
const CANVAS_STREAK: u32 = 20;
/// A canvas not drawn into for this long is let go.
const CANVAS_IDLE: std::time::Duration = std::time::Duration::from_secs(2);

impl Text {
    fn new(device: &wgpu::Device) -> Text {
        Text { atlases: HashMap::new(), swash: glyphon::SwashCache::new(), cache: glyphon::Cache::new(device) }
    }

    /// `format`'s atlas and renderers, made the first time.
    fn of(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat) -> (&mut glyphon::TextAtlas, &mut Vec<glyphon::TextRenderer>, &mut glyphon::SwashCache) {
        let cache = &self.cache;
        // Web: sRGB-encoded colours in a linear target, as the rects.
        let (atlas, renderers) = self.atlases.entry(format).or_insert_with(|| (glyphon::TextAtlas::with_color_mode(device, queue, cache, format, glyphon::ColorMode::Web), Vec::new()));
        (atlas, renderers, &mut self.swash)
    }
}

/// Empties the scissored part of a pass: transparent, written over what is
/// there rather than blended with it.
struct Clear {
    pipeline: wgpu::RenderPipeline,
}

impl Clear {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Clear {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("clear"),
            source: wgpu::ShaderSource::Wgsl(
                "@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
                    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
                    return vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
                }
                @fragment fn fs() -> @location(0) vec4<f32> { return vec4<f32>(0.0); }"
                    .into(),
            ),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("clear"),
            layout: None,
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), buffers: &[], compilation_options: Default::default() },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        Clear { pipeline }
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        pass.set_pipeline(&self.pipeline);
        pass.draw(0..3, 0..1);
    }
}

/// How GPU memory is taken from the driver: in blocks of 8 MiB, never
/// larger (host blocks half that), so what one picture larger than a
/// block takes has a block of its own, given back with it. The allocator
/// keeps the last block of each kind however empty: grown with a client
/// that animated (`MemoryUsage` doubles them to 64 MiB, 32 for the host)
/// that was some 95 MB held after it had gone (Stroma's plan, phase 10).
/// `GENOMA_MEMORY_PERF` takes wgpu's large blocks instead.
fn memory_hints() -> wgpu::MemoryHints {
    const BLOCK: u64 = 8 << 20;
    if std::env::var_os("GENOMA_MEMORY_PERF").is_some() {
        return wgpu::MemoryHints::Performance;
    }
    wgpu::MemoryHints::Manual { suballocated_device_memory_block_size: BLOCK..BLOCK }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: u32 = 512;
    const H: u32 = 384;

    /// A screen's buffer, as `keep_target` would have imported it.
    fn buffer(gpu: &Gpu) -> wgpu::Texture {
        buffer_of(gpu, wgpu::TextureFormat::Bgra8Unorm)
    }

    fn buffer_of(gpu: &Gpu, format: wgpu::TextureFormat) -> wgpu::Texture {
        gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("a screen's buffer"),
            size: wgpu::Extent3d { width: W, height: H, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        })
    }

    fn read(gpu: &mut Gpu, texture: &wgpu::Texture) -> Vec<u8> {
        let size = u64::from(W) * 4 * u64::from(H);
        let b = gpu.device.create_buffer(&wgpu::BufferDescriptor { label: None, size, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
        let mut e = gpu.device.create_command_encoder(&Default::default());
        let layout = wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(W * 4), rows_per_image: Some(H) };
        e.copy_texture_to_buffer(texture.as_image_copy(), wgpu::TexelCopyBufferInfo { buffer: &b, layout }, texture.size());
        gpu.submit(e);
        b.slice(..).map_async(wgpu::MapMode::Read, |r| r.expect("mapped"));
        let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
        b.slice(..).get_mapped_range().expect("range").to_vec()
    }

    fn picture(key: u64, at: [f32; 2], size: [f32; 2]) -> crate::Image {
        crate::Image {
            key,
            pixels: Default::default(),
            width: 2,
            height: 2,
            origin: at,
            size,
            uv: [0.0, 0.0, 1.0, 1.0],
            radius: 0.0,
            alpha: 1.0,
            clip: crate::Rect::NO_CLIP,
            fade: [0.0; 4],
            transform: crate::Rect::IDENTITY,
            filter: crate::Image::NO_FILTER,
            mask: None,
            blend: 0,
        }
    }

    /// A desktop: a picture behind all, small things moving on it, and
    /// three glasses, the second lying over the first's edge, the third
    /// partly past the screen's.
    fn desktop(window: u64, t: f32) -> DrawList {
        let mut l = DrawList::default();
        l.push_image(picture(1, [0.0, 0.0], [W as f32, H as f32]));
        l.split();
        l.push_image(picture(2, [40.0 + t * 3.0, 60.5], [17.0, 23.0]));
        l.push_image(picture(3, [430.0, 300.0 - t * 2.0], [9.0, 9.0]));
        for (key, [x0, y0, x1, y1], sigma) in [(11u64, [30.0, 40.0, 230.0, 160.0], 18.0), (12, [200.0, 120.0, 330.0, 260.0], 18.0), (13, [400.0, 250.0, 600.0, 330.0], 6.0)] {
            let key = 1 << 63 | key;
            l.groups.push(crate::Group { key, list: DrawList::default(), bounds: [x0, y0, x1, y1], sigma, passes: Vec::new(), live: true });
            l.split();
            l.push_image(crate::Image { radius: 14.0, ..picture(key, [x0, y0], [x1 - x0, y1 - y0]) });
            l.push_image(picture(3, [x0 + 8.0, y0 + 8.0], [12.0, 12.0]));
        }
        l.split();
        l.push_image(picture(window, [260.0, 20.0], [90.0, 70.0]));
        l
    }

    /// A screen's frames drawn only where they changed are, pixel for
    /// pixel, the ones drawn whole: things moving under glass and beside
    /// it, glass over glass, a client's next buffer, the same one named or
    /// decoded anew, a frame the same as the last, one with more in it, the
    /// screen turned, its colours changed.
    #[test]
    fn a_screens_frame_drawn_where_it_changed_is_the_whole_one() {
        let fonts = std::sync::Arc::new(std::sync::Mutex::new(glyphon::cosmic_text::FontSystem::new_with_locale_and_db("en".into(), Default::default())));
        let mut gpu = match Gpu::new(None, fonts, Default::default()) {
            Ok(g) => g,
            Err(e) => {
                eprintln!("no Vulkan device, skipped: {e}");
                return;
            }
        };
        let bring = |gpu: &mut Gpu, b: u64, data: Vec<u8>| gpu.bring(b, external::External::Pixels { width: 2, height: 2, data }).expect("bring");
        bring(&mut gpu, 1, vec![255, 40, 0, 255, 0, 200, 30, 255, 20, 0, 255, 255, 240, 240, 10, 255]);
        bring(&mut gpu, 2, [10, 10, 250, 255].repeat(4));
        bring(&mut gpu, 3, [100, 100, 100, 128].repeat(4));
        bring(&mut gpu, 4, [250, 250, 250, 255].repeat(4));
        bring(&mut gpu, 5, [0, 120, 240, 255].repeat(4));
        for k in 1..=5 {
            gpu.name(k, k, None);
        }
        let (parts, whole) = (owned(1), owned(2));
        // Two buffers in turn, as a screen has: each holds an older frame.
        let buffers = [buffer(&gpu), buffer(&gpu)];
        let reference = buffer(&gpu);
        let wide = crate::Colour { transfer: crate::Transfer::Gamma22, to_bt709: [[1.2, -0.2, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], scale: 0.8 };
        for n in 0..24usize {
            let mut list = desktop(if n < 6 { 4 } else { 5 }, if n == 4 { 3.0 } else { n as f32 });
            match n {
                // The window's own picture decoded another way, then another
                // buffer under its name: no list says so.
                9 => gpu.describe(5, Some(wide)),
                11 => gpu.name(5, 2, None),
                13..15 => list.push_image(picture(2, [350.0, 350.0], [20.0, 20.0])),
                17..=20 => list.turn = 2,
                21.. => list.recolour = Some(crate::Recolour { matrix: [[0.3, 0.6, 0.1], [0.3, 0.6, 0.1], [0.3, 0.6, 0.1]], inverted: true }),
                _ => {}
            }
            let to = buffers[n % 2].clone();
            gpu.record_into_texture(&to, parts, list.clone(), false, None).expect("drawn");
            let shown = read(&mut gpu, &to);
            if let Some(c) = gpu.into_canvas.get_mut(&whole) {
                c.last = None;
            }
            gpu.record_into_texture(&reference, whole, list, false, None).expect("drawn");
            let wanted = read(&mut gpu, &reference);
            let off = shown.chunks_exact(4).zip(wanted.chunks_exact(4)).enumerate().filter(|(_, (a, b))| a != b).map(|(i, (a, b))| (i as u32 % W, i as u32 / W, a.to_vec(), b.to_vec())).collect::<Vec<_>>();
            assert!(off.is_empty(), "frame {n}: {} pixels are not the whole frame's, the first {:?}", off.len(), off[0]);
        }
    }

    /// Three pictures to draw with; none without a Vulkan device.
    fn with_pictures() -> Option<Gpu> {
        let fonts = std::sync::Arc::new(std::sync::Mutex::new(glyphon::cosmic_text::FontSystem::new_with_locale_and_db("en".into(), Default::default())));
        let mut gpu = Gpu::new(None, fonts, Default::default()).map_err(|e| eprintln!("no Vulkan device, skipped: {e}")).ok()?;
        for (b, data) in [(1, vec![255, 40, 0, 255, 0, 200, 30, 255, 20, 0, 255, 255, 240, 240, 10, 255]), (2, [10, 10, 250, 255].repeat(4)), (3, [255, 255, 255, 255].repeat(4))] {
            gpu.bring(b, external::External::Pixels { width: 2, height: 2, data }).expect("bring");
            gpu.name(b, b, None);
        }
        Some(gpu)
    }

    /// A screen's three buffers, each written only where its owner's canvas
    /// changed since it last was, are bit for bit the whole frame: as drawn,
    /// in HDR and through a profile, whichever buffer comes next, with the
    /// screen turned or recoloured, its white or its encoding changed, a
    /// buffer made anew and one given another owner's frame in between.
    #[test]
    fn a_buffer_brought_up_to_date_is_the_whole_frame() {
        let Some(mut gpu) = with_pictures() else { return };
        let mut wide = moxcms::ColorProfile::new_display_p3();
        let curve = || Some(moxcms::ToneReprCurve::Parametric(vec![2.3]));
        (wide.red_trc, wide.green_trc, wide.blue_trc, wide.cicp) = (curve(), curve(), curve(), None);
        let profile = std::sync::Arc::new(crate::Profile::read(&wide.encode().unwrap()).unwrap());
        let hdr = |sdr_white| Encoding::Pq { sdr_white, srgb: false };
        let icc = |srgb| Encoding::Profile { profile: profile.clone(), srgb };
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut pick = move |n: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 33) as u32 % n
        };
        const FRAMES: usize = 240;
        // The screen, the reference drawn whole, and what is copied from.
        let (screen, reference, other) = (1, 2, 3);
        for (name, format, encodings) in [
            ("as drawn", wgpu::TextureFormat::Bgra8Unorm, [Encoding::Sdr, Encoding::Sdr]),
            ("in HDR", wgpu::TextureFormat::Rgb10a2Unorm, [hdr(203.0), hdr(400.0)]),
            ("with a profile", wgpu::TextureFormat::Bgra8Unorm, [icc(false), icc(true)]),
            ("in and out of HDR", wgpu::TextureFormat::Rgb10a2Unorm, [Encoding::Sdr, hdr(203.0)]),
        ] {
            let keep = |gpu: &mut Gpu, key: u64| {
                let texture = buffer_of(gpu, format);
                gpu.kept_targets.insert(key, KeptTarget { texture, owner: owned(screen), behind: Damage::Whole });
            };
            for key in 0..3 {
                keep(&mut gpu, key);
            }
            let (whole, from) = (buffer_of(&gpu, format), buffer_of(&gpu, format));
            let mut now = 0;
            for owner in [screen, reference] {
                gpu.set_encoding(owner, encodings[now].clone());
            }
            let (mut turned, mut in_part, mut still, mut t) = (0, 0, 0, 0.0);
            for n in 0..FRAMES {
                // In turn, as a screen's; now and then one comes sooner.
                let key = if pick(6) == 0 { u64::from(pick(3)) } else { n as u64 % 3 };
                match pick(40) {
                    0 => {
                        now = 1 - now;
                        for owner in [screen, reference] {
                            gpu.set_encoding(owner, encodings[now].clone());
                        }
                    }
                    1 => keep(&mut gpu, key),
                    2 => turned = 4,
                    3 => gpu.name(2, u64::from(2 + pick(2)), None),
                    4 => {
                        gpu.record_into_texture(&from, owned(other), desktop(3, 50.0), false, None).expect("drawn");
                        let (_, copied) = gpu.copy_kept(key, &[other], desktop(3, 50.0), false).expect("copied");
                        assert!(copied, "{name}: a frame of another's to copy");
                    }
                    _ => {}
                }
                // At rest for a while now and then: nothing changes.
                if n % 40 < 32 {
                    t = pick(30) as f32;
                }
                let mut list = desktop(3, t);
                match turned {
                    3.. => list.turn = 2,
                    1..3 => list.recolour = Some(crate::Recolour { matrix: [[0.3, 0.6, 0.1]; 3], inverted: true }),
                    _ => {}
                }
                turned = i32::max(turned - 1, 0);
                let texture = gpu.kept_targets[&key].texture.clone();
                gpu.record_into_texture(&texture, owned(screen), list.clone(), false, Some(key)).expect("drawn");
                for k in 0..3 {
                    match gpu.kept_targets[&k].behind {
                        Damage::Within(r) if k != key && r.area() < u64::from(W * H) => in_part += 1,
                        Damage::None if k != key => still += 1,
                        _ => {}
                    }
                }
                if let Some(c) = gpu.into_canvas.get_mut(&owned(reference)) {
                    c.last = None;
                }
                gpu.record_into_texture(&whole, owned(reference), list, false, None).expect("drawn");
                let (shown, wanted) = (read(&mut gpu, &texture), read(&mut gpu, &whole));
                let off = shown.chunks_exact(4).zip(wanted.chunks_exact(4)).enumerate().filter(|(_, (a, b))| a != b).map(|(i, (a, b))| (i as u32 % W, i as u32 / W, a.to_vec(), b.to_vec())).collect::<Vec<_>>();
                assert!(off.is_empty(), "{name}, frame {n}, buffer {key}: {} pixels are not the whole frame's, the first {:?}", off.len(), off[0]);
            }
            assert!(in_part > FRAMES / 2 && still > 10, "{name}: {in_part} buffers behind in part, {still} up to date");
            for key in 0..3 {
                gpu.forget_target(key);
            }
        }
    }

    /// A window whose next picture is told to differ only here and there is
    /// drawn again there alone, and is bit for bit the whole frame: at its
    /// size, larger, smaller, in part, rounded, cut, turned, under glass,
    /// with pictures skipped between two frames, some changes untold.
    #[test]
    fn a_pictures_changes_drawn_alone_are_the_whole_frame() {
        let Some(mut gpu) = with_pictures() else { return };
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut pick = move |n: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 33) as u32 % n
        };
        const SIDE: [u32; 2] = [160, 120];
        let (parts, whole) = (owned(1), owned(2));
        let (to, reference) = (buffer(&gpu), buffer(&gpu));
        let mut pixels = vec![200u8; (SIDE[0] * SIDE[1] * 4) as usize];
        let (c, s) = (0.2f32.cos(), 0.2f32.sin());
        let turned = [[c, -s, 60.0, 0.0], [s, c, -30.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];
        let mut key = 1000u64;
        gpu.bring(key, external::External::Pixels { width: SIDE[0], height: SIDE[1], data: pixels.clone() }).unwrap();
        gpu.name(key, key, None);
        let (mut alone, mut still) = (0, 0);
        const EACH: usize = 60;
        for (how, at, size, uv, clip, radius, transform) in [
            ("one to one", [200.0, 100.0], [160.0, 120.0], [0.0, 0.0, 1.0, 1.0], crate::Rect::NO_CLIP, 0.0, crate::Rect::IDENTITY),
            ("larger", [90.0, 60.0], [256.0, 192.0], [0.0, 0.0, 1.0, 1.0], crate::Rect::NO_CLIP, 12.0, crate::Rect::IDENTITY),
            ("smaller", [210.5, 100.5], [61.0, 47.0], [0.0, 0.0, 1.0, 1.0], crate::Rect::NO_CLIP, 6.0, crate::Rect::IDENTITY),
            ("in part, cut", [180.0, 90.0], [150.0, 100.0], [0.25, 0.125, 0.75, 0.5], [190.0, 100.0, 300.0, 170.0], 0.0, crate::Rect::IDENTITY),
            ("turned", [200.0, 120.0], [160.0, 120.0], [0.0, 0.0, 1.0, 1.0], crate::Rect::NO_CLIP, 8.0, turned),
        ] {
            for n in 0..EACH * 2 {
                // Alone at first, then with glass over it, which draws more.
                let glass = n >= EACH;
                // As many pictures as a client commits between two frames.
                for _ in 0..pick(4) {
                    let mut rects = Vec::new();
                    for _ in 0..pick(4) {
                        let (w, h) = (1 + pick(30), 1 + pick(20));
                        let r = [pick(SIDE[0] - w), pick(SIDE[1] - h), w, h];
                        // See-through, and clear now and then: its glass shows.
                        let a = [0, 90, 180, 255][pick(4) as usize];
                        let colour = [pick(a + 1) as u8, pick(a + 1) as u8, pick(a + 1) as u8, a as u8];
                        for y in r[1]..r[1] + h {
                            for x in r[0]..r[0] + w {
                                let i = ((y * SIDE[0] + x) * 4) as usize;
                                pixels[i..i + 4].copy_from_slice(&colour);
                            }
                        }
                        rects.push(r);
                    }
                    let before = key;
                    key += 1;
                    if pick(12) > 0 {
                        gpu.changed(key, crate::Change { before, size: SIDE, rects: crate::Rects::of(rects) });
                    }
                    gpu.bring(key, external::External::Pixels { width: SIDE[0], height: SIDE[1], data: pixels.clone() }).unwrap();
                    gpu.name(key, key, Some(before));
                }
                let mut list = desktop(3, 4.0);
                let window = crate::Image { uv, clip, radius, transform, ..picture(key, at, size) };
                // Under the glasses, as a window is under the shell's.
                let mut under = DrawList::default();
                under.push_image(list.images[0].clone());
                under.split();
                // Something moves behind it at times, and its own glass is
                // cut to its picture, as a compositor's is.
                under.push_image(picture(2, [230.0 + 4.0 * (n / 7) as f32, 130.0], [12.0, 9.0]));
                if glass {
                    let (own, [x, y], [w, h]) = (1 << 63 | 99, at, size);
                    under.groups.push(crate::Group { key: own, list: DrawList::default(), bounds: [x, y, x + w, y + h], sigma: 9.0, passes: Vec::new(), live: true });
                    under.split();
                    let mask = Some(crate::Mask { key, uv: Some(uv), full_at: 0.5 });
                    under.push_image(crate::Image { mask, clip, radius, transform, ..picture(own, at, size) });
                    under.split();
                }
                under.push_image(window);
                for g in std::mem::take(&mut list.groups).into_iter().filter(|_| glass) {
                    let i = list.images.iter().find(|i| i.key == g.key).unwrap().clone();
                    under.groups.push(g);
                    under.split();
                    under.push_image(i);
                }
                if n > 0 {
                    match under.changes(gpu.into_canvas[&parts].last.as_ref().unwrap(), [W, H], &gpu.news).damage {
                        Damage::None => still += 1,
                        Damage::Within(r) if r.area() < (size[0] * size[1] * 0.6) as u64 => alone += 1,
                        _ => {}
                    }
                }
                gpu.record_into_texture(&to, parts, under.clone(), false, None).expect("drawn");
                if let Some(c) = gpu.into_canvas.get_mut(&whole) {
                    c.last = None;
                }
                gpu.record_into_texture(&reference, whole, under, false, None).expect("drawn");
                let (shown, wanted) = (read(&mut gpu, &to), read(&mut gpu, &reference));
                let off = shown.chunks_exact(4).zip(wanted.chunks_exact(4)).enumerate().filter(|(_, (a, b))| a != b).map(|(i, (a, b))| (i as u32 % W, i as u32 / W, a.to_vec(), b.to_vec())).collect::<Vec<_>>();
                assert!(off.is_empty(), "{how}, frame {n}: {} pixels are not the whole frame's, the first {:?}", off.len(), off[0]);
            }
        }
        assert!(alone > EACH * 2 && still > EACH, "{alone} frames drawn in part, {still} not at all");
    }

    /// A clip is measured before the item's matrix: what moves behind the
    /// clip of something turned is drawn again where the turn puts it.
    #[test]
    fn what_moves_behind_a_turned_clip_is_drawn_where_it_lands() {
        let Some(mut gpu) = with_pictures() else { return };
        let (to, reference) = (buffer(&gpu), buffer(&gpu));
        // A half turn and a bit about the screen's middle.
        let (sin, cos) = 200f32.to_radians().sin_cos();
        let (x, y) = (W as f32 / 2.0, H as f32 / 2.0);
        let mut transform = crate::Rect::IDENTITY;
        transform[0] = [cos, -sin, 0.0, x - cos * x + sin * y];
        transform[1] = [sin, cos, 0.0, y - sin * x - cos * y];
        for n in 0..6 {
            let mut list = DrawList::default();
            list.push_image(picture(1, [0.0, 0.0], [W as f32, H as f32]));
            list.split();
            list.push_image(crate::Image { clip: [40.0, 40.0, 140.0, 120.0], transform, ..picture(2, [30.0 + 12.0 * n as f32, 50.0], [40.0, 30.0]) });
            gpu.record_into_texture(&to, owned(1), list.clone(), false, None).expect("drawn");
            gpu.record_into_texture(&reference, owned(10 + n), list, false, None).expect("drawn");
            let off = read(&mut gpu, &to).chunks_exact(4).zip(read(&mut gpu, &reference).chunks_exact(4)).filter(|(a, b)| a != b).count();
            assert_eq!(off, 0, "frame {n}");
        }
    }

    /// Two glasses of one size of blur each, side by side and made in one
    /// go, show what each shows alone.
    #[test]
    fn glasses_of_two_blurs_side_by_side_keep_their_own() {
        let Some(mut gpu) = with_pictures() else { return };
        let panes = [(1u64 << 63 | 1, [60.0, 60.0, 300.0, 160.0], 16.0), (1 << 63 | 2, [60.0, 166.0, 300.0, 266.0], 9.0)];
        assert_eq!(blur::levels(panes[0].2).0, blur::levels(panes[1].2).0, "halved alike");
        let shown = buffer(&gpu);
        let frame = |gpu: &mut Gpu, owner: u32, which: &[usize]| {
            let mut list = DrawList::default();
            list.push_image(picture(1, [0.0, 0.0], [W as f32, H as f32]));
            for i in 0..6 {
                list.push_image(picture(2 + i % 2, [70.0 + 36.0 * i as f32, 140.0], [18.0, 44.0]));
            }
            list.split();
            for (key, [x0, y0, x1, y1], sigma) in which.iter().map(|i| panes[*i]) {
                list.groups.push(crate::Group { key, list: DrawList::default(), bounds: [x0, y0, x1, y1], sigma, passes: Vec::new(), live: true });
                list.push_image(picture(key, [x0, y0], [x1 - x0, y1 - y0]));
            }
            gpu.record_into_texture(&shown, owned(owner), list, false, None).expect("drawn");
            read(gpu, &shown)
        };
        let both = frame(&mut gpu, 1, &[0, 1]);
        for (i, (_, [x0, y0, x1, y1], _)) in panes.into_iter().enumerate() {
            let alone = frame(&mut gpu, 2 + i as u32, &[i]);
            let off = (y0 as usize..y1 as usize).flat_map(|y| (x0 as usize..x1 as usize).map(move |x| (y * W as usize + x) * 4)).filter(|at| both[*at..at + 4] != alone[*at..at + 4]).count();
            assert_eq!(off, 0, "glass {i}");
        }
    }

    /// The same over hundreds of frames made up as they come: small things
    /// moving under large glass, glass over glass over glass of one blur
    /// and of several, glass that moves, opens behind a clip, tilts, comes
    /// and goes. And most of those frames are drawn in a part of the screen.
    #[test]
    fn whatever_moves_under_glass_the_part_drawn_is_the_whole_one() {
        let fonts = std::sync::Arc::new(std::sync::Mutex::new(glyphon::cosmic_text::FontSystem::new_with_locale_and_db("en".into(), Default::default())));
        let mut gpu = match Gpu::new(None, fonts, Default::default()) {
            Ok(g) => g,
            Err(e) => {
                eprintln!("no Vulkan device, skipped: {e}");
                return;
            }
        };
        for (b, data) in [(1, vec![255, 40, 0, 255, 0, 200, 30, 255, 20, 0, 255, 255, 240, 240, 10, 255]), (2, [10, 10, 250, 255].repeat(4)), (3, [100, 100, 100, 128].repeat(4))] {
            gpu.bring(b, external::External::Pixels { width: 2, height: 2, data }).expect("bring");
            gpu.name(b, b, None);
        }
        // xorshift: the same frames at every run.
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut pick = move |n: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 33) as u32 % n
        };
        struct Pane {
            key: u64,
            at: [f32; 4],
            sigma: f32,
            open: f32,
            tilt: f32,
            shown: bool,
        }
        let mut panes: Vec<Pane> = [([20.0, 20.0, 300.0, 330.0], 18.0), ([60.0, 90.0, 120.0, 140.0], 18.0), ([130.0, 160.0, 250.0, 150.0], 18.0), ([330.0, 11.0, 170.0, 361.0], 18.0), ([350.0, 50.0, 90.0, 61.0], 7.0), ([5.0, 300.0, 60.0, 60.0], 3.0)]
            .into_iter()
            .enumerate()
            .map(|(i, (at, sigma))| Pane { key: 1 << 63 | (i as u64 + 1), at, sigma, open: 1.0, tilt: 0.0, shown: true })
            .collect();
        let mut dots: Vec<[f32; 2]> = (0..4).map(|i| [40.0 + 110.0 * i as f32, 60.0 + 80.0 * i as f32]).collect();
        let (parts, whole) = (owned(1), owned(2));
        let (to, reference) = (buffer(&gpu), buffer(&gpu));
        let mut in_part = 0;
        const FRAMES: usize = 400;
        for n in 0..FRAMES {
            let d = pick(4) as usize;
            dots[d] = [(dots[d][0] + pick(15) as f32 - 7.0).clamp(-5.0, 505.0), (dots[d][1] + pick(15) as f32 - 7.0).clamp(-5.0, 380.0)];
            let p = pick(6) as usize;
            match pick(12) {
                0 => panes[p].at[0] += pick(21) as f32 - 10.0,
                1 => panes[p].open = pick(5) as f32 / 4.0,
                2 => panes[p].tilt = pick(3) as f32 * 0.1,
                3 => panes[p].shown = !panes[p].shown,
                _ => {}
            }
            let mut list = DrawList::default();
            list.push_image(picture(1, [0.0, 0.0], [W as f32, H as f32]));
            list.split();
            list.push_image(picture(2, dots[0], [11.0, 9.0]));
            list.push_image(picture(3, dots[1], [23.5, 14.0]));
            for (i, p) in panes.iter().enumerate().filter(|(_, p)| p.shown) {
                let [x, y, w, h] = p.at;
                let m = (p.sigma * 3.0).ceil();
                let area = [(x - m).max(0.0), (y - m).max(0.0), (x + w + m).min(W as f32), (y + h + m).min(H as f32)];
                let (aw, ah) = (area[2] - area[0], area[3] - area[1]);
                list.groups.push(crate::Group { key: p.key, list: DrawList::default(), bounds: area, sigma: p.sigma, passes: Vec::new(), live: true });
                list.split();
                let mut transform = crate::Rect::IDENTITY;
                transform[0][1] = p.tilt;
                list.push_image(crate::Image {
                    uv: [(x - area[0]) / aw, (y - area[1]) / ah, (x + w - area[0]) / aw, (y + h - area[1]) / ah],
                    clip: [x, y, x + w, y + h * p.open],
                    radius: 12.0,
                    transform,
                    ..picture(p.key, [x, y], [w, h])
                });
                // What a pane shows itself, under the panes above it.
                list.push_image(picture(3, [x + 10.0, y + 10.0], [30.0, 8.0]));
                if i == 2 {
                    list.push_image(picture(2, dots[2], [6.0, 6.0]));
                }
            }
            list.split();
            list.push_image(picture(2, dots[3], [13.0, 13.0]));
            if let Some(before) = gpu.into_canvas.get(&parts).and_then(|c| c.last.clone())
                && let Some(chain) = gpu.chains.get(&parts)
            {
                let mut held = chain.held.clone();
                if let c = list.changes(&before, [W, H], &Default::default())
                    && let (Damage::Within(r), _) = crate::frost::plan(&mut held, &list, c.damage, &c.at, [W, H])
                    && r.area() < u64::from(W * H)
                {
                    in_part += 1;
                }
            }
            gpu.record_into_texture(&to, parts, list.clone(), false, None).expect("drawn");
            if let Some(c) = gpu.into_canvas.get_mut(&whole) {
                c.last = None;
            }
            gpu.record_into_texture(&reference, whole, list, false, None).expect("drawn");
            let (shown, wanted) = (read(&mut gpu, &to), read(&mut gpu, &reference));
            let off = shown.chunks_exact(4).zip(wanted.chunks_exact(4)).enumerate().filter(|(_, (a, b))| a != b).map(|(i, (a, b))| (i as u32 % W, i as u32 / W, a.to_vec(), b.to_vec())).collect::<Vec<_>>();
            assert!(off.is_empty(), "frame {n}: {} pixels are not the whole frame's, the first {:?}", off.len(), off[0]);
        }
        assert!(in_part > FRAMES / 2, "{in_part} of {FRAMES} frames drawn in part");
    }
}

/// The key a target's upright frame is shown under while it is turned onto
/// the target: one a target, apart from every picture's and group's.
fn turned_key(id: SurfaceId) -> u64 {
    0x7475_726e_0000_0000 | u64::from(id)
}
