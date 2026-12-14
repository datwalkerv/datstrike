//! GoldSrc BSP version 30.
//!
//! `Bsp::parse` reads every lump and then cross-validates all indices, so code
//! downstream (renderer, collision) can index the arrays without re-checking.

use crate::miptex::MipTex;
use crate::reader::{records, slice, Reader};
use crate::{invalid, Error, Result};

const W: &str = "bsp";
pub const VERSION: u32 = 30;

mod lump {
    pub const ENTITIES: usize = 0;
    pub const PLANES: usize = 1;
    pub const TEXTURES: usize = 2;
    pub const VERTICES: usize = 3;
    pub const VISIBILITY: usize = 4;
    pub const NODES: usize = 5;
    pub const TEXINFO: usize = 6;
    pub const FACES: usize = 7;
    pub const LIGHTING: usize = 8;
    pub const CLIPNODES: usize = 9;
    pub const LEAVES: usize = 10;
    pub const MARKSURFACES: usize = 11;
    pub const EDGES: usize = 12;
    pub const SURFEDGES: usize = 13;
    pub const MODELS: usize = 14;
    pub const COUNT: usize = 15;
}

/// Leaf contents values.
pub mod contents {
    pub const EMPTY: i32 = -1;
    pub const SOLID: i32 = -2;
    pub const WATER: i32 = -3;
    pub const SLIME: i32 = -4;
    pub const LAVA: i32 = -5;
    pub const SKY: i32 = -6;
}

pub const MAX_HULLS: usize = 4;
/// Lowest contents value GoldSrc defines (CONTENTS_TRANSLUCENT).
const MIN_CONTENTS: i16 = -15;
pub const TEX_SPECIAL: i32 = 1;

#[derive(Debug, Clone, Copy)]
pub struct Plane {
    pub normal: [f32; 3],
    pub dist: f32,
    pub kind: i32,
}

#[derive(Debug, Clone, Copy)]
pub struct Node {
    pub plane: u32,
    /// >= 0: node index; < 0: leaf index is `-(c + 1)`.
    pub children: [i16; 2],
    pub mins: [i16; 3],
    pub maxs: [i16; 3],
    pub first_face: u16,
    pub num_faces: u16,
}

#[derive(Debug, Clone, Copy)]
pub struct TexInfo {
    pub s: [f32; 4],
    pub t: [f32; 4],
    pub miptex: u32,
    pub flags: i32,
}

#[derive(Debug, Clone, Copy)]
pub struct Face {
    pub plane: u16,
    pub side: u16,
    pub first_edge: u32,
    pub num_edges: u16,
    pub texinfo: u16,
    pub styles: [u8; 4],
    /// Byte offset into the lighting lump, or `None` when unlit.
    pub light_ofs: Option<u32>,
}

#[derive(Debug, Clone, Copy)]
pub struct ClipNode {
    pub plane: u32,
    /// >= 0: clipnode index; < 0: contents value.
    pub children: [i16; 2],
}

#[derive(Debug, Clone, Copy)]
pub struct Leaf {
    pub contents: i32,
    pub vis_ofs: Option<u32>,
    pub mins: [i16; 3],
    pub maxs: [i16; 3],
    pub first_marksurface: u16,
    pub num_marksurfaces: u16,
    pub ambient: [u8; 4],
}

#[derive(Debug, Clone, Copy)]
pub struct Model {
    pub mins: [f32; 3],
    pub maxs: [f32; 3],
    pub origin: [f32; 3],
    /// Hull 0 head is a node index; hulls 1..3 heads are clipnode indices.
    pub headnode: [i32; MAX_HULLS],
    pub visleafs: i32,
    pub first_face: u32,
    pub num_faces: u32,
}

#[derive(Debug, Clone, Default)]
pub struct Entity {
    pub pairs: Vec<(String, String)>,
}

impl Entity {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }
    pub fn classname(&self) -> &str {
        self.get("classname").unwrap_or("")
    }
    pub fn origin(&self) -> Option<[f32; 3]> {
        parse_vec3(self.get("origin")?)
    }
}

