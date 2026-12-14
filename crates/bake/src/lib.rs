//! Asset baking over an in-memory file set: the map pak (`pak::build`) and the common pak with
//! exactly the models and sounds the game uses (`used_files` + `common::build`).

pub mod common;
pub mod pak;

use formats::mdl::Mdl;
use sim::weapons::WeaponDef;

/// A source file: its path (`/` or `\` separated) and its bytes.
pub type SourceFile = (String, Vec<u8>);

/// Lowercased last path component, accepting both separators.
pub fn basename(p: &str) -> String {
    p.rsplit(['/', '\\']).next().unwrap_or(p).to_lowercase()
}

/// Lowercased path components.
fn components(p: &str) -> Vec<String> {
    p.split(['/', '\\']).filter(|c| !c.is_empty()).map(str::to_lowercase).collect()
}

/// Path below the last `sound/` (or `sounds/`) folder, lowercased: `weapons/ak47-1.wav`.
pub fn sound_path(p: &str) -> Option<String> {
    let c = components(p);
    let i = c.iter().rposition(|x| x == "sound" || x == "sounds")?;
    (i + 1 < c.len()).then(|| c[i + 1..].join("/"))
}

/// Sounds the client plays by numbered name (`player/pl_step{n}.wav`, see `crates/client`): every
/// sound whose path starts with one of these prefixes is shipped.
pub const SOUND_PREFIXES: [&str; 19] = [
    // Footsteps and knife hits per surface material (`client::materials`).
    "player/pl_step", "player/pl_metal", "player/pl_dirt", "player/pl_duct", "player/pl_grate", "player/pl_tile", "player/pl_slosh", "player/pl_snow", "debris/wood", "debris/glass",
    "player/pl_fallpain", "player/die", "player/headshot", "player/bhit_flesh-", "radio/", "items/", "misc/pb", "datstrike/", "round_end/"];

/// The files the game uses, picked from `files` (sorted; first wins on duplicate names):
/// the player models, every weapon's view, player and world model, the sounds matching [`SOUND_PREFIXES`],
/// the weapons' sounds and the sounds the included models' animation events play.
/// Fails, naming everything missing, if any is absent.
/// The shot effect files among `files`: `decals.wad` and the `EFFECT_SPRITES`.
pub fn effect_files(files: Vec<SourceFile>) -> Vec<SourceFile> {
    files
        .into_iter()
        .filter(|(p, _)| {
            let n = basename(p);
            n == "decals.wad" || sim::weapons::EFFECT_SPRITES.contains(&n.as_str())
        })
        .collect()
}

pub fn used_files(files: &[SourceFile], weapons: &[WeaponDef]) -> Result<Vec<SourceFile>, String> {
    let mut sorted: Vec<&SourceFile> = files.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    let mut model_names: Vec<String> = sim::player::PLAYER_MODELS.iter().map(|s| s.to_string()).collect();
    // The dropped tactical shield, CS HitShield's ricochets and the chat line sound (CHudSayText).
    model_names.push(sim::weapons::SHIELD_WORLD_MODEL.to_string());
    model_names.push(sim::player::PARACHUTE_MODEL.to_string()); // the parachute addon's canopy
    // A map's floor armor (armoury_entity).
    model_names.extend([sim::weapons::KEVLAR_WORLD_MODEL, sim::weapons::SUIT_WORLD_MODEL].map(String::from));
    let mut sounds: Vec<String> = vec!["weapons/ric_metal-1.wav".into(), "weapons/ric_metal-2.wav".into(), "misc/talk.wav".into()];
    for w in weapons {
        model_names.extend([w.view_model.to_lowercase(), w.player_model.to_lowercase()]);
        model_names.extend(w.world_model.as_ref().map(|m| m.to_lowercase())); // dropped guns
        model_names.extend(w.bomb.as_ref().map(|b| b.planted_model.to_lowercase())); // the planted C4
        model_names.extend(w.shield.iter().flat_map(|s| [s.view_model.to_lowercase(), s.player_model.to_lowercase()])); // held with the shield
        if let Some(pb) = &w.paintball {
            model_names.extend([&pb.view_model, &pb.player_model].into_iter().chain(&pb.view_model_ct).chain(&pb.world_model).map(|m| m.to_lowercase()));
            sounds.extend(pb.fire.iter().map(|p| p.to_lowercase()));
        }
        for s in [w.sounds.clone(), w.mode(true).sounds.clone()] {
            sounds.extend(s.fire.iter().chain(&s.hit).chain(&s.hit_wall).chain(&s.empty).map(|p| p.replace('\\', "/").to_lowercase()));
        }
        if let Some(g) = &w.grenade {
            sounds.extend(g.bounce.iter().chain(&g.explode).chain(&g.debris).map(|p| p.to_lowercase()));
        }
        if let Some(b) = &w.bomb {
            sounds.extend([&b.plant, &b.disarm, &b.disarmed, &b.explode].into_iter().chain(&b.beeps).chain(&b.debris).map(|p| p.to_lowercase()));
        }
    }
    model_names.sort();
    model_names.dedup();

    let mut out = Vec::new();
    let mut missing = Vec::new();
    for m in &model_names {
        match sorted.iter().find(|(p, _)| basename(p) == *m) {
            Some(f) => {
                let mdl = Mdl::parse(&f.1).map_err(|e| format!("{}: {e}", f.0))?;
                sounds.extend(mdl.sound_events().iter().map(|p| p.replace('\\', "/").to_lowercase()));
                out.push((*f).clone());
            }
            None => missing.push(format!("model {m}")),
        }
    }
    sounds.sort();
    sounds.dedup();
    for s in &sounds {
        match sorted.iter().find(|(p, _)| sound_path(p).as_deref() == Some(s)) {
            Some(f) => out.push((*f).clone()),
            None => missing.push(format!("sound {s}")),
        }
    }
    for f in &sorted {
        let in_dir = sound_path(&f.0).is_some_and(|s| SOUND_PREFIXES.iter().any(|p| s.starts_with(p)) && !sounds.contains(&s));
        if in_dir && (basename(&f.0).ends_with(".wav") || basename(&f.0).ends_with(".mp3")) {
            out.push((*f).clone());
        }
    }
    // The surface material list; without it every surface is concrete, as in CS.
    out.extend(sorted.iter().find(|(p, _)| sound_path(p).as_deref() == Some("materials.txt")).map(|f| (*f).clone()));
    if !missing.is_empty() {
        return Err(format!("missing {}", missing.join(", ")));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sound_paths() {
        assert_eq!(sound_path("hl/cstrike/sound/Weapons/AK47-1.wav").as_deref(), Some("weapons/ak47-1.wav"));
        assert_eq!(sound_path("a\\valve\\sound\\player\\pl_step1.wav").as_deref(), Some("player/pl_step1.wav"));
        assert_eq!(sound_path("models/v_ak47.mdl"), None);
        assert_eq!(sound_path("sound/"), None);
    }

    #[test]
    fn missing_files_are_all_named() {
        let defs = sim::weapons::WeaponDefs::from_json(include_str!("../../../data/weapons.json")).unwrap().weapons;
        let e = used_files(&[], &defs).unwrap_err();
        assert!(e.contains("model terror.mdl") && e.contains("model v_ak47.mdl") && e.contains("sound weapons/ak47-1.wav"), "{e}");
    }
}
