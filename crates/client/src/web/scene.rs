//! Models in the world: the first-person weapon (with its animation state and sound
//! events) and third-person players ("puppets"): offline target dummies and networked players.

use super::audio::Audio;
use super::model_pass::{Lighting, ModelId, ModelPass};
use super::gpu::Gpu;
use crate::anim::{build_matrices, find_sequence, sample, sequence_duration, BonePose};
use crate::camera::Camera;
use crate::lightpoint::light_at;
use crate::model::ModelMesh;
use crate::playeranim::{AnimInput, AnimScratch, BoneMerge, PlayerAnim, DEATH_SEQUENCES};
use crate::viewmodel::{Action, ViewAnim, ViewSequences};
use crate::vis::Frustum;
use formats::{bsp::Bsp, mdl::Mdl, pak::Pak};
use glam::{Mat4, Vec3};
use sim::combat::{group, player_absbox, Target, WeaponEvent, MAX_HEALTH};
use sim::protocol::{ItemSnap, PlayerSnap, KEVLAR_ITEM, SHIELD_ITEM, SUIT_ITEM};
use sim::weapons::{anim_ext, Secondary, Sequences, WeaponDef, WeaponDefs, KEVLAR_WORLD_MODEL, SHIELD_WORLD_MODEL, SUIT_WORLD_MODEL};
use std::collections::HashMap;

pub use sim::player::PLAYER_MODELS;
/// Models are never darker than this, so they stay readable in unlit corners.
const MIN_LIGHT: f32 = 0.12;
const SUN_DIR: Vec3 = Vec3::new(0.35, 0.25, -1.0);
/// Seconds a dummy stays dead before it stands up again.
const DUMMY_RESPAWN: f32 = 3.0;

struct Loaded {
    mdl: Mdl,
    gpu: ModelId,
}

struct Weapon {
    def: WeaponDef,
    view: usize,
    held: usize,
    seqs: ViewSequences,
    /// Secondary mode's set (silenced M4, knife stab) and the silencer on/off sequences.
    alt_seqs: Option<ViewSequences>,
    attach: Option<(usize, usize)>,
    /// The held (p_) model's `flash` bone: where third-person muzzle flashes and tracers start.
    held_flash: Option<usize>,
    /// The w_ model a dropped one is drawn with (none for the knife, which never drops).
    world: Option<usize>,
    /// The C4 once planted (`w_c4`; dropped, it is the backpack).
    planted: Option<usize>,
    /// Held with the tactical shield.
    shield: Option<ShieldVariant>,
    /// Fire sounds replacing both modes' (the paintball look).
    fire: Option<Vec<String>>,
    /// The normal look, and the paintball looks for T and CT (`Scene::set_paintball` copies one in).
    looks: Option<[Look; 3]>,
}

/// Everything a paintball skin swaps on a weapon.
#[derive(Clone)]
struct Look {
    view: usize,
    held: usize,
    held_flash: Option<usize>,
    world: Option<usize>,
    seqs: ViewSequences,
    alt_seqs: Option<ViewSequences>,
    attach: Option<(usize, usize)>,
    fire: Option<Vec<String>>,
}

/// A weapon's `models/shield/` view and held models; `seqs_up` idles with the shield raised.
struct ShieldVariant {
    view: usize,
    held: usize,
    held_flash: Option<usize>,
    seqs: ViewSequences,
    seqs_up: ViewSequences,
    up: usize,
    down: usize,
}

/// The tactical shield: carried, raised.
type Shield = (bool, bool);

impl Weapon {
    fn wear(&mut self, l: &Look) {
        (self.view, self.held, self.held_flash, self.world, self.attach) = (l.view, l.held, l.held_flash, l.world, l.attach);
        (self.seqs, self.alt_seqs, self.fire) = (l.seqs.clone(), l.alt_seqs.clone(), l.fire.clone());
    }

    /// The fire sounds of mode `alt` (none for melee: `melee_sound`).
    fn fire_sounds(&self, alt: bool) -> Vec<String> {
        let mode = self.def.mode(alt);
        match &self.fire {
            _ if mode.combat.clip.is_none() => vec![],
            Some(f) => f.clone(),
            None => mode.sounds.fire.clone(),
        }
    }

    fn seqs(&self, alt: bool, (shield, up): Shield) -> &ViewSequences {
        match (&self.shield, &self.alt_seqs) {
            (Some(s), _) if shield => if up { &s.seqs_up } else { &s.seqs },
            (_, Some(a)) if alt => a,
            _ => &self.seqs,
        }
    }

    fn view(&self, shield: bool) -> usize {
        self.shield.as_ref().filter(|_| shield).map_or(self.view, |s| s.view)
    }

    fn held(&self, shield: bool) -> usize {
        self.shield.as_ref().filter(|_| shield).map_or(self.held, |s| s.held)
    }

