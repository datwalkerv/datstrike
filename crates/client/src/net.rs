//! Client side of the protocol, independent of the transport (TypeScript owns the WebSocket and
//! passes bytes in and out): handshake, server clock estimate, snapshot buffer and interpolation
//! of other players, ping and snapshot-gap measurement.

use sim::player::{Actor, PlayerCmd};
use sim::pmove::TICK_RATE;
use sim::protocol::{fnv64, ClientMsg, GameEvent, ItemSnap, PlayerSnap, RoomSettings, RoundInfo, ScoreEntry, ServerMsg, Snapshot, MAX_CMDS, SNAPSHOT_EVERY, VERSION};
use std::collections::VecDeque;

/// Other players are drawn this far in the past (ticks), so two snapshots usually bracket it.
pub const INTERP_TICKS: f64 = 0.1 * TICK_RATE as f64;
/// Clock corrections larger than this snap instead of drifting.
const CLOCK_SNAP_TICKS: f64 = 16.0;
const PING_INTERVAL: f64 = 1.0;
/// Snapshots kept for interpolation (~1 s at 32 Hz).
const KEEP_SNAPSHOTS: usize = 32;
/// Undrained game events kept (a hidden tab runs no frames to drain them).
const KEEP_EVENTS: usize = 256;

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Connecting,
    Connected { id: u8, team: u8, room: String },
    Rejected(String),
}

pub struct Net {
    pub status: Status,
    outgoing: Vec<Vec<u8>>,
    snapshots: VecDeque<(u32, Vec<PlayerSnap>, Vec<ItemSnap>)>,
    /// Estimated current server tick (fractional).
    server_tick: f64,
    clock_ready: bool,
    /// Real time in seconds (`performance.now`), for ping; frames may stop in hidden tabs.
    clock: f64,
    next_ping: f64,
    pub rtt_ms: f32,
    pub snapshots_received: u32,
    /// Snapshots that never arrived (tick gaps); WebSocket is reliable, so this measures server hiccups.
    pub snapshot_gaps: u32,
    last_snap_tick: u32,
    pub scores: Vec<ScoreEntry>,
    /// With the snapshot tick they came in.
    events: Vec<(u32, GameEvent)>,
    you: Option<(u32, Actor)>,
    team_refused: bool,
    /// Centre-screen messages from the server (`ServerMsg::Notice`), not yet shown.
    notices: Vec<String>,
    /// Chat lines (`ServerMsg::Chat`: format, sender team, name, text), not yet shown.
    chat: Vec<(u8, u8, String, String)>,
    /// Round state from the newest snapshot (phase, clock, score, our money).
    pub round: RoundInfo,
    /// The room's map, when the server refused us for bringing another one.
    pub reject_map: String,
    /// A map vote just opened (`ServerMsg::MapVote`: maps, seconds), not yet shown.
    vote: Option<(Vec<String>, u8)>,
}

impl Net {
    /// Start the handshake for `name`, proving we load the same map and weapons as the server.
    /// `room`: the code to join, or empty to create a room with `settings`.
    pub fn new(name: &str, room: &str, settings: RoomSettings, map_bsp: &[u8], weapons_json: &str) -> Net {
        let hello = ClientMsg::Hello { version: VERSION, map_hash: fnv64(map_bsp), weapons_hash: fnv64(weapons_json.as_bytes()), name: name.to_string(), room: room.to_string(), settings };
        Net {
            status: Status::Connecting,
            outgoing: vec![hello.encode()],
            snapshots: VecDeque::new(),
            server_tick: 0.0,
            clock_ready: false,
            clock: 0.0,
            next_ping: 0.0,
            rtt_ms: 0.0,
            snapshots_received: 0,
            snapshot_gaps: 0,
            last_snap_tick: 0,
            scores: Vec::new(),
            events: Vec::new(),
            you: None,
            team_refused: false,
            notices: Vec::new(),
            chat: Vec::new(),
            round: RoundInfo::default(),
            reject_map: String::new(),
            vote: None,
        }
    }

    pub fn id(&self) -> Option<u8> {
        match self.status {
            Status::Connected { id, .. } => Some(id),
            _ => None,
        }
    }

