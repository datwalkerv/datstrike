//! Network protocol (see `docs/PROTOCOL.md`): versioned, little-endian, hand-written codec.
//! One WebSocket binary message carries exactly one message; the first byte is its type.
//! Decoding is bounds-checked and returns an error on any malformed input (never panics).

use crate::combat::{Loadout, ShellStage, WeaponState};
use crate::player::{addons, Actor, AddonState, PlayerCmd};
use crate::pmove::PlayerState;
use formats::reader::Reader;
use glam::{Vec2, Vec3};

pub const VERSION: u16 = 15;
/// Largest message a client may send (the server drops the connection above this).
pub const MAX_CLIENT_MESSAGE: usize = 4096;
pub const MAX_NAME: usize = 24;
/// Commands per Input message.
pub const MAX_CMDS: usize = 64;
pub const MAX_PLAYERS: usize = 32;
/// Room codes: uppercase ASCII letters and digits, at most this many.
pub const MAX_ROOM_CODE: usize = 8;
/// The server sends a snapshot every this many ticks (32 Hz).
pub const SNAPSHOT_EVERY: u32 = 2;

pub mod team {
    pub const T: u8 = 0;
    pub const CT: u8 = 1;
    /// Joined but not on a team yet: never alive, not drawn.
    pub const SPEC: u8 = 2;
    /// `JoinTeam` only: let the server pick the smaller team.
    pub const AUTO: u8 = 0xFF;
}

/// Player skins per team (`PLAYER_MODELS` holds the four T skins, then the four CT skins).
pub const SKINS: u8 = 4;

/// FNV-1a 64: content hash used to check that client and server load the same map/weapons.
pub fn fnv64(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3))
}

#[derive(Clone, Debug, PartialEq)]
pub enum ClientMsg {
    /// `room`: the code of the room to join; empty creates a new room with `settings`
    /// (ignored when joining).
    Hello { version: u16, map_hash: u64, weapons_hash: u64, name: String, room: String, settings: RoomSettings },
    /// Consecutive commands `first_seq, first_seq + 1, ...`. `view_tick` is the (fractional) server
    /// tick the client was rendering other players at: the server rewinds to it for hit tests.
    Input { view_tick: f64, first_seq: u32, cmds: Vec<PlayerCmd> },
    /// `rtt_ms` is the client's latest measured round trip (shown on the scoreboard).
    Ping { client_time: f64, rtt_ms: u16 },
    /// Change the player's name mid-game.
    Rename { name: String },
    /// Join `team` (T, CT or `team::AUTO`) as skin `skin` (0..SKINS). The server answers with `Team`.
    JoinTeam { team: u8, skin: u8 },
    /// Buy a weapon (its def index) or one of the `buy` items. Refusals come back as `Notice`.
    Buy { item: u8 },
    /// Drop the weapon in hand (CS `drop`, key G); the knife can't be dropped.
    Drop,
    /// Toggle night vision (CS `nightvision`, key N); the server answers with an `Item` sound.
    NightVision,
    /// Sent instead of `Hello` on a fresh connection: the server answers with `Rooms` (or
    /// `Reject` on a version mismatch) and closes.
    ListRooms { version: u16 },
    /// Chat (CS `say`, key Y; `say_team`, key U): answered with `Chat` to each recipient.
    Say { team: bool, text: String },
    /// A map vote choice: an index into `ServerMsg::MapVote::maps`.
    Vote { choice: u8 },
}

/// `ServerMsg::Chat` formats: CS `#Cstrike_Chat_*` (`cstrike_english.txt`).
pub mod chat {
    pub const ALL: u8 = 0;
    pub const ALL_DEAD: u8 = 1;
    pub const ALL_SPEC: u8 = 2;
    pub const CT: u8 = 3;
    pub const T: u8 = 4;
    pub const CT_DEAD: u8 = 5;
    pub const T_DEAD: u8 = 6;
    pub const SPEC: u8 = 7;
    /// `#Game_radio`: drawn by the client for radio messages (never sent in `Chat`).
    pub const RADIO: u8 = 8;
    /// A plain server line, `text` only (unused now: announcements go out as `ADVERT`).
    pub const SERVER: u8 = 9;
    /// A server advert (AMXX "Advert Messages"): `text` after a green `[Információ]` tag.
    pub const ADVERT: u8 = 10;
    /// The localization keys, by format: their length sets the CS text limit.
    pub const KEYS: [&str; 8] = ["#Cstrike_Chat_All", "#Cstrike_Chat_AllDead", "#Cstrike_Chat_AllSpec", "#Cstrike_Chat_CT", "#Cstrike_Chat_T", "#Cstrike_Chat_CT_Dead", "#Cstrike_Chat_T_Dead", "#Cstrike_Chat_Spec"];
}
/// Longest chat text a client may send (the CS message-mode buffer).
pub const MAX_SAY: usize = 127;

/// A new room's settings (the server validates them).
#[derive(Clone, Debug, PartialEq)]
pub struct RoomSettings {
    /// Shown in the room list; empty gets "<player>'s room".
    pub name: String,
    /// Listed in `Rooms`; a private room is joined by code only.
    pub public: bool,
    pub max_players: u8,
    /// CS `mp_startmoney`.
    pub start_money: u16,
    /// Map name (e.g. "de_dust2"); empty is the server's map.
    pub map: String,
    /// `player::addons` bits.
    pub addons: u8,
}

impl Default for RoomSettings {
    fn default() -> Self {
        RoomSettings { name: String::new(), public: true, max_players: 16, start_money: 800, map: String::new(), addons: 0 }
    }
}

/// One public room in `Rooms`.
#[derive(Clone, Debug, PartialEq)]
pub struct RoomInfo {
    pub code: String,
    pub name: String,
    pub map: String,
    pub players: u8,
    pub max: u8,
    /// A `phase` value.
    pub phase: u8,
    pub addons: u8,
}

/// A weapon lying in (or flying through) the world, dropped by a player.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ItemSnap {
    pub id: u16,
    /// Weapon definition index (drawn with its `world_model`), `SHIELD_ITEM`, `KEVLAR_ITEM` or `SUIT_ITEM`.
    pub weapon: u8,
    pub origin: Vec3,
    pub yaw: f32,
}

