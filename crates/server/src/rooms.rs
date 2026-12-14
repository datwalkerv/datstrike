//! Rooms: independent games on one server, found by a short code. An empty Hello room creates a
//! room with the Hello's settings; a code joins it. Public rooms are listed (`ListRooms`). Rooms
//! share the loaded map and models; empty rooms expire, except the pinned addon rooms, which
//! always exist.

use crate::game::{clean_name, Assets, Game};
use crate::rules::{MAX_MONEY, START_MONEY};
use sim::player::addons;
use sim::pmove::TICK_RATE;
use sim::protocol::{phase, ClientMsg, RoomInfo, RoomSettings, ServerMsg};
use std::collections::BTreeMap;
use std::rc::Rc;

pub const MAX_ROOMS: usize = 64;
pub const ROOM_PLAYERS: usize = 16;
/// An empty room lives this long (so a reload or a late invite still finds it).
pub const EMPTY_ROOM_TICKS: u32 = 60 * TICK_RATE;
/// No 0/O or 1/I: codes are read aloud and typed.
const CODE_CHARS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
pub const CODE_LEN: usize = 5;
/// The always-open rooms, listed in this order: code (not 5 characters, so a generated code
/// never takes it), name, addons, maps (empty: the server's first map; the first is played
/// first, and `/rtv` votes among them), and whether the room moves to the next map after each
/// match. Maps the server didn't load are skipped; a room with none isn't opened.
pub const PINNED: [(&str, &str, u8, &[&str], bool); 3] = [
    ("JUTALOM", "[datstrike] Jutalom a nap végén", addons::JUMP_PARACHUTE | addons::RESET_SCORE | addons::SOUNDS | addons::ROUND_MUSIC, &["", "de_dust2_snow"], true),
    ("BHOP", "[datstrike] bhop", addons::JUMP_PARACHUTE | addons::RESET_SCORE | addons::BUNNYHOP | addons::SPEEDOMETER | addons::PAINTBALL | addons::SOUNDS | addons::ROUND_MUSIC, &["", "de_dust2_snow", "de_dust2_crancy", "de_dust2_magyar", "de_dust2_press"], true),
    ("SNOW", "[datstrike] fy_snow", addons::SOUNDS | addons::ROUND_MUSIC, &["fy_snow"], false),
];

struct Room {
    game: Game,
    empty_ticks: u32,
    settings: RoomSettings,
    /// Never expires; listed first.
    pinned: bool,
    /// Maps played in turn, one per match (empty or one: the map never changes).
    rotation: Vec<String>,
}

pub struct Rooms {
    /// The loaded maps, by name; a room plays one of them.
    maps: BTreeMap<String, Rc<Assets>>,
    /// The map of a room created without one.
    default_map: String,
    rooms: BTreeMap<String, Room>,
    rng: u64,
}

