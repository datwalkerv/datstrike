//! Authoritative game state, independent of networking: players join, send commands and leave;
//! `tick` advances the world at 64 Hz and returns the messages to send.

use formats::mdl::Mdl;
use glam::{Mat4, Vec3};
use sim::combat::{angle_vectors, group, hit_damage, hitscan, melee_hit, player_absbox, Target, WeaponEvent};
use sim::player::{addons, buttons, run_cmd, time_of, Actor, PlayerCmd};
use sim::playeranim::{death_sequence, AnimInput, AnimScratch, PlayerAnim, DEATH_SEQUENCES};
use sim::pmove::{TICK_DT, TICK_RATE};
use sim::solids::WithPlayers;
use crate::rules::{Action, Rules, BUY_TICKS, KILL_REWARD, MAX_MONEY, START_MONEY};
use sim::protocol::{buy, chat, end, item_sound, phase, team, ClientMsg, GameEvent, ItemSnap, PlayerSnap, KEVLAR_ITEM, MAX_ITEMS, SHIELD_ITEM, SUIT_ITEM, RoundInfo, ScoreEntry, ServerMsg, Snapshot, MAX_NAME, MAX_PLAYERS, SKINS, SNAPSHOT_EVERY, VERSION};
use sim::trace::{Collide, Hull};
use sim::weapons::{anim_ext, slot, Ammo, GrenadeKind, WeaponDef, GRENADE_FUSE, SHIELD_PRICE};
use crate::vote::{Rock, Rtv, VOTE_SECONDS};
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;

pub const RESPAWN_TICKS: u32 = 3 * TICK_RATE;
/// One advert line every this often (AMXX "Advert Messages" `REPEAT_TIME`).
pub const ADVERT_TICKS: u32 = 120 * TICK_RATE;
/// Lag compensation rewinds at most this far (ticks).
pub const MAX_UNLAG: u32 = TICK_RATE / 2;
/// Commands a client may run ahead of real time (absorbs jitter; beyond it is speed hacking).
const CMD_SLACK: u64 = TICK_RATE as u64;
const MAX_CMDS_PER_TICK: usize = 8;
const MAX_QUEUE: usize = 128;
/// Kill-feed / weapon id used for falls.
pub const WORLD: u8 = 255;
/// CS `mp_limitteams`: how many players one team may have more than the other.
const LIMIT_TEAMS: usize = 2;
/// A dropped weapon disappears after this long (CS weaponbox lifetime, 300 s), or at the next round.
const ITEM_STAY_TICKS: u32 = 300 * TICK_RATE;
/// GoldSrc gravity, for dropped weapons and falling bodies.
const GRAVITY: f32 = 800.0;

/// A dropped weapon (CS `weaponbox`): it keeps the gun's magazine (and silencer) and any ammo
/// packed with it, and is picked up by touching it once it has landed.
struct Item {
    id: u16,
    /// The weapon definition, unless this is a tactical shield (`shield`; `def` is then unused).
    def: usize,
    shield: bool,
    /// Floor armor from the map (`armoury_entity`): 1 Kevlar, 2 Kevlar and helmet; `def` is then unused.
    armor: u8,
    /// CS `SetCantBePickedUpByUser`: this player can't take it before this tick.
    ignore: Option<(u8, u32)>,
    clip: u32,
    alt: bool,
    ammo: u32,
    origin: Vec3,
    velocity: Vec3,
    yaw: f32,
    on_ground: bool,
    expires: u32,
}

/// A thrown grenade (CS `CGrenade`), drawn as an item with its def's w_ model.
struct Grenade {
    id: u16,
    def: usize,
    thrower: u8,
    team: u8,
    origin: Vec3,
    velocity: Vec3,
    yaw: f32,
    detonate: u32,
    on_ground: bool,
    bounces: u32,
}

/// The planted C4 (CS `CGrenade` with `m_bIsC4`). It goes off when `Rules` says the bomb
/// timer ran out.
struct PlantedBomb {
    def: usize,
    planter: u8,
    origin: Vec3,
    velocity: Vec3,
    yaw: f32,
    on_ground: bool,
    defuse: Option<Defuse>,
}

/// A CT defusing (CS `m_pBombDefuser`): done at `done`, cancelled unless `+use` is still held by `renew`.
struct Defuse {
    player: u8,
    done: u32,
    renew: u32,
}

/// CS `MAX_PLAYER_USE_RADIUS` and `VIEW_FIELD_NARROW`: what a player can `+use`.
const USE_RADIUS: f32 = 64.0;
const USE_DOT: f32 = 0.7;
/// CS `NEXT_DEFUSE_TIME`: the use key must keep the defuse alive this often.
const DEFUSE_RENEW_TICKS: u32 = TICK_RATE / 2;

/// One tick of GoldSrc `MOVETYPE_BOUNCE` for a point (`SV_Physics_Toss` with CS `BounceTouch`):
/// reflect with backoff `2 - friction`; once on the ground each touch keeps 0.8 of the speed and
/// it rests below 30 u/s; after 10 bounces it gives up. Returns true for a bounce CS plays a sound
/// for (the first 5 in the air).
fn bounce(world: &dyn Collide, g: &mut Grenade, gravity: f32, friction: f32) -> bool {
    if g.velocity.z > 0.0 {
        g.on_ground = false;
    }
    if g.on_ground && g.velocity == Vec3::ZERO {
        return false;
    }
    g.velocity.z -= gravity * GRAVITY * TICK_DT;
    let tr = world.trace(g.origin, g.origin + g.velocity * TICK_DT, Hull::Point);
    if tr.start_solid {
        (g.velocity, g.on_ground) = (Vec3::ZERO, true);
        return false;
    }
    g.origin = tr.end;
    if tr.fraction >= 1.0 {
        return false;
    }
    // BounceTouch (before the engine clips the velocity).
    let mut sound = false;
    if g.on_ground {
        g.velocity *= 0.8;
    } else {
        sound = g.bounces < 5;
        if g.bounces >= 10 {
            (g.velocity, g.on_ground) = (Vec3::ZERO, true);
            return sound;
        }
        g.bounces += 1;
    }
    g.velocity -= tr.normal * g.velocity.dot(tr.normal) * (2.0 - friction);
    if tr.normal.z > 0.7 {
        if g.velocity.z < GRAVITY * TICK_DT {
            (g.velocity.z, g.on_ground) = (0.0, true);
        }
        if g.velocity.length_squared() < 900.0 {
            (g.velocity, g.on_ground) = (Vec3::ZERO, true);
        }
    }
    sound
}

/// CS explosion armor (`CBasePlayer::TakeDamage` with `DMG_BLAST`): armor takes a quarter of the
/// damage and the player half; past the armor, the rest goes through.
fn blast_armor(a: &mut Actor, d: f32) -> f32 {
    if a.armor <= 0.0 {
        return d;
    }
    let (mut through, used) = (d * 0.5, d * 0.25);
    if used > a.armor {
        through = d - a.armor;
        a.armor = 0.0;
    } else {
        a.armor -= used;
    }
    through
}

/// One tick of CS `MOVETYPE_TOSS` for a point: gravity, slide along walls, stop on a floor.
/// Returns true once it rests on the ground.
fn toss(world: &dyn Collide, origin: &mut Vec3, velocity: &mut Vec3, hull: Hull) -> bool {
    velocity.z -= GRAVITY * TICK_DT;
    let tr = world.trace(*origin, *origin + *velocity * TICK_DT, hull);
    if tr.start_solid {
        *velocity = Vec3::ZERO;
        return true;
    }
    *origin = tr.end;
    if tr.fraction < 1.0 {
        if tr.normal.z > 0.7 {
            *velocity = Vec3::ZERO;
            return true;
        }
        *velocity -= tr.normal * velocity.dot(tr.normal);
    }
    false
}

/// Everything the server loads once: collision, weapons, player models (for hitboxes), spawns.
pub struct Assets {
    pub world: Box<dyn Collide + Send>,
    pub defs: Vec<WeaponDef>,
    /// Ammo types (`WeaponDef::ammo_index` indexes it): carry limits and prices.
    pub ammo: Vec<Ammo>,
    /// Indexed by the model number sent to clients (`sim::player::PLAYER_MODELS`).
    pub models: Rc<[Mdl]>,
    /// Spawn points per team.
    pub spawns: [Vec<Vec3>; 2],
    /// CS buy zones: (team or `team::AUTO` for both, mins, maxs).
    pub buyzones: Vec<(u8, Vec3, Vec3)>,
    /// The map's name (`de_dust2`).
    pub map: String,
    /// What the map lays on the floor at every round start (CS `armoury_entity`).
    pub armoury: Vec<Armoury>,
    pub map_hash: u64,
    pub weapons_hash: u64,
}

/// One CS `armoury_entity`: `count` of a weapon (or armor, `armor` 1 Kevlar / 2 assault suit,
/// `def` then unused) lying at `origin`, back at every round start (CS `CArmoury::Restart`).
pub struct Armoury {
    pub def: usize,
    pub armor: u8,
    /// Reserve ammo a gun comes with (CS `armouryItemInfo` giveAmount; capped at the carry limit).
    pub ammo: u32,
    pub origin: Vec3,
    pub yaw: f32,
    pub count: u8,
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
    /// `Loadout::shield` / `shield_up`.
    shield: bool,
    shield_up: bool,
    anim: PlayerAnim,
}

struct Player {
    name: String,
    team: u8,
    /// Chosen skin (0..SKINS); `model` follows it at the next spawn.
    skin: u8,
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
    money: u32,
    /// Night vision switched on (CS `m_bNightVisionOn`), and the tick the next toggle is allowed.
    nvg_on: bool,
    nvg_next: u32,
    /// CS `m_flLastTalk` as the tick the next chat message is allowed.
    talk_next: u32,
    /// statsx `/me`: (hits, damage) by victim since the round went live.
    round_hits: BTreeMap<u8, (u16, f32)>,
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
    rules: Rules,
    items: Vec<Item>,
    grenades: Vec<Grenade>,
    next_item: u16,
    bomb: Option<PlantedBomb>,
    /// CS `m_iC4Guy`: the bomb goes round the terrorists, one more each round.
    c4_guy: usize,
    /// Centre messages for single players, sent with the next tick.
    notices: Vec<(u8, String)>,
    /// Chat lines per receiver, sent with the next tick.
    chats: Vec<(u8, ServerMsg)>,
    /// CS `mp_startmoney`: money at join and at a match restart (a room setting).
    pub start_money: u32,
    /// Room addons (`sim::player::addons`), given to every spawned player.
    pub addons: u8,
    /// Rock the vote (`/rtv`); its `maps` are set by the room.
    pub rtv: Rtv,
    /// A finished vote's map, for the room to switch to.
    pub change_map: Option<String>,
    /// Chat lines posted in turn, one every `ADVERT_TICKS` (set by the room; empty: none).
    pub adverts: Vec<String>,
}

pub fn clean_name(raw: &str) -> String {
    let s: String = raw.chars().filter(|c| !c.is_control()).take(MAX_NAME).collect();
    let s = s.trim().to_string();
    if s.is_empty() {
        "player".into()
    } else {
        s
    }
}

impl Game {
    /// `a` is shared by every room on the server.
    pub fn new(a: Rc<Assets>) -> Game {
        let mut rules = Rules::default();
        rules.bomb_map = a.world.has_bomb_zones();
        let mut g = Game { a, players: BTreeMap::new(), tick: 0, events: Vec::new(), rng: 0x1234_5678, spawn_cursor: [0, 0], scratch: AnimScratch::default(), bones: Vec::new(), rules, items: Vec::new(), grenades: Vec::new(), next_item: 0, bomb: None, c4_guy: 0, notices: Vec::new(), chats: Vec::new(), start_money: START_MONEY, addons: 0, rtv: Rtv::default(), change_map: None, adverts: Vec::new() };
        g.lay_armoury(); // there from the start, warmup included (CS spawns them with the map)
        g
    }

    pub fn player_count(&self) -> usize {
        self.players.len()
    }