    fn held_flash(&self, shield: bool) -> Option<usize> {
        self.shield.as_ref().filter(|_| shield).map_or(self.held_flash, |s| s.held_flash)
    }
}

/// A third-person player: an offline target dummy (no AI; bots are out of scope) or a
/// networked player driven by interpolated snapshots.
struct Puppet {
    /// Network id (remotes) or index (dummies).
    id: u8,
    model: usize,
    weapon: usize,
    anim: PlayerAnim,
    /// Bone merge for the held model `merge_weapon` (model index, shield); rebuilt when it changes.
    merge: BoneMerge,
    merge_weapon: (usize, bool),
    /// Networked players: the tactical shield, carried and raised.
    shield: Shield,
    /// The parachute canopy: sequence (0 deploy, 1 idle, 2 detach) and seconds into it.
    chute: Option<(usize, f32)>,
    /// The canopy's harness bones (`Bip01` … `Spine2`) on this player's skeleton.
    chute_merge: BoneMerge,
    origin: Vec3,
    yaw: f32,
    pitch: f32,
    /// Scene time until which `yaw`/`pitch` stay on the last shot's direction, not the snapshot's.
    aim_until: f32,
    velocity: Vec3,
    ducked: bool,
    on_ground: bool,
    reloading: bool,
    alive: bool,
    /// Dummies only: health and scene time of the stand-up.
    health: f32,
    respawn_at: Option<f32>,
    /// Pose from the last animated frame (drawing; dummy hit tests).
    bones: Vec<Mat4>,
    /// World position of the held weapon's muzzle when last drawn.
    muzzle: Option<Vec3>,
}

/// Seconds a remote player's model keeps facing its last shot.
const AIM_HOLD: f32 = 0.15;

pub struct Scene {
    /// The first-person weapon is held in the left hand (CS `cl_righthand 0`): every v_ model flips.
    pub left_hand: bool,
    /// The paintball look is on, for this team (see `set_paintball`).
    paintball: Option<usize>,
    /// The night-vision light radius at the eye (0: off), as in `common.wgsl`.
    pub nvg: f32,
    /// Our tactical shield (picks the view model and its sequences).
    shield: Shield,
    /// The dropped shield's model.
    shield_item: usize,
    /// The map's floor armor (`KEVLAR_ITEM`, `SUIT_ITEM`).
    armor_items: [usize; 2],
    /// The parachute addon's canopy (`parachute.mdl`, from amx_parachute).
    parachute: usize,
    models: Vec<Loaded>,
    weapons: Vec<Weapon>,
    current: usize,
    /// The current weapon's silencer is on (selects its secondary sequence set).
    silenced: bool,
    view_anim: ViewAnim,
    time: f32,
    dummies: Vec<Puppet>,
    remotes: Vec<Puppet>,
    scratch: AnimScratch,
    poses: Vec<BonePose>,
    bones: Vec<Mat4>,
    held_bones: Vec<Mat4>,
    sounds: Vec<String>,
    rng: u32,
    /// The remote player being spectated in first person: not drawn (the camera is inside it).
    pub hidden_remote: Option<u8>,
    /// Dropped weapons (online), as the server last sent them.
    pub items: Vec<ItemSnap>,
    /// The planted bomb: where and its yaw.
    pub bomb: Option<(Vec3, f32)>,
}

/// The canopy's frame `t` seconds into `seq`: idle loops at framerate 0.4 (amx_parachute).
fn chute_frame(mdl: &Mdl, seq: usize, t: f32) -> f32 {
    let Some(s) = mdl.sequences.get(seq) else { return 0.0 };
    let frames = s.num_frames.max(1) as f32;
    if seq == 1 {
        (t * s.fps * 0.4) % frames
    } else {
        (t * s.fps).min(frames - 1.0)
    }
}

fn load_model(gpu: &Gpu, pass: &mut ModelPass, pak: &Pak, name: &str, index: &mut HashMap<String, usize>, models: &mut Vec<Loaded>) -> Result<usize, String> {
    if let Some(&i) = index.get(name) {
        return Ok(i);
    }
    let raw = pak.get(&format!("mdl/{}", name.to_lowercase())).ok_or_else(|| format!("model {name} is not in common.pak"))?;
    let mdl = Mdl::parse(raw).map_err(|e| format!("{name}: {e}"))?;
    let mesh = ModelMesh::build(&mdl)?;
    if !mesh.unsupported_effects.is_empty() {
        web_sys::console::info_1(&format!("{name}: chrome/additive textures drawn as plain textures: {:?}", mesh.unsupported_effects).into());
    }
    let gpu_id = pass.add_model(gpu, name, &mesh);
    models.push(Loaded { mdl, gpu: gpu_id });
    index.insert(name.to_string(), models.len() - 1);
    Ok(models.len() - 1)
}

