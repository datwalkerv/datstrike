//! Weapon state machine, spread/recoil, hitscan against BSP + studio hitboxes, and damage.
//! Runs on the fixed simulation tick and is deterministic for a given input and seed, so the
//! server (authority) and the client (prediction) compute the same shots.

use crate::trace::{Collide, Hull};
use crate::weapons::{Accuracy, Combat, Kick, Recoil, Secondary, WeaponDef};
use formats::mdl::Hitbox;
use glam::{Mat4, Vec2, Vec3};

pub const MAX_HEALTH: f32 = 100.0;

/// Studio hitgroups.
pub mod group {
    pub const HEAD: i32 = 1;
    pub const STOMACH: i32 = 3;
    pub const LEFT_LEG: i32 = 6;
    pub const RIGHT_LEG: i32 = 7;
    /// CS 1.6 tactical-shield box on the left hand: only solid when a shield is carried (never, here).
    pub const SHIELD: i32 = 8;
}

/// CS 1.6 damage multipliers per hitgroup (armor is out of scope).
pub fn group_multiplier(g: i32) -> f32 {
    match g {
        group::HEAD => 4.0,
        group::STOMACH => 1.25,
        group::LEFT_LEG | group::RIGHT_LEG => 0.75,
        _ => 1.0,
    }
}

pub fn hit_damage(c: &Combat, distance: f32, group: i32) -> f32 {
    c.damage * c.range_modifier.powf(distance / 500.0) * group_multiplier(group)
}

/// GoldSrc fall damage (safe up to 580 u/s, fatal from ~935 u/s), with CS's 1.25 factor.
pub fn fall_damage(speed: f32) -> f32 {
    const SAFE: f32 = 580.0;
    const FATAL: f32 = 1024.0;
    if speed <= SAFE {
        0.0
    } else {
        (speed - SAFE) * (100.0 / (FATAL - SAFE)) * 1.25
    }
}

/// Deterministic uniform 0..1 from a seed and a stream index (shared by client and server).
pub fn shared_random(seed: u32, n: u32) -> f32 {
    let mut x = seed.wrapping_mul(0x9E37_79B9) ^ n.wrapping_mul(0x85EB_CA6B);
    x ^= x >> 16;
    x = x.wrapping_mul(0x7FEB_352D);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846C_A68B);
    x ^= x >> 16;
    (x >> 8) as f32 / (1u32 << 24) as f32
}

