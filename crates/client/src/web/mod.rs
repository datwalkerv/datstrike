//! Browser entry point. TypeScript owns the page, input events and the rAF loop;
//! it calls `Engine::frame` once per animation frame with this frame's input already
//! folded into a few numbers, so the JS<->WASM boundary is crossed once per frame.

mod audio;
mod effects_pass;
mod gpu;
mod model_pass;
mod scene;
mod sky_pass;
mod world_pass;

use crate::camera::Camera;
use crate::effects::{c4_beeps, c4_blinks, Atlas, Blind, EffectVertex, Effects, TRACER_OFFSET};
use crate::net::{Net, Status};
use crate::player::{LocalPlayer, MoveEvent, Steps};
use sim::combat::{fall_damage, group, hit_damage, hitscan, melee_hit, WeaponEvent};
use sim::pmove::PlayerState;
use sim::protocol::{end, item_sound, phase, team, ClientMsg, GameEvent, PlayerSnap, RoomSettings, ServerMsg, VERSION};
use sim::solids::WithPlayers;
use sim::trace::{BspWorld, Collide, Hull};
use sim::weapons::{GrenadeKind, WeaponDef, C4_TIMER};
use crate::vis::{Frustum, VisState};
use crate::world::WorldMesh;
use formats::{bsp::Bsp, pak::Pak};
use std::rc::Rc;
use glam::Vec3;
use gpu::{Globals, Gpu};
use wasm_bindgen::prelude::*;

const PHASES: usize = 7;
const PHASE_NAMES: [&str; PHASES] = ["net", "move", "events", "animate", "vis", "queue", "render"];

/// Other living players as (origin, ducked), as currently drawn: what you see is what you bump into.
/// Seconds of death view before spectating a teammate.
const SPECTATE_DELAY: f32 = 2.0;
/// How long the damage of our last shot shows beside the crosshair.
const DEALT_SECONDS: f32 = 1.5;

/// CS's centre text and radio for a round result.
fn round_end_text(winner: u8, reason: u8) -> (&'static str, Option<&'static str>) {
    let radio = match winner {
        team::T => Some("radio/terwin.wav"),
        team::CT => Some("radio/ctwin.wav"),
        _ => Some("radio/rounddraw.wav"),
    };
    match reason {
        end::COMMENCING => ("Game Commencing!", None),
        end::TIME => ("Target Saved!", radio),
        end::BOMB_EXPLODED => ("Target Successfully Bombed!", radio),
        end::BOMB_DEFUSED => ("Bomb Defused!", radio),
        _ if winner == team::T => ("Terrorists Win!", radio),
        _ if winner == team::CT => ("Counter-Terrorists Win!", radio),
        _ => ("Round Draw!", radio),
    }
}

fn solid_players(snaps: &[PlayerSnap], me: Option<u8>) -> Vec<(Vec3, bool)> {
    snaps.iter().filter(|p| p.alive && Some(p.id) != me).map(|p| (p.origin, p.ducked)).collect()
}

#[wasm_bindgen(start)]
fn start() {
    std::panic::set_hook(Box::new(|info| web_sys::console::error_1(&format!("panic: {info}").into())));
}

/// The first message of a room-list connection (`ListRooms`); the page decodes the answer with
/// `decode_rooms`.
#[wasm_bindgen]
pub fn rooms_request() -> Vec<u8> {
    ClientMsg::ListRooms { version: VERSION }.encode()
}

/// The answer to `rooms_request` as JSON: `{maps, rooms: [{code, name, map, players, max, phase}]}`
/// or `{error}` (a rejection or a bad message).
#[wasm_bindgen]
pub fn decode_rooms(bytes: &[u8]) -> String {
    match ServerMsg::decode(bytes) {
        Ok(ServerMsg::Rooms { maps, rooms }) => {
            let rooms: Vec<_> = rooms.iter().map(|r| serde_json::json!({ "code": r.code, "name": r.name, "map": r.map, "players": r.players, "max": r.max, "phase": r.phase, "addons": r.addons })).collect();
            serde_json::json!({ "maps": maps, "rooms": rooms })
        }
        Ok(ServerMsg::Reject { reason, .. }) => serde_json::json!({ "error": reason }),
        Ok(_) => serde_json::json!({ "error": "unexpected answer" }),
        Err(e) => serde_json::json!({ "error": e }),
    }
    .to_string()
}

/// One map's world: rendered, and kept for visibility, lighting and collision.
struct MapWorld {
    world: world_pass::WorldPass,
    sky: Option<sky_pass::SkyPass>,
    bsp: Rc<Bsp>,
    mesh: WorldMesh,
    map_bsp: Vec<u8>,
}

impl MapWorld {
    /// Build and upload a baked map pak (shipped paks are zstd-compressed; dev paks are plain).
    fn load(gpu: &Gpu, pak: Vec<u8>) -> Result<MapWorld, String> {
        let pak = crate::unpack::unpack(pak)?;
        let pak = Pak::parse(&pak).map_err(|e| e.to_string())?;
        let map_bsp = pak.require("map.bsp").map_err(|e| e.to_string())?.to_vec();
        let bsp = Rc::new(Bsp::parse(&map_bsp).map_err(|e| e.to_string())?);
        let mut mesh = WorldMesh::build(&bsp, Some(&pak))?;
        let world = world_pass::WorldPass::new(gpu, &mesh);
        let sky = sky_pass::SkyPass::new(gpu, &pak)?;
        // Pixel data now lives on the GPU; keep only what visibility needs.
        for t in &mut mesh.textures {
            t.mips = Vec::new();
        }
        mesh.lightmap.rgba = Vec::new();
        Ok(MapWorld { world, sky, bsp, mesh, map_bsp })
    }
}

/// The first CT spawn (origin, yaw), where the offline player starts.
fn spawn_point(bsp: &Bsp) -> (Vec3, f32) {
    let spawn = bsp.entities.iter().find(|e| e.classname() == "info_player_start");
    let origin = spawn.and_then(|e| e.origin()).map(Vec3::from).unwrap_or_default();
    let yaw = spawn.and_then(|e| e.get("angles")).and_then(formats::bsp::parse_vec3).map_or(0.0, |a| a[1]);
    (origin, yaw)
}

