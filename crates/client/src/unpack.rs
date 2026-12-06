//! Shipped paks are zstd-compressed (about 4x smaller: the player models share most of their
//! animation data, which zstd's long window finds). Uncompressed paks (dev) pass through.

use std::io::Read;

const ZSTD_MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];

pub fn unpack(data: Vec<u8>) -> Result<Vec<u8>, String> {
    if !data.starts_with(&ZSTD_MAGIC) {
        return Ok(data);
    }
    let mut out = Vec::new();
    ruzstd::decoding::StreamingDecoder::new(&data[..])
        .map_err(|e| format!("zstd: {e}"))?
        .read_to_end(&mut out)
        .map_err(|e| format!("zstd: {e}"))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_passes_through_and_garbage_fails() {
        assert_eq!(unpack(b"DSPK....".to_vec()).unwrap(), b"DSPK....");
        assert!(unpack([&ZSTD_MAGIC[..], &[1, 2, 3]].concat()).is_err());
    }

    #[test]
    fn decodes_the_shipped_pak() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/baked/");
        let Ok(raw) = std::fs::read(format!("{dir}de_dust2.pak")) else { return eprintln!("SKIP: no baked pak") };
        let z = std::process::Command::new("zstd").args(["-19", "-c", &format!("{dir}de_dust2.pak")]).output();
        let Ok(z) = z else { return eprintln!("SKIP: no zstd CLI") };
        let t = std::time::Instant::now();
        assert!(unpack(z.stdout).unwrap() == raw);
        eprintln!("decoded {} KiB in {:?}", raw.len() / 1024, t.elapsed());
    }
}