impl Rooms {
    /// `seed` varies the codes between server runs (any nonzero value).
    /// `maps`: each loaded map's assets (`Assets::map` names it); the first is the default.
    pub fn new(maps: Vec<Assets>, seed: u64) -> Rooms {
        let default_map = maps.first().expect("at least one map").map.clone();
        let maps = maps.into_iter().map(|a| (a.map.clone(), Rc::new(a))).collect();
        let mut r = Rooms { maps, default_map, rooms: BTreeMap::new(), rng: seed | 1 };
        for (code, name, addons, maps, rotate) in PINNED {
            let list: Vec<String> = maps.iter().map(|m| if m.is_empty() { r.default_map.clone() } else { m.to_string() }).filter(|m| r.maps.contains_key(m)).collect();
            let Some(map) = list.first().cloned() else { continue };
            let settings = RoomSettings { name: name.into(), map: map.clone(), addons, ..RoomSettings::default() };
            let mut game = Game::new(r.maps[&map].clone());
            game.addons = settings.addons;
            game.rtv.maps = list.clone(); // /rtv offers the room's own maps
            game.adverts = adverts(addons, list.len() > 1);
            let rotation = if rotate { list } else { Vec::new() };
            r.rooms.insert(code.into(), Room { game, empty_ticks: 0, settings, pinned: true, rotation });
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
        let map = if s.map.is_empty() { self.default_map.clone() } else { s.map.clone() };
        if !self.maps.contains_key(&map) {
            return Err(format!("no map {map}"));
        }
        let blank = s.name.chars().all(|c| c.is_control() || c.is_whitespace());
        let name = if blank { format!("{}'s room", clean_name(player)) } else { clean_name(&s.name) };
        Ok(RoomSettings { name, map, ..s.clone() })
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
            let mut game = Game::new(self.maps[&settings.map].clone());
            game.start_money = settings.start_money as u32;
            game.addons = settings.addons;
            game.rtv.maps = self.maps.keys().cloned().collect(); // /rtv offers every map
            // Only a successful join creates the room: bad hellos can't fill the server.
            let joined = game.join(hello)?;
            let code = self.new_code();
            self.rooms.insert(code.clone(), Room { game, empty_ticks: 0, settings, pinned: false, rotation: Vec::new() });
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

    /// For a rejected Hello: the map of the room it asked for, when that's not the Hello's map
    /// (the client loads it and joins again); else empty.
    pub fn map_for(&self, hello: &ClientMsg) -> String {
        let ClientMsg::Hello { room, map_hash, settings, .. } = hello else { return String::new() };
        let map = match self.rooms.get(room) {
            Some(r) => &r.settings.map,
            None if room.is_empty() && !settings.map.is_empty() => &settings.map,
            None => return String::new(),
        };
        match self.maps.get(map) {
            Some(a) if a.map_hash != *map_hash => map.clone(),
            _ => String::new(),
        }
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
    /// A room moves to another map when a /rtv vote picks one, or (rotating pinned rooms) after
    /// each match: see `switch_map`.
    pub fn tick(&mut self, mut send: impl FnMut(&str, u8, ServerMsg)) {
        let maps = &self.maps;
        self.rooms.retain(|code, r| {
            if r.game.player_count() == 0 {
                r.empty_ticks = r.empty_ticks.saturating_add(1); // the pinned room stays empty for good
                return r.pinned || r.empty_ticks < EMPTY_ROOM_TICKS;
            }
            r.empty_ticks = 0;
            let was_over = r.game.phase() == phase::MATCH_END;
            for (id, m) in r.game.tick() {
                send(code, id, m);
            }
            if let Some(map) = r.game.change_map.take().filter(|m| maps.contains_key(m)) {
                switch_map(maps, code, r, map, &mut send); // a /rtv vote's winner
            } else if was_over && r.game.phase() != phase::MATCH_END && r.rotation.len() > 1 {
                let i = r.rotation.iter().position(|m| *m == r.settings.map).map_or(0, |i| (i + 1) % r.rotation.len());
                let map = r.rotation[i].clone();
                switch_map(maps, code, r, map, &mut send);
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
        ServerMsg::Rooms { maps: self.maps.keys().cloned().collect(), rooms }
    }

    /// (rooms, players)
    pub fn counts(&self) -> (usize, usize) {
        (self.rooms.len(), self.rooms.values().map(|r| r.game.player_count()).sum())
    }
}

/// Move room `code` to `map`: a new game with the same settings, and every player gets
/// `Reject { map }` (the caller closes them; the client loads the map and joins again).
/// A pinned room's advert lines: hints for the commands it has, then the credits (as on the scoreboard).
fn adverts(addons: u8, rtv: bool) -> Vec<String> {
    let hints = [
        (addons & addons::ROUND_MUSIC != 0, "Írd be: /korvegi a körvégi zenék ki- vagy bekapcsolásához!"),
        (rtv, "Írd be: /rtv a pályaváltó szavazáshoz!"),
        (addons & addons::RESET_SCORE != 0, "Írd be: /rs a pontjaid nullázásához!"),
        (true, "Írd be: /timeleft a pályából hátralévő időhöz!"),
        (true, "Írd be: /me a körben okozott sebzéseidhez!"),
        (true, "Készítette: datwalkerv.app - walkerv"),
        (true, "Special thanks: harapalb. & maximus157767"),
    ];
    hints.into_iter().filter(|h| h.0).map(|h| h.1.to_string()).collect()
}

fn switch_map(maps: &BTreeMap<String, Rc<Assets>>, code: &str, r: &mut Room, map: String, send: &mut impl FnMut(&str, u8, ServerMsg)) {
    let mut game = Game::new(maps[&map].clone());
    (game.addons, game.start_money) = (r.game.addons, r.game.start_money);
    game.rtv.maps = std::mem::take(&mut r.game.rtv.maps);
    game.adverts = std::mem::take(&mut r.game.adverts);
    for id in r.game.player_ids() {
        send(code, id, ServerMsg::Reject { reason: "map change".into(), map: map.clone() });
    }
    (r.game, r.settings.map) = (game, map);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::tests::{assets, hello};
    use sim::protocol::{chat, GameEvent};

    /// The test map as de_dust2, and a copy as fy_snow (another map hash, no bomb site).
    fn two_maps(dust2: Assets) -> Vec<Assets> {
        let mut snow = assets().expect("loaded once already");
        (snow.map, snow.map_hash) = ("fy_snow".into(), 3);
        snow.world = Box::new(sim::boxworld::BoxWorld::default().with([-4096.0, -4096.0, -64.0], [4096.0, 4096.0, 0.0]));
        vec![dust2, snow]
    }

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
    fn pinned_rooms_post_their_adverts_in_turn() {
        use crate::game::ADVERT_TICKS;
        let Some(a) = assets() else { return };
        let mut r = Rooms::new(two_maps(a), 3);
        let (code, id, _) = r.join(&hello_room("a", "JUTALOM")).unwrap();
        let got = |out: Vec<(String, u8, ServerMsg)>| -> Vec<String> {
            out.into_iter().filter_map(|(c, to, m)| match m {
                ServerMsg::Chat { format: chat::ADVERT, text, .. } if c == code && to == id => Some(text),
                _ => None,
            }).collect()
        };
        assert!(got(ticks(&mut r, ADVERT_TICKS - 1)).is_empty());
        assert_eq!(got(ticks(&mut r, 1)), [r.rooms["JUTALOM"].game.adverts[0].clone()]);
        assert!(r.rooms["JUTALOM"].game.adverts[0].contains("/korvegi"));
        assert_eq!(got(ticks(&mut r, ADVERT_TICKS)), [r.rooms["JUTALOM"].game.adverts[1].clone()]);
        let has = |room: &str, s: &str| r.rooms[room].game.adverts.iter().any(|l| l.contains(s));
        // This test loads one of bhop's maps, so it has no vote; with more it gets the /rtv line.
        assert!(!has("BHOP", "/rtv") && has("BHOP", "/rs") && has("BHOP", "walkerv") && has("BHOP", "harapalb"));
        assert!(adverts(PINNED[1].2, true).iter().any(|l| l.contains("/rtv")));
        assert!(has("SNOW", "/korvegi") && !has("SNOW", "/rtv") && !has("SNOW", "/rs"));
    }

    #[test]
    fn create_join_and_isolation() {
        let Some(a) = assets() else { return };
        let mut r = Rooms::new(two_maps(a), 42);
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
        let mut r = Rooms::new(two_maps(a), 7);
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
        let mut r = Rooms::new(two_maps(a), 3);
        let s = RoomSettings { name: "  Test ".into(), public: true, max_players: 2, start_money: 5000, map: "de_dust2".into(), addons: 0 };
        let (code, id, _) = r.join(&create("host", s.clone())).unwrap();
        r.join(&create("priv", RoomSettings { public: false, ..s.clone() })).unwrap();
        let (unnamed, _, _) = r.join(&create("bob", RoomSettings { name: " ".into(), ..s.clone() })).unwrap();
        let ServerMsg::Rooms { maps, rooms } = r.list() else { panic!() };
        assert_eq!(maps, ["de_dust2", "fy_snow"]);
        assert_eq!(rooms.len(), PINNED.len() + 2, "the pinned rooms and two public ones; the private room isn't listed");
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
        assert_eq!(r.join(&create("x", RoomSettings { addons: 128, ..s.clone() })).unwrap_err(), "unknown addon");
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
    fn jutalom_moves_to_the_next_map_after_each_match() {
        let Some(a) = assets() else { return };
        let mut maps = two_maps(a);
        maps[1].map = "de_dust2_snow".into(); // the copy stands in for de_dust2_snow
        let mut r = Rooms::new(maps, 9);
        let ids: Vec<u8> = ["a", "b"].iter().map(|n| r.join(&hello_room(n, "JUTALOM")).unwrap().1).collect();
        for &id in &ids {
            r.message("JUTALOM", id, ClientMsg::JoinTeam { team: sim::protocol::team::AUTO, skin: 0 });
        }
        let map_of = |r: &Rooms| r.rooms["JUTALOM"].settings.map.clone();
        for want in ["de_dust2_snow", "de_dust2"] {
            r.rooms.get_mut("JUTALOM").unwrap().game.end_match();
            let out = ticks(&mut r, 3);
            let told: Vec<u8> = out.iter().filter(|(c, _, m)| c == "JUTALOM" && matches!(m, ServerMsg::Reject { map, .. } if map == want)).map(|(_, id, _)| *id).collect();
            assert_eq!(told, ids, "every player is sent to {want}");
            assert_eq!(map_of(&r), want);
            assert_eq!(r.rooms["JUTALOM"].game.player_count(), 0, "they join the new game again");
            for n in ["a", "b"] {
                let hello = match hello_room(n, "JUTALOM") {
                    ClientMsg::Hello { version, weapons_hash, name, room, settings, .. } => ClientMsg::Hello { version, map_hash: r.maps[want].map_hash, weapons_hash, name, room, settings },
                    _ => unreachable!(),
                };
                r.join(&hello).unwrap();
            }
            for &id in &ids {
                r.message("JUTALOM", id, ClientMsg::JoinTeam { team: sim::protocol::team::AUTO, skin: 0 });
            }
        }
        // bhop rotates through its loaded maps too.
        assert_eq!(r.rooms["BHOP"].rotation, ["de_dust2", "de_dust2_snow"]);
    }

    #[test]
    fn rock_the_vote_changes_the_map_and_is_off_on_one_map_rooms() {
        use sim::protocol::SNAPSHOT_EVERY;
        let Some(a) = assets() else { return };
        let mut maps = two_maps(a);
        let mut dust2_snow = assets().expect("loaded once already");
        (dust2_snow.map, dust2_snow.map_hash) = ("de_dust2_snow".into(), 4);
        maps.push(dust2_snow);
        let mut r = Rooms::new(maps, 11);
        let ids: Vec<u8> = ["a", "b"].iter().map(|n| r.join(&hello_room(n, "JUTALOM")).unwrap().1).collect();
        for &id in &ids {
            r.message("JUTALOM", id, ClientMsg::Say { team: false, text: "/rtv".into() });
        }
        let menus = ticks(&mut r, SNAPSHOT_EVERY).into_iter().filter(|(_, _, m)| matches!(m, ServerMsg::MapVote { maps, seconds: 10 } if maps == &["de_dust2", "de_dust2_snow"])).count();
        assert_eq!(menus, 2, "both players get the vote menu");
        r.message("JUTALOM", ids[0], ClientMsg::Vote { choice: 1 });
        let out = ticks(&mut r, 10 * TICK_RATE);
        let told: Vec<u8> = out.iter().filter(|(c, _, m)| c == "JUTALOM" && matches!(m, ServerMsg::Reject { map, .. } if map == "de_dust2_snow")).map(|(_, id, _)| *id).collect();
        assert_eq!(told, ids);
        assert_eq!(r.rooms["JUTALOM"].settings.map, "de_dust2_snow");
        assert_eq!(r.rooms["JUTALOM"].game.rtv.maps, ["de_dust2", "de_dust2_snow"], "the next game can vote again");
        // bhop votes on and rotates through its loaded maps; fy_snow (one map) says voting is off.
        assert_eq!((r.rooms["BHOP"].game.rtv.maps.len(), r.rooms["BHOP"].rotation.len()), (2, 2));
        let snow = match hello_room("c", "SNOW") {
            ClientMsg::Hello { version, weapons_hash, name, room, settings, .. } => ClientMsg::Hello { version, map_hash: 3, weapons_hash, name, room, settings },
            _ => unreachable!(),
        };
        let (_, c, _) = r.join(&snow).unwrap();
        r.message("SNOW", c, ClientMsg::Say { team: false, text: "RTV".into() });
        assert!(ticks(&mut r, SNAPSHOT_EVERY).iter().any(|(code, _, m)| code == "SNOW" && matches!(m, ServerMsg::Chat { format: sim::protocol::chat::ADVERT, text, .. } if text.contains("off"))));
    }

    #[test]
    fn the_pinned_rooms_always_exist_with_their_addons() {
        let Some(a) = assets() else { return };
        let mut r = Rooms::new(two_maps(a), 5);
        let ServerMsg::Rooms { rooms, .. } = r.list() else { panic!() };
        let got: Vec<_> = rooms.iter().map(|i| (i.code.as_str(), i.name.as_str(), i.addons, i.max)).collect();
        assert_eq!(got, [("JUTALOM", "[datstrike] Jutalom a nap végén", addons::JUMP_PARACHUTE | addons::RESET_SCORE | addons::SOUNDS | addons::ROUND_MUSIC, 16), ("BHOP", "[datstrike] bhop", PINNED[1].2, 16), ("SNOW", "[datstrike] fy_snow", addons::SOUNDS | addons::ROUND_MUSIC, 16)]);
        let snow_map: Vec<_> = rooms.iter().map(|i| i.map.as_str()).collect();
        assert_eq!(snow_map, ["de_dust2", "de_dust2", "fy_snow"]);
        // fy_snow: a dust2 hello is told the room's map, and a fy_snow hello gets in.
        let snow = |name: &str| match hello_room(name, "SNOW") {
            ClientMsg::Hello { version, weapons_hash, name, room, settings, .. } => ClientMsg::Hello { version, map_hash: 3, weapons_hash, name, room, settings },
            _ => unreachable!(),
        };
        assert!(r.join(&hello_room("d", "SNOW")).is_err());
        assert_eq!(r.map_for(&hello_room("d", "SNOW")), "fy_snow");
        assert_eq!(r.map_for(&hello_room("d", "BHOP")), "", "the hello's own map");
        for (code, ..) in PINNED {
            let (code, id, _) = r.join(&if code == "SNOW" { snow("a") } else { hello_room("a", code) }).unwrap();
            r.leave(&code, id);
        }
        ticks(&mut r, EMPTY_ROOM_TICKS * 2);
        for (code, ..) in PINNED {
            assert!(r.join(&if code == "SNOW" { snow("b") } else { hello_room("b", code) }).is_ok(), "{code} never expires");
        }
        // Only dust2 loaded: no fy_snow room.
        let Some(a) = assets() else { return };
        assert_eq!(Rooms::new(vec![a], 1).counts().0, PINNED.len() - 1);
    }

    #[test]
    fn empty_rooms_expire() {
        let Some(a) = assets() else { return };
        let mut r = Rooms::new(two_maps(a), 9);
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