pub fn parse_vec3(s: &str) -> Option<[f32; 3]> {
    let mut it = s.split_whitespace().map(|x| x.parse::<f32>().ok());
    let v = [it.next()??, it.next()??, it.next()??];
    Some(v)
}

#[derive(Debug, Clone)]
pub struct Bsp {
    pub entities: Vec<Entity>,
    pub planes: Vec<Plane>,
    pub textures: Vec<MipTex>,
    pub vertices: Vec<[f32; 3]>,
    pub visibility: Vec<u8>,
    pub nodes: Vec<Node>,
    pub texinfo: Vec<TexInfo>,
    pub faces: Vec<Face>,
    pub lighting: Vec<u8>,
    pub clipnodes: Vec<ClipNode>,
    pub leaves: Vec<Leaf>,
    pub marksurfaces: Vec<u16>,
    pub edges: Vec<[u16; 2]>,
    pub surfedges: Vec<i32>,
    pub models: Vec<Model>,
}

fn table<T>(data: &[u8], (ofs, len): (usize, usize), size: usize, f: impl Fn(&mut Reader) -> Result<T>) -> Result<Vec<T>> {
    if len % size != 0 {
        return invalid(W, format!("lump length {len} not a multiple of record size {size}"));
    }
    let raw = records(data, ofs, len / size, size, W)?;
    raw.chunks_exact(size).map(|c| f(&mut Reader::new(c, W))).collect()
}

fn opt_ofs(v: i32) -> Option<u32> {
    (v >= 0).then_some(v as u32)
}

impl Bsp {
    pub fn parse(data: &[u8]) -> Result<Bsp> {
        let mut r = Reader::new(data, W);
        let version = r.u32()?;
        if version != VERSION {
            return Err(Error::UnsupportedVersion { what: W, found: version });
        }
        let mut l = [(0usize, 0usize); lump::COUNT];
        for e in &mut l {
            *e = (r.count()?, r.count()?);
            slice(data, e.0, e.1, W)?;
        }

        let ent_raw = slice(data, l[lump::ENTITIES].0, l[lump::ENTITIES].1, W)?;
        let entities = parse_entities(&crate::reader::cstr(ent_raw))?;

        let planes = table(data, l[lump::PLANES], 20, |r| Ok(Plane { normal: r.vec3()?, dist: r.f32()?, kind: r.i32()? }))?;
        let textures = parse_textures(slice(data, l[lump::TEXTURES].0, l[lump::TEXTURES].1, W)?)?;
        let vertices = table(data, l[lump::VERTICES], 12, |r| r.vec3())?;
        let visibility = slice(data, l[lump::VISIBILITY].0, l[lump::VISIBILITY].1, W)?.to_vec();
        let nodes = table(data, l[lump::NODES], 24, |r| {
            Ok(Node {
                plane: r.u32()?,
                children: [r.i16()?, r.i16()?],
                mins: r.i16x3()?,
                maxs: r.i16x3()?,
                first_face: r.u16()?,
                num_faces: r.u16()?,
            })
        })?;
        let texinfo = table(data, l[lump::TEXINFO], 40, |r| {
            let s = [r.f32()?, r.f32()?, r.f32()?, r.f32()?];
            let t = [r.f32()?, r.f32()?, r.f32()?, r.f32()?];
            Ok(TexInfo { s, t, miptex: r.u32()?, flags: r.i32()? })
        })?;
        let faces = table(data, l[lump::FACES], 20, |r| {
            Ok(Face {
                plane: r.u16()?,
                side: r.u16()?,
                first_edge: r.u32()?,
                num_edges: r.u16()?,
                texinfo: r.u16()?,
                styles: r.array()?,
                light_ofs: opt_ofs(r.i32()?),
            })
        })?;
        let lighting = slice(data, l[lump::LIGHTING].0, l[lump::LIGHTING].1, W)?.to_vec();
        let clipnodes = table(data, l[lump::CLIPNODES], 8, |r| Ok(ClipNode { plane: r.u32()?, children: [r.i16()?, r.i16()?] }))?;
        let leaves = table(data, l[lump::LEAVES], 28, |r| {
            Ok(Leaf {
                contents: r.i32()?,
                vis_ofs: opt_ofs(r.i32()?),
                mins: r.i16x3()?,
                maxs: r.i16x3()?,
                first_marksurface: r.u16()?,
                num_marksurfaces: r.u16()?,
                ambient: r.array()?,
            })
        })?;
        let marksurfaces = table(data, l[lump::MARKSURFACES], 2, |r| r.u16())?;
        let edges = table(data, l[lump::EDGES], 4, |r| Ok([r.u16()?, r.u16()?]))?;
        let surfedges = table(data, l[lump::SURFEDGES], 4, |r| r.i32())?;
        let models = table(data, l[lump::MODELS], 64, |r| {
            Ok(Model {
                mins: r.vec3()?,
                maxs: r.vec3()?,
                origin: r.vec3()?,
                headnode: [r.i32()?, r.i32()?, r.i32()?, r.i32()?],
                visleafs: r.i32()?,
                first_face: r.u32()?,
                num_faces: r.u32()?,
            })
        })?;

        let bsp = Bsp {
            entities,
            planes,
            textures,
            vertices,
            visibility,
            nodes,
            texinfo,
            faces,
            lighting,
            clipnodes,
            leaves,
            marksurfaces,
            edges,
            surfedges,
            models,
        };
        bsp.validate()?;
        Ok(bsp)
    }