/// `ItemSnap::weapon` of a dropped tactical shield (`weapons::SHIELD_WORLD_MODEL`).
pub const SHIELD_ITEM: u8 = 255;
/// `ItemSnap::weapon` of the map's floor armor (`weapons::KEVLAR_WORLD_MODEL`, `SUIT_WORLD_MODEL`).
pub const KEVLAR_ITEM: u8 = 253;
pub const SUIT_ITEM: u8 = 254;

/// At most this many items are sent: the map's floor items (fy_snow has 58) plus dropped weapons.
pub const MAX_ITEMS: usize = 128;

/// `ClientMsg::Buy` items that are not weapons.
pub mod buy {
    /// One pack of ammo for the primary / pistol (CS `buyammo1` / `buyammo2`, keys , and .).
    pub const PRIMARY_AMMO: u8 = 200;
    pub const SECONDARY_AMMO: u8 = 201;
    /// As much as fits (CS `primammo` / `secammo`, buy menu 6 and 7).
    pub const PRIMARY_AMMO_FULL: u8 = 202;
    pub const SECONDARY_AMMO_FULL: u8 = 203;
    pub const VEST: u8 = 204;
    pub const VESTHELM: u8 = 205;
    pub const DEFUSER: u8 = 206;
    pub const NVG: u8 = 207;
    /// The tactical shield (CT, `weapons::SHIELD_PRICE`).
    pub const SHIELD: u8 = 208;
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlayerSnap {
    pub id: u8,
    pub team: u8,
    pub model: u8,
    pub origin: Vec3,
    pub velocity: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub ducked: bool,
    pub alive: bool,
    pub on_ground: bool,
    pub reloading: bool,
    pub weapon: u8,
    /// Index into `playeranim::DEATH_SEQUENCES` (meaningful when dead).
    pub death_seq: u8,
    /// Carries the tactical shield (`Loadout::shield`), and has it raised.
    pub shield: bool,
    pub shield_up: bool,
    /// Parachute addon: open (drawn with `parachute.mdl`).
    pub parachute: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GameEvent {
    /// `alt`: fired in the weapon's secondary mode (silenced shot, knife stab).
    /// `origin`/`dir`: the bullet's eye position and spread-applied direction (for effects).
    /// `pellet`: a shotgun pellet after the first (no sound or animation of its own).
    Shot { player: u8, weapon: u8, alt: bool, pellet: bool, origin: Vec3, dir: Vec3 },
    Hit { attacker: u8, victim: u8, group: i8, damage: f32 },
    /// `killer == victim` for falls.
    Kill { killer: u8, victim: u8, weapon: u8, headshot: bool },
    /// A new round: freeze time begins.
    RoundStart,
    /// Freeze time is over ("go go go").
    RoundLive,
    /// `winner`: `team::T`, `team::CT`, or `DRAW`; `reason`: one of `end`.
    RoundEnd { winner: u8, reason: u8 },
    /// The match is over (`winner` as in RoundEnd); a new one starts after the final scoreboard.
    MatchEnd { winner: u8 },
    /// `player` got an item (bought it): play `ITEM_SOUNDS[sound]` from them.
    Item { player: u8, sound: u8 },
    /// `player` threw grenade def `weapon` (third-person throw; teammates hear "Fire in the hole!"),
    /// or started arming the C4 (`weapon` is the C4: the third-person animation only).
    Throw { player: u8, weapon: u8 },
    /// A thrown grenade of def `weapon` hit something.
    Bounce { weapon: u8, origin: Vec3 },
    /// Grenade def `weapon` went off at `origin`.
    Explode { weapon: u8, origin: Vec3 },
    /// `player` is blinded (CS `UTIL_ScreenFade`): white at `alpha` for `hold` s, then fading over `fade` s.
    Flash { player: u8, hold: f32, fade: f32, alpha: u8 },
    /// `player` planted the bomb ("The bomb has been planted!", the radio, `c4_plant`).
    BombPlanted { player: u8 },
    /// `player` started defusing (`seconds`: 5 with a kit, 10 without), or stopped (0).
    Defuse { player: u8, seconds: f32 },
    /// `player` defused the bomb (`c4_disarmed`).
    BombDefused { player: u8 },
}

/// What CS plays when a player gets an item (`GameEvent::Item`): ammo (`GiveAmmo`), a weapon
/// (`AddPlayerItem`), Kevlar or Kevlar+Helmet, the defuse kit (thigh pack), night vision, and
/// switching night vision on or off.
pub const ITEM_SOUNDS: [&str; 7] = ["items/9mmclip1.wav", "items/gunpickup2.wav", "items/ammopickup2.wav", "items/kevlar.wav", "items/equip_nvg.wav", "items/nvg_on.wav", "items/nvg_off.wav"];
pub mod item_sound {
    pub const AMMO: u8 = 0;
    pub const WEAPON: u8 = 1;
    pub const ARMOR: u8 = 2;
    pub const DEFUSER: u8 = 3;
    pub const NVG: u8 = 4;
    pub const NVG_ON: u8 = 5;
    pub const NVG_OFF: u8 = 6;
}

/// `RoundEnd` winner when nobody won.
pub const DRAW: u8 = 2;

/// Why a round ended (`GameEvent::RoundEnd::reason`).
pub mod end {
    /// The other team was eliminated.
    pub const ELIMINATED: u8 = 0;
    /// The round time ran out with no bomb planted (CT win: "Target saved").
    pub const TIME: u8 = 1;
    pub const BOMB_EXPLODED: u8 = 2;
    pub const BOMB_DEFUSED: u8 = 3;
    /// Both teams have players now: the match starts.
    pub const COMMENCING: u8 = 4;
    /// Both teams died at once.
    pub const DRAW: u8 = 5;
}

/// Round phases (`RoundInfo::phase`).
pub mod phase {
    /// Until both teams have a player: respawning deathmatch.
    pub const WARMUP: u8 = 0;
    pub const FREEZE: u8 = 1;
    pub const LIVE: u8 = 2;
    pub const PLANTED: u8 = 3;
    pub const ROUND_END: u8 = 4;
    /// The final scoreboard before the match restarts.
    pub const MATCH_END: u8 = 5;
}

/// Round state as one receiver sees it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RoundInfo {
    pub phase: u8,
    /// Seconds until the phase ends (the round clock while live, the bomb timer once planted).
    pub time_left: f32,
    /// Rounds won, indexed by team (T, CT).
    pub score: [u8; 2],
    /// The receiver's money.
    pub money: u16,
    /// The receiver may buy now: alive, in its team's buy zone, within the buy time.
    pub can_buy: bool,
    /// The planted bomb: where it lies and its yaw.
    pub bomb: Option<(Vec3, f32)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub tick: u32,
    /// Last command sequence the server has applied for this client.
    pub ack_seq: u32,
    /// The receiving player's full state after `ack_seq` (prediction resets to it and replays).
    pub you: Option<Actor>,
    pub round: RoundInfo,
    /// Every other player.
    pub players: Vec<PlayerSnap>,
    /// Dropped weapons.
    pub items: Vec<ItemSnap>,
    /// Events since the previous snapshot.
    pub events: Vec<GameEvent>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScoreEntry {
    pub id: u8,
    pub team: u8,
    pub name: String,
    pub kills: u16,
    pub deaths: u16,
    pub ping_ms: u16,
    pub alive: bool,
    /// Carries the C4 (the scoreboard shows it to terrorists).
    pub bomb: bool,
}

#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)] // snapshots are nearly every message; boxing them buys nothing
pub enum ServerMsg {
    /// `room`: the code of the room joined (share it to invite friends).
    Welcome { id: u8, team: u8, tick: u32, room: String },
    /// `map`: the room's map when the Hello's map is another one (the client loads it and
    /// joins again), else empty.
    Reject { reason: String, map: String },
    Snapshot(Snapshot),
    Pong { client_time: f64 },
    Scores(Vec<ScoreEntry>),
    /// Answer to `JoinTeam`: the player's team now; `refused` when the chosen team was full
    /// (CS `mp_limitteams 2`).
    Team { team: u8, refused: bool },
    /// A centre-screen message for this player (CS `HUD_PRINTCENTER`, e.g. buy refusals).
    Notice { text: String },
    /// Answer to `ListRooms`: the maps a new room can use and the public rooms.
    Rooms { maps: Vec<String>, rooms: Vec<RoomInfo> },
    /// A chat line: `format` (a `chat` value), the sender's team (colours the name) and name.
    Chat { format: u8, team: u8, name: String, text: String },
    /// A map vote opened (rock the vote): pick one of `maps` (`ClientMsg::Vote`) within `seconds`.
    MapVote { maps: Vec<String>, seconds: u8 },
}

// ---- writer ----

#[derive(Default)]
struct W(Vec<u8>);

impl W {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn bool(&mut self, v: bool) {
        self.0.push(v as u8);
    }
    fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn f32(&mut self, v: f32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn f64(&mut self, v: f64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn vec3(&mut self, v: Vec3) {
        for c in v.to_array() {
            self.f32(c);
        }
    }
    fn str(&mut self, s: &str) {
        let b = &s.as_bytes()[..s.len().min(255)];
        self.u8(b.len() as u8);
        self.0.extend_from_slice(b);
    }
    /// Length prefix for a list; lists are capped at 255 entries.
    fn count(&mut self, n: usize) {
        self.u8(n.min(255) as u8);
    }
}

// ---- reader ----

type Res<T> = Result<T, String>;

struct R<'a>(Reader<'a>);

impl<'a> R<'a> {
    fn new(b: &'a [u8]) -> Self {
        R(Reader::new(b, "message"))
    }
    fn u8(&mut self) -> Res<u8> {
        self.0.u8().map_err(|e| e.to_string())
    }
    fn bool(&mut self) -> Res<bool> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            v => Err(format!("bad bool {v}")),
        }
    }
    fn u16(&mut self) -> Res<u16> {
        self.0.u16().map_err(|e| e.to_string())
    }
    fn u32(&mut self) -> Res<u32> {
        self.0.u32().map_err(|e| e.to_string())
    }
    fn u64(&mut self) -> Res<u64> {
        Ok(u64::from_le_bytes(self.0.array::<8>().map_err(|e| e.to_string())?))
    }
    fn f32(&mut self) -> Res<f32> {
        let v = self.0.f32().map_err(|e| e.to_string())?;
        if v.is_finite() {
            Ok(v)
        } else {
            Err("non-finite number".into())
        }
    }
    fn f64(&mut self) -> Res<f64> {
        let v = f64::from_le_bytes(self.0.array::<8>().map_err(|e| e.to_string())?);
        if v.is_finite() {
            Ok(v)
        } else {
            Err("non-finite number".into())
        }
    }
    fn vec3(&mut self) -> Res<Vec3> {
        Ok(Vec3::new(self.f32()?, self.f32()?, self.f32()?))
    }
    fn str(&mut self, max: usize) -> Res<String> {
        let n = self.u8()? as usize;
        if n > max {
            return Err("string too long".into());
        }
        let b = self.0.bytes(n).map_err(|e| e.to_string())?;
        String::from_utf8(b.to_vec()).map_err(|_| "string is not UTF-8".into())
    }
    /// A room code: empty, or uppercase ASCII letters and digits.
    fn room(&mut self) -> Res<String> {
        let s = self.str(MAX_ROOM_CODE)?;
        if s.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()) {
            Ok(s)
        } else {
            Err("bad room code".into())
        }
    }
    fn end(&self) -> Res<()> {
        if self.0.remaining() == 0 {
            Ok(())
        } else {
            Err("trailing bytes".into())
        }
    }
}

