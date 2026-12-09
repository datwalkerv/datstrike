//! Rooms: independent games on one server, found by a short code. An empty Hello room creates a
//! room with the Hello's settings; a code joins it. Public rooms are listed (`ListRooms`). Rooms
//! share the loaded map and models; empty rooms expire, except the pinned addon rooms, which
//! always exist.

use crate::game::{clean_name, Assets, Game};
use crate::rules::{MAX_MONEY, START_MONEY};
use sim::player::addons;
use sim::pmove::TICK_RATE;
use sim::protocol::{ClientMsg, RoomInfo, RoomSettings, ServerMsg};
use std::collections::BTreeMap;
use std::rc::Rc;

pub const MAX_ROOMS: usize = 64;
pub const ROOM_PLAYERS: usize = 16;
/// An empty room lives this long (so a reload or a late invite still finds it).
pub const EMPTY_ROOM_TICKS: u32 = 60 * TICK_RATE;
/// No 0/O or 1/I: codes are read aloud and typed.
const CODE_CHARS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
pub const CODE_LEN: usize = 5;
/// The always-open addon rooms, listed in this order: code (not 5 characters, so a generated code
/// never takes it), name, addons.
pub const PINNED: [(&str, &str, u8); 2] = [
    ("JUTALOM", "[datstrike] Jutalom a nap végén", addons::JUMP_PARACHUTE | addons::RESET_SCORE),
    ("BHOP", "[datstrike] bhop", addons::JUMP_PARACHUTE | addons::RESET_SCORE | addons::BUNNYHOP | addons::SPEEDOMETER | addons::PAINTBALL),
];

struct Room {
    game: Game,
    empty_ticks: u32,
    settings: RoomSettings,
    /// Never expires; listed first.
    pinned: bool,
}

pub struct Rooms {
    assets: Rc<Assets>,
    /// The loaded map's name: the only map a room can use.
    map: String,
    rooms: BTreeMap<String, Room>,
    rng: u64,
}

impl Rooms {
    /// `seed` varies the codes between server runs (any nonzero value).
    pub fn new(assets: Assets, map: &str, seed: u64) -> Rooms {
        let mut r = Rooms { assets: Rc::new(assets), map: map.into(), rooms: BTreeMap::new(), rng: seed | 1 };
        for (code, name, addons) in PINNED {
            let settings = RoomSettings { name: name.into(), map: r.map.clone(), addons, ..RoomSettings::default() };
            let mut game = Game::new(r.assets.clone());
            game.addons = settings.addons;
            r.rooms.insert(code.into(), Room { game, empty_ticks: 0, settings, pinned: true });
        }
        r
    }

    /// A create's settings, cleaned (name, map) or rejected (out of range, unknown map).
    fn settings(&self, s: &RoomSettings, player: &str) -> Result<RoomSettings, String> {
        if !(2..=ROOM_PLAYERS as u8).contains(&s.max_players) {
            return Err(format!("max players must be 2 to {ROOM_PLAYERS}"));
        }
        if !(START_MONEY..=MAX_MONEY).contains(&(s.start_money as u32)) {
            return Err(format!("start money must be {START_MONEY} to {MAX_MONEY}"));
        }
        if s.addons & !addons::ALL != 0 {
            return Err("unknown addon".into());
        }
        if !s.map.is_empty() && s.map != self.map {
            return Err(format!("no map {}", s.map));
        }
        let blank = s.name.chars().all(|c| c.is_control() || c.is_whitespace());
        let name = if blank { format!("{}'s room", clean_name(player)) } else { clean_name(&s.name) };
        Ok(RoomSettings { name, map: self.map.clone(), ..s.clone() })
    }

    fn new_code(&mut self) -> String {
        loop {
            let code: String = (0..CODE_LEN)
                .map(|_| {
                    self.rng ^= self.rng << 13;
                    self.rng ^= self.rng >> 7;
                    self.rng ^= self.rng << 17;
                    CODE_CHARS[(self.rng % CODE_CHARS.len() as u64) as usize] as char
                })
                .collect();
            if !self.rooms.contains_key(&code) {
                return code;
            }
        }
    }