    /// Cross-check every index so consumers can index without bounds checks failing.
    /// Tree children must come after their parent (compilers write pre-order), which also
    /// guarantees every tree walk terminates on corrupt input.
    fn validate(&self) -> Result<()> {
        let bad = |d: String| invalid::<()>(W, d);
        if self.models.is_empty() {
            return bad("no models (world model 0 missing)".into());
        }
        for (i, e) in self.edges.iter().enumerate() {
            if e.iter().any(|&v| v as usize >= self.vertices.len()) {
                return bad(format!("edge {i} vertex out of range"));
            }
        }
        for (i, &se) in self.surfedges.iter().enumerate() {
            if se.unsigned_abs() as usize >= self.edges.len() {
                return bad(format!("surfedge {i} out of range"));
            }
        }
        for (i, t) in self.texinfo.iter().enumerate() {
            if t.miptex as usize >= self.textures.len() {
                return bad(format!("texinfo {i} miptex {} out of range", t.miptex));
            }
        }
        for (i, f) in self.faces.iter().enumerate() {
            let end = f.first_edge as usize + f.num_edges as usize;
            if f.num_edges < 3 || end > self.surfedges.len() {
                return bad(format!("face {i} edges out of range"));
            }
            if f.plane as usize >= self.planes.len() || f.texinfo as usize >= self.texinfo.len() {
                return bad(format!("face {i} plane/texinfo out of range"));
            }
            if let Some(o) = f.light_ofs {
                if o as usize > self.lighting.len() {
                    return bad(format!("face {i} light offset out of range"));
                }
            }
        }
        let leaf_ok = |c: i16| c >= 0 || ((-(c as i32 + 1)) as usize) < self.leaves.len();
        for (i, n) in self.nodes.iter().enumerate() {
            if n.plane as usize >= self.planes.len()
                || n.children.iter().any(|&c| (c >= 0 && (c as usize >= self.nodes.len() || c as usize <= i)) || !leaf_ok(c))
                || n.first_face as usize + n.num_faces as usize > self.faces.len()
            {
                return bad(format!("node {i} out of range"));
            }
        }
        for (i, c) in self.clipnodes.iter().enumerate() {
            if c.plane as usize >= self.planes.len()
                || c.children.iter().any(|&ch| (ch >= 0 && (ch as usize >= self.clipnodes.len() || ch as usize <= i)) || ch < MIN_CONTENTS)
            {
                return bad(format!("clipnode {i} out of range"));
            }
        }
        for (i, l) in self.leaves.iter().enumerate() {
            if l.first_marksurface as usize + l.num_marksurfaces as usize > self.marksurfaces.len() {
                return bad(format!("leaf {i} marksurfaces out of range"));
            }
            if matches!(l.vis_ofs, Some(o) if o as usize >= self.visibility.len()) {
                return bad(format!("leaf {i} vis offset out of range"));
            }
        }
        if self.marksurfaces.iter().any(|&m| m as usize >= self.faces.len()) {
            return bad("marksurface out of range".into());
        }
        for (i, m) in self.models.iter().enumerate() {
            if m.first_face as usize + m.num_faces as usize > self.faces.len() {
                return bad(format!("model {i} faces out of range"));
            }
            if m.headnode[0] < 0 || m.headnode[0] as usize >= self.nodes.len() {
                return bad(format!("model {i} headnode out of range"));
            }
            // Hulls 1..3: a clipnode index, or a negative contents value for an empty hull.
            if m.headnode[1..].iter().any(|&h| h >= 0 && h as usize >= self.clipnodes.len()) {
                return bad(format!("model {i} clip hull headnode out of range"));
            }
        }
        Ok(())
    }

