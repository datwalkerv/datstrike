//! One player's authoritative state and the per-command step shared by the server (authority)
//! and the client (prediction). A command's sequence number is the player's clock:
//! `t = seq * TICK_DT`, so weapon timers agree on both sides regardless of network timing.

use crate::combat::{fall_damage, Loadout, Stance, WeaponEvent, WeaponInput, MAX_HEALTH};
use crate::pmove::{self, pmove, MoveVars, PlayerState, UserCmd, TICK_DT};
use crate::trace::Collide;
use crate::weapons::WeaponDef;

/// Command button bits (movement bits are `pmove::buttons`).
pub mod buttons {
    pub use crate::pmove::buttons::{DUCK, JUMP, WALK};
    pub const ATTACK: u8 = 8;
    pub const RELOAD: u8 = 16;
    /// Right click: silencer toggle or alternate attack.
    pub const ATTACK2: u8 = 32;
    /// E: defuse the bomb (CS `+use`).
    pub const USE: u8 = 64;
}

/// One simulation tick of input.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PlayerCmd {
    /// -1..1 move intents.
    pub forward: f32,
    pub side: f32,
    /// View angles in degrees.
    pub yaw: f32,
    pub pitch: f32,
    pub buttons: u8,
    /// Weapon the player wants out (index into the weapon definitions).
    pub weapon: u8,
}

impl PlayerCmd {
    /// Clamp everything a client could send out of range (server side).
    pub fn sanitized(mut self, weapons: usize) -> PlayerCmd {
        let fin = |v: f32| if v.is_finite() { v } else { 0.0 };
        self.forward = fin(self.forward).clamp(-1.0, 1.0);
        self.side = fin(self.side).clamp(-1.0, 1.0);
        self.yaw = fin(self.yaw).rem_euclid(360.0);
        self.pitch = fin(self.pitch).clamp(-89.0, 89.0);
        self.buttons &= buttons::JUMP | buttons::DUCK | buttons::WALK | buttons::ATTACK | buttons::RELOAD | buttons::ATTACK2 | buttons::USE;
        if self.weapon as usize >= weapons {
            self.weapon = 0;
        }
        self
    }
}

pub fn time_of(seq: u32) -> f64 {
    seq as f64 * TICK_DT as f64
}

#[derive(Clone, Debug, PartialEq)]
pub struct Actor {
    pub state: PlayerState,
    pub loadout: Loadout,
    pub health: f32,
    pub alive: bool,
    /// Freeze time (set by the server): can look and switch weapons, but not move or fire.
    pub frozen: bool,
    /// CS `armorvalue` (0..100) and the Kevlar it belongs to: with `helmet` it covers the head too.
    pub armor: f32,
    pub helmet: bool,
    /// Defuse kit (CT) and night vision goggles: bought items kept while alive.
    pub defuser: bool,
    pub nvg: bool,
}

impl Actor {
    pub fn spawn(world: &dyn Collide, origin: glam::Vec3, defs: &[WeaponDef]) -> Actor {
        Actor { state: PlayerState::spawn(world, origin), loadout: Loadout::full(defs), health: MAX_HEALTH, alive: true, frozen: false, armor: 0.0, helmet: false, defuser: false, nvg: false }
    }

    pub fn stance(&self) -> Stance {
        Stance { on_ground: self.state.on_ground, ducked: self.state.ducked, speed: self.state.velocity.truncate().length() }
    }

    /// Damage after armor, CS `CBasePlayer::TakeDamage`: on an armored hit group (body and arms;
    /// the head only with a helmet) `ratio` of the damage gets through and the armor absorbs the
    /// rest at two damage per point; armor that runs out lets the remainder through.
    pub fn armored(&mut self, damage: f32, ratio: f32, group: i32) -> f32 {
        use crate::combat::group as g;
        let covered = match group {
            g::HEAD => self.helmet,
            g::LEFT_LEG | g::RIGHT_LEG | g::SHIELD => false,
            _ => true,
        };
        if self.armor <= 0.0 || !covered {
            return damage;
        }
        const BONUS: f32 = 0.5;
        let through = damage * ratio;
        let absorbed = (damage - through) * BONUS;
        if absorbed > self.armor {
            let through = damage - self.armor / BONUS;
            self.armor = 0.0;
            self.helmet = false;
            return through;
        }
        self.armor -= absorbed;
        if self.armor <= 0.0 {
            self.helmet = false;
        }
        through
    }

