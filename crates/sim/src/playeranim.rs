//! Third-person player animation, CS style: a gait sequence (idle/walk/run/crouch/jump) drives the
//! legs, and the model faces the legs (`gait_yaw`, the movement direction); an upper-body sequence
//! (`ref_aim_<weapon>`, `ref_shoot_*`, `ref_reload_*`, `crouch_*`) drives `Bip01 Spine` and up,
//! its 3x3 blend grid turning the torso toward the view and pitching it (`anim::sample_aim`).

use crate::anim::{build_matrices, find_sequence, frame_at, gait_bones, lerp_pose, sample, sample_aim, sequence_duration, BonePose, MAX_BONES};
use formats::mdl::Mdl;
use glam::{Mat4, Vec3};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Body {
    Alive,
    /// Death sequence index; plays once and holds the last frame.
    Dead(usize),
}

/// What the upper body plays: the aim loop, or a one-shot that returns to it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Upper {
    Aim,
    Shoot,
    Reload,
}

/// Gait crossfade length (seconds) when the leg sequence changes.
const GAIT_FADE: f32 = 0.15;

/// Animation state of one player. Small and `Copy`, so the server can keep a per-tick history
/// of it for lag compensation and re-pose any past tick exactly.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlayerAnim {
    pub gait_time: f32,
    pub upper_time: f32,
    pub body: Body,
    pub upper: Upper,
    /// Gait sequence chosen by the last `advance` (None: not advanced yet, pick from the input).
    pub gait: Option<u16>,
    /// Leg facing, degrees (None: not advanced yet, face the view); `backward`: the gait plays in reverse.
    pub gait_yaw: Option<f32>,
    pub backward: bool,
    /// CS `m_flYawModifier`: how fast standing legs turn to the view (sticky, set at 5° and 90°).
    pub yaw_modifier: f32,
    /// Previous gait sequence, its clock, and the remaining crossfade weight (1 -> 0).
    pub prev_gait: u16,
    pub prev_time: f32,
    pub fade: f32,
    was_reloading: bool,
}

impl Default for PlayerAnim {
    fn default() -> Self {
        PlayerAnim {
            gait_time: 0.0,
            upper_time: 0.0,
            body: Body::Alive,
            upper: Upper::Aim,
            gait: None,
            gait_yaw: None,
            backward: false,
            yaw_modifier: 0.0,
            prev_gait: 0,
            prev_time: 0.0,
            fade: 0.0,
            was_reloading: false,
        }
    }
}

/// Reusable pose buffers (no per-frame allocation).
pub struct AnimScratch {
    gait: Vec<BonePose>,
    upper: Vec<BonePose>,
    mask: Vec<bool>,
}

impl Default for AnimScratch {
    fn default() -> Self {
        AnimScratch { gait: vec![BonePose::default(); MAX_BONES], upper: vec![BonePose::default(); MAX_BONES], mask: Vec::new() }
    }
}

/// `on_ground` and `reloading` are read by `advance` only; `pose` uses the state it left.
#[derive(Clone, Copy, Debug)]
pub struct AnimInput<'a> {
    pub origin: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub velocity: Vec3,
    pub ducked: bool,
    pub on_ground: bool,
    pub reloading: bool,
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
        (false, _) if !input.on_ground => "jump",
        // CS SetAnimation: any 2D speed walks, over 135 runs.
        (true, s) if s > 0.0 => "crouchrun",
        (true, _) => "crouch_idle",
        (false, s) if s > 135.0 => "run",
        (false, s) if s > 0.0 => "walk",
        _ => "idle1",
    };
    find_sequence(mdl, name).unwrap_or(0)
}

/// `a - b` wrapped to -180..180 degrees.
fn angle_diff(a: f32, b: f32) -> f32 {
    (a - b + 540.0).rem_euclid(360.0) - 180.0
}

impl PlayerAnim {
    pub fn die(&mut self, mdl: &Mdl, which: &str) {
        if let Some(s) = find_sequence(mdl, which) {
            self.body = Body::Dead(s);
            self.upper_time = 0.0;
        }
    }

    /// Play the weapon's shoot animation on the upper body.
    pub fn fire(&mut self) {
        self.upper = Upper::Shoot;
        self.upper_time = 0.0;
    }

