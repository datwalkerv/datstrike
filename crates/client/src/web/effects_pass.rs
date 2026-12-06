//! Draws `crate::effects` quads: decals alpha-blended, puffs/tracers/flashes additive. Depth is
//! tested but never written. One atlas texture and one vertex buffer rewritten each frame.

use super::gpu::{globals_entry, sampler_entry, tex_entry, Gpu, DEPTH};
use crate::effects::{Atlas, Batches, EffectVertex};
use glam::Mat4;

/// Quads per frame beyond this are dropped (256 decals plus a busy firefight).
const MAX_VERTICES: usize = 6 * 1024;

pub struct EffectsPass {
    alpha: wgpu::RenderPipeline,
    additive: wgpu::RenderPipeline,
    globals_bg: wgpu::BindGroup,
    fx_bg: wgpu::BindGroup,
    fx: wgpu::Buffer,
    vertices: wgpu::Buffer,
    batches: Batches,
}

impl EffectsPass {
    pub fn new(gpu: &Gpu, atlas: &Atlas) -> EffectsPass {
        let d = &gpu.device;
        // Group 0 matches common.wgsl's globals (gamma); the effects' own data is group 1.
        let g_layout = d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("effects globals"), entries: &[globals_entry()] });
        let mut fx_entry = globals_entry();
        fx_entry.visibility = wgpu::ShaderStages::VERTEX;
        let fx_layout = d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("effects"),
            entries: &[fx_entry, tex_entry(1, wgpu::TextureViewDimension::D2), sampler_entry(2)],
        });
        let globals_bg = d.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("effects globals"),
            layout: &g_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: gpu.globals.as_entire_binding() }],
        });
        let fx = d.create_buffer(&wgpu::BufferDescriptor {
            label: Some("effects matrices"),
            size: 128,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let view = gpu.texture("effects atlas", atlas.width, atlas.height, 1, std::slice::from_ref(&atlas.rgba));
        let fx_bg = d.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("effects"),
            layout: &fx_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: fx.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&gpu.sampler(false, false)) },
            ],
        });
        let vertices = d.create_buffer(&wgpu::BufferDescriptor {
            label: Some("effects vertices"),
            size: (MAX_VERTICES * std::mem::size_of::<EffectVertex>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let shader = gpu.shader("effects", include_str!("shaders/effects.wgsl"));
        let layout = d.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("effects"),
            bind_group_layouts: &[Some(&g_layout), Some(&fx_layout)],
            immediate_size: 0,
        });
        let pipeline = |label: &str, blend: wgpu::BlendState| {
            d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<EffectVertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32, 2 => Float32x2, 3 => Float32x4],
                    })],
                },
                primitive: Default::default(),
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format: gpu.config.format, blend: Some(blend), write_mask: wgpu::ColorWrites::ALL })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let add = wgpu::BlendComponent { src_factor: wgpu::BlendFactor::SrcAlpha, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add };
        EffectsPass {
            alpha: pipeline("effects alpha", wgpu::BlendState::ALPHA_BLENDING),
            additive: pipeline("effects additive", wgpu::BlendState { color: add, alpha: add }),
            globals_bg,
            fx_bg,
            fx,
            vertices,
            batches: Batches::default(),
        }
    }

    /// Upload this frame's quads and both projections.
    pub fn prepare(&mut self, gpu: &Gpu, world: &Mat4, view: &Mat4, vertices: &[EffectVertex], batches: Batches) {
        let mut m = [0f32; 32];
        m[..16].copy_from_slice(&world.to_cols_array());
        m[16..].copy_from_slice(&view.to_cols_array());
        gpu.queue.write_buffer(&self.fx, 0, bytemuck::cast_slice(&m));
        let n = vertices.len().min(MAX_VERTICES);
        if n > 0 {
            gpu.queue.write_buffer(&self.vertices, 0, bytemuck::cast_slice(&vertices[..n]));
        }
        let clip = |r: std::ops::Range<u32>| r.start.min(n as u32)..r.end.min(n as u32);
        self.batches = Batches { alpha: clip(batches.alpha), additive: clip(batches.additive), view: clip(batches.view) };
    }

    /// World effects (in the main pass, after the world and models).
    pub fn draw_world(&self, pass: &mut wgpu::RenderPass<'_>) {
        self.draw(pass, &self.alpha, self.batches.alpha.clone());
        self.draw(pass, &self.additive, self.batches.additive.clone());
    }

    /// The first-person muzzle flash (in the viewmodel pass).
    pub fn draw_view(&self, pass: &mut wgpu::RenderPass<'_>) {
        self.draw(pass, &self.additive, self.batches.view.clone());
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, pipeline: &wgpu::RenderPipeline, range: std::ops::Range<u32>) {
        if range.is_empty() {
            return;
        }
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &self.globals_bg, &[]);
        pass.set_bind_group(1, &self.fx_bg, &[]);
        pass.set_vertex_buffer(0, self.vertices.slice(..));
        pass.draw(range, 0..1);
    }
}
