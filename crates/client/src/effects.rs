//! Shot effects as plain state: bullet-hole decals, wall puffs, muzzle flashes, tracers, and
//! grenade explosions and smoke clouds.
//! `build` turns them into textured quads for the GPU pass (`web::effects_pass`); the images
//! come from one atlas (`Atlas`), built from the common pak's `spr/` and `dcl/` entries.

use formats::{miptex::MipTex, spr::Spr};
use glam::Vec3;
use std::ops::Range;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct EffectVertex {
    pub pos: [f32; 3],
    /// 0: world projection, 1: viewmodel projection (first-person muzzle flash).
    pub layer: f32,
    pub uv: [f32; 2],
    pub color: [f32; 4],
}

/// Most bullet holes kept; the oldest is replaced first.
pub const MAX_DECALS: usize = 256;
const PUFF_LIFE: f32 = 0.45;
const FLASH_LIFE: f32 = 0.05;
// GoldSrc tracer defaults: tracerspeed 6000, a short streak (tracerlength 0.8), starting
// traceroffset 30 units out, colour 0.8 0.8 0.4 at alpha 0.5.
const TRACER_SPEED: f32 = 6000.0;
const TRACER_LENGTH: f32 = 48.0;
const TRACER_WIDTH: f32 = 0.8;
pub const TRACER_OFFSET: f32 = 30.0;
const TRACER_COLOR: [f32; 4] = [0.8, 0.8, 0.4, 0.5];
/// A paintball in flight (Paintball Mod: `pbgun_velocity 2000`, a 2-unit ball, red for T, blue for CT).
const PAINT_SPEED: f32 = 2000.0;
const PAINT_LENGTH: f32 = 6.0;
const PAINT_WIDTH: f32 = 3.0;
const PAINT_COLORS: [[f32; 4]; 2] = [[1.0, 0.1, 0.1, 1.0], [0.15, 0.35, 1.0, 1.0]];
/// `paintball.spr` holds 18 splat frames per colour; the first two colours are red and blue.
const PAINT_FRAMES: usize = 18;
const EXPLOSION_FPS: f32 = 30.0;
// cs16-client EV_CreateSmoke: puffs at scale 5, opaque for 15 s, then fading 18/255 a second,
// gone at 30 s.
const SMOKE_SCALE: f32 = 5.0;
const SMOKE_FADE_AT: f32 = 15.0;
const SMOKE_FADE_RATE: f32 = 18.0 / 255.0;
const SMOKE_LIFE: f32 = 30.0;
/// Engine `FTENT_SPRANIMATELOOP`: looping temp entities step 10 frames a second.
const SMOKE_FPS: f32 = 10.0;
/// `atlas.explosions[BLACK_SMOKE..BLACK_SMOKE + 4]`: `black_smoke1-4.spr`.
pub const BLACK_SMOKE: usize = 3;
/// Decals sit this far off the wall so they don't z-fight with it.
const DECAL_OFFSET: f32 = 0.2;

/// One image packed into the atlas: its UV rectangle and size in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Image {
    pub uv: [f32; 4],
    pub size: [f32; 2],
}

/// All effect images in one RGBA texture (simple shelf packing).
pub struct Atlas {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub images: Vec<Image>,
    pub decals: Range<usize>,
    /// The HE scorch marks (`{scorch1`, `{scorch2`).
    pub scorch: Range<usize>,
    /// Frames of each muzzle flash sprite.
    pub flashes: Vec<Range<usize>>,
    pub puff: Range<usize>,
    /// Explosion sprites (`fexplo`, `eexplo`, `zerogxplode`), the smoke puff (`gas_puff_01`) and
    /// the C4's LED (`ledglow`).
    pub explosions: Vec<Range<usize>>,
    pub smoke: Range<usize>,
    pub glow: Range<usize>,
    /// Paint splats, red (T) and blue (CT).
    pub paint: [Range<usize>; 2],
    /// A small white image for tracers.
    pub white: usize,
}

const ATLAS_WIDTH: u32 = 1024;

