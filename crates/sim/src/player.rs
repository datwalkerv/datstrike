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
    /// Room addons (set by the server, sent in snapshots so prediction runs them too).
    pub addons: AddonState,
}

/// Room addon bits (`RoomSettings::addons`).
pub mod addons {
    /// Double jump + parachute: lonewolf's Enhanced MultiJump 0.7.1 and Enhanced Parachute Lite 0.2.
    pub const JUMP_PARACHUTE: u8 = 1;
    /// `/rs` or `/resetscore` in chat zeroes the sender's kills and deaths (AMXX "Reset Score").
    pub const RESET_SCORE: u8 = 2;
    /// Auto bunny hop while jump is held (after "CSB Bunny Hop": re-jump on landing, no friction, no speed cap).
    pub const BUNNYHOP: u8 = 4;
    /// Horizontal speed shown at the bottom of the screen (client HUD only).
    pub const SPEEDOMETER: u8 = 8;
    /// AMXX Paintball Mod: paintball skins, every gun hit kills, a fixed loadout, no buying, no C4.
    pub const PAINTBALL: u8 = 16;
    /// Hungarian announcer: bomb countdown, first blood, kill streaks, headshot and knife kills (client only).
    pub const SOUNDS: u8 = 32;
    /// Round-end music (AMXX "Round End" by OverGame): a song after every round, `/korvegi` toggles it (client only).
    pub const ROUND_MUSIC: u8 = 64;
    pub const ALL: u8 = JUMP_PARACHUTE | RESET_SCORE | BUNNYHOP | SPEEDOMETER | PAINTBALL | SOUNDS | ROUND_MUSIC;
}

/// Addon state of one player.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AddonState {
    /// `addons` bits on for this player's room.
    pub flags: u8,
    /// Air jumps left (MultiJump `airjumps`; `amx_maxjumps 1`, 2 with the bunny hop addon).
    pub air_jumps: u8,
    /// Earliest command seq for an air jump (`next_jump_time`).
    pub air_jump_at: u32,
    /// E held since leaving the ground (Parachute `in_parachute`).
    pub parachute: bool,
    /// Parachute gravity (0.1337) for the next move.
    pub low_gravity: bool,
    /// E has been held since the player was last on the ground: the parachute stays shut until it
    /// is let go (else landing with E held, or stepping down a stair, reopens it).
    pub use_from_ground: bool,
}

/// MultiJump `JUMP_TIME_WAIT` 0.2 s, in ticks.
const AIR_JUMP_WAIT: u32 = (0.2 / TICK_DT as f64 + 0.5) as u32;
/// √(2 · 800 · 45): CS's jump speed.
const JUMP_SPEED: f32 = 268.328_16;
const BUNNYHOP_MAX_SPEED_FACTOR: f32 = 1.2;
/// The bunny hop addon's re-jump speed (the plugin's 265).
const AUTO_BHOP_SPEED: f32 = 265.0;
/// Bunny hop room's air steering acceleration (CS `sv_airaccelerate` 10): sharper air turns.
const BHOP_AIR_ACCELERATE: f32 = 100.0;
/// Bunny hop room's air steering cap (GoldSrc 30): air strafes turn about twice as sharp.
const BHOP_AIR_SPEED_CAP: f32 = 60.0;
/// Bunny hop room: the share of that sharper steering's speed change kept (all of it is far too
/// fast; CS's own gain alone is too little at these turn rates).
const BHOP_AIR_GAIN: f32 = 0.4;
/// Bunny hop room: a jump pressed this long (s) before landing is a hop, not an air jump.
const BHOP_PRESS_EARLY: f32 = 0.15;
const PARACHUTE_GRAVITY: f32 = 0.1337;
/// The canopy other players see (amx_parachute's model).
pub const PARACHUTE_MODEL: &str = "parachute.mdl";
/// `parachute_fallspeed 100` and `parachute_maxspeed 2000`.
const PARACHUTE_FALL: f32 = -100.0;
const PARACHUTE_MAX_SPEED: f32 = 2000.0;