    /// Polygon vertex indices of a face, in winding order.
    pub fn face_vertices(&self, f: &Face) -> impl Iterator<Item = usize> + '_ {
        let se = &self.surfedges[f.first_edge as usize..f.first_edge as usize + f.num_edges as usize];
        se.iter().map(move |&e| if e >= 0 { self.edges[e as usize][0] as usize } else { self.edges[(-e) as usize][1] as usize })
    }

    pub fn face_texture(&self, f: &Face) -> &MipTex {
        &self.textures[self.texinfo[f.texinfo as usize].miptex as usize]
    }

    /// Lightmap dimensions (luxels) and texture-space mins for a face, GoldSrc rules (16 texel luxels).
    pub fn lightmap_extents(&self, f: &Face) -> ([i32; 2], [i32; 2]) {
        let ti = &self.texinfo[f.texinfo as usize];
        let mut mins = [f32::MAX; 2];
        let mut maxs = [f32::MIN; 2];
        for vi in self.face_vertices(f) {
            let v = self.vertices[vi];
            for (k, axis) in [ti.s, ti.t].iter().enumerate() {
                // GoldSrc computes this in double precision; matching it avoids off-by-one luxel extents.
                let d = v[0] as f64 * axis[0] as f64 + v[1] as f64 * axis[1] as f64 + v[2] as f64 * axis[2] as f64 + axis[3] as f64;
                mins[k] = mins[k].min(d as f32);
                maxs[k] = maxs[k].max(d as f32);
            }
        }
        let bmin = [(mins[0] / 16.0).floor() as i32, (mins[1] / 16.0).floor() as i32];
        let bmax = [(maxs[0] / 16.0).ceil() as i32, (maxs[1] / 16.0).ceil() as i32];
        ([bmax[0] - bmin[0] + 1, bmax[1] - bmin[1] + 1], [bmin[0] * 16, bmin[1] * 16])
    }

    /// Number of leaves covered by the PVS bitsets (leaf 0 excluded).
    pub fn num_visleafs(&self) -> usize {
        self.models[0].visleafs.max(0) as usize
    }

    /// Decompress the PVS row for `leaf`. Bit i set means leaf i+1 is potentially visible.
    /// Leaves without vis data see everything.
    pub fn decompress_vis(&self, leaf: usize, out: &mut Vec<u8>) {
        let row = self.num_visleafs().div_ceil(8);
        out.clear();
        let Some(ofs) = self.leaves.get(leaf).and_then(|l| l.vis_ofs) else {
            out.resize(row, 0xff);
            return;
        };
        let vis = &self.visibility[ofs as usize..];
        let mut i = 0;
        while out.len() < row && i < vis.len() {
            if vis[i] != 0 {
                out.push(vis[i]);
                i += 1;
            } else {
                let run = *vis.get(i + 1).unwrap_or(&0) as usize;
                out.extend(std::iter::repeat_n(0, run.max(1).min(row - out.len())));
                i += 2;
            }
        }
        out.resize(row, 0); // truncated vis data: remaining leaves invisible
    }

    /// Potentially audible set of `leaf` (GoldSrc `SV_CalcPAS`): every leaf potentially visible
    /// from a leaf in its PVS. Same bit layout as `decompress_vis`.
    pub fn decompress_pas(&self, leaf: usize, out: &mut Vec<u8>) {
        let mut pvs = Vec::new();
        self.decompress_vis(leaf, &mut pvs);
        out.clear();
        out.extend_from_slice(&pvs);
        let mut row = Vec::new();
        for bit in 0..self.num_visleafs() {
            if pvs[bit >> 3] & (1 << (bit & 7)) != 0 {
                self.decompress_vis(bit + 1, &mut row);
                out.iter_mut().zip(&row).for_each(|(o, r)| *o |= r);
            }
        }
    }

    /// Leaf containing point `p` (hull 0 BSP walk).
    pub fn point_leaf(&self, p: [f32; 3]) -> usize {
        let mut n = self.models[0].headnode[0];
        while n >= 0 {
            let node = &self.nodes[n as usize];
            let pl = &self.planes[node.plane as usize];
            let d = pl.normal[0] * p[0] + pl.normal[1] * p[1] + pl.normal[2] * p[2] - pl.dist;
            n = node.children[(d < 0.0) as usize] as i32;
        }
        (-(n + 1)) as usize
    }

    pub fn worldspawn(&self) -> Option<&Entity> {
        self.entities.iter().find(|e| e.classname() == "worldspawn")
    }
}

