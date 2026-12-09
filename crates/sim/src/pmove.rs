//! Player movement, GoldSrc/Counter-Strike style, on a fixed tick.
//!
//! Deterministic: the same `PlayerState` + `UserCmd` + world gives the same
//! result on client (prediction) and server (authority).

use crate::trace::{Collide, Hull, Trace};
use glam::Vec3;

pub const TICK_RATE: u32 = 64;
pub const TICK_DT: f32 = 1.0 / TICK_RATE as f32;

/// Eye height above the hull centre (CS `VEC_VIEW` / `VEC_DUCK_VIEW`).
pub const VIEW_STAND: f32 = 17.0;
pub const VIEW_DUCK: f32 = 12.0;
/// Standing centre is 18 units higher than ducked centre for the same feet position.
const DUCK_SHIFT: f32 = 18.0;

pub mod buttons {
    pub const JUMP: u8 = 1;
    pub const DUCK: u8 = 2;
    pub const WALK: u8 = 4;
}

#[derive(Clone, Copy, Debug)]
pub struct MoveVars {
    pub gravity: f32,
    pub friction: f32,
    pub stop_speed: f32,
    pub accelerate: f32,
    pub air_accelerate: f32,
    pub max_speed: f32,
    pub step_size: f32,
    pub max_velocity: f32,
    pub jump_height: f32,
    pub duck_speed_factor: f32,
    pub walk_speed_factor: f32,
    /// Bunny hop room: steering in the air turns the velocity without losing speed.
    pub air_keep_speed: bool,
}