impl Atlas {
    /// `flashes`: muzzle flash sprites; `puff`: the wall puff sprite; `explosions`/`smoke`: the
    /// grenade sprites; `decals`/`scorches`: `{shot`/`{scorch` miptex lumps; `paint`: `paintball.spr`.
    pub fn build(flashes: &[&[u8]], puff: &[u8], explosions: &[&[u8]], smoke: &[u8], glow: &[u8], paint: &[u8], decals: &[&[u8]], scorches: &[&[u8]]) -> Result<Atlas, String> {
        let mut pics: Vec<(u32, u32, Vec<u8>)> = Vec::new();
        let decal = |lumps: &[&[u8]], pics: &mut Vec<(u32, u32, Vec<u8>)>| -> Result<Range<usize>, String> {
            let start = pics.len();
            for d in lumps {
                let mt = MipTex::parse(d).map_err(|e| e.to_string())?;
                let data = mt.data.as_ref().ok_or("decal without pixels")?;
                // GoldSrc '{' decals: the palette's last colour, with the pixel index as coverage
                // (boosted: at most ~57% in `{shot`, too faint on dust2's dark walls).
                let c = &data.palette[765..768];
                let rgba = data.mips[0].iter().flat_map(|&i| [c[0], c[1], c[2], (i as f32 * 1.6).min(255.0) as u8]).collect();
                pics.push((mt.width, mt.height, rgba));
            }
            Ok(start..pics.len())
        };
        let decals = decal(decals, &mut pics)?;
        let scorch = decal(scorches, &mut pics)?;
        let sprite = |raw: &[u8], pics: &mut Vec<(u32, u32, Vec<u8>)>| -> Result<Range<usize>, String> {
            let s = Spr::parse(raw).map_err(|e| e.to_string())?;
            let start = pics.len();
            for (i, f) in s.frames.iter().enumerate() {
                pics.push((f.width, f.height, s.rgba(i).expect("frame exists")));
            }
            Ok(start..pics.len())
        };
        let flashes = flashes.iter().map(|f| sprite(f, &mut pics)).collect::<Result<Vec<_>, _>>()?;
        let puff = sprite(puff, &mut pics)?;
        let explosions = explosions.iter().map(|f| sprite(f, &mut pics)).collect::<Result<Vec<_>, _>>()?;
        let smoke = sprite(smoke, &mut pics)?;
        let glow = sprite(glow, &mut pics)?;
        // Only the red and blue splats are used (the sprite has 127 frames).
        let mut all = sprite(paint, &mut pics)?;
        pics.truncate(all.start + all.len().min(2 * PAINT_FRAMES));
        all.end = pics.len();
        let paint = [all.start..all.end.min(all.start + PAINT_FRAMES), (all.start + PAINT_FRAMES).min(all.end)..all.end];
        let white = pics.len();
        pics.push((4, 4, vec![255; 64]));

        // Shelf packing, 1 px apart so linear filtering doesn't bleed between images.
        let (mut x, mut y, mut shelf) = (0u32, 0u32, 0u32);
        let mut placed = Vec::with_capacity(pics.len());
        for (w, h, _) in &pics {
            if x + w > ATLAS_WIDTH {
                (x, y, shelf) = (0, y + shelf + 1, 0);
            }
            placed.push((x, y));
            x += w + 1;
            shelf = shelf.max(*h);
        }
        let height = (y + shelf).next_power_of_two();
        let mut rgba = vec![0u8; (ATLAS_WIDTH * height * 4) as usize];
        let mut images = Vec::with_capacity(pics.len());
        for ((w, h, px), (x, y)) in pics.iter().zip(placed) {
            for row in 0..*h {
                let src = (row * w * 4) as usize;
                let dst = (((y + row) * ATLAS_WIDTH + x) * 4) as usize;
                rgba[dst..dst + (*w * 4) as usize].copy_from_slice(&px[src..src + (*w * 4) as usize]);
            }
            let (aw, ah) = (ATLAS_WIDTH as f32, height as f32);
            images.push(Image { uv: [x as f32 / aw, y as f32 / ah, (x + w) as f32 / aw, (y + h) as f32 / ah], size: [*w as f32, *h as f32] });
        }
        Ok(Atlas { width: ATLAS_WIDTH, height, rgba, images, decals, scorch, flashes, puff, explosions, smoke, glow, paint, white })
    }
}

struct Decal {
    center: Vec3,
    /// Half extents along the wall (already rotated).
    u: Vec3,
    v: Vec3,
    image: usize,
}

struct Puff {
    pos: Vec3,
    vel: Vec3,
    age: f32,
}

struct Flash {
    pos: Vec3,
    size: f32,
    image: usize,
    roll: f32,
    view: bool,
    age: f32,
}

/// An animated additive sprite played once (CS `TE_EXPLOSION`, `TE_SPRITE`, `TE_GLOWSPRITE`):
/// atlas images `frames`, `fps` a second, at `brightness`.
struct Explosion {
    pos: Vec3,
    frames: Range<usize>,
    scale: f32,
    fps: f32,
    brightness: f32,
    age: f32,
}

struct Smoke {
    pos: Vec3,
    vel: Vec3,
    grey: f32,
    age: f32,
}

struct Tracer {
    from: Vec3,
    dir: Vec3,
    length: f32,
    age: f32,
    /// A paintball of this colour (0 red, 1 blue) instead of a bullet tracer.
    paint: Option<usize>,
}

impl Tracer {
    /// Speed, streak length, width and colour.
    fn look(&self) -> (f32, f32, f32, [f32; 4]) {
        match self.paint {
            None => (TRACER_SPEED, TRACER_LENGTH, TRACER_WIDTH, TRACER_COLOR),
            Some(c) => (PAINT_SPEED, PAINT_LENGTH, PAINT_WIDTH, PAINT_COLORS[c.min(1)]),
        }
    }
}

