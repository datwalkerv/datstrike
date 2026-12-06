//! Skinned model rendering. Each frame, instances (bones + lighting) are packed into one
//! staging buffer and uploaded with a single `write_buffer`; each draw binds its slice with
//! a dynamic offset. Buffers are preallocated: no per-frame GPU allocations.

use super::gpu::{sampler_entry, tex_entry, Gpu, DEPTH};
use crate::anim::MAX_BONES;
use crate::model::{ModelDraw, ModelMesh, ModelVertex};
use glam::{Mat4, Vec3, Vec4};
use wgpu::util::DeviceExt;

/// Bytes of one instance block in the shader (`Instance` in model.wgsl).
const INSTANCE_SIZE: u64 = 64 + 16 + 16 + 64 * MAX_BONES as u64;
/// Dynamic offsets must be multiples of 256.
const STRIDE: u64 = INSTANCE_SIZE.div_ceil(256) * 256;
/// 32 players with their guns, up to `MAX_ITEMS` (64) dropped guns, and the viewmodel.
pub const MAX_INSTANCES: usize = 160;

pub type ModelId = usize;

struct GpuModel {
    vertices: wgpu::Buffer,
    draws: Vec<ModelDraw>,
    textures: Vec<wgpu::BindGroup>,
}

pub struct ModelPass {
    pipeline: wgpu::RenderPipeline,
    t_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    instance_bg: wgpu::BindGroup,
    instances: wgpu::Buffer,
    staging: Vec<u8>,
    models: Vec<GpuModel>,
    /// (model, instance slot) queued for the main pass and for the viewmodel pass.
    queued: Vec<(ModelId, u32)>,
    queued_view: Vec<(ModelId, u32)>,
}

pub struct Lighting {
    pub color: Vec3,
    pub brightness: f32,
    pub dir: Vec3,
    pub directional: f32,
}

impl ModelPass {
    pub fn new(gpu: &Gpu) -> ModelPass {
        let d = &gpu.device;
        let i_layout = d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("model instance"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(INSTANCE_SIZE),
                },
                count: None,
            }],
        });
        let t_layout = d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("model texture"),
            entries: &[tex_entry(0, wgpu::TextureViewDimension::D2), sampler_entry(1)],
        });
        let instances = d.create_buffer(&wgpu::BufferDescriptor {
            label: Some("model instances"),
            size: STRIDE * MAX_INSTANCES as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let instance_bg = d.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("model instances"),
            layout: &i_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: &instances, offset: 0, size: wgpu::BufferSize::new(INSTANCE_SIZE) }),
            }],
        });
        let shader = gpu.shader("model", include_str!("shaders/model.wgsl"));
        let layout = d.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("model"),
            bind_group_layouts: &[Some(&i_layout), Some(&t_layout)],
            immediate_size: 0,
        });
        let pipeline = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("model"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<ModelVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2, 3 => Uint32],
                })],
            },
            // Studio meshes are not reliably closed/consistently wound: draw both sides, as GoldSrc does.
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
        ModelPass {
            pipeline,
            t_layout,
            sampler: gpu.sampler(true, false),
            instance_bg,
            instances,
            staging: Vec::with_capacity((STRIDE as usize) * MAX_INSTANCES),
            models: Vec::new(),
            queued: Vec::new(),
            queued_view: Vec::new(),
        }
    }

    pub fn add_model(&mut self, gpu: &Gpu, name: &str, mesh: &ModelMesh) -> ModelId {
        let vertices = gpu.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(name),
            contents: bytemuck::cast_slice(&mesh.vertices),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let textures = mesh
            .textures
            .iter()
            .map(|t| {
                let view = gpu.texture(&t.name, t.width, t.height, 1, &t.mips);
                gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some(&t.name),
                    layout: &self.t_layout,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                        wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                    ],
                })
            })
            .collect();
        self.models.push(GpuModel { vertices, draws: mesh.draws.clone(), textures });
        self.models.len() - 1
    }

    pub fn begin_frame(&mut self) {
        self.staging.clear();
        self.queued.clear();
        self.queued_view.clear();
    }

    /// Queue one model instance. Returns false (and draws nothing) once the instance budget is used up.
    pub fn push(&mut self, model: ModelId, view_proj: &Mat4, light: &Lighting, bones: &[Mat4], viewmodel: bool) -> bool {
        let slot = self.staging.len() as u64 / STRIDE;
        if slot as usize >= MAX_INSTANCES {
            return false;
        }
        let start = self.staging.len();
        self.staging.extend_from_slice(bytemuck::bytes_of(&view_proj.to_cols_array()));
        self.staging.extend_from_slice(bytemuck::bytes_of(&light.color.extend(light.brightness).to_array()));
        let dir = light.dir.normalize_or_zero();
        self.staging.extend_from_slice(bytemuck::bytes_of(&Vec4::new(dir.x, dir.y, dir.z, light.directional).to_array()));
        for m in bones.iter().take(MAX_BONES) {
            self.staging.extend_from_slice(bytemuck::bytes_of(&m.to_cols_array()));
        }
        self.staging.resize(start + STRIDE as usize, 0);
        let q = if viewmodel { &mut self.queued_view } else { &mut self.queued };
        q.push((model, slot as u32));
        true
    }

    pub fn upload(&self, gpu: &Gpu) {
        if !self.staging.is_empty() {
            gpu.queue.write_buffer(&self.instances, 0, &self.staging);
        }
    }

    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>, viewmodel: bool) {
        let q = if viewmodel { &self.queued_view } else { &self.queued };
        if q.is_empty() {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        for &(model, slot) in q {
            let m = &self.models[model];
            pass.set_bind_group(0, &self.instance_bg, &[slot * STRIDE as u32]);
            pass.set_vertex_buffer(0, m.vertices.slice(..));
            for d in &m.draws {
                pass.set_bind_group(1, &m.textures[d.texture as usize], &[]);
                pass.draw(d.first..d.first + d.count, 0..1);
            }
        }
    }

    pub fn instances_drawn(&self) -> usize {
        self.queued.len() + self.queued_view.len()
    }
}