    /// Advance the clocks by `dt`.
    pub fn advance(&mut self, mdl: &Mdl, input: &AnimInput, dt: f32) {
        let dt = dt.max(0.0); // the browser's first frame can report a negative interval
        self.upper_time += dt;
        if let Body::Dead(_) = self.body {
            return;
        }
        if input.reloading && !self.was_reloading {
            self.upper = Upper::Reload;
            self.upper_time = 0.0;
        }
        self.was_reloading = input.reloading;
        if self.upper != Upper::Aim && self.upper_time > sequence_duration(mdl, self.upper_seq(mdl, input)) {
            self.upper = Upper::Aim;
        }

        // CS StudioEstimateGait + CalculateYawBlend: moving, the legs face the movement, or away
        // from it (running backwards) past 120° from the view; standing, they ease toward the view.
        // shortcut: velocity stands in for CS's per-frame origin delta; they differ only when blocked.
        let mut gait = self.gait_yaw.unwrap_or(input.yaw);
        if dt > 0.0 {
            self.backward = false;
            if input.velocity.length() >= 5.0 && input.velocity.truncate() != glam::Vec2::ZERO {
                gait = input.velocity.y.atan2(input.velocity.x).to_degrees();
                let off = angle_diff(input.yaw, gait);
                if off.abs() > 120.0 {
                    gait -= 180.0 * off.signum();
                    self.backward = true;
                }
            } else {
                let diff = angle_diff(input.yaw, gait);
                if diff.abs() < 5.0 {
                    self.yaw_modifier = 0.05;
                }
                if diff.abs() > 90.0 {
                    self.yaw_modifier = 3.5;
                }
                let step = diff * if dt < 0.25 { dt * self.yaw_modifier } else { dt.min(1.0) };
                // CS truncates the step to whole degrees before its 0.1 dead zone: smaller steps are dropped.
                if step.trunc() != 0.0 {
                    gait += step;
                }
            }
        }
        self.gait_yaw = Some(gait.rem_euclid(360.0));
        let speed = input.velocity.truncate().length();

        let seq = gait_sequence(mdl, input);
        if let Some(old) = self.gait.filter(|&g| g as usize != seq) {
            (self.prev_gait, self.prev_time, self.fade) = (old, self.gait_time, 1.0);
            if !mdl.sequences[seq].looping() {
                self.gait_time = 0.0; // one-shots (jump) start from their first frame
            }
        }
        self.gait = Some(seq as u16);
        self.fade = (self.fade - dt / GAIT_FADE).max(0.0);

        // Play the gait at the rate that matches ground speed, so feet don't skate.
        let g = &mdl.sequences[seq];
        let cycle_dist = Vec3::from(g.linear_movement).length();
        let rate = if cycle_dist > 1.0 && speed > 5.0 { speed / (cycle_dist / (g.num_frames as f32 / g.fps)) } else { 1.0 };
        self.gait_time += dt * if self.backward { -rate } else { rate };
    }

    fn upper_seq(&self, mdl: &Mdl, input: &AnimInput) -> usize {
        let stance = if input.ducked { "crouch" } else { "ref" };
        let ext = input.anim_ext;
        let aim = || find_sequence(mdl, &format!("{stance}_aim_{ext}"));
        let one_shot = match self.upper {
            Upper::Aim => None,
            Upper::Shoot => find_sequence(mdl, &format!("{stance}_shoot_{ext}")),
            Upper::Reload => find_sequence(mdl, &format!("{stance}_reload_{ext}")),
        };
        one_shot.or_else(aim).unwrap_or_else(|| gait_sequence(mdl, input))
    }

    /// Model-space bone matrices for the current state, as drawn.
    pub fn pose(&self, mdl: &Mdl, input: &AnimInput, scratch: &mut AnimScratch, out: &mut Vec<Mat4>) {
        self.pose_as(mdl, input, false, scratch, out);
    }

    /// The pose bullets are traced against, as the CS 1.6 server builds it (`SV_StudioSetupBones`
    /// in the game DLL, `SV_StudioPlayerTracePose` in the engine). Unlike the drawn pose, the legs
    /// hold the first frame of their gait sequence (no crossfade), they only come from the gait
    /// when the upper sequence has the aim grid (reloads play on the whole body), and pitch the
    /// upper sequence's blends can't show tilts the whole model.
    pub fn pose_hitboxes(&self, mdl: &Mdl, input: &AnimInput, scratch: &mut AnimScratch, out: &mut Vec<Mat4>) {
        self.pose_as(mdl, input, true, scratch, out);
    }

