//! Blur for a subtree drawn into a texture of its own (`blur_radius`): a
//! Gaussian, separable, two passes; a wide one is done on the texture
//! halved first, as many times as it takes, which the eye cannot tell from
//! the whole and costs a fraction.

use crate::formats::ByFormat;
use crate::frost::{Area, Frost};
pub(crate) const SOURCE: &str = r#"
struct Params {
    // One texel of the source, 0…1 units.
    texel: vec2<f32>,
    // The pass's direction, in texels: (1, 0) or (0, 1); (0, 0) copies.
    direction: vec2<f32>,
    sigma: f32,
    taps: f32,
    // Texels of the source under one of the target.
    scale: vec2<f32>,
};
@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var smp: sampler;
@group(0) @binding(2) var<uniform> params: Params;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
}

// Where to read comes from the pixel alone, never from the region it is
// drawn in: a part made again is, bit for bit, what the whole would be.
@fragment
fn fs(@builtin(position) at_pixel: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = at_pixel.xy * params.scale * params.texel;
    if (params.taps < 0.5) {
        return textureSample(source, smp, uv);
    }
    // Pairs of taps read between two texels at once, weighted as both.
    var sum = textureSample(source, smp, uv);
    var total = 1.0;
    let two = 2.0 * params.sigma * params.sigma;
    let n = i32(params.taps);
    for (var k = 1; k <= n; k = k + 2) {
        let a = exp(-f32(k * k) / two);
        let b = exp(-f32((k + 1) * (k + 1)) / two);
        let w = a + b;
        let at = (f32(k) * a + f32(k + 1) * b) / w;
        let offset = params.direction * params.texel * at;
        sum = sum + (textureSample(source, smp, uv + offset) + textureSample(source, smp, uv - offset)) * w;
        total = total + 2.0 * w;
    }
    return sum / total;
}
"#;

/// The widest a pass blurs, in its own texels, before the texture is
/// halved instead.
const MOST: f32 = 4.0;

/// A pass's parameters: 8 floats, and where the next one starts in the
/// shared buffer (dynamic offsets go by 256).
const PARAMS: u64 = 32;
const STRIDE: u64 = 256;
/// Halvings a frost may take: σ up to 64 physical pixels, more than any
/// glass asks for.
const LEVELS: usize = 4;

/// How many texels to each side a pass of `sigma` weighs.
fn taps(sigma: f32) -> f32 {
    (sigma * 3.0).ceil().max(1.0)
}

/// How far a blur of `sigma` reads, in its own texels: its taps go by pairs.
pub(crate) fn reach(sigma: f32) -> u32 {
    taps(sigma) as u32 + 1
}

fn params(source: [u32; 2], direction: [f32; 2], sigma: f32, scale: [f32; 2]) -> [f32; 8] {
    let taps = if direction == [0.0, 0.0] { 0.0 } else { taps(sigma) };
    [1.0 / source[0] as f32, 1.0 / source[1] as f32, direction[0], direction[1], sigma, taps, scale[0], scale[1]]
}

/// How many halvings a blur of `sigma` takes, and its sigma after them.
pub(crate) fn levels(sigma: f32) -> (usize, f32) {
    let (mut n, mut s) = (0, sigma);
    while s > MOST && n < LEVELS {
        n += 1;
        s /= 2.0;
    }
    (n, s)
}