impl Scene {
    pub fn load(gpu: &Gpu, pass: &mut ModelPass, common: &[u8], weapons_json: &str) -> Result<Scene, String> {
        let pak = Pak::parse(common).map_err(|e| e.to_string())?;
        let defs = WeaponDefs::from_json(weapons_json)?;
        let (mut index, mut models) = (HashMap::new(), Vec::new());
        for p in PLAYER_MODELS {
            load_model(gpu, pass, &pak, p, &mut index, &mut models)?;
        }
        let mut weapons = Vec::new();
        for def in defs.weapons {
            // One look: the view model with `seqs` (None: the def's own names), the held and world models.
            let mut look = |view_model: &str, seqs: Option<&Sequences>, player_model: &str, world_model: Option<&String>, fire: Option<Vec<String>>| -> Result<Look, String> {
                let view = load_model(gpu, pass, &pak, view_model, &mut index, &mut models)?;
                let held = load_model(gpu, pass, &pak, player_model, &mut index, &mut models)?;
                let mdl = &models[view].mdl;
                let seqs_ = ViewSequences::resolve(seqs.unwrap_or(&def.sequences), &def, mdl)?;
                // A custom set replaces the secondary mode's too (the pb MP5 has no secondary).
                let alt_seqs = if def.secondary.is_some() { Some(ViewSequences::resolve(seqs.unwrap_or(def.mode(true).sequences), &def, mdl)?) } else { None };
                let attach = match &def.secondary {
                    Some(Secondary::Silencer { attach, detach, .. }) => {
                        let find = |n: &str| find_sequence(mdl, n).ok_or_else(|| format!("{}: sequence {n:?} not in {view_model}", def.id));
                        Some((find(attach)?, find(detach)?))
                    }
                    _ => None,
                };
                let held_flash = models[held].mdl.bones.iter().position(|b| b.name.eq_ignore_ascii_case("flash"));
                let world = world_model.map(|m| load_model(gpu, pass, &pak, m, &mut index, &mut models)).transpose()?;
                Ok(Look { view, held, held_flash, world, seqs: seqs_, alt_seqs, attach, fire })
            };
            let normal = look(&def.view_model, None, &def.player_model, def.world_model.as_ref(), None)?;
            let looks = match &def.paintball {
                None => None,
                Some(pb) => {
                    let fire = (!pb.fire.is_empty()).then(|| pb.fire.clone());
                    let world = pb.world_model.as_ref().or(def.world_model.as_ref());
                    let t = look(&pb.view_model, pb.sequences.as_ref(), &pb.player_model, world, fire.clone())?;
                    let ct = look(pb.view_model_ct.as_ref().unwrap_or(&pb.view_model), pb.sequences.as_ref(), &pb.player_model, world, fire)?;
                    Some([normal.clone(), t, ct])
                }
            };
            let Look { view, held, held_flash, world, seqs, alt_seqs, attach, .. } = normal;
            let planted = def.bomb.as_ref().map(|b| load_model(gpu, pass, &pak, &b.planted_model, &mut index, &mut models)).transpose()?;
            let shield = match &def.shield {
                None => None,
                Some(sm) => {
                    let view = load_model(gpu, pass, &pak, &sm.view_model, &mut index, &mut models)?;
                    let held = load_model(gpu, pass, &pak, &sm.player_model, &mut index, &mut models)?;
                    let mdl = &models[view].mdl;
                    let find = |n: &str| find_sequence(mdl, n).ok_or_else(|| format!("{}: sequence {n:?} not in {}", def.id, sm.view_model));
                    let seqs = ViewSequences::resolve(&sm.sequences, &def, mdl)?;
                    let seqs_up = ViewSequences { idle: find(&sm.idle_up)?, ..seqs.clone() };
                    let held_flash = models[held].mdl.bones.iter().position(|b| b.name.eq_ignore_ascii_case("flash"));
                    Some(ShieldVariant { view, held, held_flash, seqs, seqs_up, up: find(&sm.up)?, down: find(&sm.down)? })
                }
            };
            weapons.push(Weapon { def, view, held, seqs, alt_seqs, attach, held_flash, world, planted, shield, fire: None, looks });
        }
        let shield_item = load_model(gpu, pass, &pak, SHIELD_WORLD_MODEL, &mut index, &mut models)?;
        let armor_items = [load_model(gpu, pass, &pak, KEVLAR_WORLD_MODEL, &mut index, &mut models)?, load_model(gpu, pass, &pak, SUIT_WORLD_MODEL, &mut index, &mut models)?];
        let parachute = load_model(gpu, pass, &pak, sim::player::PARACHUTE_MODEL, &mut index, &mut models)?;
        let view_anim = ViewAnim::new(&weapons[0].seqs);
        Ok(Scene {
            left_hand: false,
            paintball: None,
            nvg: 0.0,
            shield: (false, false),
            shield_item,
            armor_items,
            parachute,
            models,
            weapons,
            current: 0,
            silenced: false,
            view_anim,
            time: 0.0,
            dummies: Vec::new(),
            remotes: Vec::new(),
            scratch: AnimScratch::default(),
            poses: vec![BonePose::default(); crate::anim::MAX_BONES],
            bones: Vec::new(),
            held_bones: Vec::new(),
            sounds: Vec::new(),
            rng: 0x2F6B_1D3A,
            hidden_remote: None,
            items: Vec::new(),
            bomb: None,
        })
    }