#[wasm_bindgen]
pub struct Engine {
    gpu: Gpu,
    world: world_pass::WorldPass,
    sky: Option<sky_pass::SkyPass>,
    bsp: Rc<Bsp>,
    mesh: WorldMesh,
    vis: VisState,
    cam: Camera,
    collision: BspWorld,
    player: LocalPlayer,
    models: model_pass::ModelPass,
    scene: scene::Scene,
    effects: Effects,
    atlas: Atlas,
    effects_pass: effects_pass::EffectsPass,
    effect_vertices: Vec<EffectVertex>,
    audio: Option<audio::Audio>,
    defs: Vec<WeaponDef>,
    /// Kept for the network handshake (content hashes).
    map_bsp: Vec<u8>,
    weapons_json: String,
    net: Option<Net>,
    remote_snaps: Vec<PlayerSnap>,
    /// Kill-feed lines not yet shown by the page.
    feed: Vec<String>,
    /// Centre-screen announcements not yet shown ("Terrorists Win!").
    center: Vec<String>,
    /// Chat lines not yet shown by the page (JSON `{format, team, name, text}`).
    chat: Vec<String>,
    /// The teammate watched while dead (online, during rounds).
    spectating: Option<u8>,
    /// Buttons held last frame (edge detection for spectator clicks).
    last_buttons: u32,
    /// Seconds dead (the death view shows briefly before spectating starts).
    dead_time: f32,
    kills: u32,
    headshots: u32,
    /// Announcer addon: each player's kills this life, and whether this round had its first kill.
    streaks: std::collections::HashMap<u8, u32>,
    first_blood: bool,
    /// Round-end music addon: this player's `/korvegi` toggle (on after each page load).
    round_music: bool,
    /// Seconds left on the hit-confirmation marker.
    hit_marker: f32,
    /// Damage our last shot dealt (all pellets, one tick) and seconds left showing it.
    dealt: (f32, f32),
    /// Playing beeps and defuse sounds of the planted bomb, stopped once it's gone.
    bomb_sounds: Vec<web_sys::AudioBufferSourceNode>,
    blind: Blind,
    /// Seconds since the plant, as of the last frame (beeps and blinks run off it).
    bomb_elapsed: Option<f32>,
    /// Our defuse: started at (real seconds) and its length.
    defusing: Option<(f64, f32)>,
    /// Night vision is on (the server's `Item` sounds switch it; off when dead or without goggles).
    nvg: bool,
    /// Screen shake (CS `UTIL_ScreenShake`): seconds left of 1, amplitude, rng.
    shake: (f32, f32, u32),
    step_rng: u32,
    /// Which foot the next footstep is (CS `iStepLeft`).
    step_left: bool,
    /// Other players' movement sounds, and which foot steps next.
    remote_steps: std::collections::HashMap<u8, (Steps, bool)>,
    /// Surface types (`sound/materials.txt` in the common pak), for step and knife-hit sounds.
    materials: crate::materials::Materials,
    use_pvs: bool,
    brightness: f32,
    gamma: f32,
    load_ms: Vec<(&'static str, f64)>,
    phase_max: [f64; PHASES],
}

#[wasm_bindgen]
impl Engine {
    /// Create the renderer on `canvas` and load a baked map pak, the common model/sound pak (each
    /// plain or zstd-compressed) and
    /// the weapon definitions (`data/weapons.json`). `allow_webgpu = false` forces WebGL2.
    pub async fn create(
        canvas: web_sys::HtmlCanvasElement,
        pak: Vec<u8>,
        common: Vec<u8>,
        weapons_json: String,
        allow_webgpu: bool,
    ) -> Result<Engine, JsError> {
        // Phase timings (ms) for the startup measurement in docs/DEVELOPMENT.md.
        let mut t = now_seconds();
        let mut load_ms = Vec::new();
        let mut lap = |name: &'static str| {
            let n = now_seconds();
            load_ms.push((name, (n - t) * 1000.0));
            t = n;
        };
        // Shipped paks are zstd-compressed; dev paks are plain.
        let common = crate::unpack::unpack(common).map_err(|e| JsError::new(&e))?;
        lap("unzstd");
        let gpu = Gpu::new(canvas, allow_webgpu).await.map_err(|e| JsError::new(&e))?;
        lap("gpu init");
        let MapWorld { world, sky, bsp, mesh, map_bsp } = MapWorld::load(&gpu, pak).map_err(|e| JsError::new(&e))?;
        lap("world");
        let mut models = model_pass::ModelPass::new(&gpu);
        let scene = scene::Scene::load(&gpu, &mut models, &common, &weapons_json).map_err(|e| JsError::new(&e))?;
        lap("models");
        let atlas = effect_atlas(&common).map_err(|e| JsError::new(&e))?;
        let effects_pass = effects_pass::EffectsPass::new(&gpu, &atlas);
        let materials = Pak::parse(&common).ok().and_then(|p| p.get("snd/materials.txt").map(|t| crate::materials::Materials::parse(&String::from_utf8_lossy(t)))).unwrap_or_default();
        // Audio failing (no WebAudio) must not stop the game; it is reported once.
        let audio = audio::Audio::new(common)
            .map_err(|e| web_sys::console::warn_1(&format!("audio disabled: {e}").into()))
            .ok();
        lap("audio");
        let (origin, yaw) = spawn_point(&bsp);
        let collision = BspWorld::new(&bsp);
        let defs = scene.defs();
        let player = LocalPlayer::spawn(&collision, origin, &defs);
        let vis = VisState::new(&bsp, &mesh);
        Ok(Engine {
            gpu,
            world,
            sky,
            bsp,
            mesh,
            vis,
            cam: Camera { origin: player.state().eye(), pitch: 0.0, yaw, fov_x: 90.0 },
            collision,
            player,
            models,
            scene,
            effects: Effects::default(),
            atlas,
            effects_pass,
            effect_vertices: Vec::new(),
            audio,
            defs,
            map_bsp,
            weapons_json,
            net: None,
            remote_snaps: Vec::new(),
            feed: Vec::new(),
            center: Vec::new(),
            chat: Vec::new(),
            spectating: None,
            last_buttons: 0,
            dead_time: 0.0,
            kills: 0,
            streaks: Default::default(),
            first_blood: false,
            round_music: true,
            headshots: 0,
            hit_marker: 0.0,
            dealt: (0.0, 0.0),
            bomb_sounds: Vec::new(),
            blind: Blind::default(),
            bomb_elapsed: None,
            defusing: None,
            nvg: false,
            shake: (0.0, 0.0, 1),
            step_rng: 1,
            step_left: false,
            remote_steps: Default::default(),
            materials,
            use_pvs: true,
            // GoldSrc-style overbright: raw lightmaps alone look far too dark.
            brightness: 2.0,
            load_ms,
            phase_max: [0.0; PHASES],
            gamma: 1.0,
        })
    }

    /// Replace the world with another baked map pak (plain or zstd-compressed), before joining a
    /// room on that map: the local player starts over at its first CT spawn, offline.
    pub fn load_map(&mut self, pak: Vec<u8>) -> Result<(), JsError> {
        let MapWorld { world, sky, bsp, mesh, map_bsp } = MapWorld::load(&self.gpu, pak).map_err(|e| JsError::new(&e))?;
        let (origin, yaw) = spawn_point(&bsp);
        self.collision = BspWorld::new(&bsp);
        self.player = LocalPlayer::spawn(&self.collision, origin, &self.defs);
        self.vis = VisState::new(&bsp, &mesh);
        self.cam = Camera { origin: self.player.state().eye(), pitch: 0.0, yaw, fov_x: self.cam.fov_x };
        (self.world, self.sky, self.bsp, self.mesh, self.map_bsp) = (world, sky, bsp, mesh, map_bsp);
        self.effects = Effects::default(); // decals and smoke belong to the old map
        self.net = None;
        Ok(())
    }

    /// Worst time per frame phase (ms) since the last call, as JSON; for the perf overlay.
    pub fn take_frame_phases(&mut self) -> String {
        let parts: Vec<String> = PHASE_NAMES.iter().zip(self.phase_max).map(|(n, ms)| format!("\"{n}\":{ms:.2}")).collect();
        self.phase_max = [0.0; PHASES];
        format!("{{{}}}", parts.join(","))
    }

    /// Startup phase timings as JSON `{"phase": ms}`.
    pub fn load_timings(&self) -> String {
        let parts: Vec<String> = self.load_ms.iter().map(|(n, ms)| format!("\"{n}\":{ms:.1}")).collect();
        format!("{{{}}}", parts.join(","))
    }

    pub fn backend(&self) -> String {
        self.gpu.backend.to_string()
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        self.gpu.resize(width, height);
    }

    pub fn set_pvs(&mut self, on: bool) {
        self.use_pvs = on;
    }

    pub fn set_lighting(&mut self, brightness: f32, gamma: f32) {
        self.brightness = brightness;
        self.gamma = gamma;
    }

    /// Horizontal field of view in degrees, clamped to 70..=110.
    /// Hold the first-person weapon in the left hand (CS `cl_righthand 0`).
    pub fn set_left_hand(&mut self, left: bool) {
        self.scene.left_hand = left;
    }

    pub fn set_fov(&mut self, degrees: f32) {
        self.cam.fov_x = degrees.clamp(70.0, 110.0);
    }