    pub fn phase(&self) -> u8 {
        self.rules.phase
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
        let name = self.unique_name(name, id);
        // Spectating until the player picks a team (`JoinTeam`).
        let team = team::SPEC;
        let mut actor = Actor::spawn(&*self.a.world, self.a.spawns[0].first().copied().unwrap_or_default(), &self.a.defs);
        actor.alive = false;
        actor.addons.flags = self.addons;
        self.players.insert(
            id,
            Player {
                name,
                team,
                skin: 0,
                model: 0,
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
                money: self.start_money,
                nvg_on: false,
                nvg_next: 0,
                talk_next: 0,
                round_hits: BTreeMap::new(),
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

    /// Move `id` to `want` (T, CT or AUTO) with `skin`. CS rules: a team may not get more than
    /// `LIMIT_TEAMS` players ahead (`mp_limitteams`); switching while alive is a suicide; the skin
    /// shows from the next spawn; a spectator spawns at once in warmup or freeze time, otherwise
    /// at the next round.
    fn join_team(&mut self, id: u8, want: u8, skin: u8) -> Option<ServerMsg> {
        let current = self.players.get(&id)?.team;
        let count = |t| self.players.iter().filter(|(&o, p)| o != id && p.team == t).count();
        let (t, ct) = (count(team::T), count(team::CT));
        let want = if want == team::AUTO { if t <= ct { team::T } else { team::CT } } else { want };
        let (mine, other) = if want == team::T { (t, ct) } else { (ct, t) };
        if want != current && mine >= other + LIMIT_TEAMS {
            return Some(ServerMsg::Team { team: current, refused: true });
        }
        let p = self.players.get_mut(&id)?;
        p.skin = skin;
        if want == current {
            return Some(ServerMsg::Team { team: current, refused: false });
        }
        let alive = p.actor.alive;
        p.team = want;
        if current == team::SPEC {
            if self.rules.spawning() {
                self.respawn(id, false);
            }
        } else if alive {
            p.actor.damage(f32::INFINITY);
            let variant = self.random();
            self.kill(id, id, WORLD, 0, false, variant);
        }
        Some(ServerMsg::Team { team: want, refused: false })
    }

    /// Jump to the final scoreboard, ending next tick (tests of what follows a match).
    #[cfg(test)]
    pub fn end_match(&mut self) {
        (self.rules.phase, self.rules.ends_at) = (sim::protocol::phase::MATCH_END, self.tick + 1);
    }

    pub fn player_ids(&self) -> Vec<u8> {
        self.players.keys().copied().collect()
    }

    pub fn leave(&mut self, id: u8) {
        self.players.remove(&id);
        self.rtv.leave(id);
    }

    /// A green `[Információ]` chat line (`chat::ADVERT`) to everyone.
    fn announce(&mut self, text: String) {
        let msg = ServerMsg::Chat { format: chat::ADVERT, team: team::SPEC, name: String::new(), text };
        self.chats.extend(self.players.keys().map(|&r| (r, msg.clone())));
    }

    /// A green `[Információ]` chat line to player `id` only.
    fn info(&mut self, id: u8, text: impl Into<String>) {
        self.chats.push((id, ServerMsg::Chat { format: chat::ADVERT, team: team::SPEC, name: String::new(), text: text.into() }));
    }

    fn record_hit(&mut self, attacker: u8, victim: u8, damage: f32) {
        if attacker != victim && damage > 0.0 {
            if let Some(p) = self.players.get_mut(&attacker) {
                let h = p.round_hits.entry(victim).or_default();
                (h.0, h.1) = (h.0 + 1, h.1 + damage);
            }
        }
    }

    /// statsx `/me`: whom `id` hit this round (or last, until the next goes live).
    fn round_hits(&self, id: u8) -> String {
        let Some(p) = self.players.get(&id) else { return String::new() };
        if p.round_hits.is_empty() {
            return "You didn't hit anyone this round".into();
        }
        let name = |v: &u8| self.players.get(v).map_or("(left)", |q| q.name.as_str());
        let hits: Vec<String> = p.round_hits.iter().map(|(v, (n, d))| format!("{}: {n} hit{}, {} dmg", name(v), if *n == 1 { "" } else { "s" }, d.round() as u32)).collect();
        format!("You hit {}", hits.join("; "))
    }

    /// `id` typed /rtv.
    fn rock_the_vote(&mut self, id: u8) {
        let name = self.players.get(&id).map_or_else(String::new, |p| p.name.clone());
        match self.rtv.rock(id, self.players.len(), self.tick) {
            Rock::Off => self.info(id, "Map voting is off in this room"),
            Rock::Running => {}
            Rock::Again => self.info(id, "You already rocked the vote"),
            Rock::Needed(n) => self.announce(format!("{name} wants to rock the vote ({n} more needed)")),
            Rock::Start => {
                self.announce(format!("{name} rocked the vote. Vote for the next map!"));
                let msg = ServerMsg::MapVote { maps: self.rtv.maps.clone(), seconds: VOTE_SECONDS };
                self.chats.extend(self.players.keys().map(|&r| (r, msg.clone())));
            }
        }
    }

    /// A finished vote: announce it, and ask the room for the winner unless it is this map.
    fn end_vote(&mut self) {
        match self.rtv.finish(self.tick) {
            None => {}
            Some(None) => self.announce(format!("Nobody voted; staying on {}", self.a.map)),
            Some(Some((map, n))) if map == self.a.map => self.announce(format!("{map} won with {n} vote{}; staying", if n == 1 { "" } else { "s" })),
            Some(Some((map, n))) => {
                self.announce(format!("{map} won with {n} vote{}; changing the map", if n == 1 { "" } else { "s" }));
                self.change_map = Some(map);
            }
        }
    }

    /// Handle a post-join message. Pings are answered directly (returned).
    pub fn message(&mut self, id: u8, m: ClientMsg) -> Option<ServerMsg> {
        if let ClientMsg::Rename { name } = &m {
            let name = self.unique_name(name, id);
            self.players.get_mut(&id)?.name = name;
            return None;
        }
        if let ClientMsg::JoinTeam { team, skin } = m {
            return self.join_team(id, team, skin);
        }
        if let ClientMsg::Buy { item } = m {
            return self.buy(id, item).map(|text| ServerMsg::Notice { text });
        }
        if let ClientMsg::Drop = m {
            let l = &self.players.get(&id).filter(|p| p.actor.alive)?.actor.loadout;
            // CS DropPlayerItem: the shield goes first, unless the C4 is in hand.
            if l.shield && self.a.defs[l.current].bomb.is_none() {
                self.drop_shield(id);
            } else {
                let current = l.current;
                self.drop_weapon(id, current, false);
            }
            return None;
        }
        if let ClientMsg::NightVision = m {
            self.toggle_nvg(id);
            return None;
        }
        if let ClientMsg::Say { team, text } = &m {
            self.say(id, *team, text);
            return None;
        }
        if let ClientMsg::Vote { choice } = m {
            if let Some(map) = self.rtv.choose(id, choice).map(String::from) {
                let name = self.players.get(&id).map_or_else(String::new, |p| p.name.clone());
                self.announce(format!("{name} chose {map}"));
            }
            return None;
        }
        let p = self.players.get_mut(&id)?;
        match m {
            ClientMsg::Hello { .. } | ClientMsg::Rename { .. } | ClientMsg::JoinTeam { .. } | ClientMsg::Buy { .. } | ClientMsg::Drop | ClientMsg::NightVision | ClientMsg::ListRooms { .. } | ClientMsg::Say { .. } | ClientMsg::Vote { .. } => None,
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

    /// `p` touches one of its team's buy zones (its standing box overlaps the zone, CS trigger touch).
    fn in_buyzone(&self, p: &Player) -> bool {
        let (o, half) = (p.actor.state.origin, Vec3::new(16.0, 16.0, 36.0));
        self.a.buyzones.iter().any(|&(t, min, max)| (t == team::AUTO || t == p.team) && (o + half).cmpge(min).all() && (o - half).cmple(max).all())
    }

    /// The room plays Paintball Mod.
    fn paintball(&self) -> bool {
        self.addons & addons::PAINTBALL != 0
    }

    /// CS `CanPlayerBuy`: alive, in the zone (both silent otherwise) and within the buy time.
    fn can_buy(&self, p: &Player) -> bool {
        !self.paintball() && p.actor.alive && p.team != team::SPEC && self.in_buyzone(p) && self.rules.buy_time(self.tick)
    }

    /// Handle a buy (CS `BuyWeaponByWeaponID`, `BuyItem`, `BuyAmmo`); returns the centre message
    /// CS shows for a refusal, if any.
    fn buy(&mut self, id: u8, item: u8) -> Option<String> {
        const POOR: &str = "You have insufficient funds!";
        let p = self.players.get(&id)?;
        if self.paintball() || !p.actor.alive || p.team == team::SPEC || !self.in_buyzone(p) {
            return None;
        }
        if !self.rules.buy_time(self.tick) {
            return Some(format!("{} seconds have passed.\nYou can't buy anything now!", BUY_TICKS / sim::pmove::TICK_RATE));
        }
        let a = Rc::clone(&self.a);
        let p = self.players.get_mut(&id)?;
        let before = p.money;
        let (actor, money) = (&mut p.actor, &mut p.money);
        let mut pay = |cost: u32| -> Result<(), String> {
            if *money < cost {
                return Err(POOR.into());
            }
            *money -= cost;
            Ok(())
        };
        let sound = match item {
            buy::VEST | buy::VESTHELM => item_sound::ARMOR,
            buy::DEFUSER => item_sound::DEFUSER,
            buy::NVG => item_sound::NVG,
            buy::PRIMARY_AMMO..=buy::SECONDARY_AMMO_FULL => item_sound::AMMO,
            _ => item_sound::WEAPON,
        };
        let mut replaced = None;
        let mut shield = None; // Some(true): bought the shield; Some(false): a primary replaces it
        // CS CanBuyThis: the shield and the Elites don't go together (refused silently).
        let elites = |d: &WeaponDef| d.slot == slot::PISTOL && d.shield.is_none();
        let has_elites = actor.loadout.in_slot(&a.defs, slot::PISTOL).is_some_and(|w| elites(&a.defs[w]));
        let r = match item {
            buy::VEST if actor.armor >= 100.0 => Err("You already have kevlar!".into()),
            buy::VEST => pay(650).map(|_| actor.armor = 100.0),
            buy::VESTHELM if actor.armor >= 100.0 && actor.helmet => Err("You already have kevlar and a helmet!".into()),
            buy::VESTHELM => pay(if actor.armor >= 100.0 { 350 } else if actor.helmet { 650 } else { 1000 }).map(|_| (actor.armor, actor.helmet) = (100.0, true)),
            buy::DEFUSER if p.team != team::CT => Err("You cannot buy this item!".into()),
            buy::DEFUSER | buy::NVG if (if item == buy::NVG { actor.nvg } else { actor.defuser }) => Err("You already have one!".into()),
            buy::DEFUSER => pay(200).map(|_| actor.defuser = true),
            buy::NVG => pay(1250).map(|_| actor.nvg = true),
            buy::SHIELD if p.team != team::CT => Err("You cannot buy this item!".into()),
            buy::SHIELD if actor.loadout.shield => Err("You already have one!".into()),
            buy::SHIELD if has_elites => Ok(()),
            buy::SHIELD => pay(SHIELD_PRICE).map(|_| shield = Some(true)),
            buy::PRIMARY_AMMO..=buy::SECONDARY_AMMO_FULL => {
                let s = if matches!(item, buy::PRIMARY_AMMO | buy::PRIMARY_AMMO_FULL) { slot::PRIMARY } else { slot::PISTOL };
                let full = matches!(item, buy::PRIMARY_AMMO_FULL | buy::SECONDARY_AMMO_FULL);
                let l = &mut actor.loadout;
                // One pack per purchase until the carry limit (silently) or the money runs out;
                // filling up only complains when not even the first pack is affordable.
                let mut r = Ok(());
                if let Some(ai) = l.in_slot(&a.defs, s).and_then(|w| a.defs[w].ammo_index) {
                    let ammo = &a.ammo[ai];
                    for n in 0.. {
                        if l.ammo[ai] >= ammo.max || (n > 0 && !full) {
                            break;
                        }
                        if let Err(e) = pay(ammo.price) {
                            r = if n == 0 { Err(e) } else { Ok(()) };
                            break;
                        }
                        l.ammo[ai] = (l.ammo[ai] + ammo.pack).min(ammo.max);
                    }
                }
                r
            }
            i => match a.defs.get(i as usize) {
                Some(d) if d.buy.is_some() && !d.buyable_by(p.team) => Err(format!("The \"{}\"\nis not available for your team to buy.", d.id)),
                Some(d) if d.buy.is_some() && actor.loadout.shield && elites(d) => Ok(()),
                Some(d) if d.buy.is_some() => {
                    let i = i as usize;
                    if let Some(ai) = d.ammo_index.filter(|_| d.grenade.is_some()) {
                        // CS BuyItem: the carry check comes before the money.
                        let l = &mut actor.loadout;
                        if l.ammo[ai] >= a.ammo[ai].max {
                            Err("You cannot carry anymore!".into())
                        } else {
                            pay(d.buy.as_ref().map_or(0, |b| b.price)).map(|_| {
                                if !l.owns(i) {
                                    l.give(&a.defs, i);
                                }
                                l.ammo[ai] += 1;
                            })
                        }
                    } else if actor.loadout.owns(i) {
                        Err("You already own that weapon.".into())
                    } else {
                        // A bought gun comes with a full magazine; the one it replaces is dropped
                        // (CS DropPlayerItem: thrown forward, the spare ammo stays with the player).
                        pay(d.buy.as_ref().map_or(0, |b| b.price)).map(|_| {
                            // CS DropPrimary: a bought primary throws the shield away.
                            if d.slot == slot::PRIMARY && actor.loadout.shield {
                                shield = Some(false);
                            }
                            replaced = actor.loadout.give(&a.defs, i)
                        })
                    }
                }
                _ => Err("You cannot buy this item!".into()),
            },
        };
        // Ammo already full is a silent no-op in CS: only an actual purchase plays the sound.
        let bought = r.is_ok() && p.money < before;
        if bought {
            self.events.push(GameEvent::Item { player: id, sound });
        }
        if let Some((old, state)) = replaced {
            self.spawn_item(id, old, state.clip, state.alt, 0, false);
        }
        match shield {
            Some(false) => self.drop_shield(id),
            Some(true) => {
                // CS BuyItem: DropPrimary, then GiveShield.
                let primary = self.players.get(&id).and_then(|p| p.actor.loadout.in_slot(&a.defs, slot::PRIMARY));
                if let Some(gun) = primary {
                    self.drop_weapon(id, gun, false);
                }
                let p = self.players.get_mut(&id)?;
                p.actor.loadout.set_shield(&a.defs, true, time_of(p.last_seq), &mut Vec::new());
            }
            None => {}
        }
        r.err()
    }

    /// Throw `def` out of player `id`'s hands into the world. `death`: CS PackDeadPlayerItems
    /// (falls with 3/4 of the body's velocity and takes all its ammo type along); otherwise CS
    /// DropPlayerItem (thrown forward at 400 u/s, the spare ammo stays). Only guns drop.
    fn drop_weapon(&mut self, id: u8, def: usize, death: bool) {
        let a = Rc::clone(&self.a);
        let Some(p) = self.players.get_mut(&id) else { return };
        let l = &mut p.actor.loadout;
        let bomb = a.defs[def].bomb.is_some();
        if !l.owns(def) || !(matches!(a.defs[def].slot, slot::PRIMARY | slot::PISTOL) || bomb) {
            return;
        }
        let (clip, alt) = (l.weapons[def].clip, l.weapons[def].alt);
        let ammo = match a.defs[def].ammo_index {
            Some(ai) if death || bomb => std::mem::take(&mut l.ammo[ai]),
            _ => 0,
        };
        l.remove(&a.defs, def);
        self.spawn_item(id, def, clip, alt, ammo, death);
        if bomb {
            // cstrike_english.txt #Game_bomb_drop, to the terrorists.
            let text = format!("{} dropped the bomb", self.players[&id].name);
            self.notify_team(team::T, None, &text);
        }
    }

    /// Put a dropped gun in the world from player `id` (see `drop_weapon`).
    #[allow(clippy::too_many_arguments)] // one dropped gun's full description
    fn spawn_item(&mut self, id: u8, def: usize, clip: u32, alt: bool, ammo: u32, death: bool) {
        let Some(p) = self.players.get(&id) else { return };
        let (s, yaw) = (&p.actor.state, p.last_cmd.yaw);
        let (origin, velocity) = if death {
            (s.origin, s.velocity * 0.75)
        } else {
            // CS throws along the player's model angles, whose pitch is a third of the view's.
            let (fwd, _, _) = angle_vectors(p.last_cmd.pitch / 3.0, yaw);
            (self.a.world.trace(s.origin, s.origin + fwd * 10.0, Hull::Point).end, fwd * 400.0)
        };
        if self.items.len() >= MAX_ITEMS {
            // The oldest dropped weapon goes; the map's floor items stay.
            let Some(i) = self.items.iter().position(|it| it.expires != u32::MAX) else { return };
            self.items.remove(i);
        }
        self.next_item = self.next_item.wrapping_add(1);
        self.items.push(Item { id: self.next_item, def, shield: false, armor: 0, ignore: None, clip, alt, ammo, origin, velocity, yaw, on_ground: false, expires: self.tick + ITEM_STAY_TICKS });
    }

    /// CS `DropShield`: thrown forward like a dropped gun (also on death), the weapon in hand
    /// drawn again, and out of the dropper's reach for 2 s.
    fn drop_shield(&mut self, id: u8) {
        let Some(p) = self.players.get_mut(&id).filter(|p| p.actor.loadout.shield) else { return };
        p.actor.loadout.set_shield(&self.a.defs, false, time_of(p.last_seq), &mut Vec::new());
        self.spawn_item(id, 0, 0, false, 0, false);
        if let Some(it) = self.items.last_mut() {
            (it.shield, it.ignore) = (true, Some((id, self.tick + 2 * TICK_RATE)));
        }
    }

    /// CS `CArmoury::Restart`: the map's floor weapons and armor are back. A gun comes with a
    /// full magazine and its `ammo` reserve (CS `ArmouryTouch`: GiveNamedItem + GiveAmmo); a
    /// grenade is one grenade.
    fn lay_armoury(&mut self) {
        for e in &self.a.armoury {
            for _ in 0..e.count {
                let d = &self.a.defs[e.def];
                let (clip, ammo) = if d.slot == slot::GRENADE { (0, 1) } else { (sim::combat::WeaponState::new(&d.combat).clip, e.ammo) };
                self.next_item = self.next_item.wrapping_add(1);
                self.items.push(Item { id: self.next_item, def: e.def, shield: false, armor: e.armor, ignore: None, clip, alt: false, ammo, origin: e.origin, velocity: Vec3::ZERO, yaw: e.yaw, on_ground: true, expires: u32::MAX });
            }
        }
    }

    /// Dropped guns fall, expire, and go to the first living player touching them who has that
    /// slot free (CS weaponbox Touch: only once landed; the player's box touching the item).
    fn run_items(&mut self) {
        let a = Rc::clone(&self.a);
        let tick = self.tick;
        self.items.retain(|it| it.expires > tick);
        for it in self.items.iter_mut().filter(|it| !it.on_ground) {
            it.on_ground = toss(&*a.world, &mut it.origin, &mut it.velocity, Hull::Point);
        }
        let mut i = 0;
        while i < self.items.len() {
            let it = &self.items[i];
            let slot = a.defs[it.def].slot;
            let taker = it.on_ground.then(|| {
                self.players.iter().find(|(&id, p)| {
                    let (o, half) = (p.actor.state.origin, Vec3::new(17.0, 17.0, if p.actor.state.ducked { 19.0 } else { 37.0 }));
                    let l = &p.actor.loadout;
                    // The shield and the Elites don't go together; the shield takes the primary's place.
                    let elites = l.in_slot(&a.defs, slot::PISTOL).is_some_and(|w| a.defs[w].shield.is_none());
                    let allowed = if it.armor != 0 {
                        // CS CArmoury::ArmouryTouch: only to someone it adds to.
                        p.actor.armor < 100.0 || (it.armor == 2 && !p.actor.helmet)
                    } else if it.shield {
                        // CS CWShield::Touch.
                        !l.shield && l.in_slot(&a.defs, slot::PRIMARY).is_none() && !elites && l.arming(0.0).is_none() && it.ignore.is_none_or(|(who, until)| who != id || tick >= until)
                    } else {
                        let d = &a.defs[it.def];
                        // A grenade goes to whoever carries fewer than that grenade's limit.
                        let free = if slot == slot::GRENADE { d.ammo_index.is_none_or(|ai| l.ammo[ai] < a.ammo[ai].max) } else { l.in_slot(&a.defs, slot).is_none() };
                        (d.bomb.is_none() || p.team == team::T)
                            && free
                            && !(l.shield && (slot == slot::PRIMARY || (slot == slot::PISTOL && d.shield.is_none())))
                    };
                    allowed && p.actor.alive && p.team != team::SPEC && (it.origin - o).abs().cmple(half).all()
                })
            });
            let Some((&id, _)) = taker.flatten() else {
                i += 1;
                continue;
            };
            let it = self.items.remove(i);
            let p = self.players.get_mut(&id).expect("found");
            if it.armor != 0 {
                p.actor.armor = 100.0;
                p.actor.helmet |= it.armor == 2;
                self.events.push(GameEvent::Item { player: id, sound: item_sound::ARMOR });
                continue;
            }
            let l = &mut p.actor.loadout;
            if it.shield {
                l.set_shield(&a.defs, true, time_of(p.last_seq), &mut Vec::new());
                self.events.push(GameEvent::Item { player: id, sound: item_sound::WEAPON });
                continue;
            }
            l.give(&a.defs, it.def);
            (l.weapons[it.def].clip, l.weapons[it.def].alt) = (it.clip, it.alt);
            if let Some(ai) = a.defs[it.def].ammo_index {
                l.ammo[ai] = (l.ammo[ai] + it.ammo).min(a.ammo[ai].max);
            }
            self.events.push(GameEvent::Item { player: id, sound: item_sound::WEAPON });
            if a.defs[it.def].bomb.is_some() {
                // cstrike_english.txt #Got_bomb and #Game_bomb_pickup.
                self.notices.push((id, "You picked up the bomb!".into()));
                let text = format!("{} picked up the bomb", self.players[&id].name);
                self.notify_team(team::T, Some(id), &text);
            }
        }
    }

    /// A centre message to every player of `team` but `except`.
    fn notify_team(&mut self, team: u8, except: Option<u8>, text: &str) {
        let ids: Vec<u8> = self.players.iter().filter(|(&id, p)| p.team == team && Some(id) != except).map(|(&id, _)| id).collect();
        self.notices.extend(ids.into_iter().map(|id| (id, text.to_string())));
    }

    /// CS `GiveC4`: the next living terrorist in turn gets the bomb (only on a map with bomb sites).
    fn give_c4(&mut self) {
        if !self.a.world.has_bomb_zones() {
            return;
        }
        let Some(c4) = self.a.defs.iter().position(|d| d.bomb.is_some()) else { return };
        let ts: Vec<u8> = self.players.iter().filter(|(_, p)| p.team == team::T && p.actor.alive).map(|(&id, _)| id).collect();
        if ts.is_empty() {
            return;
        }
        self.c4_guy = self.c4_guy % ts.len() + 1;
        let defs = Rc::clone(&self.a);
        let l = &mut self.players.get_mut(&ts[self.c4_guy - 1]).expect("listed").actor.loadout;
        l.give(&defs.defs, c4);
        l.ammo[defs.defs[c4].ammo_index.expect("validated")] = 1;
    }

    /// The C4 was planted by `id` where it stands (CS `ShootSatchelCharge`).
    fn plant(&mut self, id: u8, def: usize) {
        let Some(p) = self.players.get(&id) else { return };
        let (origin, yaw) = (p.actor.state.origin, p.last_cmd.yaw - 90.0);
        self.bomb = Some(PlantedBomb { def, planter: id, origin, velocity: Vec3::ZERO, yaw, on_ground: false, defuse: None });
        self.rules.bomb_planted(self.tick);
        self.events.push(GameEvent::BombPlanted { player: id });
    }

    /// The planted bomb falls into place; CTs holding `+use` on it defuse it (CS `CGrenade::Use`,
    /// `C4Think`, `DefuseBombStart/End`).
    fn run_bomb(&mut self) {
        let Some(mut b) = self.bomb.take() else { return };
        if !b.on_ground {
            b.on_ground = toss(&*self.a.world, &mut b.origin, &mut b.velocity, Hull::Point);
        }
        let tick = self.tick;
        if let Some(d) = &b.defuse {
            let p = self.players.get(&d.player).filter(|p| p.actor.alive);
            let grounded = p.is_some_and(|p| p.actor.state.on_ground);
            if p.is_none() || tick > d.renew || !grounded {
                let id = d.player;
                b.defuse = None;
                if let Some(p) = self.players.get_mut(&id) {
                    p.actor.frozen = false;
                    if p.actor.alive && !grounded {
                        self.notices.push((id, "You must be on the ground\nto defuse the bomb!".into()));
                    }
                }
                self.events.push(GameEvent::Defuse { player: id, seconds: 0.0 });
            } else if tick >= d.done {
                let id = d.player;
                if let Some(p) = self.players.get_mut(&id) {
                    p.actor.frozen = false;
                    p.kills += 3; // CS: frags for the defuser
                }
                self.events.push(GameEvent::BombDefused { player: id });
                if let Some(action) = self.rules.bomb_defused(tick) {
                    self.apply(action);
                }
                return; // the bomb is gone
            }
        }
        if self.rules.phase == phase::PLANTED {
            let center = b.origin + Vec3::Z * 4.0;
            for (&id, p) in self.players.iter_mut().filter(|(_, p)| p.team == team::CT && p.actor.alive && p.last_cmd.buttons & buttons::USE != 0) {
                let eye = p.actor.state.eye();
                let (fwd, _, _) = angle_vectors(p.last_cmd.pitch, p.last_cmd.yaw);
                if p.actor.state.origin.distance(center) > USE_RADIUS || (center - eye).normalize_or_zero().dot(fwd) <= USE_DOT {
                    continue;
                }
                match &mut b.defuse {
                    Some(d) if d.player == id => d.renew = tick + DEFUSE_RENEW_TICKS,
                    Some(_) => {}
                    None if !p.actor.state.on_ground => self.notices.push((id, "You must be on the ground\nto defuse the bomb!".into())),
                    None => {
                        let kit = p.actor.defuser;
                        let seconds = if kit { 5.0 } else { 10.0 };
                        p.actor.frozen = true; // CS SET_CLIENT_MAXSPEED 1, and no firing
                        b.defuse = Some(Defuse { player: id, done: tick + (seconds * TICK_RATE as f32) as u32, renew: tick + DEFUSE_RENEW_TICKS });
                        let text = if kit { "Defusing bomb WITH Defuse kit." } else { "Defusing bomb WITHOUT Defuse kit." };
                        self.notices.push((id, text.into()));
                        self.events.push(GameEvent::Defuse { player: id, seconds });
                    }
                }
            }
        }
        self.bomb = Some(b);
    }

    /// The bomb timer ran out (CS `Detonate2`/`Explode2`): the blast hurts everyone in range,
    /// through walls, Ts included.
    fn explode_bomb(&mut self) {
        let Some(b) = self.bomb.take() else { return };
        let a = Rc::clone(&self.a);
        let c = &a.defs[b.def].combat;
        if let Some(d) = &b.defuse {
            if let Some(p) = self.players.get_mut(&d.player) {
                p.actor.frozen = false;
            }
        }
        // Lifted off the floor by (dmg - 24) * 0.6 with pev->dmg 100, as the HE.
        let spot = b.origin + Vec3::Z * 8.0;
        let tr = a.world.trace(spot, spot - Vec3::Z * 40.0, Hull::Point);
        let origin = if tr.fraction < 1.0 { tr.end + tr.normal * (100.0 - 24.0) * 0.6 } else { b.origin };
        self.events.push(GameEvent::Explode { weapon: b.def as u8, origin });
        let ids: Vec<u8> = self.players.keys().copied().collect();
        for id in ids {
            let variant = self.random();
            let Some(p) = self.players.get_mut(&id).filter(|p| p.actor.alive) else { continue };
            let d = c.damage - p.actor.state.origin.distance(origin) * (c.damage / c.range);
            if d < 1.0 {
                continue;
            }
            let ducked = p.actor.state.ducked;
            let d = blast_armor(&mut p.actor, d);
            if p.actor.damage(d) {
                self.kill(id, id, b.def as u8, group::GENERIC, ducked, variant);
            }
        }
    }

    /// CS lag compensation (`SV_SetupMove`) for a shot seen at fractional tick `t`: a living
    /// player is moved back to where it was then (interpolated), and nothing else; its facing, aim,
    /// stance, weapon and animation stay current. One that has since moved over 128 units on an
    /// axis (`SV_UnlagCheckTeleport`) stays where it is. Returns (that origin, its current state).
    fn unlagged(p: &Player, t: f64) -> Option<(Vec3, &History)> {
        let h = &p.history;
        let last = h.back().filter(|l| l.alive)?;
        let i = h.partition_point(|e| (e.tick as f64) <= t);
        let (a, b) = if i == 0 { (&h[0], &h[0]) } else if i >= h.len() { (last, last) } else { (&h[i - 1], &h[i]) };
        let f = if b.tick > a.tick { ((t - a.tick as f64) / (b.tick - a.tick) as f64).clamp(0.0, 1.0) as f32 } else { 0.0 };
        let teleported = (a.origin - last.origin).abs().cmpgt(Vec3::splat(128.0)).any();
        Some((if teleported { last.origin } else { a.origin.lerp(b.origin, f) }, last))
    }

    /// Hitbox pose of player `p` for a shot seen at fractional tick `t` (`unlagged`).
    fn pose_at(&self, p: &Player, t: f64, out: &mut Vec<Mat4>, scratch: &mut AnimScratch) -> bool {
        let Some((origin, now)) = Self::unlagged(p, t) else { return false };
        let input = AnimInput {
            origin,
            yaw: now.yaw,
            pitch: now.pitch,
            velocity: now.velocity,
            ducked: now.ducked,
            on_ground: true, // advance-only
            reloading: false,
            anim_ext: anim_ext(&self.a.defs[now.weapon], now.shield, now.shield_up),
        };
        now.anim.pose_hitboxes(&self.a.models[p.model as usize], &input, scratch, out);
        true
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
        // CS IsHittingShield: the shield hitbox counts while carried, unless the C4 is in hand.
        let unlagged = |id: u8| Self::unlagged(&self.players[&id], t).expect("posed players are alive");
        let targets = ids.iter().zip(&bones).map(|(&id, b)| {
            let (at, now) = unlagged(id);
            let shield = now.shield && self.a.defs[now.weapon].bomb.is_none();
            Target { id: id as usize, hitboxes: &self.a.models[self.players[&id].model as usize].hitboxes, bones: b, shield, absbox: Some(player_absbox(at, now.ducked)) }
        });
        let c = self.a.defs[weapon].mode(alt).combat;
        let armor_ratio = c.armor_ratio;
        let mut hit = hitscan(&*self.a.world, targets, origin, dir, c.range);
        if c.clip.is_none() {
            // Knife: CS retries a missed line with the duck hull (reaches the floor and near misses).
            let boxes = ids.iter().map(|&id| {
                let (at, now) = unlagged(id);
                (id as usize, at, now.ducked)
            });
            hit = melee_hit(&*self.a.world, hit, boxes, origin, dir, c.range);
        }
        let mut dmg = hit.target.map(|(_, g)| hit_damage(c, hit.distance, g));
        // CS knife backstab: the victim faces away from the attacker (2D dot of their facing with
        // the attacker-to-victim line > 0.8): the victim where the attacker saw it, facing as it does now.
        if let (Some(mult), Some((victim, _)), Some(d)) = (c.backstab, hit.target, dmg.as_mut()) {
            if let Some((at, &History { yaw, .. })) = self.players.get(&(victim as u8)).and_then(|v| Self::unlagged(v, t)) {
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
        if g == group::SHIELD {
            // CS HitShield (also for teammates): a metal ricochet and sparks, no damage, and the
            // view punch computed from the damage already zeroed: always 4 degrees up.
            v.actor.loadout.punch.x = -4.0;
            self.events.push(GameEvent::Hit { attacker: shooter, victim, group: g as i8, damage: 0.0 });
            return;
        }
        if v.team == shooter_team {
            return; // no friendly fire: teammates block bullets but take no damage
        }
        let ducked = v.actor.state.ducked;
        // Paintball Mod: a paintball gun hit kills (its pbgun_damage 100, raised past legs and armor).
        let dmg = if self.addons & addons::PAINTBALL != 0 && self.a.defs[weapon].paintball.is_some() { PAINTBALL_DAMAGE } else { dmg };
        let dmg = v.actor.armored(dmg, armor_ratio, g);
        let killed = v.actor.damage(dmg);
        self.events.push(GameEvent::Hit { attacker: shooter, victim, group: g as i8, damage: dmg });
        self.record_hit(shooter, victim, dmg);
        if killed {
            self.kill(victim, shooter, weapon as u8, g, ducked, variant);
        }
    }

    /// CS `Host_Say` / `SendSayMessage`: at most one message per 0.66 s (the wait starts even for an
    /// empty one); team chat reaches teammates only; the living and the dead (spectators count as
    /// dead) don't hear each other; the sender always gets their own line.
    fn say(&mut self, id: u8, team_only: bool, raw: &str) {
        let tick = self.tick;
        let Some(p) = self.players.get_mut(&id) else { return };
        if tick < p.talk_next {
            return;
        }
        p.talk_next = tick + TICK_RATE * 66 / 100;
        let text: String = raw.chars().filter(|c| !c.is_control()).collect();
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        // Reset Score addon: the command is handled, not said (the plugin's PLUGIN_HANDLED).
        if text.eq_ignore_ascii_case("/rtv") || text.eq_ignore_ascii_case("rtv") {
            self.rock_the_vote(id);
            return;
        }
        if self.addons & addons::RESET_SCORE != 0 && (text.eq_ignore_ascii_case("/rs") || text.eq_ignore_ascii_case("/resetscore")) {
            (p.kills, p.deaths) = (0, 0);
            self.info(id, "You have just reset your score");
            return;
        }
        if text.eq_ignore_ascii_case("/timeleft") || text.eq_ignore_ascii_case("timeleft") {
            let text = match self.rules.match_time_left(tick) {
                Some(t) => format!("Time left: {}:{:02}", t / 60, t % 60),
                None => "No time limit until the match starts".into(),
            };
            self.info(id, text);
            return;
        }
        if text.eq_ignore_ascii_case("/me") {
            let text = self.round_hits(id);
            self.info(id, text);
            return;
        }
        let dead = !p.actor.alive || p.team == team::SPEC;
        let format = match (team_only, p.team, dead) {
            (_, team::SPEC, _) if team_only => chat::SPEC,
            (true, team::CT, false) => chat::CT,
            (true, team::CT, true) => chat::CT_DEAD,
            (true, _, false) => chat::T,
            (true, _, true) => chat::T_DEAD,
            (false, team::SPEC, _) => chat::ALL_SPEC,
            (false, _, true) => chat::ALL_DEAD,
            (false, _, false) => chat::ALL,
        };
        // CS: `text[128]` holds the message, "\n", NUL and room for the localization key.
        let mut limit = 128 - 3 - chat::KEYS[format as usize].len();
        while !text.is_char_boundary(limit.min(text.len())) {
            limit -= 1;
        }
        let msg = ServerMsg::Chat { format, team: p.team, name: p.name.clone(), text: text[..limit.min(text.len())].to_string() };
        let sender_team = p.team;
        for (&r, q) in &self.players {
            let q_dead = !q.actor.alive || q.team == team::SPEC;
            if r == id || ((!team_only || q.team == sender_team) && q_dead == dead) {
                self.chats.push((r, msg.clone()));
            }
        }
    }

    /// CS `nightvision`: living players only, at most every 0.3 s (the wait starts even without
    /// the goggles); everyone near hears it switch.
    fn toggle_nvg(&mut self, id: u8) {
        let tick = self.tick;
        let Some(p) = self.players.get_mut(&id).filter(|p| p.actor.alive && tick >= p.nvg_next) else { return };
        p.nvg_next = tick + TICK_RATE * 3 / 10;
        if p.actor.nvg {
            p.nvg_on = !p.nvg_on;
            let sound = if p.nvg_on { item_sound::NVG_ON } else { item_sound::NVG_OFF };
            self.events.push(GameEvent::Item { player: id, sound });
        }
    }

    fn kill(&mut self, victim: u8, killer: u8, weapon: u8, hit_group: i32, ducked: bool, variant: u32) {
        let tick = self.tick;
        // CS PackDeadPlayerItems: the best gun (primary, else pistol) drops with its ammo.
        let a = Rc::clone(&self.a);
        let defs = &a.defs;
        // With the shield, only the shield drops.
        if self.players.get(&victim).is_some_and(|v| v.actor.loadout.shield) {
            self.drop_shield(victim);
        } else if let Some(gun) = self.players.get(&victim).and_then(|v| v.actor.loadout.in_slot(defs, slot::PRIMARY).or_else(|| v.actor.loadout.in_slot(defs, slot::PISTOL))) {
            self.drop_weapon(victim, gun, true);
        }
        if let Some(c4) = self.players.get(&victim).and_then(|v| v.actor.loadout.in_slot(defs, slot::C4)) {
            self.drop_weapon(victim, c4, true);
        }
        if let Some(v) = self.players.get_mut(&victim) {
            // The body drops straight down (`fall_bodies`).
            v.actor.state.velocity.x = 0.0;
            v.actor.state.velocity.y = 0.0;
            v.deaths += 1;
            v.nvg_on = false;
            v.died_tick = Some(tick);
            v.death_seq = death_sequence(hit_group, ducked, variant);
            v.anim.die(&self.a.models[v.model as usize], DEATH_SEQUENCES[v.death_seq as usize]);
        }
        if killer != victim {
            let rewarded = self.rules.phase != phase::WARMUP;
            if let Some(k) = self.players.get_mut(&killer) {
                k.kills += 1;
                if rewarded {
                    k.money = (k.money + KILL_REWARD).min(MAX_MONEY);
                }
            }
        }
        self.events.push(GameEvent::Kill { killer, victim, weapon, headshot: hit_group == group::HEAD });
    }

    fn run_commands(&mut self, id: u8) {
        let mut weapon_events = Vec::new();
        let mut shots = Vec::new();
        let mut throws = Vec::new();
        let mut arms = Vec::new();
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
                // A body keeps the view it died with: a dead player looking around while
                // spectating must not turn its corpse.
                if p.actor.alive {
                    p.last_cmd = cmd;
                }
                weapon_events.clear();
                let r = run_cmd(&world, &self.a.defs, &mut p.actor, &cmd, seq, &mut weapon_events);
                for e in &weapon_events {
                    match *e {
                        WeaponEvent::Fire { weapon, origin, dir, alt, pellet, .. } => shots.push((weapon, origin, dir, alt, pellet > 0, view_tick)),
                        WeaponEvent::Throw { weapon, origin, velocity } => throws.push((weapon, p.actor.state.eye(), origin, velocity)),
                        WeaponEvent::Arm { weapon } => arms.push((weapon, false)),
                        WeaponEvent::Plant { weapon } => arms.push((weapon, true)),
                        _ => {}
                    }
                }
                if r.fell_to_death {
                    fell = true;
                    break;
                }
            }
        }
        let team = self.players[&id].team;
        for (weapon, origin, dir, alt, pellet, view_tick) in shots {
            if let Some(p) = self.players.get_mut(&id).filter(|_| !pellet) {
                p.anim.fire();
            }
            self.events.push(GameEvent::Shot { player: id, weapon: weapon as u8, alt, pellet, origin, dir });
            self.shoot(id, team, weapon, alt, origin, dir, view_tick);
        }
        for (weapon, planted) in arms {
            if planted {
                self.plant(id, weapon);
            } else {
                if let Some(p) = self.players.get_mut(&id) {
                    p.anim.fire();
                }
                self.events.push(GameEvent::Throw { player: id, weapon: weapon as u8 });
            }
        }
        for (weapon, eye, origin, velocity) in throws {
            if let Some(p) = self.players.get_mut(&id) {
                p.anim.fire();
            }
            self.events.push(GameEvent::Throw { player: id, weapon: weapon as u8 });
            // Started out of a wall it would stick there: keep it on our side.
            let origin = self.a.world.trace(eye, origin, Hull::Point).end;
            self.next_item = self.next_item.wrapping_add(1);
            let yaw = velocity.y.atan2(velocity.x).to_degrees();
            let detonate = self.tick + (GRENADE_FUSE * TICK_RATE as f32) as u32;
            self.grenades.push(Grenade { id: self.next_item, def: weapon, thrower: id, team, origin, velocity, yaw, detonate, on_ground: false, bounces: 0 });
        }
        if fell {
            let variant = self.random();
            self.kill(id, id, WORLD, 0, false, variant);
        }
    }

    /// Thrown grenades fly, bounce and go off (CS `CGrenade` think functions).
    fn run_grenades(&mut self) {
        let a = Rc::clone(&self.a);
        let others: Vec<(u8, Vec3, bool)> = self.players.iter().filter(|(_, p)| p.actor.alive).map(|(&id, p)| (id, p.actor.state.origin, p.actor.state.ducked)).collect();
        let mut gone = Vec::new();
        for (k, g) in self.grenades.iter_mut().enumerate() {
            let gr = a.defs[g.def].grenade.as_ref().expect("grenade def");
            // Players are solid to it, its thrower excepted (CS `pev->owner`).
            let world = WithPlayers::new(&*a.world, others.iter().filter(|o| o.0 != g.thrower).map(|o| (o.1, o.2)));
            if bounce(&world, g, gr.gravity, gr.friction) {
                self.events.push(GameEvent::Bounce { weapon: g.def as u8, origin: g.origin });
            }
            if self.tick >= g.detonate && (gr.kind != GrenadeKind::Smoke || g.on_ground) {
                gone.push(k);
            }
        }
        for k in gone.into_iter().rev() {
            let g = self.grenades.remove(k);
            self.detonate(g);
        }
    }

    fn detonate(&mut self, g: Grenade) {
        let a = Rc::clone(&self.a);
        let (def, c) = (&a.defs[g.def], &a.defs[g.def].combat);
        let kind = def.grenade.as_ref().expect("grenade def").kind;
        // CS Explode: settle on what is below, lifted off it by (dmg - 24) * 0.6 (pev->dmg is 35
        // for the flash and smoke).
        let mut origin = g.origin;
        if kind != GrenadeKind::Smoke {
            let spot = origin + Vec3::Z * 8.0;
            let tr = a.world.trace(spot, spot - Vec3::Z * 40.0, Hull::Point);
            if tr.fraction < 1.0 {
                let dmg = if kind == GrenadeKind::He { c.damage } else { 35.0 };
                origin = tr.end + tr.normal * (dmg - 24.0) * 0.6;
            }
        }
        self.events.push(GameEvent::Explode { weapon: g.def as u8, origin });
        match kind {
            GrenadeKind::Smoke => {}
            // CS RadiusDamage: linear falloff from the player's origin, through walls; teammates
            // are spared (no friendly fire), the thrower is not.
            GrenadeKind::He => {
                let ids: Vec<u8> = self.players.keys().copied().collect();
                for id in ids {
                    let variant = self.random();
                    let Some(p) = self.players.get_mut(&id).filter(|p| p.actor.alive && (id == g.thrower || p.team != g.team)) else { continue };
                    let d = c.damage - p.actor.state.origin.distance(origin) * (c.damage / c.range);
                    if d < 1.0 {
                        continue;
                    }
                    let ducked = p.actor.state.ducked;
                    let d = blast_armor(&mut p.actor, d);
                    let killed = p.actor.damage(d);
                    self.events.push(GameEvent::Hit { attacker: g.thrower, victim: id, group: group::GENERIC as i8, damage: d });
                    self.record_hit(g.thrower, id, d);
                    if killed {
                        self.kill(id, g.thrower, g.def as u8, group::GENERIC, ducked, variant);
                    }
                }
            }
            // CS RadiusFlash: everyone with a clear line to their eye, harder when facing it.
            GrenadeKind::Flash => {
                let src = origin + Vec3::Z;
                for (&id, p) in self.players.iter().filter(|(_, p)| p.actor.alive) {
                    let eye = p.actor.state.eye();
                    if a.world.trace(src, eye, Hull::Point).fraction < 1.0 {
                        continue;
                    }
                    let adj = c.damage - src.distance(eye) * (c.damage / c.range);
                    if adj <= 0.0 {
                        continue;
                    }
                    let (fwd, _, _) = angle_vectors(p.last_cmd.pitch, p.last_cmd.yaw);
                    let (hold, fade, alpha) = if (src - eye).normalize_or_zero().dot(fwd) < 0.0 { (adj / 3.5, adj * 1.75, 200) } else { (adj / 1.5, adj * 3.0, 255) };
                    self.events.push(GameEvent::Flash { player: id, hold, fade, alpha });
                }
            }
        }
    }

    /// Put `id` at a free spawn of its team with full health, frozen during freeze time.
    /// `keep_loadout`: a round survivor keeps its weapons and ammo (CS).
    fn respawn(&mut self, id: u8, keep_loadout: bool) {
        let Some(team) = self.players.get(&id).map(|p| p.team).filter(|&t| t != team::SPEC) else { return };
        let origin = self.spawn_point(team);
        let mut actor = Actor::spawn(&*self.a.world, origin, &self.a.defs);
        actor.frozen = self.rules.phase == phase::FREEZE;
        actor.addons.flags = self.addons;
        let p = self.players.get_mut(&id).expect("present");
        // Paintball Mod strips and re-equips everyone at every spawn.
        if keep_loadout && self.addons & addons::PAINTBALL == 0 {
            let old = &p.actor;
            (actor.loadout, actor.armor, actor.helmet, actor.defuser, actor.nvg) = (old.loadout.clone(), old.armor, old.helmet, old.defuser, old.nvg);
        } else {
            spawn_loadout(&mut actor.loadout, &self.a.defs, team, time_of(p.last_seq), self.addons & addons::PAINTBALL != 0);
        }
        p.actor = actor;
        p.model = team * SKINS + p.skin;
        p.died_tick = None;
        p.anim = PlayerAnim::default();
    }

    /// Feed the round rules the team counts and apply what they decide.
    fn run_rules(&mut self) {
        let (mut players, mut alive) = ([0; 2], [0; 2]);
        for p in self.players.values().filter(|p| p.team != team::SPEC) {
            players[p.team as usize] += 1;
            alive[p.team as usize] += p.actor.alive as usize;
        }
        for action in self.rules.tick(self.tick, players, alive) {
            self.apply(action);
        }
    }

    /// Carry out what the round rules decided.
    fn apply(&mut self, action: Action) {
        match action {
            Action::StartRound { new_match } => {
                self.spawn_cursor = [0, 0];
                self.items.clear(); // CS CleanUpMap
                self.lay_armoury();
                self.grenades.clear();
                self.bomb = None;
                // Who keeps their loadout is decided first; then everyone leaves the map so
                // nobody's old position blocks a spawn point.
                let mut placing = Vec::new();
                for (&id, p) in self.players.iter_mut().filter(|(_, p)| p.team != team::SPEC) {
                    if new_match {
                        p.money = self.start_money;
                    }
                    if new_match {
                        (p.kills, p.deaths) = (0, 0);
                    }
                    placing.push((id, p.actor.alive && !new_match));
                    p.actor.alive = false;
                }
                for (id, keep) in placing {
                    self.respawn(id, keep);
                }
                // CS RemoveBomb, then GiveC4.
                let defs = Rc::clone(&self.a);
                for p in self.players.values_mut() {
                    if let Some(c4) = p.actor.loadout.in_slot(&defs.defs, slot::C4) {
                        p.actor.loadout.remove(&defs.defs, c4);
                    }
                }
                if !self.paintball() {
                    self.give_c4();
                }
                self.events.push(GameEvent::RoundStart);
            }
            Action::Live => {
                for p in self.players.values_mut() {
                    p.actor.frozen = false;
                    p.round_hits.clear();
                }
                self.events.push(GameEvent::RoundLive);
            }
            Action::EndRound { winner, reason, money } => {
                // CS gives the planter 3 frags when the bomb explodes; here whenever the Ts win
                // with it planted, so a round won by elimination first still counts it.
                if let Some(p) = self.bomb.as_ref().filter(|_| winner == team::T).and_then(|b| self.players.get_mut(&b.planter)) {
                    p.kills += 3;
                }
                if reason == end::BOMB_EXPLODED {
                    self.explode_bomb();
                }
                for p in self.players.values_mut().filter(|p| p.team != team::SPEC) {
                    p.money = (p.money + money[p.team as usize]).min(MAX_MONEY);
                }
                self.events.push(GameEvent::RoundEnd { winner, reason });
            }
            Action::MatchEnd { winner } => self.events.push(GameEvent::MatchEnd { winner }),
        }
    }

    /// Advance one tick; returns (player id, message) pairs to send.
    pub fn tick(&mut self) -> Vec<(u8, ServerMsg)> {
        self.tick += 1;
        self.end_vote();
        if !self.adverts.is_empty() && self.tick % ADVERT_TICKS == 0 {
            let text = self.adverts[(self.tick / ADVERT_TICKS - 1) as usize % self.adverts.len()].clone();
            let msg = ServerMsg::Chat { format: chat::ADVERT, team: team::SPEC, name: String::new(), text };
            self.chats.extend(self.players.keys().map(|&r| (r, msg.clone())));
        }
        let ids: Vec<u8> = self.players.keys().copied().collect();
        for &id in &ids {
            self.run_commands(id);
        }
        if self.rules.phase == phase::WARMUP {
            for &id in &ids {
                if self.players[&id].died_tick.is_some_and(|d| self.tick - d >= RESPAWN_TICKS) {
                    self.respawn(id, false);
                }
            }
        }
        self.run_items();
        self.run_grenades();
        self.run_bomb();
        // Bodies of players who died in the air fall to the ground (CS corpses are tossed).
        let world = &*self.a.world;
        for p in self.players.values_mut().filter(|p| p.died_tick.is_some() && !p.actor.state.on_ground) {
            let s = &mut p.actor.state;
            s.on_ground = toss(world, &mut s.origin, &mut s.velocity, if s.ducked { Hull::Duck } else { Hull::Stand });
        }
        self.run_rules();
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
                anim_ext: anim_ext(&self.a.defs[weapon], p.actor.loadout.shield, p.actor.loadout.shield_up),
            };
            p.anim.advance(&self.a.models[p.model as usize], &input, TICK_DT);
            p.history.push_back(History { tick, origin: s.origin, velocity: s.velocity, yaw: input.yaw, pitch: input.pitch, ducked: s.ducked, alive: p.actor.alive, weapon, shield: p.actor.loadout.shield, shield_up: p.actor.loadout.shield_up, anim: p.anim });
            while p.history.len() > (MAX_UNLAG + 2) as usize {
                p.history.pop_front();
            }
        }

        let mut out = Vec::new();
        if self.tick.is_multiple_of(SNAPSHOT_EVERY) {
            let all: Vec<PlayerSnap> = self
                .players
                .iter()
                .filter(|(_, p)| p.team != team::SPEC)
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
                    shield: p.actor.loadout.shield,
                    shield_up: p.actor.loadout.shield_up,
                    // amx_parachute shows the canopy while E is held and the player falls.
                    parachute: p.actor.addons.parachute && p.actor.state.velocity.z < 0.0,
                })
                .collect();
            let events = std::mem::take(&mut self.events);
            for (id, text) in self.notices.drain(..) {
                out.push((id, ServerMsg::Notice { text }));
            }
            out.append(&mut self.chats);
            let bomb = self.bomb.as_ref().map(|b| (b.origin, b.yaw));
            let round = RoundInfo { phase: self.rules.phase, time_left: self.rules.time_left(self.tick), score: self.rules.score, money: 0, can_buy: false, bomb };
            let thrown = self.grenades.iter().map(|g| ItemSnap { id: g.id, weapon: g.def as u8, origin: g.origin, yaw: g.yaw });
            let items: Vec<ItemSnap> = self.items.iter().map(|it| ItemSnap { id: it.id, weapon: match it.armor { 1 => KEVLAR_ITEM, 2 => SUIT_ITEM, _ if it.shield => SHIELD_ITEM, _ => it.def as u8 }, origin: it.origin, yaw: it.yaw }).chain(thrown).take(MAX_ITEMS).collect();
            for (&id, p) in &self.players {
                let players = all.iter().filter(|s| s.id != id).cloned().collect();
                let round = RoundInfo { money: p.money.min(u16::MAX as u32) as u16, can_buy: self.can_buy(p), ..round };
                out.push((id, ServerMsg::Snapshot(Snapshot { tick: self.tick, ack_seq: p.last_seq, you: Some(p.actor.clone()), round, players, items: items.clone(), events: events.clone() })));
            }
        }
        if self.tick.is_multiple_of(TICK_RATE) {
            let scores: Vec<ScoreEntry> = self.players.iter().map(|(&id, p)| ScoreEntry { id, team: p.team, name: p.name.clone(), kills: p.kills, deaths: p.deaths, ping_ms: p.ping_ms, alive: p.actor.alive, bomb: p.actor.loadout.in_slot(&self.a.defs, slot::C4).is_some() }).collect();
            for &id in self.players.keys() {
                out.push((id, ServerMsg::Scores(scores.clone())));
            }
        }
        out
    }
}

/// Paintball Mod's damage for a paintball gun hit: kills through armor, in the legs, at any range.
const PAINTBALL_DAMAGE: f32 = 1000.0;

/// CS `GiveDefaultItems`: the knife and the team pistol (Glock for T, USP for CT) with two spare
/// magazines, pistol in hand. `t`: the player's clock (weapon timers run on its command sequence).
/// `paintball` (Paintball Mod `player_weapons`): also the MP5, in hand, full reserve for both guns,
/// and an HE, a flashbang and a smoke grenade.
fn spawn_loadout(l: &mut sim::combat::Loadout, defs: &[sim::weapons::WeaponDef], team: u8, t: f64, paintball: bool) {
    let find = |id: &str| defs.iter().position(|d| d.id == id);
    l.strip();
    let knife = find("knife");
    let extra: &[&str] = if paintball { &["mp5navy", "hegrenade", "flashbang", "smokegrenade"] } else { &[] };
    for i in knife.into_iter().chain(find(if team == team::T { "glock18" } else { "usp" })).chain(extra.iter().filter_map(|id| find(id))) {
        l.give(defs, i);
        if let Some(a) = defs[i].ammo_index {
            l.ammo[a] = match (defs[i].grenade.is_some(), defs[i].combat.clip) {
                (true, _) => 1,
                (false, Some(_)) if paintball => defs[i].ammo_max,
                (false, Some(clip)) => (clip * 2).min(defs[i].ammo_max),
                (false, None) => l.ammo[a],
            };
        }
    }
    let best = l.best(defs).unwrap_or(0);
    l.current = knife.unwrap_or(best);
    l.select(defs, best, t, &mut Vec::new());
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
        for f in sim::player::PLAYER_MODELS {
            let m = f.trim_end_matches(".mdl");
            let p = format!("{}/../../assets/models/players/{m}/{f}", env!("CARGO_MANIFEST_DIR"));
            let Ok(d) = std::fs::read(&p) else {
                eprintln!("SKIP: {p}");
                return None;
            };
            models.push(Mdl::parse(&d).unwrap());
        }
        // A floor; T spawns on the west, CT spawns 500 units east, facing each other.
        // A bomb site between the spawns, around (250, 0).
        let world = BoxWorld::default().with([-4096.0, -4096.0, -64.0], [4096.0, 4096.0, 0.0]).with_bomb_zone([200.0, -100.0, 0.0], [300.0, 100.0, 128.0]);
        Some(Assets {
            world: Box::new(world),
            defs: WeaponDefs::from_json(JSON).unwrap().weapons,
            ammo: WeaponDefs::from_json(JSON).unwrap().ammo,
            models: models.into(),
            spawns: [vec![Vec3::new(0.0, 0.0, 37.0), Vec3::new(0.0, 100.0, 37.0)], vec![Vec3::new(500.0, 0.0, 37.0), Vec3::new(500.0, 100.0, 37.0)]],
            // Each team's spawns are its buy zone.
            buyzones: vec![(team::T, Vec3::new(-50.0, -50.0, 0.0), Vec3::new(50.0, 150.0, 100.0)), (team::CT, Vec3::new(450.0, -50.0, 0.0), Vec3::new(550.0, 150.0, 100.0))],
            map: "de_dust2".into(),
            armoury: Vec::new(),
            map_hash: 1,
            weapons_hash: 2,
        })
    }

