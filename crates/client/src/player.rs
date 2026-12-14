//! Local player: turns per-frame browser input into fixed 64 Hz commands, runs them through the
//! shared simulation (`sim::player::run_cmd`, the same code the server runs), and produces a
//! smoothly interpolated eye. Online, unacknowledged commands are kept so the state can be reset
//! to the server's and replayed (client-side prediction with reconciliation).

use glam::Vec3;
use sim::combat::{Stance, WeaponEvent};
use sim::player::{self as shared, run_cmd, Actor, PlayerCmd};
use sim::pmove::{PlayerState, TICK_DT};
use sim::trace::Collide;
use sim::weapons::WeaponDef;
use std::collections::VecDeque;

/// Button bits shared with TypeScript (`web/src/input.ts`).
pub mod buttons {
    pub const FORWARD: u32 = 1;
    pub const BACK: u32 = 2;
    pub const LEFT: u32 = 4;
    pub const RIGHT: u32 = 8;
    pub const JUMP: u32 = 16;
    pub const DUCK: u32 = 32;
    pub const WALK: u32 = 64;
    pub const ATTACK: u32 = 128;
    pub const RELOAD: u32 = 256;
    pub const ATTACK2: u32 = 512;
    pub const USE: u32 = 1024;
}

/// Seconds between death and respawn (offline; online the server decides, with the same delay).
pub const RESPAWN_DELAY: f32 = 3.0;
/// Eye height above the feet: standing 36+17, ducked 18+12, dead (view on the floor).
const EYE_STAND: f32 = 53.0;
const EYE_DUCK: f32 = 30.0;
const EYE_DEAD: f32 = 8.0;
/// Seconds for the view to travel between stand and duck heights (cosmetic only).
const EYE_BLEND_TIME: f32 = 0.15;
const NOCLIP_SPEED: f32 = 500.0;
/// Frames longer than this (tab in background) don't trigger a burst of catch-up ticks.
const MAX_FRAME: f32 = 0.25;
/// Prediction errors up to this distance are smoothed out visually; larger ones (respawns) snap.
const SMOOTH_MAX: f32 = 64.0;
/// Rate (1/s) at which a visual correction decays.
const SMOOTH_RATE: f32 = 15.0;

/// Movement events for sound.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MoveEvent {
    /// Left the ground moving at least `STEP_MIN_SPEED` (CS `PM_Jump`: a standing jump is silent).
    Jump,
    /// Downward speed at impact.
    Land(f32),
    Footstep,
}

/// CS: walking (shift) and crouching below this speed is silent.
const STEP_MIN_SPEED: f32 = 150.0;

/// Movement sound events of one player, from its state each tick (local) or frame (remote).
#[derive(Default)]
pub struct Steps {
    timer: f32,
    on_ground: bool,
    vz: f32,
}

impl Steps {
    pub fn update(&mut self, on_ground: bool, velocity: Vec3, ducked: bool, dt: f32, out: &mut Vec<MoveEvent>) {
        let speed = velocity.truncate().length();
        if self.on_ground && !on_ground && velocity.z > 200.0 && speed >= STEP_MIN_SPEED {
            out.push(MoveEvent::Jump);
        }
        if !self.on_ground && on_ground {
            out.push(MoveEvent::Land(-self.vz)); // as `sim::player::run_cmd`'s `landed`
            self.timer = 0.3;
        }
        (self.on_ground, self.vz) = (on_ground, velocity.z);
        if on_ground && speed >= STEP_MIN_SPEED && !ducked {
            self.timer -= dt;
            if self.timer <= 0.0 {
                out.push(MoveEvent::Footstep);
                self.timer = if speed >= 220.0 { 0.3 } else { 0.4 };
            }
        } else {
            self.timer = 0.0; // first step sounds immediately when starting to run
        }
    }
}