    /// Master volume slider, 0..1 (gain is its square).
    pub fn set_volume(&self, volume: f32) {
        if let Some(a) = &self.audio {
            a.set_volume(volume);
        }
    }

    /// Advance and render one frame. `look_*` are degrees already scaled by sensitivity.
    pub fn frame(&mut self, dt: f32, buttons: u32, look_yaw: f32, look_pitch: f32) {
        // Look is applied every rendered frame (lowest latency); movement runs on fixed ticks.
        // Scoped, mouse speed follows the zoom (CS: fov / 90 * zoom_sensitivity_ratio 1.2).
        let zoom = self.zoom_fov().map_or(1.0, |f| (f / 90.0 * 1.2).min(1.0));
        self.cam.add_look(look_yaw * zoom, look_pitch * zoom);
        let was_alive = self.player.alive();
        let mut t = now_seconds();
        let mut lap = |phases: &mut [f64; PHASES], i: usize| {
            let n = now_seconds();
            phases[i] = phases[i].max((n - t) * 1000.0);
            t = n;
        };
        self.network_in(dt);
        lap(&mut self.phase_max, 0);
        let me = self.net.as_ref().and_then(Net::id);
        let world = WithPlayers::new(&self.collision, solid_players(&self.remote_snaps, me));
        self.cam.origin = self.player.update(&world, &self.defs, dt, buttons, self.cam.yaw, self.cam.pitch);
        self.update_spectator(dt, buttons);
        if let Some(net) = &mut self.net {
            let (first, cmds) = self.player.take_outgoing();
            net.send_input(first, &cmds);
        }
        lap(&mut self.phase_max, 1);
        if was_alive && !self.player.alive() {
            self.play_own(&format!("player/die{}.wav", self.step_rng % 3 + 1), 1.0);
        }
        self.movement_sounds();
        self.remote_movement_sounds(dt);
        self.weapon_events();
        // Paintball room: the paintball skins, our team's colour on the view model.
        self.scene.set_paintball(self.paintball().then(|| (self.net_team() == team::CT) as usize));
        let l = &self.player.actor.loadout;
        self.scene.sync_weapon(l.current, l.weapons.get(l.current).is_some_and(|w| w.alt), (l.shield, l.shield_up));
        lap(&mut self.phase_max, 2);
        self.scene.animate(dt, &mut self.audio);
        lap(&mut self.phase_max, 3);
        self.hit_marker = (self.hit_marker - dt).max(0.0);
        self.dealt.1 = (self.dealt.1 - dt).max(0.0);
        self.blind.advance(dt);
        self.nvg &= self.player.alive() && self.player.actor.nvg;
        // Recoil punch moves the rendered view (and, in the simulation, the shots).
        let punch = self.player.actor.loadout.punch;
        let mut view = Camera { pitch: self.cam.pitch + punch.x, yaw: self.cam.yaw + punch.y, ..self.cam };
        if self.shake.0 > 0.0 {
            // GoldSrc V_CalcShake: a random offset up to the amplitude on each axis, re-rolled
            // at 150 Hz (every frame here), scaled down as the shake runs out.
            let mut r = || {
                self.shake.2 = self.shake.2.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (self.shake.2 >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0
            };
            let off = Vec3::new(r(), r(), r()) * self.shake.1 * self.shake.0;
            view.origin += off;
            self.shake.0 = (self.shake.0 - dt).max(0.0);
        }
        if let Some(z) = self.zoom_fov() {
            // CS FOVs are for 90 degrees unzoomed: keep the same magnification at the user's FOV.
            view.fov_x = 2.0 * ((z * 0.5).to_radians().tan() * (self.cam.fov_x * 0.5).to_radians().tan()).atan().to_degrees();
        }
        if let Some(a) = &mut self.audio {
            a.set_listener(view.origin, view.forward(), &self.bsp);
        }

        let aspect = self.gpu.config.width as f32 / self.gpu.config.height as f32;
        let vp = view.view_proj(aspect);
        let frustum = Frustum::from_view_proj(&vp);
        self.vis.update(&self.bsp, &self.mesh, view.origin, &frustum, self.use_pvs);
        lap(&mut self.phase_max, 4);
        // CS CHudNightVision::Draw: a light of radius 750..800, re-rolled every frame.
        let nvg = if self.nvg {
            self.step_rng = self.step_rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            750.0 + (self.step_rng >> 8) as f32 % 51.0
        } else {
            0.0
        };
        let globals = Globals {
            view_proj: vp.to_cols_array_2d(),
            inv_view_proj: vp.inverse().to_cols_array_2d(),
            eye: view.origin.extend(1.0).to_array(),
            params: [self.brightness, self.gamma, nvg, 0.0],
        };
        self.scene.nvg = nvg;
        self.gpu.queue.write_buffer(&self.gpu.globals, 0, bytemuck::bytes_of(&globals));
        self.world.prepare(&self.gpu, &self.vis);
        self.models.begin_frame();
        // Through a sniper scope there is no viewmodel (CS draws the scope overlay instead).
        let scoped = self.zoom_fov().is_some() && self.defs[self.player.actor.loadout.current].zoom_fovs().len() > 1;
        self.scene.queue(&mut self.models, &self.bsp, &view, aspect, self.brightness, self.player.alive() && !scoped);
        self.models.upload(&self.gpu);
        self.effects.advance(dt);
        let up = view.right().cross(view.forward());
        let batches = self.effects.build(&self.atlas, view.origin, view.right(), up, self.scene.view_muzzle(), &mut self.effect_vertices);
        // Same projection as the viewmodel (fixed 90° FOV, near plane 1), for its muzzle flash.
        let view_vp = Camera { fov_x: 90.0, ..view }.view_proj_near(aspect, 1.0);
        self.effects_pass.prepare(&self.gpu, &vp, &view_vp, &self.effect_vertices, batches);
        lap(&mut self.phase_max, 5);
        self.render();
        lap(&mut self.phase_max, 6);
    }

    /// Dead during a round (online): after a moment, watch a living teammate in first person;
    /// clicking switches to the next one (CS spectating, limited to your team).
    fn update_spectator(&mut self, dt: f32, buttons: u32) {
        let pressed = buttons & !self.last_buttons;
        self.last_buttons = buttons;
        self.dead_time = if self.player.alive() { 0.0 } else { self.dead_time + dt };
        let mine = self.net.as_ref().filter(|n| n.round.phase != phase::WARMUP).map(|n| n.team()).filter(|&t| t != team::SPEC);
        let Some(mine) = mine.filter(|_| self.dead_time > SPECTATE_DELAY) else {
            self.spectating = None;
            self.scene.hidden_remote = None;
            return;
        };
        let mates: Vec<&PlayerSnap> = self.remote_snaps.iter().filter(|s| s.alive && s.team == mine).collect();
        let current = self.spectating.and_then(|id| mates.iter().position(|s| s.id == id));
        let i = if pressed & crate::player::buttons::ATTACK != 0 { current.map_or(0, |i| i + 1) } else { current.unwrap_or(0) };
        let target = if mates.is_empty() { None } else { Some(mates[i % mates.len()]) };
        self.spectating = target.map(|s| s.id);
        self.scene.hidden_remote = self.spectating;
        if let Some(s) = target {
            self.cam.origin = PlayerState { origin: s.origin, ducked: s.ducked, ..Default::default() }.eye();
            (self.cam.yaw, self.cam.pitch) = (s.yaw, s.pitch);
        }
    }

    /// Place the camera (degrees). Used by spectating and by automated render checks.
    pub fn set_camera(&mut self, x: f32, y: f32, z: f32, yaw: f32, pitch: f32) {
        if self.net.is_some() {
            return;
        }
        self.player.noclip = true;
        self.player.actor.state.origin = Vec3::new(x, y, z);
        self.cam.origin = Vec3::new(x, y, z);
        self.cam.yaw = yaw;
        self.cam.pitch = pitch.clamp(-89.0, 89.0);
    }

    /// Call from a user gesture (click): browsers keep audio suspended until then.
    pub fn resume_audio(&self) {
        if let Some(a) = &self.audio {
            a.resume();
        }
    }

    pub fn weapon_names(&self) -> Vec<String> {
        self.scene.weapon_names()
    }

    pub fn current_weapon(&self) -> usize {
        self.scene.current_weapon()
    }

    pub fn select_weapon(&mut self, index: usize) {
        self.player.select(&self.defs, index);
    }

    /// The current weapon's zoom FOV (CS degrees), if zoomed and alive.
    fn zoom_fov(&self) -> Option<f32> {
        let f = self.player.actor.loadout.fov(&self.defs);
        (self.player.alive() && f < 90.0).then_some(f)
    }

    /// Number key `slot` (1 primary, 2 pistol, 3 knife, 4 grenades, 5 C4).
    pub fn select_slot(&mut self, slot: u8) {
        self.player.select_slot(&self.defs, slot);
    }

    /// Q: the previous weapon.
    pub fn select_last(&mut self) {
        self.player.select_last(&self.defs);
    }

    /// Mouse wheel: 1 next, -1 previous.
    pub fn select_next(&mut self, dir: i32) {
        self.player.select_next(&self.defs, dir);
    }

    /// Damage the local player (dev console, offline only; online the server owns health).
    pub fn hurt(&mut self, amount: f32) {
        if self.net.is_none() {
            self.player.damage(amount);
        }
    }

    /// Begin joining a server as `name`. The page owns the WebSocket: it forwards received binary
    /// messages to `net_receive` and sends everything `net_take` returns.
    /// Start joining: `room` is a room code, or empty to create a room with the other arguments
    /// (`map` empty is the server's map).
    #[allow(clippy::too_many_arguments)] // flat arguments are the plain wasm-bindgen boundary
    pub fn net_connect(&mut self, name: String, room: String, room_name: String, public: bool, max_players: u8, start_money: u16, map: String, addons: u8) {
        let settings = RoomSettings { name: room_name, public, max_players, start_money, map, addons };
        self.net = Some(Net::new(&name, &room, settings, &self.map_bsp, &self.weapons_json));
    }

    /// Change the player's name on the server (the scoreboard shows it at the next scores update).
    pub fn net_rename(&mut self, name: String) {
        if let Some(net) = &mut self.net {
            net.rename(&name);
        }
    }

    /// Ask to join `team` (0 T, 1 CT, 255 auto) as `skin` (0-3).
    pub fn net_join_team(&mut self, team: u8, skin: u8) {
        if let Some(net) = &mut self.net {
            net.join_team(team, skin);
        }
    }

    /// Buy a weapon (its index in weapons.json) or an item: 200/201 one pack of primary/pistol
    /// ammo, 202/203 fill it, 204 Kevlar, 205 Kevlar+Helmet, 206 defuse kit, 207 night vision
    /// (`sim::protocol::buy`). Refusals arrive as centre messages.
    pub fn buy(&mut self, item: u8) {
        if let Some(net) = &mut self.net {
            net.buy(item);
        }
    }

    /// Toggle night vision (key N; online only, the server switches it).
    pub fn night_vision(&mut self) {
        if let Some(net) = &mut self.net {
            net.night_vision();
        }
    }

    /// Drop the weapon in hand (key G; online only, the server owns the world's items).
    pub fn drop_weapon(&mut self) {
        if let Some(net) = &mut self.net {
            net.drop_weapon();
        }
    }

    /// The room plays Paintball Mod (its addon bits arrive with our player).
    fn paintball(&self) -> bool {
        self.player.actor.addons.flags & sim::player::addons::PAINTBALL != 0
    }

    /// Our team: 0 T, 1 CT, 2 spectator (also offline and before connecting).
    pub fn net_team(&self) -> u8 {
        self.net.as_ref().map_or(sim::protocol::team::SPEC, |n| n.team())
    }

    /// True once after the server refused a team choice because that team was full.
    pub fn net_take_team_refused(&mut self) -> bool {
        self.net.as_mut().is_some_and(|n| n.take_team_refused())
    }

    /// The code of the room joined (empty until connected).
    pub fn net_room(&self) -> String {
        match self.net.as_ref().map(|n| &n.status) {
            Some(Status::Connected { room, .. }) => room.clone(),
            _ => String::new(),
        }
    }

    pub fn net_receive(&mut self, bytes: &[u8]) -> Result<(), JsError> {
        let Some(net) = &mut self.net else { return Ok(()) };
        let was = net.id();
        net.receive(bytes, now_seconds()).map_err(|e| JsError::new(&e))?;
        if was.is_none() && net.id().is_some() {
            self.player.go_online();
            self.scene.clear_dummies();
            self.kills = 0;
            self.headshots = 0;
            self.streaks.clear();
        }
        Ok(())
    }

    /// Messages to send to the server (binary WebSocket frames).
    pub fn net_take(&mut self) -> js_sys::Array {
        let out = js_sys::Array::new();
        if let Some(net) = &mut self.net {
            for m in net.take_outgoing() {
                out.push(&js_sys::Uint8Array::from(&m[..]));
            }
        }
        out
    }

    /// "offline", "connecting", "connected" or "rejected: <reason>".
    pub fn net_status(&self) -> String {
        match self.net.as_ref().map(|n| &n.status) {
            None => "offline".into(),
            Some(Status::Connecting) => "connecting".into(),
            Some(Status::Connected { .. }) => "connected".into(),
            Some(Status::Rejected(r)) => format!("rejected: {r}"),
        }
    }

    /// After a rejection: the room's map, when the server refused us for loading another one
    /// (load it with `load_map` and join again); else empty.
    pub fn net_reject_map(&self) -> String {
        self.net.as_ref().map_or_else(String::new, |n| n.reject_map.clone())
    }

    /// Scoreboard as JSON: `[{"id","team","name","kills","deaths","ping","me","alive","bomb"}]`,
    /// best first. `bomb` (the C4 carrier) is only told to terrorists, as CS shows it.
    pub fn scores_json(&self) -> String {
        let Some(net) = &self.net else { return "[]".into() };
        let mut rows = net.scores.clone();
        rows.sort_by(|a, b| b.kills.cmp(&a.kills).then(a.deaths.cmp(&b.deaths)));
        let me = net.id();
        let terrorist = me.and_then(|m| net.team_of(m)) == Some(team::T);
        let list: Vec<serde_json::Value> = rows
            .iter()
            .map(|r| serde_json::json!({ "id": r.id, "team": r.team, "name": r.name, "kills": r.kills, "deaths": r.deaths, "ping": r.ping_ms, "me": Some(r.id) == me, "alive": r.alive, "bomb": r.bomb && terrorist }))
            .collect();
        serde_json::Value::Array(list).to_string()
    }

    /// [phase, seconds left, T score, CT score, money, spectating, can buy] (`sim::protocol::phase`;
    /// all 0 offline). `spectating` is 1 while watching a teammate (`spectating_name`); `can buy`
    /// is 1 while alive in our buy zone within the buy time.
    pub fn round_state(&self) -> Vec<f32> {
        let Some(r) = self.net.as_ref().map(|n| n.round) else { return vec![0.0; 7] };
        vec![r.phase as f32, r.time_left, r.score[0] as f32, r.score[1] as f32, r.money as f32, self.spectating.is_some() as u32 as f32, r.can_buy as u32 as f32]
    }

    /// The name of the teammate being spectated (empty if none).
    pub fn spectating_name(&self) -> String {
        match (&self.net, self.spectating) {
            (Some(n), Some(id)) => n.name_of(id),
            _ => String::new(),
        }
    }

    /// Centre-screen announcements since the last call ("" clears the current one).
    pub fn take_center(&mut self) -> Vec<String> {
        std::mem::take(&mut self.center)
    }

    /// Kill-feed entries since the last call, each a JSON object:
    /// `{killer: {name, team} | null (suicide/fall), victim: {name, team}, weapon: id | null, headshot}`.
    pub fn take_feed(&mut self) -> Vec<String> {
        std::mem::take(&mut self.feed)
    }

    /// Chat lines since the last call, each JSON `{format (sim::protocol::chat), team, name, text}`.
    pub fn take_chat(&mut self) -> Vec<String> {
        std::mem::take(&mut self.chat)
    }

    /// A map vote that just opened, as JSON `{"maps": [...], "seconds": n}`, or empty.
    pub fn net_take_vote(&mut self) -> String {
        let Some((maps, seconds)) = self.net.as_mut().and_then(|n| n.take_vote()) else { return String::new() };
        serde_json::json!({ "maps": maps, "seconds": seconds }).to_string()
    }

    /// Vote for the map at `choice` in the open vote.
    pub fn vote(&mut self, choice: u8) {
        if let Some(net) = &mut self.net {
            net.vote(choice);
        }
    }

    /// Send a chat message (key Y: all, key U: `team`).
    pub fn say(&mut self, team: bool, text: String) {
        // AMXX "Round End": `/korvegi` toggles the music for this player and isn't sent as chat.
        if self.player.actor.addons.flags & sim::player::addons::ROUND_MUSIC != 0 && text.trim().eq_ignore_ascii_case("/korvegi") {
            self.round_music = !self.round_music;
            if let (false, Some(a)) = (self.round_music, &mut self.audio) {
                a.stop_music();
            }
            let text = format!("Sikeresen {} a körvégi zenéket.", if self.round_music { "bekapcsoltad" } else { "kikapcsoltad" });
            self.chat.push(serde_json::json!({ "format": sim::protocol::chat::ADVERT, "team": sim::protocol::team::SPEC, "name": "", "text": text }).to_string());
            return;
        }
        if let Some(net) = &mut self.net {
            net.say(team, &text);
        }
    }

    /// [health, alive, clip (-1: no ammo), reserve, reloading, crosshair gap (canvas px), kills, headshots,
    ///  hit marker 0..1, seconds to respawn, alt mode, horizontal speed, on ground, ducked,
    ///  zoom FOV (90: unzoomed), the weapon has a sniper scope, armor, helmet, defuse kit,
    ///  flashbang white 0..1, plant/defuse progress 0..1 (-1: none), C4 icon (0 none, 1 carried, 2 in a bomb site),
    ///  night vision on, tactical shield raised (no crosshair), damage dealt by the last shot, its fade 1..0,
    ///  speed counter addon on]
    pub fn hud(&self) -> Vec<f32> {
        let p = &self.player;
        let l = &p.actor.loadout;
        let i = l.current.min(self.defs.len() - 1);
        let w = &l.weapons[i];
        let has_ammo = self.defs[i].combat.clip.is_some();
        // Spread is a tangent offset; at the view plane it maps to pixels like this.
        let px_per_tan = self.gpu.config.width as f32 * 0.5 / (self.cam.fov_x.to_radians() * 0.5).tan();
        let spread = if l.current < self.defs.len() { l.spread(&self.defs, p.stance()) } else { 0.0 };
        vec![
            p.actor.health.ceil(),
            p.alive() as u32 as f32,
            if has_ammo { w.clip as f32 } else { -1.0 },
            l.reserve(&self.defs, i) as f32,
            w.reloading() as u32 as f32,
            spread * px_per_tan,
            self.kills as f32,
            self.headshots as f32,
            self.hit_marker / 0.2,
            p.respawn_in(),
            w.alt as u32 as f32,
            p.state().velocity.truncate().length(),
            p.state().on_ground as u32 as f32,
            p.state().ducked as u32 as f32,
            self.zoom_fov().unwrap_or(90.0),
            (self.defs[i].zoom_fovs().len() > 1) as u32 as f32,
            p.actor.armor.floor(),
            p.actor.helmet as u32 as f32,
            p.actor.defuser as u32 as f32,
            self.blind.opacity(),
            self.player.arming().or(self.defusing.map(|(t0, s)| ((now_seconds() - t0) as f32 / s).min(1.0))).unwrap_or(-1.0),
            match l.in_slot(&self.defs, sim::weapons::slot::C4) {
                None => 0.0,
                Some(_) if self.collision.in_bomb_zone(p.state().origin, p.state().ducked) => 2.0,
                Some(_) => 1.0,
            },
            self.nvg as u32 as f32,
            l.shield_up as u32 as f32,
            self.dealt.0,
            self.dealt.1 / DEALT_SECONDS,
            (p.actor.addons.flags & sim::player::addons::SPEEDOMETER != 0) as u32 as f32,
        ]
    }

    /// The weapons we carry: bit i is weapons.json entry i.
    pub fn owned(&self) -> u32 {
        self.player.actor.loadout.owned
    }

    /// Place the four player models near the player as target dummies.
    pub fn add_showcase(&mut self) {
        if self.net.is_none() {
            self.scene.add_showcase(&self.bsp, self.player.state().origin);
        }
    }

    pub fn set_noclip(&mut self, on: bool) {
        self.player.noclip = on && !self.player.online;
    }

    pub fn noclip(&self) -> bool {
        self.player.noclip
    }

    /// [leaves visible, faces drawn, draw calls, indices, eye x, y, z, yaw, horizontal speed, on ground, ducked, sim ticks,
    ///  model instances drawn, sounds decoded, online, rtt ms, snapshots received, snapshot gaps, last prediction error,
    ///  effect vertices, bullet holes]
    pub fn stats(&self) -> Vec<f32> {
        let s = &self.vis.stats;
        let o = self.cam.origin;
        let p = self.player.state();
        vec![
            s.leaves_visible as f32,
            s.faces_drawn as f32,
            s.draw_calls as f32 + self.sky.is_some() as u32 as f32,
            s.indices as f32,
            o.x,
            o.y,
            o.z,
            self.cam.yaw,
            p.velocity.truncate().length(),
            p.on_ground as u32 as f32,
            p.ducked as u32 as f32,
            self.player.ticks as f32,
            self.models.instances_drawn() as f32,
            self.audio.as_ref().map_or(0, |a| a.cached()) as f32,
            self.net.as_ref().is_some_and(|n| n.id().is_some()) as u32 as f32,
            self.net.as_ref().map_or(0.0, |n| n.rtt_ms),
            self.net.as_ref().map_or(0, |n| n.snapshots_received) as f32,
            self.net.as_ref().map_or(0, |n| n.snapshot_gaps) as f32,
            self.player.last_error,
            self.effect_vertices.len() as f32,
            self.effects.decal_count() as f32,
        ]
    }
}

impl Engine {
    fn play_own(&mut self, path: &str, volume: f32) {
        if let Some(a) = &mut self.audio {
            a.play(path, None, volume);
        }
    }