    pub(crate) fn hello(name: &str) -> ClientMsg {
        ClientMsg::Hello { version: VERSION, map_hash: 1, weapons_hash: 2, name: name.into(), room: String::new(), settings: Default::default() }
    }

    /// The AK-47's definition index (the tests' gun).
    fn ak() -> u8 {
        let defs = sim::weapons::WeaponDefs::from_json(include_str!("../../../data/weapons.json")).unwrap().weapons;
        defs.iter().position(|d| d.id == "ak47").unwrap() as u8
    }

    /// Tick through "Game commencing" and freeze time until the round is live; everyone gets an
    /// AK-47 with full reserve, in hand.
    fn go_live(g: &mut Game) {
        while g.rules.phase != phase::LIVE {
            g.tick();
        }
        let defs = g.a.defs.clone();
        let ak = ak() as usize;
        for p in g.players.values_mut() {
            let l = &mut p.actor.loadout;
            l.give(&defs, ak);
            l.ammo[defs[ak].ammo_index.unwrap()] = defs[ak].ammo_max;
            l.current = ak;
        }
    }

    /// Join and auto-pick a team (T, CT, T, ... like the old auto-balance); returns the id.
    fn enter(g: &mut Game, name: &str) -> u8 {
        let (id, _) = g.join(&hello(name)).unwrap();
        assert!(matches!(g.message(id, ClientMsg::JoinTeam { team: team::AUTO, skin: 0 }), Some(ServerMsg::Team { refused: false, .. })));
        id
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
        assert!(g.join(&ClientMsg::Hello { version: 99, map_hash: 1, weapons_hash: 2, name: "x".into(), room: String::new(), settings: Default::default() }).is_err());
        assert!(g.join(&ClientMsg::Hello { version: VERSION, map_hash: 7, weapons_hash: 2, name: "x".into(), room: String::new(), settings: Default::default() }).is_err());
        let (a, wa) = g.join(&hello("alice")).unwrap();
        let (b, _) = g.join(&hello("alice")).unwrap();
        assert_eq!(wa, ServerMsg::Welcome { id: a, team: team::SPEC, tick: 0, room: String::new() });
        assert!(!g.players[&a].actor.alive, "spectators are not in the world");
        assert_eq!(g.message(a, ClientMsg::JoinTeam { team: team::AUTO, skin: 2 }), Some(ServerMsg::Team { team: team::T, refused: false }));
        assert_eq!(g.message(b, ClientMsg::JoinTeam { team: team::AUTO, skin: 1 }), Some(ServerMsg::Team { team: team::CT, refused: false }));
        assert!(g.players[&a].actor.alive, "joining from spectator spawns at once");
        assert_eq!((g.players[&a].model, g.players[&b].model), (2, SKINS + 1), "model = team * SKINS + skin");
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

    #[test]
    fn joining_mid_round_waits_for_the_next_round() {
        let Some(a) = assets() else { return };
        let mut g = Game::new(Rc::new(a));
        let t = enter(&mut g, "t");
        enter(&mut g, "ct");
        go_live(&mut g);
        assert!(!g.players[&t].actor.frozen);
        let late = enter(&mut g, "late");
        assert!(!g.players[&late].actor.alive, "joined while live: spectate until the next round");
        // Time runs out: CT wins; the next round spawns the latecomer, frozen.
        while g.rules.phase != phase::FREEZE {
            g.tick();
        }
        assert!(g.players[&late].actor.alive && g.players[&late].actor.frozen);
        assert_eq!(g.rules.score, [0, 1]);
    }

    #[test]
    fn team_limits_and_switching() {
        let Some(a) = assets() else { return };
        let mut g = Game::new(Rc::new(a));
        let join_t = |g: &mut Game, name: &str| {
            let (id, _) = g.join(&hello(name)).unwrap();
            (id, g.message(id, ClientMsg::JoinTeam { team: team::T, skin: 0 }))
        };
        let (t1, _) = join_t(&mut g, "t1");
        let (_, r) = join_t(&mut g, "t2");
        assert_eq!(r, Some(ServerMsg::Team { team: team::T, refused: false }));
        // 2 T vs 0 CT: a third T would be 3 ahead (limit 2).
        let (t3, r) = join_t(&mut g, "t3");
        assert_eq!(r, Some(ServerMsg::Team { team: team::SPEC, refused: true }));
        assert_eq!(g.message(t3, ClientMsg::JoinTeam { team: team::AUTO, skin: 3 }), Some(ServerMsg::Team { team: team::CT, refused: false }));
        // Switching while alive is a suicide; the new team and skin apply at the respawn.
        let deaths = g.players[&t1].deaths;
        assert_eq!(g.message(t1, ClientMsg::JoinTeam { team: team::CT, skin: 1 }), Some(ServerMsg::Team { team: team::CT, refused: false }));
        assert!(!g.players[&t1].actor.alive);
        assert_eq!(g.players[&t1].deaths, deaths + 1);
        for _ in 0..RESPAWN_TICKS + 1 {
            g.tick();
        }
        assert!(g.players[&t1].actor.alive);
        assert_eq!(g.players[&t1].model, SKINS + 1);
        assert!(g.players[&t1].actor.state.origin.x > 400.0, "respawned at a CT spawn");
    }

    /// T at x=0 looks east (yaw 0) at the CT 500 units away, aiming at the chest (eye level is the neck).
    fn aim_east(id: u8, _seq: u32, shooter: u8, fire: bool) -> PlayerCmd {
        let attack = if id == shooter && fire { buttons::ATTACK } else { 0 };
        PlayerCmd { yaw: if id == shooter { 0.0 } else { 180.0 }, pitch: if id == shooter { 1.5 } else { 0.0 }, buttons: attack, weapon: ak(), ..Default::default() }
    }

    #[test]
    fn players_cannot_walk_through_each_other() {
        let Some(a) = assets() else { return };
        let mut g = Game::new(Rc::new(a));
        let t = enter(&mut g, "t");
        let ct = enter(&mut g, "ct");
        go_live(&mut g);
        // Walk head-on for 4 s: without collision they would pass each other.
        play(&mut g, 256, |id, s| PlayerCmd { forward: 1.0, ..aim_east(id, s, t, false) }, &[t, ct], 0.0);
        let (tx, ctx) = (g.players[&t].actor.state.origin.x, g.players[&ct].actor.state.origin.x);
        assert!(ctx - tx >= 32.0 && ctx - tx < 40.0, "boxes touch, never overlap: t {tx} ct {ctx}");
    }

    #[test]
    fn shooting_damages_kills_scores_and_ends_the_round() {
        let Some(a) = assets() else { return };
        let mut g = Game::new(Rc::new(a));
        let t = enter(&mut g, "t");
        let ct = enter(&mut g, "ct");
        go_live(&mut g);
        play(&mut g, 64, |id, s| aim_east(id, s, t, false), &[t, ct], 0.0); // deploy time
        let events = play(&mut g, 128, |id, s| aim_east(id, s, t, true), &[t, ct], 0.0);
        assert!(events.iter().any(|e| matches!(e, GameEvent::Hit { attacker, victim, .. } if *attacker == t && *victim == ct)), "{events:?}");
        assert!(events.iter().any(|e| matches!(e, GameEvent::Kill { killer, victim, .. } if *killer == t && *victim == ct)));
        assert!(!g.players[&ct].actor.alive);
        assert_eq!((g.players[&t].kills, g.players[&ct].deaths), (1, 1));
        // The CT team is eliminated: T wins the round, with kill and win money (CT gets the loss bonus).
        assert!(events.contains(&GameEvent::RoundEnd { winner: team::T, reason: sim::protocol::end::ELIMINATED }), "{events:?}");
        assert_eq!((g.players[&t].money, g.players[&ct].money), (START_MONEY + KILL_REWARD + 3250, START_MONEY + 1400));
        assert_eq!(g.rules.score, [1, 0]);
        // No respawn mid-round; the next round brings everyone back, frozen.
        play(&mut g, RESPAWN_TICKS + 2, |id, s| aim_east(id, s, t, false), &[t, ct], 0.0);
        assert!(!g.players[&ct].actor.alive);
        play(&mut g, crate::rules::ROUND_END_TICKS, |id, s| aim_east(id, s, t, false), &[t, ct], 0.0);
        assert!(g.players[&ct].actor.alive && g.players[&ct].actor.health == 100.0 && g.players[&ct].actor.frozen);
        // /me lists the CT with the damage dealt (kept through freeze time); /timeleft counts down the match.
        let mut ask = |g: &mut Game, cmd: &str| {
            g.tick += TICK_RATE; // past the chat flood wait
            g.chats.clear();
            g.message(t, ClientMsg::Say { team: false, text: cmd.into() });
            match g.chats.as_slice() {
                [(id, ServerMsg::Chat { format: chat::ADVERT, text, .. })] if *id == t => text.clone(),
                c => panic!("{c:?}"),
            }
        };
        assert!(ask(&mut g, "/me").starts_with("You hit ct: "), "the victim by name");
        assert!(ask(&mut g, "/timeleft").starts_with("Time left: 19:"));
    }

    #[test]
    fn lag_compensation_hits_where_the_shooter_saw_the_target() {
        let Some(a) = assets() else { return };
        let mut g = Game::new(Rc::new(a));
        let t = enter(&mut g, "t");
        let ct = enter(&mut g, "ct");
        go_live(&mut g);
        // The CT strafes sideways for half a second, leaving the T's line of fire.
        play(&mut g, 64, |id, _| PlayerCmd { yaw: if id == t { 0.0 } else { 180.0 }, weapon: ak(), ..Default::default() }, &[t, ct], 0.0);
        let start = g.tick;
        let ct_strafe = |id: u8| PlayerCmd { yaw: 180.0, side: if id == ct { -1.0 } else { 0.0 }, weapon: ak(), ..Default::default() };
        play(&mut g, 32, |id, _| ct_strafe(id), &[t, ct], 0.0);
        let moved = g.players[&ct].actor.state.origin.y;
        assert!(moved.abs() > 40.0, "target moved off the line: y = {moved}");

        // One shot along the original line: a client rendering half a second in the past still saw the CT there.
        let lag = (g.tick - start) as f64;
        // Fire exactly once, then play a second tick so the next snapshot carries the events.
        let shot_at = |fire_seq: u32| move |id: u8, seq: u32| {
            if id == t && seq == fire_seq {
                PlayerCmd { buttons: buttons::ATTACK, weapon: ak(), ..Default::default() }
            } else if id == t {
                PlayerCmd { weapon: ak(), ..Default::default() }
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

    #[test]
    fn unlag_moves_only_the_origin_like_cs() {
        let Some(a) = assets() else { return };
        let mut g = Game::new(Rc::new(a));
        let t = enter(&mut g, "t");
        let ct = enter(&mut g, "ct");
        go_live(&mut g);
        play(&mut g, 8, |_, _| PlayerCmd::default(), &[t, ct], 0.0);
        let p = g.players.get_mut(&ct).unwrap();
        let n = p.history.len();
        let now = p.history[n - 1].tick as f64;
        for (k, h) in p.history.iter_mut().enumerate() {
            (h.origin, h.yaw) = (Vec3::new(10.0 * k as f32, 0.0, 0.0), k as f32);
        }
        let (at, cur) = Game::unlagged(p, now - 2.5).unwrap();
        assert!((at.x - 10.0 * (n as f32 - 3.5)).abs() < 1e-3, "origin interpolated back: {at}");
        assert_eq!(cur.yaw, (n - 1) as f32, "facing stays current");
        // Moved over 128 units on an axis since then: not rewound.
        p.history[n - 1].origin.z = 200.0;
        assert_eq!(Game::unlagged(p, now - 2.5).unwrap().0, p.history[n - 1].origin);
    }

    /// T walks into CT (who faces `ct_yaw`) with the knife and stabs once. Returns the stab's
    /// damage (without the hitgroup multiplier) and whether CT died.
    fn stab(ct_yaw: f32) -> Option<(f32, bool)> {
        let a = assets()?;
        let mut g = Game::new(Rc::new(a));
        let t = enter(&mut g, "t");
        let ct = enter(&mut g, "ct");
        go_live(&mut g);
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

    fn grenade(g: &Game, id: &str, thrower: u8, origin: Vec3, velocity: Vec3) -> Grenade {
        let def = g.a.defs.iter().position(|d| d.id == id).unwrap();
        Grenade { id: 1, def, thrower, team: g.players[&thrower].team, origin, velocity, yaw: 0.0, detonate: 0, on_ground: false, bounces: 0 }
    }

    #[test]
    fn grenades_buy_up_to_the_carry_limit() {
        let Some(a) = assets() else { return };
        let mut g = Game::new(Rc::new(a));
        let (t, _ct) = (enter(&mut g, "t"), enter(&mut g, "ct"));
        while g.rules.phase != phase::FREEZE {
            g.tick();
        }
        let def = |id: &str| g.a.defs.iter().position(|d| d.id == id).unwrap() as u8;
        let (he, flash) = (def("hegrenade"), def("flashbang"));
        g.players.get_mut(&t).unwrap().money = 700;
        for _ in 0..2 {
            assert_eq!(g.message(t, ClientMsg::Buy { item: flash }), None);
        }
        g.players.get_mut(&t).unwrap().money = 0;
        let carry = Some(ServerMsg::Notice { text: "You cannot carry anymore!".into() });
        assert_eq!(g.message(t, ClientMsg::Buy { item: flash }), carry, "CS checks the carry limit before the money");
        assert!(matches!(g.message(t, ClientMsg::Buy { item: he }), Some(ServerMsg::Notice { text }) if text == "You have insufficient funds!"));
        let l = &g.players[&t].actor.loadout;
        assert!(l.owns(flash as usize) && l.reserve(&g.a.defs, flash as usize) == 2 && !l.owns(he as usize));
    }

    #[test]
    fn a_grenade_bounces_inside_a_room_and_comes_to_rest() {
        let room = BoxWorld::default().with([-300.0, -300.0, -64.0], [300.0, 300.0, 0.0]).with([300.0, -300.0, 0.0], [364.0, 300.0, 300.0]).with([-364.0, -300.0, 0.0], [-300.0, 300.0, 300.0]).with([-300.0, 300.0, 0.0], [300.0, 364.0, 300.0]).with([-300.0, -364.0, 0.0], [300.0, -300.0, 300.0]);
        let mut gr = Grenade { id: 1, def: 0, thrower: 0, team: 0, origin: Vec3::new(0.0, 0.0, 64.0), velocity: Vec3::new(700.0, 150.0, 120.0), yaw: 0.0, detonate: 0, on_ground: false, bounces: 0 };
        let mut sounds = 0;
        for _ in 0..10 * TICK_RATE {
            sounds += bounce(&room, &mut gr, 0.5, 0.8) as u32;
            assert!(gr.origin.abs().cmple(Vec3::new(300.0, 300.0, 300.0)).all() && gr.origin.z >= 0.0, "{:?}", gr.origin);
        }
        assert!(gr.on_ground && gr.velocity == Vec3::ZERO, "rests: {:?}", gr.velocity);
        assert!((2..=5).contains(&sounds), "{sounds} bounce sounds");
    }

    #[test]
    fn he_falls_off_with_distance_and_armor_takes_a_quarter() {
        let Some(a) = assets() else { return };
        let mut g = Game::new(Rc::new(a));
        let (t, ct) = (enter(&mut g, "t"), enter(&mut g, "ct"));
        let t2 = enter(&mut g, "t2");
        go_live(&mut g);
        g.players.get_mut(&ct).unwrap().actor.armor = 100.0;
        let at = |g: &Game, id| g.players[&id].actor.state.origin;
        // 175 units short of the CT, on the floor: CS lifts it 45.6 units before the blast.
        let he = grenade(&g, "hegrenade", t, at(&g, ct) - Vec3::new(175.0, 0.0, 37.0), Vec3::ZERO);
        let blast = he.origin + Vec3::Z * 45.6;
        g.detonate(he);
        let d = 100.0 - at(&g, ct).distance(blast) * (100.0 / 350.0);
        let p = &g.players[&ct].actor;
        assert!((p.health - (100.0 - d * 0.5)).abs() < 0.01 && (p.armor - (100.0 - d * 0.25)).abs() < 0.01, "{} {}", p.health, p.armor);
        assert!(g.players[&t].actor.health < 100.0, "the thrower is hurt by its own grenade");
        assert_eq!(g.players[&t2].actor.health, 100.0, "teammates are not");
        assert!(g.events.iter().any(|e| matches!(e, GameEvent::Explode { origin, .. } if origin.distance(blast) < 0.1)), "settled 45.6 up (less the trace epsilon)");
        // Point blank without armor kills, credited to the thrower with the grenade.
        g.players.get_mut(&ct).unwrap().actor.armor = 0.0;
        let he = grenade(&g, "hegrenade", t, at(&g, ct) - Vec3::Z * 37.0, Vec3::ZERO);
        let def = he.def as u8;
        g.detonate(he);
        assert!(g.events.contains(&GameEvent::Kill { killer: t, victim: ct, weapon: def, headshot: false }));
    }

    #[test]
    fn flash_blinds_in_view_less_from_behind_and_not_through_walls() {
        let Some(mut a) = assets() else { return };
        // A wall just in front of the second CT spawn (500, 100).
        a.world = Box::new(BoxWorld::default().with([-4096.0, -4096.0, -64.0], [4096.0, 4096.0, 0.0]).with([440.0, 80.0, 0.0], [450.0, 120.0, 200.0]));
        let mut g = Game::new(Rc::new(a));
        let (t, ct, _t2, ct2) = (enter(&mut g, "t"), enter(&mut g, "ct"), enter(&mut g, "t2"), enter(&mut g, "ct2"));
        go_live(&mut g);
        for (id, o) in [(t, Vec3::new(0.0, 0.0, 37.0)), (ct, Vec3::new(500.0, 0.0, 37.0)), (ct2, Vec3::new(500.0, 100.0, 37.0))] {
            g.players.get_mut(&id).unwrap().actor.state.origin = o;
            g.players.get_mut(&id).unwrap().last_cmd.yaw = 0.0; // everyone faces east
        }
        g.events.clear();
        g.detonate(grenade(&g, "flashbang", t, Vec3::new(250.0, 50.0, 0.0), Vec3::ZERO));
        let flash = |id| g.events.iter().find_map(|e| match *e { GameEvent::Flash { player, hold, fade, alpha } if player == id => Some((hold, fade, alpha)), _ => None });
        let (hold, fade, alpha) = flash(t).expect("the thrower faces it");
        assert_eq!(alpha, 255);
        assert!((fade - hold * 4.5).abs() < 1e-4 && hold > 2.0, "{hold} {fade}");
        let (hold2, _, alpha2) = flash(ct).expect("behind the CT, still blinded");
        assert!(alpha2 == 200 && hold2 < hold / 2.0);
        assert_eq!(flash(ct2), None, "the wall blocks it");
    }

    fn c4(g: &Game) -> usize {
        g.a.defs.iter().position(|d| d.bomb.is_some()).unwrap()
    }

    /// Live round, T `t` with the C4 out standing in the site, CT `ct` at its spawn.
    fn bomb_round() -> Option<(Game, u8, u8)> {
        let mut g = Game::new(Rc::new(assets()?));
        let (t, ct) = (enter(&mut g, "t"), enter(&mut g, "ct"));
        go_live(&mut g);
        let c4 = c4(&g);
        let p = g.players.get_mut(&t).unwrap();
        assert!(p.actor.loadout.owns(c4), "the only terrorist got the bomb");
        p.actor.loadout.current = c4;
        p.actor.state.origin = Vec3::new(250.0, 0.0, 37.0);
        Some((g, t, ct))
    }

    #[test]
    fn the_bomb_goes_to_one_terrorist_drops_on_death_and_only_terrorists_take_it() {
        let Some(a) = assets() else { return };
        let mut g = Game::new(Rc::new(a));
        let (t, ct, t2) = (enter(&mut g, "t"), enter(&mut g, "ct"), enter(&mut g, "t2"));
        go_live(&mut g);
        let c4 = c4(&g);
        let carriers: Vec<u8> = g.players.iter().filter(|(_, p)| p.actor.loadout.owns(c4)).map(|(&id, _)| id).collect();
        assert!(carriers.len() == 1 && carriers[0] != ct, "{carriers:?}");
        let (carrier, other) = if carriers[0] == t { (t, t2) } else { (t2, t) };
        g.players.get_mut(&carrier).unwrap().actor.damage(f32::INFINITY);
        g.kill(carrier, ct, 0, 0, false, 0);
        let it = g.items.iter().find(|it| it.def == c4).expect("dropped");
        let at = it.origin;
        for _ in 0..64 {
            g.tick();
        }
        let at = g.items.iter().find(|it| it.def == c4).map_or(at, |it| it.origin) + Vec3::Z * 36.0;
        g.players.get_mut(&ct).unwrap().actor.state.origin = at;
        g.tick();
        assert!(!g.players[&ct].actor.loadout.owns(c4), "CTs leave it");
        g.players.get_mut(&other).unwrap().actor.state.origin = at;
        g.tick();
        assert!(g.players[&other].actor.loadout.owns(c4) && g.players[&other].actor.loadout.reserve(&g.a.defs, c4) == 1);
    }

    #[test]
    fn night_vision_toggles_for_owners_every_0_3_seconds_and_goes_off_on_death() {
        let Some(a) = assets() else { return };
        let mut g = Game::new(Rc::new(a));
        let (t, ct) = (enter(&mut g, "t"), enter(&mut g, "ct"));
        go_live(&mut g);
        let sounds = |g: &mut Game| g.events.drain(..).filter_map(|e| if let GameEvent::Item { player, sound } = e { Some((player, sound)) } else { None }).collect::<Vec<_>>();
        sounds(&mut g);
        g.message(t, ClientMsg::NightVision);
        assert!(sounds(&mut g).is_empty(), "no goggles");
        g.tick += TICK_RATE;
        g.players.get_mut(&t).unwrap().actor.nvg = true;
        g.message(t, ClientMsg::NightVision);
        g.message(t, ClientMsg::NightVision);
        assert_eq!(sounds(&mut g), [(t, item_sound::NVG_ON)], "the second press is inside 0.3 s");
        g.tick += TICK_RATE * 3 / 10;
        g.message(t, ClientMsg::NightVision);
        assert_eq!(sounds(&mut g), [(t, item_sound::NVG_OFF)]);
        g.tick += TICK_RATE;
        g.message(t, ClientMsg::NightVision);
        g.players.get_mut(&t).unwrap().actor.damage(f32::INFINITY);
        g.kill(t, ct, 0, 0, false, 0);
        assert!(!g.players[&t].nvg_on);
    }

    #[test]
    fn chat_follows_cs_team_and_dead_rules_and_flood_limit() {
        let Some(a) = assets() else { return };
        let mut g = Game::new(Rc::new(a));
        let (t, ct, t2) = (enter(&mut g, "t"), enter(&mut g, "ct"), enter(&mut g, "t2"));
        go_live(&mut g);
        let spec = g.join(&hello("spec")).unwrap().0;
        let said = |g: &mut Game, id: u8, team: bool, text: &str| {
            g.tick += TICK_RATE;
            g.message(id, ClientMsg::Say { team, text: text.into() });
            let mut got: Vec<(u8, u8, String)> = g.chats.drain(..).map(|(r, m)| match m {
                ServerMsg::Chat { format, text, .. } => (r, format, text),
                _ => unreachable!(),
            }).collect();
            got.sort();
            got
        };
        let s = |t: &str| t.to_string();
        assert_eq!(said(&mut g, t, false, "  hi\u{7} "), [(t, chat::ALL, s("hi")), (ct, chat::ALL, s("hi")), (t2, chat::ALL, s("hi"))], "the living hear it; the spectator doesn't");
        assert_eq!(said(&mut g, t, true, "rush"), [(t, chat::T, s("rush")), (t2, chat::T, s("rush"))]);
        assert_eq!(said(&mut g, ct, true, "x"), [(ct, chat::CT, s("x"))], "no teammates: only the sender");
        assert_eq!(said(&mut g, spec, false, "gg"), [(spec, chat::ALL_SPEC, s("gg"))], "the living don't hear spectators");
        assert_eq!(said(&mut g, spec, true, "gg"), [(spec, chat::SPEC, s("gg"))]);
        g.players.get_mut(&t2).unwrap().actor.alive = false;
        assert_eq!(said(&mut g, t2, false, "ugh"), [(t2, chat::ALL_DEAD, s("ugh")), (spec, chat::ALL_DEAD, s("ugh"))]);
        assert_eq!(said(&mut g, t2, true, "ugh"), [(t2, chat::T_DEAD, s("ugh"))], "team chat: dead teammates only");
        assert!(said(&mut g, t, false, "   ").is_empty(), "empty");
        g.tick += TICK_RATE;
        g.message(t, ClientMsg::Say { team: false, text: "a".into() });
        g.tick += TICK_RATE * 66 / 100 - 1;
        g.message(t, ClientMsg::Say { team: false, text: "b".into() });
        assert_eq!(g.chats.len(), 2, "the second message is inside 0.66 s");
        g.chats.clear();
        let long = said(&mut g, t, false, &"é".repeat(100));
        assert_eq!(long[0].2.len(), 108, "cut to CS's 108 bytes (54 two-byte chars)");
    }

    #[test]
    fn paintball_gives_a_fixed_loadout_kills_in_one_hit_and_sells_nothing() {
        let Some(a) = assets() else { return };
        let mut g = Game::new(Rc::new(a));
        g.addons = addons::PAINTBALL;
        let (t, ct) = (enter(&mut g, "t"), enter(&mut g, "ct"));
        while g.rules.phase != phase::LIVE {
            g.tick();
        }
        let defs = g.a.defs.clone();
        let find = |id: &str| defs.iter().position(|d| d.id == id).unwrap();
        let l = &g.players[&t].actor.loadout;
        for id in ["knife", "glock18", "mp5navy", "hegrenade", "flashbang", "smokegrenade"] {
            assert!(l.owns(find(id)), "T has {id}");
        }
        assert!(!l.owns(find("c4")), "no bomb in paintball");
        let mp5 = find("mp5navy");
        assert_eq!(l.current, mp5, "the MP5 in hand");
        assert_eq!(l.ammo[defs[mp5].ammo_index.unwrap()], defs[mp5].ammo_max);
        assert!(g.players[&ct].actor.loadout.owns(find("usp")));
        // Buying is refused, even in the zone at the start of the round.
        let kevlar = defs.iter().position(|d| d.buy.is_some()).unwrap() as u8;
        let money = g.players[&t].money;
        g.buy(t, kevlar);
        assert_eq!(g.players[&t].money, money);
        assert!(!g.can_buy(&g.players[&t]));
        // One MP5 paintball kills an armored CT.
        let v = &mut g.players.get_mut(&ct).unwrap().actor;
        (v.armor, v.helmet) = (100.0, true);
        let cmd = |id: u8, _, fire: bool| PlayerCmd { weapon: mp5 as u8, ..aim_east(id, 0, t, fire) };
        play(&mut g, 64, |id, s| cmd(id, s, false), &[t, ct], 0.0); // deploy
        let ev = play(&mut g, 64, |id, s| cmd(id, s, true), &[t, ct], 0.0);
        let hits: Vec<_> = ev.iter().filter(|e| matches!(e, GameEvent::Hit { victim, .. } if *victim == ct)).collect();
        assert_eq!(hits.len(), 1, "the first hit kills: {ev:?}");
        assert!(!g.players[&ct].actor.alive);
    }

    #[test]
    fn floor_items_come_back_every_round_and_go_to_who_can_take_them() {
        let Some(mut a) = assets() else { return };
        // fy_ map: no bomb site. Two AKs and an assault suit on the T spawn, an HE on the CT spawn.
        a.world = Box::new(BoxWorld::default().with([-4096.0, -4096.0, -64.0], [4096.0, 4096.0, 0.0]));
        let defs = a.defs.clone();
        let find = |id: &str| defs.iter().position(|d| d.id == id).unwrap();
        let (ak, he) = (find("ak47"), find("hegrenade"));
        let at = |def, armor, x| Armoury { def, armor, ammo: 60, origin: Vec3::new(x, 0.0, 1.0), yaw: 0.0, count: 1 };
        a.armoury = vec![at(ak, 0, 0.0), at(0, 2, 0.0), at(he, 0, 500.0)];
        a.armoury.push(at(ak, 0, 0.0));
        let mut g = Game::new(Rc::new(a));
        assert_eq!(g.items.len(), 4, "on the floor from the start");
        let (t, ct) = (enter(&mut g, "t"), enter(&mut g, "ct"));
        while g.rules.phase != phase::LIVE {
            g.tick();
        }
        g.tick();
        let p = &g.players[&t].actor;
        assert!(p.loadout.owns(ak) && Some(p.loadout.weapons[ak].clip) == defs[ak].combat.clip && p.loadout.reserve(&defs, ak) == 60, "an AK with a magazine and 60 in reserve, as CS's 30/60");
        assert!(p.armor == 100.0 && p.helmet, "the assault suit");
        assert!(!p.loadout.owns(find("c4")), "no bomb without bomb sites");
        let l = &g.players[&ct].actor.loadout;
        assert!(l.owns(he) && l.reserve(&defs, he) == 1, "the CT's HE");
        assert_eq!(g.items.len(), 1, "the second AK stays: the T already has a primary");
        g.apply(Action::StartRound { new_match: false });
        assert_eq!(g.items.len(), 4, "all back at the round start");
        assert!(g.items.iter().all(|it| it.on_ground && it.expires == u32::MAX));
    }

    #[test]
    fn reset_score_addon_zeroes_kills_and_deaths_silently() {
        let Some(a) = assets() else { return };
        let mut g = Game::new(Rc::new(a));
        let t = enter(&mut g, "t");
        let reset = |g: &mut Game, on: bool| {
            g.addons = if on { addons::RESET_SCORE } else { 0 };
            (g.players.get_mut(&t).unwrap().kills, g.players.get_mut(&t).unwrap().deaths) = (7, 3);
            g.tick += TICK_RATE; // past the chat flood wait
            g.chats.clear();
            g.message(t, ClientMsg::Say { team: false, text: " /RS ".into() });
            (g.players[&t].kills, g.players[&t].deaths, g.chats.len())
        };
        assert_eq!(reset(&mut g, false), (7, 3, 1), "without the addon it is just chat");
        assert_eq!(reset(&mut g, true), (0, 0, 1), "reset, and only the info line comes back");
        assert!(matches!(&g.chats[0], (id, ServerMsg::Chat { format: chat::ADVERT, text, .. }) if *id == t && text.contains("reset your score")));
    }

    #[test]
    fn plant_then_defuse_takes_10_seconds_or_5_with_a_kit() {
        for kit in [false, true] {
            let Some((mut g, t, ct)) = bomb_round() else { return };
            g.players.get_mut(&ct).unwrap().actor.defuser = kit;
            let c4 = c4(&g) as u8;
            let hold = |id: u8, b: u8| move |who: u8, _| if who == id { PlayerCmd { buttons: b, pitch: 89.0, yaw: 180.0, weapon: c4, ..Default::default() } } else { PlayerCmd::default() };
            let ev = play(&mut g, 64 * 4 + 32, hold(t, buttons::ATTACK), &[t, ct], 0.0); // deploy, then 3 s
            assert!(ev.contains(&GameEvent::BombPlanted { player: t }) && g.rules.phase == phase::PLANTED);
            assert!(!g.players[&t].actor.loadout.owns(c4 as usize));
            assert_eq!(g.players[&t].kills, 0, "the planter scores only if the Ts win");
            for _ in 0..32 {
                g.tick(); // it falls to the floor
            }
            let bomb = g.bomb.as_ref().unwrap().origin;
            assert!(bomb.z.abs() < 1.0, "{bomb}");
            g.players.get_mut(&ct).unwrap().actor.state.origin = bomb + Vec3::new(20.0, 0.0, 37.0);
            let seconds = if kit { 5.0 } else { 10.0 };
            let ev = play(&mut g, 64, hold(ct, buttons::USE), &[t, ct], 0.0);
            assert!(ev.contains(&GameEvent::Defuse { player: ct, seconds }) && g.players[&ct].actor.frozen);
            // Letting go cancels.
            let ev = play(&mut g, 64, |_, _| PlayerCmd::default(), &[t, ct], 0.0);
            assert!(ev.contains(&GameEvent::Defuse { player: ct, seconds: 0.0 }) && !g.players[&ct].actor.frozen);
            let ticks = (seconds * 64.0) as u32;
            let ev = play(&mut g, ticks - 8, hold(ct, buttons::USE), &[t, ct], 0.0);
            assert!(!ev.contains(&GameEvent::BombDefused { player: ct }), "not before {seconds} s");
            let ev = play(&mut g, 16, hold(ct, buttons::USE), &[t, ct], 0.0);
            assert!(ev.contains(&GameEvent::BombDefused { player: ct }) && ev.contains(&GameEvent::RoundEnd { winner: team::CT, reason: end::BOMB_DEFUSED }), "{ev:?}");
            assert!(g.bomb.is_none() && !g.players[&ct].actor.frozen);
            assert_eq!((g.players[&t].kills, g.players[&ct].kills), (0, 3), "defused: only the defuser scores");
        }
    }

    #[test]
    fn the_planter_scores_when_the_ts_win_before_the_explosion() {
        let Some((mut g, t, ct)) = bomb_round() else { return };
        let c4 = c4(&g);
        g.plant(t, c4);
        assert_eq!(g.players[&t].kills, 0);
        g.players.get_mut(&ct).unwrap().actor.alive = false; // the last CT dies
        g.tick();
        assert!(g.events.contains(&GameEvent::RoundEnd { winner: team::T, reason: end::ELIMINATED }) || g.rules.phase == phase::ROUND_END, "{:?}", g.events);
        assert_eq!(g.players[&t].kills, 3);
    }

    #[test]
    fn the_bomb_explodes_after_45_seconds_and_hurts_everyone_near() {
        let Some((mut g, t, ct)) = bomb_round() else { return };
        let c4 = c4(&g);
        g.plant(t, c4);
        g.players.get_mut(&t).unwrap().actor.state.origin = Vec3::new(-1400.0, 0.0, 37.0); // 1650 from the bomb: inside the 1750 radius, just
        let mut ev = Vec::new();
        for _ in 0..45 * 64 + 2 {
            for (_, m) in g.tick() {
                if let ServerMsg::Snapshot(s) = m {
                    ev.extend(s.events);
                }
            }
        }
        assert!(ev.contains(&GameEvent::RoundEnd { winner: team::T, reason: end::BOMB_EXPLODED }), "{ev:?}");
        assert!(ev.iter().any(|e| matches!(e, GameEvent::Explode { weapon, .. } if *weapon as usize == c4)));
        assert!(!g.players[&ct].actor.alive, "the CT 250 units away dies");
        assert!(g.players[&t].actor.alive && g.players[&t].actor.health < 100.0, "the far terrorist is only hurt");
        assert!(ev.contains(&GameEvent::Kill { killer: ct, victim: ct, weapon: c4 as u8, headshot: false }));
    }

    #[test]
    fn the_shield_replaces_the_primary_stops_bullets_and_drops_alone_on_death() {
        let Some(a) = assets() else { return };
        let mut g = Game::new(Rc::new(a));
        let (t, ct) = (enter(&mut g, "t"), enter(&mut g, "ct"));
        go_live(&mut g);
        let usp = g.a.defs.iter().position(|d| d.id == "usp").unwrap();
        g.players.get_mut(&ct).unwrap().money = 10000;
        assert_eq!(g.buy(t, buy::SHIELD).as_deref(), Some("You cannot buy this item!"));
        assert_eq!(g.buy(ct, buy::SHIELD), None);
        let l = &g.players[&ct].actor.loadout;
        assert!(l.shield && !l.owns(ak() as usize) && g.players[&ct].money == 10000 - SHIELD_PRICE, "the AK-47 is dropped for it");
        assert_eq!(g.buy(ct, buy::SHIELD).as_deref(), Some("You already have one!"));
        let m4 = g.a.defs.iter().position(|d| d.id == "m4a1").unwrap() as u8;
        assert_eq!(g.buy(ct, m4), None);
        assert!(!g.players[&ct].actor.loadout.shield && g.items.iter().any(|it| it.shield), "a bought primary throws the shield away");
        assert_eq!(g.buy(ct, buy::SHIELD), None);

        // The CT raises it facing the terrorist, who fires two shots at its chest.
        let cmd = |id: u8, seq: u32, fire: bool| {
            let c = aim_east(id, seq, t, fire);
            if id == ct { PlayerCmd { weapon: usp as u8, buttons: if seq == 64 { buttons::ATTACK2 } else { 0 }, ..c } } else { c }
        };
        play(&mut g, 96, |id, s| cmd(id, s, false), &[t, ct], 0.0);
        assert!(g.players[&ct].actor.loadout.shield_up);
        let events = play(&mut g, 13, |id, s| cmd(id, s, true), &[t, ct], 0.0);
        let hits: Vec<i8> = events.iter().filter_map(|e| if let GameEvent::Hit { victim, group, .. } = e { (*victim == ct).then_some(*group) } else { None }).collect();
        assert!(!hits.is_empty() && hits.iter().all(|&h| h as i32 == group::SHIELD), "{hits:?}");
        assert_eq!(g.players[&ct].actor.health, 100.0);

        g.players.get_mut(&ct).unwrap().actor.damage(f32::INFINITY);
        g.kill(ct, t, 0, 0, false, 0);
        let shields = g.items.iter().filter(|it| it.shield).count();
        assert!(shields == 2 && !g.items.iter().any(|it| !it.shield && it.def == usp), "only the shield drops");
    }

    #[test]
    fn buying_follows_cs() {
        let Some(a) = assets() else { return };
        let mut g = Game::new(Rc::new(a));
        let (t, ct) = (enter(&mut g, "t"), enter(&mut g, "ct"));
        while g.rules.phase != phase::FREEZE {
            g.tick();
        }
        let def = |id: &str| g.a.defs.iter().position(|d| d.id == id).unwrap() as u8;
        let (ak, m4, glock) = (def("ak47"), def("m4a1"), def("glock18"));
        let notice = |g: &mut Game, id, item| match g.message(id, ClientMsg::Buy { item }) {
            Some(ServerMsg::Notice { text }) => text,
            None => String::new(),
            m => panic!("{m:?}"),
        };
        assert_eq!(notice(&mut g, t, ak), "You have insufficient funds!");
        g.players.get_mut(&t).unwrap().money = 16000;
        assert_eq!(notice(&mut g, t, ak), "");
        let p = &g.players[&t];
        let ak_ammo = g.a.defs[ak as usize].ammo_index.unwrap();
        assert!(p.actor.loadout.owns(ak as usize) && p.money == 13500);
        assert_eq!((p.actor.loadout.weapons[ak as usize].clip, p.actor.loadout.ammo[ak_ammo]), (30, 0), "full magazine, no spare ammo");
        assert_eq!(notice(&mut g, t, ak), "You already own that weapon.");
        assert!(notice(&mut g, t, m4).contains("not available for your team"));
        assert_eq!(notice(&mut g, t, glock), "You already own that weapon.");
        // Ammo: one pack, then fill up (90 max, 30 a pack at $80).
        assert_eq!(notice(&mut g, t, buy::PRIMARY_AMMO), "");
        assert_eq!((g.players[&t].actor.loadout.ammo[ak_ammo], g.players[&t].money), (30, 13420));
        assert_eq!(notice(&mut g, t, buy::PRIMARY_AMMO_FULL), "");
        assert_eq!((g.players[&t].actor.loadout.ammo[ak_ammo], g.players[&t].money), (90, 13260));
        assert!(g.events.contains(&GameEvent::Item { player: t, sound: item_sound::WEAPON }) && g.events.contains(&GameEvent::Item { player: t, sound: item_sound::AMMO }));
        let n = g.events.len();
        assert_eq!(notice(&mut g, t, buy::PRIMARY_AMMO), "", "full: silently nothing");
        assert_eq!(g.events.len(), n, "and no sound");
        // Armor: kevlar, then the helmet alone costs 350.
        assert_eq!(notice(&mut g, t, buy::VEST), "");
        assert_eq!(notice(&mut g, t, buy::VEST), "You already have kevlar!");
        assert_eq!(notice(&mut g, t, buy::VESTHELM), "");
        assert_eq!(notice(&mut g, t, buy::VESTHELM), "You already have kevlar and a helmet!");
        let p = &g.players[&t];
        assert_eq!((p.actor.armor, p.actor.helmet, p.money), (100.0, true, 13260 - 650 - 350));
        assert_eq!(notice(&mut g, t, buy::DEFUSER), "You cannot buy this item!");
        assert_eq!(notice(&mut g, ct, buy::DEFUSER), "");
        assert!(g.players[&ct].actor.defuser && g.players[&ct].money == 600);
        // Outside the buy zone nothing happens; after the buy time CS says so.
        g.players.get_mut(&ct).unwrap().actor.state.origin.x = 2000.0;
        assert_eq!(notice(&mut g, ct, glock), "");
        assert!(!g.players[&ct].actor.loadout.owns(glock as usize));
        go_live(&mut g);
        g.players.get_mut(&t).unwrap().actor.state.origin = Vec3::new(0.0, 0.0, 37.0);
        while g.rules.buy_time(g.tick) {
            g.tick();
        }
        assert!(notice(&mut g, t, buy::NVG).starts_with("90 seconds have passed."));
    }

    #[test]
    fn weapons_drop_fly_land_and_get_picked_up() {
        let Some(a) = assets() else { return };
        let mut g = Game::new(Rc::new(a));
        let (t, ct) = (enter(&mut g, "t"), enter(&mut g, "ct"));
        go_live(&mut g);
        let def = |g: &Game, id: &str| g.a.defs.iter().position(|d| d.id == id).unwrap();
        let (ak, famas) = (def(&g, "ak47"), def(&g, "famas"));
        let ak_ammo = g.a.defs[ak].ammo_index.unwrap();
        // Buying over the gun in hand drops it and puts the new one in hand.
        g.players.get_mut(&ct).unwrap().money = 16000;
        assert_eq!(g.message(ct, ClientMsg::Buy { item: famas as u8 }), None);
        let l = &g.players[&ct].actor.loadout;
        assert!(l.current == famas && !l.owns(ak) && g.items.len() == 1, "famas in hand, the AK thrown");
        // G throws the gun forward; the spare ammo stays with the player.
        g.message(t, ClientMsg::Drop);
        let p = &g.players[&t];
        assert!(!p.actor.loadout.owns(ak) && p.actor.loadout.current == def(&g, "glock18") && p.actor.loadout.ammo[ak_ammo] == 90);
        let start = g.items[1].origin;
        for _ in 0..64 {
            g.tick();
        }
        let it = &g.items[1];
        assert!(it.on_ground && it.origin.z < 1.0 && it.origin.x > start.x + 50.0, "flew forward and landed: {:?}", it.origin);
        // The knife can't be dropped.
        g.players.get_mut(&t).unwrap().actor.loadout.current = def(&g, "knife");
        g.message(t, ClientMsg::Drop);
        assert!(g.players[&t].actor.loadout.owns(def(&g, "knife")) && g.items.len() == 2);
        // A player with a free primary slot standing on it takes it, magazine and all.
        let at = g.items[1].origin + Vec3::Z * 36.0;
        g.players.get_mut(&t).unwrap().actor.state.origin = at;
        g.tick();
        assert!(g.players[&t].actor.loadout.owns(ak) && g.items.len() == 1 && g.players[&t].actor.loadout.weapons[ak].clip == 30);
        // ... but not with that slot full: the CT holds a famas.
        let at = g.items[0].origin + Vec3::Z * 36.0;
        g.players.get_mut(&ct).unwrap().actor.state.origin = at;
        g.tick();
        assert_eq!(g.items.len(), 1);
        // Dying drops the best gun with its ammo; the body keeps the view it died with.
        let yaw = g.players[&t].last_cmd.yaw;
        g.players.get_mut(&t).unwrap().actor.damage(f32::INFINITY);
        g.kill(t, ct, famas as u8, 2, false, 0);
        let it = g.items.iter().rev().find(|it| it.def == ak).unwrap(); // (the terrorist's bomb drops too)
        assert!(it.ammo == 90 && g.players[&t].actor.loadout.ammo[ak_ammo] == 0);
        let seq = g.players[&t].last_queued + 1;
        g.message(t, ClientMsg::Input { view_tick: g.tick as f64, first_seq: seq, cmds: vec![PlayerCmd { yaw: yaw + 90.0, ..Default::default() }] });
        g.tick();
        assert_eq!(g.players[&t].last_cmd.yaw, yaw, "a spectating dead player doesn't turn its body");
        // A new round clears the map.
        while g.rules.phase != phase::FREEZE {
            g.tick();
        }
        assert!(g.items.is_empty());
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
        let t1 = enter(&mut g, "t1");
        enter(&mut g, "ct");
        let t2 = enter(&mut g, "t2");
        go_live(&mut g);
        assert_eq!(g.players[&t2].team, team::T);
        // t2 spawns 100 units north of t1; t1 looks north at it.
        let cmd = |id: u8, _| PlayerCmd { yaw: 90.0, buttons: if id == t1 { buttons::ATTACK } else { 0 }, weapon: ak(), ..Default::default() };
        play(&mut g, 64, |_, _| PlayerCmd { yaw: 90.0, weapon: ak(), ..Default::default() }, &[t1, t2], 0.0);
        let ev = play(&mut g, 64, cmd, &[t1, t2], 0.0);
        assert!(ev.iter().any(|e| matches!(e, GameEvent::Shot { .. })));
        assert!(!ev.iter().any(|e| matches!(e, GameEvent::Hit { .. })));
        assert_eq!(g.players[&t2].actor.health, 100.0);
    }

    #[test]
    fn command_flood_cannot_speed_up_movement() {
        let Some(a) = assets() else { return };
        let mut g = Game::new(Rc::new(a));
        let id = enter(&mut g, "speedy");
        // 64 commands per tick for one second of server time.
        let run = PlayerCmd { forward: 1.0, weapon: ak(), ..Default::default() };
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
        let a_id = enter(&mut g, "a");
        let b_id = enter(&mut g, "b");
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
