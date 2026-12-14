//! DatStrike offline asset tool.
//!
//!   bake inventory <assets-dir> [-o <out.md>]   write a markdown asset inventory
//!   bake pak <assets-dir> <map.bsp> -o <out.pak>  bundle a map with its textures and sky
//!   bake common <assets-dir> -o <out.pak>         bundle the models and sounds the game uses

mod files;
mod inventory;

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("inventory") if args.len() >= 2 => {
            let dir = PathBuf::from(&args[1]);
            let out = match args.get(2).map(String::as_str) {
                Some("-o") => args.get(3).map(PathBuf::from),
                _ => None,
            };
            let report = match inventory::run(&dir) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::FAILURE;
                }
            };
            match out {
                Some(p) => {
                    if let Err(e) = std::fs::write(&p, &report) {
                        eprintln!("error: writing {}: {e}", p.display());
                        return ExitCode::FAILURE;
                    }
                    eprintln!("wrote {}", p.display());
                }
                None => print!("{report}"),
            }
            ExitCode::SUCCESS
        }
        Some(cmd @ ("pak" | "common")) if args.len() >= 4 && args[args.len() - 2] == "-o" => {
            let out = PathBuf::from(&args[args.len() - 1]);
            let assets = PathBuf::from(&args[1]);
            let result = if cmd == "pak" { bake_map(&assets, &args[2]) } else { bake_common(&assets) };
            match result {
                Ok((bytes, notes)) => {
                    for n in notes {
                        eprintln!("{n}");
                    }
                    if let Some(dir) = out.parent() {
                        let _ = std::fs::create_dir_all(dir);
                    }
                    if let Err(e) = std::fs::write(&out, &bytes) {
                        eprintln!("error: writing {}: {e}", out.display());
                        return ExitCode::FAILURE;
                    }
                    eprintln!("wrote {} ({} KiB)", out.display(), bytes.len() / 1024);
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        _ => {
            eprintln!("usage:\n  bake inventory <assets-dir> [-o <out.md>]\n  bake pak <assets-dir> <map.bsp> -o <out.pak>\n  bake common <assets-dir> -o <out.pak>");
            ExitCode::FAILURE
        }
    }
}

fn bake_map(assets: &std::path::Path, bsp: &str) -> Result<(Vec<u8>, Vec<String>), String> {
    let mut files = files::read_all(assets, &["wad", "tga"])?;
    files.push((bsp.to_string(), std::fs::read(bsp).map_err(|e| format!("{bsp}: {e}"))?));
    let txt = bake::pak::txt_path(bsp);
    if let Ok(t) = std::fs::read(&txt) {
        files.push((txt, t));
    }
    bake::pak::build(&files, bsp)
}

fn bake_common(assets: &std::path::Path) -> Result<(Vec<u8>, Vec<String>), String> {
    let defs = sim::weapons::WeaponDefs::from_json(include_str!("../../../data/weapons.json"))?.weapons;
    let all = files::read_all(assets, &["mdl", "wav", "mp3", "txt"])?;
    let mut used = bake::used_files(&all, &defs)?;
    used.extend(bake::effect_files(files::read_all(assets, &["spr", "wad"])?));
    bake::common::build(&used)
}