#[derive(Default)]
pub struct Effects {
    decals: Vec<Decal>,
    next_decal: usize,
    puffs: Vec<Puff>,
    flashes: Vec<Flash>,
    tracers: Vec<Tracer>,
    explosions: Vec<Explosion>,
    smoke: Vec<Smoke>,
    rng: u32,
}

/// Vertex ranges of the last `build`: alpha-blended (decals), additive world, additive viewmodel.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Batches {
    pub alpha: Range<u32>,
    pub additive: Range<u32>,
    pub view: Range<u32>,
}

/// Two unit vectors spanning the plane with normal `n`.
fn plane_axes(n: Vec3) -> (Vec3, Vec3) {
    let up = if n.z.abs() > 0.9 { Vec3::X } else { Vec3::Z };
    let u = up.cross(n).normalize();
    (u, n.cross(u))
}

impl Effects {
    fn random(&mut self) -> f32 {
        self.rng = self.rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.rng >> 8) as f32 / (1u32 << 24) as f32
    }

    /// A new round: clear the bullet holes and smoke (CS `CleanUpMap`).
    pub fn clear_decals(&mut self) {
        self.decals.clear();
        self.next_decal = 0;
        self.smoke.clear();
    }

    /// An HE grenade went off at `pos` (ReGameDLL `Explode3`): the fireball 20 units up, and
    /// the second explosion sprite up to 64 units off to the side.
    /// An HE grenade's scorch mark on the surface at `point` (CS Explode3 `UTIL_DecalTrace`).
    pub fn scorch(&mut self, atlas: &Atlas, point: Vec3, normal: Vec3) {
        self.decal(atlas, atlas.scorch.clone(), point, normal.normalize_or(Vec3::Z));
    }

    /// One of `images` flat on the surface at `point`, randomly turned; the oldest goes when full.
    fn decal(&mut self, atlas: &Atlas, images: Range<usize>, point: Vec3, n: Vec3) {
        let pick = self.random();
        let image = images.start + ((pick * images.len() as f32) as usize).min(images.len().saturating_sub(1));
        let size = atlas.images.get(image).map_or([16.0, 16.0], |i| i.size);
        let (a, b) = plane_axes(n);
        let (s, c) = (self.random() * std::f32::consts::TAU).sin_cos();
        let (u, v) = (a * c + b * s, b * c - a * s);
        let decal = Decal { center: point + n * DECAL_OFFSET, u: u * size[0] * 0.5, v: v * size[1] * 0.5, image };
        if self.decals.len() < MAX_DECALS {
            self.decals.push(decal);
        } else {
            self.decals[self.next_decal] = decal;
        }
        self.next_decal = (self.next_decal + 1) % MAX_DECALS;
    }

    pub fn explosion(&mut self, atlas: &Atlas, pos: Vec3) {
        if atlas.explosions.len() < 2 {
            return;
        }
        self.sprite(atlas.explosions[0].clone(), pos + Vec3::Z * 20.0, 2.5, EXPLOSION_FPS, 1.0);
        let off = Vec3::new(self.random() * 128.0 - 64.0, self.random() * 128.0 - 64.0, 30.0 + self.random() * 5.0);
        self.sprite(atlas.explosions[1].clone(), pos + off, 3.0, EXPLOSION_FPS, 1.0);
    }

    /// The C4 went off at `pos` (ReGameDLL `Explode2`): four `TE_SPRITE` fireballs at scale
    /// 15.1 (`(dmg - 275) * 0.6` written as a byte), one 10 units under it and three up to 512
    /// units around; temp sprites animate at 10 fps.
    pub fn bomb_explosion(&mut self, atlas: &Atlas, pos: Vec3) {
        if atlas.explosions.len() < 3 {
            return;
        }
        const SCALE: f32 = 15.1;
        self.sprite(atlas.explosions[0].clone(), pos - Vec3::Z * 10.0, SCALE, 10.0, 150.0 / 255.0);
        for (sprite, brightness) in [(1, 150.0), (0, 150.0), (2, 17.0)] {
            let off = Vec3::new(self.random() * 1024.0 - 512.0, self.random() * 1024.0 - 512.0, self.random() * 20.0 - 10.0);
            self.sprite(atlas.explosions[sprite].clone(), pos + off, SCALE, 10.0, brightness / 255.0);
        }
    }

    /// The planted C4's LED blinks (`TE_GLOWSPRITE`: 0.1 s, scale 0.3).
    pub fn glow(&mut self, atlas: &Atlas, pos: Vec3) {
        let n = atlas.glow.len().max(1) as f32;
        self.sprite(atlas.glow.clone(), pos, 0.3, n / 0.1, 1.0);
    }

    fn sprite(&mut self, frames: Range<usize>, pos: Vec3, scale: f32, fps: f32, brightness: f32) {
        self.explosions.push(Explosion { pos, frames, scale, fps, brightness, age: 0.0 });
    }

    /// A smoke grenade went off at `pos` (cs16-client `EV_CreateSmoke`): 20 light grey puffs,
    /// the first on it and the rest up to 100 units around, 30 units up, drifting slowly. Then
    /// ReGameDLL `SG_Smoke` sends a dark puff 0.1 s later and every 1 s after, 22 in all.
    pub fn smoke(&mut self, atlas: &Atlas, pos: Vec3) {
        for k in 0..22 {
            let pick = (self.random() * 4.0) as usize;
            let Some(frames) = atlas.explosions.get(BLACK_SMOKE + pick.min(3)).cloned() else { break };
            // Additive, renderamt 100-180, grey 155-175, scale 1, 25 fps.
            let b = (100.0 + self.random() * 80.0) / 255.0 * (155.0 + self.random() * 20.0) / 255.0;
            // shortcut: no EV_WallPuff_Wind drift (a few units); add it if the puffs look static.
            self.sprite(frames, pos, 1.0, 25.0, b);
            self.explosions.last_mut().expect("just pushed").age = -(0.1 + k as f32);
        }
        for i in 0..20 {
            let (dx, dy) = if i == 0 { (0.0, 0.0) } else { (self.random() * 200.0 - 100.0, self.random() * 200.0 - 100.0) };
            let vel = Vec3::new(self.random() * 10.0 - 5.0, self.random() * 10.0 - 5.0, 0.0);
            let grey = (210.0 + self.random() * 20.0) / 255.0;
            self.smoke.push(Smoke { pos: pos + Vec3::new(dx, dy, 30.0), vel, grey, age: 0.0 });
        }
    }

    /// A bullet struck the world at `point` (surface normal `normal`): hole and puff.
    pub fn impact(&mut self, atlas: &Atlas, point: Vec3, normal: Vec3) {
        let n = normal.normalize_or(Vec3::Z);
        self.decal(atlas, atlas.decals.clone(), point, n);
        let vel = n * 12.0 + Vec3::Z * 8.0;
        self.puffs.push(Puff { pos: point + n * 2.0, vel, age: 0.0 });
    }

    /// A muzzle flash at `pos`, `size` units across; `view`: on the first-person weapon.
    pub fn flash(&mut self, atlas: &Atlas, pos: Vec3, size: f32, view: bool) {
        if atlas.flashes.is_empty() {
            return;
        }
        let sprite = &atlas.flashes[((self.random() * atlas.flashes.len() as f32) as usize).min(atlas.flashes.len() - 1)];
        let image = sprite.start + ((self.random() * sprite.len() as f32) as usize).min(sprite.len().saturating_sub(1));
        let roll = self.random() * std::f32::consts::TAU;
        self.flashes.push(Flash { pos, size, image, roll, view, age: 0.0 });
    }

    /// A tracer from `from` to `to`.
    /// `paint`: a paintball of that colour (0 red, 1 blue) flying the line instead of a tracer.
    pub fn tracer(&mut self, from: Vec3, to: Vec3, paint: Option<usize>) {
        let d = to - from;
        let length = d.length();
        if length > 1.0 {
            self.tracers.push(Tracer { from, dir: d / length, length, age: 0.0, paint });
        }
    }

    /// A paintball burst on the wall (Paintball Mod `paint_splat`): a splat of its colour, no hole or puff.
    pub fn splat(&mut self, atlas: &Atlas, point: Vec3, normal: Vec3, paint: usize) {
        self.decal(atlas, atlas.paint[paint.min(1)].clone(), point, normal.normalize_or(Vec3::Z));
    }

    /// Age everything by `dt` and drop what has finished (decals stay until replaced).
    pub fn advance(&mut self, dt: f32) {
        let dt = dt.max(0.0);
        for p in &mut self.puffs {
            p.age += dt;
            p.pos += p.vel * dt;
        }
        self.puffs.retain(|p| p.age < PUFF_LIFE);
        for f in &mut self.flashes {
            f.age += dt;
        }
        self.flashes.retain(|f| f.age < FLASH_LIFE);
        for e in &mut self.explosions {
            e.age += dt;
        }
        self.explosions.retain(|e| e.age * e.fps < e.frames.len() as f32);
        for s in &mut self.smoke {
            s.age += dt;
            s.pos += s.vel * dt;
        }
        self.smoke.retain(|s| s.age < SMOKE_LIFE);
        for t in &mut self.tracers {
            t.age += dt;
        }
        // Gone once the tail has passed the end.
        self.tracers.retain(|t| {
            let (speed, len, ..) = t.look();
            t.age * speed - len < t.length
        });
    }

    pub fn decal_count(&self) -> usize {
        self.decals.len()
    }

    /// Quads for this frame, seen from `eye` with camera axes `right`/`up` (world space). Six
    /// vertices per quad, grouped as `Batches`. `view_muzzle`: where the first-person weapon's
    /// muzzle is this frame; its flashes stay on it as the view moves (as in CS).
    #[allow(clippy::too_many_arguments)]
    pub fn build(&self, atlas: &Atlas, eye: Vec3, right: Vec3, up: Vec3, view_muzzle: Option<Vec3>, out: &mut Vec<EffectVertex>) -> Batches {
        out.clear();
        let quad = |out: &mut Vec<EffectVertex>, c: Vec3, u: Vec3, v: Vec3, image: usize, color: [f32; 4], layer: f32| {
            let Some(img) = atlas.images.get(image) else { return };
            let [u0, v0, u1, v1] = img.uv;
            let corner = |p: Vec3, uv: [f32; 2]| EffectVertex { pos: p.to_array(), layer, uv, color };
            let (a, b, cc, d) = (corner(c - u + v, [u0, v0]), corner(c + u + v, [u1, v0]), corner(c + u - v, [u1, v1]), corner(c - u - v, [u0, v1]));
            out.extend_from_slice(&[a, b, cc, a, cc, d]);
        };
        let n = |out: &Vec<EffectVertex>| out.len() as u32;

        let a0 = n(out);
        for d in &self.decals {
            quad(out, d.center, d.u, d.v, d.image, [1.0; 4], 0.0);
        }
        // Smoke, farthest first so the nearer puffs blend over it.
        let mut smoke: Vec<&Smoke> = self.smoke.iter().collect();
        smoke.sort_by(|a, b| b.pos.distance_squared(eye).total_cmp(&a.pos.distance_squared(eye)));
        for s in smoke {
            let frame = atlas.smoke.start + (s.age * SMOKE_FPS) as usize % atlas.smoke.len().max(1);
            let Some(img) = atlas.images.get(frame) else { break };
            let half = img.size[0] * SMOKE_SCALE * 0.5;
            let a = (1.0 - (s.age - SMOKE_FADE_AT).max(0.0) * SMOKE_FADE_RATE).max(0.0);
            quad(out, s.pos, right * half, up * half, frame, [s.grey, s.grey, s.grey, a], 0.0);
        }
        let alpha = a0..n(out);

        for p in &self.puffs {
            let t = p.age / PUFF_LIFE;
            let frame = atlas.puff.start + ((t * atlas.puff.len() as f32) as usize).min(atlas.puff.len().saturating_sub(1));
            // Faint grey dust that grows and fades (additive, so it must stay dim).
            let half = 4.0 + 6.0 * t;
            let k = 0.22 * (1.0 - t);
            quad(out, p.pos, right * half, up * half, frame, [k, k, k, 1.0], 0.0);
        }
        for e in self.explosions.iter().filter(|e| e.age >= 0.0) {
            let frame = e.frames.start + ((e.age * e.fps) as usize).min(e.frames.len().saturating_sub(1));
            let Some(img) = atlas.images.get(frame) else { continue };
            let b = e.brightness;
            quad(out, e.pos, right * img.size[0] * e.scale * 0.5, up * img.size[1] * e.scale * 0.5, frame, [b, b, b, 1.0], 0.0);
        }
        for t in &self.tracers {
            let (speed, len, width, color) = t.look();
            let head = (t.age * speed).min(t.length);
            let tail = (t.age * speed - len).max(0.0);
            if head <= tail {
                continue;
            }
            let (a, b) = (t.from + t.dir * tail, t.from + t.dir * head);
            let mid = (a + b) * 0.5;
            // Face the camera: widen across the view direction.
            let side = t.dir.cross(eye - mid).normalize_or(up) * width * 0.5;
            quad(out, mid, side, (b - a) * 0.5, atlas.white, color, 0.0);
        }
        let flash = |out: &mut Vec<EffectVertex>, f: &Flash| {
            let (s, c) = f.roll.sin_cos();
            let half = f.size * 0.5;
            let pos = if f.view { view_muzzle.unwrap_or(f.pos) } else { f.pos };
            quad(out, pos, (right * c + up * s) * half, (up * c - right * s) * half, f.image, [1.0; 4], if f.view { 1.0 } else { 0.0 });
        };
        for f in self.flashes.iter().filter(|f| !f.view) {
            flash(out, f);
        }
        let additive = alpha.end..n(out);
        for f in self.flashes.iter().filter(|f| f.view) {
            flash(out, f);
        }
        let view = additive.end..n(out);
        Batches { alpha, additive, view }
    }
}