// ---- actor (own full state) ----

fn write_actor(w: &mut W, a: &Actor) {
    let s = &a.state;
    w.vec3(s.origin);
    w.vec3(s.velocity);
    w.u8(s.on_ground as u8 | (s.ducked as u8) << 1 | (a.frozen as u8) << 2 | (a.helmet as u8) << 3 | (a.defuser as u8) << 4 | (a.nvg as u8) << 5 | (a.loadout.shield as u8) << 6 | (a.loadout.shield_up as u8) << 7);
    w.u8(s.old_buttons);
    w.f32(a.health);
    w.f32(a.armor);
    w.bool(a.alive);
    let l = &a.loadout;
    w.u8(l.current as u8);
    w.u8(l.last as u8);
    w.f32(l.punch.x);
    w.f32(l.punch.y);
    w.f64(l.next_attack);
    w.f64(l.next_attack2);
    w.bool(l.prev_attack);
    w.bool(l.prev_attack2);
    w.count(l.weapons.len());
    w.u32(l.owned);
    // Only carried weapons' states travel; the rest are default.
    for (_, ws) in l.weapons.iter().enumerate().filter(|(i, _)| l.owns(*i)) {
        w.u16(ws.clip as u16);
        w.u16(ws.shots as u16);
        w.f64(ws.reload_done.unwrap_or(-1.0));
        w.u8(match ws.shell {
            ShellStage::None => 0,
            ShellStage::Start => 1,
            ShellStage::Insert => 2,
        });
        w.f64(ws.decrease_at);
        w.f32(ws.accuracy);
        w.f64(ws.last_fire);
        // C4 arming and grenade throw state (bit 128: their timers follow): without them a replay
        // restarts the plant every snapshot.
        let timed = ws.armed_at.is_some() || ws.pin || ws.thrown;
        w.u8(ws.spraying as u8 | (ws.kick_right as u8) << 1 | (ws.alt as u8) << 2 | (ws.left as u8) << 3 | (ws.placing as u8) << 4 | (ws.pin as u8) << 5 | (ws.thrown as u8) << 6 | (timed as u8) << 7);
        if timed {
            w.f64(ws.armed_at.unwrap_or(-1.0));
            w.f64(ws.idle_at);
        }
        w.u8(ws.zoom);
        w.u8(ws.resume_zoom);
        w.u8(ws.burst_left);
        if ws.burst_left > 0 {
            w.f64(ws.burst_at);
            w.f32(ws.burst_spread);
        }
    }
    w.count(l.ammo.len());
    for &n in &l.ammo {
        w.u16(n as u16);
    }
    let ad = &a.addons;
    w.u8(ad.flags);
    if ad.flags != 0 {
        w.u8(ad.air_jumps | (ad.parachute as u8) << 4 | (ad.low_gravity as u8) << 5 | (ad.use_from_ground as u8) << 6);
        w.u32(ad.air_jump_at);
    }
}