/// The frosted glass of one surface: textures at the surface's size halved,
/// and the frosts per number of halvings, shared by every glass on it and
/// written region by region, so a frame makes none, whatever the glasses do.
/// What a glass shows is `out[level][slot]` where its area is.
pub(crate) struct Chain {
    pub size: [u32; 2],
    /// The format its sheets are in: the surface's.
    pub format: wgpu::TextureFormat,
    halves: Vec<Sheet>,
    across: Vec<Option<Sheet>>,
    /// Per number of halvings, the sheets frosts are kept on: glasses that
    /// overlap are on one each.
    out: Vec<Vec<Option<Kept>>>,
    /// What they hold, by glass.
    pub held: std::collections::HashMap<u64, crate::frost::Held>,
    /// Frames drawn.
    frame: u64,
    params: wgpu::Buffer,
    capacity: u64,
    /// Bindings that read each half, each `across`, and the surface itself.
    from_half: Vec<wgpu::BindGroup>,
    from_across: Vec<Option<wgpu::BindGroup>>,
    from_surface: Option<(wgpu::Texture, wgpu::BindGroup)>,
    /// Parameters written this frame, at their offsets.
    written: Vec<[f32; 8]>,
}

/// A sheet of frosts, with the last frame that had a glass on it.
struct Kept {
    sheet: Sheet,
    used: u64,
}

impl Chain {
    pub(crate) fn new(pipeline: &Pipeline, device: &wgpu::Device, size: [u32; 2]) -> Chain {
        let capacity = 1024;
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frost params"),
            size: capacity * STRIDE,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut halves = Vec::new();
        let mut at = size;
        for _ in 0..LEVELS {
            at = [at[0].div_ceil(2).max(1), at[1].div_ceil(2).max(1)];
            halves.push(Sheet::new(device, pipeline.format(), at, "frost half"));
        }
        let from_half = halves.iter().map(|h| pipeline.bind_view(device, &h.view, &params)).collect();
        Chain {
            size,
            format: pipeline.format(),
            halves,
            across: (0..=LEVELS).map(|_| None).collect(),
            out: (0..=LEVELS).map(|_| Vec::new()).collect(),
            held: Default::default(),
            frame: 0,
            params,
            capacity,
            from_half,
            from_across: (0..=LEVELS).map(|_| None).collect(),
            from_surface: None,
            written: Vec::new(),
        }
    }

    fn level_size(&self, level: usize) -> [u32; 2] {
        if level == 0 { self.size } else { self.halves[level - 1].size }
    }

    /// Frames a sheet with no glass on it is kept.
    const KEPT: u64 = 240;

    /// What this frame of `list` draws again and makes of its glass, where
    /// `damage` says what changed and `at` in which layers (see
    /// [`crate::frost::plan`]).
    pub(crate) fn plan(&mut self, list: &crate::DrawList, damage: crate::Damage, at: &[(usize, [u32; 4])]) -> (crate::Damage, Vec<Frost>) {
        let (damage, frosts) = crate::frost::plan(&mut self.held, list, damage, at, self.size);
        if damage == crate::Damage::None {
            return (damage, frosts);
        }
        self.frame += 1;
        for f in &frosts {
            if let Some(Some(k)) = self.out[f.level].get_mut(f.slot) {
                k.used = self.frame;
            }
        }
        for k in self.out.iter_mut().flatten() {
            if k.as_ref().is_some_and(|k| self.frame - k.used > Chain::KEPT) {
                *k = None;
            }
        }
        (damage, frosts)
    }

    /// The sheet of a frost of `level` halvings on `slot`, made the first
    /// time. True when made now (its picture is to be named again).
    pub(crate) fn ensure(&mut self, pipeline: &Pipeline, device: &wgpu::Device, level: usize, slot: usize) -> (&Sheet, bool) {
        let size = self.level_size(level);
        if self.across[level].is_none() {
            let across = Sheet::new(device, pipeline.format(), size, "frost across");
            self.from_across[level] = Some(pipeline.bind_view(device, &across.view, &self.params));
            self.across[level] = Some(across);
        }
        let kept = &mut self.out[level];
        if kept.len() <= slot {
            kept.resize_with(slot + 1, || None);
        }
        let made = kept[slot].is_none();
        let frame = self.frame;
        let kept = kept[slot].get_or_insert_with(|| Kept { sheet: Sheet::new(device, pipeline.format(), size, "frost"), used: frame });
        (&kept.sheet, made)
    }