    /// Handle one server message received at real time `now` (seconds).
    pub fn receive(&mut self, bytes: &[u8], now: f64) -> Result<(), String> {
        self.clock = now;
        match ServerMsg::decode(bytes)? {
            ServerMsg::Welcome { id, team, tick, room } => {
                self.status = Status::Connected { id, team, room };
                self.server_tick = tick as f64;
            }
            ServerMsg::Reject { reason, map } => {
                self.status = Status::Rejected(reason);
                self.reject_map = map;
            }
            ServerMsg::Pong { client_time } => self.rtt_ms = ((self.clock - client_time) * 1000.0) as f32,
            ServerMsg::Scores(s) => self.scores = s,
            ServerMsg::Snapshot(s) => self.snapshot(s),
            ServerMsg::Team { team: t, refused } => {
                if let Status::Connected { team, .. } = &mut self.status {
                    *team = t;
                }
                self.team_refused |= refused;
            }
            ServerMsg::Notice { text } => self.notices.push(text),
            ServerMsg::Rooms { .. } => {}
            ServerMsg::Chat { format, team, name, text } => self.chat.push((format, team, name, text)),
            ServerMsg::MapVote { maps, seconds } => self.vote = Some((maps, seconds)),
        }
        Ok(())
    }

    fn snapshot(&mut self, s: Snapshot) {
        self.snapshots_received += 1;
        if self.last_snap_tick != 0 && s.tick > self.last_snap_tick {
            self.snapshot_gaps += ((s.tick - self.last_snap_tick) / SNAPSHOT_EVERY).saturating_sub(1);
        }
        self.last_snap_tick = s.tick;
        let t = s.tick as f64;
        if !self.clock_ready || (t - self.server_tick).abs() > CLOCK_SNAP_TICKS {
            self.server_tick = t;
            self.clock_ready = true;
        } else {
            // Drift gently towards the newest snapshot so interpolation stays smooth.
            self.server_tick += (t - self.server_tick) * 0.1;
        }
        if let Some(a) = s.you {
            self.you = Some((s.ack_seq, a));
        }
        self.round = s.round;
        self.events.extend(s.events.into_iter().map(|e| (s.tick, e)));
        if self.events.len() > KEEP_EVENTS {
            self.events.drain(..self.events.len() - KEEP_EVENTS);
        }
        self.snapshots.push_back((s.tick, s.players, s.items));
        while self.snapshots.len() > KEEP_SNAPSHOTS {
            self.snapshots.pop_front();
        }
    }

    /// Advance by a frame of `dt` seconds at real time `now`; schedules pings.
    pub fn advance(&mut self, dt: f64, now: f64) {
        self.clock = now;
        if self.clock_ready {
            self.server_tick += dt * TICK_RATE as f64;
        }
        if self.id().is_some() && self.clock >= self.next_ping {
            self.next_ping = self.clock + PING_INTERVAL;
            self.outgoing.push(ClientMsg::Ping { client_time: self.clock, rtt_ms: self.rtt_ms.round().clamp(0.0, 65535.0) as u16 }.encode());
        }
    }

    /// Server tick at which other players are drawn (also sent with input for lag compensation).
    pub fn render_tick(&self) -> f64 {
        self.server_tick - INTERP_TICKS
    }

    pub fn send_input(&mut self, first_seq: u32, cmds: &[PlayerCmd]) {
        if self.id().is_none() || cmds.is_empty() {
            return;
        }
        for (k, chunk) in cmds.chunks(MAX_CMDS).enumerate() {
            let first = first_seq + (k * MAX_CMDS) as u32;
            self.outgoing.push(ClientMsg::Input { view_tick: self.render_tick(), first_seq: first, cmds: chunk.to_vec() }.encode());
        }
    }

    pub fn rename(&mut self, name: &str) {
        self.outgoing.push(ClientMsg::Rename { name: name.to_string() }.encode());
    }

    /// Ask to join `team` (T, CT or `team::AUTO`) as `skin`; the answer updates `status`.
    pub fn join_team(&mut self, team: u8, skin: u8) {
        self.outgoing.push(ClientMsg::JoinTeam { team, skin }.encode());
    }

    /// Buy a weapon (def index) or a `sim::protocol::buy` item.
    pub fn buy(&mut self, item: u8) {
        self.outgoing.push(ClientMsg::Buy { item }.encode());
    }

    /// Toggle night vision (CS `nightvision`).
    pub fn night_vision(&mut self) {
        self.outgoing.push(ClientMsg::NightVision.encode());
    }

    /// Drop the weapon in hand (CS `drop`).
    pub fn drop_weapon(&mut self) {
        self.outgoing.push(ClientMsg::Drop.encode());
    }

