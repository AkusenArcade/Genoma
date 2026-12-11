//! A whole frame's colours changed ([`crate::DrawList::recolour`]), the
//! last thing done to it before it is encoded for its screen: what a
//! compositor's colour filters are made of.

use std::collections::HashMap;

use crate::Recolour;
use wgpu::util::DeviceExt;

const SOURCE: &str = r#"
struct Params {
    // Linear RGB to linear RGB, by rows.
    r: vec4<f32>,
    g: vec4<f32>,
    b: vec4<f32>,
    // 1: what comes out inverted, as it is encoded.
    inverted: vec4<f32>,
};

@group(0) @binding(0) var canvas: texture_2d<f32>;
@group(0) @binding(1) var<uniform> p: Params;

@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let q = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(q * 2.0 - 1.0, 0.0, 1.0);
}

@fragment fn fs(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let c = textureLoad(canvas, vec2<i32>(at.xy), 0);
    // Gamma-encoded, the sign kept: an HDR screen's frame holds colours
    // outside BT.709 as negatives, and light above SDR white above 1.
    let l = sign(c.rgb) * pow(abs(c.rgb), vec3<f32>(2.2));
    let m = vec3<f32>(dot(p.r.rgb, l), dot(p.g.rgb, l), dot(p.b.rgb, l));
    var e = sign(m) * pow(abs(m), vec3<f32>(1.0 / 2.2));
    if p.inverted.x > 0.5 {
        e = vec3<f32>(c.a) - clamp(e, vec3<f32>(0.0), vec3<f32>(c.a));
    }
    return vec4<f32>(e, c.a);
}
"#;

/// The pass, one pipeline per format.
pub(crate) struct Pass {
    module: wgpu::ShaderModule,
    layout: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
    pipelines: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
}

impl Pass {
    pub(crate) fn new(device: &wgpu::Device) -> Pass {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("recolour"), source: wgpu::ShaderSource::Wgsl(SOURCE.into()) });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("recolour"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: false }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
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
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("recolour"), bind_group_layouts: &[Some(&layout)], ..Default::default() });
        Pass { module, layout, pipeline_layout, pipelines: HashMap::new() }
    }

    /// `from` recoloured into `to`, of the same size, the whole of it.
    pub(crate) fn draw(&mut self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, how: &Recolour, from: &wgpu::TextureView, to: &wgpu::TextureView, format: wgpu::TextureFormat) {
        let (module, layout) = (&self.module, &self.pipeline_layout);
        let pipeline = self.pipelines.entry(format).or_insert_with(|| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("recolour"),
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
        let [r, g, b] = how.matrix;
        let values = [[r[0], r[1], r[2], 0.0], [g[0], g[1], g[2], 0.0], [b[0], b[1], b[2], 0.0], [if how.inverted { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0]];
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("recolour"), contents: bytemuck::cast_slice(&values), usage: wgpu::BufferUsages::UNIFORM });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("recolour"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(from) },
                wgpu::BindGroupEntry { binding: 1, resource: buffer.as_entire_binding() },
            ],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("recolour"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: to,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
            })],
            ..Default::default()
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..1);
    }
}