    /// CS pm_shared: jumping, landing and walking all play a footstep (`PM_PlayStepSound`):
    /// a jump at full volume; a landing by fall speed (`PM_CheckFalling`: over 580 full, over 290
    /// 0.85, gentler is silent, so an ordinary jump lands quietly); steps by the surface's material.
    fn movement_sounds(&mut self) {
        let events = std::mem::take(&mut self.player.events);
        let mut left = self.step_left;
        self.move_sounds(&events, None, self.player.state().origin, &mut left);
        (self.step_left, self.player.events) = (left, events);
    }

    /// Other players' steps, jumps and landings, heard where they are (CS plays them from the
    /// server's pmove to everyone but the mover). Derived from the interpolated snapshots.
    fn remote_movement_sounds(&mut self, dt: f32) {
        let mut steps = std::mem::take(&mut self.remote_steps);
        steps.retain(|id, _| self.remote_snaps.iter().any(|s| s.id == *id && s.alive));
        let mut events = Vec::new();
        for i in 0..self.remote_snaps.len() {
            let s = &self.remote_snaps[i];
            if !s.alive {
                continue;
            }
            let (origin, (st, left)) = (s.origin, steps.entry(s.id).or_insert_with(|| (Steps::default(), false)));
            events.clear();
            st.update(s.on_ground, s.velocity, s.ducked, dt, &mut events);
            self.move_sounds(&events, Some(origin), origin, left);
        }
        self.remote_steps = steps;
    }

