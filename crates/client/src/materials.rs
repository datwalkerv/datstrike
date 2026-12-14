//! Surface materials (CS `sound/materials.txt`), for footstep and knife-hit sounds
//! (pm_shared `PM_CatagorizeTextureType` / `PM_PlayStepSound`, sound.cpp `TEXTURETYPE_PlaySound`).

use std::collections::HashMap;

/// Names compare on their first 16 characters, case ignored (`MAX_TEXTURENAME_LENGHT - 1`).
const NAME_LEN: usize = 16;

/// Texture name -> type letter (`C` concrete, `M` metal, `D` dirt, `V` vent, `G` grate, `T` tile,
/// `S` slosh, `W` wood, `P` computer, `Y` glass, `N` snow, ...). Unknown textures are concrete.
#[derive(Default)]
pub struct Materials(HashMap<String, u8>);

fn key(name: &str) -> String {
    name.chars().take(NAME_LEN).collect::<String>().to_uppercase()
}

impl Materials {
    /// `PM_InitTextureTypes`: per line, a type letter then the texture name; `//` lines skipped.
    pub fn parse(txt: &str) -> Materials {
        let mut m = HashMap::new();
        for line in txt.lines() {
            let mut w = line.split_whitespace();
            let (Some(t), Some(name)) = (w.next(), w.next()) else { continue };
            let Some(c) = t.bytes().next().filter(u8::is_ascii_alphabetic) else { continue };
            m.insert(key(name), c.to_ascii_uppercase());
        }
        Materials(m)
    }

    /// The type of a BSP texture, after stripping `-0`/`+0` and `{`/`!`/`~`/` ` prefixes.
    pub fn of(&self, texture: &str) -> u8 {
        let mut n = texture;
        if n.starts_with(['-', '+']) {
            n = n.get(2..).unwrap_or("");
        }
        if n.starts_with(['{', '!', '~', ' ']) {
            n = &n[1..];
        }
        self.0.get(&key(n)).copied().unwrap_or(b'C')
    }
}

/// `PM_PlayStepSound` / `PM_UpdateStepSound`: the step sound's name (`pl_<name>{1..4}`) and a
/// walking step's volume. Types without their own steps sound like concrete.
pub fn step(material: u8) -> (&'static str, f32) {
    match material {
        b'M' => ("metal", 0.5),
        b'D' => ("dirt", 0.55),
        b'V' => ("duct", 0.7),
        b'G' => ("grate", 0.5),
        b'T' => ("tile", 0.5),
        b'S' => ("slosh", 0.5),
        b'N' => ("snow", 0.5),
        _ => ("step", 0.5),
    }
}

/// `TEXTURETYPE_PlaySound`: the sounds a melee hit on the surface picks from, and their volume.
pub fn hit(material: u8) -> (&'static [&'static str], f32) {
    match material {
        b'M' => (&["player/pl_metal1.wav", "player/pl_metal2.wav"], 0.9),
        b'D' => (&["player/pl_dirt1.wav", "player/pl_dirt2.wav", "player/pl_dirt3.wav"], 0.9),
        b'V' => (&["player/pl_duct1.wav"], 0.5),
        b'G' => (&["player/pl_grate1.wav", "player/pl_grate4.wav"], 0.9),
        b'T' => (&["player/pl_tile1.wav", "player/pl_tile3.wav", "player/pl_tile2.wav", "player/pl_tile4.wav"], 0.8),
        b'S' => (&["player/pl_slosh1.wav", "player/pl_slosh3.wav", "player/pl_slosh2.wav", "player/pl_slosh4.wav"], 0.9),
        b'N' => (&["player/pl_snow1.wav", "player/pl_snow2.wav", "player/pl_snow3.wav", "player/pl_snow4.wav"], 0.7),
        b'W' => (&["debris/wood1.wav", "debris/wood2.wav", "debris/wood3.wav"], 0.9),
        b'Y' | b'P' => (&["debris/glass1.wav", "debris/glass2.wav", "debris/glass3.wav"], 0.8),
        _ => (&["player/pl_step1.wav", "player/pl_step2.wav"], 0.9),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_strips_prefixes_and_defaults_to_concrete() {
        let m = Materials::parse("// comment\nN snow\nW CXWOODM\n\nT lab1_floor2b\nM cxgrate_long_name_x\n");
        assert_eq!(m.of("SNOW"), b'N');
        assert_eq!(m.of("cxwoodm"), b'W');
        assert_eq!(m.of("-0lab1_floor2b"), b'T');
        assert_eq!(m.of("+0~snow"), b'N');
        assert_eq!(m.of("sandroad"), b'C');
        // Only the first 16 characters count.
        assert_eq!(m.of("{cxgrate_long_name_y"), b'M');
        assert_eq!(step(m.of("snow")), ("snow", 0.5));
    }
}

#[cfg(test)]
mod real_assets {
    use super::*;
    use crate::lightpoint::texture_at;
    use formats::bsp::Bsp;
    use glam::Vec3;

    /// de_dust2_snow's spawns stand on snow, and CS's materials.txt says so.
    #[test]
    fn dust2_snow_spawn_is_snow() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/");
        let (Ok(map), Ok(txt)) = (std::fs::read(format!("{root}maps/dust2_snow/de_dust2_snow.bsp")), std::fs::read_to_string(format!("{root}sound/materials.txt"))) else {
            return eprintln!("SKIP: no de_dust2_snow or materials.txt");
        };
        let bsp = Bsp::parse(&map).unwrap();
        let m = Materials::parse(&txt);
        let kinds: Vec<u8> = bsp
            .entities
            .iter()
            .filter(|e| e.classname() == "info_player_start" || e.classname() == "info_player_deathmatch")
            .filter_map(|e| e.origin())
            .map(|o| m.of(texture_at(&bsp, Vec3::from(o), Vec3::from(o) - Vec3::Z * 64.0).unwrap_or("")))
            .collect();
        assert!(kinds.contains(&b'N'), "{:?}", kinds.iter().map(|&k| k as char).collect::<String>());
    }
}
