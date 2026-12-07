//! Other players as solid boxes for movement: the world plus one standing or crouched box per
//! player. Server and client both move through this, so prediction agrees with the server.

use crate::boxworld::BoxWorld;
use crate::trace::{Collide, Hull, Trace};
use glam::Vec3;

/// World plus player boxes. A box the mover already overlaps (a spawn on top of someone, or a
/// prediction mismatch) is ignored, so players can always separate instead of sticking together.
pub struct WithPlayers<'a> {
    pub world: &'a dyn Collide,
    boxes: BoxWorld,
}

impl<'a> WithPlayers<'a> {
    /// `players`: (origin, ducked) of every other living player.
    pub fn new(world: &'a dyn Collide, players: impl IntoIterator<Item = (Vec3, bool)>) -> Self {
        let boxes = players
            .into_iter()
            .map(|(o, ducked)| {
                let (lo, hi) = if ducked { Hull::Duck } else { Hull::Stand }.extents();
                (o + lo, o + hi)
            })
            .collect();
        WithPlayers { world, boxes: BoxWorld { boxes, bomb_zones: Vec::new() } }
    }
}

impl Collide for WithPlayers<'_> {
    fn in_bomb_zone(&self, origin: Vec3, ducked: bool) -> bool {
        self.world.in_bomb_zone(origin, ducked)
    }

    fn trace(&self, start: Vec3, end: Vec3, hull: Hull) -> Trace {
        let w = self.world.trace(start, end, hull);
        if self.boxes.boxes.is_empty() || w.all_solid {
            return w;
        }
        let (hmin, hmax) = hull.extents();
        let mut best = w;
        for &(bmin, bmax) in &self.boxes.boxes {
            let (lo, hi) = (bmin - hmax, bmax - hmin);
            if start.cmpgt(lo).all() && start.cmplt(hi).all() {
                continue; // already overlapping: let them walk apart
            }
            let t = BoxWorld { boxes: vec![(bmin, bmax)], bomb_zones: Vec::new() }.trace(start, end, hull);
            if t.fraction < best.fraction {
                best = Trace { start_solid: w.start_solid, all_solid: false, ..t };
            }
        }
        best
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::player::{run_cmd, Actor, PlayerCmd};
    use crate::weapons::WeaponDefs;

    fn floor() -> BoxWorld {
        BoxWorld::default().with([-2000.0, -2000.0, -16.0], [2000.0, 2000.0, 0.0])
    }

    fn walk_east(world: &dyn Collide, ticks: u32) -> Actor {
        let defs = WeaponDefs::from_json(include_str!("../../../data/weapons.json")).unwrap().weapons;
        let mut a = Actor::spawn(world, Vec3::new(0.0, 0.0, 36.0), &defs);
        let mut ev = Vec::new();
        for s in 1..=ticks {
            run_cmd(world, &defs, &mut a, &PlayerCmd { forward: 1.0, yaw: 0.0, ..Default::default() }, s, &mut ev);
        }
        a
    }

    #[test]
    fn players_block_each_other() {
        let f = floor();
        let free = walk_east(&f, 128);
        assert!(free.state.origin.x > 200.0, "walks freely: {}", free.state.origin.x);
        let other = Vec3::new(100.0, 0.0, 36.0);
        let blocked = walk_east(&WithPlayers::new(&f, [(other, false)]), 128);
        // Boxes are 32 wide: stops 32 units short of the other player's centre.
        assert!(blocked.state.origin.x <= 68.0 && blocked.state.origin.x > 60.0, "{}", blocked.state.origin.x);
    }

    #[test]
    fn overlapping_players_can_separate() {
        let f = floor();
        let w = WithPlayers::new(&f, [(Vec3::new(10.0, 0.0, 36.0), false)]);
        let a = walk_east(&w, 64);
        assert!(a.state.origin.x > 100.0, "stuck at {}", a.state.origin.x);
    }

    #[test]
    fn can_stand_on_a_crouched_player() {
        let f = floor();
        let w = WithPlayers::new(&f, [(Vec3::new(0.0, 0.0, 18.0), true)]);
        let t = w.trace(Vec3::new(0.0, 0.0, 200.0), Vec3::new(0.0, 0.0, 0.0), Hull::Stand);
        assert!((t.end.z - 72.0).abs() < 0.1, "lands on the 36-high box: {}", t.end.z);
    }
}