pub struct LocalPlayer {
    pub actor: Actor,
    /// Offline only (the server would not agree).
    pub noclip: bool,
    /// Weapon requested by the player; carried in every command.
    pub wanted_weapon: u8,
    prev_feet: Vec3,
    acc: f32,
    eye_height: f32,
    /// Buttons seen since the last tick, so taps between ticks (high frame rates) aren't lost.
    latched: u32,
    steps: Steps,
    /// Events from ticks run during the last `update`.
    pub events: Vec<MoveEvent>,
    /// Weapon events since the caller last drained them.
    pub weapon_events: Vec<WeaponEvent>,
    /// Tick of death while dead.
    pub died_at: Option<u64>,
    spawn: Vec3,
    /// Sequence number of the last command run (the player's clock).
    pub ticks: u64,
    /// Online: the server owns health, death and respawn; commands are kept until acknowledged.
    pub online: bool,
    pending: VecDeque<(u32, PlayerCmd)>,
    /// Commands generated since the last `take_outgoing`, starting at `outgoing_first`.
    outgoing: Vec<PlayerCmd>,
    outgoing_first: u32,
    /// Visual offset left by the last reconciliation; decays to zero.
    correction: Vec3,
    /// Last reconciliation error (units), for the perf overlay.
    pub last_error: f32,
}

fn feet(s: &PlayerState) -> Vec3 {
    s.origin - Vec3::Z * if s.ducked { 18.0 } else { 36.0 }
}

pub fn to_cmd(b: u32, yaw: f32, pitch: f32, weapon: u8) -> PlayerCmd {
    let axis = |pos: u32, neg: u32| (b & pos != 0) as i32 as f32 - (b & neg != 0) as i32 as f32;
    let mut btn = 0;
    for (from, to) in [
        (buttons::JUMP, shared::buttons::JUMP),
        (buttons::DUCK, shared::buttons::DUCK),
        (buttons::WALK, shared::buttons::WALK),
        (buttons::ATTACK, shared::buttons::ATTACK),
        (buttons::RELOAD, shared::buttons::RELOAD),
        (buttons::ATTACK2, shared::buttons::ATTACK2),
        (buttons::USE, shared::buttons::USE),
    ] {
        if b & from != 0 {
            btn |= to;
        }
    }
    PlayerCmd { forward: axis(buttons::FORWARD, buttons::BACK), side: axis(buttons::RIGHT, buttons::LEFT), yaw, pitch, buttons: btn, weapon }
}

impl LocalPlayer {
    pub fn spawn(world: &dyn Collide, origin: Vec3, defs: &[WeaponDef]) -> LocalPlayer {
        let actor = Actor::spawn(world, origin, defs);
        let wanted_weapon = actor.loadout.current as u8;
        LocalPlayer {
            prev_feet: feet(&actor.state),
            actor,
            noclip: false,
            wanted_weapon,
            acc: 0.0,
            eye_height: EYE_STAND,
            latched: 0,
            steps: Steps::default(),
            events: Vec::new(),
            weapon_events: Vec::new(),
            died_at: None,
            spawn: origin,
            ticks: 0,
            online: false,
            pending: VecDeque::new(),
            outgoing: Vec::new(),
            outgoing_first: 1,
            correction: Vec3::ZERO,
            last_error: 0.0,
        }
    }

    pub fn state(&self) -> &PlayerState {
        &self.actor.state
    }

    pub fn alive(&self) -> bool {
        self.actor.alive
    }

    pub fn stance(&self) -> Stance {
        self.actor.stance()
    }

    pub fn select(&mut self, defs: &[WeaponDef], i: usize) {
        if i < defs.len() && self.actor.loadout.owns(i) {
            self.wanted_weapon = i as u8;
        }
    }

    /// Key `slot` (1-5): switch by inventory slot, cycling within it (CS fast switch).
    pub fn select_slot(&mut self, defs: &[WeaponDef], slot: u8) {
        let mut l = self.actor.loadout.clone();
        l.current = self.wanted_weapon as usize; // cycle from what we asked for, not what's still deploying
        if let Some(i) = l.slot_pick(defs, slot) {
            self.wanted_weapon = i as u8;
        }
    }

    /// Q (CS `lastinv`): back to the previous weapon.
    pub fn select_last(&mut self, defs: &[WeaponDef]) {
        let last = self.actor.loadout.last;
        self.select(defs, last);
    }

    /// Mouse wheel.
    pub fn select_next(&mut self, defs: &[WeaponDef], dir: i32) {
        let mut l = self.actor.loadout.clone();
        l.current = self.wanted_weapon as usize;
        if let Some(i) = l.cycle(defs, dir) {
            self.wanted_weapon = i as u8;
        }
    }

    /// Offline damage (dev console). Online, damage comes from the server's state.
    pub fn damage(&mut self, amount: f32) {
        self.actor.damage(amount);
        self.track_death();
    }

    fn track_death(&mut self) {
        match (self.actor.alive, self.died_at) {
            (false, None) => self.died_at = Some(self.ticks),
            (true, Some(_)) => self.died_at = None,
            _ => {}
        }
    }