    fn pose_as(&self, mdl: &Mdl, input: &AnimInput, trace: bool, scratch: &mut AnimScratch, out: &mut Vec<Mat4>) {
        if let Body::Dead(seq) = self.body {
            let root = Mat4::from_translation(input.origin) * Mat4::from_rotation_z(input.yaw.to_radians());
            sample(mdl, seq, frame_at(mdl, seq, self.upper_time), 0.0, &mut scratch.upper);
            build_matrices(mdl, &scratch.upper, root, out);
            return;
        }
        let gait = self.gait.map_or_else(|| gait_sequence(mdl, input), |g| g as usize);
        let upper = self.upper_seq(mdl, input);
        let u = &mdl.sequences[upper];
        let gait_yaw = self.gait_yaw.unwrap_or(input.yaw);
        // CalculateYawBlend: 0 is the view 90° left of the legs, 255 90° right (kept fractional).
        let yaw = 255.0 - (angle_diff(input.yaw, gait_yaw) / 90.0 * 128.0 + 127.0).clamp(0.0, 255.0);
        // CalculatePitchBlend: 0 looking 45° up or more, 255 45° down or more (whole steps).
        let range = (-input.pitch).trunc();
        let pitch = if range <= -45.0 {
            255.0
        } else if range >= 45.0 {
            0.0
        } else {
            ((45.0 - range) * (255.0 / 90.0)).trunc()
        };
        let legs = !trace || u.num_blends == 9;
        if legs {
            if trace {
                sample(mdl, gait, 0.0, 0.0, &mut scratch.gait);
            } else {
                sample(mdl, gait, frame_at(mdl, gait, self.gait_time), 0.0, &mut scratch.gait);
                if self.fade > 0.0 {
                    let prev = self.prev_gait as usize;
                    sample(mdl, prev, frame_at(mdl, prev, self.prev_time), 0.0, &mut scratch.upper);
                    for (g, p) in scratch.gait.iter_mut().zip(&scratch.upper).take(mdl.bones.len()) {
                        *g = lerp_pose(*g, *p, self.fade);
                    }
                }
            }
        }
        sample_aim(mdl, upper, frame_at(mdl, upper, self.upper_time), yaw, pitch, &mut scratch.upper);
        if legs {
            gait_bones(mdl, &mut scratch.mask);
            for (i, &g) in scratch.mask.iter().enumerate() {
                if g {
                    scratch.upper[i] = scratch.gait[i];
                }
            }
        }

        let mut root = Mat4::from_translation(input.origin) * Mat4::from_rotation_z(gait_yaw.to_radians());
        if trace {
            // Engine R_StudioPlayerBlend: the model's pitch (a third of the view's, negated) beyond
            // the sequence's blend range turns the whole model, about Y (GoldSrc AngleMatrix).
            let a = -input.pitch / 3.0;
            let b = (a * 3.0).trunc();
            let (lo, hi) = (u.blend_start[0], u.blend_end[0]);
            let left = if b < lo { a - lo / 3.0 } else if b <= hi { 0.0 } else { a - hi / 3.0 };
            root *= Mat4::from_rotation_y((-left).to_radians());
        }
        build_matrices(mdl, &scratch.upper, root, out);
    }

    /// `advance` then `pose`.
    pub fn update(&mut self, mdl: &Mdl, input: &AnimInput, dt: f32, scratch: &mut AnimScratch, out: &mut Vec<Mat4>) {
        self.advance(mdl, input, dt);
        self.pose(mdl, input, scratch, out);
    }
}

/// For a model following a player (a held `p_` model, the parachute: GoldSrc MOVETYPE_FOLLOW):
/// matrices of bones whose names match the player's skeleton come from the player
/// (`StudioMergeBones`); others use their own pose at `seq`/`frame`.
pub struct BoneMerge {
    map: Vec<Option<usize>>,
    poses: Vec<BonePose>,
}

impl BoneMerge {
    pub fn new(weapon: &Mdl, player: &Mdl) -> BoneMerge {
        let map = weapon.bones.iter().map(|b| player.bones.iter().position(|p| p.name.eq_ignore_ascii_case(&b.name))).collect();
        BoneMerge { map, poses: vec![BonePose::default(); weapon.bones.len()] }
    }

