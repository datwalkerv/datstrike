//! Counter-Strike bot navigation mesh (`.nav`, magic 0xFEEDFACE), versions 1..=5
//! as written by the GoldSrc CS bot. Parsed fully so the file can be validated
//! end-to-end; bots themselves are out of MVP scope.

use crate::reader::Reader;
use crate::{invalid, Error, Result};

const W: &str = "nav";
pub const MAGIC: u32 = 0xFEED_FACE;

#[derive(Debug, Clone)]
pub struct NavArea {
    pub id: u32,
    pub flags: u8,
    pub min: [f32; 3],
    pub max: [f32; 3],
    pub ne_z: f32,
    pub sw_z: f32,
    /// Connected area ids per direction (N, E, S, W).
    pub connections: [Vec<u32>; 4],
    pub hiding_spots: Vec<[f32; 3]>,
    pub place: u16,
}

#[derive(Debug, Clone)]
pub struct Nav {
    pub version: u32,
    /// Size of the BSP this mesh was built against (staleness check).
    pub bsp_size: Option<u32>,
    pub places: Vec<String>,
    pub areas: Vec<NavArea>,
}

impl Nav {
    pub fn parse(data: &[u8]) -> Result<Nav> {
        let mut r = Reader::new(data, W);
        let magic = r.u32()?;
        if magic != MAGIC {
            return Err(Error::BadMagic { what: W, found: magic });
        }
        let version = r.u32()?;
        if !(1..=5).contains(&version) {
            return Err(Error::UnsupportedVersion { what: W, found: version });
        }
        let bsp_size = if version >= 4 { Some(r.u32()?) } else { None };
        let mut places = Vec::new();
        if version >= 5 {
            for _ in 0..r.u16()? {
                let len = r.u16()? as usize;
                places.push(crate::reader::cstr(r.bytes(len)?));
            }
        }
        let n = r.u32()? as usize;
        let mut areas = Vec::with_capacity(n.min(r.remaining() / 40));
        for _ in 0..n {
            areas.push(area(&mut r, version)?);
        }
        if r.remaining() != 0 {
            return invalid(W, format!("{} trailing bytes after {n} areas", r.remaining()));
        }
        Ok(Nav { version, bsp_size, places, areas })
    }
}

fn area(r: &mut Reader, version: u32) -> Result<NavArea> {
    let id = r.u32()?;
    let flags = if version >= 2 { r.u8()? } else { 0 };
    let min = r.vec3()?;
    let max = r.vec3()?;
    let ne_z = r.f32()?;
    let sw_z = r.f32()?;
    let mut connections: [Vec<u32>; 4] = Default::default();
    for dir in &mut connections {
        let c = r.u32()? as usize;
        if c > r.remaining() / 4 {
            return invalid(W, "connection count exceeds file");
        }
        for _ in 0..c {
            dir.push(r.u32()?);
        }
    }
    let mut hiding_spots = Vec::new();
    for _ in 0..r.u8()? {
        if version == 1 {
            hiding_spots.push(r.vec3()?);
        } else {
            r.skip(4)?; // spot id
            hiding_spots.push(r.vec3()?);
            r.skip(1)?; // flags
        }
    }
    if version < 3 {
        return invalid(W, "nav versions < 3 store approach areas differently; not supported");
    }
    for _ in 0..r.u8()? {
        r.skip(4 + 4 + 1 + 4 + 1)?; // here, prev, prevHow, next, nextHow
    }
    for _ in 0..r.u32()? {
        r.skip(4 + 1 + 4 + 1)?; // from id, from dir, to id, to dir
        let spots = r.u8()? as usize;
        r.skip(spots * 5)?; // spot id + t
    }
    let place = if version >= 5 { r.u16()? } else { 0 };
    Ok(NavArea { id, flags, min, max, ne_z, sw_z, connections, hiding_spots, place })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_errors() {
        assert!(matches!(Nav::parse(&[0; 8]), Err(Error::BadMagic { .. })));
        let mut d = MAGIC.to_le_bytes().to_vec();
        d.extend_from_slice(&9u32.to_le_bytes());
        assert!(matches!(Nav::parse(&d), Err(Error::UnsupportedVersion { found: 9, .. })));
    }

    #[test]
    fn empty_v5() {
        let mut d = MAGIC.to_le_bytes().to_vec();
        for v in [5u32, 1234] {
            d.extend_from_slice(&v.to_le_bytes());
        }
        d.extend_from_slice(&0u16.to_le_bytes());
        d.extend_from_slice(&0u32.to_le_bytes());
        let n = Nav::parse(&d).unwrap();
        assert_eq!((n.version, n.bsp_size, n.areas.len()), (5, Some(1234), 0));
        d.push(0);
        assert!(Nav::parse(&d).is_err(), "trailing byte");
    }
}