    fn random(&mut self, n: usize) -> usize {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        self.rng as usize % n.max(1)
    }

    pub fn weapon_names(&self) -> Vec<String> {
        self.weapons.iter().map(|w| w.def.name.clone()).collect()
    }

    pub fn current_weapon(&self) -> usize {
        self.current
    }

    /// Show the simulation's current weapon (plays the draw animation when it changes, also when
    /// the change came from the server rather than a local event).
    /// Getting or losing the shield draws the weapon again, with the other view model.
    /// Paintball room look (`Some(team)`: 0 T, 1 CT; the view model comes in the team's colour), or
    /// the normal one. The weapon in hand is redrawn when it changes.
    pub fn set_paintball(&mut self, team: Option<usize>) {
        if team == self.paintball {
            return;
        }
        self.paintball = team;
        for w in &mut self.weapons {
            if let Some(looks) = w.looks.clone() {
                w.wear(&looks[team.map_or(0, |t| 1 + t.min(1))]);
            }
        }
        self.view_anim.play(self.weapons[self.current].seqs(self.silenced, self.shield), Action::Draw);
    }

    pub fn sync_weapon(&mut self, current: usize, silenced: bool, shield: Shield) {
        let drawn = shield.0 != self.shield.0;
        self.shield = shield;
        if current < self.weapons.len() && (current != self.current || drawn) {
            self.current = current;
            self.silenced = silenced;
            self.view_anim.play(self.weapons[current].seqs(silenced, shield), Action::Draw);
        }
        self.silenced = silenced;
    }


    fn puppet(&self, id: u8, model: usize, weapon: usize) -> Puppet {
        let model = model.min(PLAYER_MODELS.len() - 1);
        let weapon = weapon.min(self.weapons.len() - 1);
        let merge = BoneMerge::new(&self.models[self.weapons[weapon].held(false)].mdl, &self.models[model].mdl);
        Puppet {
            id,
            model,
            weapon,
            anim: PlayerAnim::default(),
            merge,
            merge_weapon: (self.weapons[weapon].held(false), false),
            chute: None,
            chute_merge: BoneMerge::new(&self.models[self.parachute].mdl, &self.models[model].mdl),
            shield: (false, false),
            origin: Vec3::ZERO,
            yaw: 0.0,
            pitch: 0.0,
            aim_until: 0.0,
            velocity: Vec3::ZERO,
            ducked: false,
            on_ground: true,
            reloading: false,
            alive: true,
            health: MAX_HEALTH,
            respawn_at: None,
            bones: Vec::new(),
            muzzle: None,
        }
    }

    /// Update networked players from interpolated snapshots (adds, removes, deaths, respawns).
    pub fn sync_remotes(&mut self, snaps: &[PlayerSnap]) {
        // A new team or skin (applied at respawn) needs a new puppet.
        let model_of = |id: u8| snaps.iter().find(|s| s.id == id).map(|s| (s.model as usize).min(PLAYER_MODELS.len() - 1));
        self.remotes.retain(|r| model_of(r.id) == Some(r.model));
        for s in snaps {
            if !self.remotes.iter().any(|r| r.id == s.id) {
                let p = self.puppet(s.id, s.model as usize, s.weapon as usize);
                self.remotes.push(p);
            }
            let r = self.remotes.iter_mut().find(|r| r.id == s.id).expect("just added");
            let mdl = &self.models[r.model].mdl;
            if r.alive && !s.alive {
                r.anim.die(mdl, DEATH_SEQUENCES[(s.death_seq as usize).min(DEATH_SEQUENCES.len() - 1)]);
            } else if !r.alive && s.alive {
                r.anim = PlayerAnim::default();
            }
            r.alive = s.alive;
            r.weapon = (s.weapon as usize).min(self.weapons.len() - 1);
            (r.origin, r.velocity, r.ducked, r.on_ground, r.reloading) = (s.origin, s.velocity, s.ducked, s.on_ground, s.reloading);
            if self.time >= r.aim_until {
                (r.yaw, r.pitch) = (s.yaw, s.pitch);
            }
            r.shield = (s.shield, s.shield_up);
            // amx_parachute: the canopy deploys when it opens, detaches on landing, and is
            // gone at once when E is let go in the air.
            r.chute = match (r.chute, s.parachute && s.alive) {
                (None | Some((2, _)), true) => Some((0, 0.0)),
                (Some((0 | 1, _)), false) => s.on_ground.then_some((2, 0.0)),
                (c, _) => c,
            };
        }
    }

