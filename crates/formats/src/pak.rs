//! DatStrike `.pak`: a flat container of named blobs produced by `bake pak`.
//! One file per map holds everything the client needs to load it, so the browser
//! makes a single request instead of fetching 38 MB of WADs.
//!
//! Layout (little-endian): `"DSPK"`, u32 version, u32 count, then per entry:
//! u16 name length, name (UTF-8), u32 data length, data.

use crate::reader::Reader;
use crate::{invalid, Error, Result};

const W: &str = "pak";
const MAGIC: &[u8; 4] = b"DSPK";
pub const VERSION: u32 = 1;

pub struct Pak<'a> {
    pub entries: Vec<(&'a str, &'a [u8])>,
}

impl<'a> Pak<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Pak<'a>> {
        let mut r = Reader::new(data, W);
        let magic = r.array::<4>()?;
        if &magic != MAGIC {
            return Err(Error::BadMagic { what: W, found: u32::from_le_bytes(magic) });
        }
        let version = r.u32()?;
        if version != VERSION {
            return Err(Error::UnsupportedVersion { what: W, found: version });
        }
        let n = r.u32()? as usize;
        let mut entries = Vec::with_capacity(n.min(r.remaining() / 6));
        for _ in 0..n {
            let len = r.u16()? as usize;
            let Ok(name) = std::str::from_utf8(r.bytes(len)?) else { return invalid(W, "entry name is not UTF-8") };
            let size = r.u32()? as usize;
            entries.push((name, r.bytes(size)?));
        }
        Ok(Pak { entries })
    }

    pub fn get(&self, name: &str) -> Option<&'a [u8]> {
        self.entries.iter().find(|(n, _)| *n == name).map(|(_, d)| *d)
    }

    pub fn require(&self, name: &str) -> Result<&'a [u8]> {
        self.get(name).ok_or_else(|| Error::Invalid { what: W, detail: format!("missing entry {name:?}") })
    }
}

#[derive(Default)]
pub struct PakWriter {
    entries: Vec<(String, Vec<u8>)>,
}

impl PakWriter {
    pub fn add(&mut self, name: impl Into<String>, data: Vec<u8>) {
        self.entries.push((name.into(), data));
    }

    pub fn finish(self) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        out.extend_from_slice(&VERSION.to_le_bytes());
        out.extend_from_slice(&(self.entries.len() as u32).to_le_bytes());
        for (name, data) in self.entries {
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&data);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_truncation() {
        let mut w = PakWriter::default();
        w.add("map.bsp", vec![1, 2, 3]);
        w.add("tex/sand", vec![]);
        let d = w.finish();
        let p = Pak::parse(&d).unwrap();
        assert_eq!(p.get("map.bsp"), Some(&[1u8, 2, 3][..]));
        assert_eq!(p.get("tex/sand"), Some(&[][..]));
        assert!(p.require("nope").is_err());
        for len in 0..d.len() {
            assert!(Pak::parse(&d[..len]).is_err(), "len {len}");
        }
    }
}