    pub fn update(&mut self, weapon: &Mdl, player_bones: &[Mat4], root: Mat4, seq: usize, frame: f32, out: &mut Vec<Mat4>) {
        sample(weapon, seq, frame, 0.0, &mut self.poses);
        out.clear();
        // One pass, so the weapon's own bones (the gun mesh under `Bip01 R Hand`) follow the player's hand.
        for (i, b) in weapon.bones.iter().enumerate() {
            let m = match self.map[i].and_then(|p| player_bones.get(p)) {
                Some(&m) => m,
                None => {
                    let local = Mat4::from_rotation_translation(self.poses[i].rot, self.poses[i].pos);
                    if b.parent < 0 { root * local } else { out[b.parent as usize] * local }
                }
            };
            out.push(m);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anim::spine_bone;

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
        // Far from the world origin, where an unmerged gun would be drawn.
        let input = AnimInput { origin: Vec3::new(1000.0, 0.0, 0.0), yaw: 0.0, pitch: 0.0, velocity: Vec3::new(250.0, 0.0, 0.0), ducked: false, on_ground: true, reloading: false, anim_ext: "ak47" };
        for _ in 0..30 {
            anim.update(&pl, &input, 1.0 / 30.0, &mut scratch, &mut bones);
        }
        assert!(bones.iter().all(|m| m.is_finite()));
        let mut wb = Vec::new();
        let mut merge = merge;
        merge.update(&w, &bones, Mat4::IDENTITY, 0, 0.0, &mut wb);
        assert_eq!(wb.len(), w.bones.len());
        // The gun mesh bone hangs off the player's hand, not the weapon's own rest pose.
        let hand = pl.bones.iter().position(|b| b.name == "Bip01 R Hand").unwrap();
        let gun = w.bones.iter().position(|b| b.name == "Line02").unwrap();
        let d = wb[gun].w_axis.truncate().distance(bones[hand].w_axis.truncate());
        assert!(d < 40.0, "gun {d} units from the hand");
    }

    #[test]
    fn standing_legs_turn_to_a_flick_as_cs_does() {
        let Some(pl) = load("models/players/urban/urban.mdl") else { return };
        let mut anim = PlayerAnim::default();
        anim.advance(&pl, &input(Vec3::ZERO), 0.1);
        let turn = |a: &mut PlayerAnim, ticks| {
            for _ in 0..ticks {
                a.advance(&pl, &AnimInput { yaw: 100.0, ..input(Vec3::ZERO) }, 1.0 / 64.0);
            }
            angle_diff(100.0, a.gait_yaw.unwrap())
        };
        // Past 90° the modifier is 3.5: 100° * 3.5 / 64 = 5.47° on the first tick.
        assert!((turn(&mut anim, 1) - 94.53).abs() < 0.01);
        // Steps under 1° are dropped (100 * (1 - 3.5/64)^n stops once a step is < 1°, ~18°).
        let left = turn(&mut anim, 256);
        assert!(left > 10.0 && left < 19.0, "legs stop {left}° short of the view");
    }

    /// Strafing (legs 90° off the view) and backpedalling, every skin's gun points along the view.
    #[test]
    fn every_model_aims_where_it_looks_while_moving() {
        for f in crate::player::PLAYER_MODELS {
            let Some(pl) = load(&format!("models/players/{}/{f}", f.trim_end_matches(".mdl"))) else { return };
            assert!(spine_bone(&pl).is_some(), "{f}: no spine, the torso can't twist");
            let (chest, hand) = (spine_bone(&pl).unwrap() + 3, pl.bones.iter().position(|b| b.name == "Bip01 R Hand").unwrap());
            let aim = |velocity: Vec3, yaw: f32| {
                let (mut a, mut scratch, mut bones) = (PlayerAnim::default(), AnimScratch::default(), Vec::new());
                for _ in 0..60 {
                    a.update(&pl, &AnimInput { yaw, ..input(velocity) }, 1.0 / 30.0, &mut scratch, &mut bones);
                }
                let d = (bones[hand].w_axis - bones[chest].w_axis).truncate();
                d.y.atan2(d.x).to_degrees()
            };
            for yaw in [0.0, 37.0, 200.0] {
                let still = aim(Vec3::ZERO, yaw);
                for v in [Vec3::new(0.0, 250.0, 0.0), Vec3::new(0.0, -250.0, 0.0), Vec3::new(-250.0, 0.0, 0.0), Vec3::new(180.0, 180.0, 0.0)] {
                    let off = angle_diff(aim(v, yaw), still);
                    // The CS aim grid turns the torso a little short of the view (up to ~24° on strafes).
                    assert!(off.abs() < 25.0, "{f} yaw {yaw} moving {v}: gun {off}° off the view");
                }
            }
        }
    }

    fn input(velocity: Vec3) -> AnimInput<'static> {
        AnimInput { origin: Vec3::ZERO, yaw: 0.0, pitch: 0.0, velocity, ducked: false, on_ground: true, reloading: false, anim_ext: "ak47" }
    }

