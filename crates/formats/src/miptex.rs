//! GoldSrc `miptex_t`: 8-bit paletted texture with 4 mip levels and a trailing
//! 256-colour palette. Shared by BSP texture lumps and WAD3 type 0x43 lumps.

use crate::reader::{slice, Reader};
use crate::{invalid, Result};

pub const MIPLEVELS: usize = 4;
const HEADER: usize = 16 + 4 + 4 + 4 * MIPLEVELS;
/// Sanity cap so a corrupt header cannot request gigabytes.
const MAX_DIM: u32 = 4096;

#[derive(Debug, Clone)]
pub struct MipTex {
    pub name: String,
    pub width: u32,
    pub height: u32,
    /// `None` when the BSP only references the texture by name (it lives in a WAD).
    pub data: Option<MipData>,
}

#[derive(Debug, Clone)]
pub struct MipData {
    /// Palette indices for each mip level; level n is (w>>n) x (h>>n).
    pub mips: [Vec<u8>; MIPLEVELS],
    /// 256 RGB triples.
    pub palette: Vec<u8>,
}

impl MipTex {
    /// Parse a miptex whose header starts at the beginning of `data`.
    /// Mip offsets are relative to that start.
    pub fn parse(data: &[u8]) -> Result<MipTex> {
        const W: &str = "miptex";
        let mut r = Reader::new(data, W);
        let name = r.cstr(16)?;
        let width = r.u32()?;
        let height = r.u32()?;
        let mut offsets = [0u32; MIPLEVELS];
        for o in &mut offsets {
            *o = r.u32()?;
        }
        if width == 0 || height == 0 || width > MAX_DIM || height > MAX_DIM || width % 16 != 0 || height % 16 != 0 {
            return invalid(W, format!("{name}: bad size {width}x{height}"));
        }
        if offsets.iter().all(|&o| o == 0) {
            return Ok(MipTex { name, width, height, data: None });
        }
        if offsets.iter().any(|&o| (o as usize) < HEADER) {
            return invalid(W, format!("{name}: mip offset inside header {offsets:?}"));
        }
        let mips: [Vec<u8>; MIPLEVELS] = std::array::from_fn(|i| {
            let len = ((width >> i) * (height >> i)) as usize;
            slice(data, offsets[i] as usize, len, W).map(<[u8]>::to_vec).unwrap_or_default()
        });
        for (i, m) in mips.iter().enumerate() {
            if m.len() != ((width >> i) * (height >> i)) as usize {
                return invalid(W, format!("{name}: mip {i} out of bounds"));
            }
        }
        // Palette: u16 colour count (always 256) then 256*3 bytes, after the last mip.
        let pal_off = offsets[3] as usize + ((width >> 3) * (height >> 3)) as usize;
        let mut pr = Reader::at(data, pal_off, W)?;
        let count = pr.u16()?;
        if count != 256 {
            return invalid(W, format!("{name}: palette has {count} colours, expected 256"));
        }
        let palette = pr.bytes(768)?.to_vec();
        Ok(MipTex { name, width, height, data: Some(MipData { mips, palette }) })
    }

    /// Size in bytes of the serialized miptex (header + mips + palette), used by the baker.
    pub fn serialized_len(width: u32, height: u32) -> usize {
        let px: u32 = (0..MIPLEVELS).map(|i| (width >> i) * (height >> i)).sum();
        HEADER + px as usize + 2 + 768 + 2
    }

    /// Mip level 0 expanded to RGBA8. Index 255 of `{`-prefixed (masked) textures is transparent.
    pub fn rgba(&self, level: usize) -> Option<Vec<u8>> {
        let d = self.data.as_ref()?;
        let masked = self.name.starts_with('{');
        let mut out = Vec::with_capacity(d.mips[level].len() * 4);
        for &i in &d.mips[level] {
            let p = &d.palette[i as usize * 3..i as usize * 3 + 3];
            let a = if masked && i == 255 { 0 } else { 255 };
            out.extend_from_slice(&[p[0], p[1], p[2], a]);
        }
        Some(out)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Build a valid 16x16 miptex in memory.
    pub fn sample(name: &str) -> Vec<u8> {
        let (w, h) = (16u32, 16u32);
        let mut v = Vec::new();
        let mut n = [0u8; 16];
        n[..name.len()].copy_from_slice(name.as_bytes());
        v.extend_from_slice(&n);
        v.extend_from_slice(&w.to_le_bytes());
        v.extend_from_slice(&h.to_le_bytes());
        let mut off = HEADER as u32;
        for i in 0..4 {
            v.extend_from_slice(&off.to_le_bytes());
            off += (w >> i) * (h >> i);
        }
        for i in 0..4 {
            v.extend(std::iter::repeat_n(i as u8, ((w >> i) * (h >> i)) as usize));
        }
        v.extend_from_slice(&256u16.to_le_bytes());
        v.extend((0..768).map(|i| i as u8));
        v.extend_from_slice(&[0, 0]);
        assert_eq!(v.len(), MipTex::serialized_len(w, h));
        v
    }

    #[test]
    fn parses_sample_and_expands_rgba() {
        let t = MipTex::parse(&sample("{fence")).unwrap();
        assert_eq!((t.width, t.height), (16, 16));
        let rgba = t.rgba(0).unwrap();
        assert_eq!(rgba.len(), 16 * 16 * 4);
        assert_eq!(&rgba[..4], &[0, 1, 2, 255]);
    }

    #[test]
    fn every_truncation_is_an_error_not_a_panic() {
        let full = sample("x");
        for len in 0..full.len() - 2 {
            assert!(MipTex::parse(&full[..len]).is_err(), "len {len}");
        }
    }

    #[test]
    fn rejects_huge_dimensions() {
        let mut d = sample("x");
        d[16..20].copy_from_slice(&0x10_0000u32.to_le_bytes());
        assert!(MipTex::parse(&d).is_err());
    }
}