    /// Seconds until respawn while dead.
    /// How far arming the C4 has got (0..1), while it is.
    pub fn arming(&self) -> Option<f32> {
        self.actor.loadout.arming(sim::player::time_of(self.ticks as u32))
    }

    pub fn respawn_in(&self) -> f32 {
        self.died_at.map_or(0.0, |d| (RESPAWN_DELAY - (self.ticks - d) as f32 * TICK_DT).max(0.0))
    }

    fn respawn(&mut self, world: &dyn Collide, defs: &[WeaponDef]) {
        self.actor = Actor::spawn(world, self.spawn, defs);
        self.prev_feet = feet(&self.actor.state);
        self.died_at = None;
        self.eye_height = EYE_STAND;
    }

    /// Start predicting against a server: forget unacknowledged local history.
    pub fn go_online(&mut self) {
        self.online = true;
        self.noclip = false;
        self.pending.clear();
        self.outgoing.clear();
        self.outgoing_first = self.ticks as u32 + 1;
    }

    /// Commands to send: (first sequence, commands).
    pub fn take_outgoing(&mut self) -> (u32, Vec<PlayerCmd>) {
        let first = self.outgoing_first;
        let cmds = std::mem::take(&mut self.outgoing);
        self.outgoing_first = first + cmds.len() as u32;
        (first, cmds)
    }

    /// Adopt the server's state after command `ack` and replay newer commands silently.
    pub fn reconcile(&mut self, world: &dyn Collide, defs: &[WeaponDef], ack: u32, server: Actor) {
        while self.pending.front().is_some_and(|(s, _)| *s <= ack) {
            self.pending.pop_front();
        }
        let before = feet(&self.actor.state);
        // A weapon just given (bought) better than the one we want comes out, as CS does when the
        // new item outweighs the active one (`FShouldSwitchWeapon`): a primary over a pistol or knife.
        // A gun replacing the one we want (bought over it) comes out in its place.
        let gained = server.loadout.owned & !self.actor.loadout.owned;
        let wanted = self.wanted_weapon as usize;
        let want = defs.get(wanted).map_or(u8::MAX, |d| d.slot);
        let replaced = self.actor.loadout.owns(wanted) && !server.loadout.owns(wanted);
        if let Some(i) = (0..defs.len()).filter(|&i| gained & (1 << i) != 0).min_by_key(|&i| defs[i].slot).filter(|&i| (defs[i].slot < want && !replaced) || (replaced && defs[i].slot == want)) {
            self.wanted_weapon = i as u8;
        }
        self.actor = server;
        let mut sink = Vec::new();
        for (seq, cmd) in &self.pending {
            run_cmd(world, defs, &mut self.actor, cmd, *seq, &mut sink);
            sink.clear();
        }
        let after = feet(&self.actor.state);
        let err = before - after;
        self.last_error = err.length();
        if self.last_error < SMOOTH_MAX {
            // Keep the rendered eye where it was and let the difference decay.
            self.correction += err;
            self.prev_feet -= err;
        } else {
            self.correction = Vec3::ZERO;
            self.prev_feet = after;
        }
        self.track_death();
    }

    /// Run as many fixed ticks as `dt` covers; return the interpolated eye position.
    pub fn update(&mut self, world: &dyn Collide, defs: &[WeaponDef], dt: f32, b: u32, yaw: f32, pitch: f32) -> Vec3 {
        let dt = dt.clamp(0.0, MAX_FRAME);
        self.acc += dt;
        self.latched |= b;
        self.events.clear();
        while self.acc >= TICK_DT {
            self.acc -= TICK_DT;
            let held = b | self.latched;
            self.latched = 0;
            self.ticks += 1;
            let seq = self.ticks as u32;
            if !self.online && self.died_at.is_some_and(|d| (self.ticks - d) as f32 * TICK_DT >= RESPAWN_DELAY) {
                self.respawn(world, defs);
            }
            // Wanting a weapon we no longer carry (dropped, or a new round's loadout): follow the
            // one in hand, so a later pickup doesn't switch to it unasked.
            if !self.actor.loadout.owns(self.wanted_weapon as usize) {
                self.wanted_weapon = self.actor.loadout.current as u8;
            }
            let cmd = to_cmd(held, yaw, pitch, self.wanted_weapon);
            self.prev_feet = feet(&self.actor.state);
            if self.noclip {
                self.fly(&cmd, held);
            } else {
                let before = self.actor.state;
                run_cmd(world, defs, &mut self.actor, &cmd, seq, &mut self.weapon_events);
                // From the tick's own start state, not a reconciliation in between.
                (self.steps.on_ground, self.steps.vz) = (before.on_ground, before.velocity.z);
                let s = &self.actor.state;
                self.steps.update(s.on_ground, s.velocity, s.ducked, TICK_DT, &mut self.events);
            }
            if self.online {
                self.pending.push_back((seq, cmd));
                self.outgoing.push(cmd);
            }
            self.track_death();
        }
        self.correction *= (-SMOOTH_RATE * dt).exp();
        let target = if !self.alive() {
            EYE_DEAD
        } else if self.actor.state.ducked {
            EYE_DUCK
        } else {
            EYE_STAND
        };
        let step = (EYE_STAND - EYE_DUCK) / EYE_BLEND_TIME * dt;
        self.eye_height += (target - self.eye_height).clamp(-step, step);
        let alpha = self.acc / TICK_DT;
        self.prev_feet.lerp(feet(&self.actor.state), alpha) + self.correction + Vec3::Z * self.eye_height
    }