    /// `at`: where it is heard (None: our own); `origin`: the mover's origin, whose surface
    /// 64 units below picks the step sound (`PM_CatagorizeTextureType`).
    fn move_sounds(&mut self, events: &[MoveEvent], at: Option<Vec3>, origin: Vec3, left: &mut bool) {
        if events.is_empty() {
            return;
        }
        let tex = crate::lightpoint::texture_at(&self.bsp, origin, origin - Vec3::Z * 64.0);
        let (name, step_volume) = crate::materials::step(self.materials.of(tex.unwrap_or("")));
        for &e in events {
            let volume = match e {
                MoveEvent::Jump => 1.0,
                MoveEvent::Footstep => step_volume,
                MoveEvent::Land(speed) if speed > 580.0 => 1.0,
                MoveEvent::Land(speed) if speed > 290.0 => 0.85,
                MoveEvent::Land(_) => 0.0,
            };
            if volume > 0.0 {
                self.step_sound(name, volume, at, left);
            }
            if let (MoveEvent::Land(speed), Some(a)) = (e, &mut self.audio) {
                if fall_damage(speed) > 0.0 {
                    a.play(&format!("player/pl_fallpain{}.wav", self.step_rng % 3 + 1), at, 1.0);
                }
            }
        }
    }

    /// One concrete footstep of `pl_<name>`, alternating feet like CS: right foot 1/3, left 2/4;
    /// tile sometimes plays its fifth sound.
    fn step_sound(&mut self, name: &str, volume: f32, at: Option<Vec3>, left: &mut bool) {
        *left = !*left;
        self.step_rng = self.step_rng.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        let mut n = [[1, 3], [2, 4]][*left as usize][(self.step_rng >> 16) as usize & 1];
        if name == "tile" && (self.step_rng >> 20).is_multiple_of(5) {
            n = 5;
        }
        if let Some(a) = &mut self.audio {
            a.play(&format!("player/pl_{name}{n}.wav"), at, volume);
        }
    }

