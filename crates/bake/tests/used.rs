//! `used_files` against the real, gitignored assets: everything the game plays is found, and
//! nothing it never uses is shipped.

use formats::pak::Pak;
use std::path::{Path, PathBuf};

fn walk(dir: &Path, exts: &[&str], out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk(&p, exts, out);
        } else if p.extension().and_then(|e| e.to_str()).is_some_and(|e| exts.contains(&e)) {
            out.push(p);
        }
    }
}

#[test]
fn common_pak_has_exactly_what_the_game_uses() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    let mut paths = Vec::new();
    walk(&root, &["mdl", "wav"], &mut paths);
    if paths.is_empty() {
        eprintln!("SKIP: no assets under {}", root.display());
        return;
    }
    let files: Vec<bake::SourceFile> = paths.iter().map(|p| (p.display().to_string(), std::fs::read(p).unwrap())).collect();
    let defs = sim::weapons::WeaponDefs::from_json(include_str!("../../../data/weapons.json")).unwrap().weapons;
    let mut used = bake::used_files(&files, &defs).unwrap();
    let mut extra = Vec::new();
    walk(&root, &["spr", "wad"], &mut extra);
    used.extend(bake::effect_files(extra.iter().map(|p| (p.display().to_string(), std::fs::read(p).unwrap())).collect()));
    let (raw, _) = bake::common::build(&used).unwrap();
    let pak = Pak::parse(&raw).unwrap();
    for d in &defs {
        for m in [&d.view_model, &d.player_model] {
            let mdl = formats::mdl::Mdl::parse(pak.get(&format!("mdl/{}", m.to_lowercase())).unwrap()).unwrap();
            for s in mdl.sound_events() {
                assert!(pak.get(&format!("snd/{}", s.to_lowercase())).is_some(), "{m} event sound {s}");
            }
        }
        for s in d.sounds.fire.iter().chain(&d.sounds.empty).chain(&d.mode(true).sounds.fire).chain(&d.mode(true).sounds.hit) {
            assert!(pak.get(&format!("snd/{s}")).is_some(), "{s}");
        }
        for s in d.grenade.iter().flat_map(|g| g.bounce.iter().chain(&g.explode).chain(&g.debris)) {
            assert!(pak.get(&format!("snd/{s}")).is_some(), "grenade sound {s}");
        }
    }
    for n in ["snd/player/pl_step1.wav", "snd/player/die1.wav", "snd/player/headshot1.wav", "mdl/gign.mdl", "spr/wall_puff1.spr", "spr/fexplo.spr", "spr/gas_puff_01.spr", "snd/radio/ct_fireinhole.wav", "dcl/{shot1", "dcl/{scorch1", "dcl/{scorch2"] {
        assert!(pak.get(n).is_some(), "{n}");
    }
    for n in ["mdl/w_c4.mdl", "mdl/w_backpack.mdl", "snd/weapons/c4_beep5.wav", "snd/weapons/c4_explode1.wav", "spr/ledglow.spr", "spr/zerogxplode.spr", "mdl/w_shield.mdl", "mdl/v_shield_usp.mdl", "mdl/p_shield_knife.mdl", "snd/weapons/ric_metal-2.wav", "snd/misc/talk.wav", "mdl/parachute.mdl"] {
        assert!(pak.get(n).is_some(), "{n}");
    }
    assert!(pak.get("spr/wall_puff2.spr").is_none(), "unused sprites stay out");
    eprintln!("common pak {} KiB, {} entries (of {} files)", raw.len() / 1024, pak.entries.len(), files.len());
}