    /// One pass's parameters, at the next offset.
    fn param(&mut self, p: [f32; 8]) -> u32 {
        self.written.push(p);
        ((self.written.len() - 1) as u64 * STRIDE) as u32
    }

    /// What `frosts` make, blurred from `surface` (the surface as drawn so
    /// far): each halving, then across and down, one pass each for all of
    /// one blur. Every texel is a blur of the surface there and nothing
    /// else, so parts that share some on the way write the same; those of
    /// another blur do not, and go across only once these are down.
    pub(crate) fn frost(&mut self, pipeline: &Pipeline, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, surface: &wgpu::Texture, frosts: &[&Frost]) {
        if frosts.is_empty() {
            return;
        }
        if self.from_surface.as_ref().is_none_or(|(t, _)| t != surface) {
            let view = surface.create_view(&Default::default());
            self.from_surface = Some((surface.clone(), pipeline.bind_view(device, &view, &self.params)));
        }
        let parts: Vec<(&Frost, Area)> = frosts.iter().flat_map(|f| f.make.iter().map(|m| (*f, *m))).collect();
        let inside = |a: Area, size: [u32; 2]| [a[0], a[1], a[2].min(size[0]), a[3].min(size[1])];
        // The texels each part reads of each half, from its own level up to
        // the first: twice those of the one after.
        let mut halvings: Vec<Vec<Area>> = vec![Vec::new(); LEVELS + 1];
        for (f, m) in &parts {
            let reach = reach(f.sigma);
            let mut at = [m[0].saturating_sub(reach), m[1].saturating_sub(reach), m[2] + reach, m[3] + reach];
            for level in (1..=f.level).rev() {
                at = inside(at, self.level_size(level));
                halvings[level].push(at);
                at = at.map(|v| v * 2);
            }
        }
        for (level, at) in halvings.iter().enumerate().skip(1) {
            let from = self.level_size(level - 1);
            let draws: Vec<_> = at.iter().map(|r| (*r, self.param(params(from, [0.0, 0.0], 0.0, [2.0, 2.0])))).collect();
            let source = if level == 1 { &self.from_surface.as_ref().expect("bound").1 } else { &self.from_half[level - 2] };
            pipeline.regions(encoder, &self.halves[level - 1].view, source, &draws);
        }
        for level in 0..=LEVELS {
            let at: Vec<&(&Frost, Area)> = parts.iter().filter(|p| p.0.level == level).collect();
            if at.is_empty() {
                continue;
            }
            let size = self.level_size(level);
            let mut sigmas: Vec<f32> = Vec::new();
            for (f, _) in &at {
                if !sigmas.contains(&f.sigma) {
                    sigmas.push(f.sigma);
                }
            }
            for sigma in sigmas {
                let mut across = Vec::new();
                let mut down: Vec<(usize, Vec<(Area, u32)>)> = Vec::new();
                for (f, m) in at.iter().filter(|p| p.0.sigma == sigma) {
                    // Down reads what is above and below it, blurred across.
                    let tall = inside([m[0], m[1].saturating_sub(reach(sigma)), m[2], m[3] + reach(sigma)], size);
                    across.push((tall, self.param(params(size, [1.0, 0.0], sigma, [1.0, 1.0]))));
                    let draw = (*m, self.param(params(size, [0.0, 1.0], sigma, [1.0, 1.0])));
                    match down.iter_mut().find(|d| d.0 == f.slot) {
                        Some(d) => d.1.push(draw),
                        None => down.push((f.slot, vec![draw])),
                    }
                }
                let source = if level == 0 { &self.from_surface.as_ref().expect("bound").1 } else { &self.from_half[level - 1] };
                pipeline.regions(encoder, &self.across[level].as_ref().expect("ensured").view, source, &across);
                let from_across = self.from_across[level].as_ref().expect("ensured");
                for (slot, draws) in &down {
                    let out = self.out[level][*slot].as_ref().expect("ensured");
                    pipeline.regions(encoder, &out.sheet.view, from_across, draws);
                }
            }
        }
    }