    /// Apply damage; returns true if this killed.
    pub fn damage(&mut self, amount: f32) -> bool {
        if !self.alive || amount <= 0.0 {
            return false;
        }
        self.health -= amount;
        if self.health <= 0.0 {
            // The velocity stays: the dropped gun flies with it, and the server lets the body fall.
            self.health = 0.0;
            self.alive = false;
            return true;
        }
        false
    }
}

/// What one command did besides weapon events.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StepResult {
    /// Downward speed if the player landed this tick.
    pub landed: Option<f32>,
    /// True if fall damage killed the player.
    pub fell_to_death: bool,
}

/// Player model files, indexed by the `model` number in snapshots: `team * SKINS + skin`, in CS's
/// class menu order (T: Phoenix Connexion, L337 Krew, Arctic Avengers, Guerilla Warfare;
/// CT: SEAL Team 6, GSG-9, SAS, GIGN).
pub const PLAYER_MODELS: [&str; 8] = ["terror.mdl", "leet.mdl", "arctic.mdl", "guerilla.mdl", "urban.mdl", "gsg9.mdl", "sas.mdl", "gign.mdl"];

/// Run one command for a living player (dead players ignore input).
pub fn run_cmd(world: &dyn Collide, defs: &[WeaponDef], a: &mut Actor, cmd: &PlayerCmd, seq: u32, events: &mut Vec<WeaponEvent>) -> StepResult {
    let mut r = StepResult::default();
    if !a.alive {
        return r;
    }
    let t = time_of(seq);
    if cmd.weapon as usize != a.loadout.current {
        a.loadout.select(defs, cmd.weapon as usize, t, events);
    }
    let vars = MoveVars { max_speed: a.loadout.max_speed(defs), ..MoveVars::default() };
    let before = a.state;
    // Frozen: no walking or jumping (crouching is allowed, as in CS freeze time).
    let (forward, side, move_buttons) = if a.frozen { (0.0, 0.0, pmove::buttons::DUCK) } else { (cmd.forward, cmd.side, pmove::buttons::JUMP | pmove::buttons::DUCK | pmove::buttons::WALK) };
    let mv = UserCmd { forward, side, yaw: cmd.yaw, pitch: cmd.pitch, buttons: cmd.buttons & move_buttons };
    pmove(world, &vars, &mut a.state, &mv, TICK_DT);
    if !before.on_ground && a.state.on_ground {
        let speed = -before.velocity.z;
        r.landed = Some(speed);
        r.fell_to_death = a.damage(fall_damage(speed));
        if !a.alive {
            return r;
        }
    }
    let inp = WeaponInput {
        attack: cmd.buttons & buttons::ATTACK != 0 && !a.frozen,
        attack2: cmd.buttons & buttons::ATTACK2 != 0 && !a.frozen,
        reload: cmd.buttons & buttons::RELOAD != 0,
        stance: a.stance(),
        eye: a.state.eye(),
        velocity: a.state.velocity,
        bomb_zone: world.in_bomb_zone(a.state.origin, a.state.ducked),
        yaw: cmd.yaw,
        pitch: cmd.pitch,
        seed: seq,
    };
    a.loadout.tick(defs, &inp, t, TICK_DT, events);
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boxworld::BoxWorld;
    use crate::weapons::WeaponDefs;
    use glam::Vec3;

    #[test]
    fn same_commands_give_identical_state() {
        let defs = WeaponDefs::from_json(include_str!("../../../data/weapons.json")).unwrap().weapons;
        let w = BoxWorld::default().with([-4096.0, -4096.0, -64.0], [4096.0, 4096.0, 0.0]);
        let cmds: Vec<PlayerCmd> = (0..300u32)
            .map(|i| PlayerCmd {
                forward: 1.0,
                side: if i % 50 < 25 { 1.0 } else { -1.0 },
                yaw: i as f32 * 0.7,
                pitch: 5.0,
                buttons: if i % 40 == 0 { buttons::JUMP } else { 0 } | if i % 3 == 0 { buttons::ATTACK } else { 0 },
                weapon: (i / 100) as u8,
            })
            .collect();
        let run = || {
            let mut a = Actor::spawn(&w, Vec3::new(0.0, 0.0, 40.0), &defs);
            let mut ev = Vec::new();
            for (i, c) in cmds.iter().enumerate() {
                run_cmd(&w, &defs, &mut a, c, i as u32 + 1, &mut ev);
            }
            (a, ev)
        };
        let (a, ev) = run();
        assert_eq!((a.clone(), ev.clone()), run());
        assert_eq!(a.loadout.current, 2);
        assert!(ev.iter().any(|e| matches!(e, WeaponEvent::Fire { .. })));
    }

    #[test]
    fn frozen_players_cannot_move_or_fire() {
        let defs = WeaponDefs::from_json(include_str!("../../../data/weapons.json")).unwrap().weapons;
        let w = BoxWorld::default().with([-4096.0, -4096.0, -64.0], [4096.0, 4096.0, 0.0]);
        let mut a = Actor::spawn(&w, Vec3::new(0.0, 0.0, 40.0), &defs);
        a.frozen = true;
        let start = a.state.origin;
        let mut ev = Vec::new();
        for i in 1..64 {
            run_cmd(&w, &defs, &mut a, &PlayerCmd { forward: 1.0, buttons: buttons::ATTACK | buttons::JUMP, ..Default::default() }, i, &mut ev);
        }
        assert!(a.state.origin.truncate().distance(start.truncate()) < 0.01 && a.state.on_ground);
        assert!(!ev.iter().any(|e| matches!(e, WeaponEvent::Fire { .. })));
    }

    #[test]
    fn armor_follows_cs() {
        use crate::combat::group;
        let defs = WeaponDefs::from_json(include_str!("../../../data/weapons.json")).unwrap().weapons;
        let w = BoxWorld::default().with([-4096.0, -4096.0, -64.0], [4096.0, 4096.0, 0.0]);
        let mut a = Actor::spawn(&w, Vec3::new(0.0, 0.0, 40.0), &defs);
        a.armor = 100.0;
        // AK-47 (ratio 0.775) to the chest: 77.5% through, the rest absorbed at 2 damage per point.
        assert!((a.armored(36.0, 0.775, 2) - 27.9).abs() < 1e-4 && (a.armor - 95.95).abs() < 1e-4);
        assert_eq!((a.armored(100.0, 0.775, group::HEAD), a.armored(27.0, 0.775, group::LEFT_LEG)), (100.0, 27.0));
        a.helmet = true;
        assert!(a.armored(100.0, 0.5, group::HEAD) < 100.0);
        // Running out lets the rest through.
        a.armor = 2.0;
        assert_eq!((a.armored(100.0, 0.5, 2), a.armor, a.helmet), (96.0, 0.0, false));
        assert_eq!(a.armored(50.0, 0.5, 2), 50.0);
    }

    #[test]
    fn sanitize_clamps_hostile_input() {
        let c = PlayerCmd { forward: 50.0, side: f32::NAN, yaw: -90.0, pitch: 400.0, buttons: 0xFF, weapon: 9 }.sanitized(4);
        assert_eq!((c.forward, c.side, c.yaw, c.pitch, c.weapon), (1.0, 0.0, 270.0, 89.0, 0));
        assert_eq!(c.buttons, 127);
    }
}
