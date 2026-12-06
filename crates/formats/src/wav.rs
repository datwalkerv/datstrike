//! RIFF/WAVE, PCM 8-bit unsigned or 16-bit signed, any channel count.
//! Samples are converted to interleaved f32 in [-1, 1] ready for WebAudio buffers.

use crate::reader::Reader;
use crate::{invalid, Error, Result};

const W: &str = "wav";

#[derive(Debug, Clone)]
pub struct Wav {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits: u16,
    /// Interleaved samples.
    pub samples: Vec<f32>,
    /// Loop start in frames from a `cue ` chunk (GoldSrc uses it for looping sounds).
    pub loop_start: Option<u32>,
    /// Chunk ids present but not interpreted (reported by the inventory, never silently dropped).
    pub ignored_chunks: Vec<String>,
}

impl Wav {
    pub fn frames(&self) -> usize {
        self.samples.len() / self.channels.max(1) as usize
    }
    pub fn duration_secs(&self) -> f32 {
        self.frames() as f32 / self.sample_rate as f32
    }

    pub fn parse(data: &[u8]) -> Result<Wav> {
        let mut r = Reader::new(data, W);
        if r.bytes(4)? != b"RIFF" {
            return Err(Error::BadMagic { what: W, found: u32::from_le_bytes(data[..4].try_into().unwrap()) });
        }
        r.skip(4)?; // riff size (often wrong in old files; we trust chunk sizes instead)
        if r.bytes(4)? != b"WAVE" {
            return invalid(W, "RIFF form is not WAVE");
        }
        let mut fmt: Option<(u16, u16, u32, u16)> = None;
        let mut pcm: Option<&[u8]> = None;
        let mut loop_start = None;
        let mut ignored_chunks = Vec::new();
        while r.remaining() >= 8 {
            let id = r.array::<4>()?;
            let size = r.u32()? as usize;
            // Some tools write a data size past EOF; clamp the data chunk, reject others.
            let size = if &id == b"data" { size.min(r.remaining()) } else { size };
            let body = r.bytes(size)?;
            // RIFF pads odd chunks to even length, but some old editors (Cool Edit) omit the pad:
            // only skip it when the byte actually is padding.
            if size % 2 == 1 && r.clone().u8().is_ok_and(|b| b == 0) {
                r.skip(1)?;
            }
            let mut b = Reader::new(body, W);
            match &id {
                b"fmt " => {
                    let format = b.u16()?;
                    let channels = b.u16()?;
                    let rate = b.u32()?;
                    b.skip(6)?; // byte rate, block align
                    let bits = b.u16()?;
                    fmt = Some((format, channels, rate, bits));
                }
                b"data" => pcm = Some(body),
                b"cue " => {
                    // count, then 24-byte cue points; sample offset is the last u32 of a point.
                    if b.u32()? > 0 {
                        b.skip(20)?;
                        loop_start = Some(b.u32()?);
                    }
                }
                other => ignored_chunks.push(String::from_utf8_lossy(other).into_owned()),
            }
        }
        let Some((format, channels, sample_rate, bits)) = fmt else { return invalid(W, "missing fmt chunk") };
        let Some(pcm) = pcm else { return invalid(W, "missing data chunk") };
        if format != 1 {
            return Err(Error::Unsupported { what: W, detail: format!("format tag {format} (only PCM=1)") });
        }
        if channels == 0 || sample_rate == 0 {
            return invalid(W, "zero channels or sample rate");
        }
        let samples: Vec<f32> = match bits {
            8 => pcm.iter().map(|&s| (s as f32 - 128.0) / 128.0).collect(),
            16 => pcm.as_chunks::<2>().0.iter().map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect(),
            _ => return Err(Error::Unsupported { what: W, detail: format!("{bits}-bit PCM") }),
        };
        Ok(Wav { sample_rate, channels, bits, samples, loop_start, ignored_chunks })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(bits: u16, data: &[u8]) -> Vec<u8> {
        let mut v = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
        v.extend_from_slice(&16u32.to_le_bytes());
        v.extend_from_slice(&1u16.to_le_bytes());
        v.extend_from_slice(&1u16.to_le_bytes());
        v.extend_from_slice(&22050u32.to_le_bytes());
        v.extend_from_slice(&[0; 6]);
        v.extend_from_slice(&bits.to_le_bytes());
        v.extend_from_slice(b"data");
        v.extend_from_slice(&(data.len() as u32).to_le_bytes());
        v.extend_from_slice(data);
        v
    }

    #[test]
    fn eight_and_sixteen_bit() {
        let w = Wav::parse(&build(8, &[0, 128, 255])).unwrap();
        assert_eq!(w.samples, [-1.0, 0.0, 127.0 / 128.0]);
        let w = Wav::parse(&build(16, &[0, 0x80, 0, 0])).unwrap();
        assert_eq!(w.samples, [-1.0, 0.0]);
    }

    #[test]
    fn odd_chunk_without_pad_byte() {
        let mut d = build(8, &[1, 2, 3]);
        let riff_end = d.len();
        d.extend_from_slice(b"LIST\x04\0\0\0INFO");
        let w = Wav::parse(&d).unwrap();
        assert_eq!(w.frames(), 3);
        assert_eq!(w.ignored_chunks, ["LIST"]);
        d.insert(riff_end, 0); // properly padded variant
        assert_eq!(Wav::parse(&d).unwrap().ignored_chunks, ["LIST"]);
    }

    #[test]
    fn malformed() {
        assert!(Wav::parse(b"RIFF\0\0\0\0WAVE").is_err(), "no chunks");
        assert!(matches!(Wav::parse(&build(24, &[0; 6])), Err(Error::Unsupported { .. })));
        let full = build(8, &[1, 2, 3]);
        for len in 0..full.len() - 3 {
            assert!(Wav::parse(&full[..len]).is_err(), "len {len}");
        }
    }
}
