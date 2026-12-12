//! Box traces against BSP clipping hulls.
//!
//! GoldSrc compiles the world three extra times with the brushes expanded by the
//! player box (hulls 1-3), so sweeping a box reduces to sweeping a point through
//! a clipnode tree. Hull 0 (point) uses the render BSP nodes.

use formats::bsp::{contents, Bsp};
use glam::Vec3;

/// Keeps the trace end this far in front of the impact plane, so the next move doesn't start in solid.
pub const DIST_EPSILON: f32 = 0.031_25;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hull {
    Point = 0,
    /// Standing player: 32x32x72.
    Stand = 1,
    /// Large monsters; unused by players.
    Large = 2,
    /// Crouched player: 32x32x36.
    Duck = 3,
}

impl Hull {
    pub fn extents(self) -> (Vec3, Vec3) {
        match self {
            Hull::Point => (Vec3::ZERO, Vec3::ZERO),
            Hull::Stand => (Vec3::new(-16.0, -16.0, -36.0), Vec3::new(16.0, 16.0, 36.0)),
            Hull::Large => (Vec3::new(-32.0, -32.0, -32.0), Vec3::new(32.0, 32.0, 32.0)),
            Hull::Duck => (Vec3::new(-16.0, -16.0, -18.0), Vec3::new(16.0, 16.0, 18.0)),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Trace {
    /// 0..1 portion of the move completed.
    pub fraction: f32,
    pub end: Vec3,
    /// Impact plane normal (valid when fraction < 1).
    pub normal: Vec3,
    pub start_solid: bool,
    pub all_solid: bool,
}

impl Trace {
    fn new(end: Vec3) -> Trace {
        Trace { fraction: 1.0, end, normal: Vec3::ZERO, start_solid: false, all_solid: true }
    }
}

/// Anything the player controller can collide with. Implemented by the BSP world and by test box worlds.
pub trait Collide {
    fn trace(&self, start: Vec3, end: Vec3, hull: Hull) -> Trace;
    fn solid_at(&self, p: Vec3, hull: Hull) -> bool {
        self.trace(p, p, hull).start_solid
    }
    /// A player at `origin` (standing or `ducked`) touches a bomb site (CS `func_bomb_target`).
    fn in_bomb_zone(&self, _origin: Vec3, _ducked: bool) -> bool {
        false
    }
    /// The map has bomb sites (CS `m_bMapHasBombTarget`).
    fn has_bomb_zones(&self) -> bool {
        false
    }
}

/// A player's box touches the box `(min, max)` (CS trigger touch, by bounding boxes).
pub fn touches(zone: (Vec3, Vec3), origin: Vec3, ducked: bool) -> bool {
    let half = Vec3::new(16.0, 16.0, if ducked { 18.0 } else { 36.0 });
    (origin + half).cmpge(zone.0).all() && (origin - half).cmple(zone.1).all()
}

#[derive(Clone, Copy)]
struct Node {
    plane: u32,
    /// >= 0 node index, < 0 contents value.
    children: [i32; 2],
}

#[derive(Clone, Copy)]
struct Plane {
    normal: Vec3,
    dist: f32,
}

struct SolidModel {
    /// Head node per hull (negative: the hull is a single contents value).
    heads: [i32; 4],
    origin: Vec3,
    mins: Vec3,
    maxs: Vec3,
}

/// Owned collision data extracted from a BSP; shared by the client (prediction) and server (authority).
pub struct BspWorld {
    planes: Vec<Plane>,
    /// hulls[0] built from render nodes, hulls[1..] are the BSP clipnodes (shared array).
    hull0: Vec<Node>,
    clip: Vec<Node>,
    /// Model 0 (world) followed by solid brush entities.
    models: Vec<SolidModel>,
    /// `func_bomb_target` brushes (mins, maxs).
    pub bomb_zones: Vec<(Vec3, Vec3)>,
}

/// Brush entities that block movement. Triggers, buyzones and illusionaries don't.
const SOLID_CLASSES: &[&str] = &[
    "func_wall",
    "func_breakable",
    "func_door",
    "func_door_rotating",
    "func_pushable",
    "func_wall_toggle",
    "func_plat",
    "func_train",
    "func_rotating",
];

impl BspWorld {
    pub fn new(bsp: &Bsp) -> BspWorld {
        let planes = bsp.planes.iter().map(|p| Plane { normal: Vec3::from(p.normal), dist: p.dist }).collect();
        let hull0 = bsp
            .nodes
            .iter()
            .map(|n| Node {
                plane: n.plane,
                children: n.children.map(|c| if c >= 0 { c as i32 } else { bsp.leaves[(-(c as i32 + 1)) as usize].contents }),
            })
            .collect();
        let clip = bsp.clipnodes.iter().map(|c| Node { plane: c.plane, children: c.children.map(i32::from) }).collect();
        let model = |i: usize| {
            let m = &bsp.models[i];
            SolidModel { heads: m.headnode, origin: Vec3::from(m.origin), mins: Vec3::from(m.mins), maxs: Vec3::from(m.maxs) }
        };
        let mut models = vec![model(0)];
        for e in &bsp.entities {
            if !SOLID_CLASSES.contains(&e.classname()) {
                continue;
            }
            let idx = e.get("model").and_then(|m| m.strip_prefix('*')).and_then(|n| n.parse::<usize>().ok());
            if let Some(i) = idx.filter(|&i| i > 0 && i < bsp.models.len()) {
                let mut m = model(i);
                if let Some(o) = e.origin() {
                    m.origin += Vec3::from(o);
                }
                models.push(m);
            }
        }
        let bomb_zones = bsp
            .entities
            .iter()
            .filter(|e| e.classname() == "func_bomb_target")
            .filter_map(|e| bsp.models.get(e.get("model")?.strip_prefix('*')?.parse::<usize>().ok()?))
            .map(|m| (Vec3::from(m.mins), Vec3::from(m.maxs)))
            .collect();
        BspWorld { planes, hull0, clip, models, bomb_zones }
    }

    fn nodes(&self, hull: Hull) -> &[Node] {
        if hull == Hull::Point {
            &self.hull0
        } else {
            &self.clip
        }
    }

    /// Contents at a point in one model's hull.
    fn point_contents(&self, hull: Hull, mut num: i32, p: Vec3) -> i32 {
        let nodes = self.nodes(hull);
        while num >= 0 {
            let n = nodes[num as usize];
            let pl = self.planes[n.plane as usize];
            num = n.children[(pl.normal.dot(p) - pl.dist < 0.0) as usize];
        }
        num
    }

    fn trace_model(&self, m: &SolidModel, start: Vec3, end: Vec3, hull: Hull) -> Trace {
        let head = m.heads[hull as usize];
        let (s, e) = (start - m.origin, end - m.origin);
        let mut tr = Trace::new(e);
        self.recursive(hull, head, head, 0.0, 1.0, s, e, &mut tr);
        if tr.all_solid {
            tr.start_solid = true;
        }
        if tr.fraction == 1.0 {
            tr.end = e;
        }
        tr.end += m.origin;
        tr
    }

    /// Port of the classic recursive hull check. Returns false when the trace was stopped.
    #[allow(clippy::too_many_arguments)]
    fn recursive(&self, hull: Hull, head: i32, num: i32, p1f: f32, p2f: f32, p1: Vec3, p2: Vec3, tr: &mut Trace) -> bool {
        if num < 0 {
            if num != contents::SOLID {
                tr.all_solid = false;
            } else {
                tr.start_solid = true;
            }
            return true;
        }
        let n = self.nodes(hull)[num as usize];
        let pl = self.planes[n.plane as usize];
        let t1 = pl.normal.dot(p1) - pl.dist;
        let t2 = pl.normal.dot(p2) - pl.dist;
        if t1 >= 0.0 && t2 >= 0.0 {
            return self.recursive(hull, head, n.children[0], p1f, p2f, p1, p2, tr);
        }
        if t1 < 0.0 && t2 < 0.0 {
            return self.recursive(hull, head, n.children[1], p1f, p2f, p1, p2, tr);
        }
        // Split at the plane, nudged back towards p1 so the near side stays out of solid.
        let mut frac = if t1 < 0.0 { (t1 + DIST_EPSILON) / (t1 - t2) } else { (t1 - DIST_EPSILON) / (t1 - t2) };
        frac = frac.clamp(0.0, 1.0);
        let mut midf = p1f + (p2f - p1f) * frac;
        let mut mid = p1 + (p2 - p1) * frac;
        let side = (t1 < 0.0) as usize;

        if !self.recursive(hull, head, n.children[side], p1f, midf, p1, mid, tr) {
            return false;
        }
        if self.point_contents(hull, n.children[side ^ 1], mid) != contents::SOLID {
            return self.recursive(hull, head, n.children[side ^ 1], midf, p2f, mid, p2, tr);
        }
        if tr.all_solid {
            return false; // never got out of the solid area
        }
        // The far side is solid: this is the impact.
        tr.normal = if side == 0 { pl.normal } else { -pl.normal };
        // Back up until the point is outside solid (floating-point slop near the plane).
        while self.point_contents(hull, head, mid) == contents::SOLID {
            frac -= 0.1;
            if frac < 0.0 {
                tr.fraction = midf;
                tr.end = mid;
                return false;
            }
            midf = p1f + (p2f - p1f) * frac;
            mid = p1 + (p2 - p1) * frac;
        }
        tr.fraction = midf;
        tr.end = mid;
        false
    }

    /// Contents of the world (hull 0) at `p`, e.g. to detect water or solid.
    pub fn contents(&self, p: Vec3) -> i32 {
        self.point_contents(Hull::Point, self.models[0].heads[0], p - self.models[0].origin)
    }
}

impl Collide for BspWorld {
    fn in_bomb_zone(&self, origin: Vec3, ducked: bool) -> bool {
        self.bomb_zones.iter().any(|&z| touches(z, origin, ducked))
    }

    fn has_bomb_zones(&self) -> bool {
        !self.bomb_zones.is_empty()
    }

    fn trace(&self, start: Vec3, end: Vec3, hull: Hull) -> Trace {
        let (hmin, hmax) = hull.extents();
        let (lo, hi) = (start.min(end) + hmin, start.max(end) + hmax);
        let mut best = self.trace_model(&self.models[0], start, end, hull);
        for m in &self.models[1..] {
            if m.heads[hull as usize] < 0 || lo.cmpgt(m.maxs + m.origin).any() || hi.cmplt(m.mins + m.origin).any() {
                continue;
            }
            let t = self.trace_model(m, start, end, hull);
            let (start_solid, all_solid) = (best.start_solid || t.start_solid, best.all_solid || t.all_solid);
            if t.fraction < best.fraction {
                best = t;
            }
            best.start_solid = start_solid;
            best.all_solid = all_solid;
        }
        best
    }
}