    #[test]
    fn legs_follow_movement_and_run_backwards() {
        let Some(pl) = load("models/players/terror/terror.mdl") else { return };
        let mut a = PlayerAnim::default();
        // Strafing right (-Y) while looking along +X: legs turn to face the movement.
        for _ in 0..64 {
            a.advance(&pl, &input(Vec3::new(0.0, -250.0, 0.0)), 1.0 / 64.0);
        }
        assert!((angle_diff(a.gait_yaw.unwrap(), -90.0)).abs() < 1.0, "{:?}", a.gait_yaw);
        assert!(!a.backward);
        // Walking backwards: legs face the view and the gait clock runs in reverse.
        let mut a = PlayerAnim::default();
        let t0 = a.gait_time;
        for _ in 0..64 {
            a.advance(&pl, &input(Vec3::new(-200.0, 0.0, 0.0)), 1.0 / 64.0);
        }
        assert!(a.backward && a.gait_time < t0);
        assert!(angle_diff(a.gait_yaw.unwrap(), 0.0).abs() < 1.0);
    }

    #[test]
    fn shoot_and_reload_return_to_aim_and_jump_in_air() {
        let Some(pl) = load("models/players/terror/terror.mdl") else { return };
        let mut a = PlayerAnim::default();
        a.fire();
        a.advance(&pl, &input(Vec3::ZERO), 0.05);
        assert_eq!(a.upper, Upper::Shoot);
        a.advance(&pl, &input(Vec3::ZERO), 0.5);
        assert_eq!(a.upper, Upper::Aim);
        let reload = AnimInput { reloading: true, ..input(Vec3::ZERO) };
        a.advance(&pl, &reload, 0.01);
        assert_eq!(a.upper, Upper::Reload);
        let air = AnimInput { on_ground: false, ..input(Vec3::ZERO) };
        a.advance(&pl, &air, 0.01);
        assert_eq!(a.gait, find_sequence(&pl, "jump").map(|s| s as u16));
        assert!(a.fade > 0.0, "crossfades from idle");
    }

    #[test]
    fn legs_play_the_gait_and_pitch_moves_the_head() {
        let Some(pl) = load("models/players/terror/terror.mdl") else { return };
        let (mut scratch, mut bones) = (AnimScratch::default(), Vec::new());
        let thigh = pl.bones.iter().position(|b| b.name == "Bip01 L Calf").unwrap();
        let head = pl.bones.iter().position(|b| b.name == "Bip01 Head").unwrap();
        let mut pose = |vel: Vec3, pitch: f32, t: f32| {
            let mut a = PlayerAnim::default();
            a.advance(&pl, &AnimInput { pitch, ..input(vel) }, t);
            a.pose(&pl, &AnimInput { pitch, ..input(vel) }, &mut scratch, &mut bones);
            (bones[thigh].w_axis.truncate(), bones[head].w_axis.truncate())
        };
        let (idle_calf, _) = pose(Vec3::ZERO, 0.0, 0.2);
        let (run_calf, _) = pose(Vec3::new(250.0, 0.0, 0.0), 0.0, 0.2);
        assert!(idle_calf.distance(run_calf) > 2.0, "legs animate with the gait: {idle_calf} vs {run_calf}");
        let (_, up) = pose(Vec3::ZERO, -60.0, 0.1);
        let (_, down) = pose(Vec3::ZERO, 60.0, 0.1);
        let (_, level) = pose(Vec3::ZERO, 0.0, 0.1);
        // Looking up leans the head back (-X), looking down forward (+X), level stays between.
        assert!(up.x < level.x && level.x < down.x, "up {up} level {level} down {down}");
    }

