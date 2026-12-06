//! GoldSrc Studio model, version 10 (`IDST`).
//!
//! Metadata is parsed into owned structs. Animation data stays compressed in
//! `data` and is decoded on demand with [`Mdl::anim_value`]; every stream is
//! walked once at parse time so malformed animation data is rejected up front.

use crate::reader::{records, slice, Reader};
use crate::{invalid, Error, Result};

const W: &str = "mdl";
pub const VERSION: u32 = 10;
const IDST: u32 = u32::from_le_bytes(*b"IDST");
const IDSQ: u32 = u32::from_le_bytes(*b"IDSQ");

/// Studio event id for "play client-side sound"; options holds the sound path.
pub const EVENT_CLIENT_SOUND: i32 = 5004;

pub mod texflags {
    pub const FLATSHADE: i32 = 0x01;
    pub const CHROME: i32 = 0x02;
    pub const FULLBRIGHT: i32 = 0x04;
    pub const ADDITIVE: i32 = 0x20;
    pub const MASKED: i32 = 0x40;
}

#[derive(Debug, Clone)]
pub struct Bone {
    pub name: String,
    pub parent: i32,
    pub controllers: [i32; 6],
    /// Default position (x,y,z) and rotation (x,y,z radians).
    pub value: [f32; 6],
    pub scale: [f32; 6],
}

#[derive(Debug, Clone)]
pub struct BoneController {
    pub bone: i32,
    pub kind: i32,
    pub start: f32,
    pub end: f32,
    pub rest: i32,
    pub index: i32,
}

#[derive(Debug, Clone)]
pub struct Hitbox {
    pub bone: u32,
    /// 0 generic, 1 head, 2 chest, 3 stomach, 4/5 arms, 6/7 legs.
    pub group: i32,
    pub mins: [f32; 3],
    pub maxs: [f32; 3],
}

#[derive(Debug, Clone)]
pub struct Event {
    pub frame: i32,
    pub event: i32,
    pub kind: i32,
    pub options: String,
}

#[derive(Debug, Clone)]
pub struct Sequence {
    pub name: String,
    pub fps: f32,
    pub flags: i32,
    pub activity: i32,
    pub events: Vec<Event>,
    pub num_frames: u32,
    /// STUDIO_X/Y/Z bits (1/2/4): the motion bone's translation on these axes is root motion.
    pub motion_type: i32,
    pub motion_bone: u32,
    pub linear_movement: [f32; 3],
    pub bbmin: [f32; 3],
    pub bbmax: [f32; 3],
    pub num_blends: u32,
    /// Byte offset (in `data`) of this sequence's `mstudioanim_t` array.
    anim_index: usize,
    pub blend_type: [i32; 2],
    pub blend_start: [f32; 2],
    pub blend_end: [f32; 2],
    pub seq_group: u32,
}

impl Sequence {
    pub const FLAG_LOOPING: i32 = 1;
    pub fn looping(&self) -> bool {
        self.flags & Self::FLAG_LOOPING != 0
    }
}

#[derive(Debug, Clone)]
pub struct Texture {
    pub name: String,
    pub flags: i32,
    pub width: u32,
    pub height: u32,
    /// Palette indices, width*height.
    pub pixels: Vec<u8>,
    /// 256 RGB triples.
    pub palette: Vec<u8>,
}

impl Texture {
    pub fn rgba(&self) -> Vec<u8> {
        let masked = self.flags & texflags::MASKED != 0;
        let mut out = Vec::with_capacity(self.pixels.len() * 4);
        for &i in &self.pixels {
            let p = &self.palette[i as usize * 3..i as usize * 3 + 3];
            out.extend_from_slice(&[p[0], p[1], p[2], if masked && i == 255 { 0 } else { 255 }]);
        }
        out
    }
}

#[derive(Debug, Clone, Copy)]
pub struct MeshVertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub bone: u8,
    /// Texel coordinates (divide by texture size for UVs).
    pub st: [i16; 2],
}

#[derive(Debug, Clone)]
pub struct Mesh {
    pub skinref: u16,
    /// Triangle list (strips and fans already expanded).
    pub vertices: Vec<MeshVertex>,
}

