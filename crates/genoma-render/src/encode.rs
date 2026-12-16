//! A screen in HDR: its frame, drawn in half floats as an SDR screen's is
//! (gamma-encoded BT.709, SDR white at 1, brighter content above it), is
//! written into the screen's 10-bit buffer as PQ over BT.2020, the SDR
//! white at the screen's chosen luminance.
//!
//! Everything Genoma draws is blended where an SDR screen blends it, so a
//! desktop in HDR looks as it does in SDR, only at the brightness asked;
//! only the last pass knows about PQ. Umbriel (wlroots) does the same:
//! SDR content decoded with gamma 2.2 by default, the piecewise sRGB curve
//! on request (its `sdr_transfer`).

use std::{collections::HashMap, sync::Arc};

use crate::icc::Profile;

/// How the pixels drawn for a screen are encoded in its buffers.
#[derive(Clone, Debug)]
pub enum Encoding {
    /// As drawn: the SDR desktop's own 8-bit encoding.
    Sdr,
    /// HDR: PQ over BT.2020. SDR white is shown at `sdr_white` cd/m²; SDR
    /// content is decoded with gamma 2.2, or with the piecewise sRGB curve
    /// when `srgb`.
    Pq { sdr_white: f32, srgb: bool },
    /// SDR on a screen whose ICC profile is known: in the screen's own
    /// colours (crate::icc). What is drawn is decoded as for `Pq`.
    Profile { profile: Arc<Profile>, srgb: bool },
}

impl PartialEq for Encoding {
    fn eq(&self, other: &Encoding) -> bool {
        match (self, other) {
            (Encoding::Sdr, Encoding::Sdr) => true,
            (Encoding::Pq { sdr_white: a, srgb: b }, Encoding::Pq { sdr_white: c, srgb: d }) => a == c && b == d,
            (Encoding::Profile { profile: a, srgb: b }, Encoding::Profile { profile: c, srgb: d }) => Arc::ptr_eq(a, c) && b == d,
            _ => false,
        }
    }
}

impl Encoding {
    /// What the image shader is told of the screen drawn: how much room it
    /// has above SDR white (1: none, HDR content is compressed into it; 0:
    /// as much as PQ holds), and whether its SDR is the sRGB curve.
    pub(crate) fn canvas_params(&self) -> [f32; 2] {
        match self {
            Encoding::Sdr => [1.0, 0.0],
            Encoding::Pq { srgb, .. } => [0.0, if *srgb { 1.0 } else { 0.0 }],
            Encoding::Profile { srgb, .. } => [1.0, if *srgb { 1.0 } else { 0.0 }],
        }
    }

    /// The format a frame is drawn in before it is encoded: none for SDR,
    /// drawn straight into the buffer's own.
    pub(crate) fn canvas(&self) -> Option<wgpu::TextureFormat> {
        match self {
            Encoding::Sdr => None,
            Encoding::Pq { .. } | Encoding::Profile { .. } => Some(wgpu::TextureFormat::Rgba16Float),
        }
    }
}

/// The curve a client's buffer is encoded with (its `color-management-v1`
/// description).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Transfer {
    /// The piecewise sRGB curve.
    Srgb,
    Gamma22,
    /// SMPTE ST 2084: a signal of 1 is 10 000 cd/m².
    Pq,
    /// Extended linear (scRGB): negative and above 1 allowed.
    Linear,
}

/// What a client's buffer is, when it is not SDR in sRGB primaries: drawn
/// decoded into the screens' common space (gamma-encoded BT.709, SDR white
/// at 1), compressed into SDR where a screen has no room above it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Colour {
    pub transfer: Transfer,
    /// Linear RGB in its primaries to linear BT.709, by rows.
    pub to_bt709: [[f32; 3]; 3],
    /// A decoded signal of 1 as a share of SDR white: 10 000 / 203 for PQ
    /// whose reference white is 203 cd/m², 1 for SDR.
    pub scale: f32,
}

impl Colour {
    /// The image shader's three rows: the matrix, then the curve, the
    /// scale and whether red and blue come swapped in the fourth column.
    pub(crate) fn rows(c: Option<&Colour>, swapped: bool) -> [[f32; 4]; 3] {
        let Some(c) = c else {
            // Nothing to decode, unless the channels come swapped.
            return if swapped { [[1.0, 0.0, 0.0, 5.0], [0.0, 1.0, 0.0, 1.0], [0.0, 0.0, 1.0, 1.0]] } else { [[0.0; 4]; 3] };
        };
        let kind = match c.transfer {
            Transfer::Srgb => 1.0,
            Transfer::Gamma22 => 2.0,
            Transfer::Pq => 3.0,
            Transfer::Linear => 4.0,
        };
        let m = c.to_bt709;
        [[m[0][0], m[0][1], m[0][2], kind], [m[1][0], m[1][1], m[1][2], c.scale], [m[2][0], m[2][1], m[2][2], if swapped { 1.0 } else { 0.0 }]]
    }
}

/// The PQ inverse EOTF (SMPTE ST 2084): luminance as a share of
/// 10 000 cd/m² to its signal, 0…1. What the shader computes, for tests.
pub fn pq(y: f64) -> f64 {
    let (m1, m2) = (0.159_301_757_812_5, 78.843_75);
    let (c1, c2, c3) = (0.835_937_5, 18.851_562_5, 18.6875);
    let ym = y.clamp(0.0, 1.0).powf(m1);
    ((c1 + c2 * ym) / (1.0 + c3 * ym)).powf(m2)
}