    /// Handle a Hello: create a room (empty code) or join one. Returns the room code, the player id
    /// and the Welcome (carrying the code), or a rejection reason.
    pub fn join(&mut self, hello: &ClientMsg) -> Result<(String, u8, ServerMsg), String> {
        let ClientMsg::Hello { room, name, settings, .. } = hello else { return Err("expected hello".into()) };
        let (code, joined) = if room.is_empty() {
            if self.rooms.len() >= MAX_ROOMS {
                return Err("server is full, try again later".into());
            }
            let settings = self.settings(settings, name)?;
            let mut game = Game::new(self.assets.clone());
            game.start_money = settings.start_money as u32;
            game.addons = settings.addons;
            // Only a successful join creates the room: bad hellos can't fill the server.
            let joined = game.join(hello)?;
            let code = self.new_code();
            self.rooms.insert(code.clone(), Room { game, empty_ticks: 0, settings, pinned: false });
            (code, joined)
        } else {
            let r = self.rooms.get_mut(room).ok_or_else(|| format!("no room {room}"))?;
            if r.game.player_count() >= r.settings.max_players as usize {
                return Err(format!("room {room} is full"));
            }
            (room.clone(), r.game.join(hello)?)
        };
        let (id, mut welcome) = joined;
        if let ServerMsg::Welcome { room, .. } = &mut welcome {
            room.clone_from(&code);
        }
        Ok((code, id, welcome))
    }

    pub fn leave(&mut self, room: &str, id: u8) {
        if let Some(r) = self.rooms.get_mut(room) {
            r.game.leave(id);
        }
    }

    pub fn message(&mut self, room: &str, id: u8, msg: ClientMsg) -> Option<ServerMsg> {
        self.rooms.get_mut(room)?.game.message(id, msg)
    }

    /// Advance every room one tick; `send(room, player, msg)` gets each outgoing message.
    pub fn tick(&mut self, mut send: impl FnMut(&str, u8, ServerMsg)) {
        self.rooms.retain(|code, r| {
            if r.game.player_count() == 0 {
                r.empty_ticks = r.empty_ticks.saturating_add(1); // the pinned room stays empty for good
                return r.pinned || r.empty_ticks < EMPTY_ROOM_TICKS;
            }
            r.empty_ticks = 0;
            for (id, m) in r.game.tick() {
                send(code, id, m);
            }
            true
        });
    }

    /// Answer to `ListRooms`: the public rooms, the pinned one first.
    pub fn list(&self) -> ServerMsg {
        let mut public: Vec<_> = self.rooms.iter().filter(|(_, r)| r.settings.public).collect();
        public.sort_by_key(|(code, _)| PINNED.iter().position(|p| p.0 == code.as_str()).unwrap_or(PINNED.len()));
        let rooms = public
            .into_iter()
            .map(|(code, r)| RoomInfo { code: code.clone(), name: r.settings.name.clone(), map: r.settings.map.clone(), players: r.game.player_count() as u8, max: r.settings.max_players, phase: r.game.phase(), addons: r.settings.addons })
            .collect();
        ServerMsg::Rooms { maps: vec![self.map.clone()], rooms }
    }

