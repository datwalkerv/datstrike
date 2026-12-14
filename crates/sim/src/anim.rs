//! Studio model skeletal animation: per-bone pose sampling (with frame interpolation
//! and blend lerp), CS-style gait layering, and model-space bone matrices.

use formats::mdl::Mdl;
use glam::{Mat4, Quat, Vec3};

/// Bone matrices per draw are capped so one instance fits a WebGL2 uniform block.
pub const MAX_BONES: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BonePose {
    pub pos: Vec3,
    pub rot: Quat,
}

impl Default for BonePose {
    fn default() -> Self {
        BonePose { pos: Vec3::ZERO, rot: Quat::IDENTITY }
    }
}

/// GoldSrc `AngleQuaternion`: angles are (roll about X, pitch about Y, yaw about Z) in radians.
pub fn angle_quat(a: [f32; 3]) -> Quat {
    let (sr, cr) = (a[0] * 0.5).sin_cos();
    let (sp, cp) = (a[1] * 0.5).sin_cos();
    let (sy, cy) = (a[2] * 0.5).sin_cos();
    Quat::from_xyzw(
        sr * cp * cy - cr * sp * sy,
        cr * sp * cy + sr * cp * sy,
        cr * cp * sy - sr * sp * cy,
        cr * cp * cy + sr * sp * sy,
    )
}

/// Frame index for `time` seconds into a sequence (wrapping when looping, clamped otherwise).
pub fn frame_at(mdl: &Mdl, seq: usize, time: f32) -> f32 {
    let s = &mdl.sequences[seq];
    let last = (s.num_frames - 1) as f32;
    let f = time * s.fps;
    if s.looping() && last > 0.0 {
        f.rem_euclid(s.num_frames as f32)
    } else {
        f.clamp(0.0, last)
    }
}

pub fn sequence_duration(mdl: &Mdl, seq: usize) -> f32 {
    let s = &mdl.sequences[seq];
    if s.fps > 0.0 {
        (s.num_frames.saturating_sub(1)) as f32 / s.fps
    } else {
        0.0
    }
}

pub fn find_sequence(mdl: &Mdl, name: &str) -> Option<usize> {
    mdl.sequences.iter().position(|s| s.name.eq_ignore_ascii_case(name))
}

fn raw_pose(mdl: &Mdl, seq: usize, blend: usize, frame: u32, bone: usize) -> BonePose {
    // Animation streams were fully validated at parse time; a failure here is unreachable,
    // and the bone's rest value is the safe fallback.
    let v = |ch| mdl.anim_value(seq, blend, frame, bone, ch).unwrap_or(mdl.bones[bone].value[ch]);
    BonePose { pos: Vec3::new(v(0), v(1), v(2)), rot: angle_quat([v(3), v(4), v(5)]) }
}

pub fn lerp_pose(a: BonePose, b: BonePose, t: f32) -> BonePose {
    BonePose { pos: a.pos.lerp(b.pos, t), rot: a.rot.slerp(b.rot, t) }
}

/// Local pose of every bone in `seq` at fractional `frame`; `blend` (0..1) mixes blends 0 and 1.
pub fn sample(mdl: &Mdl, seq: usize, frame: f32, blend: f32, out: &mut [BonePose]) {
    // `blend` spans all blends evenly.
    let last = mdl.sequences[seq].num_blends.max(1) as usize - 1;
    let k = blend.clamp(0.0, 1.0) * last as f32;
    let (b0, kt) = ((k as usize).min(last), k.fract());
    let b1 = (b0 + 1).min(last);
    sample_with(mdl, seq, frame, out, |at| if b1 != b0 { lerp_pose(at(b0), at(b1), kt) } else { at(b0) });
}

/// CS player aim sequences have 9 blends in a 3x3 grid: blend `col + 3 * row`, the column
/// turning the torso (left, centre, right) and the row the pitch (up, level, down). `yaw` and
/// `pitch` are the 0..255 blend values of `CalculateYawBlend`/`CalculatePitchBlend`; mixed as the
/// CS server's `SV_StudioSetupBones` does. Sequences without 9 blends play blend 0.
pub fn sample_aim(mdl: &Mdl, seq: usize, frame: f32, yaw: f32, pitch: f32, out: &mut [BonePose]) {
    if mdl.sequences[seq].num_blends != 9 {
        return sample(mdl, seq, frame, 0.0, out);
    }
    // 0..127 blends from the first column/row to the middle one, 128..255 from the middle on.
    let half = |v: f32| if v <= 127.0 { (0, v * 2.0 / 255.0) } else { (1, 2.0 * (v - 127.0) / 255.0) };
    let ((c, s), (r, t)) = (half(yaw), half(pitch));
    let i = c + 3 * r;
    sample_with(mdl, seq, frame, out, |at| lerp_pose(lerp_pose(at(i), at(i + 1), s), lerp_pose(at(i + 3), at(i + 4), s), t));
}

/// Per bone: `mix` gets the bone's pose in a given blend (frame-interpolated) and combines them.
fn sample_with(mdl: &Mdl, seq: usize, frame: f32, out: &mut [BonePose], mix: impl Fn(&dyn Fn(usize) -> BonePose) -> BonePose) {
    let s = &mdl.sequences[seq];
    let n = s.num_frames;
    let f0 = (frame.max(0.0) as u32).min(n - 1);
    let f1 = if f0 + 1 < n {
        f0 + 1
    } else if s.looping() {
        0
    } else {
        f0
    };
    let t = (frame - f0 as f32).clamp(0.0, 1.0);
    for (b, o) in out.iter_mut().enumerate().take(mdl.bones.len()) {
        let at = |bl| {
            let (a, c) = (raw_pose(mdl, seq, bl, f0, b), raw_pose(mdl, seq, bl, f1, b));
            BonePose { pos: a.pos.lerp(c.pos, t), rot: a.rot.slerp(c.rot, t) }
        };
        let mut p = mix(&at);
        // Root motion is applied by the game, not the animation.
        if b as u32 == s.motion_bone {
            for axis in 0..3 {
                if s.motion_type & (1 << axis) != 0 {
                    p.pos[axis] = 0.0;
                }
            }
        }
        *o = p;
    }
}

