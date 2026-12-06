//! Third-person player animation, CS style: a gait sequence (idle/walk/run/crouch) drives the
//! legs, an upper-body sequence (`ref_aim_<weapon>` etc.) drives everything from the spine up,
//! with the aim pitch selecting between the sequence's blends.

use crate::anim::{build_matrices, find_sequence, frame_at, sample, spine_bone, BonePose, MAX_BONES};
use formats::mdl::Mdl;
use glam::{Mat4, Vec3};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Body {
    Alive,
    /// Death sequence index; plays once and holds the last frame.
    Dead(usize),
}

/// Animation clock of one player. Small and `Copy`, so the server can keep a per-tick history
/// of it for lag compensation and re-pose any past tick exactly.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlayerAnim {
    pub gait_time: f32,
    pub upper_time: f32,
    pub body: Body,
}

impl Default for PlayerAnim {
    fn default() -> Self {
        PlayerAnim { gait_time: 0.0, upper_time: 0.0, body: Body::Alive }
    }
}

/// Reusable pose buffers (no per-frame allocation).
pub struct AnimScratch {
    gait: Vec<BonePose>,
    upper: Vec<BonePose>,
}

impl Default for AnimScratch {
    fn default() -> Self {
        AnimScratch { gait: vec![BonePose::default(); MAX_BONES], upper: vec![BonePose::default(); MAX_BONES] }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct AnimInput<'a> {
    pub origin: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub velocity: Vec3,
    pub ducked: bool,
    pub anim_ext: &'a str,
}

/// Death sequences in the CS player models, indexed by `death_sequence`.
pub const DEATH_SEQUENCES: [&str; 6] = ["death1", "death2", "death3", "head", "gutshot", "crouch_die"];

/// Index into `DEATH_SEQUENCES` for a kill by `hit_group` (`variant` picks among the generic ones).
pub fn death_sequence(hit_group: i32, ducked: bool, variant: u32) -> u8 {
    match hit_group {
        _ if ducked => 5,
        1 => 3,
        3 => 4,
        _ => (variant % 3) as u8,
    }
}

fn gait_sequence(mdl: &Mdl, input: &AnimInput) -> usize {
    let speed = input.velocity.truncate().length();
    let name = match (input.ducked, speed) {
        (true, s) if s > 5.0 => "crouchrun",
        (true, _) => "crouch_idle",
        (false, s) if s > 135.0 => "run",
        (false, s) if s > 5.0 => "walk",
        _ => "idle1",
    };
    find_sequence(mdl, name).unwrap_or(0)
}

impl PlayerAnim {
    pub fn die(&mut self, mdl: &Mdl, which: &str) {
        if let Some(s) = find_sequence(mdl, which) {
            self.body = Body::Dead(s);
            self.upper_time = 0.0;
        }
    }

    /// Advance the clocks by `dt`.
    pub fn advance(&mut self, mdl: &Mdl, input: &AnimInput, dt: f32) {
        self.upper_time += dt;
        if let Body::Dead(_) = self.body {
            return;
        }
        // Play the gait at the rate that matches ground speed, so feet don't skate.
        let speed = input.velocity.truncate().length();
        let g = &mdl.sequences[gait_sequence(mdl, input)];
        let cycle_dist = Vec3::from(g.linear_movement).length();
        let rate = if cycle_dist > 1.0 && speed > 5.0 { speed / (cycle_dist / (g.num_frames as f32 / g.fps)) } else { 1.0 };
        self.gait_time += dt * rate;
    }

    /// Model-space bone matrices for the current clocks.
    pub fn pose(&self, mdl: &Mdl, input: &AnimInput, scratch: &mut AnimScratch, out: &mut Vec<Mat4>) {
        let root = Mat4::from_translation(input.origin) * Mat4::from_rotation_z(input.yaw.to_radians());
        if let Body::Dead(seq) = self.body {
            sample(mdl, seq, frame_at(mdl, seq, self.upper_time), 0.0, &mut scratch.upper);
            build_matrices(mdl, &scratch.upper, root, out);
            return;
        }
        let gait = gait_sequence(mdl, input);
        let prefix = if input.ducked { "crouch_aim_" } else { "ref_aim_" };
        let upper = find_sequence(mdl, &format!("{prefix}{}", input.anim_ext)).unwrap_or(gait);
        let u = &mdl.sequences[upper];
        // Blends span blend_start..blend_end degrees of pitch (looking up is negative pitch).
        let (b0, b1) = (u.blend_start[0], u.blend_end[0]);
        let blend = if (b1 - b0).abs() > 1e-3 { ((-input.pitch - b0) / (b1 - b0)).clamp(0.0, 1.0) } else { 0.0 };

        sample(mdl, gait, frame_at(mdl, gait, self.gait_time), 0.0, &mut scratch.gait);
        sample(mdl, upper, frame_at(mdl, upper, self.upper_time), blend, &mut scratch.upper);
        let split = spine_bone(mdl).unwrap_or(0).min(mdl.bones.len());
        scratch.upper[..split].copy_from_slice(&scratch.gait[..split]);
        build_matrices(mdl, &scratch.upper, root, out);
    }