    #[test]
    fn aim_blends_are_a_yaw_by_pitch_grid() {
        let Some(pl) = load("models/players/terror/terror.mdl") else { return };
        let (mut scratch, mut bones) = (AnimScratch::default(), Vec::new());
        let head = pl.bones.iter().position(|b| b.name == "Bip01 Head").unwrap();
        // Legs fixed facing +X; the view turned left or right of them, or pitched.
        let mut look = |yaw: f32, pitch: f32| {
            let a = PlayerAnim { gait_yaw: Some(0.0), ..PlayerAnim::default() };
            a.pose(&pl, &AnimInput { yaw, pitch, ..input(Vec3::ZERO) }, &mut scratch, &mut bones);
            bones[head].x_axis.truncate() // the head bone's long axis, up through the skull
        };
        let (left, centre, right) = (look(60.0, 0.0), look(0.0, 0.0), look(-60.0, 0.0));
        // Turning the view changes where the head leans sideways, not how far it pitches.
        assert!((left.y - centre.y).abs() > 0.1 && (right.y - centre.y).abs() > 0.1 && (left.y - right.y).abs() > 0.2, "{left} {centre} {right}");
        let (up, down) = (look(0.0, -45.0), look(0.0, 45.0));
        assert!(down.z < up.z - 0.2, "looking down tips the head forward: up {up} down {down}");
    }

    #[test]
    fn hitbox_pose_freezes_the_legs_like_the_cs_server() {
        let Some(pl) = load("models/players/terror/terror.mdl") else { return };
        let (mut scratch, mut bones) = (AnimScratch::default(), Vec::new());
        let calf = pl.bones.iter().position(|b| b.name == "Bip01 L Calf").unwrap();
        let run = input(Vec3::new(250.0, 0.0, 0.0));
        let mut a = PlayerAnim::default();
        let mut at = |a: &PlayerAnim, trace: bool| {
            a.pose_as(&pl, &run, trace, &mut scratch, &mut bones);
            bones[calf].w_axis.truncate()
        };
        a.advance(&pl, &run, 0.1);
        let (drawn1, traced1) = (at(&a, false), at(&a, true));
        a.advance(&pl, &run, 0.2);
        let (drawn2, traced2) = (at(&a, false), at(&a, true));
        assert!(drawn1.distance(drawn2) > 2.0, "drawn legs run");
        assert!(traced1.distance(traced2) < 1e-4, "traced legs hold gait frame 0");
        // Reloads have no aim grid: the CS server plays them on the whole body, legs included.
        let mut r = PlayerAnim::default();
        r.advance(&pl, &AnimInput { reloading: true, ..run }, 0.1);
        let mut gait_legs = PlayerAnim::default();
        gait_legs.advance(&pl, &run, 0.1);
        assert!(at(&r, true).distance(at(&gait_legs, true)) > 0.5, "reload legs are not the gait's");
    }

    #[test]
    fn bullets_hit_posed_hitboxes_head_to_legs() {
        use crate::combat::{group, hitscan, Target};
        let Some(pl) = load("models/players/terror/terror.mdl") else {
            eprintln!("SKIP: model not present");
            return;
        };
        let (anim, mut scratch, mut bones) = (PlayerAnim::default(), AnimScratch::default(), Vec::new());
        let input = AnimInput { origin: Vec3::ZERO, yaw: 0.0, pitch: 0.0, velocity: Vec3::ZERO, ducked: false, on_ground: true, reloading: false, anim_ext: "ak47" };
        anim.pose(&pl, &input, &mut scratch, &mut bones);
        let world = crate::boxworld::BoxWorld::default();
        // Horizontal shots from 300 units away, sweeping the 72-unit hull bottom to top, in the
        // vertical plane of the head (the rifle aim pose leans it sideways onto the stock).
        let y = bones[pl.bones.iter().position(|b| b.name == "Bip01 Head").unwrap()].w_axis.y;
        let hits: Vec<(i32, i32)> = (-36..=40)
            .step_by(2)
            .filter_map(|z| {
                let t = Target { id: 0, hitboxes: &pl.hitboxes, bones: &bones, shield: false, absbox: None };
                let h = hitscan(&world, [t], Vec3::new(-300.0, y, z as f32), Vec3::X, 8192.0);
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

