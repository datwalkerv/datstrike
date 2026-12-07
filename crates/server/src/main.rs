//! DatStrike game server: WebSocket transport around the authoritative `Game`.
//!
//! Usage: `server [--assets DIR] [--map NAME] [--bind ADDR]` (env `PORT` overrides the port).
//! `DIR` holds the baked `<map>.pak` and `common.pak` (the Docker image puts them in /srv/datstrike).

mod game;
mod rooms;
mod rules;

use formats::{bsp::Bsp, mdl::Mdl, pak::Pak};
use futures_util::{SinkExt, StreamExt};
use game::Assets;
use rooms::Rooms;
use glam::Vec3;
use sim::pmove::TICK_RATE;
use sim::protocol::{fnv64, team, ClientMsg, ServerMsg, MAX_CLIENT_MESSAGE, VERSION};
use sim::trace::BspWorld;
use sim::weapons::WeaponDefs;
use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::Message;

const WEAPONS_JSON: &str = include_str!("../../../data/weapons.json");
/// Messages queued for one client before it is considered too slow and dropped.
const OUTBOX: usize = 256;
/// Connections must say hello within this time.
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);

fn load_assets(dir: &Path, map: &str) -> Result<Assets, String> {
    let read = |f: &str| std::fs::read(dir.join(f)).map_err(|e| format!("{}: {e}", dir.join(f).display()));
    let map_raw = read(&format!("{map}.pak"))?;
    let common_raw = read("common.pak")?;
    let map_pak = Pak::parse(&map_raw).map_err(|e| e.to_string())?;
    let bsp_bytes = map_pak.require("map.bsp").map_err(|e| e.to_string())?;
    let bsp = Bsp::parse(bsp_bytes).map_err(|e| e.to_string())?;
    let common = Pak::parse(&common_raw).map_err(|e| e.to_string())?;
    let mut models = Vec::new();
    for m in sim::player::PLAYER_MODELS {
        let raw = common.require(&format!("mdl/{m}")).map_err(|e| e.to_string())?;
        models.push(Mdl::parse(raw).map_err(|e| format!("{m}: {e}"))?);
    }
    let spawns_of = |class: &str| -> Vec<Vec3> { bsp.entities.iter().filter(|e| e.classname() == class).filter_map(|e| e.origin().map(Vec3::from)).collect() };
    let spawns = [spawns_of("info_player_deathmatch"), spawns_of("info_player_start")];
    if spawns.iter().any(|s| s.is_empty()) {
        return Err(format!("{map}: needs both T (info_player_deathmatch) and CT (info_player_start) spawns"));
    }
    let buyzones = buyzones(&bsp, &spawns);
    let defs = WeaponDefs::from_json(WEAPONS_JSON)?;
    Ok(Assets {
        world: Box::new(BspWorld::new(&bsp)),
        defs: defs.weapons,
        ammo: defs.ammo,
        models,
        spawns,
        buyzones,
        map_hash: fnv64(bsp_bytes),
        weapons_hash: fnv64(WEAPONS_JSON.as_bytes()),
    })
}

/// CS `func_buyzone` brushes as (team, mins, maxs); the entity's `team` 1/2 is T/CT, 0 both
/// (`team::AUTO`). A map without any gets CS's fallback: 200 units around each spawn.
fn buyzones(bsp: &Bsp, spawns: &[Vec<Vec3>; 2]) -> Vec<(u8, Vec3, Vec3)> {
    let zones: Vec<_> = bsp
        .entities
        .iter()
        .filter(|e| e.classname() == "func_buyzone")
        .filter_map(|e| {
            let m = bsp.models.get(e.get("model")?.strip_prefix('*')?.parse::<usize>().ok()?)?;
            let t = match e.get("team").and_then(|t| t.parse::<u8>().ok()) {
                Some(1) => team::T,
                Some(2) => team::CT,
                _ => team::AUTO,
            };
            Some((t, Vec3::from(m.mins), Vec3::from(m.maxs)))
        })
        .collect();
    if !zones.is_empty() {
        return zones;
    }
    let r = Vec3::splat(200.0);
    (0..2).flat_map(|t| spawns[t].iter().map(move |&o| (t as u8, o - r, o + r))).collect()
}