fn read_actor(r: &mut R) -> Res<Actor> {
    let origin = r.vec3()?;
    let velocity = r.vec3()?;
    let flags = r.u8()?;
    let old_buttons = r.u8()?;
    let state = PlayerState { origin, velocity, on_ground: flags & 1 != 0, ducked: flags & 2 != 0, old_buttons };
    let health = r.f32()?;
    let armor = r.f32()?;
    let alive = r.bool()?;
    let current = r.u8()? as usize;
    let last = r.u8()? as usize;
    let punch = Vec2::new(r.f32()?, r.f32()?);
    let next_attack = r.f64()?;
    let next_attack2 = r.f64()?;
    let prev_attack = r.bool()?;
    let prev_attack2 = r.bool()?;
    let n = r.u8()? as usize;
    let owned = r.u32()?;
    if current >= n.max(1) || last >= n.max(1) || n > 32 || (n < 32 && owned >> n != 0) {
        return Err("weapon out of range".into());
    }
    let mut weapons = vec![WeaponState::default(); n];
    for ws in weapons.iter_mut().enumerate().filter(|(i, _)| owned & (1 << i) != 0).map(|(_, w)| w) {
        ws.clip = r.u16()? as u32;
        ws.shots = r.u16()? as u32;
        let rd = r.f64()?;
        ws.reload_done = (rd >= 0.0).then_some(rd);
        ws.shell = match r.u8()? {
            0 => ShellStage::None,
            1 => ShellStage::Start,
            2 => ShellStage::Insert,
            _ => return Err("bad shell stage".into()),
        };
        ws.decrease_at = r.f64()?;
        ws.accuracy = r.f32()?;
        ws.last_fire = r.f64()?;
        let f = r.u8()?;
        (ws.spraying, ws.kick_right, ws.alt, ws.left) = (f & 1 != 0, f & 2 != 0, f & 4 != 0, f & 8 != 0);
        (ws.placing, ws.pin, ws.thrown) = (f & 16 != 0, f & 32 != 0, f & 64 != 0);
        if f & 128 != 0 {
            let armed = r.f64()?;
            ws.armed_at = (armed >= 0.0).then_some(armed);
            ws.idle_at = r.f64()?;
        }
        ws.zoom = r.u8()?;
        ws.resume_zoom = r.u8()?;
        ws.burst_left = r.u8()?;
        if ws.burst_left > 0 {
            ws.burst_at = r.f64()?;
            ws.burst_spread = r.f32()?;
        }
    }
    let ammo = (0..r.u8()?).map(|_| r.u16().map(u32::from)).collect::<Res<Vec<u32>>>()?;
    let loadout = Loadout { weapons, owned, ammo, current, last, punch, next_attack, next_attack2, prev_attack, prev_attack2, shield: flags & 64 != 0, shield_up: flags & 128 != 0 };
    let mut ad = AddonState { flags: r.u8()?, ..Default::default() };
    if ad.flags & !addons::ALL != 0 {
        return Err("unknown addon".into());
    }
    if ad.flags != 0 {
        let f = r.u8()?;
        (ad.air_jumps, ad.parachute, ad.low_gravity, ad.use_from_ground) = (f & 15, f & 16 != 0, f & 32 != 0, f & 64 != 0);
        ad.air_jump_at = r.u32()?;
    }
    Ok(Actor { state, loadout, health, alive, frozen: flags & 4 != 0, armor, helmet: flags & 8 != 0, defuser: flags & 16 != 0, nvg: flags & 32 != 0, addons: ad })
}

// ---- messages ----

