//! The common pak: the models and sounds given (see `used_files`), shared by all maps.
//! Entry names: `mdl/<file name>` (e.g. `mdl/v_ak47.mdl`) and `snd/<path below sound/>` (e.g. `snd/weapons/ak47-1.wav`).
//! When two files map to the same entry, the first one (in the order given) wins.

use crate::{basename, sound_path, SourceFile};
use formats::{mdl::Mdl, pak::PakWriter, wav::Wav};
use std::collections::HashSet;

/// Returns the pak and a one-line summary.
pub fn build(files: &[SourceFile]) -> Result<(Vec<u8>, Vec<String>), String> {
    let mut pak = PakWriter::default();
    let mut seen = HashSet::new();
    let (mut models, mut sounds) = (0, 0);
    for (path, d) in files {
        let name = basename(path);
        let entry = if name.ends_with(".mdl") {
            format!("mdl/{name}")
        } else if name.ends_with(".wav") {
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
            Wav::parse(d).map_err(|e| format!("{path}: {e}"))?;
            sounds += 1;
        }
        pak.add(entry, d.clone());
    }
    Ok((pak.finish(), vec![format!("{models} models, {sounds} sounds")]))
}