    pub fn remote_origin(&self, id: u8) -> Option<Vec3> {
        self.remotes.iter().find(|r| r.id == id).map(|r| r.origin)
    }

    /// A networked player's gunshot, heard at its position.
    /// `dir`: the shot's direction; the model turns to it, since the snapshot only carries the
    /// yaw of the last command in a tick, not the one that fired.
    pub fn remote_fire(&mut self, id: u8, weapon: usize, alt: bool, dir: Vec3, audio: &mut Option<Audio>) {
        // (callers skip shotgun pellets after the first)
        if let Some(r) = self.remotes.iter_mut().find(|r| r.id == id) {
            r.anim.fire();
            // Inverse of `sim::combat::angle_vectors` (pitch positive looking down).
            (r.yaw, r.pitch) = (dir.y.atan2(dir.x).to_degrees(), -dir.z.clamp(-1.0, 1.0).asin().to_degrees());
            r.aim_until = self.time + AIM_HOLD;
        }
        let (Some(at), Some(w)) = (self.remote_origin(id), self.weapons.get(weapon)) else { return };
        let fire = w.fire_sounds(alt);
        if let (Some(snd), Some(a)) = (self.pick(&fire), audio.as_mut()) {
            a.play(snd, Some(at), 1.0);
        }
    }

    /// A networked player's grenade throw: the third-person throw animation.
    pub fn remote_throw(&mut self, id: u8) {
        if let Some(r) = self.remotes.iter_mut().find(|r| r.id == id) {
            r.anim.fire();
        }
    }

    /// Online play has no dummies.
    pub fn clear_dummies(&mut self) {
        self.dummies.clear();
    }

    pub fn defs(&self) -> Vec<WeaponDef> {
        self.weapons.iter().map(|w| w.def.clone()).collect()
    }

