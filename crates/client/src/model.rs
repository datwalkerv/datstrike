//! Studio model -> GPU-ready vertex list (bone-local positions; skinned in the shader).

use crate::anim::MAX_BONES;
use crate::world::TextureImage;
use formats::mdl::{texflags, Mdl};

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct ModelVertex {
    /// Bone-local position.
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub bone: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct ModelDraw {
    pub texture: u16,
    pub first: u32,
    pub count: u32,
}

pub struct ModelMesh {
    pub vertices: Vec<ModelVertex>,
    pub draws: Vec<ModelDraw>,
    pub textures: Vec<TextureImage>,
    /// Texture names with effects rendered as plain textures (chrome/additive), for the log.
    pub unsupported_effects: Vec<String>,
}

impl ModelMesh {
    /// Default body (submodel 0 of every body part), skin family 0.
    pub fn build(mdl: &Mdl) -> Result<ModelMesh, String> {
        if mdl.bones.len() > MAX_BONES {
            return Err(format!("{}: {} bones exceeds the {MAX_BONES}-bone limit", mdl.name, mdl.bones.len()));
        }
        let textures: Vec<TextureImage> = mdl
            .textures
            .iter()
            .map(|t| TextureImage { name: t.name.clone(), width: t.width, height: t.height, mips: vec![t.rgba()] })
            .collect();
        let unsupported_effects = mdl
            .textures
            .iter()
            .filter(|t| t.flags & (texflags::CHROME | texflags::ADDITIVE) != 0)
            .map(|t| t.name.clone())
            .collect();
        let mut vertices = Vec::new();
        let mut draws: Vec<ModelDraw> = Vec::new();
        for part in &mdl.body_parts {
            let Some(sub) = part.models.first() else { continue };
            for mesh in &sub.meshes {
                let tex = mdl.skins.first().and_then(|f| f.get(mesh.skinref as usize)).copied().ok_or("bad skinref")?;
                let t = &mdl.textures[tex as usize];
                let first = vertices.len() as u32;
                vertices.extend(mesh.vertices.iter().map(|v| ModelVertex {
                    pos: v.pos,
                    normal: v.normal,
                    uv: [v.st[0] as f32 / t.width as f32, v.st[1] as f32 / t.height as f32],
                    bone: v.bone as u32,
                }));
                let count = vertices.len() as u32 - first;
                match draws.last_mut() {
                    Some(d) if d.texture == tex && d.first + d.count == first => d.count += count,
                    _ => draws.push(ModelDraw { texture: tex, first, count }),
                }
            }
        }
        Ok(ModelMesh { vertices, draws, textures, unsupported_effects })
    }
}