/// Forward, right, up for view angles in degrees (GoldSrc: positive pitch looks down).
pub fn angle_vectors(pitch: f32, yaw: f32) -> (Vec3, Vec3, Vec3) {
    let (sp, cp) = pitch.to_radians().sin_cos();
    let (sy, cy) = yaw.to_radians().sin_cos();
    let fwd = Vec3::new(cp * cy, cp * sy, -sp);
    let right = Vec3::new(sy, -cy, 0.0);
    (fwd, right, right.cross(fwd))
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WeaponState {
    pub clip: u32,
    pub reserve: u32,
    /// Shots in the current spray (drives spray accuracy and kick).
    pub shots: u32,
    pub(crate) reload_done: Option<f64>,
    pub(crate) decrease_at: f64,
    pub(crate) spraying: bool,
    /// Pistol accuracy model state (spray accuracy is derived from `shots`).
    pub(crate) accuracy: f32,
    pub(crate) last_fire: f64,
    pub(crate) kick_right: bool,
    /// Secondary mode is on (a silencer is attached).
    pub alt: bool,
}

impl WeaponState {
    pub fn new(c: &Combat) -> WeaponState {
        let mut w = WeaponState { clip: c.clip.unwrap_or(0), reserve: c.reserve, ..Default::default() };
        w.reset_accuracy(c);
        w
    }

    fn reset_accuracy(&mut self, c: &Combat) {
        self.shots = 0;
        self.last_fire = 0.0;
        self.accuracy = if let Accuracy::Pistol { max, .. } = c.accuracy { max } else { 1.0 };
    }

    pub fn reloading(&self) -> bool {
        self.reload_done.is_some()
    }
}

/// What the movement state contributes to spread and kick.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stance {
    pub on_ground: bool,
    pub ducked: bool,
    pub speed: f32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct WeaponInput {
    pub attack: bool,
    /// Right click: the weapon's secondary (silencer toggle or alternate attack).
    pub attack2: bool,
    pub reload: bool,
    pub stance: Stance,
    pub eye: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    /// Per-tick seed both sides agree on (the tick number).
    pub seed: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WeaponEvent {
    /// `alt`: fired in the secondary mode (silenced, or the alternate attack); see `WeaponDef::mode`.
    Fire { weapon: usize, origin: Vec3, dir: Vec3, alt: bool },
    /// The silencer was attached (`on`) or detached.
    Silencer { weapon: usize, on: bool },
    Empty { weapon: usize },
    Reload { weapon: usize },
    Deploy { weapon: usize },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Loadout {
    pub weapons: Vec<WeaponState>,
    pub current: usize,
    /// View punch in degrees (x pitch, y yaw); added to the view and to the firing direction.
    pub punch: Vec2,
    pub(crate) next_attack: f64,
    pub(crate) prev_attack: bool,
    pub(crate) prev_attack2: bool,
}

impl Loadout {
    pub fn new(defs: &[WeaponDef]) -> Loadout {
        Loadout { weapons: defs.iter().map(|d| WeaponState::new(&d.combat)).collect(), current: 0, punch: Vec2::ZERO, next_attack: 0.0, prev_attack: false, prev_attack2: false }
    }

    /// The numbers of weapon `i` in its current mode (silenced or not).
    pub fn combat<'a>(&self, defs: &'a [WeaponDef], i: usize) -> &'a Combat {
        defs[i].mode(self.weapons[i].alt).combat
    }

    pub fn max_speed(&self, defs: &[WeaponDef]) -> f32 {
        self.combat(defs, self.current).max_speed
    }

    /// Switch weapons; an unfinished reload is cancelled (CS behaviour).
    pub fn select(&mut self, defs: &[WeaponDef], i: usize, t: f64, events: &mut Vec<WeaponEvent>) {
        if i >= self.weapons.len() || i == self.current {
            return;
        }
        if let Some(old) = self.weapons.get_mut(self.current) {
            old.reload_done = None;
            old.shots = 0;
        }
        self.current = i;
        self.weapons[i].reset_accuracy(&defs[i].combat);
        self.next_attack = t + defs[i].combat.deploy_time as f64;
        events.push(WeaponEvent::Deploy { weapon: i });
    }

    /// Spread for the next shot of the current weapon (also drives the HUD crosshair).
    pub fn spread(&self, defs: &[WeaponDef], stance: Stance) -> f32 {
        spread(self.combat(defs, self.current), &self.weapons[self.current], stance)
    }
}

fn spread(c: &Combat, w: &WeaponState, stance: Stance) -> f32 {
    {
        let s = &c.spread;
        let pair = if !stance.on_ground {
            s.air
        } else if stance.speed > s.moving_speed {
            s.moving
        } else if stance.ducked {
            s.ducked
        } else {
            s.standing
        };
        let f = match c.accuracy {
            Accuracy::None => 1.0,
            // CS: accuracy = shots^3 / divisor + offset (integer division), from the shots already in the spray.
            Accuracy::Spray { divisor, offset, max, start } => {
                if w.shots == 0 {
                    start
                } else {
                    ((w.shots.pow(3) as f32 / divisor).floor() + offset).min(max)
                }
            }
            Accuracy::Pistol { .. } => 1.0 - w.accuracy,
        };
        pair[0] + pair[1] * f
    }
}

impl Loadout {
    /// One simulation tick at time `t` (seconds), `dt` long.
    pub fn tick(&mut self, defs: &[WeaponDef], inp: &WeaponInput, t: f64, dt: f32, events: &mut Vec<WeaponEvent>) {
        // GoldSrc PM_DropPunchAngle.
        let len = self.punch.length();
        self.punch = self.punch.normalize_or_zero() * (len - (10.0 + len * 0.5) * dt).max(0.0);

        let fresh = inp.attack && !self.prev_attack;
        self.prev_attack = inp.attack;
        let fresh2 = inp.attack2 && !self.prev_attack2;
        self.prev_attack2 = inp.attack2;
        let i = self.current;
        let c = self.combat(defs, i);
        let w = &mut self.weapons[i];

        if let (Some(done), Some(size)) = (w.reload_done, c.clip) {
            if t >= done {
                let n = (size - w.clip).min(w.reserve);
                w.clip += n;
                w.reserve -= n;
                w.reload_done = None;
            }
        }
        // CS: when the trigger is released, the spray count winds down (after a short delay).
        if !inp.attack {
            if w.spraying {
                w.spraying = false;
                w.shots = w.shots.min(15);
                w.decrease_at = t + 0.4;
            }
            if w.shots > 0 && t > w.decrease_at {
                w.decrease_at = t + 0.0225;
                w.shots -= 1;
            }
        }
        if w.reloading() || t < self.next_attack {
            return;
        }
        let can_reload = c.clip.is_some_and(|size| w.clip < size) && w.reserve > 0;
        if inp.reload && can_reload {
            w.reload_done = Some(t + c.reload_time as f64);
            w.shots = 0;
            events.push(WeaponEvent::Reload { weapon: i });
            return;
        }
        // Semi-automatic (CS m_iShotsFired): one shot per trigger pull, fired as soon as the weapon is
        // ready, so a press during the cycle time is not lost.
        if inp.attack && (c.automatic || !w.spraying) {
            if c.clip.is_some() && w.clip == 0 {
                if fresh {
                    events.push(WeaponEvent::Empty { weapon: i });
                    self.next_attack = t + 0.2;
                }
            } else {
                self.fire(defs, inp, t, dt, false, events);
                return;
            }
        }
        if inp.attack2 {
            match &defs[i].secondary {
                Some(Secondary::Silencer { toggle_time, .. }) if fresh2 => {
                    w.alt = !w.alt;
                    w.shots = 0;
                    self.next_attack = t + *toggle_time as f64;
                    events.push(WeaponEvent::Silencer { weapon: i, on: w.alt });
                    return;
                }
                Some(Secondary::Attack { combat, .. }) if combat.automatic || fresh2 => {
                    self.fire(defs, inp, t, dt, true, events);
                    return;
                }
                _ => {}
            }
        }
        // Auto-reload once the magazine is empty and the weapon is ready.
        let w = &mut self.weapons[i];
        if c.clip.is_some() && w.clip == 0 && w.reserve > 0 {
            w.reload_done = Some(t + c.reload_time as f64);
            w.shots = 0;
            events.push(WeaponEvent::Reload { weapon: i });
        }
    }

    /// Fire the current weapon; `attack2`: the secondary attack (otherwise the active mode).
    fn fire(&mut self, defs: &[WeaponDef], inp: &WeaponInput, t: f64, dt: f32, attack2: bool, events: &mut Vec<WeaponEvent>) {
        let i = self.current;
        let alt = attack2 || self.weapons[i].alt;
        let c = defs[i].mode(alt).combat;
        let spread = spread(c, &self.weapons[i], inp.stance);
        let (fwd, right, up) = angle_vectors(inp.pitch + self.punch.x, inp.yaw + self.punch.y);
        let r = |n| shared_random(inp.seed, n) - 0.5;
        let (x, y) = (r(0) + r(1), r(2) + r(3));
        let dir = (fwd + right * (x * spread) + up * (y * spread)).normalize();
        events.push(WeaponEvent::Fire { weapon: i, origin: inp.eye, dir, alt });

        let w = &mut self.weapons[i];
        if c.clip.is_some() {
            w.clip -= 1;
        }
        w.shots += 1;
        w.spraying = true;
        if let Accuracy::Pistol { window, penalty, min, max } = c.accuracy {
            if w.last_fire > 0.0 {
                w.accuracy = (w.accuracy - (window - (t - w.last_fire) as f32) * penalty).clamp(min, max);
            }
        }
        w.last_fire = t;
        // Carry the remainder so the average fire rate matches `cycle_time` despite 64 Hz ticks.
        self.next_attack = self.next_attack.max(t - dt as f64) + c.cycle_time as f64;

        match c.recoil {
            Recoil::None => {}
            Recoil::Punch { pitch } => self.punch.x -= pitch,
            Recoil::Kick { air, moving, ducked, standing } => {
                let s = inp.stance;
                let k = if !s.on_ground {
                    air
                } else if s.speed > c.spread.moving_speed {
                    moving
                } else if s.ducked {
                    ducked
                } else {
                    standing
                };
                // RANDOM_LONG(0, direction_change) == 0
                let flip = (shared_random(inp.seed, 4) * (k[6] + 1.0)) as u32 == 0;
                kick(&mut self.punch, &mut self.weapons[i], &k, flip);
            }
        }
    }
}

/// GoldSrc/CS `KickBack`.
fn kick(punch: &mut Vec2, w: &mut WeaponState, k: &Kick, flip: bool) {
    let shots = w.shots as f32;
    let (front, side) = if w.shots == 1 { (k[0], k[1]) } else { (shots * k[2] + k[0], shots * k[3] + k[1]) };
    punch.x = (punch.x - front).max(-k[4]);
    punch.y = if w.kick_right { (punch.y + side).min(k[5]) } else { (punch.y - side).max(-k[5]) };
    if flip {
        w.kick_right = !w.kick_right;
    }
}

/// A shootable player: its model's hitboxes posed by its current bone matrices.
pub struct Target<'a> {
    pub id: usize,
    pub hitboxes: &'a [Hitbox],
    pub bones: &'a [Mat4],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    pub distance: f32,
    pub point: Vec3,
    /// (target id, hitgroup) when a player was hit before the world.
    pub target: Option<(usize, i32)>,
    /// True if the ray stopped on world geometry within range.
    pub world: bool,
}