    fn fly(&mut self, cmd: &PlayerCmd, b: u32) {
        let (p, y) = (cmd.pitch.to_radians(), cmd.yaw.to_radians());
        let fwd = Vec3::new(p.cos() * y.cos(), p.cos() * y.sin(), -p.sin());
        let right = Vec3::new(y.sin(), -y.cos(), 0.0);
        let mut wish = fwd * cmd.forward + right * cmd.side;
        wish.z += (b & buttons::JUMP != 0) as i32 as f32 - (b & buttons::DUCK != 0) as i32 as f32;
        let speed = if b & buttons::WALK != 0 { NOCLIP_SPEED * 0.4 } else { NOCLIP_SPEED };
        let s = &mut self.actor.state;
        s.origin += wish.normalize_or_zero() * speed * TICK_DT;
        s.velocity = Vec3::ZERO;
        s.on_ground = false;
        s.ducked = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sim::boxworld::BoxWorld;
    use sim::combat::MAX_HEALTH;

    fn defs() -> &'static [WeaponDef] {
        static DEFS: std::sync::OnceLock<Vec<WeaponDef>> = std::sync::OnceLock::new();
        DEFS.get_or_init(|| sim::weapons::WeaponDefs::from_json(include_str!("../../../data/weapons.json")).unwrap().weapons)
    }

    fn floor() -> BoxWorld {
        BoxWorld::default().with([-4096.0, -4096.0, -64.0], [4096.0, 4096.0, 0.0])
    }

    #[test]
    fn tick_count_is_frame_rate_independent() {
        let w = floor();
        for fps in [30.0, 60.0, 144.0, 240.0] {
            let mut p = LocalPlayer::spawn(&w, Vec3::new(0.0, 0.0, 40.0), defs());
            for _ in 0..(fps as u32 * 2) {
                p.update(&w, defs(), 1.0 / fps, buttons::FORWARD, 0.0, 0.0);
            }
            assert!((127..=129).contains(&p.ticks), "{fps} fps: {} ticks in 2s", p.ticks);
        }
    }

    #[test]
    fn interpolated_eye_moves_smoothly() {
        let w = floor();
        let mut p = LocalPlayer::spawn(&w, Vec3::new(0.0, 0.0, 40.0), defs());
        for _ in 0..120 {
            p.update(&w, defs(), 1.0 / 144.0, 0, 0.0, 0.0); // settle on the floor
        }
        let mut last = p.update(&w, defs(), 1.0 / 144.0, buttons::FORWARD, 0.0, 0.0);
        for _ in 0..288 {
            let e = p.update(&w, defs(), 1.0 / 144.0, buttons::FORWARD, 0.0, 0.0);
            assert!(e.x >= last.x - 1e-3, "eye went backwards: {} -> {}", last.x, e.x);
            assert!(e.x - last.x < 250.0 / 144.0 * 1.5, "eye jumped: {}", e.x - last.x);
            last = e;
        }
        assert!((last.z - 53.0).abs() < 0.1, "standing eye height {}", last.z);
    }