    pub fn take_notices(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notices)
    }

    pub fn take_chat(&mut self) -> Vec<(u8, u8, String, String)> {
        std::mem::take(&mut self.chat)
    }

    pub fn take_vote(&mut self) -> Option<(Vec<String>, u8)> {
        self.vote.take()
    }

    /// A map vote choice (index into the vote's maps).
    pub fn vote(&mut self, choice: u8) {
        self.outgoing.push(ClientMsg::Vote { choice }.encode());
    }

    /// Chat (CS `say`, or `say_team` when `team`).
    pub fn say(&mut self, team: bool, text: &str) {
        let mut end = text.len().min(sim::protocol::MAX_SAY);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        self.outgoing.push(ClientMsg::Say { team, text: text[..end].to_string() }.encode());
    }

    /// Our team (`team::SPEC` until one is chosen, or before connecting).
    pub fn team(&self) -> u8 {
        match self.status {
            Status::Connected { team, .. } => team,
            _ => sim::protocol::team::SPEC,
        }
    }

    /// True once after the server refused a team choice (that team was full).
    pub fn take_team_refused(&mut self) -> bool {
        std::mem::take(&mut self.team_refused)
    }

    pub fn take_outgoing(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.outgoing)
    }

    /// The latest authoritative own state (ack seq, actor), once.
    pub fn take_you(&mut self) -> Option<(u32, Actor)> {
        self.you.take()
    }

    /// Game events up to `render_tick`, so a shot plays when the interpolated shooter is drawn
    /// aiming it (not ~100 ms before the model has turned).
    pub fn take_events(&mut self) -> Vec<GameEvent> {
        let t = self.render_tick();
        let n = self.events.iter().take_while(|(tick, _)| *tick as f64 <= t).count();
        self.events.drain(..n).map(|(_, e)| e).collect()
    }

    /// Other players at `render_tick`, interpolated between the two snapshots around it.
    pub fn interpolate(&self, out: &mut Vec<PlayerSnap>) {
        out.clear();
        let t = self.render_tick();
        let Some(newest) = self.snapshots.back() else { return };
        let i = self.snapshots.partition_point(|(tick, ..)| (*tick as f64) <= t);
        if i == 0 || i >= self.snapshots.len() {
            // Before the buffer starts or past its end: hold the nearest snapshot (no extrapolation).
            let s = if i == 0 { &self.snapshots[0] } else { newest };
            out.extend(s.1.iter().cloned());
            return;
        }
        let (ta, a, _) = &self.snapshots[i - 1];
        let (tb, b, _) = &self.snapshots[i];
        let f = ((t - *ta as f64) / (*tb - *ta) as f64).clamp(0.0, 1.0) as f32;
        for pb in b {
            let Some(pa) = a.iter().find(|p| p.id == pb.id) else {
                out.push(pb.clone());
                continue;
            };
            // Teleports (respawn) are not smoothed.
            let teleport = pa.origin.distance(pb.origin) > 128.0;
            let lerp_angle = |x: f32, y: f32| x + ((y - x + 540.0).rem_euclid(360.0) - 180.0) * f;
            let near = if f < 0.5 { pa } else { pb };
            out.push(PlayerSnap {
                origin: if teleport { near.origin } else { pa.origin.lerp(pb.origin, f) },
                velocity: pa.velocity.lerp(pb.velocity, f),
                yaw: lerp_angle(pa.yaw, pb.yaw),
                pitch: pa.pitch + (pb.pitch - pa.pitch) * f,
                ..near.clone()
            });
        }
    }

    /// Dropped weapons and thrown grenades at `render_tick` (like the players, so a grenade
    /// vanishes with its explosion event), each moved towards the next snapshot.
    pub fn interpolate_items(&self, out: &mut Vec<ItemSnap>) {
        out.clear();
        let t = self.render_tick();
        let i = self.snapshots.partition_point(|(tick, ..)| (*tick as f64) <= t);
        let Some((ta, _, a)) = self.snapshots.get(i.wrapping_sub(1)).or(self.snapshots.front()) else { return };
        out.extend(a.iter().cloned());
        let Some((tb, _, b)) = self.snapshots.get(i).filter(|_| i > 0) else { return };
        let f = ((t - *ta as f64) / (*tb - *ta) as f64).clamp(0.0, 1.0) as f32;
        for it in out.iter_mut() {
            if let Some(n) = b.iter().find(|n| n.id == it.id) {
                it.origin = it.origin.lerp(n.origin, f);
            }
        }
    }

    pub fn team_of(&self, id: u8) -> Option<u8> {
        self.scores.iter().find(|s| s.id == id).map(|s| s.team)
    }

    pub fn name_of(&self, id: u8) -> String {
        self.scores.iter().find(|s| s.id == id).map_or_else(|| format!("player {id}"), |s| s.name.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;

    fn snap(tick: u32, x: f32, yaw: f32) -> Vec<u8> {
        let p = PlayerSnap { id: 7, team: 0, model: 0, origin: Vec3::new(x, 0.0, 0.0), velocity: Vec3::ZERO, yaw, pitch: 0.0, ducked: false, alive: true, on_ground: true, reloading: false, weapon: 0, death_seq: 0, shield: false, shield_up: false, parachute: false };
        ServerMsg::Snapshot(Snapshot { tick, ack_seq: 0, you: None, round: Default::default(), players: vec![p], items: vec![], events: vec![] }).encode()
    }

    #[test]
    fn events_wait_for_the_interpolated_players() {
        let mut n = Net::new("me", "", RoomSettings::default(), b"map", "{}");
        n.receive(&ServerMsg::Welcome { id: 3, team: 1, tick: 100, room: "AB234".into() }.encode(), 0.0).unwrap();
        n.receive(&snap(100, 0.0, 0.0), 0.0).unwrap();
        let shot = GameEvent::Shot { player: 7, weapon: 1, alt: false, pellet: false, origin: Vec3::ZERO, dir: Vec3::X };
        let msg = ServerMsg::Snapshot(Snapshot { tick: 102, ack_seq: 0, you: None, round: Default::default(), players: vec![], items: vec![], events: vec![shot] });
        n.receive(&msg.encode(), 0.0).unwrap();
        assert!(n.take_events().is_empty(), "the shooter is still drawn ~100 ms earlier");
        n.advance(10.0 / 64.0, 0.0); // the clock eases towards tick 102, then the 6.4-tick delay
        assert_eq!(n.take_events(), vec![shot]);
    }

    #[test]
    fn handshake_then_interpolates_between_snapshots() {
        let t = 0.0;
        let mut n = Net::new("me", "", RoomSettings::default(), b"map", "{}");
        let hello = ClientMsg::decode(&n.take_outgoing()[0]).unwrap();
        assert!(matches!(hello, ClientMsg::Hello { map_hash, .. } if map_hash == fnv64(b"map")));
        n.receive(&ServerMsg::Welcome { id: 3, team: 1, tick: 100, room: "AB234".into() }.encode(), t).unwrap();
        assert_eq!(n.id(), Some(3));
        // Snapshots every 2 ticks; the player moves 10 units per snapshot and turns across 0/360.
        for k in 0..10u32 {
            if k > 0 {
                n.advance(2.0 / 64.0, 0.0); // snapshots arrive in real time
            }
            n.receive(&snap(100 + 2 * k, 10.0 * k as f32, (338.0 + 4.0 * k as f32) % 360.0), t).unwrap();
        }
        // Now at tick 118; drawn 6.4 ticks back = 111.6 -> between ticks 110 (x=50) and 112 (x=60).
        let mut out = Vec::new();
        n.interpolate(&mut out);
        assert_eq!(out.len(), 1);
        assert!((out[0].origin.x - 58.0).abs() < 0.01, "x {}", out[0].origin.x);
        let yaw = out[0].yaw.rem_euclid(360.0);
        assert!((yaw - 1.2).abs() < 0.01, "358 -> 2 wraps the short way: {yaw}");
        assert_eq!(n.snapshot_gaps, 0);
        n.advance(12.0 / 64.0, 0.0);
        n.receive(&snap(130, 0.0, 0.0), t).unwrap();
        assert_eq!(n.snapshot_gaps, 5, "ticks 120..128 missing");
    }

    #[test]
    fn input_and_ping_are_sent_only_when_connected() {
        let t = 2.5;
        let mut n = Net::new("me", "", RoomSettings::default(), b"map", "{}");
        n.take_outgoing();
        n.send_input(1, &[PlayerCmd::default()]);
        n.advance(2.0, 2.0);
        assert!(n.take_outgoing().is_empty());
        n.receive(&ServerMsg::Welcome { id: 0, team: 0, tick: 0, room: String::new() }.encode(), 1.9).unwrap();
        n.send_input(5, &vec![PlayerCmd::default(); 70]);
        n.advance(0.5, 2.0);
        let msgs: Vec<ClientMsg> = n.take_outgoing().iter().map(|b| ClientMsg::decode(b).unwrap()).collect();
        let firsts: Vec<u32> = msgs.iter().filter_map(|m| if let ClientMsg::Input { first_seq, .. } = m { Some(*first_seq) } else { None }).collect();
        assert_eq!(firsts, vec![5, 5 + 64], "long bursts are split into protocol-sized chunks");
        assert!(msgs.iter().any(|m| matches!(m, ClientMsg::Ping { .. })));
        // The pong for the ping sent at 2.0 s arrives at 2.5 s, even if no frame ran meanwhile.
        n.receive(&ServerMsg::Pong { client_time: 2.0 }.encode(), t).unwrap();
        assert!((n.rtt_ms - 500.0).abs() < 0.01);
    }

    #[test]
    fn rejection_is_reported() {
        let t = 0.0;
        let mut n = Net::new("me", "", RoomSettings::default(), b"map", "{}");
        n.receive(&ServerMsg::Reject { reason: "map differs".into(), map: "fy_snow".into() }.encode(), t).unwrap();
        assert_eq!(n.status, Status::Rejected("map differs".into()));
        assert_eq!(n.reject_map, "fy_snow");
        assert!(n.receive(&[99], 0.0).is_err());
    }
}
