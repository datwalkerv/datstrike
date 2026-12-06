//! Skybox: six TGA faces in a texture array, drawn as a far-plane full-screen triangle.

use super::gpu::{globals_entry, sampler_entry, tex_entry, Gpu, DEPTH};
use formats::{pak::Pak, tga::Tga};

pub const SIDES: [&str; 6] = ["rt", "lf", "bk", "ft", "up", "dn"];

pub struct SkyPass {
    pipeline: wgpu::RenderPipeline,
    globals_bg: wgpu::BindGroup,
    sky_bg: wgpu::BindGroup,
}

impl SkyPass {
    /// `Ok(None)` when the map has no sky in the pak; malformed sky data is an error.
    pub fn new(gpu: &Gpu, pak: &Pak) -> Result<Option<SkyPass>, String> {
        if pak.get("sky/rt").is_none() {
            return Ok(None);
        }
        let mut faces = Vec::with_capacity(6);
        for s in SIDES {
            let t = Tga::parse(pak.require(&format!("sky/{s}")).map_err(|e| e.to_string())?).map_err(|e| format!("sky {s}: {e}"))?;
            faces.push(t);
        }
        let (w, h) = (faces[0].width, faces[0].height);
        if faces.iter().any(|f| (f.width, f.height) != (w, h)) {
            return Err("sky faces differ in size".into());
        }
        let layers: Vec<Vec<u8>> = faces.into_iter().map(|f| f.rgba).collect();
        let view = gpu.texture("sky", w, h, 6, &layers);

        let d = &gpu.device;
        let g_layout = d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("sky globals"), entries: &[globals_entry()] });
        let s_layout = d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sky texture"),
            entries: &[tex_entry(0, wgpu::TextureViewDimension::D2Array), sampler_entry(1)],
        });
        let globals_bg = d.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("sky globals"),
            layout: &g_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: gpu.globals.as_entire_binding() }],
        });
        let sky_bg = d.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("sky"),
            layout: &s_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&gpu.sampler(false, false)) },
            ],
        });
        let shader = gpu.shader("sky", include_str!("shaders/sky.wgsl"));
        let layout = d.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("sky"),
            bind_group_layouts: &[Some(&g_layout), Some(&s_layout)],
            immediate_size: 0,
        });
        let pipeline = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("sky"),
            layout: Some(&layout),
            vertex: wgpu::VertexState { module: &shader, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(false),
                // Depth is cleared to 1.0 and the triangle sits at 1.0: only uncovered pixels pass.
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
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
        Ok(Some(SkyPass { pipeline, globals_bg, sky_bg }))
    }

    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.globals_bg, &[]);
        pass.set_bind_group(1, &self.sky_bg, &[]);
        pass.draw(0..3, 0..1);
    }
}