    #[test]
    fn jump_tap_between_ticks_is_not_lost() {
        let w = floor();
        let mut p = LocalPlayer::spawn(&w, Vec3::new(0.0, 0.0, 40.0), defs());
        for _ in 0..240 {
            p.update(&w, defs(), 1.0 / 240.0, 0, 0.0, 0.0);
        }
        // At 240 fps a tick runs every ~4 frames; tap jump for a single frame.
        let ticks = p.ticks;
        p.update(&w, defs(), 1.0 / 240.0, buttons::JUMP, 0.0, 0.0);
        while p.ticks == ticks {
            p.update(&w, defs(), 1.0 / 240.0, 0, 0.0, 0.0);
        }
        assert!(p.actor.state.velocity.z > 200.0, "tap produced a jump: {:?}", p.actor.state.velocity);
    }

    #[test]
    fn footsteps_only_when_running() {
        let w = floor();
        let count = |b: u32| {
            let mut p = LocalPlayer::spawn(&w, Vec3::new(0.0, 0.0, 40.0), defs());
            for _ in 0..60 {
                p.update(&w, defs(), 1.0 / 60.0, 0, 0.0, 0.0);
            }
            let mut n = 0;
            for _ in 0..180 {
                p.update(&w, defs(), 1.0 / 60.0, b, 0.0, 0.0);
                n += p.events.iter().filter(|e| **e == MoveEvent::Footstep).count();
            }
            n
        };
        let run = count(buttons::FORWARD);
        assert!((9..=11).contains(&run), "~3.3 steps/s running for 3s: {run}");
        assert_eq!(count(buttons::FORWARD | buttons::WALK), 0, "shift-walk is silent");
        assert_eq!(count(buttons::FORWARD | buttons::DUCK), 0, "crouch-walk is silent");
    }

    #[test]
    fn duck_lowers_view_gradually() {
        let w = floor();
        let mut p = LocalPlayer::spawn(&w, Vec3::new(0.0, 0.0, 40.0), defs());
        for _ in 0..120 {
            p.update(&w, defs(), 1.0 / 120.0, 0, 0.0, 0.0);
        }
        let first = p.update(&w, defs(), 1.0 / 120.0, buttons::DUCK, 0.0, 0.0).z;
        assert!(first > 50.0, "view does not snap down: {first}");
        for _ in 0..60 {
            p.update(&w, defs(), 1.0 / 120.0, buttons::DUCK, 0.0, 0.0);
        }
        let settled = p.update(&w, defs(), 1.0 / 120.0, buttons::DUCK, 0.0, 0.0).z;
        assert!((settled - 30.0).abs() < 0.1, "ducked eye height {settled}");
    }

    #[test]
    fn fatal_fall_kills_and_respawns_with_full_loadout() {
        let w = floor();
        let mut p = LocalPlayer::spawn(&w, Vec3::new(0.0, 0.0, 40.0), defs());
        let gun = p.actor.loadout.current;
        let full = p.actor.loadout.weapons[gun].clip;
        p.actor.loadout.weapons[gun].clip = 3;
        // Drop from 1000 units: ~1265 u/s at impact, well past fatal.
        p.actor.state.origin.z = 1000.0;
        for _ in 0..120 {
            p.update(&w, defs(), 1.0 / 60.0, buttons::FORWARD | buttons::ATTACK, 0.0, 0.0);
        }
        assert!(!p.alive() && p.actor.health == 0.0);
        let frozen = p.actor.state.origin;
        p.weapon_events.clear();
        for _ in 0..60 {
            p.update(&w, defs(), 1.0 / 60.0, buttons::FORWARD | buttons::ATTACK, 0.0, 0.0);
        }
        assert_eq!(p.actor.state.origin, frozen, "dead players don't move");
        assert!(p.weapon_events.is_empty(), "or shoot");
        for _ in 0..(RESPAWN_DELAY * 60.0) as usize {
            p.update(&w, defs(), 1.0 / 60.0, 0, 0.0, 0.0);
        }
        assert!(p.alive() && p.actor.health == MAX_HEALTH);
        assert_eq!(p.actor.loadout.weapons[gun].clip, full);
        assert!(p.actor.state.origin.z < 100.0, "back at the spawn point");
    }

