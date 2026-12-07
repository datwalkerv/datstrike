//! Movement and collision against the real de_dust2 clip hulls.

use formats::bsp::Bsp;
use glam::Vec3;
use sim::pmove::{buttons, pmove, MoveVars, PlayerState, UserCmd, TICK_DT};
use sim::trace::{BspWorld, Collide, Hull};

fn load() -> Option<(Bsp, BspWorld)> {
    let p = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/maps/dust2/de_dust2.bsp");
    let Ok(d) = std::fs::read(p) else {
        eprintln!("SKIP: {p} not present");
        return None;
    };
    let bsp = Bsp::parse(&d).unwrap();
    let w = BspWorld::new(&bsp);
    Some((bsp, w))
}

fn spawns(bsp: &Bsp) -> Vec<Vec3> {
    bsp.entities
        .iter()
        .filter(|e| matches!(e.classname(), "info_player_start" | "info_player_deathmatch"))
        .filter_map(|e| e.origin().map(Vec3::from))
        .collect()
}

#[test]
fn traces_hit_floor_and_walls() {
    let Some((bsp, w)) = load() else { return };
    let s = spawns(&bsp)[0];
    let down = w.trace(s, s - Vec3::Z * 1000.0, Hull::Stand);
    assert!(down.fraction < 1.0 && down.normal.z > 0.7, "floor below spawn: {down:?}");
    assert!(!down.start_solid);
    // A long horizontal trace inside a map always hits a wall.
    let side = w.trace(s, s + Vec3::X * 10000.0, Hull::Stand);
    assert!(side.fraction < 1.0);
    assert!(!w.solid_at(side.end, Hull::Stand), "trace end must be outside solid");
    assert!(w.solid_at(s - Vec3::Z * 500.0, Hull::Stand), "deep under the map is solid");
}

#[test]
fn every_spawn_lands_cleanly() {
    let Some((bsp, w)) = load() else { return };
    let all = spawns(&bsp);
    assert_eq!(all.len(), 40);
    for s in all {
        let mut p = PlayerState::spawn(&w, s);
        assert!(!w.solid_at(p.origin, Hull::Stand), "spawn {s} stuck");
        for _ in 0..64 {
            pmove(&w, &MoveVars::default(), &mut p, &UserCmd::default(), TICK_DT);
        }
        assert!(p.on_ground, "spawn {s} not on ground after 1s: {:?}", p.origin);
        assert!((s.z - p.origin.z).abs() < 40.0, "spawn {s} fell {}", s.z - p.origin.z);
    }
}

/// Random inputs for 30 s from every spawn: never embedded in solid, never out of the map.
#[test]
fn drunk_walk_stays_in_map() {
    let Some((bsp, w)) = load() else { return };
    let floor_z = bsp.models[0].mins[2];
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut rnd = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for s in spawns(&bsp) {
        let mut p = PlayerState::spawn(&w, s);
        let mut cmd = UserCmd::default();
        for tick in 0..64 * 30 {
            if tick % 16 == 0 {
                let r = rnd();
                cmd = UserCmd {
                    forward: [-1.0, 0.0, 1.0, 1.0][(r & 3) as usize],
                    side: [-1.0, 0.0, 1.0, 0.0][((r >> 2) & 3) as usize],
                    yaw: (r >> 8) as f32 % 360.0,
                    pitch: 0.0,
                    buttons: ((r >> 20) as u8) & (buttons::JUMP | buttons::DUCK | buttons::WALK),
                };
            }
            let before = p;
            pmove(&w, &MoveVars::default(), &mut p, &cmd, TICK_DT);
            assert!(!w.solid_at(p.origin, p.hull()), "embedded in solid at tick {tick} from {s}:\n before {before:?}\n cmd {cmd:?}\n after {p:?}");
            assert!(p.origin.z > floor_z, "fell out of the map at tick {tick} from {s}: {p:?}");
        }
    }
}

/// Bullets into the sky stop in the void behind it, next to a sky leaf (the client skips holes there);
/// bullets into a wall do not.
#[test]
fn shots_into_the_sky_end_next_to_sky() {
    use formats::bsp::contents::SKY;
    let Some((_bsp, w)) = load() else { return };
    let s = Vec3::new(544.0, 2240.0, -8.0); // outdoor spawn (most spawns are under a roof)
    let near_sky = |dir: Vec3| {
        let t = w.trace(s, s + dir * 8192.0, Hull::Point);
        assert!(t.fraction < 1.0);
        w.contents(t.end - dir) == SKY || w.contents(t.end + dir) == SKY
    };
    assert!(near_sky(Vec3::Z), "straight up is sky");
    let roof = Vec3::new(448.0, 2464.0, -32.0);
    let t = w.trace(roof, roof + Vec3::Z * 8192.0, Hull::Point);
    assert!(w.contents(t.end - Vec3::Z) != SKY && w.contents(t.end + Vec3::Z) != SKY, "a roof is not sky");
    assert!(!near_sky(Vec3::NEG_Z), "the floor is not sky");
    assert!(!near_sky(Vec3::X) || !near_sky(Vec3::NEG_X), "some wall is not sky");
}

/// Holding fire with the C4 in each dust2 bomb site: kneels, stays put, and plants in 3 s.
#[test]
fn plants_in_both_bomb_sites_kneeling() {
    use sim::combat::WeaponEvent;
    use sim::player::{buttons as cmd_buttons, run_cmd, Actor, PlayerCmd};
    let Some((_, w)) = load() else { return };
    let defs = sim::weapons::WeaponDefs::from_json(include_str!("../../../data/weapons.json")).unwrap().weapons;
    let c4 = defs.iter().position(|d| d.id == "c4").unwrap();
    assert_eq!(w.bomb_zones.len(), 2);
    for &(lo, hi) in &w.bomb_zones {
        // Stand on the floor under the zone's centre.
        let top = Vec3::new((lo.x + hi.x) / 2.0, (lo.y + hi.y) / 2.0, hi.z - 40.0);
        let floor = w.trace(top, top - Vec3::Z * 1000.0, Hull::Stand);
        let mut a = Actor::spawn(&w, floor.end, &defs);
        a.loadout.give(&defs, c4);
        a.loadout.ammo[defs[c4].ammo_index.unwrap()] = 1;
        let mut ev = Vec::new();
        let start = a.state.origin;
        let mut seq = 1;
        let mut drive = |a: &mut Actor, ev: &mut Vec<WeaponEvent>, ticks: u32, buttons: u8| {
            for _ in 0..ticks {
                let cmd = PlayerCmd { forward: 1.0, buttons, weapon: c4 as u8, ..Default::default() };
                run_cmd(&w, &defs, a, &cmd, seq, ev);
                seq += 1;
            }
        };
        drive(&mut a, &mut ev, 64, 0); // settle and draw the C4 (walking forward)
        ev.clear();
        let at = a.state.origin;
        drive(&mut a, &mut ev, 64, cmd_buttons::ATTACK);
        assert!(a.state.ducked, "kneels while arming at {start}");
        assert!(a.state.origin.truncate().distance(at.truncate()) < 1.0, "stays put while arming");
        drive(&mut a, &mut ev, 160, cmd_buttons::ATTACK);
        assert!(ev.iter().any(|e| matches!(e, WeaponEvent::Plant { .. })), "planted at {start}: {ev:?}");
    }
}
