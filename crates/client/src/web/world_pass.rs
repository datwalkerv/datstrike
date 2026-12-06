//! Static world rendering: one vertex buffer, one dynamic index buffer rewritten
//! each frame from the visible set, one draw call per visible texture.

use super::gpu::{globals_entry, sampler_entry, tex_entry, Gpu, DEPTH};
use crate::vis::VisState;
use crate::world::{WorldMesh, WorldVertex};
use wgpu::util::DeviceExt;

pub struct WorldPass {
    pipeline: wgpu::RenderPipeline,
    globals_bg: wgpu::BindGroup,
    texture_bgs: Vec<wgpu::BindGroup>,
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
}

impl WorldPass {
    pub fn new(gpu: &Gpu, mesh: &WorldMesh) -> WorldPass {
        let d = &gpu.device;
        let g_layout = d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("world globals"),
            entries: &[globals_entry(), tex_entry(1, wgpu::TextureViewDimension::D2), sampler_entry(2)],
        });
        let t_layout = d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("world texture"),
            entries: &[tex_entry(0, wgpu::TextureViewDimension::D2), sampler_entry(1)],
        });

        let lm = &mesh.lightmap;
        let lm_view = gpu.texture("lightmap", lm.width, lm.height, 1, std::slice::from_ref(&lm.rgba));
        let globals_bg = d.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("world globals"),
            layout: &g_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: gpu.globals.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&lm_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&gpu.sampler(false, false)) },
            ],
        });
        let diffuse_sampler = gpu.sampler(true, true);
        let texture_bgs = mesh
            .textures
            .iter()
            .map(|t| {
                let view = gpu.texture(&t.name, t.width, t.height, 1, &t.mips);
                d.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some(&t.name),
                    layout: &t_layout,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                        wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&diffuse_sampler) },
                    ],
                })
            })
            .collect();

        let vertices = d.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("world vertices"),
            contents: bytemuck::cast_slice(&mesh.vertices),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let indices = d.create_buffer(&wgpu::BufferDescriptor {
            label: Some("world indices"),
            size: (mesh.face_indices.len().max(1) * 4) as u64,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let shader = gpu.shader("world", include_str!("shaders/world.wgsl"));
        let layout = d.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("world"),
            bind_group_layouts: &[Some(&g_layout), Some(&t_layout)],
            immediate_size: 0,
        });
        let pipeline = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("world"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<WorldVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x2, 2 => Float32x2],
                })],
            },
            // Backfaces are already removed per face on the CPU (exact for planar BSP polygons).
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(gpu.config.format.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        WorldPass { pipeline, globals_bg, texture_bgs, vertices, indices }
    }

    /// Upload this frame's visible indices. Call before the render pass.
    pub fn prepare(&self, gpu: &Gpu, vis: &VisState) {
        if !vis.indices.is_empty() {
            gpu.queue.write_buffer(&self.indices, 0, bytemuck::cast_slice(&vis.indices));
        }
    }

    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>, vis: &VisState) {
        if vis.draws.is_empty() {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.globals_bg, &[]);
        pass.set_vertex_buffer(0, self.vertices.slice(..));
        pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
        for &(tex, first, count) in &vis.draws {
            pass.set_bind_group(1, &self.texture_bgs[tex as usize], &[]);
            pass.draw_indexed(first..first + count, 0, 0..1);
        }
    }
}
