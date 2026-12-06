//! Per-frame visible face set: PVS (by camera leaf) -> frustum test per leaf box ->
//! CPU backface test -> faces bucketed by texture. All buffers are reused across frames.

use crate::world::{face_visible_from, WorldMesh};
use formats::bsp::Bsp;
use glam::{Mat4, Vec3, Vec4};

pub struct Frustum {
    planes: [Vec4; 6],
}

impl Frustum {
    /// Planes from a view-projection matrix with 0..1 depth (wgpu convention).
    pub fn from_view_proj(m: &Mat4) -> Frustum {
        let r = [m.row(0), m.row(1), m.row(2), m.row(3)];
        let planes = [r[3] + r[0], r[3] - r[0], r[3] + r[1], r[3] - r[1], r[2], r[3] - r[2]].map(|p| p / p.truncate().length());
        Frustum { planes }
    }

    /// False only if the box is fully outside some plane.
    pub fn intersects_aabb(&self, min: Vec3, max: Vec3) -> bool {
        self.planes.iter().all(|p| {
            let n = p.truncate();
            // Box corner furthest along the plane normal.
            let v = Vec3::select(n.cmpge(Vec3::ZERO), max, min);
            n.dot(v) + p.w >= 0.0
        })
    }
}

#[derive(Default)]
pub struct Stats {
    pub leaves_visible: u32,
    pub faces_drawn: u32,
    pub draw_calls: u32,
    pub indices: u32,
}

pub struct VisState {
    last_leaf: usize,
    pvs: Vec<u8>,
    face_frame: Vec<u32>,
    frame: u32,
    buckets: Vec<Vec<u32>>,
    /// Output: indices grouped by texture, and (texture, first, count) draw ranges into it.
    pub indices: Vec<u32>,
    pub draws: Vec<(u16, u32, u32)>,
    pub stats: Stats,
}

impl VisState {
    pub fn new(bsp: &Bsp, mesh: &WorldMesh) -> VisState {
        VisState {
            last_leaf: usize::MAX,
            pvs: Vec::new(),
            face_frame: vec![0; bsp.faces.len()],
            frame: 0,
            buckets: vec![Vec::new(); mesh.textures.len()],
            indices: Vec::with_capacity(mesh.face_indices.len()),
            draws: Vec::with_capacity(mesh.textures.len()),
            stats: Stats::default(),
        }
    }

    pub fn update(&mut self, bsp: &Bsp, mesh: &WorldMesh, eye: Vec3, frustum: &Frustum, use_pvs: bool) {
        self.frame = self.frame.wrapping_add(1).max(1);
        let leaf = bsp.point_leaf(eye.to_array());
        if leaf != self.last_leaf {
            bsp.decompress_vis(leaf, &mut self.pvs);
            self.last_leaf = leaf;
        }
        // In the solid leaf 0 (outside the map, noclip) PVS is meaningless: draw everything.
        let pvs_on = use_pvs && leaf != 0;
        for b in &mut self.buckets {
            b.clear();
        }
        self.stats = Stats::default();
        let eye_a = eye.to_array();

        for l in 1..=bsp.num_visleafs().min(bsp.leaves.len() - 1) {
            let bit = l - 1;
            if pvs_on && self.pvs.get(bit >> 3).is_none_or(|b| b & (1 << (bit & 7)) == 0) {
                continue;
            }
            let lf = &bsp.leaves[l];
            if !frustum.intersects_aabb(i16v(lf.mins), i16v(lf.maxs)) {
                continue;
            }
            self.stats.leaves_visible += 1;
            let ms = &bsp.marksurfaces[lf.first_marksurface as usize..][..lf.num_marksurfaces as usize];
            for &fi in ms {
                self.consider(bsp, mesh, fi as usize, eye_a);
            }
        }
        // Brush entities (doors, breakables, illusionaries) are not in the world PVS leaves.
        for m in bsp.models.iter().skip(1) {
            if frustum.intersects_aabb(Vec3::from(m.mins), Vec3::from(m.maxs)) {
                for fi in m.first_face..m.first_face + m.num_faces {
                    self.consider(bsp, mesh, fi as usize, eye_a);
                }
            }
        }

        self.indices.clear();
        self.draws.clear();
        for (tex, b) in self.buckets.iter().enumerate() {
            if b.is_empty() {
                continue;
            }
            let first = self.indices.len() as u32;
            for &fi in b {
                let d = mesh.faces[fi as usize].expect("bucketed faces are drawable");
                self.indices.extend_from_slice(&mesh.face_indices[d.first as usize..(d.first + d.count) as usize]);
            }
            self.draws.push((tex as u16, first, self.indices.len() as u32 - first));
        }
        self.stats.draw_calls = self.draws.len() as u32;
        self.stats.indices = self.indices.len() as u32;
    }

    fn consider(&mut self, bsp: &Bsp, mesh: &WorldMesh, fi: usize, eye: [f32; 3]) {
        if self.face_frame[fi] == self.frame {
            return;
        }
        self.face_frame[fi] = self.frame;
        let Some(d) = mesh.faces[fi] else { return };
        if !face_visible_from(bsp, &bsp.faces[fi], eye) {
            return;
        }
        self.buckets[d.texture as usize].push(fi as u32);
        self.stats.faces_drawn += 1;
    }
}

fn i16v(v: [i16; 3]) -> Vec3 {
    Vec3::new(v[0] as f32, v[1] as f32, v[2] as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frustum_culls_boxes_behind() {
        use glam::camera::rh::{proj::directx, view};
        let view = view::look_to_mat4(Vec3::ZERO, Vec3::X, Vec3::Z);
        let proj = directx::perspective(1.2, 1.5, 4.0, 8192.0);
        let f = Frustum::from_view_proj(&(proj * view));
        assert!(f.intersects_aabb(Vec3::new(100.0, -10.0, -10.0), Vec3::new(120.0, 10.0, 10.0)));
        assert!(!f.intersects_aabb(Vec3::new(-120.0, -10.0, -10.0), Vec3::new(-100.0, 10.0, 10.0)));
        assert!(!f.intersects_aabb(Vec3::new(9000.0, -10.0, -10.0), Vec3::new(9100.0, 10.0, 10.0)), "beyond far");
    }
}