fn parse_textures(lump: &[u8]) -> Result<Vec<MipTex>> {
    if lump.is_empty() {
        return Ok(Vec::new());
    }
    let mut r = Reader::new(lump, W);
    let n = r.count()?;
    let mut out = Vec::with_capacity(n.min(lump.len() / 4));
    for i in 0..n {
        let ofs = r.i32()?;
        if ofs < 0 {
            // -1 marks an unused slot; keep the index stable with an empty entry.
            out.push(MipTex { name: String::new(), width: 16, height: 16, data: None });
            continue;
        }
        let tex = MipTex::parse(slice(lump, ofs as usize, lump.len() - (ofs as usize).min(lump.len()), W)?)
            .map_err(|e| Error::Invalid { what: W, detail: format!("texture {i}: {e}") })?;
        out.push(tex);
    }
    Ok(out)
}

/// Parse the entity lump: `{ "key" "value" ... }` blocks.
pub fn parse_entities(s: &str) -> Result<Vec<Entity>> {
    let mut out = Vec::new();
    let mut cur: Option<Entity> = None;
    let mut chars = s.chars().peekable();
    let mut pending_key: Option<String> = None;
    while let Some(c) = chars.next() {
        match c {
            '{' if cur.is_none() => cur = Some(Entity::default()),
            '}' => match cur.take() {
                Some(e) if pending_key.is_none() => out.push(e),
                _ => return invalid("entities", "unbalanced '}' or dangling key"),
            },
            '"' => {
                let Some(ent) = cur.as_mut() else { return invalid("entities", "string outside entity") };
                let mut tok = String::new();
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some(ch) => tok.push(ch),
                        None => return invalid("entities", "unterminated string"),
                    }
                }
                match pending_key.take() {
                    None => pending_key = Some(tok),
                    Some(k) => ent.pairs.push((k, tok)),
                }
            }
            c if c.is_whitespace() => {}
            c => return invalid("entities", format!("unexpected character {c:?}")),
        }
    }
    if cur.is_some() {
        return invalid("entities", "unterminated entity");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entities_roundtrip() {
        let e = parse_entities("{\n\"classname\" \"worldspawn\"\n\"wad\" \"a.wad;b.wad\"\n}\n{\"classname\" \"info_player_start\" \"origin\" \"1 -2 3.5\"}\n").unwrap();
        assert_eq!(e.len(), 2);
        assert_eq!(e[0].get("wad"), Some("a.wad;b.wad"));
        assert_eq!(e[1].origin(), Some([1.0, -2.0, 3.5]));
    }

    #[test]
    fn entities_malformed() {
        for bad in ["{ \"a\" }", "{ \"a\" \"b\"", "\"a\" \"b\"", "{ \"a", "}", "{ x }"] {
            assert!(parse_entities(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn rejects_wrong_version_and_short_header() {
        let mut d = vec![0u8; 4 + 8 * lump::COUNT];
        d[0] = 29;
        assert!(matches!(Bsp::parse(&d), Err(Error::UnsupportedVersion { found: 29, .. })));
        assert!(Bsp::parse(&[30, 0, 0, 0, 1]).is_err());
    }
}
