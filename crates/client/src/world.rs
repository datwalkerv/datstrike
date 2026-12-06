//! CPU-side world geometry: BSP faces -> one vertex buffer, per-face index ranges,
//! per-texture RGBA mip chains and a packed lightmap atlas. Built once at load.

use formats::bsp::{Bsp, Face, TEX_SPECIAL};
use formats::miptex::{MipTex, MIPLEVELS};
use formats::pak::Pak;

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct WorldVertex {
    pub pos: [f32; 3],
    /// Diffuse texture UV (repeats).
    pub uv: [f32; 2],
    /// Lightmap atlas UV.
    pub luv: [f32; 2],
}

#[derive(Clone, Copy, Debug)]
pub struct FaceDraw {
    pub texture: u16,
    /// Range in `WorldMesh::face_indices`.
    pub first: u32,
    pub count: u32,
}

pub struct TextureImage {
    pub name: String,
    pub width: u32,
    pub height: u32,
    /// RGBA8 per mip level, level 0 first.
    pub mips: Vec<Vec<u8>>,
}

pub struct Lightmap {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

pub struct WorldMesh {
    pub vertices: Vec<WorldVertex>,
    /// Triangle indices of every drawable face, contiguous per face.
    pub face_indices: Vec<u32>,
    /// Indexed by BSP face; `None` for faces that are never drawn (sky, tool textures).
    pub faces: Vec<Option<FaceDraw>>,
    pub textures: Vec<TextureImage>,
    pub lightmap: Lightmap,
}

/// Faces with these textures are never rendered as geometry (sky is drawn as a skybox).
pub fn is_hidden_texture(name: &str) -> bool {
    let n = name.to_lowercase();
    matches!(n.as_str(), "aaatrigger" | "clip" | "origin" | "null" | "sky" | "hint" | "skip" | "")
}

const ATLAS_WIDTH: u32 = 1024;

/// Simple shelf packer; GoldSrc lightmaps are at most 17x17 so shelves pack tightly.
struct Shelf {
    x: u32,
    y: u32,
    row_h: u32,
}

impl Shelf {
    fn alloc(&mut self, w: u32, h: u32) -> (u32, u32) {
        if self.x + w > ATLAS_WIDTH {
            self.x = 0;
            self.y += self.row_h;
            self.row_h = 0;
        }
        let p = (self.x, self.y);
        self.x += w;
        self.row_h = self.row_h.max(h);
        p
    }
}

impl WorldMesh {
    /// Build from a parsed BSP; textures not embedded in the BSP come from `pak` entries `tex/<lowercase name>`.
    pub fn build(bsp: &Bsp, pak: Option<&Pak>) -> Result<WorldMesh, String> {
        // Resolve each BSP texture slot to an image index (or None if hidden).
        let mut textures = Vec::new();
        let mut slot_image: Vec<Option<u16>> = Vec::with_capacity(bsp.textures.len());
        for t in &bsp.textures {
            if is_hidden_texture(&t.name) {
                slot_image.push(None);
                continue;
            }
            let owned;
            let mt: &MipTex = if t.data.is_some() {
                t
            } else {
                let key = format!("tex/{}", t.name.to_lowercase());
                let raw = pak.and_then(|p| p.get(&key)).ok_or_else(|| format!("texture {} is neither embedded nor in the pak", t.name))?;
                owned = MipTex::parse(raw).map_err(|e| e.to_string())?;
                &owned
            };
            let mips = (0..MIPLEVELS).map(|l| mt.rgba(l).expect("has data")).collect();
            slot_image.push(Some(textures.len() as u16));
            textures.push(TextureImage { name: t.name.clone(), width: mt.width, height: mt.height, mips });
        }

        // Pass 1: lay out lightmaps. A 1x1 white luxel at (0,0) serves unlit faces.
        let mut shelf = Shelf { x: 1, y: 0, row_h: 1 };
        let mut placements = Vec::with_capacity(bsp.faces.len());
        for f in &bsp.faces {
            let (size, _) = bsp.lightmap_extents(f);
            let lit = f.light_ofs.is_some() && f.styles[0] != 255 && bsp.texinfo[f.texinfo as usize].flags & TEX_SPECIAL == 0;
            placements.push(if lit { Some(shelf.alloc(size[0] as u32, size[1] as u32)) } else { None });
        }
        let height = (shelf.y + shelf.row_h).next_power_of_two();
        let mut lm = Lightmap { width: ATLAS_WIDTH, height, rgba: vec![255; (ATLAS_WIDTH * height * 4) as usize] };

        let mut vertices = Vec::new();
        let mut face_indices = Vec::new();
        let mut faces = Vec::with_capacity(bsp.faces.len());
        for (fi, f) in bsp.faces.iter().enumerate() {
            let ti = &bsp.texinfo[f.texinfo as usize];
            let Some(image) = slot_image[ti.miptex as usize] else {
                faces.push(None);
                continue;
            };
            let (size, tmins) = bsp.lightmap_extents(f);
            let place = placements[fi];
            if let (Some((ax, ay)), Some(ofs)) = (place, f.light_ofs) {
                blit_lightmap(&mut lm, bsp, ofs as usize, size, ax, ay)?;
            }
            let img = &textures[image as usize];
            let base = vertices.len() as u32;
            for vi in bsp.face_vertices(f) {
                let p = bsp.vertices[vi];
                let s = dot(p, ti.s);
                let t = dot(p, ti.t);
                let luv = match place {
                    Some((ax, ay)) => [
                        (ax as f32 + (s - tmins[0] as f32) / 16.0 + 0.5) / lm.width as f32,
                        (ay as f32 + (t - tmins[1] as f32) / 16.0 + 0.5) / lm.height as f32,
                    ],
                    None => [0.5 / lm.width as f32, 0.5 / lm.height as f32],
                };
                vertices.push(WorldVertex { pos: p, uv: [s / img.width as f32, t / img.height as f32], luv });
            }
            let first = face_indices.len() as u32;
            for i in 2..f.num_edges as u32 {
                face_indices.extend_from_slice(&[base, base + i - 1, base + i]);
            }
            faces.push(Some(FaceDraw { texture: image, first, count: face_indices.len() as u32 - first }));
        }
        Ok(WorldMesh { vertices, face_indices, faces, textures, lightmap: lm })
    }
}

fn dot(p: [f32; 3], a: [f32; 4]) -> f32 {
    p[0] * a[0] + p[1] * a[1] + p[2] * a[2] + a[3]
}

/// Copy a face's style-0 RGB lightmap into the atlas. Extra light styles (switchable lights) are not used.
fn blit_lightmap(lm: &mut Lightmap, bsp: &Bsp, ofs: usize, size: [i32; 2], ax: u32, ay: u32) -> Result<(), String> {
    let (w, h) = (size[0] as usize, size[1] as usize);
    let src = bsp.lighting.get(ofs..ofs + w * h * 3).ok_or("lightmap data out of range")?;
    for y in 0..h {
        for x in 0..w {
            let s = (y * w + x) * 3;
            let d = (((ay as usize + y) * lm.width as usize) + ax as usize + x) * 4;
            lm.rgba[d..d + 3].copy_from_slice(&src[s..s + 3]);
        }
    }
    Ok(())
}

/// Whether the face's front side faces `eye` (GoldSrc's CPU backface test).
pub fn face_visible_from(bsp: &Bsp, f: &Face, eye: [f32; 3]) -> bool {
    let pl = &bsp.planes[f.plane as usize];
    let d = pl.normal[0] * eye[0] + pl.normal[1] * eye[1] + pl.normal[2] * eye[2] - pl.dist;
    if f.side != 0 {
        d < 0.01
    } else {
        d > -0.01
    }
}