    #[test]
    fn small_falls_are_free_and_attack_taps_fire() {
        let w = floor();
        let mut p = LocalPlayer::spawn(&w, Vec3::new(0.0, 0.0, 150.0), defs());
        for _ in 0..120 {
            p.update(&w, defs(), 1.0 / 240.0, 0, 0.0, 0.0);
        }
        assert_eq!(p.actor.health, MAX_HEALTH);
        p.weapon_events.clear();
        p.update(&w, defs(), 1.0 / 240.0, buttons::ATTACK, 0.0, 0.0);
        for _ in 0..8 {
            p.update(&w, defs(), 1.0 / 240.0, 0, 0.0, 0.0);
        }
        // One trigger pull: one shot (several pellets if the gun in hand is a shotgun).
        assert!(!p.weapon_events.is_empty() && p.weapon_events.iter().all(|e| matches!(e, WeaponEvent::Fire { .. })), "{:?}", p.weapon_events);
        assert_eq!(p.weapon_events.iter().filter(|e| matches!(e, WeaponEvent::Fire { pellet: 0, .. })).count(), 1);
    }

    /// A fake server: runs the same commands on its own copy, acknowledging with a delay.
    #[test]
    fn prediction_matches_server_and_reconciles_corrections() {
        let w = floor();
        let mut p = LocalPlayer::spawn(&w, Vec3::new(0.0, 0.0, 40.0), defs());
        p.go_online();
        let mut server = p.actor.clone();
        let mut inbox: VecDeque<(u32, PlayerCmd)> = VecDeque::new();
        let mut sink = Vec::new();
        for frame in 0..400u32 {
            let b = buttons::FORWARD | if frame % 60 < 30 { buttons::LEFT } else { buttons::RIGHT } | if frame % 50 == 0 { buttons::JUMP } else { 0 };
            p.update(&w, defs(), 1.0 / 90.0, b, frame as f32 * 0.5, 0.0);
            let (first, cmds) = p.take_outgoing();
            inbox.extend(cmds.into_iter().enumerate().map(|(i, c)| (first + i as u32, c)));
            // The server runs commands ~100 ms late and answers every few frames.
            while inbox.len() > 6 {
                let (seq, c) = inbox.pop_front().unwrap();
                run_cmd(&w, defs(), &mut server, &c, seq, &mut sink);
                if seq % 3 == 0 {
                    p.reconcile(&w, defs(), seq, server.clone());
                    assert!(p.last_error < 1e-3, "identical simulation predicts exactly: error {}", p.last_error);
                }
            }
        }
        // The server disagrees (e.g. we were hit by knockback): the client adopts it and replays.
        let ack = p.ticks as u32 - inbox.len() as u32;
        server.state.origin.x += 10.0;
        let predicted = p.actor.state.origin;
        p.reconcile(&w, defs(), ack, server.clone());
        assert!((p.actor.state.origin.x - predicted.x - 10.0).abs() < 1.0, "replayed from the corrected state");
        assert!((p.last_error - 10.0).abs() < 1.0);
        // Rendering doesn't jump: the correction is absorbed and then decays.
        let e0 = p.update(&w, defs(), 0.0, 0, 0.0, 0.0);
        assert!((e0.x - (predicted.x)).abs() < 2.0, "no visual snap: {} vs {}", e0.x, predicted.x);
        for _ in 0..60 {
            p.update(&w, defs(), 1.0 / 60.0, 0, 0.0, 0.0);
        }
        assert!(p.correction.length() < 0.01);
    }

    #[test]
    fn a_bought_primary_comes_out_but_a_pistol_does_not() {
        let w = floor();
        let d = defs();
        let id = |n: &str| d.iter().position(|x| x.id == n).unwrap();
        let mut p = LocalPlayer::spawn(&w, Vec3::new(0.0, 0.0, 40.0), d);
        p.go_online();
        let mut server = p.actor.clone();
        server.loadout.strip();
        for n in ["knife", "usp"] {
            server.loadout.give(d, id(n));
        }
        server.loadout.current = id("usp");
        p.reconcile(&w, d, 0, server.clone());
        p.update(&w, d, 1.0 / 60.0, 0, 0.0, 0.0);
        assert_eq!(p.wanted_weapon as usize, id("usp"));
        server.loadout.give(d, id("m4a1"));
        p.reconcile(&w, d, 0, server.clone());
        assert_eq!(p.wanted_weapon as usize, id("m4a1"), "a primary outranks the pistol");
        server.loadout.give(d, id("deagle"));
        p.reconcile(&w, d, 0, server.clone());
        assert_eq!(p.wanted_weapon as usize, id("m4a1"), "a pistol doesn't replace the rifle in hand");
        // Buying a rifle over the rifle in hand: the new one comes out, not the pistol.
        server.loadout.give(d, id("famas"));
        p.reconcile(&w, d, 0, server.clone());
        assert_eq!(p.wanted_weapon as usize, id("famas"));
    }
}