/// Ray distance to an oriented box given by a rigid bone matrix and local bounds.
fn ray_box(bone: &Mat4, mins: Vec3, maxs: Vec3, origin: Vec3, dir: Vec3) -> Option<f32> {
    let inv = bone.inverse();
    let o = inv.transform_point3(origin);
    let d = inv.transform_vector3(dir);
    let (mut lo, mut hi) = (0.0f32, f32::MAX);
    for a in 0..3 {
        if d[a].abs() < 1e-8 {
            if o[a] < mins[a] || o[a] > maxs[a] {
                return None;
            }
        } else {
            let (t0, t1) = ((mins[a] - o[a]) / d[a], (maxs[a] - o[a]) / d[a]);
            lo = lo.max(t0.min(t1));
            hi = hi.min(t0.max(t1));
            if lo > hi {
                return None;
            }
        }
    }
    Some(lo)
}

/// Trace a bullet: the world first, then every target's hitboxes up to the world impact.
pub fn hitscan<'a>(world: &dyn Collide, targets: impl IntoIterator<Item = Target<'a>>, origin: Vec3, dir: Vec3, range: f32) -> Hit {
    let tr = world.trace(origin, origin + dir * range, Hull::Point);
    let mut best = Hit { distance: tr.fraction * range, point: tr.end, target: None, world: tr.fraction < 1.0 };
    for t in targets {
        for hb in t.hitboxes.iter().filter(|hb| hb.group != group::SHIELD) {
            let Some(bone) = t.bones.get(hb.bone as usize) else { continue };
            if let Some(d) = ray_box(bone, Vec3::from(hb.mins), Vec3::from(hb.maxs), origin, dir) {
                if d < best.distance {
                    best = Hit { distance: d, point: origin + dir * d, target: Some((t.id, hb.group)), world: false };
                }
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boxworld::BoxWorld;
    use crate::weapons::WeaponDefs;

    const DT: f32 = 1.0 / 64.0;

    fn defs() -> Vec<WeaponDef> {
        WeaponDefs::from_json(include_str!("../../../data/weapons.json")).unwrap().weapons
    }

    fn idx(d: &[WeaponDef], id: &str) -> usize {
        d.iter().position(|w| w.id == id).unwrap()
    }

    fn standing() -> Stance {
        Stance { on_ground: true, ducked: false, speed: 0.0 }
    }

    /// Run `ticks` with the given trigger; return all events.
    fn run(l: &mut Loadout, d: &[WeaponDef], t0: u32, ticks: u32, attack: impl Fn(u32) -> bool, reload: bool) -> Vec<WeaponEvent> {
        let mut ev = Vec::new();
        for k in t0..t0 + ticks {
            let inp = WeaponInput { attack: attack(k), reload, stance: standing(), seed: k, ..Default::default() };
            l.tick(d, &inp, k as f64 * DT as f64, DT, &mut ev);
        }
        ev
    }

    fn fires(ev: &[WeaponEvent]) -> usize {
        ev.iter().filter(|e| matches!(e, WeaponEvent::Fire { .. })).count()
    }

    #[test]
    fn automatic_rate_matches_cycle_time_and_spends_ammo() {
        let d = defs();
        let mut l = Loadout::new(&d);
        l.current = idx(&d, "ak47");
        // 0.0955 s cycle: shots at 0, 0.0955, ... -> 11 within the first second.
        let ev = run(&mut l, &d, 0, 64, |_| true, false);
        assert_eq!(fires(&ev), 11);
        assert_eq!(l.weapons[l.current].clip, 19);
    }

    #[test]
    fn semi_automatic_needs_a_fresh_press() {
        let d = defs();
        let mut l = Loadout::new(&d);
        l.current = idx(&d, "glock18");
        assert_eq!(fires(&run(&mut l, &d, 0, 128, |_| true, false)), 1);
        // Release, then press every 16 ticks (0.25 s > 0.2 s cycle): one shot per press.
        assert_eq!(fires(&run(&mut l, &d, 128, 128, |k| k % 16 >= 8, false)), 8);
    }

    #[test]
    fn semi_automatic_press_during_cycle_fires_when_ready() {
        let d = defs();
        let mut l = Loadout::new(&d);
        l.current = idx(&d, "glock18");
        // Shoot at tick 0, release, press again at tick 4 (0.06 s, inside the 0.2 s cycle) and hold.
        let ev = run(&mut l, &d, 0, 32, |k| !(2..4).contains(&k), false);
        assert_eq!(fires(&ev), 2);
    }

    #[test]
    fn empty_magazine_clicks_then_auto_reloads() {
        let d = defs();
        let mut l = Loadout::new(&d);
        let g = idx(&d, "glock18");
        l.current = g;
        l.weapons[g].clip = 1;
        let ev = run(&mut l, &d, 0, 8, |k| k == 0, false);
        assert_eq!(fires(&ev), 1);
        // Ready again after 0.2 s: the empty magazine starts a reload on its own.
        let ev = run(&mut l, &d, 8, 20, |_| false, false);
        assert!(ev.contains(&WeaponEvent::Reload { weapon: g }));
        assert!(l.weapons[g].reloading());
        run(&mut l, &d, 28, (2.2 * 64.0) as u32 + 2, |_| false, false);
        assert_eq!((l.weapons[g].clip, l.weapons[g].reserve), (20, 100));

        // No reserve: trigger only clicks.
        l.weapons[g] = WeaponState { clip: 0, reserve: 0, ..l.weapons[g] };
        let ev = run(&mut l, &d, 400, 4, |k| k == 400, false);
        assert_eq!(ev, vec![WeaponEvent::Empty { weapon: g }]);
    }

    #[test]
    fn manual_reload_only_when_useful_and_switch_cancels_it() {
        let d = defs();
        let mut l = Loadout::new(&d);
        let ak = idx(&d, "ak47");
        l.current = ak;
        assert!(run(&mut l, &d, 0, 4, |_| false, true).is_empty(), "full magazine: no reload");
        l.weapons[ak].clip = 10;
        assert_eq!(run(&mut l, &d, 4, 4, |_| false, true), vec![WeaponEvent::Reload { weapon: ak }]);
        let mut ev = Vec::new();
        l.select(&d, idx(&d, "knife"), 0.2, &mut ev);
        assert!(!l.weapons[ak].reloading());
        assert_eq!(l.weapons[ak].clip, 10, "cancelled reload adds nothing");
    }

    #[test]
    fn spray_kicks_up_to_the_cap_and_recovers() {
        let d = defs();
        let mut l = Loadout::new(&d);
        l.current = idx(&d, "ak47");
        run(&mut l, &d, 0, 64, |_| true, false);
        let cap = match d[l.current].combat.recoil {
            Recoil::Kick { standing, .. } => standing[4],
            _ => unreachable!(),
        };
        assert!(l.punch.x < -3.0 && l.punch.x >= -cap, "punch {:?}", l.punch);
        run(&mut l, &d, 64, 128, |_| false, false);
        assert_eq!(l.punch, Vec2::ZERO);
        assert_eq!(l.weapons[l.current].shots, 0, "spray count winds down");
    }

    #[test]
    fn spray_and_movement_widen_spread() {
        let d = defs();
        let mut l = Loadout::new(&d);
        l.current = idx(&d, "ak47");
        let first = l.spread(&d, standing());
        assert!(first > 0.0);
        run(&mut l, &d, 0, 40, |_| true, false);
        assert!(l.spread(&d, standing()) > first * 3.0);
        run(&mut l, &d, 40, 128, |_| false, false);
        assert_eq!(l.spread(&d, standing()), first, "accuracy recovers after the spray");
        assert!(l.spread(&d, Stance { on_ground: false, ..standing() }) > l.spread(&d, Stance { speed: 250.0, ..standing() }));
    }

    #[test]
    fn pistol_spam_loses_accuracy_and_slow_fire_keeps_it() {
        let d = defs();
        let mut l = Loadout::new(&d);
        l.current = idx(&d, "glock18");
        let best = l.spread(&d, standing());
        assert!((best - 0.1 * (1.0 - 0.9)).abs() < 1e-6, "starts at max accuracy: {best}");
        run(&mut l, &d, 0, 128, |k| k % 14 < 7, false); // ~4.6 shots/s, faster than the 0.325 s window
        assert!(l.spread(&d, standing()) > best * 2.0);
        run(&mut l, &d, 128, 256, |k| k % 64 < 7, false); // 1 shot/s
        assert!((l.spread(&d, standing()) - best).abs() < 1e-6);
    }

    #[test]
    fn shots_are_deterministic_per_seed() {
        let d = defs();
        let go = || {
            let mut l = Loadout::new(&d);
            l.current = idx(&d, "ak47");
            run(&mut l, &d, 0, 64, |_| true, false)
        };
        assert_eq!(go(), go());
    }

    /// Like `run`, with right click held on the ticks `attack2` returns true.
    fn run2(l: &mut Loadout, d: &[WeaponDef], t0: u32, ticks: u32, attack2: impl Fn(u32) -> bool) -> Vec<WeaponEvent> {
        let mut ev = Vec::new();
        for k in t0..t0 + ticks {
            let inp = WeaponInput { attack2: attack2(k), stance: standing(), seed: k, ..Default::default() };
            l.tick(d, &inp, k as f64 * DT as f64, DT, &mut ev);
        }
        ev
    }

    #[test]
    fn silencer_toggles_on_a_fresh_press_and_changes_the_numbers() {
        let d = defs();
        let mut l = Loadout::new(&d);
        let m4 = idx(&d, "m4a1");
        l.current = m4;
        assert_eq!(l.combat(&d, m4).damage, 32.0, "spawns unsilenced");
        // Held for 3 s: one toggle only.
        let ev = run2(&mut l, &d, 0, 192, |_| true);
        assert_eq!(ev, vec![WeaponEvent::Silencer { weapon: m4, on: true }]);
        assert!(l.weapons[m4].alt);
        let c = l.combat(&d, m4);
        assert_eq!((c.damage, c.range_modifier), (33.0, 0.95));
        // Release, toggle again at tick 200, then the 2 s attach time blocks firing.
        run2(&mut l, &d, 192, 8, |_| false);
        let ev = run2(&mut l, &d, 200, 1, |_| true);
        assert_eq!(ev, vec![WeaponEvent::Silencer { weapon: m4, on: false }]);
        assert_eq!(fires(&run(&mut l, &d, 201, 127, |_| true, false)), 0, "busy for 2 s");
        let ev = run(&mut l, &d, 328, 2, |_| true, false);
        assert!(matches!(ev[..], [WeaponEvent::Fire { alt: false, .. }]), "{ev:?}");
        assert_eq!(l.weapons[m4].clip, 29, "ammo is shared across modes");
        // Silenced shots say so (for sounds and animations).
        run2(&mut l, &d, 400, 1, |_| true);
        run(&mut l, &d, 401, 200, |_| false, false);
        assert!(run(&mut l, &d, 601, 1, |_| true, false).iter().any(|e| matches!(e, WeaponEvent::Fire { alt: true, .. })));
        // The AK has no secondary: right click does nothing.
        l.current = idx(&d, "ak47");
        assert!(run2(&mut l, &d, 700, 64, |_| true).is_empty());
    }

    #[test]
    fn knife_stab_is_a_slower_stronger_secondary_attack() {
        let d = defs();
        let mut l = Loadout::new(&d);
        let k = idx(&d, "knife");
        l.current = k;
        // Held for 3 s: not automatic, one stab.
        let ev = run2(&mut l, &d, 0, 192, |_| true);
        assert!(matches!(ev[..], [WeaponEvent::Fire { alt: true, .. }]), "{ev:?}");
        // Pressed every 8 ticks for 3 s: one stab per 1.1 s cycle.
        let ev = run2(&mut l, &d, 192, 192, |t| t % 8 < 4);
        assert_eq!(fires(&ev), 3);
        let stab = d[k].mode(true).combat;
        assert_eq!((stab.damage, stab.range, stab.backstab), (65.0, 32.0, Some(3.0)));
        // Left click still slashes, for 15.
        let ev = run(&mut l, &d, 500, 1, |_| true, false);
        assert!(matches!(ev[..], [WeaponEvent::Fire { alt: false, .. }]), "{ev:?}");
        assert_eq!(l.combat(&d, k).damage, 15.0);
    }

    #[test]
    fn damage_falloff_and_hitgroups() {
        let d = defs();
        let ak = &d[idx(&d, "ak47")].combat;
        assert_eq!(hit_damage(ak, 0.0, group::HEAD), 144.0);
        assert!((hit_damage(ak, 500.0, 2) - 36.0 * 0.98).abs() < 1e-4);
        assert_eq!(hit_damage(ak, 0.0, group::LEFT_LEG), 27.0);
        assert_eq!(fall_damage(500.0), 0.0);
        assert!(fall_damage(1024.0) >= 100.0);
    }

    #[test]
    fn hitscan_hits_boxes_in_front_of_walls_only() {
        let world = BoxWorld::default().with([200.0, -100.0, -100.0], [210.0, 100.0, 100.0]);
        let hb = |group, mins: [f32; 3], maxs| Hitbox { bone: 0, group, mins, maxs };
        let shield = hb(group::SHIELD, [-60.0, -60.0, -60.0], [-20.0, 60.0, 60.0]);
        let boxes = [hb(2, [-8.0, -8.0, -8.0], [8.0, 8.0, 8.0]), hb(1, [-4.0, -4.0, 10.0], [4.0, 4.0, 18.0]), shield];
        let near = [Mat4::from_translation(Vec3::new(100.0, 0.0, 0.0))];
        let far = [Mat4::from_translation(Vec3::new(300.0, 0.0, 0.0))];
        let targets = || [Target { id: 7, hitboxes: &boxes, bones: &near }, Target { id: 8, hitboxes: &boxes, bones: &far }];

        let h = hitscan(&world, targets(), Vec3::ZERO, Vec3::X, 8192.0);
        assert_eq!(h.target, Some((7, 2)), "the shield box in front is ignored");
        assert!((h.distance - 92.0).abs() < 1e-3);
        let head = hitscan(&world, targets(), Vec3::new(0.0, 0.0, 14.0), Vec3::X, 8192.0);
        assert_eq!(head.target, Some((7, 1)));
        let miss = hitscan(&world, targets(), Vec3::new(0.0, 0.0, 50.0), Vec3::X, 8192.0);
        assert_eq!((miss.target, miss.world), (None, true), "the far target is behind the wall");
        let short = hitscan(&world, targets(), Vec3::ZERO, Vec3::X, 48.0);
        assert_eq!((short.target, short.world), (None, false), "out of knife range");
    }
}
