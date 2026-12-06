//! Authoritative game state, independent of networking: players join, send commands and leave;
//! `tick` advances the world at 64 Hz and returns the messages to send.

use formats::mdl::Mdl;
use glam::{Mat4, Vec3};
use sim::combat::{group, hit_damage, hitscan, Target, WeaponEvent};
use sim::player::{run_cmd, time_of, Actor, PlayerCmd};
use sim::playeranim::{death_sequence, AnimInput, AnimScratch, PlayerAnim, DEATH_SEQUENCES};
use sim::pmove::{TICK_DT, TICK_RATE};
use sim::solids::WithPlayers;
use sim::protocol::{team, ClientMsg, GameEvent, PlayerSnap, ScoreEntry, ServerMsg, Snapshot, MAX_NAME, MAX_PLAYERS, SNAPSHOT_EVERY, VERSION};
use sim::trace::Collide;
use sim::weapons::WeaponDef;
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;

pub const RESPAWN_TICKS: u32 = 3 * TICK_RATE;
/// Lag compensation rewinds at most this far (ticks).
pub const MAX_UNLAG: u32 = TICK_RATE / 2;
/// Commands a client may run ahead of real time (absorbs jitter; beyond it is speed hacking).
const CMD_SLACK: u64 = TICK_RATE as u64;
const MAX_CMDS_PER_TICK: usize = 8;
const MAX_QUEUE: usize = 128;
/// Kill-feed / weapon id used for falls.
pub const WORLD: u8 = 255;

/// Everything the server loads once: collision, weapons, player models (for hitboxes), spawns.
pub struct Assets {
    pub world: Box<dyn Collide + Send>,
    pub defs: Vec<WeaponDef>,
    /// Indexed by the model number sent to clients: terror, leet (T), urban, gign (CT).
    pub models: Vec<Mdl>,
    /// Spawn points per team.
    pub spawns: [Vec<Vec3>; 2],
    pub map_hash: u64,
    pub weapons_hash: u64,
}

#[derive(Clone, Copy)]
struct History {
    tick: u32,
    origin: Vec3,
    velocity: Vec3,
    yaw: f32,
    pitch: f32,
    ducked: bool,
    alive: bool,
    weapon: usize,
    anim: PlayerAnim,
}

struct Player {
    name: String,
    team: u8,
    model: u8,
    actor: Actor,
    /// Highest command sequence received / applied.
    last_queued: u32,
    last_seq: u32,
    queue: VecDeque<(u32, PlayerCmd, f64)>,
    last_cmd: PlayerCmd,
    joined_tick: u32,
    cmds_run: u64,
    died_tick: Option<u32>,
    death_seq: u8,
    anim: PlayerAnim,
    history: VecDeque<History>,
    kills: u16,
    deaths: u16,
    ping_ms: u16,
}

pub struct Game {
    a: Rc<Assets>,
    players: BTreeMap<u8, Player>,
    pub tick: u32,
    events: Vec<GameEvent>,
    rng: u32,
    spawn_cursor: [usize; 2],
    scratch: AnimScratch,
    bones: Vec<Vec<Mat4>>,
}

fn clean_name(raw: &str) -> String {
    let s: String = raw.chars().filter(|c| !c.is_control()).take(MAX_NAME).collect();
    let s = s.trim().to_string();
    if s.is_empty() {
        "player".into()
    } else {
        s
    }
}

fn lerp_angle(a: f32, b: f32, t: f32) -> f32 {
    let d = (b - a + 540.0).rem_euclid(360.0) - 180.0;
    a + d * t
}

impl Game {
    /// `a` is shared by every room on the server.
    pub fn new(a: Rc<Assets>) -> Game {
        Game { a, players: BTreeMap::new(), tick: 0, events: Vec::new(), rng: 0x1234_5678, spawn_cursor: [0, 0], scratch: AnimScratch::default(), bones: Vec::new() }
    }

    pub fn player_count(&self) -> usize {
        self.players.len()
    }