enum Net {
    Open(u32, mpsc::Sender<Vec<u8>>),
    Data(u32, Vec<u8>),
    Closed(u32),
}

async fn connection(stream: TcpStream, conn: u32, tx: mpsc::UnboundedSender<Net>) {
    let _ = stream.set_nodelay(true);
    let cfg = WebSocketConfig::default().max_message_size(Some(MAX_CLIENT_MESSAGE)).max_frame_size(Some(MAX_CLIENT_MESSAGE));
    let Ok(ws) = tokio_tungstenite::accept_async_with_config(stream, Some(cfg)).await else { return };
    let (mut sink, mut source) = ws.split();
    let (out_tx, mut out_rx) = mpsc::channel::<Vec<u8>>(OUTBOX);
    if tx.send(Net::Open(conn, out_tx)).is_err() {
        return;
    }
    // Writer ends when the game drops our sender (kick) or the socket fails.
    let writer = tokio::spawn(async move {
        while let Some(b) = out_rx.recv().await {
            if sink.send(Message::Binary(b.into())).await.is_err() {
                break;
            }
        }
        let _ = sink.close().await;
    });
    while let Some(Ok(msg)) = source.next().await {
        match msg {
            Message::Binary(b) => {
                if tx.send(Net::Data(conn, b.to_vec())).is_err() {
                    break;
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }
    let _ = tx.send(Net::Closed(conn));
    writer.abort();
}

struct Conn {
    out: mpsc::Sender<Vec<u8>>,
    /// (room code, player id) once joined.
    player: Option<(String, u8)>,
    opened: Instant,
}

/// Tick-duration statistics, printed periodically (the server's main performance metric).
#[derive(Default)]
struct TickStats(Vec<f64>);

impl TickStats {
    fn report(&mut self, (rooms, players): (usize, usize)) {
        if self.0.is_empty() {
            return;
        }
        self.0.sort_by(f64::total_cmp);
        let q = |p: f64| self.0[((self.0.len() - 1) as f64 * p) as usize];
        println!("ticks {}  rooms {rooms}  players {players}  tick ms p50 {:.3} p99 {:.3} max {:.3} (budget {:.1})", self.0.len(), q(0.5), q(0.99), q(1.0), 1000.0 / TICK_RATE as f64);
        self.0.clear();
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let mut assets_dir = "assets/baked".to_string();
    let mut map = "de_dust2".to_string();
    // Dual-stack: accepts IPv6 (`localhost` may resolve to ::1; Fly's private network) and IPv4.
    let mut bind = "[::]:27015".to_string();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut val = || args.next().unwrap_or_else(|| exit(&format!("{a} needs a value")));
        match a.as_str() {
            "--assets" => assets_dir = val(),
            "--map" => map = val(),
            "--bind" => bind = val(),
            _ => exit(&format!("unknown argument {a}; usage: server [--assets DIR] [--map NAME] [--bind ADDR]")),
        }
    }
    if let Ok(port) = std::env::var("PORT") {
        bind = format!("{}:{port}", bind.rsplit_once(':').map_or("[::]", |(h, _)| h));
    }
    let assets = load_assets(Path::new(&assets_dir), &map).unwrap_or_else(|e| exit(&e));
    println!("map {map} (hash {:016x}), {} T / {} CT spawns, {} buy zones, weapons hash {:016x}", assets.map_hash, assets.spawns[team::T as usize].len(), assets.spawns[team::CT as usize].len(), assets.buyzones.len(), assets.weapons_hash);
    let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64);
    let mut rooms = Rooms::new(assets, &map, seed);

    let listener = TcpListener::bind(&bind).await.unwrap_or_else(|e| exit(&format!("bind {bind}: {e}")));
    println!("listening on ws://{bind}");
    let (tx, mut rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut next = 0u32;
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    next = next.wrapping_add(1);
                    tokio::spawn(connection(stream, next, tx.clone()));
                }
                Err(e) => eprintln!("accept: {e}"),
            }
        }
    });

    let mut conns: HashMap<u32, Conn> = HashMap::new();
    let mut by_player: HashMap<(String, u8), u32> = HashMap::new();
    let mut interval = tokio::time::interval(Duration::from_secs_f64(1.0 / TICK_RATE as f64));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Burst);
    let mut stats = TickStats::default();
    let mut last_report = Instant::now();
    loop {
        interval.tick().await;
        let t0 = Instant::now();
        let mut drop_conns = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            match ev {
                Net::Open(c, out) => {
                    conns.insert(c, Conn { out, player: None, opened: Instant::now() });
                }
                Net::Closed(c) => drop_conns.push(c),
                Net::Data(c, bytes) => {
                    let Some(conn) = conns.get_mut(&c) else { continue };
                    let msg = match ClientMsg::decode(&bytes) {
                        Ok(m) => m,
                        Err(e) => {
                            println!("conn {c}: dropped, bad message: {e}");
                            drop_conns.push(c);
                            continue;
                        }
                    };
                    match &conn.player {
                        None if matches!(msg, ClientMsg::ListRooms { .. }) => {
                            let ClientMsg::ListRooms { version } = msg else { unreachable!() };
                            let reply = if version == VERSION { rooms.list() } else { ServerMsg::Reject { reason: format!("protocol version {version}, server runs {VERSION}") } };
                            let _ = conn.out.try_send(reply.encode());
                            drop_conns.push(c);
                        }
                        None => match rooms.join(&msg) {
                            Ok((room, id, welcome)) => {
                                println!("conn {c}: joined room {room} as player {id}");
                                by_player.insert((room.clone(), id), c);
                                conn.player = Some((room, id));
                                let _ = conn.out.try_send(welcome.encode());
                            }
                            Err(reason) => {
                                println!("conn {c}: rejected: {reason}");
                                let _ = conn.out.try_send(ServerMsg::Reject { reason }.encode());
                                drop_conns.push(c);
                            }
                        },
                        Some((room, id)) => {
                            if let Some(reply) = rooms.message(room, *id, msg) {
                                let _ = conn.out.try_send(reply.encode());
                            }
                        }
                    }
                }
            }
        }

        rooms.tick(|room, id, msg| {
            let Some(&c) = by_player.get(&(room.to_string(), id)) else { return };
            let Some(conn) = conns.get(&c) else { return };
            match conn.out.try_send(msg.encode()) {
                Ok(()) => {}
                Err(mpsc::error::TrySendError::Full(_)) => {
                    println!("conn {c}: dropped, not keeping up");
                    drop_conns.push(c);
                }
                Err(mpsc::error::TrySendError::Closed(_)) => drop_conns.push(c),
            }
        });
        drop_conns.extend(conns.iter().filter(|(_, k)| k.player.is_none() && k.opened.elapsed() > HELLO_TIMEOUT).map(|(c, _)| *c));
        for c in drop_conns {
            match conns.remove(&c) {
                Some(Conn { player: Some((room, id)), .. }) => {
                    rooms.leave(&room, id);
                    by_player.remove(&(room.clone(), id));
                    println!("conn {c}: player {id} left room {room}");
                }
                Some(_) => println!("conn {c}: closed before joining"),
                None => {}
            }
        }

        stats.0.push(t0.elapsed().as_secs_f64() * 1000.0);
        if last_report.elapsed() >= Duration::from_secs(30) {
            stats.report(rooms.counts());
            last_report = Instant::now();
        }
    }
}

fn exit(msg: &str) -> ! {
    eprintln!("server: {msg}");
    std::process::exit(1);
}