/// The planted C4's beeps (ReGameDLL `C4Think`) between `from` (exclusive) and `to` seconds
/// after the plant: one every 1.4 s from 0.5 s, each with the sound of its wave (0..=4). A new
/// wave starts at the plant, then after `timer / 4` s (integer seconds), each wave 0.9 times
/// shorter than the last; after the fifth the sound stays.
pub fn c4_beeps(from: f32, to: f32, timer: u32) -> Vec<usize> {
    let mut waves = vec![0.0f32];
    let mut interval = (timer / 4) as f32;
    for _ in 0..4 {
        waves.push(waves.last().unwrap() + interval);
        interval *= 0.9;
    }
    let first = (((from - 0.5) / 1.4).floor() + 1.0).max(0.0) as u32;
    (first..).map(|k| 0.5 + 1.4 * k as f32).take_while(|&b| b <= to).filter(|&b| b > from).map(|b| waves.iter().rposition(|&w| w <= b).unwrap_or(0)).collect()
}

/// The planted C4's LED blinks (every 2 s from 2 s) between `from` (exclusive) and `to`.
pub fn c4_blinks(from: f32, to: f32) -> usize {
    let n = |t: f32| (t / 2.0).floor().max(0.0) as usize;
    n(to) - n(from).min(n(to))
}

