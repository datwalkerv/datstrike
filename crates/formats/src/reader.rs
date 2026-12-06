//! Bounds-checked little-endian cursor over a byte slice.

use crate::{Error, Result};

#[derive(Clone)]
pub struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
    what: &'static str,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8], what: &'static str) -> Self {
        Reader { data, pos: 0, what }
    }

    /// A reader positioned at `offset`. Fails if `offset` is past the end.
    pub fn at(data: &'a [u8], offset: usize, what: &'static str) -> Result<Self> {
        if offset > data.len() {
            return Err(Error::Truncated { what, offset, len: 0 });
        }
        Ok(Reader { data, pos: offset, what })
    }

    pub fn pos(&self) -> usize {
        self.pos
    }

    pub fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }

    pub fn bytes(&mut self, len: usize) -> Result<&'a [u8]> {
        let s = slice(self.data, self.pos, len, self.what)?;
        self.pos += len;
        Ok(s)
    }

    pub fn skip(&mut self, len: usize) -> Result<()> {
        self.bytes(len).map(|_| ())
    }

    pub fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.bytes(N)?.try_into().expect("length checked"))
    }

    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }
    pub fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.array()?))
    }
    pub fn i16(&mut self) -> Result<i16> {
        Ok(i16::from_le_bytes(self.array()?))
    }
    pub fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }
    pub fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_le_bytes(self.array()?))
    }
    pub fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_le_bytes(self.array()?))
    }
    pub fn vec3(&mut self) -> Result<[f32; 3]> {
        Ok([self.f32()?, self.f32()?, self.f32()?])
    }
    pub fn i16x3(&mut self) -> Result<[i16; 3]> {
        Ok([self.i16()?, self.i16()?, self.i16()?])
    }

    /// Fixed-size, NUL-padded string field (latin-1 tolerant).
    pub fn cstr(&mut self, len: usize) -> Result<String> {
        Ok(cstr(self.bytes(len)?))
    }

    /// Count field that must be non-negative; returned as usize.
    pub fn count(&mut self) -> Result<usize> {
        let v = self.i32()?;
        if v < 0 {
            return crate::invalid(self.what, format!("negative count {v} at {}", self.pos - 4));
        }
        Ok(v as usize)
    }
}

/// Bounds-checked sub-slice.
pub fn slice<'a>(data: &'a [u8], offset: usize, len: usize, what: &'static str) -> Result<&'a [u8]> {
    match offset.checked_add(len) {
        Some(end) if end <= data.len() => Ok(&data[offset..end]),
        _ => Err(Error::Truncated { what, offset, len }),
    }
}

/// `count` records of `size` bytes starting at `offset`, checked for overflow.
pub fn records<'a>(
    data: &'a [u8],
    offset: usize,
    count: usize,
    size: usize,
    what: &'static str,
) -> Result<&'a [u8]> {
    let len = count.checked_mul(size).ok_or(Error::Truncated { what, offset, len: usize::MAX })?;
    slice(data, offset, len, what)
}

pub fn cstr(b: &[u8]) -> String {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    b[..end].iter().map(|&c| c as char).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_rejects_overrun() {
        let d = [1u8, 0, 0, 0, 0xff];
        let mut r = Reader::new(&d, "t");
        assert_eq!(r.u32().unwrap(), 1);
        assert_eq!(r.u8().unwrap(), 0xff);
        assert!(matches!(r.u8(), Err(Error::Truncated { .. })));
    }

    #[test]
    fn slice_overflow_is_error() {
        assert!(slice(&[0u8; 4], usize::MAX, 2, "t").is_err());
        assert!(records(&[0u8; 4], 0, usize::MAX, 8, "t").is_err());
    }

    #[test]
    fn cstr_stops_at_nul() {
        assert_eq!(cstr(b"abc\0def"), "abc");
        assert_eq!(cstr(b"abc"), "abc");
    }
}
