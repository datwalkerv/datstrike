//! GoldSrc sprite (`IDSP` version 2): a palette and a list of 8-bit frames.
//! Used for muzzle flashes and wall puffs (`sprites/*.spr`). Frame groups are not supported.

use crate::reader::Reader;
use crate::{invalid, Error, Result};

const W: &str = "spr";
const MAGIC: u32 = 0x5053_4449; // "IDSP"
const MAX_DIM: i32 = 1024;
const MAX_FRAMES: i32 = 256;

/// How the engine draws the sprite (`texFormat`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Normal,
    Additive,
    /// Every pixel has the palette's last colour; the index is its alpha.
    IndexAlpha,
    /// Index 255 is transparent.
    AlphaTest,
}

#[derive(Debug, Clone)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    /// Palette indices, top row first.
    pub pixels: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct Spr {
    pub format: Format,
    /// RGB triples (at most 256).
    pub palette: Vec<u8>,
    pub frames: Vec<Frame>,
}

impl Spr {
    pub fn parse(data: &[u8]) -> Result<Spr> {
        let mut r = Reader::new(data, W);
        let magic = r.u32()?;
        if magic != MAGIC {
            return Err(Error::BadMagic { what: W, found: magic });
        }
        let version = r.u32()?;
        if version != 2 {
            return Err(Error::UnsupportedVersion { what: W, found: version });
        }
        r.skip(4)?; // orientation type
        let format = match r.i32()? {
            0 => Format::Normal,
            1 => Format::Additive,
            2 => Format::IndexAlpha,
            3 => Format::AlphaTest,
            f => return invalid(W, format!("texture format {f}")),
        };
        r.skip(12)?; // bounding radius, max width, max height
        let num_frames = r.i32()?;
        if !(1..=MAX_FRAMES).contains(&num_frames) {
            return invalid(W, format!("{num_frames} frames"));
        }
        r.skip(8)?; // beam length, sync type
        let colors = r.i16()?;
        if !(1..=256).contains(&colors) {
            return invalid(W, format!("{colors} palette colours"));
        }
        let palette = r.bytes(colors as usize * 3)?.to_vec();
        let mut frames = Vec::with_capacity(num_frames as usize);
        for _ in 0..num_frames {
            if r.i32()? != 0 {
                return Err(Error::Unsupported { what: W, detail: "frame groups".into() });
            }
            r.skip(8)?; // origin
            let (w, h) = (r.i32()?, r.i32()?);
            if !(1..=MAX_DIM).contains(&w) || !(1..=MAX_DIM).contains(&h) {
                return invalid(W, format!("frame size {w}x{h}"));
            }
            let pixels = r.bytes((w * h) as usize)?.to_vec();
            frames.push(Frame { width: w as u32, height: h as u32, pixels });
        }
        Ok(Spr { format, palette, frames })
    }

    /// RGBA of `frame`. Additive sprites get alpha from brightness (black is transparent), so
    /// one blend mode draws both; alpha-test makes index 255 transparent; index-alpha uses the
    /// palette's last colour with the index as alpha.
    pub fn rgba(&self, frame: usize) -> Option<Vec<u8>> {
        let f = self.frames.get(frame)?;
        let last = self.palette.len() / 3 - 1;
        let color = |i: usize| {
            let p = i.min(last) * 3;
            [self.palette[p], self.palette[p + 1], self.palette[p + 2]]
        };
        let mut out = Vec::with_capacity(f.pixels.len() * 4);
        for &i in &f.pixels {
            let px = match self.format {
                Format::Normal => {
                    let [r, g, b] = color(i as usize);
                    [r, g, b, 255]
                }
                Format::Additive => {
                    let [r, g, b] = color(i as usize);
                    [r, g, b, r.max(g).max(b)]
                }
                Format::AlphaTest => {
                    let [r, g, b] = color(i as usize);
                    [r, g, b, if i == 255 { 0 } else { 255 }]
                }
                Format::IndexAlpha => {
                    let [r, g, b] = color(last);
                    [r, g, b, i]
                }
            };
            out.extend_from_slice(&px);
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(name: &str) -> Option<Vec<u8>> {
        let p = format!("{}/../../assets/sprites/{name}", env!("CARGO_MANIFEST_DIR"));
        std::fs::read(&p).ok().or_else(|| {
            eprintln!("SKIP: {p}");
            None
        })
    }

    #[test]
    fn parses_muzzle_flash_and_wall_puff() {
        for (name, frames) in [("muzzleflash1.spr", 1), ("wall_puff1.spr", 2)] {
            let Some(d) = load(name) else { return };
            let s = Spr::parse(&d).unwrap();
            assert!(s.frames.len() >= frames, "{name}: {} frames", s.frames.len());
            let rgba = s.rgba(0).unwrap();
            assert_eq!(rgba.len(), (s.frames[0].width * s.frames[0].height * 4) as usize);
            assert!(rgba.as_chunks::<4>().0.iter().any(|p| p[3] > 0), "{name} has visible pixels");
        }
    }

    #[test]
    fn rejects_bad_input() {
        assert!(Spr::parse(b"nope").is_err());
        let mut d = Vec::new();
        d.extend_from_slice(&MAGIC.to_le_bytes());
        d.extend_from_slice(&3u32.to_le_bytes());
        assert!(matches!(Spr::parse(&d), Err(Error::UnsupportedVersion { .. })));
    }
}