/// Index of `Bip01 Spine`, the first bone of the upper body.
pub fn spine_bone(mdl: &Mdl) -> Option<usize> {
    mdl.bones.iter().position(|b| b.name.eq_ignore_ascii_case("Bip01 Spine"))
}

/// Per bone: true if CS plays the gait (legs) sequence on it. The CS server walks the bones in
/// order: `Bip01 Spine` starts the upper body, a child of `Bip01 Pelvis` (a thigh) ends it.
pub fn gait_bones(mdl: &Mdl, out: &mut Vec<bool>) {
    out.clear();
    let mut copy = true;
    for b in &mdl.bones {
        if b.name == "Bip01 Spine" {
            copy = false;
        } else if b.parent >= 0 && mdl.bones[b.parent as usize].name == "Bip01 Pelvis" {
            copy = true;
        }
        out.push(copy);
    }
}

/// Model-space bone matrices from local poses.
pub fn build_matrices(mdl: &Mdl, poses: &[BonePose], root: Mat4, out: &mut Vec<Mat4>) {
    out.clear();
    for (i, b) in mdl.bones.iter().enumerate() {
        let local = Mat4::from_rotation_translation(poses[i].rot, poses[i].pos);
        // Parent indices precede children (validated at parse).
        let m = if b.parent < 0 { root * local } else { out[b.parent as usize] * local };
        out.push(m);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn angle_quat_matches_axis_rotations() {
        let yaw = angle_quat([0.0, 0.0, std::f32::consts::FRAC_PI_2]);
        assert!((yaw * Vec3::X - Vec3::Y).length() < 1e-5);
        let pitch = angle_quat([0.0, std::f32::consts::FRAC_PI_2, 0.0]);
        assert!((pitch * Vec3::X - Vec3::NEG_Z).length() < 1e-5);
        let roll = angle_quat([std::f32::consts::FRAC_PI_2, 0.0, 0.0]);
        assert!((roll * Vec3::Y - Vec3::Z).length() < 1e-5);
    }

    fn load(rel: &str) -> Option<Mdl> {
        let p = format!("{}/../../assets/{rel}", env!("CARGO_MANIFEST_DIR"));
        std::fs::read(&p).ok().map(|d| Mdl::parse(&d).unwrap()).or_else(|| {
            eprintln!("SKIP: {p}");
            None
        })
    }

    #[test]
    fn player_skeleton_is_human_sized() {
        let Some(m) = load("models/players/terror/terror.mdl") else { return };
        let seq = find_sequence(&m, "idle1").unwrap();
        let mut poses = vec![BonePose::default(); m.bones.len()];
        sample(&m, seq, 0.0, 0.5, &mut poses);
        let mut mats = Vec::new();
        build_matrices(&m, &poses, Mat4::IDENTITY, &mut mats);
        let zs: Vec<f32> = mats.iter().map(|w| w.w_axis.z).collect();
        let (lo, hi) = zs.iter().fold((f32::MAX, f32::MIN), |(a, b), &z| (a.min(z), b.max(z)));
        // Feet near -36 (bottom of the 72-unit hull), head near +28.
        assert!(lo > -40.0 && lo < -25.0 && hi > 15.0 && hi < 40.0, "bone z range {lo}..{hi}");
        assert!(spine_bone(&m).is_some());
        assert!(m.bones.len() <= MAX_BONES);
    }

    #[test]
    fn run_cycle_moves_legs_but_strips_root_motion() {
        let Some(m) = load("models/players/terror/terror.mdl") else { return };
        let run = find_sequence(&m, "run").unwrap();
        let (mut a, mut b) = (vec![BonePose::default(); m.bones.len()], vec![BonePose::default(); m.bones.len()]);
        let n = m.sequences[run].num_frames as f32;
        sample(&m, run, 0.0, 0.0, &mut a);
        sample(&m, run, n / 2.0, 0.0, &mut b);
        let changed = a.iter().zip(&b).filter(|(x, y)| x.rot.angle_between(y.rot) > 0.1).count();
        assert!(changed >= 4, "legs animate: {changed} bones changed");
        // Forward motion was extracted at compile time (STUDIO_LX into linear_movement):
        // the root only sways, it must not travel the 150-unit cycle distance.
        let mb = m.sequences[run].motion_bone as usize;
        for f in 0..m.sequences[run].num_frames {
            sample(&m, run, f as f32, 0.0, &mut b);
            assert!(b[mb].pos.x.abs() < 4.0, "root drifted at frame {f}: {:?}", b[mb].pos);
        }
    }

    #[test]
    fn viewmodel_frames_and_durations() {
        let Some(m) = load("models/weapons/ak47/v_ak47.mdl") else { return };
        let reload = find_sequence(&m, "reload").unwrap();
        let d = sequence_duration(&m, reload);
        assert!((d - 90.0 / 37.0).abs() < 1e-3, "reload {d}s");
        assert!(m.bones.len() <= MAX_BONES);
        assert_eq!(frame_at(&m, reload, 100.0), 90.0, "non-looping clamps at the last frame");
    }
}