impl ClientMsg {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = W::default();
        match self {
            ClientMsg::Hello { version, map_hash, weapons_hash, name, room, settings } => {
                w.u8(1);
                w.u16(*version);
                w.u64(*map_hash);
                w.u64(*weapons_hash);
                w.str(name);
                w.str(room);
                w.str(&settings.name);
                w.bool(settings.public);
                w.u8(settings.max_players);
                w.u16(settings.start_money);
                w.str(&settings.map);
                w.u8(settings.addons);
            }
            ClientMsg::Input { view_tick, first_seq, cmds } => {
                w.u8(2);
                w.f64(*view_tick);
                w.u32(*first_seq);
                w.count(cmds.len().min(MAX_CMDS));
                for c in cmds.iter().take(MAX_CMDS) {
                    // Move intents are -1, 0 or 1 from keys; one byte each is exact for those.
                    w.u8((c.forward.clamp(-1.0, 1.0) * 127.0).round() as i8 as u8);
                    w.u8((c.side.clamp(-1.0, 1.0) * 127.0).round() as i8 as u8);
                    w.f32(c.yaw);
                    w.f32(c.pitch);
                    w.u8(c.buttons);
                    w.u8(c.weapon);
                }
            }
            ClientMsg::Ping { client_time, rtt_ms } => {
                w.u8(3);
                w.f64(*client_time);
                w.u16(*rtt_ms);
            }
            ClientMsg::Rename { name } => {
                w.u8(4);
                w.str(name);
            }
            ClientMsg::JoinTeam { team, skin } => {
                w.u8(5);
                w.u8(*team);
                w.u8(*skin);
            }
            ClientMsg::Buy { item } => {
                w.u8(6);
                w.u8(*item);
            }
            ClientMsg::Drop => w.u8(7),
            ClientMsg::NightVision => w.u8(8),
            ClientMsg::ListRooms { version } => {
                w.u8(9);
                w.u16(*version);
            }
            ClientMsg::Say { team, text } => {
                w.u8(10);
                w.bool(*team);
                w.str(text);
            }
            ClientMsg::Vote { choice } => {
                w.u8(11);
                w.u8(*choice);
            }
        }
        w.0
    }

    pub fn decode(b: &[u8]) -> Res<ClientMsg> {
        if b.len() > MAX_CLIENT_MESSAGE {
            return Err("message too large".into());
        }
        let mut r = R::new(b);
        let m = match r.u8()? {
            1 => ClientMsg::Hello {
                version: r.u16()?,
                map_hash: r.u64()?,
                weapons_hash: r.u64()?,
                name: r.str(MAX_NAME * 4)?,
                room: r.room()?,
                settings: RoomSettings { name: r.str(MAX_NAME * 4)?, public: r.bool()?, max_players: r.u8()?, start_money: r.u16()?, map: r.str(64)?, addons: r.u8()? },
            },
            2 => {
                let view_tick = r.f64()?;
                let first_seq = r.u32()?;
                let n = r.u8()? as usize;
                if n > MAX_CMDS {
                    return Err("too many commands".into());
                }
                let mut cmds = Vec::with_capacity(n);
                for _ in 0..n {
                    let axis = |v: u8| (v as i8 as f32 / 127.0).clamp(-1.0, 1.0);
                    let forward = axis(r.u8()?);
                    let side = axis(r.u8()?);
                    cmds.push(PlayerCmd { forward, side, yaw: r.f32()?, pitch: r.f32()?, buttons: r.u8()?, weapon: r.u8()? });
                }
                ClientMsg::Input { view_tick, first_seq, cmds }
            }
            3 => ClientMsg::Ping { client_time: r.f64()?, rtt_ms: r.u16()? },
            4 => ClientMsg::Rename { name: r.str(MAX_NAME * 4)? },
            5 => {
                let (t, skin) = (r.u8()?, r.u8()?);
                if !matches!(t, team::T | team::CT | team::AUTO) || skin >= SKINS {
                    return Err("bad team or skin".into());
                }
                ClientMsg::JoinTeam { team: t, skin }
            }
            6 => {
                let item = r.u8()?;
                if item >= 32 && !(buy::PRIMARY_AMMO..=buy::SHIELD).contains(&item) {
                    return Err("bad buy item".into());
                }
                ClientMsg::Buy { item }
            }
            7 => ClientMsg::Drop,
            8 => ClientMsg::NightVision,
            9 => ClientMsg::ListRooms { version: r.u16()? },
            10 => ClientMsg::Say { team: r.bool()?, text: r.str(MAX_SAY)? },
            11 => ClientMsg::Vote { choice: r.u8()? },
            t => return Err(format!("unknown client message {t}")),
        };
        r.end()?;
        Ok(m)
    }
}