    /// Apply what the server sent since the last frame: own authoritative state (reconciled with
    /// prediction), other players (interpolated) and game events.
    fn network_in(&mut self, dt: f32) {
        let Some(net) = &mut self.net else { return };
        net.advance(dt as f64, now_seconds());
        if let Some((ack, you)) = net.take_you() {
            let world = WithPlayers::new(&self.collision, solid_players(&self.remote_snaps, net.id()));
            self.player.reconcile(&world, &self.defs, ack, you);
        }
        net.interpolate(&mut self.remote_snaps);
        self.scene.sync_remotes(&self.remote_snaps);
        net.interpolate_items(&mut self.scene.items);
        self.scene.bomb = net.round.bomb;
        let bomb_def = self.defs.iter().find_map(|d| d.bomb.clone());
        let announcer = self.player.actor.addons.flags & sim::player::addons::SOUNDS != 0;
        match (net.round.bomb, net.round.phase == phase::PLANTED, &bomb_def) {
            (Some((at, _)), true, Some(b)) => {
                let now = C4_TIMER as f32 - net.round.time_left;
                let from = self.bomb_elapsed.unwrap_or(now);
                for wave in c4_beeps(from, now, C4_TIMER) {
                    if let (Some(a), Some(s)) = (&mut self.audio, b.beeps.get(wave)) {
                        // CS C4Think: each wave carries further (m_fAttenu).
                        let attn = [1.5, 1.0, 0.8, 0.5, 0.2][wave.min(4)];
                        self.bomb_sounds.extend(a.play_attn(s, Some(at), 1.0, attn));
                    }
                }
                if let (Some(a), true) = (&mut self.audio, announcer) {
                    for s in crate::announcer::countdown(from, now, C4_TIMER) {
                        a.play(&s, None, 1.0);
                    }
                }
                for _ in 0..c4_blinks(from, now) {
                    self.effects.glow(&self.atlas, at + Vec3::Z * 5.0);
                }
                self.bomb_elapsed = Some(now);
            }
            _ => {
                self.bomb_elapsed = None;
                stop_all(&mut self.bomb_sounds);
            }
        }
        self.center.extend(net.take_notices());
        for (format, team, name, text) in net.take_chat() {
            // CS CHudSayText::SayTextPrint plays this for every line.
            if let Some(a) = &mut self.audio {
                a.play("misc/talk.wav", None, 1.0);
            }
            self.chat.push(serde_json::json!({ "format": format, "team": team, "name": name, "text": text }).to_string());
        }
        let me = net.id();
        let mut shots = Vec::new();
        let mut dealt = 0.0;
        for e in net.take_events() {
            let n = self.step_rng % 3 + 1;
            self.step_rng = self.step_rng.wrapping_add(1);
            match e {
                GameEvent::Shot { player, weapon, alt, pellet, origin, dir } if Some(player) != me => {
                    if !pellet {
                        self.scene.remote_fire(player, weapon as usize, alt, dir, &mut self.audio);
                    }
                    shots.push((player, weapon as usize, alt, origin, dir));
                }
                GameEvent::Shot { .. } => {}
                GameEvent::Hit { victim, group: g, .. } if g as i32 == group::SHIELD => {
                    // CS HitShield: a metal ricochet off the shield (no damage).
                    let at = if Some(victim) == me { None } else { self.scene.remote_origin(victim) };
                    if let Some(a) = &mut self.audio {
                        a.play(&format!("weapons/ric_metal-{}.wav", n % 2 + 1), at.or(Some(self.cam.origin)), 1.0);
                    }
                }
                GameEvent::Hit { attacker, victim, group: g, damage } => {
                    let snd = if g as i32 == group::HEAD { format!("player/headshot{n}.wav") } else { format!("player/bhit_flesh-{n}.wav") };
                    if Some(attacker) == me {
                        self.hit_marker = 0.2;
                        if Some(victim) != me {
                            dealt += damage;
                        }
                    }
                    let at = if Some(victim) == me { None } else { self.scene.remote_origin(victim) };
                    if let Some(a) = &mut self.audio {
                        a.play(&snd, at.or(Some(self.cam.origin)), 1.0);
                    }
                }
                GameEvent::Kill { killer, victim, weapon, headshot } => {
                    if Some(killer) == me && killer != victim {
                        self.kills += 1;
                        self.headshots += headshot as u32;
                    }
                    if Some(victim) != me {
                        if let (Some(at), Some(a)) = (self.scene.remote_origin(victim), &mut self.audio) {
                            a.play(&format!("player/die{n}.wav"), Some(at), 1.0);
                        }
                    }
                    self.streaks.remove(&victim);
                    if killer != victim {
                        let streak = self.streaks.entry(killer).or_insert(0);
                        *streak += 1;
                        let knife = self.defs.get(weapon as usize).is_some_and(|d| d.id == "knife");
                        let involved = me == Some(killer) || me == Some(victim);
                        let clip = crate::announcer::kill_clip(involved, !self.first_blood, *streak, knife, headshot);
                        self.first_blood = true;
                        if let (Some(clip), Some(a), true) = (clip, &mut self.audio, announcer) {
                            a.play(clip, None, 1.0);
                        }
                    }
                    let who = |id: u8| serde_json::json!({ "name": net.name_of(id), "team": net.team_of(id) });
                    let entry = serde_json::json!({
                        "killer": if killer == victim { serde_json::Value::Null } else { who(killer) },
                        "victim": who(victim),
                        "weapon": self.defs.get(weapon as usize).map(|d| d.id.clone()),
                        "headshot": headshot,
                    });
                    self.feed.push(entry.to_string());
                }
                GameEvent::RoundStart => {
                    self.first_blood = false;
                    self.center.push(String::new());
                    self.defusing = None;
                    self.effects.clear_decals();
                }
                GameEvent::RoundLive => {
                    let go = ["com_go", "letsgo", "locknload", "moveout"][n as usize % 4];
                    if let Some(a) = &mut self.audio {
                        a.play(&format!("radio/{go}.wav"), None, 1.0);
                    }
                }
                GameEvent::RoundEnd { winner, reason } => {
                    let (text, radio) = round_end_text(winner, reason);
                    self.center.push(text.into());
                    if let (Some(r), Some(a)) = (radio, &mut self.audio) {
                        a.play(r, None, 1.0);
                    }
                    if let (true, Some(a)) = (self.round_music && self.player.actor.addons.flags & sim::player::addons::ROUND_MUSIC != 0, &mut self.audio) {
                        a.play_music(&crate::announcer::round_song(net.round.score));
                    }
                }
                GameEvent::Item { player, sound } => {
                    if Some(player) == me && matches!(sound, item_sound::NVG_ON | item_sound::NVG_OFF) {
                        self.nvg = sound == item_sound::NVG_ON;
                    }
                    let at = if Some(player) == me { None } else { self.scene.remote_origin(player) };
                    if let (Some(a), true) = (&mut self.audio, Some(player) == me || at.is_some()) {
                        a.play(sim::protocol::ITEM_SOUNDS[sound as usize], at, 1.0);
                    }
                }
                GameEvent::Throw { player, weapon } => {
                    if Some(player) != me {
                        self.scene.remote_throw(player);
                    }
                    // CS: the thrower's team hears it on the radio and reads it in the chat
                    // (Radio("%!MRAD_FIREINHOLE", "#Fire_in_the_hole")); not for the C4's arming.
                    let grenade = self.defs.get(weapon as usize).is_some_and(|d| d.grenade.is_some());
                    let c4 = self.defs.get(weapon as usize).is_some_and(|d| d.bomb.is_some());
                    if let (Some(a), true) = (&mut self.audio, c4 && announcer) {
                        a.play(crate::announcer::BOMBA, None, 1.0);
                    }
                    if grenade && net.team_of(player) == me.and_then(|m| net.team_of(m)) {
                        if let Some(a) = &mut self.audio {
                            a.play("radio/ct_fireinhole.wav", None, 1.0);
                        }
                        let (name, team) = (net.name_of(player), net.team_of(player));
                        self.chat.push(serde_json::json!({ "format": sim::protocol::chat::RADIO, "team": team, "name": name, "text": "Fire in the hole!" }).to_string());
                    }
                }
                GameEvent::Bounce { weapon, origin } => {
                    let snd = self.defs.get(weapon as usize).and_then(|d| d.grenade.as_ref()).and_then(|g| g.bounce.get(n as usize % g.bounce.len().max(1)).cloned());
                    if let (Some(snd), Some(a)) = (snd, &mut self.audio) {
                        a.play(&snd, Some(origin), 0.25);
                    }
                }
                GameEvent::Explode { weapon, origin } if self.defs.get(weapon as usize).is_some_and(|d| d.bomb.is_some()) => {
                    let Some(b) = &bomb_def else { continue };
                    self.effects.bomb_explosion(&self.atlas, origin);
                    if let Some(a) = &mut self.audio {
                        a.play_attn(&b.explode, Some(origin), 1.0, 0.25); // CS Explode2
                        if let Some(s) = b.debris.get(n as usize % b.debris.len().max(1)) {
                            a.play(s, Some(origin), 0.55);
                        }
                    }
                    // CS Explode2: UTIL_ScreenShake(amplitude 25, 1 s, radius 3000), the
                    // amplitude falling off with distance and capped at 16 by the engine.
                    let d = self.cam.origin.distance(origin);
                    if d < 3000.0 {
                        self.shake = (1.0, (25.0 * (1.0 - d / 3000.0)).min(16.0), self.shake.2);
                    }
                }
                GameEvent::BombPlanted { player } => {
                    self.center.push("The bomb has been planted!".into());
                    let at = if Some(player) == me { None } else { self.scene.remote_origin(player) };
                    if let (Some(a), Some(b)) = (&mut self.audio, &bomb_def) {
                        a.play("radio/bombpl.wav", None, 1.0);
                        if announcer {
                            a.play("datstrike/planted1.wav", None, 1.0);
                        }
                        a.play(&b.plant, at.or(Some(self.cam.origin)), 1.0);
                    }
                }
                GameEvent::Defuse { player, seconds } => {
                    if Some(player) == me {
                        self.defusing = (seconds > 0.0).then(|| (now_seconds(), seconds));
                    }
                    if seconds <= 0.0 {
                        stop_all(&mut self.bomb_sounds); // defuse cancelled
                    }
                    if let (Some(a), Some(b), Some((at, _)), true) = (&mut self.audio, &bomb_def, net.round.bomb, seconds > 0.0) {
                        self.bomb_sounds.extend(a.play(&b.disarm, Some(at), 1.0));
                    }
                }
                GameEvent::BombDefused { player } => {
                    if Some(player) == me {
                        self.defusing = None;
                    }
                    let at = if Some(player) == me { Some(self.cam.origin) } else { self.scene.remote_origin(player) };
                    if let (Some(a), Some(b)) = (&mut self.audio, &bomb_def) {
                        a.play(&b.disarmed, at, 1.0);
                    }
                }
                GameEvent::Explode { weapon, origin } => {
                    let Some(g) = self.defs.get(weapon as usize).and_then(|d| d.grenade.clone()) else { continue };
                    match g.kind {
                        GrenadeKind::He => {
                            self.effects.explosion(&self.atlas, origin);
                            // CS Explode3 traces 40 u down from where it landed; the server sends the
                            // fireball lifted ~46 u off that spot, so reach down past it.
                            let tr = self.collision.trace(origin, origin - Vec3::Z * 64.0, Hull::Point);
                            if tr.fraction < 1.0 {
                                self.effects.scorch(&self.atlas, tr.end, tr.normal);
                            }
                        }
                        GrenadeKind::Smoke => self.effects.smoke(&self.atlas, origin),
                        GrenadeKind::Flash => {}
                    }
                    if let Some(a) = &mut self.audio {
                        if let Some(s) = g.explode.get(n as usize % g.explode.len().max(1)) {
                            a.play(s, Some(origin), if g.kind == GrenadeKind::Flash { 0.55 } else { 1.0 });
                        }
                        if let Some(s) = g.debris.get(n as usize % g.debris.len().max(1)) {
                            a.play(s, Some(origin), 0.55);
                        }
                    }
                }
                GameEvent::Flash { player, hold, fade, alpha } => {
                    if Some(player) == me {
                        self.blind.flash(hold, fade, alpha);
                    }
                }
                GameEvent::MatchEnd { winner } => self.center.push(
                    match winner {
                        team::T => "Terrorists win the match!",
                        team::CT => "Counter-Terrorists win the match!",
                        _ => "The match is a draw!",
                    }
                    .into(),
                ),
            }
        }
        if dealt > 0.0 {
            self.dealt = (dealt, DEALT_SECONDS);
        }
        for (player, weapon, alt, origin, dir) in shots {
            let muzzle = self.scene.remote_muzzle(player);
            self.shot_effects(weapon, alt, origin, dir, muzzle, false, Some(player));
        }
    }

