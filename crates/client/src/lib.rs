//! DatStrike browser client.
//!
//! Portable modules (world building, visibility, camera math) compile and are
//! tested natively; the GPU and browser layer (`web`) is wasm32-only.

pub mod announcer;
pub mod camera;
pub mod effects;
pub mod lightpoint;
pub mod materials;
pub mod model;
pub mod net;
pub mod unpack;
pub mod player;
pub mod viewmodel;
pub mod vis;
pub mod world;

// Player animation lives in `sim` (the server poses hitboxes with it).
pub use sim::{anim, playeranim};

#[cfg(target_arch = "wasm32")]
mod web;
