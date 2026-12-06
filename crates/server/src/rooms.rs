//! Rooms: independent games on one server, found by a short code. An empty Hello room creates a
//! room; a code joins it. Rooms share the loaded map and models; empty rooms expire.

use crate::game::{Assets, Game};
use sim::pmove::TICK_RATE;
use sim::protocol::{ClientMsg, ServerMsg};
use std::collections::BTreeMap;
use std::rc::Rc;

pub const MAX_ROOMS: usize = 64;
pub const ROOM_PLAYERS: usize = 16;
/// An empty room lives this long (so a reload or a late invite still finds it).
pub const EMPTY_ROOM_TICKS: u32 = 60 * TICK_RATE;
/// No 0/O or 1/I: codes are read aloud and typed.
const CODE_CHARS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
pub const CODE_LEN: usize = 5;

struct Room {
    game: Game,
    empty_ticks: u32,
}

pub struct Rooms {
    assets: Rc<Assets>,
    rooms: BTreeMap<String, Room>,
    rng: u64,
}

impl Rooms {
    /// `seed` varies the codes between server runs (any nonzero value).
    pub fn new(assets: Assets, seed: u64) -> Rooms {
        Rooms { assets: Rc::new(assets), rooms: BTreeMap::new(), rng: seed | 1 }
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
        let ClientMsg::Hello { room, .. } = hello else { return Err("expected hello".into()) };
        let (code, joined) = if room.is_empty() {
            if self.rooms.len() >= MAX_ROOMS {
                return Err("server is full, try again later".into());
            }
            let mut game = Game::new(self.assets.clone());
            // Only a successful join creates the room: bad hellos can't fill the server.
            let joined = game.join(hello)?;
            let code = self.new_code();
            self.rooms.insert(code.clone(), Room { game, empty_ticks: 0 });
            (code, joined)
        } else {
            let r = self.rooms.get_mut(room).ok_or_else(|| format!("no room {room}"))?;
            if r.game.player_count() >= ROOM_PLAYERS {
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
                r.empty_ticks += 1;
                return r.empty_ticks < EMPTY_ROOM_TICKS;
            }
            r.empty_ticks = 0;
            for (id, m) in r.game.tick() {
                send(code, id, m);
            }
            true
        });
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
            ClientMsg::Hello { version, map_hash, weapons_hash, name, .. } => ClientMsg::Hello { version, map_hash, weapons_hash, name, room: room.into() },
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
        let mut r = Rooms::new(a, 42);
        let (code, a_id, welcome) = r.join(&hello_room("a", "")).unwrap();
        assert_eq!(code.len(), CODE_LEN);
        assert!(matches!(welcome, ServerMsg::Welcome { ref room, .. } if *room == code));
        let (code_b, b_id, _) = r.join(&hello_room("b", &code)).unwrap();
        assert_eq!(code_b, code);
        let (other, _, _) = r.join(&hello_room("c", "")).unwrap();
        assert_ne!(other, code);
        assert_eq!(r.counts(), (2, 3));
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
        let mut r = Rooms::new(a, 7);
        assert_eq!(r.join(&hello_room("x", "ZZZZZ")).unwrap_err(), "no room ZZZZZ");
        let (code, _, _) = r.join(&hello_room("p0", "")).unwrap();
        for i in 1..ROOM_PLAYERS {
            r.join(&hello_room(&format!("p{i}"), &code)).unwrap();
        }
        assert!(r.join(&hello_room("late", &code)).unwrap_err().contains("full"));
        // A bad hello (wrong map) creates no room.
        let bad = match hello_room("bad", "") {
            ClientMsg::Hello { version, weapons_hash, name, room, .. } => ClientMsg::Hello { version, map_hash: 999, weapons_hash, name, room },
            _ => unreachable!(),
        };
        assert!(r.join(&bad).is_err());
        assert_eq!(r.counts().0, 1);
        for i in 1..MAX_ROOMS {
            r.join(&hello_room(&format!("o{i}"), "")).unwrap();
        }
        assert!(r.join(&hello_room("over", "")).unwrap_err().contains("server is full"));
    }

    #[test]
    fn empty_rooms_expire() {
        let Some(a) = assets() else { return };
        let mut r = Rooms::new(a, 9);
        let (code, id, _) = r.join(&hello_room("a", "")).unwrap();
        r.leave(&code, id);
        ticks(&mut r, EMPTY_ROOM_TICKS - 1);
        let (_, back, _) = r.join(&hello_room("back", &code)).expect("rejoin within the grace period");
        r.leave(&code, back);
        ticks(&mut r, EMPTY_ROOM_TICKS);
        assert_eq!(r.counts(), (0, 0));
        assert!(r.join(&hello_room("c", &code)).is_err());
    }
}