    /// This frame's parameters, written before its passes run. False when
    /// there were more than the buffer holds (the chain is to be made
    /// again, larger).
    pub(crate) fn flush(&mut self, queue: &wgpu::Queue) -> bool {
        if self.written.len() as u64 > self.capacity {
            self.written.clear();
            // Not made: all of it by the next frame that draws.
            self.held.clear();
            return false;
        }
        for (i, p) in self.written.drain(..).enumerate() {
            queue.write_buffer(&self.params, i as u64 * STRIDE, bytemuck::cast_slice(&p));
        }
        true
    }
}

pub(crate) struct Pipeline {
    pipeline: ByFormat<wgpu::RenderPipeline>,
    module: wgpu::ShaderModule,
    pipeline_layout: wgpu::PipelineLayout,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
}

/// A texture the blur reads or writes.
pub(crate) struct Sheet {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub size: [u32; 2],
}

/// Sheets let go, kept by size to be used again: a group drawn every frame
/// (a card whose dots move, organisms blurred behind an open cell) takes the
/// same textures back instead of making new ones. One unused for a while
/// is dropped.
/// Sheets of one format and size, each with the frame it was let go.
type Waiting = Vec<(Sheet, u64)>;

#[derive(Default)]
pub(crate) struct Pool {
    free: std::collections::HashMap<(wgpu::TextureFormat, [u32; 2]), Waiting>,
    frame: u64,
}

impl Pool {
    /// Frames a sheet waits before it is dropped.
    const KEPT: u64 = 120;

    pub(crate) fn take(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat, size: [u32; 2], label: &str) -> Sheet {
        let size = [size[0].max(1), size[1].max(1)];
        match self.free.get_mut(&(format, size)).and_then(Vec::pop) {
            Some((sheet, _)) => sheet,
            None => Sheet::new(device, format, size, label),
        }
    }

    pub(crate) fn give(&mut self, sheet: Sheet) {
        let frame = self.frame;
        self.free.entry((sheet.texture.format(), sheet.size)).or_default().push((sheet, frame));
    }

    /// How many sheets wait.
    pub(crate) fn len(&self) -> usize {
        self.free.values().map(Vec::len).sum()
    }

    /// Everything waiting let go.
    pub(crate) fn clear(&mut self) {
        self.free.clear();
    }

    /// A frame drawn: what has waited too long goes.
    pub(crate) fn tick(&mut self) {
        self.frame += 1;
        let frame = self.frame;
        for v in self.free.values_mut() {
            v.retain(|(_, at)| frame - *at < Pool::KEPT);
        }
        self.free.retain(|_, v| !v.is_empty());
    }
}

impl Sheet {
    pub(crate) fn new(device: &wgpu::Device, format: wgpu::TextureFormat, size: [u32; 2], label: &str) -> Sheet {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width: size[0].max(1), height: size[1].max(1), depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        Sheet { texture, view, size: [size[0].max(1), size[1].max(1)] }
    }
}