    /// Resolve this frame's weapon events: viewmodel/sounds, then (offline) bullets against the
    /// world and dummies. Online, the server resolves hits.
    fn weapon_events(&mut self) {
        let mut events = std::mem::take(&mut self.player.weapon_events);
        for e in &events {
            self.scene.weapon_event(e, &mut self.audio);
            if let WeaponEvent::Notice { text } | WeaponEvent::ArmCancel { notice: Some(text), .. } = *e {
                self.center.push(text.into());
            }
            if let WeaponEvent::Burst { weapon, on } = *e {
                // cstrike_english.txt #Switch_To_BurstFire / #Switch_To_FullAuto / #Switch_To_SemiAuto
                let auto = self.defs[weapon].combat.automatic;
                self.center.push(if on { "Switched to Burst-Fire mode" } else if auto { "Switched to automatic" } else { "Switched to semi-automatic" }.into());
            }
            let WeaponEvent::Fire { weapon, origin, dir, alt, .. } = *e else { continue };
            let muzzle = self.scene.view_muzzle();
            self.shot_effects(weapon, alt, origin, dir, muzzle, true, None);
            if self.net.is_some() {
                continue;
            }
            // shortcut: offline dummies take no backstab bonus; online the server applies it.
            let c = self.defs[weapon].mode(alt).combat;
            let hit = hitscan(&self.collision, self.scene.targets(), origin, dir, c.range);
            if let Some((id, g)) = hit.target {
                let dmg = hit_damage(c, hit.distance, g);
                self.hit_marker = 0.2;
                self.dealt = (dmg, DEALT_SECONDS);
                if self.scene.damage(id, g, dmg, &mut self.audio) {
                    self.kills += 1;
                    self.headshots += (g == group::HEAD) as u32;
                }
            }
        }
        events.clear();
        self.player.weapon_events = events; // keep the allocation
    }