    fn pick<'a>(&mut self, list: &'a [String]) -> Option<&'a String> {
        let k = self.random(list.len());
        list.get(k)
    }

    /// React to a simulation weapon event: viewmodel animation and the weapon's own sounds.
    pub fn weapon_event(&mut self, e: &WeaponEvent, audio: &mut Option<Audio>) {
        let mut play = |s: &str, v: f32| {
            if let Some(a) = audio.as_mut() {
                a.play(s, None, v);
            }
        };
        match *e {
            WeaponEvent::Deploy { weapon } => {
                self.current = weapon;
                self.shield.1 = false;
                self.view_anim.play(self.weapons[weapon].seqs(self.silenced, self.shield), Action::Draw);
            }
            WeaponEvent::Fire { pellet, .. } if pellet > 0 => {}
            WeaponEvent::Fire { weapon, alt, left, last, .. } => {
                self.view_anim.play_shot(self.weapons[weapon].seqs(alt, self.shield), left, last);
                let fire = self.weapons[weapon].fire_sounds(alt);
                if let Some(snd) = self.pick(&fire) {
                    play(snd, 1.0);
                }
            }
            WeaponEvent::Empty { weapon } => {
                if let Some(snd) = &self.weapons[weapon].def.sounds.empty {
                    play(snd, 0.8);
                }
            }
            WeaponEvent::Reload { weapon } => {
                let seqs = self.weapons[weapon].seqs(self.silenced, self.shield);
                match seqs.start_reload {
                    Some(s) => self.view_anim.play_seq_as(s, Action::Reload),
                    None => {
                        self.view_anim.play(seqs, Action::Reload);
                        // Some skins' clips (the paintball MP5's) are shorter than the reload: stretch to it.
                        let w = &self.weapons[weapon];
                        let d = sequence_duration(&self.models[w.view(self.shield.0)].mdl, self.view_anim.seq);
                        let r = w.def.mode(self.silenced).combat.reload_time;
                        if d > 0.0 && r > 0.0 {
                            self.view_anim.speed = d / r;
                        }
                    }
                }
            }
            WeaponEvent::Insert { weapon } => self.view_anim.play(self.weapons[weapon].seqs(false, self.shield), Action::Reload),
            WeaponEvent::ReloadEnd { weapon } => {
                if let Some(s) = self.weapons[weapon].seqs(false, self.shield).after_reload {
                    self.view_anim.play_seq_as(s, Action::Reload);
                }
            }
            WeaponEvent::Zoom { weapon, .. } => {
                // CS: the snipers' scope clicks; the AUG/SG552 sights are silent.
                if self.weapons[weapon].def.zoom_fovs().len() > 1 {
                    play("weapons/zoom.wav", 0.2);
                }
            }
            WeaponEvent::Burst { .. } => {}
            WeaponEvent::PullPin { weapon } => self.view_anim.play(self.weapons[weapon].seqs(false, self.shield), Action::Hold),
            WeaponEvent::Throw { weapon, .. } | WeaponEvent::Arm { weapon } => self.view_anim.play_shot(self.weapons[weapon].seqs(false, self.shield), false, false),
            WeaponEvent::ArmPlace { weapon } => {
                if let Some(s) = self.weapons[weapon].seqs.place {
                    self.view_anim.play_seq_as(s, Action::Hold);
                }
            }
            WeaponEvent::ArmCancel { weapon, placing, .. } => self.view_anim.play(self.weapons[weapon].seqs(false, self.shield), if placing { Action::Draw } else { Action::Idle }),
            WeaponEvent::Plant { .. } | WeaponEvent::Notice { .. } => {}
            WeaponEvent::Shield { weapon, up } => {
                self.shield.1 = up;
                if let Some(s) = &self.weapons[weapon].shield {
                    self.view_anim.play_seq_as(if up { s.up } else { s.down }, Action::Special);
                }
            }
            WeaponEvent::Silencer { weapon, on } => {
                self.silenced = on;
                if let Some((attach, detach)) = self.weapons[weapon].attach {
                    self.view_anim.play_seq(if on { attach } else { detach });
                }
            }
        }
    }

    /// A knife swing's one sound, as CS plays it: `hit` on a player, `hit_wall` on the world,
    /// the `fire` slash only on a miss. `at`: None for our own swing. `surface`: the wall's
    /// material and the hit point, for a world hit.
    #[allow(clippy::too_many_arguments)]
    pub fn melee_sound(&mut self, weapon: usize, alt: bool, player: bool, world: bool, at: Option<Vec3>, surface: (u8, Vec3), audio: &mut Option<Audio>) {
        let s = self.weapons[weapon].def.mode(alt).sounds;
        let list = if player { s.hit.clone() } else if world { s.hit_wall.clone() } else { s.fire.clone() };
        if let (Some(snd), Some(a)) = (self.pick(&list), audio.as_mut()) {
            a.play(snd, at, 1.0);
        }
        // CS TEXTURETYPE_PlaySound: the surface's material sound with it, at the hit point.
        if world && !player {
            let (sounds, volume) = crate::materials::hit(surface.0);
            let snd = sounds[self.random(sounds.len())];
            if let Some(a) = audio.as_mut() {
                a.play(snd, Some(surface.1), volume);
            }
        }
    }

    /// Advance viewmodel and dummy animations (and dummy respawns); play viewmodel sound events.
    pub fn animate(&mut self, dt: f32, audio: &mut Option<Audio>) {
        self.time += dt;
        let w = &self.weapons[self.current];
        self.sounds.clear();
        self.view_anim.update(&self.models[w.view(self.shield.0)].mdl, w.seqs(self.silenced, self.shield), dt, &mut self.sounds);
        if let Some(a) = audio {
            for s in &self.sounds {
                a.play(s, None, 0.8);
            }
        }
        for d in &mut self.dummies {
            if d.respawn_at.is_some_and(|t| self.time >= t) {
                d.respawn_at = None;
                d.alive = true;
                d.health = MAX_HEALTH;
                d.anim = PlayerAnim::default();
            }
        }
        for d in self.dummies.iter_mut().chain(self.remotes.iter_mut()) {
            let pm = &self.models[d.model].mdl;
            let input = AnimInput { origin: d.origin, yaw: d.yaw, pitch: d.pitch, velocity: d.velocity, ducked: d.ducked, on_ground: d.on_ground, reloading: d.reloading, anim_ext: anim_ext(&self.weapons[d.weapon].def, d.shield.0, d.shield.1) };
            d.anim.update(pm, &input, dt, &mut self.scratch, &mut d.bones);
        }
        let chute = &self.models[self.parachute].mdl;
        for r in &mut self.remotes {
            let Some((seq, t)) = &mut r.chute else { continue };
            *t += dt;
            let frames = chute.sequences.get(*seq).map_or(1, |s| s.num_frames) as f32;
            // shortcut: the plugin steps frames per server think; here the sequence's own fps.
            if *seq == 0 && chute_frame(chute, 0, *t) >= frames * 100.0 / 255.0 {
                r.chute = Some((1, 0.0)); // deploy stops at pev->frame 100 of 255, then idle
            } else if *seq == 2 && chute_frame(chute, 2, *t) >= frames - 1.0 {
                r.chute = None;
            }
        }
    }

    /// Where the first-person weapon's muzzle is (attachment 0 of the v_ model, as last drawn).
    pub fn view_muzzle(&self) -> Option<Vec3> {
        let mdl = &self.models[self.weapons[self.current].view].mdl;
        let a = mdl.attachments.first()?;
        Some(self.bones.get(a.bone as usize)?.transform_point3(Vec3::from(a.org)))
    }

    /// Where a networked player's muzzle is (as last drawn).
    pub fn remote_muzzle(&self, id: u8) -> Option<Vec3> {
        self.remotes.iter().find(|r| r.id == id).and_then(|r| r.muzzle)
    }

    /// Living networked players except `except` as `(id, origin, ducked)`, for the knife's hull trace.
    pub fn remote_boxes(&self, except: Option<u8>) -> impl Iterator<Item = (usize, Vec3, bool)> + '_ {
        self.remotes.iter().filter(move |r| r.alive && Some(r.id) != except).map(|r| (r.id as usize, r.origin, r.ducked))
    }

    /// Living networked players except `except` as targets, for where effects stop (not damage).
    pub fn remote_targets(&self, except: Option<u8>) -> impl Iterator<Item = Target<'_>> {
        self.remotes.iter().filter(move |r| r.alive && !r.bones.is_empty() && Some(r.id) != except).map(|r| Target {
            id: r.id as usize,
            hitboxes: &self.models[r.model].mdl.hitboxes,
            bones: &r.bones,
            shield: r.shield.0 && self.weapons[r.weapon].def.bomb.is_none(),
            absbox: Some(player_absbox(r.origin, r.ducked)),
        })
    }

    /// Living dummies as hitscan targets (posed as last drawn).
    pub fn targets(&self) -> impl Iterator<Item = Target<'_>> {
        self.dummies.iter().enumerate().filter(|(_, d)| d.alive && !d.bones.is_empty()).map(|(id, d)| Target {
            id,
            hitboxes: &self.models[d.model].mdl.hitboxes,
            bones: &d.bones,
            shield: false,
            absbox: None, // dummies are local practice targets, not engine-linked players
        })
    }

    /// Damage dummy `id`; plays hit/death sounds. Returns true if this killed it.
    pub fn damage(&mut self, id: usize, hit_group: i32, amount: f32, audio: &mut Option<Audio>) -> bool {
        let n = self.random(3) + 1;
        let Some(d) = self.dummies.get_mut(id) else { return false };
        if !d.alive {
            return false;
        }
        d.health -= amount;
        let at = d.origin;
        let killed = d.health <= 0.0;
        let hit_snd = if hit_group == group::HEAD { format!("player/headshot{n}.wav") } else { format!("player/bhit_flesh-{n}.wav") };
        if killed {
            let seq = match hit_group {
                _ if d.ducked => "crouch_die".to_string(),
                group::HEAD => "head".to_string(),
                group::STOMACH => "gutshot".to_string(),
                _ => format!("death{n}"),
            };
            d.anim.die(&self.models[d.model].mdl, &seq);
            d.alive = false;
            d.respawn_at = Some(self.time + DUMMY_RESPAWN);
        }
        if let Some(a) = audio {
            a.play(&hit_snd, Some(at), 1.0);
            if killed {
                a.play(&format!("player/die{n}.wav"), Some(at), 1.0);
            }
        }
        killed
    }

    /// Place the four player models as target dummies at spawns near `near`: idle, running in place,
    /// crouch-running in place, idle.
    pub fn add_showcase(&mut self, bsp: &Bsp, near: Vec3) {
        let mut spawns: Vec<Vec3> = bsp
            .entities
            .iter()
            .filter(|e| matches!(e.classname(), "info_player_start" | "info_player_deathmatch"))
            .filter_map(|e| e.origin().map(Vec3::from))
            .filter(|o| o.distance(near) > 40.0)
            .collect();
        spawns.sort_by(|a, b| a.distance(near).total_cmp(&b.distance(near)));
        let setups: [(usize, Vec3, bool); 4] = [(0, Vec3::ZERO, false), (5, Vec3::new(150.0, 0.0, 0.0), false), (2, Vec3::new(75.0, 0.0, 0.0), true), (7, Vec3::ZERO, false)];
        for (i, ((model, velocity, ducked), origin)) in setups.into_iter().zip(spawns).enumerate() {
            let mut d = self.puppet(i as u8, model, model % self.weapons.len());
            d.yaw = (near - origin).truncate().to_angle().to_degrees();
            d.origin = if ducked { origin - Vec3::Z * 18.0 } else { origin };
            (d.velocity, d.ducked) = (velocity, ducked);
            self.dummies.push(d);
        }
    }

    /// Queue all models for drawing (animation state was advanced by `animate`).
    pub fn queue(&mut self, pass: &mut ModelPass, bsp: &Bsp, cam: &Camera, aspect: f32, brightness: f32, viewmodel: bool) {
        let nvg = self.nvg;
        let vp = cam.view_proj(aspect);
        let frustum = Frustum::from_view_proj(&vp);
        let light_for = |p: Vec3| Lighting {
            // shortcut: night vision lights models like lightmaps (`nvg_light`), not GoldSrc's studio dlight falloff.
            color: light_at(bsp, p).unwrap_or(Vec3::splat(0.5)).max(Vec3::splat(MIN_LIGHT)) + Vec3::new(1.0, 20.0, 1.0) * (nvg - p.distance(cam.origin)).max(0.0) / (256.0 * 255.0),
            brightness,
            dir: SUN_DIR,
            directional: 0.4,
        };

        let hidden = self.hidden_remote;
        for sp in self.dummies.iter_mut().chain(self.remotes.iter_mut().filter(|r| Some(r.id) != hidden)) {
            let pm = &self.models[sp.model];
            if sp.bones.is_empty() || !frustum.intersects_aabb(sp.origin - Vec3::splat(40.0), sp.origin + Vec3::splat(40.0)) {
                continue;
            }
            let light = light_for(sp.origin);
            pass.push(pm.gpu, &vp, &light, &sp.bones, false);
            if !sp.alive {
                continue; // a dead player's gun is on the ground (dropped), not in its hands
            }
            let w = &self.weapons[sp.weapon];
            let wm = &self.models[w.held(sp.shield.0)];
            if sp.merge_weapon != (w.held(sp.shield.0), sp.shield.0) {
                sp.merge = BoneMerge::new(&wm.mdl, &pm.mdl);
                sp.merge_weapon = (w.held(sp.shield.0), sp.shield.0);
            }
            if let Some((seq, t)) = sp.chute {
                // MOVETYPE_FOLLOW: the harness bones merge onto the player's spine (the pack sits on
                // its back); the canopy bones play the chute's own sequence.
                let m = &self.models[self.parachute];
                sp.chute_merge.update(&m.mdl, &sp.bones, Mat4::IDENTITY, seq, chute_frame(&m.mdl, seq, t), &mut self.bones);
                pass.push(m.gpu, &vp, &light, &self.bones, false);
            }
            sp.merge.update(&wm.mdl, &sp.bones, Mat4::IDENTITY, 0, 0.0, &mut self.held_bones);
            sp.muzzle = w.held_flash(sp.shield.0).and_then(|i| self.held_bones.get(i)).map(|m| m.w_axis.truncate());
            pass.push(wm.gpu, &vp, &light, &self.held_bones, false);
        }
        // Dropped guns: their w_ model's first frame, lying where the server says, turned to the
        // dropper's yaw (CS weaponbox angles).
        for it in &self.items {
            let w = match it.weapon {
                SHIELD_ITEM => Some(self.shield_item),
                KEVLAR_ITEM => Some(self.armor_items[0]),
                SUIT_ITEM => Some(self.armor_items[1]),
                i => self.weapons.get(i as usize).and_then(|w| w.world),
            };
            let Some(w) = w else { continue };
            if !frustum.intersects_aabb(it.origin - Vec3::splat(32.0), it.origin + Vec3::splat(32.0)) {
                continue;
            }
            let m = &self.models[w];
            sample(&m.mdl, 0, 0.0, 0.0, &mut self.poses);
            build_matrices(&m.mdl, &self.poses, Mat4::from_translation(it.origin) * Mat4::from_rotation_z(it.yaw.to_radians()), &mut self.bones);
            pass.push(m.gpu, &vp, &light_for(it.origin + Vec3::Z * 8.0), &self.bones, false);
        }
        if let (Some((at, yaw)), Some(w)) = (self.bomb, self.weapons.iter().find_map(|w| w.planted)) {
            let m = &self.models[w];
            sample(&m.mdl, 0, 0.0, 0.0, &mut self.poses);
            build_matrices(&m.mdl, &self.poses, Mat4::from_translation(at) * Mat4::from_rotation_z(yaw.to_radians()), &mut self.bones);
            pass.push(m.gpu, &vp, &light_for(at + Vec3::Z * 8.0), &self.bones, false);
        }
        if !viewmodel {
            return;
        }

        // First-person weapon: anchored at the eye, rotated by the view angles (+X forward).
        let w = &self.weapons[self.current];
        let vm = &self.models[w.view(self.shield.0)];
        // Left-handed v_ models are mirrored across the view's left axis (like `cl_righthand 1`),
        // and every model is mirrored once more for the left hand (the H menu).
        // Models are drawn without culling, so the flipped winding is harmless.
        // The `models/shield/` v_ models are authored right-handed (shield left, weapon right).
        let mirrored = w.def.view_left_handed && !(self.shield.0 && w.shield.is_some());
        let hand = if mirrored != self.left_hand { -1.0 } else { 1.0 };
        let root = Mat4::from_translation(cam.origin)
            * Mat4::from_rotation_z(cam.yaw.to_radians())
            * Mat4::from_rotation_y(cam.pitch.to_radians())
            * Mat4::from_scale(Vec3::new(1.0, hand, 1.0));
        let frame = self.view_anim.frame(&vm.mdl);
        sample(&vm.mdl, self.view_anim.seq, frame, 0.0, &mut self.poses);
        build_matrices(&vm.mdl, &self.poses, root, &mut self.bones);
        let light = Lighting { directional: 0.25, ..light_for(cam.origin) };
        // The viewmodel keeps a fixed 90° FOV (as GoldSrc does) so a wide FOV doesn't stretch it.
        let view_cam = Camera { fov_x: 90.0, ..*cam };
        pass.push(vm.gpu, &view_cam.view_proj_near(aspect, 1.0), &light, &self.bones, true);
    }
}
