//! WAD3 texture archives (`halflife.wad`, `cs_dust.wad`, ...).

use crate::miptex::MipTex;
use crate::reader::{records, slice, Reader};
use crate::{Error, Result};

const W: &str = "wad";
pub const TYP_MIPTEX: u8 = 0x43;

#[derive(Debug, Clone)]
pub struct WadEntry {
    pub name: String,
    pub offset: usize,
    pub disk_size: usize,
    pub size: usize,
    pub kind: u8,
    pub compression: u8,
}

/// A WAD directory over borrowed file bytes. Lumps are parsed on demand so
/// opening a 10 MB WAD to pull a handful of textures stays cheap.
pub struct Wad<'a> {
    data: &'a [u8],
    pub entries: Vec<WadEntry>,
}

impl<'a> Wad<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Wad<'a>> {
        let mut r = Reader::new(data, W);
        let magic = r.array::<4>()?;
        if &magic != b"WAD3" {
            return Err(Error::BadMagic { what: W, found: u32::from_le_bytes(magic) });
        }
        let n = r.count()?;
        let dir = r.count()?;
        let raw = records(data, dir, n, 32, W)?;
        let mut entries = Vec::with_capacity(n);
        for rec in raw.as_chunks::<32>().0 {
            let mut e = Reader::new(rec, W);
            let offset = e.count()?;
            let disk_size = e.count()?;
            let size = e.count()?;
            let kind = e.u8()?;
            let compression = e.u8()?;
            e.skip(2)?;
            let name = e.cstr(16)?;
            slice(data, offset, disk_size, W)?;
            entries.push(WadEntry { name, offset, disk_size, size, kind, compression });
        }
        Ok(Wad { data, entries })
    }

    /// Case-insensitive lookup, as the engine does.
    pub fn find(&self, name: &str) -> Option<&WadEntry> {
        self.entries.iter().find(|e| e.name.eq_ignore_ascii_case(name))
    }

    pub fn raw(&self, e: &WadEntry) -> &'a [u8] {
        &self.data[e.offset..e.offset + e.disk_size] // range validated in parse
    }

    pub fn miptex(&self, name: &str) -> Option<Result<MipTex>> {
        let e = self.find(name)?;
        if e.kind != TYP_MIPTEX {
            return Some(Err(Error::Unsupported { what: W, detail: format!("{name}: lump type 0x{:02x}", e.kind) }));
        }
        if e.compression != 0 {
            return Some(Err(Error::Unsupported { what: W, detail: format!("{name}: compressed lump") }));
        }
        Some(MipTex::parse(self.raw(e)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::miptex::tests::sample;

    fn build(names: &[&str]) -> Vec<u8> {
        let mut v = b"WAD3".to_vec();
        v.extend_from_slice(&(names.len() as i32).to_le_bytes());
        v.extend_from_slice(&0i32.to_le_bytes()); // patched below
        let mut dir = Vec::new();
        for n in names {
            let t = sample(n);
            let off = v.len() as i32;
            v.extend_from_slice(&t);
            dir.extend_from_slice(&off.to_le_bytes());
            dir.extend_from_slice(&(t.len() as i32).to_le_bytes());
            dir.extend_from_slice(&(t.len() as i32).to_le_bytes());
            dir.extend_from_slice(&[TYP_MIPTEX, 0, 0, 0]);
            let mut nm = [0u8; 16];
            nm[..n.len()].copy_from_slice(n.as_bytes());
            dir.extend_from_slice(&nm);
        }
        let dir_off = v.len() as i32;
        v[8..12].copy_from_slice(&dir_off.to_le_bytes());
        v.extend_from_slice(&dir);
        v
    }

    #[test]
    fn finds_case_insensitively() {
        let d = build(&["SANDROAD", "-0csSandWall"]);
        let w = Wad::parse(&d).unwrap();
        assert_eq!(w.entries.len(), 2);
        let t = w.miptex("-0cssandwall").unwrap().unwrap();
        assert_eq!(t.name, "-0csSandWall");
        assert!(w.miptex("missing").is_none());
    }

    #[test]
    fn truncation_and_bad_magic_are_errors() {
        let d = build(&["a"]);
        for len in 0..d.len() {
            assert!(Wad::parse(&d[..len]).is_err(), "len {len}");
        }
        let mut bad = d.clone();
        bad[3] = b'2';
        assert!(matches!(Wad::parse(&bad), Err(Error::BadMagic { .. })));
    }
}