impl ServerMsg {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = W::default();
        match self {
            ServerMsg::Welcome { id, team, tick, room } => {
                w.u8(1);
                w.u8(*id);
                w.u8(*team);
                w.u32(*tick);
                w.str(room);
            }
            ServerMsg::Reject { reason, map } => {
                w.u8(2);
                w.str(reason);
                w.str(map);
            }
            ServerMsg::Snapshot(s) => {
                w.u8(3);
                w.u32(s.tick);
                w.u32(s.ack_seq);
                match &s.you {
                    Some(a) => {
                        w.u8(1);
                        write_actor(&mut w, a);
                    }
                    None => w.u8(0),
                }
                w.u8(s.round.phase);
                w.f32(s.round.time_left);
                w.u8(s.round.score[0]);
                w.u8(s.round.score[1]);
                w.u16(s.round.money);
                w.bool(s.round.can_buy);
                w.bool(s.round.bomb.is_some());
                if let Some((o, yaw)) = s.round.bomb {
                    w.vec3(o);
                    w.f32(yaw);
                }
                w.count(s.players.len());
                for p in s.players.iter().take(255) {
                    w.u8(p.id);
                    w.u8(p.team);
                    w.u8(p.model);
                    w.vec3(p.origin);
                    w.vec3(p.velocity);
                    w.f32(p.yaw);
                    w.f32(p.pitch);
                    w.u8(p.ducked as u8 | (p.alive as u8) << 1 | (p.on_ground as u8) << 2 | (p.reloading as u8) << 3 | (p.shield as u8) << 4 | (p.shield_up as u8) << 5 | (p.parachute as u8) << 6);
                    w.u8(p.weapon);
                    w.u8(p.death_seq);
                }
                w.count(s.items.len().min(MAX_ITEMS));
                for it in s.items.iter().take(MAX_ITEMS) {
                    w.u16(it.id);
                    w.u8(it.weapon);
                    w.vec3(it.origin);
                    w.f32(it.yaw);
                }
                w.count(s.events.len());
                for e in s.events.iter().take(255) {
                    match *e {
                        GameEvent::Shot { player, weapon, alt, pellet, origin, dir } => {
                            w.u8(1);
                            w.u8(player);
                            w.u8(weapon);
                            w.u8(alt as u8 | (pellet as u8) << 1);
                            w.vec3(origin);
                            w.vec3(dir);
                        }
                        GameEvent::Hit { attacker, victim, group, damage } => {
                            w.u8(2);
                            w.u8(attacker);
                            w.u8(victim);
                            w.u8(group as u8);
                            w.f32(damage);
                        }
                        GameEvent::Kill { killer, victim, weapon, headshot } => {
                            w.u8(3);
                            w.u8(killer);
                            w.u8(victim);
                            w.u8(weapon);
                            w.bool(headshot);
                        }
                        GameEvent::RoundStart => w.u8(4),
                        GameEvent::RoundLive => w.u8(5),
                        GameEvent::RoundEnd { winner, reason } => {
                            w.u8(6);
                            w.u8(winner);
                            w.u8(reason);
                        }
                        GameEvent::MatchEnd { winner } => {
                            w.u8(7);
                            w.u8(winner);
                        }
                        GameEvent::Item { player, sound } => {
                            w.u8(8);
                            w.u8(player);
                            w.u8(sound);
                        }
                        GameEvent::Throw { player, weapon } => {
                            w.u8(9);
                            w.u8(player);
                            w.u8(weapon);
                        }
                        GameEvent::Bounce { weapon, origin } => {
                            w.u8(10);
                            w.u8(weapon);
                            w.vec3(origin);
                        }
                        GameEvent::Explode { weapon, origin } => {
                            w.u8(11);
                            w.u8(weapon);
                            w.vec3(origin);
                        }
                        GameEvent::Flash { player, hold, fade, alpha } => {
                            w.u8(12);
                            w.u8(player);
                            w.f32(hold);
                            w.f32(fade);
                            w.u8(alpha);
                        }
                        GameEvent::BombPlanted { player } => {
                            w.u8(13);
                            w.u8(player);
                        }
                        GameEvent::Defuse { player, seconds } => {
                            w.u8(14);
                            w.u8(player);
                            w.f32(seconds);
                        }
                        GameEvent::BombDefused { player } => {
                            w.u8(15);
                            w.u8(player);
                        }
                    }
                }
            }
            ServerMsg::Pong { client_time } => {
                w.u8(4);
                w.f64(*client_time);
            }
            ServerMsg::Team { team, refused } => {
                w.u8(6);
                w.u8(*team);
                w.bool(*refused);
            }
            ServerMsg::Notice { text } => {
                w.u8(7);
                w.str(text);
            }
            ServerMsg::Rooms { maps, rooms } => {
                w.u8(8);
                w.count(maps.len());
                for m in maps.iter().take(255) {
                    w.str(m);
                }
                w.count(rooms.len());
                for i in rooms.iter().take(255) {
                    w.str(&i.code);
                    w.str(&i.name);
                    w.str(&i.map);
                    w.u8(i.players);
                    w.u8(i.max);
                    w.u8(i.phase);
                    w.u8(i.addons);
                }
            }
            ServerMsg::Chat { format, team, name, text } => {
                w.u8(9);
                w.u8(*format);
                w.u8(*team);
                w.str(name);
                w.str(text);
            }
            ServerMsg::MapVote { maps, seconds } => {
                w.u8(10);
                w.u8(maps.len() as u8);
                for m in maps {
                    w.str(m);
                }
                w.u8(*seconds);
            }
            ServerMsg::Scores(list) => {
                w.u8(5);
                w.count(list.len());
                for e in list.iter().take(255) {
                    w.u8(e.id);
                    w.u8(e.team);
                    w.str(&e.name);
                    w.u16(e.kills);
                    w.u16(e.deaths);
                    w.u16(e.ping_ms);
                    w.bool(e.alive);
                    w.bool(e.bomb);
                }
            }
        }
        w.0
    }

    pub fn decode(b: &[u8]) -> Res<ServerMsg> {
        let mut r = R::new(b);
        let m = match r.u8()? {
            1 => ServerMsg::Welcome { id: r.u8()?, team: r.u8()?, tick: r.u32()?, room: r.room()? },
            2 => ServerMsg::Reject { reason: r.str(255)?, map: r.str(64)? },
            3 => {
                let tick = r.u32()?;
                let ack_seq = r.u32()?;
                let you = if r.bool()? { Some(read_actor(&mut r)?) } else { None };
                let mut round = RoundInfo { phase: r.u8()?, time_left: r.f32()?, score: [r.u8()?, r.u8()?], money: r.u16()?, can_buy: r.bool()?, bomb: None };
                if r.bool()? {
                    round.bomb = Some((r.vec3()?, r.f32()?));
                }
                let n = r.u8()? as usize;
                let mut players = Vec::with_capacity(n);
                for _ in 0..n {
                    let (id, team, model) = (r.u8()?, r.u8()?, r.u8()?);
                    let (origin, velocity) = (r.vec3()?, r.vec3()?);
                    let (yaw, pitch) = (r.f32()?, r.f32()?);
                    let flags = r.u8()?;
                    players.push(PlayerSnap { id, team, model, origin, velocity, yaw, pitch, ducked: flags & 1 != 0, alive: flags & 2 != 0, on_ground: flags & 4 != 0, reloading: flags & 8 != 0, weapon: r.u8()?, death_seq: r.u8()?, shield: flags & 16 != 0, shield_up: flags & 32 != 0, parachute: flags & 64 != 0 });
                }
                let n = r.u8()? as usize;
                if n > MAX_ITEMS {
                    return Err("too many items".into());
                }
                let mut items = Vec::with_capacity(n);
                for _ in 0..n {
                    items.push(ItemSnap { id: r.u16()?, weapon: r.u8()?, origin: r.vec3()?, yaw: r.f32()? });
                }
                let n = r.u8()? as usize;
                let mut events = Vec::with_capacity(n);
                for _ in 0..n {
                    events.push(match r.u8()? {
                        1 => {
                            let (player, weapon, f) = (r.u8()?, r.u8()?, r.u8()?);
                            GameEvent::Shot { player, weapon, alt: f & 1 != 0, pellet: f & 2 != 0, origin: r.vec3()?, dir: r.vec3()? }
                        }
                        2 => GameEvent::Hit { attacker: r.u8()?, victim: r.u8()?, group: r.u8()? as i8, damage: r.f32()? },
                        3 => GameEvent::Kill { killer: r.u8()?, victim: r.u8()?, weapon: r.u8()?, headshot: r.bool()? },
                        4 => GameEvent::RoundStart,
                        5 => GameEvent::RoundLive,
                        6 => GameEvent::RoundEnd { winner: r.u8()?, reason: r.u8()? },
                        7 => GameEvent::MatchEnd { winner: r.u8()? },
                        8 => {
                            let (player, sound) = (r.u8()?, r.u8()?);
                            if sound as usize >= ITEM_SOUNDS.len() {
                                return Err("bad item sound".into());
                            }
                            GameEvent::Item { player, sound }
                        }
                        9 => GameEvent::Throw { player: r.u8()?, weapon: r.u8()? },
                        10 => GameEvent::Bounce { weapon: r.u8()?, origin: r.vec3()? },
                        11 => GameEvent::Explode { weapon: r.u8()?, origin: r.vec3()? },
                        12 => GameEvent::Flash { player: r.u8()?, hold: r.f32()?, fade: r.f32()?, alpha: r.u8()? },
                        13 => GameEvent::BombPlanted { player: r.u8()? },
                        14 => GameEvent::Defuse { player: r.u8()?, seconds: r.f32()? },
                        15 => GameEvent::BombDefused { player: r.u8()? },
                        t => return Err(format!("unknown event {t}")),
                    });
                }
                ServerMsg::Snapshot(Snapshot { tick, ack_seq, you, round, players, items, events })
            }
            4 => ServerMsg::Pong { client_time: r.f64()? },
            5 => {
                let n = r.u8()? as usize;
                let mut list = Vec::with_capacity(n);
                for _ in 0..n {
                    list.push(ScoreEntry { id: r.u8()?, team: r.u8()?, name: r.str(255)?, kills: r.u16()?, deaths: r.u16()?, ping_ms: r.u16()?, alive: r.bool()?, bomb: r.bool()? });
                }
                ServerMsg::Scores(list)
            }
            6 => ServerMsg::Team { team: r.u8()?, refused: r.bool()? },
            7 => ServerMsg::Notice { text: r.str(255)? },
            8 => {
                let maps = (0..r.u8()?).map(|_| r.str(255)).collect::<Res<_>>()?;
                let n = r.u8()?;
                let mut rooms = Vec::with_capacity(n as usize);
                for _ in 0..n {
                    rooms.push(RoomInfo { code: r.str(255)?, name: r.str(255)?, map: r.str(255)?, players: r.u8()?, max: r.u8()?, phase: r.u8()?, addons: r.u8()? });
                }
                ServerMsg::Rooms { maps, rooms }
            }
            9 => ServerMsg::Chat { format: r.u8()?, team: r.u8()?, name: r.str(255)?, text: r.str(255)? },
            10 => ServerMsg::MapVote { maps: (0..r.u8()?).map(|_| r.str(255)).collect::<Res<_>>()?, seconds: r.u8()? },
            t => return Err(format!("unknown server message {t}")),
        };
        r.end()?;
        Ok(m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boxworld::BoxWorld;
    use crate::combat::shared_random;
    use crate::player::{run_cmd, PlayerCmd};
    use crate::weapons::WeaponDefs;

    fn actor() -> Actor {
        let defs = WeaponDefs::from_json(include_str!("../../../data/weapons.json")).unwrap().weapons;
        let w = BoxWorld::default().with([-4096.0, -4096.0, -64.0], [4096.0, 4096.0, 0.0]);
        let mut a = Actor::spawn(&w, Vec3::new(10.0, 20.0, 40.0), &defs);
        // A typical carry: knife, pistol, rifle.
        a.loadout.strip();
        for id in ["knife", "usp", "m4a1"] {
            a.loadout.give(&defs, defs.iter().position(|d| d.id == id).unwrap());
        }
        a.loadout.ammo[defs.iter().find(|d| d.id == "m4a1").unwrap().ammo_index.unwrap()] = 90;
        a.loadout.current = defs.iter().position(|d| d.id == "m4a1").unwrap();
        (a.armor, a.helmet, a.defuser) = (73.25, true, true);
        a.addons = AddonState { flags: addons::ALL, air_jumps: 1, air_jump_at: 123_456, parachute: true, low_gravity: true, use_from_ground: true };
        let mut ev = Vec::new();
        for s in 1..40 {
            let c = PlayerCmd { forward: 1.0, buttons: crate::player::buttons::ATTACK, ..Default::default() };
            run_cmd(&w, &defs, &mut a, &c, s, &mut ev);
        }
        a
    }

    fn samples() -> (Vec<ClientMsg>, Vec<ServerMsg>) {
        let cmds = vec![
            PlayerCmd { forward: 1.0, side: -1.0, yaw: 123.5, pitch: -30.25, buttons: 9, weapon: 2 },
            PlayerCmd { forward: 0.0, side: 0.0, yaw: 0.0, pitch: 89.0, buttons: 0, weapon: 0 },
        ];
        let client = vec![
            ClientMsg::Hello { version: VERSION, map_hash: 0xDEAD_BEEF_0123_4567, weapons_hash: 42, name: "Ünïcode name".into(), room: "K7QX2".into(), settings: RoomSettings::default() },
            ClientMsg::Hello {
                version: VERSION,
                map_hash: 1,
                weapons_hash: 2,
                name: "a".into(),
                room: String::new(),
                settings: RoomSettings { name: "Röom".into(), public: false, max_players: 4, start_money: 5000, map: "de_dust2".into(), addons: addons::ALL },
            },
            ClientMsg::Input { view_tick: 12345.375, first_seq: 77, cmds },
            ClientMsg::Ping { client_time: 98765.4321, rtt_ms: 48 },
            ClientMsg::Rename { name: "new näme".into() },
            ClientMsg::JoinTeam { team: team::AUTO, skin: 3 },
            ClientMsg::Buy { item: 16 },
            ClientMsg::Buy { item: buy::NVG },
            ClientMsg::Buy { item: buy::SHIELD },
            ClientMsg::Drop,
            ClientMsg::NightVision,
            ClientMsg::ListRooms { version: VERSION },
            ClientMsg::Say { team: true, text: "rush b ünï".into() },
            ClientMsg::Vote { choice: 1 },
        ];
        let snap = Snapshot {
            tick: 4000,
            ack_seq: 3990,
            you: Some({
                // Mid-plant and mid-throw state travels too (set on a carried weapon; only the codec is under test).
                let mut a = actor();
                let ws = &mut a.loadout.weapons[a.loadout.current];
                (ws.armed_at, ws.placing, ws.pin, ws.thrown, ws.idle_at) = (Some(1.5), true, true, true, 2.25);
                a
            }),
            round: RoundInfo { phase: phase::PLANTED, time_left: 34.5, score: [7, 9], money: 16000, can_buy: true, bomb: Some((Vec3::new(1.0, -2.0, 3.0), 45.0)) },
            players: vec![PlayerSnap { id: 3, team: team::CT, model: 2, origin: Vec3::new(1.0, 2.0, 3.0), velocity: Vec3::X * 250.0, yaw: 90.0, pitch: -10.0, ducked: true, alive: false, on_ground: false, reloading: true, weapon: 1, death_seq: 4, shield: true, shield_up: true, parachute: true }],
            items: vec![ItemSnap { id: 513, weapon: 16, origin: Vec3::new(-5.0, 6.5, 7.0), yaw: 270.0 }],
            events: vec![
                GameEvent::Shot { player: 3, weapon: 0, alt: true, pellet: true, origin: Vec3::new(1.0, 2.0, 3.0), dir: Vec3::X },
                GameEvent::Hit { attacker: 3, victim: 1, group: 1, damage: 143.5 },
                GameEvent::Kill { killer: 3, victim: 1, weapon: 0, headshot: true },
                GameEvent::RoundStart,
                GameEvent::RoundLive,
                GameEvent::RoundEnd { winner: team::CT, reason: end::BOMB_DEFUSED },
                GameEvent::MatchEnd { winner: DRAW },
                GameEvent::Item { player: 3, sound: item_sound::NVG },
                GameEvent::Throw { player: 3, weapon: 25 },
                GameEvent::Bounce { weapon: 25, origin: Vec3::new(1.0, 2.0, 3.0) },
                GameEvent::Explode { weapon: 26, origin: Vec3::new(-4.0, 5.0, 6.5) },
                GameEvent::Flash { player: 2, hold: 1.5, fade: 4.25, alpha: 200 },
                GameEvent::BombPlanted { player: 4 },
                GameEvent::Defuse { player: 5, seconds: 10.0 },
                GameEvent::BombDefused { player: 5 },
            ],
        };
        let server = vec![
            ServerMsg::Welcome { id: 5, team: team::T, tick: 99, room: "K7QX2".into() },
            ServerMsg::Reject { reason: "map mismatch".into(), map: "fy_snow".into() },
            ServerMsg::Snapshot(snap),
            ServerMsg::Snapshot(Snapshot { tick: 1, ack_seq: 0, you: None, round: RoundInfo::default(), players: vec![], items: vec![], events: vec![] }),
            ServerMsg::Pong { client_time: 1.5 },
            ServerMsg::Scores(vec![ScoreEntry { id: 1, team: 0, name: "a".into(), kills: 3, deaths: 2, ping_ms: 40, alive: true, bomb: true }]),
            ServerMsg::Team { team: team::CT, refused: true },
            ServerMsg::Notice { text: "You have insufficient funds!".into() },
            ServerMsg::Rooms { maps: vec!["de_dust2".into()], rooms: vec![RoomInfo { code: "K7QX2".into(), name: "Test".into(), map: "de_dust2".into(), players: 1, max: 4, phase: phase::LIVE, addons: 1 }] },
            ServerMsg::Rooms { maps: vec![], rooms: vec![] },
            ServerMsg::Chat { format: chat::T_DEAD, team: team::T, name: "a".into(), text: "hi".into() },
            ServerMsg::MapVote { maps: vec!["de_dust2".into(), "de_dust2_snow".into()], seconds: 10 },
        ];
        (client, server)
    }

    #[test]
    fn messages_round_trip() {
        let (client, server) = samples();
        for m in client {
            assert_eq!(ClientMsg::decode(&m.encode()).unwrap(), m);
        }
        for m in server {
            assert_eq!(ServerMsg::decode(&m.encode()).unwrap(), m);
        }
    }

    #[test]
    fn malformed_messages_are_errors_not_panics() {
        let (client, server) = samples();
        let encoded: Vec<(bool, Vec<u8>)> = client.iter().map(|m| (true, m.encode())).chain(server.iter().map(|m| (false, m.encode()))).collect();
        let decode = |c: bool, b: &[u8]| if c { ClientMsg::decode(b).is_ok() } else { ServerMsg::decode(b).is_ok() };
        for (c, b) in &encoded {
            for len in 0..b.len() {
                assert!(!decode(*c, &b[..len]), "truncated to {len} must fail");
            }
            let mut long = b.clone();
            long.push(0);
            assert!(!decode(*c, &long), "trailing byte must fail");
            // Random byte flips: may decode or fail, must not panic.
            for k in 0..2000u32 {
                let mut m = b.clone();
                let i = (shared_random(k, 0) * m.len() as f32) as usize % m.len();
                m[i] = (shared_random(k, 1) * 256.0) as u8;
                let _ = decode(*c, &m);
            }
        }
        assert!(ClientMsg::decode(&vec![2u8; MAX_CLIENT_MESSAGE + 1]).is_err());
        let mut nan = ClientMsg::Ping { client_time: 0.0, rtt_ms: 0 }.encode();
        nan[1..9].copy_from_slice(&f64::NAN.to_le_bytes());
        assert!(ClientMsg::decode(&nan).is_err(), "non-finite numbers are rejected");
        let hello = |room: &str| ClientMsg::Hello { version: VERSION, map_hash: 1, weapons_hash: 2, name: "a".into(), room: room.into(), settings: RoomSettings::default() }.encode();
        assert!(ClientMsg::decode(&hello("")).is_ok(), "empty room = create");
        assert!(ClientMsg::decode(&hello("k7qx2")).is_err(), "lowercase code");
        assert!(ClientMsg::decode(&hello("K7-X2")).is_err(), "punctuation");
        assert!(ClientMsg::decode(&hello("ABCDEFGHJ")).is_err(), "longer than MAX_ROOM_CODE");
    }

    #[test]
    fn ten_player_snapshot_size() {
        let p = PlayerSnap { id: 0, team: 0, model: 0, origin: Vec3::ZERO, velocity: Vec3::ZERO, yaw: 0.0, pitch: 0.0, ducked: false, alive: true, on_ground: true, reloading: false, weapon: 0, death_seq: 0, shield: false, shield_up: false, parachute: false };
        let s = ServerMsg::Snapshot(Snapshot { tick: 1, ack_seq: 1, you: Some(actor()), round: RoundInfo::default(), players: vec![p; 9], items: vec![], events: vec![GameEvent::Shot { player: 1, weapon: 0, alt: false, pellet: false, origin: Vec3::ZERO, dir: Vec3::X }; 4] });
        let n = s.encode().len();
        println!("10-player snapshot: {n} bytes, {:.1} KB/s per client at 32 Hz", n as f32 * 32.0 / 1024.0);
        assert!(n < 700, "{n} bytes");
    }

    #[test]
    fn hash_is_stable() {
        assert_eq!(fnv64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv64(b"a"), 0xaf63_dc4c_8601_ec8c);
    }
}
