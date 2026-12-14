//! Weapon state machine, spread/recoil, hitscan against BSP + studio hitboxes, and damage.
//! Runs on the fixed simulation tick and is deterministic for a given input and seed, so the
//! server (authority) and the client (prediction) compute the same shots.

use crate::trace::{Collide, Hull};
pub use crate::weapons::Stance;
use crate::weapons::{C4_ARMING_TIME, SHIELD_UP_MAX_SPEED, slot, tier, Accuracy, Combat, Kick, Recoil, Secondary, WeaponDef};
use formats::mdl::Hitbox;
use glam::{Mat4, Vec2, Vec3};

pub const MAX_HEALTH: f32 = 100.0;

/// Studio hitgroups.
pub mod group {
    pub const GENERIC: i32 = 0;
    pub const HEAD: i32 = 1;
    pub const STOMACH: i32 = 3;
    pub const LEFT_LEG: i32 = 6;
    pub const RIGHT_LEG: i32 = 7;
    /// CS 1.6 tactical-shield box on the left hand: only solid when a shield is carried (never, here).
    pub const SHIELD: i32 = 8;
}

/// CS 1.6 damage multipliers per hitgroup (armor is applied after, `Actor::armored`).
pub fn group_multiplier(g: i32) -> f32 {
    match g {
        group::HEAD => 4.0,
        group::STOMACH => 1.25,
        group::LEFT_LEG | group::RIGHT_LEG => 0.75,
        _ => 1.0,
    }
}