impl Actor {
    pub fn spawn(world: &dyn Collide, origin: glam::Vec3, defs: &[WeaponDef]) -> Actor {
        Actor { state: PlayerState::spawn(world, origin), loadout: Loadout::full(defs), health: MAX_HEALTH, alive: true, frozen: false, armor: 0.0, helmet: false, defuser: false, nvg: false, addons: AddonState::default() }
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
    let mut vars = MoveVars { max_speed: a.loadout.max_speed(defs), ..MoveVars::default() };
    if a.addons.flags & addons::BUNNYHOP != 0 {
        (vars.air_accelerate, vars.air_turn_cap, vars.air_gain) = (BHOP_AIR_ACCELERATE, BHOP_AIR_SPEED_CAP, BHOP_AIR_GAIN);
    }
    let before = a.state;
    // Frozen: no walking or jumping (crouching is allowed, as in CS freeze time).
    let (forward, side, move_buttons) = if a.frozen { (0.0, 0.0, pmove::buttons::DUCK) } else { (cmd.forward, cmd.side, pmove::buttons::JUMP | pmove::buttons::DUCK | pmove::buttons::WALK) };
    let mut mv = UserCmd { forward, side, yaw: cmd.yaw, pitch: cmd.pitch, buttons: cmd.buttons & move_buttons };
    // Arming the C4: kneel and stay put until it is planted or let go.
    if a.loadout.arming(t).is_some() {
        (mv.forward, mv.side, mv.buttons) = (0.0, 0.0, pmove::buttons::DUCK);
    }
    let addon = a.addons.flags & addons::JUMP_PARACHUTE != 0;
    let jump_press = mv.buttons & pmove::buttons::JUMP != 0 && before.old_buttons & pmove::buttons::JUMP == 0;
    if addon {
        air_jump(world, a, &vars, jump_press, seq);
        // Parachute client_cmdStart: E pressed while airborne opens it.
        a.addons.parachute |= cmd.buttons & buttons::USE != 0 && !before.on_ground && !a.addons.use_from_ground;
        if a.addons.low_gravity {
            vars.gravity *= PARACHUTE_GRAVITY;
        }
    }
    // Bunny hop addon: jump held on the ground jumps again at once. Above 180 u/s up, pmove's
    // categorize leaves the ground first, so no landing friction (the plugin clears FL_ONGROUND).
    if a.addons.flags & addons::BUNNYHOP != 0 && before.on_ground && mv.buttons & pmove::buttons::JUMP != 0 {
        a.state.velocity.z = AUTO_BHOP_SPEED;
    }
    pmove(world, &vars, &mut a.state, &mv, TICK_DT);
    if addon {
        if jump_press && before.on_ground && !a.state.on_ground {
            a.addons.air_jump_at = seq + AIR_JUMP_WAIT;
        }
        let use_held = cmd.buttons & buttons::USE != 0;
        parachute(a, use_held);
        a.addons.use_from_ground = use_held && (a.addons.use_from_ground || a.state.on_ground);
        if a.state.on_ground {
            // The bhop room gets three air jumps (`amx_maxjumps 3`).
            a.addons.air_jumps = if a.addons.flags & addons::BUNNYHOP != 0 { 3 } else { 1 };
        }
    }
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

/// Enhanced MultiJump's Jump hook, on a fresh press in the air (the plugin also fires while the
/// key is held). datstrike's pmove has no `fuser2` jump slowdown, so the plugin's fuser2 term is 0.
fn air_jump(world: &dyn Collide, a: &mut Actor, vars: &MoveVars, pressed: bool, seq: u32) {
    if !pressed || a.state.on_ground || seq < a.addons.air_jump_at || a.addons.air_jumps == 0 {
        return;
    }
    let bhop = a.addons.flags & addons::BUNNYHOP != 0;
    // Bunny hop room: a press while falling onto the ground is the next hop (held, it re-jumps on
    // landing), not an air jump spent at the last moment.
    let s = &a.state;
    if bhop && s.velocity.z <= 0.0 && world.trace(s.origin, s.origin - glam::Vec3::Z * (BHOP_PRESS_EARLY * -s.velocity.z + 2.0), s.hull()).fraction < 1.0 {
        return;
    }
    let v = &mut a.state.velocity;
    // amx_airjumplikebhop: horizontal speed as in a bunnyhop (upspeed -4 u/s). Not in the bunny hop
    // room: there the air jump keeps the hop's speed.
    let speed = (v.x * v.x + v.y * v.y + 16.0).sqrt();
    let max = BUNNYHOP_MAX_SPEED_FACTOR * vars.max_speed;
    if !bhop && max > 0.0 && speed > max {
        let f = max / speed * 0.8;
        v.x *= f;
        v.y *= f;
    }
    v.z = if v.z <= 0.0 {
        JUMP_SPEED
    } else {
        // Torricelli: reach the first jump's apex plus one more jump height (45 + 45 at 800).
        let inv2g = 1.0 / (2.0 * vars.gravity);
        let max_height = JUMP_SPEED * JUMP_SPEED * inv2g + 2.0 * 800.0 * 45.0 * inv2g;
        let elapsed = (JUMP_SPEED * JUMP_SPEED - v.z * v.z) * inv2g;
        (2.0 * vars.gravity * (max_height - elapsed)).sqrt()
    };
    a.addons.air_jumps -= 1;
    a.addons.air_jump_at = seq + AIR_JUMP_WAIT;
}

/// Enhanced Parachute Lite's PostThink: while E is held in the air, fall at most 100 u/s.
fn parachute(a: &mut Actor, use_held: bool) {
    let p = &mut a.addons;
    if !p.parachute {
        return;
    }
    if a.state.on_ground || !use_held {
        (p.parachute, p.low_gravity) = (false, false);
        return;
    }
    let v = &mut a.state.velocity;
    if v.z >= PARACHUTE_FALL {
        p.low_gravity = false;
        return;
    }
    let speed = v.truncate().length();
    if speed > PARACHUTE_MAX_SPEED {
        let c = PARACHUTE_MAX_SPEED / speed;
        v.x *= c;
        v.y *= c;
    }
    p.low_gravity = true;
    // shortcut: the plugin adds 40 u/s per server frame; here per 64 Hz tick, so the brake is tied to TICK_RATE.
    v.z = if v.z + 40.0 < PARACHUTE_FALL { v.z + 40.0 } else { PARACHUTE_FALL };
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

    /// Runs `cmd(tick)` from `seq` for `n` ticks; returns the highest origin z reached.
    fn drive(w: &BoxWorld, defs: &[WeaponDef], a: &mut Actor, seq: &mut u32, n: u32, cmd: impl Fn(u32) -> u8) -> f32 {
        let mut top = a.state.origin.z;
        for i in 0..n {
            *seq += 1;
            let c = PlayerCmd { buttons: cmd(i), weapon: a.loadout.current as u8, ..Default::default() };
            run_cmd(w, defs, a, &c, *seq, &mut Vec::new());
            top = top.max(a.state.origin.z);
        }
        top
    }

    #[test]
    fn bunnyhop_rejumps_on_landing_while_jump_is_held() {
        let defs = WeaponDefs::from_json(include_str!("../../../data/weapons.json")).unwrap().weapons;
        let w = BoxWorld::default().with([-4096.0, -4096.0, -64.0], [4096.0, 4096.0, 0.0]);
        for on in [false, true] {
            let mut a = Actor::spawn(&w, Vec3::new(-3000.0, 0.0, 40.0), &defs);
            a.addons.flags = if on { addons::BUNNYHOP } else { 0 };
            let mut seq = 0;
            // Run up to full speed first: without strafing, the air adds none.
            for _ in 0..64 {
                seq += 1;
                let c = PlayerCmd { forward: 1.0, weapon: a.loadout.current as u8, ..Default::default() };
                run_cmd(&w, &defs, &mut a, &c, seq, &mut Vec::new());
            }
            let run = a.state.velocity.truncate().length();
            let (mut jumps, mut grounded, mut speed) = (0, 0, 0.0f32);
            for _ in 0..192 {
                seq += 1;
                let c = PlayerCmd { forward: 1.0, buttons: buttons::JUMP, weapon: a.loadout.current as u8, ..Default::default() };
                let was = a.state.on_ground;
                run_cmd(&w, &defs, &mut a, &c, seq, &mut Vec::new());
                jumps += (was && !a.state.on_ground) as u32;
                grounded = if a.state.on_ground { grounded + 1 } else { 0 };
                if on {
                    assert!(grounded < 2, "never two ticks on the ground");
                }
                speed = a.state.velocity.truncate().length();
            }
            if on {
                assert!(jumps >= 3, "{jumps} hops in 3 s");
                // With double jump too: three air jumps per airtime (0.2 s apart), not one.
                a.addons.flags |= addons::JUMP_PARACHUTE;
                drive(&w, &defs, &mut a, &mut seq, 64, |_| 0); // land
                let mut air = 0;
                for i in 0..96u32 {
                    let vz = a.state.velocity.z;
                    let og = a.state.on_ground;
                    drive(&w, &defs, &mut a, &mut seq, 1, |_| if [0, 16, 32, 48, 64].contains(&i) { buttons::JUMP } else { 0 });
                    air += (!og && a.state.velocity.z - vz > 100.0) as u32;
                }
                assert_eq!(air, 3, "three air jumps, the fourth press does nothing");
                // An air jump keeps the hop's speed; a press just before landing is the next hop.
                let fast = 600.0;
                a.state.velocity = Vec3::new(fast, 0.0, 200.0);
                a.state.on_ground = false;
                a.addons.air_jumps = 3;
                a.addons.air_jump_at = 0;
                drive(&w, &defs, &mut a, &mut seq, 1, |_| buttons::JUMP);
                assert!(a.state.velocity.truncate().length() > fast * 0.95, "air jump kept speed: {:?}", a.state.velocity);
                drive(&w, &defs, &mut a, &mut seq, 1, |_| 0);
                while a.state.origin.z - 36.0 > 20.0 || a.state.velocity.z > 0.0 {
                    drive(&w, &defs, &mut a, &mut seq, 1, |_| 0);
                }
                let left = a.addons.air_jumps;
                let mut hopped = false;
                for _ in 0..40 {
                    let og = a.state.on_ground;
                    drive(&w, &defs, &mut a, &mut seq, 1, |_| buttons::JUMP);
                    hopped |= og && !a.state.on_ground;
                    if hopped {
                        break;
                    }
                    if !a.state.on_ground {
                        assert_eq!(a.addons.air_jumps, left, "no air jump spent right above the ground");
                    }
                }
                assert!(hopped, "the held press hopped on landing");
                // Strafing in the air (A, view ahead) turns the flight sharper here than in CS.
                let (mut turned, mut gained) = ([0.0f32; 2], [0.0f32; 2]);
                for (k, on) in [false, true].into_iter().enumerate() {
                    a.addons.flags = if on { addons::BUNNYHOP } else { 0 };
                    a.state.velocity = Vec3::new(400.0, 0.0, 250.0);
                    a.state.origin.z = 300.0;
                    a.state.on_ground = false;
                    for _ in 0..(0.3 / crate::pmove::TICK_DT) as u32 {
                        seq += 1;
                        let v = a.state.velocity;
                        let c = PlayerCmd { side: -1.0, yaw: v.y.atan2(v.x).to_degrees(), weapon: a.loadout.current as u8, ..Default::default() };
                        run_cmd(&w, &defs, &mut a, &c, seq, &mut Vec::new());
                    }
                    let v = a.state.velocity;
                    turned[k] = v.y.atan2(v.x).to_degrees();
                    gained[k] = v.truncate().length();
                    assert!(v.truncate().length() >= 400.0, "strafing never loses speed: {v:?}");
                }
                assert!(turned[1] > turned[0] * 1.5, "turned {turned:?} degrees (CS, bhop room)");
                // Gains speed faster than CS when strafed well, but not runaway (all of it is ~4x).
                assert!(gained[1] > gained[0] + 5.0 && gained[1] - 400.0 < (gained[0] - 400.0) * 2.5, "speed gained: {gained:?}");
                assert!(speed > run * 0.98, "no landing friction: {speed} of {run}");
            } else {
                assert_eq!(jumps, 1, "addon off: holding jump jumps once");
            }
        }
    }

    #[test]
    fn double_jump_and_parachute_follow_the_plugins() {
        let defs = WeaponDefs::from_json(include_str!("../../../data/weapons.json")).unwrap().weapons;
        let w = BoxWorld::default().with([-4096.0, -4096.0, -64.0], [4096.0, 4096.0, 0.0]);
        let spawn = |on: bool| {
            let mut a = Actor::spawn(&w, Vec3::new(0.0, 0.0, 40.0), &defs);
            a.addons.flags = if on { addons::JUMP_PARACHUTE } else { 0 };
            a
        };
        let jump = |i: u32| if i == 0 { buttons::JUMP } else { 0 };
        for on in [false, true] {
            let (mut a, mut seq) = (spawn(on), 0);
            drive(&w, &defs, &mut a, &mut seq, 10, |_| 0);
            let ground = a.state.origin.z;
            // Second press 0.1 s in: inside the 0.2 s wait, nothing happens either way.
            let early = drive(&w, &defs, &mut a, &mut seq, 120, |i| if i == 0 || i == 6 { buttons::JUMP } else { 0 });
            assert!((early - ground - 45.0).abs() < 2.0, "{early}");
            // Fresh press near the apex (vz ≈ 0, falling): a full 268.33 jump.
            drive(&w, &defs, &mut a, &mut seq, 1, jump);
            let top = drive(&w, &defs, &mut a, &mut seq, 120, |i| if i == 19 { buttons::JUMP } else { 0 });
            if on {
                assert!((top - ground - 90.0).abs() < 3.0, "double jump apex {}", top - ground);
                // Holding the key doesn't fire it, and there is one per airtime.
                let held = drive(&w, &defs, &mut a, &mut seq, 120, |i| if i < 60 { buttons::JUMP } else { 0 });
                assert!((held - ground - 45.0).abs() < 2.0, "held {}", held - ground);
                // Rising, 0.25 s in: the apex is still first jump + one jump height (Torricelli).
                let rising = drive(&w, &defs, &mut a, &mut seq, 120, |i| if i == 0 || i == 16 { buttons::JUMP } else { 0 });
                assert!((rising - ground - 90.0).abs() < 3.0, "rising {}", rising - ground);
            } else {
                assert!((top - ground - 45.0).abs() < 2.0, "addon off: one jump");
            }
        }
        // Air jump speed cap: 1.2 × maxspeed, scaled to 0.8 of that.
        let mut a = spawn(true);
        a.state.origin.z = 500.0;
        a.state.velocity = Vec3::new(1000.0, 0.0, -10.0);
        a.addons.air_jumps = 1;
        let max = a.loadout.max_speed(&defs);
        let mut seq = 100;
        drive(&w, &defs, &mut a, &mut seq, 1, jump);
        assert!((a.state.velocity.x - 1.2 * max * 0.8).abs() < 5.0, "{}", a.state.velocity.x);
        // Parachute: hold E from high up; the fall settles at 100 u/s, and lets go on release.
        for on in [true, false] {
            let mut a = spawn(on);
            a.state.origin.z = 2000.0;
            let mut seq = 0;
            drive(&w, &defs, &mut a, &mut seq, if on { 200 } else { 60 }, |_| buttons::USE);
            if on {
                assert!((a.state.velocity.z + 100.0).abs() < 20.0 && a.addons.low_gravity, "{}", a.state.velocity.z);
                drive(&w, &defs, &mut a, &mut seq, 1, |_| 0);
                assert!(!a.addons.parachute && !a.addons.low_gravity);
            } else {
                assert!(a.state.velocity.z < -500.0, "addon off: free fall");
            }
        }
        // E still held on landing: the parachute closes on the ground and stays closed.
        let mut a = spawn(true);
        a.state.origin.z = 300.0;
        let mut seq = 0;
        drive(&w, &defs, &mut a, &mut seq, 30, |_| buttons::USE);
        assert!(a.addons.parachute, "open in the air");
        for _ in 0..600 {
            drive(&w, &defs, &mut a, &mut seq, 1, |_| buttons::USE);
            if a.state.on_ground {
                assert!(!a.addons.parachute && !a.addons.low_gravity, "closed on landing at seq {seq}");
            }
        }
        assert!(a.state.on_ground, "landed: {}", a.state.origin.z);
        // Still holding E: a new jump, or a step down, doesn't reopen it until E is let go.
        drive(&w, &defs, &mut a, &mut seq, 1, |_| buttons::USE | buttons::JUMP);
        let mut opened = false;
        for _ in 0..80 {
            drive(&w, &defs, &mut a, &mut seq, 1, |_| buttons::USE);
            opened |= a.addons.parachute;
        }
        assert!(!opened && a.state.on_ground, "E held from the ground keeps it shut");
        drive(&w, &defs, &mut a, &mut seq, 1, |_| 0);
        drive(&w, &defs, &mut a, &mut seq, 1, |_| buttons::JUMP);
        drive(&w, &defs, &mut a, &mut seq, 30, |_| 0);
        drive(&w, &defs, &mut a, &mut seq, 1, |_| buttons::USE);
        assert!(a.addons.parachute, "let go, jump, press E in the air: it opens");
        // Walking off a step with E held from the ground: no canopy.
        let stairs = BoxWorld::default().with([-4096.0, -4096.0, -64.0], [4096.0, 4096.0, 0.0]).with([-4096.0, -4096.0, 0.0], [0.0, 4096.0, 16.0]);
        let mut a = Actor::spawn(&stairs, Vec3::new(-100.0, 0.0, 60.0), &defs);
        a.addons.flags = addons::JUMP_PARACHUTE;
        let mut seq = 0;
        drive(&stairs, &defs, &mut a, &mut seq, 32, |_| 0); // settle on the step
        let mut opened = false;
        for _ in 0..200 {
            seq += 1;
            let c = PlayerCmd { forward: 1.0, buttons: buttons::USE, weapon: a.loadout.current as u8, ..Default::default() };
            run_cmd(&stairs, &defs, &mut a, &c, seq, &mut Vec::new());
            opened |= a.addons.parachute;
        }
        assert!(a.state.origin.x > 100.0 && !opened, "stepped down without a canopy: x {}", a.state.origin.x);
    }

    #[test]
    fn sanitize_clamps_hostile_input() {
        let c = PlayerCmd { forward: 50.0, side: f32::NAN, yaw: -90.0, pitch: 400.0, buttons: 0xFF, weapon: 9 }.sanitized(4);
        assert_eq!((c.forward, c.side, c.yaw, c.pitch, c.weapon), (1.0, 0.0, 270.0, 89.0, 0));
        assert_eq!(c.buttons, 127);
    }
}
