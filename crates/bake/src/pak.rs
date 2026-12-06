//! The map pak: one map and everything its renderer needs.
//! Fails loudly when a rendered texture or sky face can't be found, instead of substituting anything.

use crate::{basename, SourceFile};
use formats::{bsp::Bsp, miptex::MipTex, pak::PakWriter, tga::Tga, wad::Wad};

/// Textures the engine never draws; a missing one is fine.
pub fn is_tool_texture(name: &str) -> bool {
    matches!(name.to_lowercase().as_str(), "aaatrigger" | "clip" | "origin" | "null" | "sky" | "")
}

pub const SKY_SIDES: [&str; 6] = ["rt", "lf", "bk", "ft", "up", "dn"];

/// `maps/de_dust2.bsp` -> `maps/de_dust2.txt` (the map description shown while loading).
pub fn txt_path(bsp_path: &str) -> String {
    match bsp_path.rsplit_once('.') {
        Some((stem, _)) if !stem.ends_with(['/', '\\']) => format!("{stem}.txt"),
        _ => format!("{bsp_path}.txt"),
    }
}

/// Pak with `map.bsp`, `tex/<name>` for every texture the BSP doesn't embed, `sky/<side>` and
/// `map.txt` (if present). `files` must hold `bsp_path`. Returns the pak and warnings.
pub fn build(files: &[SourceFile], bsp_path: &str) -> Result<(Vec<u8>, Vec<String>), String> {
    let bsp_bytes = &files.iter().find(|(p, _)| p == bsp_path).ok_or_else(|| format!("{bsp_path}: not supplied"))?.1;
    let bsp = Bsp::parse(bsp_bytes).map_err(|e| format!("{bsp_path}: {e}"))?;
    let wads: Vec<(String, Wad)> = files
        .iter()
        .filter(|(p, _)| basename(p).ends_with(".wad"))
        .map(|(p, d)| Wad::parse(d).map(|w| (p.clone(), w)).map_err(|e| format!("{p}: {e}")))
        .collect::<Result<_, _>>()?;

    let mut notes = Vec::new();
    let mut pak = PakWriter::default();
    pak.add("map.bsp", bsp_bytes.clone());
    let mut missing = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for t in bsp.textures.iter().filter(|t| t.data.is_none()) {
        let key = t.name.to_lowercase();
        if !seen.insert(key.clone()) {
            continue;
        }
        match wads.iter().find_map(|(n, w)| w.find(&t.name).map(|e| (n, w, e))) {
            Some((wn, w, e)) => {
                let raw = w.raw(e);
                let mt = MipTex::parse(raw).map_err(|err| format!("{wn}:{}: {err}", t.name))?;
                if (mt.width, mt.height) != (t.width, t.height) {
                    notes.push(format!("warning: {} is {}x{} in {wn} but {}x{} in the BSP", t.name, mt.width, mt.height, t.width, t.height));
                }
                pak.add(format!("tex/{key}"), raw.to_vec());
            }
            None if is_tool_texture(&t.name) => {}
            None => missing.push(format!("texture {}", t.name)),
        }
    }

    if let Some(sky) = bsp.worldspawn().and_then(|e| e.get("skyname")) {
        for side in SKY_SIDES {
            let name = format!("{}{side}.tga", sky.to_lowercase());
            match files.iter().find(|(p, _)| basename(p) == name) {
                Some((p, d)) => {
                    Tga::parse(d).map_err(|e| format!("{p}: {e}"))?;
                    pak.add(format!("sky/{side}"), d.clone());
                }
                None => missing.push(format!("sky gfx/env/{name}")),
            }
        }
    }
    let txt = txt_path(bsp_path);
    if let Some((_, t)) = files.iter().find(|(p, _)| p.eq_ignore_ascii_case(&txt)) {
        pak.add("map.txt", t.clone());
    }
    if !missing.is_empty() {
        return Err(format!("cannot bake {bsp_path}: missing {}", missing.join(", ")));
    }
    Ok((pak.finish(), notes))
}