#[derive(Debug, Clone)]
pub struct SubModel {
    pub name: String,
    pub meshes: Vec<Mesh>,
}

#[derive(Debug, Clone)]
pub struct BodyPart {
    pub name: String,
    pub base: i32,
    pub models: Vec<SubModel>,
}

#[derive(Debug, Clone)]
pub struct Attachment {
    pub name: String,
    pub bone: u32,
    pub org: [f32; 3],
}

#[derive(Debug, Clone)]
pub struct Mdl {
    pub name: String,
    pub eye_position: [f32; 3],
    pub flags: i32,
    pub bones: Vec<Bone>,
    pub controllers: Vec<BoneController>,
    pub hitboxes: Vec<Hitbox>,
    pub sequences: Vec<Sequence>,
    pub num_seq_groups: u32,
    pub textures: Vec<Texture>,
    /// `skins[family][skinref]` -> texture index.
    pub skins: Vec<Vec<u16>>,
    pub body_parts: Vec<BodyPart>,
    pub attachments: Vec<Attachment>,
    data: Vec<u8>,
}

struct Header {
    name: String,
    eye: [f32; 3],
    flags: i32,
    t: [(usize, usize); 7], // (count, offset): bones, ctrls, hitboxes, seqs, seqgroups, bodyparts, attachments
    num_tex: usize,
    tex_index: usize,
    num_skinref: usize,
    num_skin_families: usize,
    skin_index: usize,
}

fn read_header(data: &[u8]) -> Result<Header> {
    let mut r = Reader::new(data, W);
    let id = r.u32()?;
    if id == IDSQ {
        return Err(Error::Unsupported { what: W, detail: "file is an external sequence group (IDSQ), not a model".into() });
    }
    if id != IDST {
        return Err(Error::BadMagic { what: W, found: id });
    }
    let version = r.u32()?;
    if version != VERSION {
        return Err(Error::UnsupportedVersion { what: W, found: version });
    }
    let name = r.cstr(64)?;
    let length = r.count()?;
    if length > data.len() {
        return invalid(W, format!("header length {length} > file size {}", data.len()));
    }
    let eye = r.vec3()?;
    r.skip(12 * 4)?; // min, max, bbmin, bbmax
    let flags = r.i32()?;
    let pair = |r: &mut Reader| -> Result<(usize, usize)> { Ok((r.count()?, r.count()?)) };
    let bones = pair(&mut r)?;
    let ctrls = pair(&mut r)?;
    let hitboxes = pair(&mut r)?;
    let seqs = pair(&mut r)?;
    let seqgroups = pair(&mut r)?;
    let num_tex = r.count()?;
    let tex_index = r.count()?;
    let _texdata_index = r.count()?;
    let num_skinref = r.count()?;
    let num_skin_families = r.count()?;
    let skin_index = r.count()?;
    let bodyparts = pair(&mut r)?;
    let attachments = pair(&mut r)?;
    Ok(Header {
        name,
        eye,
        flags,
        t: [bones, ctrls, hitboxes, seqs, seqgroups, bodyparts, attachments],
        num_tex,
        tex_index,
        num_skinref,
        num_skin_families,
        skin_index,
    })
}

/// Iterate `count` fixed-size records at `offset`, each through `f`.
fn table<T>(data: &[u8], (count, offset): (usize, usize), size: usize, mut f: impl FnMut(&mut Reader) -> Result<T>) -> Result<Vec<T>> {
    let raw = records(data, offset, count, size, W)?;
    raw.chunks_exact(size).map(|c| f(&mut Reader::new(c, W))).collect()
}

