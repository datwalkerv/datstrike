//! Parsers for the asset formats DatStrike consumes.
//!
//! Every parser works on an in-memory byte slice, bounds-checks every read and
//! returns [`Error`] instead of panicking on malformed input. Parsed structures
//! are owned so they can be moved across threads / the WASM boundary.

pub mod bsp;
pub mod mdl;
pub mod miptex;
pub mod nav;
pub mod pak;
pub mod reader;
pub mod res;
pub mod spr;
pub mod tga;
pub mod wad;
pub mod wav;

use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// A read went past the end of the buffer.
    Truncated { what: &'static str, offset: usize, len: usize },
    BadMagic { what: &'static str, found: u32 },
    UnsupportedVersion { what: &'static str, found: u32 },
    /// Structurally readable but semantically invalid (bad index, bad count...).
    Invalid { what: &'static str, detail: String },
    /// A valid file that uses a feature we deliberately do not implement.
    Unsupported { what: &'static str, detail: String },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Truncated { what, offset, len } => {
                write!(f, "{what}: truncated (need {len} bytes at offset {offset})")
            }
            Error::BadMagic { what, found } => write!(f, "{what}: bad magic 0x{found:08x}"),
            Error::UnsupportedVersion { what, found } => {
                write!(f, "{what}: unsupported version {found}")
            }
            Error::Invalid { what, detail } => write!(f, "{what}: invalid: {detail}"),
            Error::Unsupported { what, detail } => write!(f, "{what}: unsupported: {detail}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn invalid<T>(what: &'static str, detail: impl Into<String>) -> Result<T> {
    Err(Error::Invalid { what, detail: detail.into() })
}
