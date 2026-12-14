//! Tests against the real (gitignored, proprietary) assets in `<repo>/assets`.
//! When the directory is absent (e.g. CI) each test prints why it is skipped.

use formats::{bsp::Bsp, mdl::Mdl, nav::Nav, res, wav::Wav};
use std::path::{Path, PathBuf};

fn asset(rel: &str) -> Option<Vec<u8>> {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets").join(rel);
    match std::fs::read(&p) {
        Ok(d) => Some(d),
        Err(_) => {
            eprintln!("SKIP: {} not present", p.display());
            None
        }
    }
}

fn files_with_ext(ext: &str) -> Vec<PathBuf> {
    fn walk(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, ext, out);
            } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case(ext)) {
                out.push(p);
            }
        }
    }
    let mut v = Vec::new();
    walk(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets"), ext, &mut v);
    v.sort();
    v
}

const DUST2: &str = "maps/dust2/de_dust2.bsp";

#[test]
fn dust2_structure() {
    let Some(d) = asset(DUST2) else { return };
    let b = Bsp::parse(&d).unwrap();
    assert_eq!(b.faces.len(), 5383);
    assert_eq!(b.textures.len(), 44);
    assert_eq!(b.textures.iter().filter(|t| t.data.is_some()).count(), 15);
    let count = |c: &str| b.entities.iter().filter(|e| e.classname() == c).count();
    assert_eq!(count("info_player_start"), 20);
    assert_eq!(count("info_player_deathmatch"), 20);
    assert!(b.worldspawn().unwrap().get("wad").unwrap().contains("cs_dust.wad"));

    // Every lit face's lightmap fits in the lighting lump; GoldSrc caps extents at 16 luxels + 1.
    // Special (sky/water) faces have no lightmap and no extent limit.
    for f in b.faces.iter().filter(|f| f.light_ofs.is_some() && b.texinfo[f.texinfo as usize].flags & formats::bsp::TEX_SPECIAL == 0) {
        let (size, _) = b.lightmap_extents(f);
        assert!(size[0] >= 1 && size[1] >= 1 && size[0] <= 17 && size[1] <= 17, "{size:?}");
        if let Some(o) = f.light_ofs {
            let styles = f.styles.iter().take_while(|&&s| s != 255).count();
            assert!(o as usize + (size[0] * size[1]) as usize * 3 * styles <= b.lighting.len());
        }
    }
}

#[test]
fn dust2_vis_from_spawn() {
    let Some(d) = asset(DUST2) else { return };
    let b = Bsp::parse(&d).unwrap();
    let spawn = b.entities.iter().find(|e| e.classname() == "info_player_start").unwrap().origin().unwrap();
    let leaf = b.point_leaf(spawn);
    assert!(leaf > 0, "spawn must be in a real leaf, not the solid leaf 0");
    assert_ne!(b.leaves[leaf].contents, formats::bsp::contents::SOLID);
    let mut row = Vec::new();
    b.decompress_vis(leaf, &mut row);
    let visible: u32 = row.iter().map(|x| x.count_ones()).sum();
    assert!(visible > 0 && (visible as usize) < b.num_visleafs(), "PVS should cull something: {visible}");
    let mut pas = Vec::new();
    b.decompress_pas(leaf, &mut pas);
    assert!(row.iter().zip(&pas).all(|(v, a)| v & !a == 0), "PAS contains the PVS");
    let audible: u32 = pas.iter().map(|x| x.count_ones()).sum();
    assert!(audible > visible && (audible as usize) < b.num_visleafs(), "PAS grows the PVS but still culls: {visible} -> {audible}");
}

#[test]
fn all_models_parse() {
    let files = files_with_ext("mdl");
    if files.is_empty() {
        eprintln!("SKIP: no mdl files");
        return;
    }
    for f in files {
        let m = Mdl::parse(&std::fs::read(&f).unwrap()).unwrap_or_else(|e| panic!("{}: {e}", f.display()));
        assert!(!m.bones.is_empty() && !m.textures.is_empty() && !m.body_parts.is_empty(), "{}", f.display());
        let tris: usize = m.body_parts.iter().flat_map(|b| &b.models).flat_map(|s| &s.meshes).map(|x| x.vertices.len()).sum();
        assert!(tris > 0 && tris.is_multiple_of(3), "{}", f.display());
    }
}

#[test]
fn player_and_viewmodel_details() {
    let (Some(p), Some(v)) = (asset("models/players/terror/terror.mdl"), asset("models/weapons/ak47/v_ak47.mdl")) else { return };
    let p = Mdl::parse(&p).unwrap();
    assert_eq!(p.sequences.len(), 111);
    assert!(p.hitboxes.iter().any(|h| h.group == 1), "player needs a head hitbox");
    let v = Mdl::parse(&v).unwrap();
    for s in ["idle1", "reload", "draw", "shoot1"] {
        assert!(v.sequences.iter().any(|q| q.name == s), "missing {s}");
    }
    assert!(!v.sound_events().is_empty(), "viewmodel reload should reference sounds");
}

#[test]
fn all_wavs_parse() {
    for f in files_with_ext("wav") {
        let w = Wav::parse(&std::fs::read(&f).unwrap()).unwrap_or_else(|e| panic!("{}: {e}", f.display()));
        assert!(w.frames() > 0, "{}", f.display());
    }
}

#[test]
fn dust2_nav_and_res() {
    let (Some(n), Some(bsp)) = (asset("maps/dust2/de_dust2.nav"), asset(DUST2)) else { return };
    let n = Nav::parse(&n).unwrap();
    assert_eq!(n.version, 5);
    assert_eq!(n.bsp_size, Some(bsp.len() as u32), "nav built for this exact bsp");
    assert_eq!(n.areas.len(), 724);
    let Some(r) = asset("maps/dust2/de_dust2.res") else { return };
    let r = res::parse(&String::from_utf8_lossy(&r));
    assert_eq!(r.len(), 19);
    assert!(r.iter().all(|p| p.starts_with("sound/") || p.ends_with(".res")));
}

/// Deterministic corruption fuzz: truncations and byte flips must yield Ok or Err, never panic or hang.
#[test]
fn corrupted_real_files_never_panic() {
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut rng = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    type Case = (&'static str, fn(&[u8]) -> bool);
    let cases: [Case; 4] = [
        (DUST2, |d| Bsp::parse(d).is_ok()),
        ("models/weapons/ak47/v_ak47.mdl", |d| Mdl::parse(d).is_ok()),
        ("maps/dust2/de_dust2.nav", |d| Nav::parse(d).is_ok()),
        ("sound/weapons/ak47-1.wav", |d| Wav::parse(d).is_ok()),
    ];
    for (rel, parse) in cases {
        let Some(orig) = asset(rel) else { continue };
        for _ in 0..40 {
            let cut = (rng() as usize) % orig.len();
            parse(&orig[..cut]);
            let mut d = orig.clone();
            for _ in 0..8 {
                let i = (rng() as usize) % d.len();
                d[i] = rng() as u8;
            }
            parse(&d);
        }
    }
}