    /// (rooms, players)
    pub fn counts(&self) -> (usize, usize) {
        (self.rooms.len(), self.rooms.values().map(|r| r.game.player_count()).sum())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::tests::{assets, hello};
    use sim::protocol::GameEvent;

    fn hello_room(name: &str, room: &str) -> ClientMsg {
        match hello(name) {
            ClientMsg::Hello { version, map_hash, weapons_hash, name, settings, .. } => ClientMsg::Hello { version, map_hash, weapons_hash, name, room: room.into(), settings },
            _ => unreachable!(),
        }
    }

    fn ticks(r: &mut Rooms, n: u32) -> Vec<(String, u8, ServerMsg)> {
        let mut out = Vec::new();
        for _ in 0..n {
            r.tick(|c, id, m| out.push((c.to_string(), id, m)));
        }
        out
    }

    #[test]
    fn create_join_and_isolation() {
        let Some(a) = assets() else { return };
        let mut r = Rooms::new(a, "de_dust2", 42);
        let (code, a_id, welcome) = r.join(&hello_room("a", "")).unwrap();
        assert_eq!(code.len(), CODE_LEN);
        assert!(matches!(welcome, ServerMsg::Welcome { ref room, .. } if *room == code));
        let (code_b, b_id, _) = r.join(&hello_room("b", &code)).unwrap();
        assert_eq!(code_b, code);
        let (other, _, _) = r.join(&hello_room("c", "")).unwrap();
        assert_ne!(other, code);
        assert_eq!(r.counts(), (2 + PINNED.len(), 3), "two rooms and the pinned ones");
        for id in [a_id, b_id] {
            r.message(&code, id, ClientMsg::JoinTeam { team: sim::protocol::team::AUTO, skin: 0 });
        }
        // Each room's snapshots list only its own players (on a team; spectators aren't sent).
        for (room, _, m) in ticks(&mut r, 2) {
            if let ServerMsg::Snapshot(s) = m {
                let n = if room == code { 1 } else { 0 }; // others besides the receiver
                assert_eq!(s.players.len(), n, "room {room}");
                assert!(!s.events.iter().any(|e| matches!(e, GameEvent::Kill { .. })));
            }
        }
        assert_ne!(a_id, b_id);
    }

    #[test]
    fn rejections() {
        let Some(a) = assets() else { return };
        let mut r = Rooms::new(a, "de_dust2", 7);
        assert_eq!(r.join(&hello_room("x", "ZZZZZ")).unwrap_err(), "no room ZZZZZ");
        let (code, _, _) = r.join(&hello_room("p0", "")).unwrap();
        for i in 1..ROOM_PLAYERS {
            r.join(&hello_room(&format!("p{i}"), &code)).unwrap();
        }
        assert!(r.join(&hello_room("late", &code)).unwrap_err().contains("full"));
        // A bad hello (wrong map) creates no room.
        let bad = match hello_room("bad", "") {
            ClientMsg::Hello { version, weapons_hash, name, room, settings, .. } => ClientMsg::Hello { version, map_hash: 999, weapons_hash, name, room, settings },
            _ => unreachable!(),
        };
        assert!(r.join(&bad).is_err());
        assert_eq!(r.counts().0, 1 + PINNED.len());
        for i in 1 + PINNED.len()..MAX_ROOMS {
            r.join(&hello_room(&format!("o{i}"), "")).unwrap();
        }
        assert!(r.join(&hello_room("over", "")).unwrap_err().contains("server is full"));
    }

    fn create(name: &str, settings: RoomSettings) -> ClientMsg {
        match hello_room(name, "") {
            ClientMsg::Hello { version, map_hash, weapons_hash, name, room, .. } => ClientMsg::Hello { version, map_hash, weapons_hash, name, room, settings },
            _ => unreachable!(),
        }
    }

    #[test]
    fn settings_listing_and_limits() {
        let Some(a) = assets() else { return };
        let mut r = Rooms::new(a, "de_dust2", 3);
        let s = RoomSettings { name: "  Test ".into(), public: true, max_players: 2, start_money: 5000, map: "de_dust2".into(), addons: 0 };
        let (code, id, _) = r.join(&create("host", s.clone())).unwrap();
        r.join(&create("priv", RoomSettings { public: false, ..s.clone() })).unwrap();
        let (unnamed, _, _) = r.join(&create("bob", RoomSettings { name: " ".into(), ..s.clone() })).unwrap();
        let ServerMsg::Rooms { maps, rooms } = r.list() else { panic!() };
        assert_eq!(maps, ["de_dust2"]);
        assert_eq!(rooms.len(), 4, "the pinned rooms and two public ones; the private room isn't listed");
        assert_eq!((rooms[0].code.as_str(), rooms[1].code.as_str()), (PINNED[0].0, PINNED[1].0), "the pinned rooms come first");
        let info = rooms.iter().find(|i| i.code == code).unwrap();
        assert_eq!((info.name.as_str(), info.map.as_str(), info.players, info.max, info.phase), ("Test", "de_dust2", 1, 2, sim::protocol::phase::WARMUP));
        assert_eq!(rooms.iter().find(|i| i.code == unnamed).unwrap().name, "bob's room");
        assert_eq!(r.rooms[&code].game.start_money, 5000);
        r.message(&code, id, ClientMsg::JoinTeam { team: sim::protocol::team::AUTO, skin: 0 });
        let money = ticks(&mut r, 2).into_iter().find_map(|(c, _, m)| match m {
            ServerMsg::Snapshot(s) if c == code => Some(s.round.money),
            _ => None,
        });
        assert_eq!(money, Some(5000));
        r.join(&hello_room("second", &code)).unwrap();
        assert_eq!(r.join(&hello_room("third", &code)).unwrap_err(), format!("room {code} is full"));
        let n = r.counts().0;
        for bad in [RoomSettings { max_players: 1, ..s.clone() }, RoomSettings { max_players: 17, ..s.clone() }, RoomSettings { start_money: 799, ..s.clone() }, RoomSettings { start_money: 16001, ..s.clone() }] {
            assert!(r.join(&create("x", bad)).is_err());
        }
        assert_eq!(r.join(&create("x", RoomSettings { addons: 32, ..s.clone() })).unwrap_err(), "unknown addon");
        assert_eq!(r.join(&create("x", RoomSettings { map: "de_aztec".into(), ..s.clone() })).unwrap_err(), "no map de_aztec");
        assert_eq!(r.counts().0, n, "rejected creates make no room");
        let (with, id, _) = r.join(&create("x", RoomSettings { addons: addons::ALL, ..s })).unwrap();
        r.message(&with, id, ClientMsg::JoinTeam { team: sim::protocol::team::AUTO, skin: 0 });
        let flags = ticks(&mut r, 2).into_iter().find_map(|(c, _, m)| match m {
            ServerMsg::Snapshot(s) if c == with => s.you.map(|a| a.addons.flags),
            _ => None,
        });
        assert_eq!(flags, Some(addons::ALL), "a room's addons reach its players");
    }

    #[test]
    fn the_pinned_rooms_always_exist_with_their_addons() {
        let Some(a) = assets() else { return };
        let mut r = Rooms::new(a, "de_dust2", 5);
        let ServerMsg::Rooms { rooms, .. } = r.list() else { panic!() };
        let got: Vec<_> = rooms.iter().map(|i| (i.code.as_str(), i.name.as_str(), i.addons, i.max)).collect();
        assert_eq!(got, [("JUTALOM", "[datstrike] Jutalom a nap végén", addons::JUMP_PARACHUTE | addons::RESET_SCORE, 16), ("BHOP", "[datstrike] bhop", PINNED[1].2, 16)]);
        for (code, _, _) in PINNED {
            let (code, id, _) = r.join(&hello_room("a", code)).unwrap();
            r.leave(&code, id);
        }
        ticks(&mut r, EMPTY_ROOM_TICKS * 2);
        for (code, _, _) in PINNED {
            assert!(r.join(&hello_room("b", code)).is_ok(), "{code} never expires");
        }
    }

    #[test]
    fn empty_rooms_expire() {
        let Some(a) = assets() else { return };
        let mut r = Rooms::new(a, "de_dust2", 9);
        let (code, id, _) = r.join(&hello_room("a", "")).unwrap();
        r.leave(&code, id);
        ticks(&mut r, EMPTY_ROOM_TICKS - 1);
        let (_, back, _) = r.join(&hello_room("back", &code)).expect("rejoin within the grace period");
        r.leave(&code, back);
        ticks(&mut r, EMPTY_ROOM_TICKS);
        assert_eq!(r.counts(), (PINNED.len(), 0), "only the pinned rooms are left");
        assert!(r.join(&hello_room("c", &code)).is_err());
    }
}