pub fn hit_damage(c: &Combat, distance: f32, group: i32) -> f32 {
    let base = if c.linear_falloff {
        // CS buckshot: int((1 - fraction) * damage), fraction of the trace length.
        (c.damage * (1.0 - distance / c.range).max(0.0)).floor()
    } else {
        c.damage * c.range_modifier.powf(distance / 500.0)
    };
    base * group_multiplier(group)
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

/// Shotgun reload stages (CS `m_fInSpecialReload`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShellStage {
    #[default]
    None,
    /// The gun moves to the side (`start_reload`).
    Start,
    /// One shell going in.
    Insert,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WeaponState {
    pub clip: u32,
    /// Shots in the current spray (drives spray accuracy and kick).
    pub shots: u32,
    /// When the magazine reload (or the current shotgun stage) ends.
    pub(crate) reload_done: Option<f64>,
    pub(crate) shell: ShellStage,
    pub(crate) decrease_at: f64,
    pub(crate) spraying: bool,
    /// Pistol and auto-sniper accuracy state (spray accuracy is derived from `shots`).
    pub(crate) accuracy: f32,
    pub(crate) last_fire: f64,
    pub(crate) kick_right: bool,
    /// Secondary mode is on (silencer attached, burst fire).
    pub alt: bool,
    /// Zoom level: 0 unzoomed, else the `fov` entry `zoom - 1`.
    pub zoom: u8,
    /// AWP/Scout: the zoom level to return to once the bolt is back.
    pub(crate) resume_zoom: u8,
    /// Dual Elites: the next shot comes from the `shoot_alt` (left) gun.
    pub(crate) left: bool,
    /// Burst shots still to come, when the next is due, and their spread.
    pub(crate) burst_left: u8,
    pub(crate) burst_at: f64,
    pub(crate) burst_spread: f32,
    pub(crate) burst_interval: f32,
    /// Grenades (CS `m_flStartThrow`, `m_flReleaseThrow`, `m_flTimeWeaponIdle`): the pin is
    /// out; one was just thrown; the next idle step.
    pub(crate) pin: bool,
    pub(crate) thrown: bool,
    pub(crate) idle_at: f64,
    /// The C4 (CS `m_fArmedTime`, `m_bBombPlacedAnimation`): planted at this time; the hand has
    /// gone down to place it.
    pub(crate) armed_at: Option<f64>,
    pub(crate) placing: bool,
}

impl WeaponState {
    /// A freshly picked-up weapon: a full magazine.
    pub fn new(c: &Combat) -> WeaponState {
        let mut w = WeaponState { clip: c.clip.unwrap_or(0), ..Default::default() };
        w.reset_accuracy(c);
        w
    }

    fn reset_accuracy(&mut self, c: &Combat) {
        self.shots = 0;
        self.last_fire = 0.0;
        self.accuracy = match c.accuracy {
            Accuracy::Pistol { max, .. } | Accuracy::Sniper { max, .. } => max,
            _ => 1.0,
        };
    }

    pub fn reloading(&self) -> bool {
        self.reload_done.is_some()
    }

    fn stop_throw(&mut self) {
        (self.pin, self.thrown, self.idle_at) = (false, false, 0.0);
        self.armed_at = None;
    }

    fn stop_reload(&mut self) {
        self.reload_done = None;
        self.shell = ShellStage::None;
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct WeaponInput {
    pub attack: bool,
    /// Right click: the weapon's secondary (silencer, burst, zoom or alternate attack).
    pub attack2: bool,
    pub reload: bool,
    pub stance: Stance,
    pub eye: Vec3,
    /// The player's velocity (a grenade inherits it).
    pub velocity: Vec3,
    /// The player touches a bomb site (the C4 can be planted).
    pub bomb_zone: bool,
    pub yaw: f32,
    pub pitch: f32,
    /// Per-tick seed both sides agree on (the tick number).
    pub seed: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WeaponEvent {
    /// One bullet. `alt`: fired in the secondary mode (silenced, burst, or the alternate attack);
    /// see `WeaponDef::mode`. `pellet`: shotgun pellets after the first are 1.. (no sound or
    /// animation of their own). `left`: Dual Elites' left gun. `last`: it emptied the magazine.
    Fire { weapon: usize, origin: Vec3, dir: Vec3, alt: bool, pellet: u8, left: bool, last: bool },
    /// The silencer was attached (`on`) or detached.
    Silencer { weapon: usize, on: bool },
    /// Burst fire switched on or off.
    Burst { weapon: usize, on: bool },
    /// The zoom level changed (0: unzoomed).
    Zoom { weapon: usize, level: u8 },
    Empty { weapon: usize },
    /// A magazine reload, or the start of a shotgun reload.
    Reload { weapon: usize },
    /// A shotgun shell goes in.
    Insert { weapon: usize },
    /// The shotgun reload is over (the pump).
    ReloadEnd { weapon: usize },
    Deploy { weapon: usize },
    /// A grenade's pin is pulled.
    PullPin { weapon: usize },
    /// The tactical shield was raised (`up`) or lowered.
    Shield { weapon: usize, up: bool },
    /// A grenade leaves the hand from `origin` at `velocity`.
    Throw { weapon: usize, origin: Vec3, velocity: Vec3 },
    /// The C4: arming starts (3 s, the player stands still).
    Arm { weapon: usize },
    /// The hand goes down to place it (the last 0.75 s).
    ArmPlace { weapon: usize },
    /// Arming stopped before the end; `placing`: the hand was down; `notice`: CS says why.
    ArmCancel { weapon: usize, placing: bool, notice: Option<&'static str> },
    /// The bomb is planted where the player stands.
    Plant { weapon: usize },
    /// A centre message CS prints for the weapon (planting outside a site or in the air).
    Notice { text: &'static str },
}

/// cstrike_english.txt `#C4_Plant_At_Bomb_Spot`, `#C4_Plant_Must_Be_On_Ground`, `#C4_Arming_Cancelled`.
pub const PLANT_AT_SITE: &str = "C4 must be planted at a bomb site!";
pub const PLANT_ON_GROUND: &str = "You must be standing on\nthe ground to plant the C4!";
pub const ARMING_CANCELLED: &str = "Arming Sequence Canceled.\nC4 can only be placed at a Bomb Target.";

/// The weapons a player carries. `weapons` has one state per definition; only those in `owned`
/// are carried. Reserve ammo is per ammo type, shared between weapons (CS `m_rgAmmo`).
#[derive(Clone, Debug, PartialEq)]
pub struct Loadout {
    pub weapons: Vec<WeaponState>,
    /// Bit `i`: definition `i` is carried.
    pub owned: u32,
    /// Reserve ammo per ammo type (`WeaponDefs::ammo`).
    pub ammo: Vec<u32>,
    pub current: usize,
    /// The previously held weapon (CS `lastinv`).
    pub last: usize,
    /// View punch in degrees (x pitch, y yaw); added to the view and to the firing direction.
    pub punch: Vec2,
    pub(crate) next_attack: f64,
    pub(crate) next_attack2: f64,
    pub(crate) prev_attack: bool,
    pub(crate) prev_attack2: bool,
    /// The tactical shield is carried (CS `m_bOwnsShield`) and raised (`m_bShieldDrawn`).
    pub shield: bool,
    pub shield_up: bool,
}

/// Ammo types referenced by `defs` (the pool count).
fn ammo_types(defs: &[WeaponDef]) -> usize {
    defs.iter().filter_map(|d| d.ammo_index).max().map_or(0, |m| m + 1)
}

impl Loadout {
    /// Carrying nothing.
    pub fn empty(defs: &[WeaponDef]) -> Loadout {
        Loadout {
            weapons: vec![WeaponState::default(); defs.len()],
            owned: 0,
            ammo: vec![0; ammo_types(defs)],
            current: 0,
            last: 0,
            punch: Vec2::ZERO,
            next_attack: 0.0,
            next_attack2: 0.0,
            prev_attack: false,
            prev_attack2: false,
            shield: false,
            shield_up: false,
        }
    }

    /// Carrying every gun and the knife with full ammo (offline practice and tests).
    pub fn full(defs: &[WeaponDef]) -> Loadout {
        let mut l = Loadout::empty(defs);
        for (i, d) in defs.iter().enumerate() {
            if matches!(d.slot, slot::PRIMARY | slot::PISTOL | slot::KNIFE) {
                l.owned |= 1 << i;
                l.weapons[i] = WeaponState::new(&d.combat);
            }
            if let Some(a) = d.ammo_index {
                l.ammo[a] = d.ammo_max;
            }
        }
        l.current = l.best(defs).unwrap_or(0);
        l
    }

    pub fn owns(&self, i: usize) -> bool {
        i < 32 && self.owned & (1 << i) != 0
    }

    /// The carried weapon in `slot`, if any (slots 1-3 and 5 hold one).
    pub fn in_slot(&self, defs: &[WeaponDef], slot: u8) -> Option<usize> {
        (0..defs.len()).find(|&i| self.owns(i) && defs[i].slot == slot)
    }

    /// The best carried weapon: primary, then pistol, then knife, then the rest (CS `GetBestWeapon`).
    pub fn best(&self, defs: &[WeaponDef]) -> Option<usize> {
        [slot::PRIMARY, slot::PISTOL, slot::KNIFE, slot::GRENADE, slot::C4].into_iter().find_map(|s| self.in_slot(defs, s))
    }

    /// Key `slot` (1-5) pressed: the weapon to switch to. Pressing a slot again cycles through
    /// what it holds (grenades), in definition order.
    pub fn slot_pick(&self, defs: &[WeaponDef], slot: u8) -> Option<usize> {
        let in_slot: Vec<usize> = (0..defs.len()).filter(|&i| self.owns(i) && defs[i].slot == slot).collect();
        match in_slot.iter().position(|&i| i == self.current) {
            Some(p) => Some(in_slot[(p + 1) % in_slot.len()]),
            None => in_slot.first().copied(),
        }
    }

    /// Mouse wheel: the next (`dir` 1) or previous (-1) carried weapon in slot order.
    pub fn cycle(&self, defs: &[WeaponDef], dir: i32) -> Option<usize> {
        let mut order: Vec<usize> = (0..defs.len()).filter(|&i| self.owns(i)).collect();
        order.sort_by_key(|&i| (defs[i].slot, i));
        let p = order.iter().position(|&i| i == self.current)?;
        Some(order[(p as i32 + dir).rem_euclid(order.len() as i32) as usize])
    }

    /// Start carrying weapon `i` with a full magazine (no reserve: CS sells that separately).
    /// A primary or pistol replaces the one in its slot, which is returned (with its state) so
    /// the caller can drop it.
    pub fn give(&mut self, defs: &[WeaponDef], i: usize) -> Option<(usize, WeaponState)> {
        let d = &defs[i];
        let old = matches!(d.slot, slot::PRIMARY | slot::PISTOL)
            .then(|| self.in_slot(defs, d.slot))
            .flatten()
            .filter(|&o| o != i)
            .map(|o| (o, self.weapons[o]));
        let in_hand = old.is_some_and(|(o, _)| o == self.current);
        if let Some((o, _)) = old {
            self.remove(defs, o);
        }
        self.owned |= 1 << i;
        self.weapons[i] = WeaponState::new(&d.combat);
        // Replacing the gun in hand (buying over it) puts the new one in hand, as CS deploys it.
        if in_hand {
            self.current = i;
        }
        old
    }

    /// Stop carrying weapon `i`; if it was out, switch to the best one left.
    pub fn remove(&mut self, defs: &[WeaponDef], i: usize) {
        self.owned &= !(1 << i);
        self.weapons[i] = WeaponState::default();
        if self.current == i {
            self.current = self.best(defs).unwrap_or(0);
            self.last = self.current;
        }
    }

    /// Carry nothing.
    pub fn strip(&mut self) {
        self.owned = 0;
        self.weapons.iter_mut().for_each(|w| *w = WeaponState::default());
        self.ammo.iter_mut().for_each(|a| *a = 0);
    }

    /// Reserve ammo for weapon `i` (0 without an ammo type).
    pub fn reserve(&self, defs: &[WeaponDef], i: usize) -> u32 {
        defs[i].ammo_index.map_or(0, |a| self.ammo[a])
    }

    fn reserve_mut<'a>(ammo: &'a mut [u32], d: &WeaponDef) -> Option<&'a mut u32> {
        d.ammo_index.map(|a| &mut ammo[a])
    }

    /// The numbers of weapon `i` in its current mode (silenced, burst or not).
    pub fn combat<'a>(&self, defs: &'a [WeaponDef], i: usize) -> &'a Combat {
        defs[i].mode(self.weapons[i].alt).combat
    }

    /// The current weapon's FOV (90 unzoomed).
    pub fn fov(&self, defs: &[WeaponDef]) -> f32 {
        let z = self.weapons[self.current].zoom;
        if z == 0 {
            90.0
        } else {
            defs[self.current].zoom_fovs().get(z as usize - 1).copied().unwrap_or(90.0)
        }
    }

    pub fn max_speed(&self, defs: &[WeaponDef]) -> f32 {
        let i = self.current;
        // CS GetMaxSpeed: 1 while arming the C4.
        if self.weapons.get(i).is_some_and(|w| w.armed_at.is_some()) {
            return 1.0;
        }
        if self.shield_up {
            return SHIELD_UP_MAX_SPEED;
        }
        match (&defs[i].secondary, self.weapons[i].zoom) {
            (Some(Secondary::Zoom { max_speed: Some(s), .. }), z) if z > 0 => *s,
            _ => self.combat(defs, i).max_speed,
        }
    }

    /// Switch weapons (if carried); an unfinished reload, zoom or burst is cancelled (CS behaviour).
    pub fn select(&mut self, defs: &[WeaponDef], i: usize, t: f64, events: &mut Vec<WeaponEvent>) {
        if i >= self.weapons.len() || i == self.current || !self.owns(i) {
            return;
        }
        if let Some(old) = self.weapons.get_mut(self.current) {
            old.stop_reload();
            old.shots = 0;
            old.zoom = 0;
            old.resume_zoom = 0;
            (old.burst_left, old.burst_at, old.burst_spread) = (0, 0.0, 0.0);
            old.stop_throw();
        }
        if self.owns(self.current) {
            self.last = self.current;
        }
        self.current = i;
        self.deploy(defs, t, events);
    }

    /// Take out the current weapon (CS `Deploy`): the shield comes out lowered, and with it the
    /// Glock leaves burst mode.
    fn deploy(&mut self, defs: &[WeaponDef], t: f64, events: &mut Vec<WeaponEvent>) {
        let i = self.current;
        self.weapons[i].reset_accuracy(&defs[i].combat);
        self.shield_up = false;
        if self.shield && matches!(defs[i].secondary, Some(Secondary::Burst { .. })) {
            self.weapons[i].alt = false;
        }
        self.next_attack = t + defs[i].combat.deploy_time as f64;
        self.next_attack2 = self.next_attack;
        events.push(WeaponEvent::Deploy { weapon: i });
    }

    /// Get or lose the tactical shield (CS `GiveShield`/`RemoveShield`): the weapon in hand is
    /// drawn again.
    pub fn set_shield(&mut self, defs: &[WeaponDef], on: bool, t: f64, events: &mut Vec<WeaponEvent>) {
        self.shield = on;
        if self.owns(self.current) {
            self.deploy(defs, t, events);
        }
        self.shield_up = false;
    }

    /// The shield blocks bullets (CS `IsHittingShield`): carried, and the C4 not in hand.
    pub fn shield_blocks(&self, defs: &[WeaponDef]) -> bool {
        self.shield && defs.get(self.current).is_some_and(|d| d.bomb.is_none())
    }

    /// How far arming the C4 has got (0..1), while it is.
    pub fn arming(&self, t: f64) -> Option<f32> {
        let a = self.weapons.get(self.current)?.armed_at?;
        Some((1.0 - (a - t) as f32 / C4_ARMING_TIME).clamp(0.0, 1.0))
    }

    /// Spread for the next shot of the current weapon (also drives the HUD crosshair).
    pub fn spread(&self, defs: &[WeaponDef], stance: Stance) -> f32 {
        let i = self.current;
        spread(&defs[i], self.combat(defs, i), &self.weapons[i], stance)
    }
}

fn spread(def: &WeaponDef, c: &Combat, w: &WeaponState, stance: Stance) -> f32 {
    let Some([mut base, mut scale]) = tier(&c.spread, stance) else { return 0.0 };
    if let Some(Secondary::Zoom { unscoped, .. }) = &def.secondary {
        if w.zoom == 0 {
            base += unscoped[0];
            scale += unscoped[1];
        }
    }
    let f = match c.accuracy {
        Accuracy::None => 1.0,
        // CS: accuracy = shots^power / divisor + offset (integer division), from the shots already in the spray.
        Accuracy::Spray { power, divisor, offset, max, start } => {
            if w.shots == 0 {
                start
            } else {
                ((w.shots.pow(power) as f32 / divisor).floor() + offset).min(max)
            }
        }
        Accuracy::Pistol { .. } | Accuracy::Sniper { .. } => 1.0 - w.accuracy,
    };
    base + scale * f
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
        if !self.owns(i) {
            return;
        }
        let def = &defs[i];
        // CS ShieldSecondaryFire: with the shield, a right click raises or lowers it (at most every
        // 0.4 s, and also during a reload, which it cancels). One flip per press, not per 0.4 s held.
        let w = &mut self.weapons[i];
        if self.shield && def.shield.is_some() && fresh2 && (t >= self.next_attack2 || w.reloading()) && !w.pin {
            w.stop_reload();
            self.shield_up = !self.shield_up;
            self.next_attack = t + 0.4;
            self.next_attack2 = t + 0.4;
            events.push(WeaponEvent::Shield { weapon: i, up: self.shield_up });
            return;
        }
        if def.grenade.is_some() {
            return self.tick_grenade(defs, inp, t, events);
        }
        if def.bomb.is_some() {
            return self.tick_c4(defs, inp, t, events);
        }
        let c = self.combat(defs, i);

        // Burst follow-up shots come on their own clock (CS `FireRemaining`).
        if self.weapons[i].burst_left > 0 && t >= self.weapons[i].burst_at {
            self.fire_burst(inp, events);
        }
        // AWP/Scout: the zoom comes back once the bolt is.
        let w = &mut self.weapons[i];
        if w.resume_zoom > 0 && t >= self.next_attack {
            w.zoom = std::mem::take(&mut w.resume_zoom);
            events.push(WeaponEvent::Zoom { weapon: i, level: w.zoom });
        }

        if let (Some(done), Some(size)) = (w.reload_done, c.clip) {
            if t >= done {
                let reserve = Self::reserve_mut(&mut self.ammo, def).expect("validated: a clip has an ammo type");
                match (c.shell_reload, w.shell) {
                    (None, _) => {
                        let n = (size - w.clip).min(*reserve);
                        w.clip += n;
                        *reserve -= n;
                        w.reload_done = None;
                    }
                    (Some([_, insert]), stage) => {
                        if stage == ShellStage::Insert {
                            w.clip += 1;
                            *reserve -= 1;
                        }
                        if w.clip < size && *reserve > 0 {
                            w.shell = ShellStage::Insert;
                            w.reload_done = Some(t + insert as f64);
                            events.push(WeaponEvent::Insert { weapon: i });
                        } else {
                            w.stop_reload();
                            events.push(WeaponEvent::ReloadEnd { weapon: i });
                        }
                    }
                }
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
        // A shotgun can fire between shells (its magazine is not empty); a magazine reload or the
        // shotgun's start stage blocks.
        let busy = w.reloading() && !(w.shell == ShellStage::Insert && w.clip > 0);
        if busy || t < self.next_attack {
            return;
        }
        let reserve = self.reserve(defs, i);
        let w = &mut self.weapons[i];
        // CS ItemPostFrame: no reload while the shield is raised.
        let can_reload = c.clip.is_some_and(|size| w.clip < size) && reserve > 0 && !w.reloading() && !self.shield_up;
        if inp.reload && can_reload {
            self.start_reload(defs, t, events);
            return;
        }
        // Semi-automatic (CS m_iShotsFired): one shot per trigger pull, fired as soon as the weapon is
        // ready, so a press during the cycle time is not lost.
        let w = &mut self.weapons[i];
        if inp.attack && (c.automatic || !w.spraying) {
            if c.clip.is_some() && w.clip == 0 {
                if fresh {
                    events.push(WeaponEvent::Empty { weapon: i });
                    self.next_attack = t + 0.2;
                }
            } else {
                w.stop_reload();
                self.fire(defs, inp, t, dt, false, events);
                return;
            }
        }
        // With the shield, right click is the shield's alone (CS ShieldSecondaryFire replaces it).
        let shielded = self.shield && def.shield.is_some();
        if inp.attack2 && t >= self.next_attack2 && !shielded {
            let w = &mut self.weapons[i];
            match &def.secondary {
                Some(Secondary::Silencer { toggle_time, .. }) if fresh2 => {
                    w.alt = !w.alt;
                    w.shots = 0;
                    self.next_attack = t + *toggle_time as f64;
                    self.next_attack2 = self.next_attack;
                    events.push(WeaponEvent::Silencer { weapon: i, on: w.alt });
                    return;
                }
                // CS: holding right click toggles again every `toggle_time` (only right click waits).
                Some(Secondary::Burst { toggle_time, .. }) => {
                    w.alt = !w.alt;
                    self.next_attack2 = t + *toggle_time as f64;
                    events.push(WeaponEvent::Burst { weapon: i, on: w.alt });
                    return;
                }
                Some(Secondary::Zoom { toggle_time, fov, .. }) => {
                    w.zoom = if w.zoom as usize >= fov.len() { 0 } else { w.zoom + 1 };
                    w.resume_zoom = 0;
                    self.next_attack2 = t + *toggle_time as f64;
                    events.push(WeaponEvent::Zoom { weapon: i, level: w.zoom });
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
        let w = &self.weapons[i];
        if c.clip.is_some() && w.clip == 0 && reserve > 0 && !w.reloading() && !self.shield_up {
            self.start_reload(defs, t, events);
        }
    }

    /// CS `CHEGrenade` & co: fire pulls the pin; letting go once it is out throws; the next idle
    /// step draws another or (none left, or a flashbang) switches to the best weapon.
    fn tick_grenade(&mut self, defs: &[WeaponDef], inp: &WeaponInput, t: f64, events: &mut Vec<WeaponEvent>) {
        let i = self.current;
        let count = self.reserve(defs, i);
        let w = &mut self.weapons[i];
        if inp.attack {
            // CS: a grenade can't be thrown with the shield raised.
            // CS checks only m_flStartThrow: the next pin can come out before the redraw.
            if !w.pin && count > 0 && t >= self.next_attack && !self.shield_up {
                (w.pin, w.thrown) = (true, false);
                w.idle_at = t + 0.5;
                events.push(WeaponEvent::PullPin { weapon: i });
            }
            return;
        }
        // CS runs WeaponIdle only with neither button held.
        if inp.attack2 || t < w.idle_at {
            return;
        }
        if w.pin {
            let (origin, velocity) = throw(inp, self.punch);
            events.push(WeaponEvent::Throw { weapon: i, origin, velocity });
            (w.pin, w.thrown) = (false, true);
            let left = count - 1;
            self.ammo[defs[i].ammo_index.expect("validated")] = left;
            self.next_attack = t + 0.5;
            w.idle_at = t + if left == 0 { 0.5 } else { 0.75 };
        } else if w.thrown {
            w.stop_throw();
            if count == 0 {
                self.owned &= !(1 << i);
            }
            let other = self.best(defs).filter(|&b| b != i);
            match other {
                Some(b) if count == 0 || defs[i].grenade.as_ref().is_some_and(|g| g.retire) => self.select(defs, b, t, events),
                _ if count > 0 => events.push(WeaponEvent::Deploy { weapon: i }),
                _ => {}
            }
        }
    }

    /// CS `CC4::PrimaryAttack`/`WeaponIdle`: hold fire on the ground in a bomb site for 3 s;
    /// leaving the site, leaving the ground or letting go cancels.
    fn tick_c4(&mut self, defs: &[WeaponDef], inp: &WeaponInput, t: f64, events: &mut Vec<WeaponEvent>) {
        let i = self.current;
        let count = self.reserve(defs, i);
        let w = &mut self.weapons[i];
        if !inp.attack {
            if w.armed_at.take().is_some() {
                self.next_attack = t + 1.0;
                events.push(WeaponEvent::ArmCancel { weapon: i, placing: w.placing, notice: None });
            }
            return;
        }
        if t < self.next_attack || count == 0 {
            return;
        }
        let (zone, ground) = (inp.bomb_zone, inp.stance.on_ground);
        match w.armed_at {
            None if !zone || !ground => {
                self.next_attack = t + 1.0;
                events.push(WeaponEvent::Notice { text: if zone { PLANT_ON_GROUND } else { PLANT_AT_SITE } });
                return;
            }
            None => {
                (w.armed_at, w.placing) = (Some(t + C4_ARMING_TIME as f64), false);
                events.push(WeaponEvent::Arm { weapon: i });
            }
            Some(_) if !zone || !ground => {
                w.armed_at = None;
                self.next_attack = t + 1.5;
                events.push(WeaponEvent::ArmCancel { weapon: i, placing: w.placing, notice: Some(if zone { PLANT_ON_GROUND } else { ARMING_CANCELLED }) });
                return;
            }
            Some(at) if t >= at => {
                w.armed_at = None;
                events.push(WeaponEvent::Plant { weapon: i });
                self.ammo[defs[i].ammo_index.expect("validated")] = count - 1;
                if count == 1 {
                    self.owned &= !(1 << i);
                    if let Some(b) = self.best(defs) {
                        self.select(defs, b, t, events);
                    }
                    return;
                }
            }
            Some(at) if t >= at - 0.75 && !w.placing => {
                w.placing = true;
                events.push(WeaponEvent::ArmPlace { weapon: i });
            }
            Some(_) => {}
        }
        self.next_attack = t + 0.3;
    }

    fn start_reload(&mut self, defs: &[WeaponDef], t: f64, events: &mut Vec<WeaponEvent>) {
        let i = self.current;
        let c = self.combat(defs, i);
        let w = &mut self.weapons[i];
        w.shots = 0;
        // CS snipers unzoom to reload.
        if w.zoom > 0 || w.resume_zoom > 0 {
            w.zoom = 0;
            w.resume_zoom = 0;
            events.push(WeaponEvent::Zoom { weapon: i, level: 0 });
        }
        match c.shell_reload {
            Some([start, _]) => {
                w.shell = ShellStage::Start;
                w.reload_done = Some(t + start as f64);
                self.next_attack = t + start as f64;
            }
            None => w.reload_done = Some(t + c.reload_time as f64),
        }
        events.push(WeaponEvent::Reload { weapon: i });
    }

    /// Fire the current weapon; `attack2`: the secondary attack (otherwise the active mode).
    fn fire(&mut self, defs: &[WeaponDef], inp: &WeaponInput, t: f64, dt: f32, attack2: bool, events: &mut Vec<WeaponEvent>) {
        let i = self.current;
        let def = &defs[i];
        let alt = attack2 || self.weapons[i].alt;
        let c = def.mode(alt).combat;
        let w = &mut self.weapons[i];
        if let Accuracy::Sniper { rate, offset, max, fresh: true } = c.accuracy {
            w.accuracy = if w.last_fire > 0.0 { ((t - w.last_fire) as f32 * rate + offset).min(max) } else { max };
        }
        let spread = spread(def, c, w, inp.stance);
        let (fwd, right, up) = angle_vectors(inp.pitch + self.punch.x, inp.yaw + self.punch.y);
        let r = |n| shared_random(inp.seed, n) - 0.5;
        let left = !def.sequences.shoot_alt.is_empty() && w.left;
        let last = w.clip == 1;
        if c.pellets > 1 {
            // CS FireBullets: a circular gaussian per pellet over the fixed cone.
            for p in 0..c.pellets {
                let (mut x, mut y) = (0.0, 0.0);
                for attempt in 0..8 {
                    let n = 16 + (p * 8 + attempt) * 4;
                    (x, y) = (r(n) + r(n + 1), r(n + 2) + r(n + 3));
                    if x * x + y * y <= 1.0 {
                        break;
                    }
                }
                let dir = (fwd + right * (x * c.cone) + up * (y * c.cone)).normalize();
                events.push(WeaponEvent::Fire { weapon: i, origin: inp.eye, dir, alt, pellet: p as u8, left, last });
            }
        } else {
            let (x, y) = (r(0) + r(1), r(2) + r(3));
            let dir = (fwd + right * (x * spread) + up * (y * spread)).normalize();
            events.push(WeaponEvent::Fire { weapon: i, origin: inp.eye, dir, alt, pellet: 0, left, last });
        }

        if c.clip.is_some() {
            w.clip -= 1;
        }
        w.shots += 1;
        w.spraying = true;
        w.left = !w.left;
        match c.accuracy {
            Accuracy::Pistol { window, penalty, min, max } if w.last_fire > 0.0 => {
                w.accuracy = (w.accuracy - (window - (t - w.last_fire) as f32) * penalty).clamp(min, max);
            }
            Accuracy::Sniper { rate, offset, max, fresh: false } => {
                w.accuracy = if w.last_fire > 0.0 { ((t - w.last_fire) as f32 * rate + offset).min(max) } else { max };
            }
            _ => {}
        }
        w.last_fire = t;
        let mut cycle = c.cycle_time;
        match &def.secondary {
            Some(Secondary::Zoom { resume, cycle_time, .. }) if w.zoom > 0 => {
                if let Some(z) = cycle_time {
                    cycle = *z;
                }
                if *resume {
                    w.resume_zoom = std::mem::take(&mut w.zoom);
                    events.push(WeaponEvent::Zoom { weapon: i, level: 0 });
                }
            }
            Some(Secondary::Burst { first, interval, burst_spread, .. }) if alt && c.clip.is_some() => {
                w.burst_left = 2;
                w.burst_at = t + *first as f64;
                w.burst_interval = *interval;
                w.burst_spread = burst_spread.unwrap_or(spread);
            }
            _ => {}
        }
        // CS CKnife::Swing with the shield: 1 s between swings, hit or miss.
        if self.shield && def.slot == slot::KNIFE && !attack2 {
            cycle = 1.0;
        }
        // Carry the remainder so the average fire rate matches `cycle_time` despite 64 Hz ticks.
        self.next_attack = self.next_attack.max(t - dt as f64) + cycle as f64;
        self.next_attack2 = self.next_attack2.max(self.next_attack);

        let s = inp.stance;
        match &c.recoil {
            Recoil::None => {}
            Recoil::Punch { pitch } => self.punch.x -= pitch,
            Recoil::Random { tiers, integer, carry, yaw } => {
                let [lo, hi] = tier(tiers, s).unwrap_or([0.0; 2]);
                let u = shared_random(inp.seed, 5);
                // RANDOM_LONG(lo, hi) is inclusive.
                let v = if *integer { (lo + (u * (hi - lo + 1.0)).floor()).min(hi) } else { lo + u * (hi - lo) };
                self.punch.x -= v + self.punch.x * carry;
                self.punch.y += yaw[0] + shared_random(inp.seed, 6) * (yaw[1] - yaw[0]);
            }
            Recoil::Kick { tiers } => {
                let k = tier(tiers, s).unwrap_or([0.0; 7]);
                // RANDOM_LONG(0, direction_change) == 0
                let flip = (shared_random(inp.seed, 4) * (k[6] + 1.0)) as u32 == 0;
                kick(&mut self.punch, &mut self.weapons[i], &k, flip);
            }
        }
    }

    /// A burst follow-up shot: fixed spread, no recoil or accuracy change (CS `FireRemaining`).
    fn fire_burst(&mut self, inp: &WeaponInput, events: &mut Vec<WeaponEvent>) {
        let i = self.current;
        let w = &mut self.weapons[i];
        if w.clip == 0 {
            (w.burst_left, w.burst_at, w.burst_spread) = (0, 0.0, 0.0);
            return;
        }
        let (fwd, right, up) = angle_vectors(inp.pitch + self.punch.x, inp.yaw + self.punch.y);
        let r = |n| shared_random(inp.seed, n) - 0.5;
        let (x, y) = (r(8) + r(9), r(10) + r(11));
        let dir = (fwd + right * (x * w.burst_spread) + up * (y * w.burst_spread)).normalize();
        events.push(WeaponEvent::Fire { weapon: i, origin: inp.eye, dir, alt: true, pellet: 0, left: false, last: w.clip == 1 });
        w.clip -= 1;
        w.burst_left -= 1;
        w.burst_at += w.burst_interval as f64;
        if w.burst_left == 0 {
            (w.burst_at, w.burst_spread) = (0.0, 0.0);
        }
    }
}

/// Where a grenade starts and how fast (ReGameDLL `ThrowGrenade`): the pitch is bent 10 degrees
/// up, the speed falls from 750 as the aim drops, and the player's velocity is added.
pub fn throw(inp: &WeaponInput, punch: Vec2) -> (Vec3, Vec3) {
    let p = inp.pitch + punch.x;
    let p = if p < 0.0 { -10.0 + p * (80.0 / 90.0) } else { -10.0 + p * (100.0 / 90.0) };
    let speed = ((90.0 - p) * 6.0).min(750.0);
    let (fwd, _, _) = angle_vectors(p, inp.yaw + punch.y);
    (inp.eye + fwd * 16.0, fwd * speed + inp.velocity)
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
    /// Its shield hitbox stops bullets (`Loadout::shield_blocks`); otherwise it is skipped.
    pub shield: bool,
    /// Its link box (`player_absbox`): the engine only tests the hitboxes of a player whose box
    /// meets the bullet's bounds. None skips that check.
    pub absbox: Option<(Vec3, Vec3)>,
}

/// A player's `absmin`/`absmax` as the engine links it: the hull around `origin`, 1 unit larger.
pub fn player_absbox(origin: Vec3, ducked: bool) -> (Vec3, Vec3) {
    let (lo, hi) = if ducked { Hull::Duck } else { Hull::Stand }.extents();
    (origin + lo - Vec3::ONE, origin + hi + Vec3::ONE)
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
/// As GoldSrc with `sv_clienttrace 1`: a player is skipped when its link box misses the bounds of
/// the whole trace (`SV_MoveBounds`, 1 unit larger), and each hitbox face is pushed out by half a
/// unit along every world axis (`R_StudioHull`), so a box grows by up to 0.87 units per side.
pub fn hitscan<'a>(world: &dyn Collide, targets: impl IntoIterator<Item = Target<'a>>, origin: Vec3, dir: Vec3, range: f32) -> Hit {
    let end = origin + dir * range;
    let tr = world.trace(origin, end, Hull::Point);
    let mut best = Hit { distance: tr.fraction * range, point: tr.end, target: None, world: tr.fraction < 1.0 };
    let (lo, hi) = (origin.min(end) - Vec3::ONE, origin.max(end) + Vec3::ONE);
    for t in targets {
        if t.absbox.is_some_and(|(min, max)| lo.cmpgt(max).any() || hi.cmplt(min).any()) {
            continue;
        }
        for hb in t.hitboxes.iter().filter(|hb| t.shield || hb.group != group::SHIELD) {
            let Some(bone) = t.bones.get(hb.bone as usize) else { continue };
            // Face k's normal is the bone's axis k; its push is 0.5 * (|n.x| + |n.y| + |n.z|).
            let grow = Vec3::from_array([bone.x_axis, bone.y_axis, bone.z_axis].map(|a| 0.5 * a.truncate().abs().element_sum()));
            if let Some(d) = ray_box(bone, Vec3::from(hb.mins) - grow, Vec3::from(hb.maxs) + grow, origin, dir) {
                if d < best.distance {
                    best = Hit { distance: d, point: origin + dir * d, target: Some((t.id, hb.group)), world: false };
                }
            }
        }
    }
    best
}

/// CS knife reach (`Swing`/`Stab`): when the `line` hitscan misses, the same line is traced
/// with the duck hull (`head_hull`), against the world and every player box `(id, origin, ducked)`.
/// That reaches the floor when looking down; a player found this way is hit in the generic group.
pub fn melee_hit(world: &dyn Collide, line: Hit, players: impl IntoIterator<Item = (usize, Vec3, bool)>, origin: Vec3, dir: Vec3, range: f32) -> Hit {
    if line.target.is_some() || line.world {
        return line;
    }
    let tr = world.trace(origin, origin + dir * range, Hull::Duck);
    let mut best = Hit { distance: tr.fraction * range, point: tr.end, target: None, world: tr.fraction < 1.0 };
    let (lo, hi) = Hull::Duck.extents();
    for (id, at, ducked) in players {
        let (pl, ph) = if ducked { Hull::Duck } else { Hull::Stand }.extents();
        if let Some(d) = ray_box(&Mat4::from_translation(at), pl + lo, ph + hi, origin, dir).filter(|&d| d < best.distance) {
            best = Hit { distance: d, point: origin + dir * d, target: Some((id, group::GENERIC)), world: false };
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boxworld::BoxWorld;

    #[test]
    fn knife_reaches_the_floor_and_a_near_miss_through_the_hull() {
        // Floor at z=0; standing eye 64 up (centre 36 + view 17 = 53 here, still beyond 48 straight down).
        let world = BoxWorld::default().with([-512.0, -512.0, -64.0], [512.0, 512.0, 0.0]);
        let eye = Vec3::new(0.0, 0.0, 53.0);
        let line = hitscan(&world, [], eye, -Vec3::Z, 48.0);
        assert!(!line.world, "the line alone stops short of the floor");
        let hit = melee_hit(&world, line, [], eye, -Vec3::Z, 48.0);
        assert!(hit.world && hit.target.is_none(), "the hull reaches it: {hit:?}");
        // A player whose box edge is 12 units beside the swing line (centre 28 off; box + hull = 32).
        let dir = Vec3::X;
        let other = (5, Vec3::new(40.0, 28.0, 36.0), false);
        let line = hitscan(&world, [], eye, dir, 48.0);
        assert_eq!(melee_hit(&world, line, [other], eye, dir, 48.0).target, Some((5, group::GENERIC)));
        assert_eq!(melee_hit(&world, line, [(5, Vec3::new(40.0, 90.0, 36.0), false)], eye, dir, 48.0).target, None, "too far to the side");
    }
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
    fn throw_speed_follows_the_aim_like_cs() {
        let at = |pitch: f32| throw(&WeaponInput { pitch, ..Default::default() }, Vec2::ZERO).1;
        let level = at(0.0);
        assert!((level.length() - 600.0).abs() < 0.01 && (level.z - 600.0 * 10f32.to_radians().sin()).abs() < 0.01, "level aim throws 10 degrees up at 600");
        assert!((at(-89.0).length() - 750.0).abs() < 0.01, "capped at 750");
        assert!(at(89.0).length() < 10.0, "straight down: a drop");
        let moving = throw(&WeaponInput { velocity: Vec3::new(250.0, 0.0, 0.0), ..Default::default() }, Vec2::ZERO).1;
        assert!((moving - level - Vec3::new(250.0, 0.0, 0.0)).length() < 0.01, "the player's velocity is added");
    }

    #[test]
    fn grenades_throw_on_release_and_retire_like_cs() {
        let d = defs();
        let (knife, he, flash) = (idx(&d, "knife"), idx(&d, "hegrenade"), idx(&d, "flashbang"));
        let mut l = Loadout::empty(&d);
        for i in [knife, he, flash] {
            l.give(&d, i);
        }
        l.ammo[d[flash].ammo_index.unwrap()] = 2;
        l.ammo[d[he].ammo_index.unwrap()] = 1;
        l.current = flash;
        // Hold fire for 1 s: the pin comes out once and nothing is thrown while held.
        let ev = run(&mut l, &d, 0, 64, |_| true, false);
        assert_eq!(ev, vec![WeaponEvent::PullPin { weapon: flash }]);
        // Let go: thrown at once (the pin has been out over 0.5 s), then the flashbang retires to
        // the knife although one is left.
        let ev = run(&mut l, &d, 64, 64, |_| false, false);
        assert!(matches!(ev[0], WeaponEvent::Throw { weapon, .. } if weapon == flash), "{ev:?}");
        assert_eq!(ev[1], WeaponEvent::Deploy { weapon: knife });
        assert!(l.owns(flash) && l.reserve(&d, flash) == 1 && l.current == knife);
        // The HE: a tap still waits out the 0.5 s pin pull; the last one leaves the inventory.
        let mut ev = Vec::new();
        l.select(&d, he, 2.0, &mut ev);
        let ev = run(&mut l, &d, 192, 160, |k| k == 192 + 64, false);
        let thrown_at = |ev: &[WeaponEvent]| ev.iter().position(|e| matches!(e, WeaponEvent::Throw { .. }));
        assert!(thrown_at(&ev).is_some() && matches!(ev.last(), Some(WeaponEvent::Deploy { weapon }) if *weapon == knife), "{ev:?}");
        assert!(!l.owns(he) && l.reserve(&d, he) == 0);
        // Switching away with the pin out cancels the throw.
        l.select(&d, flash, 5.0, &mut Vec::new());
        run(&mut l, &d, 400, 64, |_| true, false);
        l.select(&d, knife, 7.0, &mut Vec::new());
        l.select(&d, flash, 7.5, &mut Vec::new());
        assert_eq!(thrown_at(&run(&mut l, &d, 512, 128, |_| false, false)), None);
    }

    #[test]
    fn holding_fire_after_a_throw_pulls_the_next_pin_at_half_a_second_like_cs() {
        let d = defs();
        let (knife, flash) = (idx(&d, "knife"), idx(&d, "flashbang"));
        let mut l = Loadout::empty(&d);
        l.give(&d, knife);
        l.give(&d, flash);
        l.ammo[d[flash].ammo_index.unwrap()] = 2;
        l.current = flash;
        run(&mut l, &d, 0, 64, |_| true, false);
        // Let go for one tick (thrown), then hold again: the pin comes out at the 0.5 s
        // m_flNextPrimaryAttack, before the 0.75 s idle step would retire the flashbang.
        let ev = run(&mut l, &d, 64, 64, |k| k > 64, false);
        assert!(matches!(ev[0], WeaponEvent::Throw { .. }), "{ev:?}");
        assert_eq!(&ev[1..], [WeaponEvent::PullPin { weapon: flash }], "{ev:?}");
        assert_eq!(l.current, flash);
    }

    #[test]
    fn c4_plants_after_3_seconds_held_in_a_site_on_the_ground() {
        let d = defs();
        let (knife, c4) = (idx(&d, "knife"), idx(&d, "c4"));
        let mut l = Loadout::empty(&d);
        l.give(&d, knife);
        l.give(&d, c4);
        l.ammo[d[c4].ammo_index.unwrap()] = 1;
        l.current = c4;
        let go = |l: &mut Loadout, t0: u32, ticks: u32, attack: bool, zone: bool, ground: bool| {
            let mut ev = Vec::new();
            for k in t0..t0 + ticks {
                let inp = WeaponInput { attack, bomb_zone: zone, stance: Stance { on_ground: ground, ..standing() }, ..Default::default() };
                l.tick(&d, &inp, k as f64 * DT as f64, DT, &mut ev);
            }
            ev
        };
        // Outside a site CS says so, once a second.
        let ev = go(&mut l, 0, 64, true, false, true);
        assert_eq!(ev.iter().filter(|e| **e == WeaponEvent::Notice { text: PLANT_AT_SITE }).count(), 1);
        // In the site but in the air.
        assert_eq!(go(&mut l, 64, 32, true, true, false), vec![WeaponEvent::Notice { text: PLANT_ON_GROUND }]);
        // Arming: the player stands still; letting go after 2 s cancels quietly.
        let ev = go(&mut l, 128, 128, true, true, true);
        assert_eq!(ev, vec![WeaponEvent::Arm { weapon: c4 }]);
        assert_eq!(l.max_speed(&d), 1.0);
        assert!(l.arming(2.0 + 1.9).is_some_and(|f| (f - 0.63).abs() < 0.05));
        assert_eq!(go(&mut l, 256, 1, false, true, true), vec![WeaponEvent::ArmCancel { weapon: c4, placing: false, notice: None }]);
        assert_eq!(l.max_speed(&d), 250.0);
        // Walking out of the site during arming cancels with CS's message.
        go(&mut l, 320, 64, true, true, true);
        let ev = go(&mut l, 384, 32, true, false, true);
        assert!(matches!(ev[0], WeaponEvent::ArmCancel { notice: Some(ARMING_CANCELLED), .. }), "{ev:?}");
        // Held for the full 3 s: the hand goes down at 2.25 s, then it's planted and the knife comes out.
        let ev = go(&mut l, 512, 64 * 4, true, true, true);
        let at = |e: WeaponEvent| ev.iter().position(|x| *x == e);
        assert!(at(WeaponEvent::Arm { weapon: c4 }) < at(WeaponEvent::ArmPlace { weapon: c4 }) && at(WeaponEvent::ArmPlace { weapon: c4 }) < at(WeaponEvent::Plant { weapon: c4 }), "{ev:?}");
        assert!(!l.owns(c4) && l.current == knife);
    }

    #[test]
    fn automatic_rate_matches_cycle_time_and_spends_ammo() {
        let d = defs();
        let mut l = Loadout::full(&d);
        l.current = idx(&d, "ak47");
        // 0.0955 s cycle: shots at 0, 0.0955, ... -> 11 within the first second.
        let ev = run(&mut l, &d, 0, 64, |_| true, false);
        assert_eq!(fires(&ev), 11);
        assert_eq!(l.weapons[l.current].clip, 19);
    }

    #[test]
    fn semi_automatic_needs_a_fresh_press() {
        let d = defs();
        let mut l = Loadout::full(&d);
        l.current = idx(&d, "glock18");
        assert_eq!(fires(&run(&mut l, &d, 0, 128, |_| true, false)), 1);
        // Release, then press every 16 ticks (0.25 s > 0.2 s cycle): one shot per press.
        assert_eq!(fires(&run(&mut l, &d, 128, 128, |k| k % 16 >= 8, false)), 8);
    }

    #[test]
    fn semi_automatic_press_during_cycle_fires_when_ready() {
        let d = defs();
        let mut l = Loadout::full(&d);
        l.current = idx(&d, "glock18");
        // Shoot at tick 0, release, press again at tick 4 (0.06 s, inside the 0.2 s cycle) and hold.
        let ev = run(&mut l, &d, 0, 32, |k| !(2..4).contains(&k), false);
        assert_eq!(fires(&ev), 2);
    }

    #[test]
    fn empty_magazine_clicks_then_auto_reloads() {
        let d = defs();
        let mut l = Loadout::full(&d);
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
        assert_eq!((l.weapons[g].clip, l.reserve(&d, g)), (20, 120 - 20));

        // No reserve: trigger only clicks.
        l.weapons[g].clip = 0;
        l.ammo[d[g].ammo_index.unwrap()] = 0;
        let ev = run(&mut l, &d, 400, 4, |k| k == 400, false);
        assert_eq!(ev, vec![WeaponEvent::Empty { weapon: g }]);
    }

    #[test]
    fn manual_reload_only_when_useful_and_switch_cancels_it() {
        let d = defs();
        let mut l = Loadout::full(&d);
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
        let mut l = Loadout::full(&d);
        l.current = idx(&d, "ak47");
        run(&mut l, &d, 0, 64, |_| true, false);
        let cap = match &d[l.current].combat.recoil {
            Recoil::Kick { tiers } => tier(tiers, standing()).unwrap()[4],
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
        let mut l = Loadout::full(&d);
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
        let mut l = Loadout::full(&d);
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
            let mut l = Loadout::full(&d);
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
    fn the_shield_raises_on_right_click_slows_blocks_reload_and_grenades_but_not_pistol_fire() {
        let d = defs();
        let (glock, he) = (idx(&d, "glock18"), idx(&d, "hegrenade"));
        let mut l = Loadout::full(&d);
        l.give(&d, he);
        l.ammo[d[he].ammo_index.unwrap()] = 1;
        l.select(&d, glock, 0.0, &mut Vec::new());
        l.weapons[glock].alt = true;
        l.set_shield(&d, true, 0.0, &mut Vec::new());
        assert!(!l.weapons[glock].alt, "the Glock leaves burst mode when drawn with the shield");
        let ev = run2(&mut l, &d, 64, 1, |_| true);
        assert_eq!(ev, [WeaponEvent::Shield { weapon: glock, up: true }]);
        assert_eq!(l.max_speed(&d), 180.0);
        assert!(run2(&mut l, &d, 65, 40, |_| true).is_empty(), "held: one flip per press");
        assert!(run2(&mut l, &d, 105, 1, |_| true).is_empty() && run2(&mut l, &d, 106, 1, |_| false).is_empty());
        assert_eq!(run2(&mut l, &d, 107, 1, |_| true), [WeaponEvent::Shield { weapon: glock, up: false }]);
        assert!(run2(&mut l, &d, 108, 2, |k| k == 109).is_empty(), "a quick second press waits out the 0.4 s");
        run2(&mut l, &d, 110, 30, |k| k == 136);
        assert!(l.shield_up && !l.weapons[glock].alt, "right click no longer toggles burst");
        assert_eq!(fires(&run(&mut l, &d, 170, 1, |_| true, false)), 1, "pistols fire with it raised (no check in CS)");
        assert!(!run(&mut l, &d, 180, 64, |_| false, true).iter().any(|e| matches!(e, WeaponEvent::Reload { .. })), "no reload while raised");
        l.select(&d, he, 300.0 * DT as f64, &mut Vec::new());
        assert!(!l.shield_up, "drawing a weapon lowers it");
        run2(&mut l, &d, 400, 1, |_| true);
        assert!(l.shield_up);
        assert!(!run(&mut l, &d, 430, 10, |_| true, false).iter().any(|e| matches!(e, WeaponEvent::PullPin { .. })), "no grenade with it raised");
        l.set_shield(&d, false, 500.0 * DT as f64, &mut Vec::new());
        assert!(!l.shield_up && l.max_speed(&d) == 250.0);
    }

    #[test]
    fn silencer_toggles_on_a_fresh_press_and_changes_the_numbers() {
        let d = defs();
        let mut l = Loadout::full(&d);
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
        let mut l = Loadout::full(&d);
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
        let shielded = |shield| [Target { id: 7, hitboxes: &boxes, bones: &near, shield, absbox: None }, Target { id: 8, hitboxes: &boxes, bones: &far, shield, absbox: None }];
        let targets = || shielded(false);

        let h = hitscan(&world, targets(), Vec3::ZERO, Vec3::X, 8192.0);
        assert_eq!(h.target, Some((7, 2)), "the shield box in front is ignored without a shield");
        let s = hitscan(&world, shielded(true), Vec3::ZERO, Vec3::X, 8192.0);
        // Every box is half a unit larger per side (sv_clienttrace 1).
        assert_eq!((s.target, s.distance), (Some((7, group::SHIELD)), 39.5), "a carried shield stops it");
        assert!((h.distance - 91.5).abs() < 1e-3);
        let edge = |y| hitscan(&world, targets(), Vec3::new(0.0, y, 0.0), Vec3::X, 8192.0).target;
        assert_eq!((edge(8.4), edge(8.6)), (Some((7, 2)), None), "the grown edge is at 8.5");
        // A level shot over a player's link box skips its hitboxes, even ones poking out of it.
        let linked = |top: f32| [Target { id: 7, hitboxes: &boxes, bones: &near, shield: false, absbox: Some((Vec3::splat(-1000.0), Vec3::new(1000.0, 1000.0, top))) }];
        let over = |top| hitscan(&world, linked(top), Vec3::new(0.0, 0.0, 14.0), Vec3::X, 8192.0).target;
        assert_eq!((over(12.0), over(13.5)), (None, Some((7, 1))), "trace bounds are 1 unit larger");
        let head = hitscan(&world, targets(), Vec3::new(0.0, 0.0, 14.0), Vec3::X, 8192.0);
        assert_eq!(head.target, Some((7, 1)));
        let miss = hitscan(&world, targets(), Vec3::new(0.0, 0.0, 50.0), Vec3::X, 8192.0);
        assert_eq!((miss.target, miss.world), (None, true), "the far target is behind the wall");
        let short = hitscan(&world, targets(), Vec3::ZERO, Vec3::X, 48.0);
        assert_eq!((short.target, short.world), (None, false), "out of knife range");
    }

    #[test]
    fn slots_give_strip_and_lastinv() {
        let d = defs();
        let mut l = Loadout::empty(&d);
        let (knife, glock, usp, ak, m4) = (idx(&d, "knife"), idx(&d, "glock18"), idx(&d, "usp"), idx(&d, "ak47"), idx(&d, "m4a1"));
        assert_eq!(l.give(&d, knife), None);
        assert_eq!(l.give(&d, glock), None);
        assert_eq!(l.give(&d, ak), None);
        assert_eq!(l.slot_pick(&d, 1), Some(ak));
        assert_eq!(l.slot_pick(&d, 2), Some(glock));
        assert_eq!(l.slot_pick(&d, 3), Some(knife));
        assert_eq!(l.slot_pick(&d, 4), None, "no grenades");
        // A second primary replaces the first, which comes back for dropping.
        let old = l.give(&d, m4).map(|(o, _)| o);
        assert_eq!(old, Some(ak));
        assert!(!l.owns(ak) && l.owns(m4));
        assert_eq!(l.give(&d, usp).map(|(o, _)| o), Some(glock));
        let mut ev = Vec::new();
        l.current = knife;
        l.select(&d, m4, 0.0, &mut ev);
        assert_eq!(l.last, knife, "lastinv remembers the knife");
        l.select(&d, ak, 0.0, &mut ev);
        assert_eq!(l.current, m4, "can't select what you don't carry");
        assert_eq!(l.cycle(&d, 1), Some(usp));
        assert_eq!(l.cycle(&d, -1), Some(knife), "wheel wraps around");
        l.remove(&d, m4);
        assert_eq!(l.current, usp, "dropping the gun in hand switches to the best one left");
        l.strip();
        assert_eq!(l.best(&d), None);
    }

    #[test]
    fn shotgun_fires_pellets_and_reloads_shell_by_shell() {
        let d = defs();
        let mut l = Loadout::full(&d);
        let m3 = idx(&d, "m3");
        l.current = m3;
        let ev = run(&mut l, &d, 0, 1, |_| true, false);
        assert_eq!(fires(&ev), 9);
        assert!(matches!(ev[1], WeaponEvent::Fire { pellet: 1, .. }));
        // Reload two shells: start 0.55 s, then 0.45 s each.
        l.weapons[m3].clip = 6;
        let ev = run(&mut l, &d, 100, 1, |_| false, true);
        assert_eq!(ev, vec![WeaponEvent::Reload { weapon: m3 }]);
        let ev = run(&mut l, &d, 101, (64.0 * (0.55 + 0.45 * 2.0)) as u32 + 2, |_| false, false);
        assert_eq!(ev.iter().filter(|e| matches!(e, WeaponEvent::Insert { .. })).count(), 2, "{ev:?}");
        assert!(ev.contains(&WeaponEvent::ReloadEnd { weapon: m3 }));
        assert_eq!(l.weapons[m3].clip, 8);
        // Firing between shells interrupts the reload.
        l.weapons[m3].clip = 4;
        run(&mut l, &d, 300, 1, |_| false, true);
        run(&mut l, &d, 301, 40, |_| false, false); // start + a shell
        let before = l.weapons[m3].clip;
        let ev = run(&mut l, &d, 341, 1, |_| true, false);
        assert_eq!(fires(&ev), 9);
        assert!(!l.weapons[m3].reloading());
        assert_eq!(l.weapons[m3].clip, before - 1);
    }

    #[test]
    fn awp_zoom_cycles_and_a_shot_unzooms_until_the_bolt_is_back() {
        let d = defs();
        let mut l = Loadout::full(&d);
        let awp = idx(&d, "awp");
        let mut ev = Vec::new();
        l.select(&d, awp, 0.0, &mut ev);
        let unzoomed = l.spread(&d, standing());
        // Held right click cycles every 0.3 s: 40, 10, back to 90.
        let ev = run2(&mut l, &d, 200, 64, |_| true);
        let levels: Vec<u8> = ev.iter().filter_map(|e| if let WeaponEvent::Zoom { level, .. } = e { Some(*level) } else { None }).collect();
        assert_eq!(levels, [1, 2, 0, 1]);
        assert_eq!(l.fov(&d), 40.0);
        assert!(l.spread(&d, standing()) < unzoomed, "scoped is accurate");
        assert!(l.max_speed(&d) < d[awp].combat.max_speed);
        let ev = run(&mut l, &d, 300, 1, |_| true, false);
        assert!(ev.contains(&WeaponEvent::Zoom { weapon: awp, level: 0 }));
        assert_eq!(l.fov(&d), 90.0);
        run(&mut l, &d, 301, (1.45 * 64.0) as u32 + 2, |_| false, false);
        assert_eq!(l.fov(&d), 40.0, "the zoom comes back");
    }

    #[test]
    fn famas_burst_fires_three_with_one_trigger_pull() {
        let d = defs();
        let mut l = Loadout::full(&d);
        let famas = idx(&d, "famas");
        let mut ev = Vec::new();
        l.select(&d, famas, 0.0, &mut ev);
        let ev = run2(&mut l, &d, 100, 1, |_| true);
        assert_eq!(ev, vec![WeaponEvent::Burst { weapon: famas, on: true }]);
        run2(&mut l, &d, 101, 30, |_| false);
        let ev = run(&mut l, &d, 131, 2, |k| k == 131, false);
        assert_eq!(fires(&ev), 1);
        let ev = run(&mut l, &d, 133, 30, |_| false, false);
        assert_eq!(fires(&ev), 2, "two follow-up shots on their own");
        assert_eq!(l.weapons[famas].clip, 25 - 3);
    }

    #[test]
    fn glock_burst_fires_on_three_consecutive_ticks_and_rebursts_when_held() {
        let d = defs();
        let mut l = Loadout::full(&d);
        let glock = idx(&d, "glock18");
        let mut ev = Vec::new();
        l.select(&d, glock, 0.0, &mut ev);
        run2(&mut l, &d, 100, 1, |_| true);
        run2(&mut l, &d, 101, 30, |_| false);
        // CS FireRemaining has no time check for the Glock: one shot per frame.
        let per_tick: Vec<usize> = (131..134).map(|k| fires(&run(&mut l, &d, k, 1, |_| true, false))).collect();
        assert_eq!(per_tick, vec![1, 1, 1]);
        // Held: the next burst after the 0.5 s cycle (32 ticks), not before.
        assert_eq!(fires(&run(&mut l, &d, 134, 28, |_| true, false)), 0);
        assert_eq!(fires(&run(&mut l, &d, 162, 6, |_| true, false)), 3);
    }
}