impl Mdl {
    pub fn parse(data: &[u8]) -> Result<Mdl> {
        let h = read_header(data)?;
        let [bones_t, ctrls_t, hit_t, seq_t, sg_t, bp_t, att_t] = h.t;

        let bones = table(data, bones_t, 112, |r| {
            let name = r.cstr(32)?;
            let parent = r.i32()?;
            r.skip(4)?; // flags
            let mut controllers = [0; 6];
            for c in &mut controllers {
                *c = r.i32()?;
            }
            let mut value = [0.0; 6];
            for v in &mut value {
                *v = r.f32()?;
            }
            let mut scale = [0.0; 6];
            for v in &mut scale {
                *v = r.f32()?;
            }
            Ok(Bone { name, parent, controllers, value, scale })
        })?;
        for (i, b) in bones.iter().enumerate() {
            // Parents must precede children so a single forward pass builds world transforms.
            if b.parent >= i as i32 || b.parent < -1 {
                return invalid(W, format!("bone {i} has bad parent {}", b.parent));
            }
        }

        let controllers = table(data, ctrls_t, 24, |r| {
            Ok(BoneController { bone: r.i32()?, kind: r.i32()?, start: r.f32()?, end: r.f32()?, rest: r.i32()?, index: r.i32()? })
        })?;

        let hitboxes = table(data, hit_t, 32, |r| {
            let bone = r.count()? as u32;
            Ok(Hitbox { bone, group: r.i32()?, mins: r.vec3()?, maxs: r.vec3()? })
        })?;
        if hitboxes.iter().any(|hb| hb.bone as usize >= bones.len()) {
            return invalid(W, "hitbox bone out of range");
        }

        let sequences = table(data, seq_t, 176, |r| {
            let name = r.cstr(32)?;
            let fps = r.f32()?;
            let flags = r.i32()?;
            let activity = r.i32()?;
            r.skip(4)?; // actweight
            let num_events = r.count()?;
            let event_index = r.count()?;
            let num_frames = r.count()? as u32;
            r.skip(8)?; // numpivots, pivotindex
            let motion_type = r.i32()?;
            let motion_bone = r.count()? as u32;
            let linear_movement = r.vec3()?;
            r.skip(8)?; // automovepos/angle index
            let bbmin = r.vec3()?;
            let bbmax = r.vec3()?;
            let num_blends = r.count()? as u32;
            let anim_index = r.count()?;
            let blend_type = [r.i32()?, r.i32()?];
            let blend_start = [r.f32()?, r.f32()?];
            let blend_end = [r.f32()?, r.f32()?];
            r.skip(4)?; // blendparent
            let seq_group = r.count()? as u32;
            let events = table(data, (num_events, event_index), 76, |e| {
                Ok(Event { frame: e.i32()?, event: e.i32()?, kind: e.i32()?, options: e.cstr(64)? })
            })?;
            Ok(Sequence {
                name,
                fps,
                flags,
                activity,
                events,
                num_frames,
                motion_type,
                motion_bone,
                linear_movement,
                bbmin,
                bbmax,
                num_blends,
                anim_index,
                blend_type,
                blend_start,
                blend_end,
                seq_group,
            })
        })?;
        let num_seq_groups = sg_t.0 as u32;
        if let Some(s) = sequences.iter().find(|s| s.seq_group != 0) {
            return Err(Error::Unsupported {
                what: W,
                detail: format!("sequence {:?} lives in external group {} (NNmdl files); not supported", s.name, s.seq_group),
            });
        }

        if h.num_tex == 0 {
            return Err(Error::Unsupported { what: W, detail: "textures are in a separate T.mdl file; not supported".into() });
        }
        let textures = table(data, (h.num_tex, h.tex_index), 80, |r| {
            let name = r.cstr(64)?;
            let flags = r.i32()?;
            let width = r.count()? as u32;
            let height = r.count()? as u32;
            let index = r.count()?;
            if width == 0 || height == 0 || width > 4096 || height > 4096 {
                return invalid(W, format!("texture {name}: bad size {width}x{height}"));
            }
            let px = (width * height) as usize;
            let pixels = slice(data, index, px, W)?.to_vec();
            let palette = slice(data, index + px, 768, W)?.to_vec();
            Ok(Texture { name, flags, width, height, pixels, palette })
        })?;

        let skin_raw = records(data, h.skin_index, h.num_skinref * h.num_skin_families, 2, W)?;
        let skins: Vec<Vec<u16>> = skin_raw
            .chunks_exact(2 * h.num_skinref.max(1))
            .map(|fam| fam.as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes([b[0], b[1]])).collect())
            .collect();
        if skins.iter().flatten().any(|&t| t as usize >= textures.len()) {
            return invalid(W, "skin table references missing texture");
        }