impl Default for MoveVars {
    /// Counter-Strike 1.6 server defaults.
    fn default() -> Self {
        MoveVars {
            gravity: 800.0,
            friction: 4.0,
            stop_speed: 75.0,
            accelerate: 5.0,
            air_accelerate: 10.0,
            max_speed: 250.0,
            step_size: 18.0,
            max_velocity: 2000.0,
            jump_height: 45.0,
            duck_speed_factor: 0.333,
            walk_speed_factor: 0.52,
            air_keep_speed: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PlayerState {
    /// Hull centre.
    pub origin: Vec3,
    pub velocity: Vec3,
    pub on_ground: bool,
    pub ducked: bool,
    /// Buttons held last tick (jump requires a fresh press: no auto-bunnyhop).
    pub old_buttons: u8,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UserCmd {
    /// -1..1 move intents (keyboard gives -1, 0, 1).
    pub forward: f32,
    pub side: f32,
    /// View angles in degrees; yaw drives movement direction.
    pub yaw: f32,
    pub pitch: f32,
    pub buttons: u8,
}

impl PlayerState {
    pub fn hull(&self) -> Hull {
        if self.ducked {
            Hull::Duck
        } else {
            Hull::Stand
        }
    }

    pub fn eye(&self) -> Vec3 {
        self.origin + Vec3::Z * if self.ducked { VIEW_DUCK } else { VIEW_STAND }
    }

    /// Spawn at a map spawn point, nudged up out of solid if the point is slightly embedded.
    pub fn spawn(world: &dyn Collide, origin: Vec3) -> PlayerState {
        let mut p = PlayerState { origin, ..Default::default() };
        for _ in 0..36 {
            if !world.solid_at(p.origin, Hull::Stand) {
                break;
            }
            p.origin.z += 1.0;
        }
        p
    }
}

/// Advance one tick.
pub fn pmove(world: &dyn Collide, vars: &MoveVars, p: &mut PlayerState, cmd: &UserCmd, dt: f32) {
    duck(world, p, cmd);
    categorize(world, p);

    if p.on_ground {
        friction(vars, p, dt);
        if cmd.buttons & buttons::JUMP != 0 && p.old_buttons & buttons::JUMP == 0 {
            p.velocity.z = (2.0 * vars.gravity * vars.jump_height).sqrt();
            p.on_ground = false;
        }
    }

    let yaw = cmd.yaw.to_radians();
    let (fwd, right) = (Vec3::new(yaw.cos(), yaw.sin(), 0.0), Vec3::new(yaw.sin(), -yaw.cos(), 0.0));
    let intent = fwd * cmd.forward.clamp(-1.0, 1.0) + right * cmd.side.clamp(-1.0, 1.0);
    let wish_dir = intent.normalize_or_zero();
    let mut wish_speed = vars.max_speed * intent.length().min(1.0);
    if p.ducked {
        wish_speed *= vars.duck_speed_factor;
    } else if cmd.buttons & buttons::WALK != 0 {
        wish_speed *= vars.walk_speed_factor;
    }

    if p.on_ground {
        p.velocity.z = 0.0;
        accelerate(p, wish_dir, wish_speed, vars.accelerate, dt);
        p.velocity.z = 0.0;
        walk_move(world, vars, p, dt);
    } else {
        p.velocity.z -= vars.gravity * 0.5 * dt;
        let before = p.velocity.truncate().length();
        air_accelerate(p, wish_dir, wish_speed, vars.air_accelerate, dt);
        if vars.air_keep_speed {
            air_steer(p, wish_dir, before, dt);
        }
        fly_move(world, p, dt);
        p.velocity.z -= vars.gravity * 0.5 * dt;
    }
    p.velocity = p.velocity.clamp(Vec3::splat(-vars.max_velocity), Vec3::splat(vars.max_velocity));

    categorize(world, p);
    if p.on_ground {
        p.velocity.z = 0.0;
    }
    p.old_buttons = cmd.buttons;
}

/// Instant duck. On the ground the feet stay put; in the air the centre stays put, so the feet
/// tuck up 18 units (GoldSrc `PM_FinishDuck`/`PM_UnDuck` only shift the origin on the ground).
fn duck(world: &dyn Collide, p: &mut PlayerState, cmd: &UserCmd) {
    let want = cmd.buttons & buttons::DUCK != 0;
    if want && !p.ducked {
        // In the air the duck hull at the same centre lies inside the standing hull: always free.
        if p.on_ground {
            let shifted = p.origin - Vec3::Z * DUCK_SHIFT;
            // Hulls are compiled separately, so the duck hull can be off by a fraction of a unit
            // (GoldSrc's PM_FixPlayerCrouchStuck): nudge up, falling back to the original centre.
            let mut z = shifted.z;
            while z < p.origin.z && world.solid_at(Vec3::new(p.origin.x, p.origin.y, z), Hull::Duck) {
                z += 1.0;
            }
            p.origin.z = z.min(p.origin.z);
        }
        p.ducked = true;
    } else if !want && p.ducked {
        let candidate = p.origin + Vec3::Z * if p.on_ground { DUCK_SHIFT } else { 0.0 };
        // Only stand up if there is room.
        if !world.solid_at(candidate, Hull::Stand) {
            p.origin = candidate;
            p.ducked = false;
        }
    }
}

/// Ground check: a walkable surface (normal.z >= 0.7) within 2 units below, and not moving up fast.
fn categorize(world: &dyn Collide, p: &mut PlayerState) {
    if p.velocity.z > 180.0 {
        p.on_ground = false;
        return;
    }
    let t = world.trace(p.origin, p.origin - Vec3::Z * 2.0, p.hull());
    p.on_ground = t.fraction < 1.0 && t.normal.z >= 0.7 && !t.all_solid;
    if p.on_ground && !t.start_solid {
        p.origin = t.end;
    }
}

fn friction(vars: &MoveVars, p: &mut PlayerState, dt: f32) {
    let speed = p.velocity.length();
    if speed < 0.1 {
        p.velocity = Vec3::ZERO;
        return;
    }
    let control = speed.max(vars.stop_speed);
    let new = (speed - control * vars.friction * dt).max(0.0);
    p.velocity *= new / speed;
}

fn accelerate(p: &mut PlayerState, wish_dir: Vec3, wish_speed: f32, accel: f32, dt: f32) {
    let add = wish_speed - p.velocity.dot(wish_dir);
    if add <= 0.0 {
        return;
    }
    p.velocity += wish_dir * (accel * dt * wish_speed).min(add);
}

/// Air control is capped at 30 u/s of added speed along the wish direction (enables strafing).
fn air_accelerate(p: &mut PlayerState, wish_dir: Vec3, wish_speed: f32, accel: f32, dt: f32) {
    let add = wish_speed.min(30.0) - p.velocity.dot(wish_dir);
    if add <= 0.0 {
        return;
    }
    p.velocity += wish_dir * (accel * wish_speed * dt).min(add);
}

/// `air_keep_speed`: the flight turns toward the keys' direction at `AIR_STEER_RATE`, never
/// slower than `before` (the horizontal speed before this tick's air acceleration).
fn air_steer(p: &mut PlayerState, wish_dir: Vec3, before: f32, dt: f32) {
    let h = p.velocity.truncate();
    let speed = h.length().max(before);
    if wish_dir == Vec3::ZERO || speed == 0.0 {
        return;
    }
    let (from, to) = (h.y.atan2(h.x), wish_dir.y.atan2(wish_dir.x));
    let diff = (to - from + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
    let max = AIR_STEER_RATE.to_radians() * dt;
    let a = from + diff.clamp(-max, max);
    (p.velocity.x, p.velocity.y) = (a.cos() * speed, a.sin() * speed);
}

/// Bunny hop room: how fast (degrees/s) the flight turns toward the movement keys.
const AIR_STEER_RATE: f32 = 540.0;

/// Ground move with step-up: try sliding at the current height and after stepping up
/// `step_size`, keep whichever got further horizontally.
fn walk_move(world: &dyn Collide, vars: &MoveVars, p: &mut PlayerState, dt: f32) {
    if p.velocity.length_squared() < 1.0 {
        p.velocity = Vec3::ZERO;
        return;
    }
    let hull = p.hull();
    let dest = p.origin + p.velocity * dt;
    let t = world.trace(p.origin, dest, hull);
    if t.fraction == 1.0 {
        p.origin = t.end;
        return;
    }

    let (start_o, start_v) = (p.origin, p.velocity);
    fly_move(world, p, dt);
    let (down_o, down_v) = (p.origin, p.velocity);

    p.origin = start_o;
    p.velocity = start_v;
    let up = world.trace(p.origin, p.origin + Vec3::Z * vars.step_size, hull);
    if !up.start_solid && !up.all_solid {
        p.origin = up.end;
    }
    fly_move(world, p, dt);
    let down = world.trace(p.origin, p.origin - Vec3::Z * vars.step_size, hull);
    if down.normal.z < 0.7 && down.fraction < 1.0 || down.start_solid || down.all_solid {
        // Stepped onto something too steep (or nothing valid): use the plain slide.
        p.origin = down_o;
        p.velocity = down_v;
        return;
    }
    p.origin = down.end;
    let horiz = |v: Vec3| (v - start_o).truncate().length_squared();
    if horiz(down_o) > horiz(p.origin) {
        p.origin = down_o;
        p.velocity = down_v;
    } else {
        p.velocity.z = down_v.z;
    }
}

const MAX_CLIP_PLANES: usize = 5;

/// Move along the velocity, sliding along up to 4 surfaces this tick.
fn fly_move(world: &dyn Collide, p: &mut PlayerState, dt: f32) {
    let hull = p.hull();
    let original = p.velocity;
    let primal = p.velocity;
    let mut planes = [Vec3::ZERO; MAX_CLIP_PLANES];
    let mut num_planes = 0;
    let mut time_left = dt;

    for _ in 0..4 {
        if p.velocity == Vec3::ZERO {
            break;
        }
        let end = p.origin + p.velocity * time_left;
        let t: Trace = world.trace(p.origin, end, hull);
        if t.all_solid {
            p.velocity = Vec3::ZERO; // trapped in solid
            return;
        }
        if t.fraction > 0.0 {
            p.origin = t.end;
            num_planes = 0;
        }
        if t.fraction == 1.0 {
            break;
        }
        time_left -= time_left * t.fraction;
        if num_planes >= MAX_CLIP_PLANES {
            p.velocity = Vec3::ZERO;
            break;
        }
        planes[num_planes] = t.normal;
        num_planes += 1;

        // Find a velocity that slides along every plane touched so far.
        let mut found = None;
        for i in 0..num_planes {
            let v = clip_velocity(original, planes[i], 1.0);
            if (0..num_planes).all(|j| j == i || v.dot(planes[j]) >= 0.0) {
                found = Some(v);
                break;
            }
        }
        p.velocity = match found {
            Some(v) => v,
            None if num_planes == 2 => {
                // Crease between two planes: slide along their intersection.
                let dir = planes[0].cross(planes[1]);
                dir * dir.dot(p.velocity)
            }
            None => Vec3::ZERO,
        };
        // Don't bounce back against the original direction (prevents jitter in corners).
        if p.velocity.dot(primal) <= 0.0 {
            p.velocity = Vec3::ZERO;
            break;
        }
    }
}

fn clip_velocity(v: Vec3, normal: Vec3, overbounce: f32) -> Vec3 {
    let mut out = v - normal * v.dot(normal) * overbounce;
    for a in 0..3 {
        if out[a].abs() < 0.1 {
            out[a] = 0.0;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boxworld::BoxWorld;

    fn floor() -> BoxWorld {
        BoxWorld::default().with([-4096.0, -4096.0, -64.0], [4096.0, 4096.0, 0.0])
    }

    fn run(world: &dyn Collide, p: &mut PlayerState, cmd: UserCmd, ticks: u32) {
        for _ in 0..ticks {
            pmove(world, &MoveVars::default(), p, &cmd, TICK_DT);
        }
    }

    fn standing(world: &dyn Collide) -> PlayerState {
        let mut p = PlayerState::spawn(world, Vec3::new(0.0, 0.0, 36.0 + 8.0));
        run(world, &mut p, UserCmd::default(), 64);
        p
    }

    #[test]
    fn falls_and_lands_on_floor() {
        let w = floor();
        let p = standing(&w);
        assert!(p.on_ground);
        assert!((p.origin.z - 36.0).abs() < 0.1, "centre 36 above floor, got {}", p.origin.z);
        assert_eq!(p.velocity, Vec3::ZERO);
    }

    #[test]
    fn reaches_max_speed_and_stops_with_friction() {
        let w = floor();
        let mut p = standing(&w);
        run(&w, &mut p, UserCmd { forward: 1.0, ..Default::default() }, 128);
        let v = p.velocity.length();
        assert!((v - 250.0).abs() < 1.0, "speed {v}");
        run(&w, &mut p, UserCmd::default(), 64);
        assert_eq!(p.velocity, Vec3::ZERO, "friction stops within a second");
    }

    #[test]
    fn walk_and_duck_are_slower() {
        let w = floor();
        for (buttons, expect) in [(buttons::WALK, 130.0), (buttons::DUCK, 83.25)] {
            let mut p = standing(&w);
            run(&w, &mut p, UserCmd { forward: 1.0, buttons, ..Default::default() }, 128);
            assert!((p.velocity.length() - expect).abs() < 1.0, "buttons {buttons}: {}", p.velocity.length());
        }
    }

    #[test]
    fn jump_apex_is_45_units_and_needs_fresh_press() {
        let w = floor();
        let mut p = standing(&w);
        let base = p.origin.z;
        let jump = UserCmd { buttons: buttons::JUMP, ..Default::default() };
        let mut apex: f32 = 0.0;
        for _ in 0..64 {
            pmove(&w, &MoveVars::default(), &mut p, &jump, TICK_DT);
            apex = apex.max(p.origin.z - base);
        }
        assert!((apex - 45.0).abs() < 2.0, "apex {apex}");
        assert!(p.on_ground, "landed");
        // Still holding jump: no re-jump.
        run(&w, &mut p, jump, 16);
        assert!(p.on_ground && (p.origin.z - base).abs() < 0.1);
    }

    #[test]
    fn steps_up_18_but_not_19() {
        for (h, climbs) in [(18.0, true), (19.0, false)] {
            let w = floor().with([40.0, -512.0, 0.0], [512.0, 512.0, h]);
            let mut p = standing(&w);
            run(&w, &mut p, UserCmd { forward: 1.0, ..Default::default() }, 64);
            let on_top = p.origin.x > 60.0 && (p.origin.z - (36.0 + h)).abs() < 0.5;
            assert_eq!(on_top, climbs, "step {h}: {:?}", p.origin);
        }
    }

    #[test]
    fn slides_along_wall_without_entering_it() {
        // Wall at x >= 100; push diagonally into it.
        let w = floor().with([100.0, -4096.0, 0.0], [200.0, 4096.0, 200.0]);
        let mut p = standing(&w);
        let cmd = UserCmd { forward: 1.0, side: -1.0, ..Default::default() }; // yaw 0: forward +X, left +Y
        run(&w, &mut p, cmd, 128);
        assert!(p.origin.x <= 100.0 - 16.0 + 0.01, "inside wall: {}", p.origin.x);
        assert!(p.origin.y > 100.0, "kept sliding along the wall: {}", p.origin.y);
    }

    #[test]
    fn duck_jump_tucks_the_feet_18_units() {
        let w = floor();
        let mut p = standing(&w);
        run(&w, &mut p, UserCmd { buttons: buttons::JUMP, ..Default::default() }, 1);
        let before = p.origin.z;
        let jump_duck = UserCmd { buttons: buttons::JUMP | buttons::DUCK, ..Default::default() };
        run(&w, &mut p, jump_duck, 1);
        assert!(p.ducked && (p.origin.z - before).abs() < 8.0, "centre stays (no 18-unit pop): {before} -> {}", p.origin.z);
        // Feet apex: 45 jump + 18 tucked, CS's duck-jump (~63; a 58-unit box is climbable).
        let mut apex: f32 = 0.0;
        for _ in 0..64 {
            pmove(&w, &MoveVars::default(), &mut p, &jump_duck, TICK_DT);
            apex = apex.max(p.origin.z - 18.0);
        }
        assert!((apex - 63.0).abs() < 2.0, "feet apex {apex}");
        // Letting go mid-air stands up around the same centre: no 36-unit drop.
        let mut p = standing(&w);
        run(&w, &mut p, jump_duck, 8);
        let z = p.origin.z;
        run(&w, &mut p, UserCmd::default(), 1);
        assert!(!p.ducked && (p.origin.z - z).abs() < 8.0, "unduck in air: {z} -> {}", p.origin.z);
    }

    #[test]
    fn jumps_while_ducked() {
        let w = floor();
        let mut p = standing(&w);
        let duck = UserCmd { buttons: buttons::DUCK, ..Default::default() };
        run(&w, &mut p, duck, 8);
        run(&w, &mut p, UserCmd { buttons: buttons::DUCK | buttons::JUMP, ..Default::default() }, 1);
        assert!(p.ducked && !p.on_ground && p.velocity.z > 200.0, "crouched jump: {p:?}");
    }

    #[test]
    fn duck_keeps_feet_and_cannot_stand_under_low_ceiling() {
        // Ceiling 50 units above the floor: fits ducked (36) but not standing (72).
        let w = floor().with([100.0, -512.0, 50.0], [512.0, 512.0, 100.0]);
        let mut p = standing(&w);
        let duck = UserCmd { buttons: buttons::DUCK, ..Default::default() };
        run(&w, &mut p, duck, 4);
        assert!(p.ducked && (p.origin.z - 18.0).abs() < 0.1, "feet stay on floor: {}", p.origin.z);
        run(&w, &mut p, UserCmd { forward: 1.0, ..duck }, 192);
        assert!(p.origin.x > 150.0, "crawled under: {}", p.origin.x);
        run(&w, &mut p, UserCmd::default(), 8);
        assert!(p.ducked, "no room to stand");
    }
}