const SOURCE: &str = r#"
struct Params {
    // SDR white, as a share of 10 000 cd/m².
    white: f32,
    // 1: SDR decoded with the piecewise sRGB curve; 0: gamma 2.2.
    srgb: f32,
    _pad: vec2<f32>,
};

@group(0) @binding(0) var canvas: texture_2d<f32>;
@group(0) @binding(1) var<uniform> p: Params;

@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let q = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(q * 2.0 - 1.0, 0.0, 1.0);
}

// Gamma-encoded to linear, the sign kept: colours outside BT.709 arrive
// negative, light above SDR white above 1.
fn decode(e: vec3<f32>) -> vec3<f32> {
    let a = abs(e);
    var l = pow(a, vec3<f32>(2.2));
    if p.srgb > 0.5 {
        l = select(pow((a + 0.055) / 1.055, vec3<f32>(2.4)), a / 12.92, a <= vec3<f32>(0.04045));
    }
    return sign(e) * l;
}

@fragment fn fs(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    // Premultiplied, over black: what an SDR screen shows of it too.
    let c = textureLoad(canvas, vec2<i32>(at.xy), 0);
    // BT.709 to BT.2020 primaries (ITU-R BT.2087), by columns.
    let to2020 = mat3x3<f32>(
        vec3<f32>(0.627404, 0.069097, 0.016391),
        vec3<f32>(0.329283, 0.919540, 0.088013),
        vec3<f32>(0.043313, 0.011362, 0.895595),
    );
    let y = clamp(to2020 * decode(c.rgb) * p.white, vec3<f32>(0.0), vec3<f32>(1.0));
    let m1 = 0.1593017578125;
    let m2 = 78.84375;
    let ym = pow(y, vec3<f32>(m1));
    let e = pow((0.8359375 + 18.8515625 * ym) / (1.0 + 18.6875 * ym), vec3<f32>(m2));
    return vec4<f32>(e, 1.0);
}
"#;

/// The encoding pass, one pipeline per buffer format, and each owner's
/// parameters.
pub(crate) struct Encode {
    module: wgpu::ShaderModule,
    layout: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
    pipelines: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    params: HashMap<crate::SurfaceId, (wgpu::Buffer, Option<(f32, bool)>)>,
}

impl Encode {
    pub(crate) fn new(device: &wgpu::Device) -> Encode {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("encode"), source: wgpu::ShaderSource::Wgsl(SOURCE.into()) });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("encode"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("encode"), bind_group_layouts: &[Some(&layout)], ..Default::default() });
        Encode { module, layout, pipeline_layout, pipelines: HashMap::new(), params: HashMap::new() }
    }

    /// `canvas` encoded in PQ for `owner` into `to`, a buffer of `format`,
    /// the whole of it or, when it holds an older one, only `parts`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn pass(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        owner: crate::SurfaceId,
        (sdr_white, srgb): (f32, bool),
        canvas: &wgpu::TextureView,
        to: &wgpu::TextureView,
        format: wgpu::TextureFormat,
        parts: Option<&[[u32; 4]]>,
    ) {
        let (module, layout) = (&self.module, &self.pipeline_layout);
        let pipeline = self.pipelines.entry(format).or_insert_with(|| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("encode"),
                layout: Some(layout),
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
        });
        let values = [sdr_white / 10_000.0, if srgb { 1.0 } else { 0.0 }, 0.0, 0.0];
        let (buffer, written) = self.params.entry(owner).or_insert_with(|| {
            let b = device.create_buffer(&wgpu::BufferDescriptor { label: Some("encode params"), size: 16, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
            (b, None)
        });
        if *written != Some((sdr_white, srgb)) {
            queue.write_buffer(buffer, 0, bytemuck::cast_slice(&values));
            *written = Some((sdr_white, srgb));
        }
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("encode"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(canvas) },
                wgpu::BindGroupEntry { binding: 1, resource: buffer.as_entire_binding() },
            ],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("encode"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: to,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: if parts.is_some() { wgpu::LoadOp::Load } else { wgpu::LoadOp::Clear(wgpu::Color::BLACK) }, store: wgpu::StoreOp::Store },
            })],
            ..Default::default()
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &group, &[]);
        let Some(parts) = parts else {
            pass.draw(0..3, 0..1);
            return;
        };
        for &[x, y, w, h] in parts {
            pass.set_scissor_rect(x, y, w, h);
            pass.draw(0..3, 0..1);
        }
    }

    /// `owner` gone: its parameters too.
    pub(crate) fn forget(&mut self, owner: crate::SurfaceId) {
        self.params.remove(&owner);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The curve's known points: 100 cd/m² at 0.508, 1000 at 0.752,
    /// 10 000 at 1.
    #[test]
    fn pq_meets_its_reference_points() {
        assert!((pq(0.01) - 0.5081).abs() < 1e-3);
        assert!((pq(0.1) - 0.7518).abs() < 1e-3);
        assert!((pq(1.0) - 1.0).abs() < 1e-9);
        assert!(pq(0.0) < 1e-6);
    }
}