    fn random(&mut self) -> u32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        self.rng
    }

    /// Next free spawn of `team` (round robin, skipping spots a living player stands on).
    fn spawn_point(&mut self, team: u8) -> Vec3 {
        let list = &self.a.spawns[team as usize];
        if list.is_empty() {
            return Vec3::ZERO;
        }
        for _ in 0..list.len() {
            let p = list[self.spawn_cursor[team as usize] % list.len()];
            self.spawn_cursor[team as usize] += 1;
            if !self.players.values().any(|o| o.actor.alive && o.actor.state.origin.distance(p) < 64.0) {
                return p;
            }
        }
        list[self.spawn_cursor[team as usize] % list.len()]
    }

    /// Handle a Hello. Returns the new player id and the Welcome, or a rejection reason.
    pub fn join(&mut self, hello: &ClientMsg) -> Result<(u8, ServerMsg), String> {
        let ClientMsg::Hello { version, map_hash, weapons_hash, name, .. } = hello else {
            return Err("expected hello".into());
        };
        if *version != VERSION {
            return Err(format!("protocol version {version}, server runs {VERSION}"));
        }
        if *map_hash != self.a.map_hash {
            return Err("map differs from the server's".into());
        }
        if *weapons_hash != self.a.weapons_hash {
            return Err("weapon data differs from the server's".into());
        }
        let id = (0..MAX_PLAYERS as u8).find(|i| !self.players.contains_key(i)).ok_or("server full")?;
        let count = |t| self.players.values().filter(|p| p.team == t).count();
        let team = if count(team::T) <= count(team::CT) { team::T } else { team::CT };
        let name = self.unique_name(name, id);
        let origin = self.spawn_point(team);
        let actor = Actor::spawn(&*self.a.world, origin, &self.a.defs);
        self.players.insert(
            id,
            Player {
                name,
                team,
                model: team * 2 + id % 2,
                actor,
                last_queued: 0,
                last_seq: 0,
                queue: VecDeque::new(),
                last_cmd: PlayerCmd::default(),
                joined_tick: self.tick,
                cmds_run: 0,
                died_tick: None,
                death_seq: 0,
                anim: PlayerAnim::default(),
                history: VecDeque::new(),
                kills: 0,
                deaths: 0,
                ping_ms: 0,
            },
        );
        Ok((id, ServerMsg::Welcome { id, team, tick: self.tick, room: String::new() }))
    }

    /// `raw` cleaned, with `(id)` appended if another player already has it.
    fn unique_name(&self, raw: &str, id: u8) -> String {
        let name = clean_name(raw);
        if self.players.iter().any(|(&other, p)| other != id && p.name == name) {
            format!("{}({id})", name.chars().take(MAX_NAME - 4).collect::<String>())
        } else {
            name
        }
    }

    pub fn leave(&mut self, id: u8) {
        self.players.remove(&id);
    }

    /// Handle a post-join message. Pings are answered directly (returned).
    pub fn message(&mut self, id: u8, m: ClientMsg) -> Option<ServerMsg> {
        if let ClientMsg::Rename { name } = &m {
            let name = self.unique_name(name, id);
            self.players.get_mut(&id)?.name = name;
            return None;
        }
        let p = self.players.get_mut(&id)?;
        match m {
            ClientMsg::Hello { .. } | ClientMsg::Rename { .. } => None,
            ClientMsg::Ping { client_time, rtt_ms } => {
                p.ping_ms = rtt_ms;
                Some(ServerMsg::Pong { client_time })
            }
            ClientMsg::Input { view_tick, first_seq, cmds } => {
                for (i, c) in cmds.into_iter().enumerate() {
                    let seq = first_seq.wrapping_add(i as u32);
                    // Commands arrive in order over WebSocket; anything not newer is a duplicate.
                    if seq <= p.last_queued {
                        continue;
                    }
                    p.last_queued = seq;
                    if p.queue.len() >= MAX_QUEUE {
                        p.queue.pop_front();
                    }
                    p.queue.push_back((seq, c.sanitized(self.a.defs.len()), view_tick));
                }
                None
            }
        }
    }

    /// Pose of player `p` at fractional server tick `t` from its history (lag compensation).
    fn pose_at(&self, p: &Player, t: f64, out: &mut Vec<Mat4>, scratch: &mut AnimScratch) -> bool {
        let h = &p.history;
        let Some(last) = h.back() else { return false };
        let i = h.partition_point(|e| (e.tick as f64) <= t);
        let (a, b) = if i == 0 { (h[0], h[0]) } else if i >= h.len() { (*last, *last) } else { (h[i - 1], h[i]) };
        let f = if b.tick > a.tick { ((t - a.tick as f64) / (b.tick - a.tick) as f64).clamp(0.0, 1.0) as f32 } else { 0.0 };
        let near = if f < 0.5 { a } else { b };
        if !near.alive {
            return false;
        }
        let input = AnimInput {
            origin: a.origin.lerp(b.origin, f),
            yaw: lerp_angle(a.yaw, b.yaw, f),
            pitch: a.pitch + (b.pitch - a.pitch) * f,
            velocity: a.velocity.lerp(b.velocity, f),
            ducked: near.ducked,
            on_ground: true, // advance-only
            reloading: false,
            anim_ext: &self.a.defs[near.weapon].anim_ext,
        };
        near.anim.pose(&self.a.models[p.model as usize], &input, scratch, out);
        true
    }

    /// Resolve one shot by `shooter` as seen at `view_tick`.
    /// Origin and yaw of player `p` at fractional tick `t` (nearest history entry).
    fn placement_at(p: &Player, t: f64) -> Option<(Vec3, f32)> {
        let i = p.history.partition_point(|e| (e.tick as f64) <= t);
        p.history.get(i.saturating_sub(1)).or(p.history.back()).map(|h| (h.origin, h.yaw))
    }

    #[allow(clippy::too_many_arguments)] // one shot's full description
    fn shoot(&mut self, shooter: u8, shooter_team: u8, weapon: usize, alt: bool, origin: Vec3, dir: Vec3, view_tick: f64) {
        let now = self.tick as f64;
        let t = view_tick.clamp(now - MAX_UNLAG as f64, now);
        let mut ids = Vec::new();
        let mut bones = std::mem::take(&mut self.bones);
        let mut scratch = std::mem::take(&mut self.scratch);
        for (&id, p) in &self.players {
            if id == shooter {
                continue;
            }
            if bones.len() <= ids.len() {
                bones.push(Vec::new());
            }
            if self.pose_at(p, t, &mut bones[ids.len()], &mut scratch) {
                ids.push(id);
            }
        }
        let targets = ids.iter().zip(&bones).map(|(&id, b)| Target { id: id as usize, hitboxes: &self.a.models[self.players[&id].model as usize].hitboxes, bones: b });
        let c = self.a.defs[weapon].mode(alt).combat;
        let hit = hitscan(&*self.a.world, targets, origin, dir, c.range);
        let mut dmg = hit.target.map(|(_, g)| hit_damage(c, hit.distance, g));
        // CS knife backstab: the victim faces away from the attacker (2D dot of their facing with
        // the attacker-to-victim line > 0.8), at the time the attacker saw them.
        if let (Some(mult), Some((victim, _)), Some(d)) = (c.backstab, hit.target, dmg.as_mut()) {
            if let Some((at, yaw)) = self.players.get(&(victim as u8)).and_then(|v| Self::placement_at(v, t)) {
                let los = (at - origin).truncate().normalize_or_zero();
                let facing = glam::Vec2::from_angle(yaw.to_radians());
                if los.dot(facing) > 0.8 {
                    *d *= mult;
                }
            }
        }
        self.bones = bones;
        self.scratch = scratch;

        let (Some((victim, g)), Some(dmg)) = (hit.target, dmg) else { return };
        let victim = victim as u8;
        let variant = self.random();
        let Some(v) = self.players.get_mut(&victim) else { return };
        if v.team == shooter_team {
            return; // no friendly fire: teammates block bullets but take no damage
        }
        let ducked = v.actor.state.ducked;
        let killed = v.actor.damage(dmg);
        self.events.push(GameEvent::Hit { attacker: shooter, victim, group: g as i8, damage: dmg });
        if killed {
            self.kill(victim, shooter, weapon as u8, g, ducked, variant);
        }
    }

    fn kill(&mut self, victim: u8, killer: u8, weapon: u8, hit_group: i32, ducked: bool, variant: u32) {
        let tick = self.tick;
        if let Some(v) = self.players.get_mut(&victim) {
            v.deaths += 1;
            v.died_tick = Some(tick);
            v.death_seq = death_sequence(hit_group, ducked, variant);
            v.anim.die(&self.a.models[v.model as usize], DEATH_SEQUENCES[v.death_seq as usize]);
        }
        if killer != victim {
            if let Some(k) = self.players.get_mut(&killer) {
                k.kills += 1;
            }
        }
        self.events.push(GameEvent::Kill { killer, victim, weapon, headshot: hit_group == group::HEAD });
    }

    fn run_commands(&mut self, id: u8) {
        let mut weapon_events = Vec::new();
        let mut shots = Vec::new();
        let mut fell = false;
        // Other living players, solid to this one (positions as of the start of its moves).
        let others: Vec<(Vec3, bool)> = self.players.iter().filter(|(&o, p)| o != id && p.actor.alive).map(|(_, p)| (p.actor.state.origin, p.actor.state.ducked)).collect();
        {
            let world = WithPlayers::new(&*self.a.world, others);
            let Some(p) = self.players.get_mut(&id) else { return };
            let budget = (self.tick - p.joined_tick) as u64 + CMD_SLACK;
            for _ in 0..MAX_CMDS_PER_TICK {
                if p.cmds_run >= budget {
                    break;
                }
                let Some((seq, cmd, view_tick)) = p.queue.pop_front() else { break };
                p.cmds_run += 1;
                p.last_seq = seq;
                p.last_cmd = cmd;
                weapon_events.clear();
                let r = run_cmd(&world, &self.a.defs, &mut p.actor, &cmd, seq, &mut weapon_events);
                for e in &weapon_events {
                    if let WeaponEvent::Fire { weapon, origin, dir, alt } = *e {
                        shots.push((weapon, origin, dir, alt, view_tick));
                    }
                }
                if r.fell_to_death {
                    fell = true;
                    break;
                }
            }
        }
        let team = self.players[&id].team;
        for (weapon, origin, dir, alt, view_tick) in shots {
            if let Some(p) = self.players.get_mut(&id) {
                p.anim.fire();
            }
            self.events.push(GameEvent::Shot { player: id, weapon: weapon as u8, alt, origin, dir });
            self.shoot(id, team, weapon, alt, origin, dir, view_tick);
        }
        if fell {
            let variant = self.random();
            self.kill(id, id, WORLD, 0, false, variant);
        }
    }

    fn respawn(&mut self, id: u8) {
        let Some(team) = self.players.get(&id).map(|p| p.team) else { return };
        let origin = self.spawn_point(team);
        let mut actor = Actor::spawn(&*self.a.world, origin, &self.a.defs);
        let p = self.players.get_mut(&id).expect("present");
        // Keep the player's clock: weapon timers are measured in its command sequence.
        let mut ev = Vec::new();
        actor.loadout.current = usize::MAX;
        actor.loadout.select(&self.a.defs, p.last_cmd.weapon as usize, time_of(p.last_seq), &mut ev);
        p.actor = actor;
        p.died_tick = None;
        p.anim = PlayerAnim::default();
    }

    /// Advance one tick; returns (player id, message) pairs to send.
    pub fn tick(&mut self) -> Vec<(u8, ServerMsg)> {
        self.tick += 1;
        let ids: Vec<u8> = self.players.keys().copied().collect();
        for &id in &ids {
            self.run_commands(id);
        }
        for &id in &ids {
            if self.players[&id].died_tick.is_some_and(|d| self.tick - d >= RESPAWN_TICKS) {
                self.respawn(id);
            }
        }
        // Animation clocks and lag-compensation history.
        let tick = self.tick;
        for p in self.players.values_mut() {
            let s = &p.actor.state;
            let weapon = p.actor.loadout.current.min(self.a.defs.len() - 1);
            let reloading = p.actor.loadout.weapons.get(weapon).is_some_and(|w| w.reloading());
            let input = AnimInput {
                origin: s.origin,
                yaw: p.last_cmd.yaw,
                pitch: p.last_cmd.pitch,
                velocity: s.velocity,
                ducked: s.ducked,
                on_ground: s.on_ground,
                reloading,
                anim_ext: &self.a.defs[weapon].anim_ext,
            };
            p.anim.advance(&self.a.models[p.model as usize], &input, TICK_DT);
            p.history.push_back(History { tick, origin: s.origin, velocity: s.velocity, yaw: input.yaw, pitch: input.pitch, ducked: s.ducked, alive: p.actor.alive, weapon, anim: p.anim });
            while p.history.len() > (MAX_UNLAG + 2) as usize {
                p.history.pop_front();
            }
        }

        let mut out = Vec::new();
        if self.tick.is_multiple_of(SNAPSHOT_EVERY) {
            let all: Vec<PlayerSnap> = self
                .players
                .iter()
                .map(|(&id, p)| PlayerSnap {
                    id,
                    team: p.team,
                    model: p.model,
                    origin: p.actor.state.origin,
                    velocity: p.actor.state.velocity,
                    yaw: p.last_cmd.yaw,
                    pitch: p.last_cmd.pitch,
                    ducked: p.actor.state.ducked,
                    alive: p.actor.alive,
                    on_ground: p.actor.state.on_ground,
                    reloading: p.actor.loadout.weapons.get(p.actor.loadout.current).is_some_and(|w| w.reloading()),
                    weapon: p.actor.loadout.current as u8,
                    death_seq: p.death_seq,
                })
                .collect();
            let events = std::mem::take(&mut self.events);
            for (&id, p) in &self.players {
                let players = all.iter().filter(|s| s.id != id).cloned().collect();
                out.push((id, ServerMsg::Snapshot(Snapshot { tick: self.tick, ack_seq: p.last_seq, you: Some(p.actor.clone()), players, events: events.clone() })));
            }
        }
        if self.tick.is_multiple_of(TICK_RATE) {
            let scores: Vec<ScoreEntry> = self.players.iter().map(|(&id, p)| ScoreEntry { id, team: p.team, name: p.name.clone(), kills: p.kills, deaths: p.deaths, ping_ms: p.ping_ms }).collect();
            for &id in self.players.keys() {
                out.push((id, ServerMsg::Scores(scores.clone())));
            }
        }
        out
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use sim::boxworld::BoxWorld;
    use sim::player::buttons;
    use sim::weapons::WeaponDefs;

    const JSON: &str = include_str!("../../../data/weapons.json");

    pub(crate) fn assets() -> Option<Assets> {
        let mut models = Vec::new();
        for m in ["terror", "leet", "urban", "gign"] {
            let p = format!("{}/../../assets/models/players/{m}/{m}.mdl", env!("CARGO_MANIFEST_DIR"));
            let Ok(d) = std::fs::read(&p) else {
                eprintln!("SKIP: {p}");
                return None;
            };
            models.push(Mdl::parse(&d).unwrap());
        }
        // A floor; T spawns on the west, CT spawns 500 units east, facing each other.
        let world = BoxWorld::default().with([-4096.0, -4096.0, -64.0], [4096.0, 4096.0, 0.0]);
        Some(Assets {
            world: Box::new(world),
            defs: WeaponDefs::from_json(JSON).unwrap().weapons,
            models,
            spawns: [vec![Vec3::new(0.0, 0.0, 37.0), Vec3::new(0.0, 100.0, 37.0)], vec![Vec3::new(500.0, 0.0, 37.0), Vec3::new(500.0, 100.0, 37.0)]],
            map_hash: 1,
            weapons_hash: 2,
        })
    }

    pub(crate) fn hello(name: &str) -> ClientMsg {
        ClientMsg::Hello { version: VERSION, map_hash: 1, weapons_hash: 2, name: name.into(), room: String::new() }
    }

    /// Send one command per tick for `ticks` ticks from each listed player; returns all events.
    fn play(g: &mut Game, ticks: u32, mut cmd_for: impl FnMut(u8, u32) -> PlayerCmd, ids: &[u8], view_lag: f64) -> Vec<GameEvent> {
        let mut events = Vec::new();
        for _ in 0..ticks {
            for &id in ids {
                let seq = g.players[&id].last_queued + 1;
                let view_tick = g.tick as f64 - view_lag;
                g.message(id, ClientMsg::Input { view_tick, first_seq: seq, cmds: vec![cmd_for(id, seq)] });
            }
            for (_, m) in g.tick() {
                if let ServerMsg::Snapshot(s) = m {
                    for e in s.events {
                        if !events.contains(&e) || matches!(e, GameEvent::Shot { .. }) {
                            events.push(e);
                        }
                    }
                }
            }
        }
        events
    }

    #[test]
    fn join_checks_version_and_content_and_balances_teams() {
        let Some(a) = assets() else { return };
        let mut g = Game::new(Rc::new(a));
        assert!(g.join(&ClientMsg::Hello { version: 99, map_hash: 1, weapons_hash: 2, name: "x".into(), room: String::new() }).is_err());
        assert!(g.join(&ClientMsg::Hello { version: VERSION, map_hash: 7, weapons_hash: 2, name: "x".into(), room: String::new() }).is_err());
        let (a, wa) = g.join(&hello("alice")).unwrap();
        let (b, _) = g.join(&hello("alice")).unwrap();
        assert_eq!(wa, ServerMsg::Welcome { id: a, team: team::T, tick: 0, room: String::new() });
        assert_eq!((g.players[&a].team, g.players[&b].team), (team::T, team::CT));
        assert_ne!(g.players[&a].name, g.players[&b].name, "names are made unique");
        let (c, _) = g.join(&hello("\u{7}  ")).unwrap();
        assert_eq!(g.players[&c].name, "player");
        // Mid-game renames are cleaned and kept unique, and keeping your own name is no clash.
        g.message(c, ClientMsg::Rename { name: " carol\u{7}".into() });
        assert_eq!(g.players[&c].name, "carol");
        g.message(c, ClientMsg::Rename { name: "carol".into() });
        assert_eq!(g.players[&c].name, "carol");
        g.message(c, ClientMsg::Rename { name: "alice".into() });
        assert_eq!(g.players[&c].name, format!("alice({c})"));
    }

    /// T at x=0 looks east (yaw 0) at the CT 500 units away, aiming at the chest (eye level is the neck).
    fn aim_east(id: u8, _seq: u32, shooter: u8, fire: bool) -> PlayerCmd {
        let attack = if id == shooter && fire { buttons::ATTACK } else { 0 };
        PlayerCmd { yaw: if id == shooter { 0.0 } else { 180.0 }, pitch: if id == shooter { 1.5 } else { 0.0 }, buttons: attack, weapon: 0, ..Default::default() }
    }

    #[test]
    fn players_cannot_walk_through_each_other() {
        let Some(a) = assets() else { return };
        let mut g = Game::new(Rc::new(a));
        let (t, _) = g.join(&hello("t")).unwrap();
        let (ct, _) = g.join(&hello("ct")).unwrap();
        // Walk head-on for 4 s: without collision they would pass each other.
        play(&mut g, 256, |id, s| PlayerCmd { forward: 1.0, ..aim_east(id, s, t, false) }, &[t, ct], 0.0);
        let (tx, ctx) = (g.players[&t].actor.state.origin.x, g.players[&ct].actor.state.origin.x);
        assert!(ctx - tx >= 32.0 && ctx - tx < 40.0, "boxes touch, never overlap: t {tx} ct {ctx}");
    }

    #[test]
    fn shooting_damages_kills_scores_and_respawns() {
        let Some(a) = assets() else { return };
        let mut g = Game::new(Rc::new(a));
        let (t, _) = g.join(&hello("t")).unwrap();
        let (ct, _) = g.join(&hello("ct")).unwrap();
        play(&mut g, 64, |id, s| aim_east(id, s, t, false), &[t, ct], 0.0); // deploy time
        let events = play(&mut g, 128, |id, s| aim_east(id, s, t, true), &[t, ct], 0.0);
        assert!(events.iter().any(|e| matches!(e, GameEvent::Hit { attacker, victim, .. } if *attacker == t && *victim == ct)), "{events:?}");
        assert!(events.iter().any(|e| matches!(e, GameEvent::Kill { killer, victim, .. } if *killer == t && *victim == ct)));
        assert!(!g.players[&ct].actor.alive);
        assert_eq!((g.players[&t].kills, g.players[&ct].deaths), (1, 1));
        play(&mut g, RESPAWN_TICKS + 2, |id, s| aim_east(id, s, t, false), &[t, ct], 0.0);
        assert!(g.players[&ct].actor.alive && g.players[&ct].actor.health == 100.0);
    }

    #[test]
    fn lag_compensation_hits_where_the_shooter_saw_the_target() {
        let Some(a) = assets() else { return };
        let mut g = Game::new(Rc::new(a));
        let (t, _) = g.join(&hello("t")).unwrap();
        let (ct, _) = g.join(&hello("ct")).unwrap();
        // The CT strafes sideways for half a second, leaving the T's line of fire.
        play(&mut g, 64, |id, _| PlayerCmd { yaw: if id == t { 0.0 } else { 180.0 }, weapon: 0, ..Default::default() }, &[t, ct], 0.0);
        let start = g.tick;
        let ct_strafe = |id: u8| PlayerCmd { yaw: 180.0, side: if id == ct { -1.0 } else { 0.0 }, weapon: 0, ..Default::default() };
        play(&mut g, 32, |id, _| ct_strafe(id), &[t, ct], 0.0);
        let moved = g.players[&ct].actor.state.origin.y;
        assert!(moved.abs() > 40.0, "target moved off the line: y = {moved}");

        // One shot along the original line: a client rendering half a second in the past still saw the CT there.
        let lag = (g.tick - start) as f64;
        // Fire exactly once, then play a second tick so the next snapshot carries the events.
        let shot_at = |fire_seq: u32| move |id: u8, seq: u32| {
            if id == t && seq == fire_seq {
                PlayerCmd { buttons: buttons::ATTACK, weapon: 0, ..Default::default() }
            } else if id == t {
                PlayerCmd { weapon: 0, ..Default::default() }
            } else {
                ct_strafe(id)
            }
        };
        let hits = |ev: &[GameEvent]| ev.iter().any(|e| matches!(e, GameEvent::Hit { attacker, .. } if *attacker == t));
        let fire = shot_at(g.players[&t].last_queued + 1);
        let ev = play(&mut g, 2, fire, &[t, ct], lag + 1.0);
        assert!(ev.iter().any(|e| matches!(e, GameEvent::Shot { .. })));
        assert!(hits(&ev), "rewound hit registers: {ev:?}");
        // Without rewinding, the same shot misses.
        play(&mut g, 40, |id, _| ct_strafe(id), &[t, ct], 0.0);
        let fire = shot_at(g.players[&t].last_queued + 1);
        let ev = play(&mut g, 2, fire, &[t, ct], 0.0);
        assert!(ev.iter().any(|e| matches!(e, GameEvent::Shot { .. })));
        assert!(!hits(&ev), "current-time shot misses the moved target");
    }

    /// T walks into CT (who faces `ct_yaw`) with the knife and stabs once. Returns the stab's
    /// damage (without the hitgroup multiplier) and whether CT died.
    fn stab(ct_yaw: f32) -> Option<(f32, bool)> {
        let a = assets()?;
        let mut g = Game::new(Rc::new(a));
        let (t, _) = g.join(&hello("t")).unwrap();
        let (ct, _) = g.join(&hello("ct")).unwrap();
        let knife = g.a.defs.iter().position(|d| d.id == "knife").unwrap() as u8;
        // Walk east until the player boxes touch (CT stands still), aiming at the chest.
        let walk = |id: u8, _| if id == t { PlayerCmd { forward: 1.0, yaw: 0.0, pitch: 20.0, weapon: knife, ..Default::default() } } else { PlayerCmd { yaw: ct_yaw, weapon: knife, ..Default::default() } };
        play(&mut g, 192, walk, &[t, ct], 0.0);
        let stab = |id: u8, s| if id == t { PlayerCmd { buttons: buttons::ATTACK2, forward: 0.0, ..walk(id, s) } } else { walk(id, s) };
        let ev = play(&mut g, 8, stab, &[t, ct], 0.0);
        assert!(ev.iter().any(|e| matches!(e, GameEvent::Shot { alt: true, .. })), "{ev:?}");
        // Damage before the hitgroup multiplier: front and back hit different body parts.
        let dmg = ev.iter().find_map(|e| if let GameEvent::Hit { damage, group, .. } = e { Some(*damage / sim::combat::group_multiplier(*group as i32)) } else { None }).expect("stab hits");
        Some((dmg, !g.players[&ct].actor.alive))
    }

    #[test]
    fn knife_stab_from_behind_does_triple_damage() {
        let Some((front, front_kill)) = stab(180.0) else { return };
        let (back, back_kill) = stab(0.0).unwrap();
        assert_eq!(front, 65.0);
        assert!(!front_kill);
        assert_eq!(back, 195.0, "backstab");
        assert!(back_kill);
    }

    #[test]
    fn friendly_fire_is_off() {
        let Some(a) = assets() else { return };
        let mut g = Game::new(Rc::new(a));
        let (t1, _) = g.join(&hello("t1")).unwrap();
        let (_, _) = g.join(&hello("ct")).unwrap();
        let (t2, _) = g.join(&hello("t2")).unwrap();
        assert_eq!(g.players[&t2].team, team::T);
        // t2 spawns 100 units north of t1; t1 looks north at it.
        let cmd = |id: u8, _| PlayerCmd { yaw: 90.0, buttons: if id == t1 { buttons::ATTACK } else { 0 }, weapon: 0, ..Default::default() };
        play(&mut g, 64, |_, _| PlayerCmd { yaw: 90.0, weapon: 0, ..Default::default() }, &[t1, t2], 0.0);
        let ev = play(&mut g, 64, cmd, &[t1, t2], 0.0);
        assert!(ev.iter().any(|e| matches!(e, GameEvent::Shot { .. })));
        assert!(!ev.iter().any(|e| matches!(e, GameEvent::Hit { .. })));
        assert_eq!(g.players[&t2].actor.health, 100.0);
    }

    #[test]
    fn command_flood_cannot_speed_up_movement() {
        let Some(a) = assets() else { return };
        let mut g = Game::new(Rc::new(a));
        let (id, _) = g.join(&hello("speedy")).unwrap();
        // 64 commands per tick for one second of server time.
        let run = PlayerCmd { forward: 1.0, weapon: 0, ..Default::default() };
        let mut seq = 1;
        for _ in 0..64 {
            g.message(id, ClientMsg::Input { view_tick: 0.0, first_seq: seq, cmds: vec![run; 64] });
            seq += 64;
            g.tick();
        }
        let p = &g.players[&id];
        assert!(p.cmds_run <= 64 + CMD_SLACK, "ran {} commands in 64 ticks", p.cmds_run);
        assert!(p.actor.state.origin.x < 2.0 * 250.0 + 10.0, "moved {}", p.actor.state.origin.x);
    }

    #[test]
    fn snapshots_carry_state_at_32_hz() {
        let Some(a) = assets() else { return };
        let mut g = Game::new(Rc::new(a));
        let (a_id, _) = g.join(&hello("a")).unwrap();
        let (b_id, _) = g.join(&hello("b")).unwrap();
        let mut snaps = 0;
        for _ in 0..64 {
            g.message(a_id, ClientMsg::Input { view_tick: 0.0, first_seq: g.players[&a_id].last_queued + 1, cmds: vec![PlayerCmd::default()] });
            for (to, m) in g.tick() {
                if let ServerMsg::Snapshot(s) = m {
                    snaps += 1;
                    if to == a_id {
                        assert_eq!(s.ack_seq, g.players[&a_id].last_seq);
                        assert_eq!(s.players.len(), 1);
                        assert_eq!(s.players[0].id, b_id);
                    }
                }
            }
        }
        assert_eq!(snaps, 64, "32 per second for each of 2 players");
    }
}