    /// `advance` then `pose`.
    pub fn update(&mut self, mdl: &Mdl, input: &AnimInput, dt: f32, scratch: &mut AnimScratch, out: &mut Vec<Mat4>) {
        self.advance(mdl, input, dt);
        self.pose(mdl, input, scratch, out);
    }
}

/// For a weapon model held by a player (`p_` model): matrices of bones whose names match the
/// player's skeleton come from the player (GoldSrc "bone merge"); others use their own pose.
pub struct BoneMerge {
    map: Vec<Option<usize>>,
    poses: Vec<BonePose>,
}

impl BoneMerge {
    pub fn new(weapon: &Mdl, player: &Mdl) -> BoneMerge {
        let map = weapon.bones.iter().map(|b| player.bones.iter().position(|p| p.name.eq_ignore_ascii_case(&b.name))).collect();
        BoneMerge { map, poses: vec![BonePose::default(); weapon.bones.len()] }
    }

    pub fn update(&mut self, weapon: &Mdl, player_bones: &[Mat4], root: Mat4, out: &mut Vec<Mat4>) {
        sample(weapon, 0, 0.0, 0.0, &mut self.poses);
        build_matrices(weapon, &self.poses, root, out);
        for (i, m) in self.map.iter().enumerate() {
            if let Some(p) = m {
                out[i] = player_bones[*p];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(rel: &str) -> Option<Mdl> {
        let p = format!("{}/../../assets/{rel}", env!("CARGO_MANIFEST_DIR"));
        std::fs::read(&p).ok().map(|d| Mdl::parse(&d).unwrap())
    }

    #[test]
    fn weapon_bones_merge_onto_player_hand() {
        let (Some(pl), Some(w)) = (load("models/players/urban/urban.mdl"), load("models/weapons/ak47/p_ak47.mdl")) else {
            eprintln!("SKIP: models not present");
            return;
        };
        let merge = BoneMerge::new(&w, &pl);
        assert!(merge.map.iter().flatten().count() >= 3, "p_ak47 shares skeleton bones with the player");
        let mut anim = PlayerAnim::default();
        let (mut scratch, mut bones) = (AnimScratch::default(), Vec::new());
        let input = AnimInput { origin: Vec3::ZERO, yaw: 0.0, pitch: 0.0, velocity: Vec3::new(250.0, 0.0, 0.0), ducked: false, anim_ext: "ak47" };
        for _ in 0..30 {
            anim.update(&pl, &input, 1.0 / 30.0, &mut scratch, &mut bones);
        }
        assert!(bones.iter().all(|m| m.is_finite()));
        let mut wb = Vec::new();
        let mut merge = merge;
        merge.update(&w, &bones, Mat4::IDENTITY, &mut wb);
        assert_eq!(wb.len(), w.bones.len());
    }

    #[test]
    fn bullets_hit_posed_hitboxes_head_to_legs() {
        use crate::combat::{group, hitscan, Target};
        let Some(pl) = load("models/players/terror/terror.mdl") else {
            eprintln!("SKIP: model not present");
            return;
        };
        let (anim, mut scratch, mut bones) = (PlayerAnim::default(), AnimScratch::default(), Vec::new());
        let input = AnimInput { origin: Vec3::ZERO, yaw: 0.0, pitch: 0.0, velocity: Vec3::ZERO, ducked: false, anim_ext: "ak47" };
        anim.pose(&pl, &input, &mut scratch, &mut bones);
        let world = crate::boxworld::BoxWorld::default();
        // Horizontal shots from 300 units away, sweeping the 72-unit hull bottom to top.
        let hits: Vec<(i32, i32)> = (-36..=40)
            .step_by(2)
            .filter_map(|z| {
                let t = Target { id: 0, hitboxes: &pl.hitboxes, bones: &bones };
                let h = hitscan(&world, [t], Vec3::new(-300.0, 0.0, z as f32), Vec3::X, 8192.0);
                h.target.map(|(_, g)| (z, g))
            })
            .collect();
        let (lowest, highest) = (hits.first().unwrap(), hits.last().unwrap());
        assert!(matches!(lowest.1, group::LEFT_LEG | group::RIGHT_LEG), "feet are legs: {hits:?}");
        assert_eq!(highest.1, group::HEAD, "top is the head: {hits:?}");
        assert!(highest.0 >= 20 && highest.0 <= 36, "head height: {hits:?}");
        assert!(hits.iter().any(|h| h.1 == 2 || h.1 == group::STOMACH), "torso: {hits:?}");
    }
}
