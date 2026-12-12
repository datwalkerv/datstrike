//! Axis-aligned box world implementing [`Collide`], for exact movement tests
//! (step heights, jump apex, wall sliding) independent of any map.

use crate::trace::{Collide, Hull, Trace, DIST_EPSILON};
use glam::Vec3;

#[derive(Default)]
pub struct BoxWorld {
    pub boxes: Vec<(Vec3, Vec3)>,
    /// Bomb sites (not solid).
    pub bomb_zones: Vec<(Vec3, Vec3)>,
}

impl BoxWorld {
    pub fn with(mut self, min: [f32; 3], max: [f32; 3]) -> Self {
        self.boxes.push((Vec3::from(min), Vec3::from(max)));
        self
    }

    pub fn with_bomb_zone(mut self, min: [f32; 3], max: [f32; 3]) -> Self {
        self.bomb_zones.push((Vec3::from(min), Vec3::from(max)));
        self
    }
}

impl Collide for BoxWorld {
    fn in_bomb_zone(&self, origin: Vec3, ducked: bool) -> bool {
        self.bomb_zones.iter().any(|&z| crate::trace::touches(z, origin, ducked))
    }

    fn has_bomb_zones(&self) -> bool {
        !self.bomb_zones.is_empty()
    }

    fn trace(&self, start: Vec3, end: Vec3, hull: Hull) -> Trace {
        let (hmin, hmax) = hull.extents();
        let d = end - start;
        let len = d.length();
        let mut best = Trace { fraction: 1.0, end, normal: Vec3::ZERO, start_solid: false, all_solid: false };
        for &(bmin, bmax) in &self.boxes {
            // Minkowski sum: sweep a point against the box grown by the hull.
            let (lo, hi) = (bmin - hmax, bmax - hmin);
            let inside = |p: Vec3| p.cmpgt(lo).all() && p.cmplt(hi).all();
            if inside(start) {
                best.start_solid = true;
                best.all_solid |= inside(end);
                best.fraction = 0.0;
                best.end = start;
                continue;
            }
            let (mut t_in, mut t_out, mut axis) = (f32::MIN, f32::MAX, 0);
            let mut miss = false;
            for a in 0..3 {
                if d[a].abs() < 1e-9 {
                    if start[a] <= lo[a] || start[a] >= hi[a] {
                        miss = true;
                    }
                    continue;
                }
                let (t0, t1) = ((lo[a] - start[a]) / d[a], (hi[a] - start[a]) / d[a]);
                let (near, far) = (t0.min(t1), t0.max(t1));
                if near > t_in {
                    t_in = near;
                    axis = a;
                }
                t_out = t_out.min(far);
            }
            if miss || t_in > t_out || t_in < 0.0 || t_in > 1.0 || t_in >= best.fraction {
                continue;
            }
            let frac = (t_in - DIST_EPSILON / len.max(1e-6)).max(0.0);
            let mut normal = Vec3::ZERO;
            normal[axis] = -d[axis].signum();
            best = Trace { fraction: frac, end: start + d * frac, normal, ..best };
        }
        best
    }
}