        let body_parts = table(data, bp_t, 76, |r| {
            let name = r.cstr(64)?;
            let n = r.count()?;
            let base = r.i32()?;
            let idx = r.count()?;
            let models = table(data, (n, idx), 112, |m| parse_submodel(data, m, bones.len(), h.num_skinref))?;
            Ok(BodyPart { name, base, models })
        })?;

        let attachments = table(data, att_t, 88, |r| {
            let name = r.cstr(32)?;
            r.skip(4)?; // type
            let bone = r.count()? as u32;
            Ok(Attachment { name, bone, org: r.vec3()? })
        })?;
        if attachments.iter().any(|a| a.bone as usize >= bones.len()) {
            return invalid(W, "attachment bone out of range");
        }

        let mdl = Mdl {
            name: h.name,
            eye_position: h.eye,
            flags: h.flags,
            bones,
            controllers,
            hitboxes,
            sequences,
            num_seq_groups,
            textures,
            skins,
            body_parts,
            attachments,
            data: data.to_vec(),
        };
        mdl.validate_animations()?;
        Ok(mdl)
    }

    /// Decoded value of one bone channel (0..3 position, 3..6 rotation in radians) at `frame`,
    /// already combined with the bone's default value and scale.
    pub fn anim_value(&self, seq: usize, blend: usize, frame: u32, bone: usize, channel: usize) -> Result<f32> {
        let s = &self.sequences[seq];
        let b = &self.bones[bone];
        let base = s.anim_index + (blend * self.bones.len() + bone) * 12;
        let mut r = Reader::at(&self.data, base + channel * 2, W)?;
        let ofs = r.u16()? as usize;
        if ofs == 0 {
            return Ok(b.value[channel]);
        }
        let raw = decode_anim(&self.data, base + ofs, frame.min(s.num_frames.saturating_sub(1)))?;
        Ok(b.value[channel] + raw as f32 * b.scale[channel])
    }

    fn validate_animations(&self) -> Result<()> {
        for (si, s) in self.sequences.iter().enumerate() {
            // Caps are sanity bounds well above anything studiomdl emits; they bound validation cost on corrupt input.
            if s.num_frames == 0 || s.num_frames > 10_000 || s.num_blends == 0 || s.num_blends > 16 {
                return invalid(W, format!("sequence {:?}: {} frames, {} blends", s.name, s.num_frames, s.num_blends));
            }
            records(&self.data, s.anim_index, s.num_blends as usize * self.bones.len(), 12, W)?;
            for blend in 0..s.num_blends as usize {
                for bone in 0..self.bones.len() {
                    for ch in 0..6 {
                        // Decoding the last frame walks every run header of the stream.
                        self.anim_value(si, blend, s.num_frames - 1, bone, ch)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Texture used by `skinref` in skin family 0.
    pub fn texture_for(&self, skinref: u16) -> Option<&Texture> {
        let t = *self.skins.first()?.get(skinref as usize)?;
        self.textures.get(t as usize)
    }

    /// Sound paths referenced by client sound events, deduplicated.
    pub fn sound_events(&self) -> Vec<String> {
        let mut v: Vec<String> = self
            .sequences
            .iter()
            .flat_map(|s| &s.events)
            .filter(|e| e.event == EVENT_CLIENT_SOUND)
            .map(|e| e.options.clone())
            .collect();
        v.sort();
        v.dedup();
        v
    }
}

/// Walk a run-length `mstudioanimvalue_t` stream to `frame`.
/// Each run header is (valid: u8, total: u8) followed by `valid` i16 values; frames past
/// `valid` within a run repeat the last value.
fn decode_anim(data: &[u8], mut pos: usize, frame: u32) -> Result<i16> {
    let mut k = frame as usize;
    loop {
        let mut r = Reader::at(data, pos, W)?;
        let valid = r.u8()? as usize;
        let total = r.u8()? as usize;
        if total == 0 {
            return invalid(W, "animation run with total 0");
        }
        if total > k {
            let idx = if valid > k { k + 1 } else { valid };
            if idx == 0 {
                return invalid(W, "animation run with no values");
            }
            let mut v = Reader::at(data, pos + idx * 2, W)?;
            return v.i16();
        }
        k -= total;
        pos += (valid + 1) * 2;
    }
}

fn parse_submodel(data: &[u8], r: &mut Reader, num_bones: usize, num_skinref: usize) -> Result<SubModel> {
    let name = r.cstr(64)?;
    r.skip(8)?; // type, boundingradius
    let num_mesh = r.count()?;
    let mesh_index = r.count()?;
    let num_verts = r.count()?;
    let vert_info = r.count()?;
    let vert_index = r.count()?;
    let num_norms = r.count()?;
    let norm_info = r.count()?;
    let norm_index = r.count()?;

    let vbone = records(data, vert_info, num_verts, 1, W)?;
    let nbone = records(data, norm_info, num_norms, 1, W)?;
    if vbone.iter().chain(nbone).any(|&b| b as usize >= num_bones) {
        return invalid(W, format!("submodel {name}: vertex bone out of range"));
    }
    let verts = table(data, (num_verts, vert_index), 12, |r| r.vec3())?;
    let norms = table(data, (num_norms, norm_index), 12, |r| r.vec3())?;

    let meshes = table(data, (num_mesh, mesh_index), 20, |m| {
        let _num_tris = m.count()?;
        let tri_index = m.count()?;
        let skinref = m.count()?;
        if skinref >= num_skinref {
            return invalid(W, format!("submodel {name}: skinref {skinref} out of range"));
        }
        let mut vertices = Vec::new();
        let mut t = Reader::at(data, tri_index, W)?;
        loop {
            let cmd = t.i16()?;
            if cmd == 0 {
                break;
            }
            let fan = cmd < 0;
            let n = cmd.unsigned_abs() as usize;
            let mut strip = Vec::with_capacity(n);
            for _ in 0..n {
                let vi = t.u16()? as usize;
                let ni = t.u16()? as usize;
                let s = t.i16()?;
                let tt = t.i16()?;
                let (Some(p), Some(nn)) = (verts.get(vi), norms.get(ni)) else {
                    return invalid(W, format!("submodel {name}: tri vertex out of range"));
                };
                strip.push(MeshVertex { pos: *p, normal: *nn, bone: vbone[vi], st: [s, tt] });
            }
            for i in 2..n {
                let tri = if fan {
                    [strip[0], strip[i - 1], strip[i]]
                } else if i % 2 == 0 {
                    [strip[i - 2], strip[i - 1], strip[i]]
                } else {
                    [strip[i - 1], strip[i - 2], strip[i]]
                };
                vertices.extend_from_slice(&tri);
            }
        }
        Ok(Mesh { skinref: skinref as u16, vertices })
    })?;
    Ok(SubModel { name, meshes })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anim_runs_decode() {
        // run 1: valid 2, total 3 -> values [10, 20], frame 2 repeats 20
        // run 2: valid 1, total 2 -> value [30]
        let mut d = Vec::new();
        for v in [[2u8, 3], [10, 0], [20, 0], [1, 2], [30, 0]] {
            d.extend_from_slice(&v);
        }
        let got: Vec<i16> = (0..5).map(|f| decode_anim(&d, 0, f).unwrap()).collect();
        assert_eq!(got, [10, 20, 20, 30, 30]);
        assert!(decode_anim(&d, 0, 5).is_err(), "frame past stream end");
        assert!(decode_anim(&[0, 0], 0, 0).is_err(), "total 0 must not loop forever");
    }

    #[test]
    fn header_errors() {
        assert!(matches!(Mdl::parse(b"IDSQ\x0a\0\0\0"), Err(Error::Unsupported { .. })));
        assert!(matches!(Mdl::parse(b"XXXX\x0a\0\0\0"), Err(Error::BadMagic { .. })));
        assert!(matches!(Mdl::parse(b"IDST\x06\0\0\0"), Err(Error::UnsupportedVersion { found: 6, .. })));
        assert!(Mdl::parse(b"IDST\x0a\0\0\0").is_err());
    }
}