    /// Muzzle flash, tracer, and (on a wall) a bullet hole and puff for one bullet from `origin`
    /// along `dir`. `muzzle`: where the flash/tracer start; `view`: the flash is on the
    /// first-person weapon; `shooter`: a networked player, whose own hitboxes don't stop it.
    #[allow(clippy::too_many_arguments)]
    fn shot_effects(&mut self, weapon: usize, alt: bool, origin: Vec3, dir: Vec3, muzzle: Option<Vec3>, view: bool, shooter: Option<u8>) {
        let Some(def) = self.defs.get(weapon) else { return };
        let c = def.mode(alt).combat;
        if c.clip.is_none() {
            // Melee: only the sound, from our own trace (the server decides the damage).
            let line = hitscan(&self.collision, self.scene.targets().chain(self.scene.remote_targets(shooter)), origin, dir, c.range);
            let hit = melee_hit(&self.collision, line, self.scene.remote_boxes(shooter), origin, dir, c.range);
            let at = if view { None } else { Some(origin) };
            // CS TEXTURETYPE_PlaySound traces on to twice the hit distance for the texture.
            let tex = crate::lightpoint::texture_at(&self.bsp, origin, origin + dir * c.range * 2.0);
            let surface = (self.materials.of(tex.unwrap_or("")), hit.point);
            self.scene.melee_sound(weapon, alt, hit.target.is_some(), hit.world, at, surface, &mut self.audio);
            return;
        }
        let range = c.range;
        let hit = hitscan(&self.collision, self.scene.targets().chain(self.scene.remote_targets(shooter)), origin, dir, range);
        // Sky is a non-solid leaf in hull 0, so the trace stops in the void behind it: no hole or puff there.
        let sky = |p: Vec3| self.collision.contents(p) == formats::bsp::contents::SKY;
        // Paintball room: a red (T) or blue (CT) ball flies the line and splats on the wall.
        let team = match shooter {
            Some(id) => self.remote_snaps.iter().find(|s| s.id == id).map_or(team::T, |s| s.team),
            None => self.net_team(),
        };
        let paint = (self.paintball() && def.paintball.is_some()).then_some((team == team::CT) as usize);
        if hit.world && !sky(hit.point - dir) && !sky(hit.point + dir) {
            let normal = self.collision.trace(origin, origin + dir * range, Hull::Point).normal;
            match paint {
                Some(c) => {
                    self.effects.splat(&self.atlas, hit.point, normal, c);
                    if let Some(a) = &mut self.audio {
                        let n = (hit.point.x.abs() as u32 + hit.point.y.abs() as u32) % 4 + 1;
                        a.play(&format!("misc/pb{n}.wav"), Some(hit.point), 1.0);
                    }
                }
                None => self.effects.impact(&self.atlas, hit.point, normal),
            }
        }
        // The bullet itself flies from the eye (holes above), but the tracer is drawn from the gun's
        // muzzle, as the flash is; `traceroffset` along the bullet only when no muzzle is known.
        let start = muzzle.unwrap_or(origin + dir * TRACER_OFFSET);
        if hit.distance > TRACER_OFFSET {
            self.effects.tracer(start, hit.point, paint);
        }
        // A paintball gun shows no muzzle flash, only the ball.
        if paint.is_none() {
            self.effects.flash(&self.atlas, start, if view { 12.0 } else { 22.0 }, view);
        }
    }

    fn render(&mut self) {
        let frame = match self.gpu.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t) | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
            other => {
                web_sys::console::warn_1(&format!("skipping frame: {other:?}").into());
                self.gpu.surface.configure(&self.gpu.device, &self.gpu.config);
                return;
            }
        };
        let view = frame.texture.create_view(&Default::default());
        let mut enc = self.gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("main"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.gpu.depth,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            self.world.draw(&mut pass, &self.vis);
            self.models.draw(&mut pass, false);
            if let Some(sky) = &self.sky {
                sky.draw(&mut pass);
            }
            self.effects_pass.draw_world(&mut pass);
        }
        {
            // First-person weapon over everything: keep colour, fresh depth.
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("viewmodel"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.gpu.depth,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            self.models.draw(&mut pass, true);
            self.effects_pass.draw_view(&mut pass);
        }
        self.gpu.queue.submit([enc.finish()]);
        self.gpu.queue.present(frame);
    }
}

/// The shot effect images from the common pak (`spr/`, `dcl/`; see `sim::weapons`).
fn effect_atlas(common: &[u8]) -> Result<Atlas, String> {
    use sim::weapons::{DECALS, EFFECT_SPRITES, SCORCH_DECALS};
    let pak = Pak::parse(common).map_err(|e| e.to_string())?;
    let get = |name: String| pak.get(&name).ok_or(format!("{name} is not in common.pak (re-bake it)"));
    let sprites = EFFECT_SPRITES.iter().map(|s| get(format!("spr/{s}"))).collect::<Result<Vec<_>, _>>()?;
    let decals = DECALS.iter().map(|d| get(format!("dcl/{d}"))).collect::<Result<Vec<_>, _>>()?;
    let scorches = SCORCH_DECALS.iter().map(|d| get(format!("dcl/{d}"))).collect::<Result<Vec<_>, _>>()?;
    let [f1, f2, f3, puff, fexplo, eexplo, zerog, smoke, glow, b1, b2, b3, b4, paint] = sprites[..] else { unreachable!("EFFECT_SPRITES has 14") };
    // The dark smoke puffs ride along as explosions[BLACK_SMOKE..] (same additive one-shot sprites).
    Atlas::build(&[f1, f2, f3], puff, &[fexplo, eexplo, zerog, b1, b2, b3, b4], smoke, glow, paint, &decals, &scorches)
}

/// Real time (monotonic) in seconds.
/// Stop sounds early (finished ones ignore it).
fn stop_all(sounds: &mut Vec<web_sys::AudioBufferSourceNode>) {
    for s in sounds.drain(..) {
        #[allow(deprecated)]
        let _ = s.stop();
    }
}

fn now_seconds() -> f64 {
    web_sys::window().and_then(|w| w.performance()).map_or(0.0, |p| p.now() / 1000.0)
}
