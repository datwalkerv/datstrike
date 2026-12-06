//! Truevision TGA: uncompressed (type 2) and RLE (type 10) true-colour, 24/32 bpp.
//! Used for GoldSrc skybox faces (`gfx/env/<sky><side>.tga`).

use crate::reader::Reader;
use crate::{invalid, Error, Result};

const W: &str = "tga";

#[derive(Debug, Clone)]
pub struct Tga {
    pub width: u32,
    pub height: u32,
    /// RGBA8, top row first.
    pub rgba: Vec<u8>,
}

impl Tga {
    pub fn parse(data: &[u8]) -> Result<Tga> {
        let mut r = Reader::new(data, W);
        let id_len = r.u8()? as usize;
        let cmap_type = r.u8()?;
        let kind = r.u8()?;
        r.skip(5)?; // colour map spec
        r.skip(4)?; // x/y origin
        let width = r.u16()? as u32;
        let height = r.u16()? as u32;
        let bpp = r.u8()?;
        let desc = r.u8()?;
        r.skip(id_len)?;
        if cmap_type != 0 || !matches!(kind, 2 | 10) {
            return Err(Error::Unsupported { what: W, detail: format!("image type {kind}, colour map {cmap_type}") });
        }
        if !matches!(bpp, 24 | 32) {
            return Err(Error::Unsupported { what: W, detail: format!("{bpp} bpp") });
        }
        if width == 0 || height == 0 || width > 4096 || height > 4096 {
            return invalid(W, format!("bad size {width}x{height}"));
        }
        let bytes = bpp as usize / 8;
        let n = (width * height) as usize;
        let mut px = Vec::with_capacity(n * 4);
        let mut push = |p: &[u8]| px.extend_from_slice(&[p[2], p[1], p[0], if bytes == 4 { p[3] } else { 255 }]);
        if kind == 2 {
            for p in r.bytes(n * bytes)?.chunks_exact(bytes) {
                push(p);
            }
        } else {
            let mut done = 0;
            while done < n {
                let h = r.u8()?;
                let count = (h & 0x7f) as usize + 1;
                if done + count > n {
                    return invalid(W, "RLE packet overruns image");
                }
                if h & 0x80 != 0 {
                    let p = r.bytes(bytes)?;
                    for _ in 0..count {
                        push(p);
                    }
                } else {
                    for p in r.bytes(count * bytes)?.chunks_exact(bytes) {
                        push(p);
                    }
                }
                done += count;
            }
        }
        // Descriptor bit 5 clear = bottom-left origin: flip to top-down.
        if desc & 0x20 == 0 {
            let row = width as usize * 4;
            let (h, mut flipped) = (height as usize, Vec::with_capacity(px.len()));
            for y in (0..h).rev() {
                flipped.extend_from_slice(&px[y * row..(y + 1) * row]);
            }
            px = flipped;
        }
        Ok(Tga { width, height, rgba: px })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(kind: u8, bpp: u8, desc: u8) -> Vec<u8> {
        let mut v = vec![0, 0, kind, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        v.extend_from_slice(&2u16.to_le_bytes());
        v.extend_from_slice(&1u16.to_le_bytes());
        v.extend_from_slice(&[bpp, desc]);
        v
    }

    #[test]
    fn uncompressed_bgr_to_rgba() {
        let mut d = header(2, 24, 0);
        d.extend_from_slice(&[1, 2, 3, 4, 5, 6]);
        assert_eq!(Tga::parse(&d).unwrap().rgba, [3, 2, 1, 255, 6, 5, 4, 255]);
    }

    #[test]
    fn rle_and_flip() {
        // 2x2, bottom-left origin: bottom row run of red, top row raw green+blue.
        let mut d = header(10, 32, 8);
        d[14..16].copy_from_slice(&2u16.to_le_bytes());
        d.extend_from_slice(&[0x81, 0, 0, 255, 255]);
        d.extend_from_slice(&[0x01, 0, 255, 0, 255, 255, 0, 0, 255]);
        let t = Tga::parse(&d).unwrap();
        assert_eq!(&t.rgba[..8], &[0, 255, 0, 255, 0, 0, 255, 255], "top row first after flip");
        assert_eq!(&t.rgba[8..], &[255, 0, 0, 255, 255, 0, 0, 255]);
    }

    #[test]
    fn malformed() {
        let mut d = header(10, 24, 0);
        d.extend_from_slice(&[0xff, 1, 2, 3]); // 128-pixel run into a 2-pixel image
        assert!(Tga::parse(&d).is_err());
        assert!(matches!(Tga::parse(&header(1, 8, 0)), Err(Error::Unsupported { .. })));
        assert!(Tga::parse(&header(2, 24, 0)).is_err(), "no pixel data");
    }
}
