//! Light level at a point from the world lightmaps: trace straight down through the
//! render BSP and sample the first lit surface hit (GoldSrc's `R_LightPoint`).
//! Used to shade models so they darken in tunnels and brighten in the sun.

use formats::bsp::{Bsp, Face, TEX_SPECIAL};
use glam::Vec3;

/// RGB in 0..1, or `None` if nothing lit is below `p` within 2048 units.
pub fn light_at(bsp: &Bsp, p: Vec3) -> Option<Vec3> {
    let (f, ds, dt) = surface(bsp, bsp.models[0].headnode[0], p, p - Vec3::Z * 2048.0)?;
    let Some(ofs) = f.light_ofs else { return Some(Vec3::ZERO) };
    let (size, _) = bsp.lightmap_extents(f);
    let i = ofs as usize + ((dt as usize / 16) * size[0] as usize + ds as usize / 16) * 3;
    let rgb = bsp.lighting.get(i..i + 3)?;
    Some(Vec3::new(rgb[0] as f32, rgb[1] as f32, rgb[2] as f32) / 255.0)
}

/// Texture of the first world face on the line `start`..`end` (GoldSrc `PM_TraceTexture`).
pub fn texture_at(bsp: &Bsp, start: Vec3, end: Vec3) -> Option<&str> {
    surface(bsp, bsp.models[0].headnode[0], start, end).map(|(f, ..)| bsp.face_texture(f).name.as_str())
}

/// The first non-special face the line crosses, and the hit's texel offset from its lightmap mins.
fn surface(bsp: &Bsp, node: i32, start: Vec3, end: Vec3) -> Option<(&Face, f32, f32)> {
    if node < 0 {
        return None;
    }
    let n = &bsp.nodes[node as usize];
    let pl = &bsp.planes[n.plane as usize];
    let normal = Vec3::from(pl.normal);
    let front = normal.dot(start) - pl.dist;
    let back = normal.dot(end) - pl.dist;
    let side = (front < 0.0) as usize;
    if (back < 0.0) as usize == side {
        return surface(bsp, n.children[side] as i32, start, end);
    }
    let mid = start + (end - start) * (front / (front - back));
    if let Some(hit) = surface(bsp, n.children[side] as i32, start, mid) {
        return Some(hit);
    }
    for f in &bsp.faces[n.first_face as usize..(n.first_face + n.num_faces) as usize] {
        let ti = &bsp.texinfo[f.texinfo as usize];
        if ti.flags & TEX_SPECIAL != 0 {
            continue;
        }
        let s = mid.dot(Vec3::new(ti.s[0], ti.s[1], ti.s[2])) + ti.s[3];
        let t = mid.dot(Vec3::new(ti.t[0], ti.t[1], ti.t[2])) + ti.t[3];
        let (size, mins) = bsp.lightmap_extents(f);
        let (ds, dt) = (s - mins[0] as f32, t - mins[1] as f32);
        if ds < 0.0 || dt < 0.0 || ds > ((size[0] - 1) * 16) as f32 || dt > ((size[1] - 1) * 16) as f32 {
            continue;
        }
        return Some((f, ds, dt));
    }
    surface(bsp, n.children[side ^ 1] as i32, mid, end)
}