impl Pipeline {
    pub(crate) fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Pipeline {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("blur"), source: wgpu::ShaderSource::Wgsl(SOURCE.into()) });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("blur"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    // Dynamic: one buffer holds every region's parameters.
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: true, min_binding_size: wgpu::BufferSize::new(PARAMS) },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("blur"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let pipeline = ByFormat::new(format, Self::make(device, &module, &pipeline_layout, format));
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("blur"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Pipeline { pipeline, module, pipeline_layout, layout, sampler }
    }

    fn make(device: &wgpu::Device, module: &wgpu::ShaderModule, pipeline_layout: &wgpu::PipelineLayout, format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("blur"),
            layout: Some(pipeline_layout),
            vertex: wgpu::VertexState { module, entry_point: Some("vs"), buffers: &[], compilation_options: Default::default() },
            fragment: Some(wgpu::FragmentState {
                module,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
    }

    /// Blurs in `format` from now on.
    pub(crate) fn choose(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat) {
        let (module, layout) = (&self.module, &self.pipeline_layout);
        self.pipeline.choose(format, |f| Self::make(device, module, layout, f));
    }

    pub(crate) fn format(&self) -> wgpu::TextureFormat {
        self.pipeline.format()
    }

    /// A binding that reads `view`, with the shared parameters.
    fn bind_view(&self, device: &wgpu::Device, view: &wgpu::TextureView, params: &wgpu::Buffer) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("frost"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: params, offset: 0, size: wgpu::BufferSize::new(PARAMS) }),
                },
            ],
        })
    }

    /// One pass into `target`, each region drawn through its own viewport
    /// with its parameters (an offset into the shared buffer); the rest of
    /// the target kept.
    fn regions(&self, encoder: &mut wgpu::CommandEncoder, target: &wgpu::TextureView, source: &wgpu::BindGroup, draws: &[([u32; 4], u32)]) {
        if draws.is_empty() {
            return;
        }
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("frost"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
            })],
            ..Default::default()
        });
        pass.set_pipeline(self.pipeline.get());
        for &([x0, y0, x1, y1], offset) in draws {
            let (w, h) = (x1.saturating_sub(x0), y1.saturating_sub(y0));
            if w == 0 || h == 0 {
                continue;
            }
            pass.set_viewport(x0 as f32, y0 as f32, w as f32, h as f32, 0.0, 1.0);
            pass.set_scissor_rect(x0, y0, w, h);
            pass.set_bind_group(0, source, &[offset]);
            pass.draw(0..3, 0..1);
        }
    }

    fn pass(&self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, from: &Sheet, to: &Sheet, direction: [f32; 2], sigma: f32) {
        use wgpu::util::DeviceExt;
        let scale = [from.size[0] as f32 / to.size[0] as f32, from.size[1] as f32 / to.size[1] as f32];
        let params = params(from.size, direction, sigma, scale);
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("blur"),
            contents: bytemuck::cast_slice(&params),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("blur"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&from.view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                wgpu::BindGroupEntry { binding: 2, resource: buffer.as_entire_binding() },
            ],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("blur"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &to.view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
            })],
            ..Default::default()
        });
        pass.set_pipeline(self.pipeline.get());
        pass.set_bind_group(0, &group, &[0]);
        pass.draw(0..3, 0..1);
    }

    /// `source` blurred over `sigma` (its own pixels): halved while the
    /// blur would be wider than a pass reads well, then blurred across and
    /// down. The result may be smaller than the source; drawn stretched to
    /// the source's size, the eye cannot tell.
    /// Each sheet goes back to `pool` once its last pass is recorded: later
    /// passes in the same encoder may write it again, after that read.
    pub(crate) fn blur(&self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, pool: &mut Pool, source: Sheet, sigma: f32) -> Sheet {
        let mut sheet = source;
        let mut sigma = sigma;
        while sigma > MOST && sheet.size[0] > 8 && sheet.size[1] > 8 {
            let half = pool.take(device, self.format(), [sheet.size[0].div_ceil(2), sheet.size[1].div_ceil(2)], "blur half");
            self.pass(device, encoder, &sheet, &half, [0.0, 0.0], 0.0);
            pool.give(std::mem::replace(&mut sheet, half));
            sigma /= 2.0;
        }
        let across = pool.take(device, self.format(), sheet.size, "blur across");
        self.pass(device, encoder, &sheet, &across, [1.0, 0.0], sigma);
        let down = pool.take(device, self.format(), sheet.size, "blur down");
        self.pass(device, encoder, &across, &down, [0.0, 1.0], sigma);
        pool.give(sheet);
        pool.give(across);
        down
    }
}
