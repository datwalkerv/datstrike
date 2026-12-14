//! The common pak: the models and sounds given (see `used_files`), shared by all maps.
//! Entry names: `mdl/<file name>` (e.g. `mdl/v_ak47.mdl`) and `snd/<path below sound/>` (e.g. `snd/weapons/ak47-1.wav`).
//! When two files map to the same entry, the first one (in the order given) wins.
//! Also the shot effects: `spr/<name>` (`EFFECT_SPRITES`) and `dcl/<name>` (`DECALS`, raw miptex
//! lumps from `decals.wad`).

use crate::{basename, sound_path, SourceFile};
use formats::{mdl::Mdl, miptex::MipTex, pak::PakWriter, spr::Spr, wad::Wad, wav::Wav};
use sim::weapons::{DECALS, EFFECT_SPRITES, SCORCH_DECALS};
use std::collections::HashSet;

/// Returns the pak and a one-line summary.
pub fn build(files: &[SourceFile]) -> Result<(Vec<u8>, Vec<String>), String> {
    let mut pak = PakWriter::default();
    let mut seen = HashSet::new();
    let (mut models, mut sounds, mut effects) = (0, 0, 0);
    for (path, d) in files {
        let name = basename(path);
        if EFFECT_SPRITES.contains(&name.as_str()) && seen.insert(format!("spr/{name}")) {
            Spr::parse(d).map_err(|e| format!("{path}: {e}"))?;
            pak.add(format!("spr/{name}"), d.clone());
            effects += 1;
            continue;
        }
        if name == "decals.wad" && seen.insert(name.clone()) {
            let wad = Wad::parse(d).map_err(|e| format!("{path}: {e}"))?;
            for dcl in DECALS.iter().chain(&SCORCH_DECALS) {
                let e = wad.find(dcl).ok_or_else(|| format!("{path}: no {dcl}"))?;
                MipTex::parse(wad.raw(e)).map_err(|e| format!("{path} {dcl}: {e}"))?;
                pak.add(format!("dcl/{dcl}"), wad.raw(e).to_vec());
                seen.insert(format!("dcl/{dcl}"));
                effects += 1;
            }
            continue;
        }
        let entry = if name.ends_with(".mdl") {
            format!("mdl/{name}")
        } else if name.ends_with(".wav") || name.ends_with(".mp3") || name == "materials.txt" {
            let Some(s) = sound_path(path) else { continue };
            format!("snd/{s}")
        } else {
            continue;
        };
        if !seen.insert(entry.clone()) {
            continue;
        }
        if entry.starts_with("mdl/") {
            Mdl::parse(d).map_err(|e| format!("{path}: {e}"))?;
            models += 1;
        } else {
            // MP3s (round-end music) are decoded by the browser.
            if entry.ends_with(".wav") {
                Wav::parse(d).map_err(|e| format!("{path}: {e}"))?;
            }
            sounds += 1;
        }
        pak.add(entry, d.clone());
    }
    let need = EFFECT_SPRITES.iter().map(|s| format!("spr/{s}")).chain(DECALS.iter().chain(&SCORCH_DECALS).map(|d| format!("dcl/{d}")));
    let missing: Vec<String> = need.filter(|e| !seen.contains(e)).collect();
    if !missing.is_empty() {
        return Err(format!("missing shot effects (copy decals.wad and sprites/ into assets): {}", missing.join(", ")));
    }
    Ok((pak.finish(), vec![format!("{models} models, {sounds} sounds, {effects} effects")]))
}