/// Flashbang blindness (CS `UTIL_ScreenFade` with `FFADE_IN`): white at `alpha` for `hold`
/// seconds, then fading out linearly over `fade`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Blind {
    hold: f32,
    fade: f32,
    left: f32,
    alpha: f32,
}

impl Blind {
    /// A new flash; while one still holds at full white, its hold adds on (CS `RadiusFlash`).
    pub fn flash(&mut self, hold: f32, fade: f32, alpha: u8) {
        let alpha = alpha as f32 / 255.0;
        let (mut hold, mut fade) = (hold, fade);
        if self.hold > 0.0 && self.alpha >= 1.0 {
            hold += self.hold;
            fade = fade.max(self.fade);
        }
        *self = Blind { hold, fade, left: fade, alpha: alpha.max(if self.opacity() > 0.0 { self.alpha } else { 0.0 }) };
    }

    pub fn advance(&mut self, dt: f32) {
        if self.hold > 0.0 {
            self.hold = (self.hold - dt).max(0.0);
        } else {
            self.left = (self.left - dt).max(0.0);
        }
    }

    pub fn opacity(&self) -> f32 {
        if self.hold > 0.0 {
            self.alpha
        } else if self.fade > 0.0 {
            self.alpha * self.left / self.fade
        } else {
            0.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tiny atlas without asset files: 2 decals, one 2-frame flash, a 3-frame puff.
    fn atlas() -> Atlas {
        let img = |w: f32| Image { uv: [0.0, 0.0, 0.1, 0.1], size: [w, w] };
        Atlas {
            width: 8,
            height: 8,
            rgba: vec![0; 256],
            images: vec![img(16.0), img(16.0), img(48.0), img(48.0), img(72.0), img(72.0), img(72.0), img(4.0), img(80.0), img(80.0), img(64.0), img(32.0), img(96.0), img(96.0)],
            decals: 0..2,
            scorch: 12..14,
            flashes: std::iter::once(2..4).collect(),
            puff: 4..7,
            white: 7,
            // fexplo, eexplo, zerogxplode, then black_smoke1-4 (BLACK_SMOKE).
            explosions: vec![8..9, 9..10, 8..9, 9..10, 9..10, 9..10, 9..10],
            smoke: 10..11,
            glow: 11..12,
            paint: [0..1, 1..2],
        }
    }

    #[test]
    fn decals_are_capped_and_sit_on_the_wall() {
        let a = atlas();
        let mut e = Effects::default();
        for i in 0..MAX_DECALS + 10 {
            e.impact(&a, Vec3::new(i as f32, 0.0, 0.0), Vec3::Y);
        }
        assert_eq!(e.decal_count(), MAX_DECALS);
        let mut out = Vec::new();
        let b = e.build(&a, Vec3::new(0.0, 100.0, 0.0), Vec3::X, Vec3::Z, None, &mut out);
        assert_eq!(b.alpha.len(), MAX_DECALS * 6);
        // Every decal vertex is just off the wall (y = 0), on the normal's side.
        assert!(out[b.alpha.start as usize..b.alpha.end as usize].iter().all(|v| (v.pos[1] - DECAL_OFFSET).abs() < 1e-4));
    }

    #[test]
    fn scorch_lies_on_the_floor_with_a_scorch_image() {
        let a = atlas();
        let mut e = Effects::default();
        e.scorch(&a, Vec3::new(5.0, 5.0, 0.0), Vec3::Z);
        let mut out = Vec::new();
        let b = e.build(&a, Vec3::new(0.0, 0.0, 100.0), Vec3::X, Vec3::Y, None, &mut out);
        let quad = &out[b.alpha.start as usize..b.alpha.end as usize];
        assert_eq!(quad.len(), 6);
        assert!(quad.iter().all(|v| (v.pos[2] - DECAL_OFFSET).abs() < 1e-4), "flat on the floor");
        let span = quad.iter().map(|v| (v.pos[0] - 5.0).abs().max((v.pos[1] - 5.0).abs())).fold(0.0, f32::max);
        assert!(span > 40.0, "96-pixel scorch, not a 16-pixel hole: {span}");
    }

    #[test]
    fn puffs_flashes_and_tracers_expire() {
        let a = atlas();
        let mut e = Effects::default();
        e.impact(&a, Vec3::ZERO, Vec3::Z);
        e.flash(&a, Vec3::ZERO, 10.0, false);
        e.flash(&a, Vec3::ZERO, 4.0, true);
        e.tracer(Vec3::ZERO, Vec3::new(1000.0, 0.0, 0.0), None);
        let mut out = Vec::new();
        e.advance(0.01);
        let b = e.build(&a, Vec3::new(0.0, -100.0, 0.0), Vec3::X, Vec3::Z, None, &mut out);
        assert_eq!(b.additive.len(), 3 * 6, "puff, tracer, world flash");
        assert_eq!(b.view.len(), 6, "first-person flash");
        assert!(out[b.view.start as usize..].iter().all(|v| v.layer == 1.0));
        e.advance(FLASH_LIFE);
        let b = e.build(&a, Vec3::new(0.0, -100.0, 0.0), Vec3::X, Vec3::Z, None, &mut out);
        assert_eq!((b.additive.len(), b.view.len()), (2 * 6, 0), "flashes are gone");
        e.advance(1.0);
        let b = e.build(&a, Vec3::new(0.0, -100.0, 0.0), Vec3::X, Vec3::Z, None, &mut out);
        assert_eq!(b.additive.len(), 0, "puff and tracer are gone");
        assert_eq!(e.decal_count(), 1, "holes stay");
    }

    #[test]
    fn explosions_play_once_and_smoke_lasts_30_seconds() {
        let a = atlas();
        let mut e = Effects::default();
        e.explosion(&a, Vec3::ZERO);
        e.smoke(&a, Vec3::ZERO);
        let mut out = Vec::new();
        let b = e.build(&a, Vec3::new(0.0, -1000.0, 0.0), Vec3::X, Vec3::Z, None, &mut out);
        assert_eq!((b.alpha.len(), b.additive.len()), (20 * 6, 2 * 6));
        e.advance(1.0);
        let b = e.build(&a, Vec3::new(0.0, -1000.0, 0.0), Vec3::X, Vec3::Z, None, &mut out);
        assert_eq!((b.alpha.len(), b.additive.len()), (20 * 6, 0), "the explosion is over, the smoke is not");
        e.advance(20.0);
        e.build(&a, Vec3::new(0.0, -1000.0, 0.0), Vec3::X, Vec3::Z, None, &mut out);
        assert!(out.iter().all(|v| (v.color[3] - (1.0 - 6.0 * 18.0 / 255.0)).abs() < 1e-4), "fading at 21 s");
        e.advance(10.0);
        assert_eq!(e.build(&a, Vec3::new(0.0, -1000.0, 0.0), Vec3::X, Vec3::Z, None, &mut out).alpha.len(), 0);
    }

    #[test]
    fn smoke_vents_a_dark_puff_every_second_22_times() {
        let a = atlas();
        let mut e = Effects::default();
        e.smoke(&a, Vec3::ZERO);
        let mut out = Vec::new();
        let mut additive = |e: &mut Effects, dt: f32| {
            e.advance(dt);
            e.build(&a, Vec3::new(0.0, -1000.0, 0.0), Vec3::X, Vec3::Z, None, &mut out).additive.len() / 6
        };
        assert_eq!(additive(&mut e, 0.0), 0, "none before 0.1 s");
        assert_eq!(additive(&mut e, 0.12), 1);
        assert_eq!(additive(&mut e, 0.5), 0, "a 1-frame test sprite is gone at 25 fps");
        assert_eq!(additive(&mut e, 0.5), 1, "the next one at 1.1 s");
        assert_eq!(additive(&mut e, 20.0), 1, "the 22nd at 21.1 s");
        assert_eq!(additive(&mut e, 1.0), 0);
        assert_eq!(e.explosions.len(), 0, "all 22 spent");
    }

    #[test]
    fn c4_beeps_every_1_4_seconds_through_five_waves() {
        assert_eq!(c4_beeps(0.0, 3.0, 45), vec![0, 0], "0.5 and 1.9 (3.3 is later)");
        let all = c4_beeps(-1.0, 45.0, 45);
        assert_eq!(all.len(), 32);
        // Waves start at 0, 11, 20.9, 29.81 and 37.829 s.
        // Beep k is at 0.5 + 1.4 k: 7 at 10.3 s, 8 at 11.7 s, ... 27 at 38.3 s.
        assert_eq!([7, 8, 14, 15, 20, 21, 26, 27].map(|k| all[k]), [0, 1, 1, 2, 2, 3, 3, 4]);
        assert_eq!(c4_beeps(10.0, 10.0, 45), Vec::<usize>::new());
        assert_eq!((c4_blinks(0.0, 1.9), c4_blinks(1.9, 2.1), c4_blinks(0.0, 45.0)), (0, 1, 22));
    }

    #[test]
    fn blindness_holds_fades_and_stacks() {
        let mut b = Blind::default();
        assert_eq!(b.opacity(), 0.0);
        b.flash(1.0, 2.0, 255);
        b.advance(0.5);
        assert_eq!(b.opacity(), 1.0);
        b.flash(1.0, 1.0, 200);
        b.advance(1.4);
        assert_eq!(b.opacity(), 1.0, "the remaining 0.5 s of hold added on, alpha kept at the max");
        b.advance(0.2);
        b.advance(1.0);
        assert!((b.opacity() - 0.5).abs() < 1e-5, "halfway through the longer 2 s fade: {}", b.opacity());
        b.advance(5.0);
        assert_eq!(b.opacity(), 0.0);
    }

    #[test]
    fn first_person_flash_follows_the_gun() {
        let a = atlas();
        let mut e = Effects::default();
        e.flash(&a, Vec3::ZERO, 4.0, true);
        let mut out = Vec::new();
        let moved = Vec3::new(100.0, 50.0, 0.0);
        let b = e.build(&a, Vec3::new(0.0, -100.0, 0.0), Vec3::X, Vec3::Z, Some(moved), &mut out);
        let c = out[b.view.start as usize..b.view.end as usize].iter().fold(Vec3::ZERO, |s, v| s + Vec3::from(v.pos)) / 6.0;
        assert!(c.distance(moved) < 1e-3, "flash at {c}, gun at {moved}");
    }

    #[test]
    fn tracer_head_stops_at_the_impact() {
        let a = atlas();
        let mut e = Effects::default();
        e.tracer(Vec3::ZERO, Vec3::new(300.0, 0.0, 0.0), None);
        e.advance(0.045); // head would be at 270 units
        let mut out = Vec::new();
        e.build(&a, Vec3::new(0.0, -100.0, 0.0), Vec3::X, Vec3::Z, None, &mut out);
        let max_x = out.iter().map(|v| v.pos[0]).fold(f32::MIN, f32::max);
        assert!((max_x - 270.0).abs() < 1e-3, "{max_x}");
        e.advance(0.1);
        e.build(&a, Vec3::new(0.0, -100.0, 0.0), Vec3::X, Vec3::Z, None, &mut out);
        assert!(out.iter().all(|v| v.pos[0] <= 300.0 + 1e-3), "never past the wall");
    }

    #[test]
    fn atlas_from_real_assets() {
        let base = format!("{}/../../assets", env!("CARGO_MANIFEST_DIR"));
        let read = |p: &str| std::fs::read(format!("{base}/{p}")).ok();
        let (Some(f1), Some(puff), Some(fexplo), Some(eexplo), Some(smoke), Some(wad)) = (read("sprites/muzzleflash1.spr"), read("sprites/wall_puff1.spr"), read("sprites/fexplo.spr"), read("sprites/eexplo.spr"), read("sprites/gas_puff_01.spr"), read("decals.wad")) else {
            eprintln!("SKIP: effect assets not present");
            return;
        };
        let wad = formats::wad::Wad::parse(&wad).unwrap();
        let shot = wad.raw(wad.find("{shot1").unwrap());
        let scorch = wad.raw(wad.find("{scorch1").unwrap());
        // Every sprite the game packs (EFFECT_SPRITES), so the height check is the real one.
        let all: Vec<Vec<u8>> = sim::weapons::EFFECT_SPRITES.iter().map(|n| read(&format!("sprites/{n}")).unwrap_or_else(|| panic!("{n}"))).collect();
        let r: Vec<&[u8]> = all.iter().map(|v| v.as_slice()).collect();
        let full = Atlas::build(&r[0..3], r[3], &[r[4], r[5], r[6], r[9], r[10], r[11], r[12]], r[7], r[8], r[13], &[shot], &[scorch]).unwrap();
        assert_eq!((full.paint[0].len(), full.paint[1].len()), (PAINT_FRAMES, PAINT_FRAMES), "red and blue splats");
        assert!(full.height <= 2048, "all effects fit WebGL2's minimum texture size: {}", full.height);
        assert_eq!(full.explosions[BLACK_SMOKE].len(), 30, "black_smoke1 frames");
        let a = Atlas::build(&[&f1], &puff, &[&fexplo, &eexplo], &smoke, &puff, &puff, &[shot], &[scorch]).unwrap();
        assert_eq!((a.explosions[0].len(), a.explosions[1].len(), a.smoke.len()), (30, 25, 2));
        assert!(a.height <= 2048, "fits WebGL2's minimum texture size: {}", a.height);
        assert_eq!((a.decals.len(), a.scorch.len()), (1, 1));
        assert_eq!(a.images[a.scorch.start].size, [96.0, 96.0]);
        assert_eq!(a.flashes.len(), 1);
        assert!(a.puff.len() >= 2);
        assert_eq!(a.rgba.len(), (a.width * a.height * 4) as usize);
        // The hole is dark and partly covered in the middle, clear at the corner.
        let img = a.images[0];
        let px = |fx: f32, fy: f32| {
            let x = (img.uv[0] + (img.uv[2] - img.uv[0]) * fx) * a.width as f32;
            let y = (img.uv[1] + (img.uv[3] - img.uv[1]) * fy) * a.height as f32;
            let i = ((y as u32 * a.width + x as u32) * 4) as usize;
            [a.rgba[i], a.rgba[i + 1], a.rgba[i + 2], a.rgba[i + 3]]
        };
        assert!(px(0.5, 0.5)[3] > 50 && px(0.5, 0.5)[0] < 30, "centre {:?}", px(0.5, 0.5));
        assert_eq!(px(0.0, 0.0)[3], 0);
    }
}
