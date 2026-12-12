//! Data-driven weapon definitions (`data/weapons.json`). Adding a weapon means adding an
//! entry there and its assets; no engine code changes.

use serde::Deserialize;

/// Inventory slots (CS `*_SLOT`, keys 1-5).
pub mod slot {
    pub const PRIMARY: u8 = 1;
    pub const PISTOL: u8 = 2;
    pub const KNIFE: u8 = 3;
    pub const GRENADE: u8 = 4;
    pub const C4: u8 = 5;
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WeaponDef {
    pub id: String,
    pub name: String,
    /// Inventory slot, see [`slot`].
    pub slot: u8,
    /// First-person model file name in the common pak (`mdl/<name>`).
    pub view_model: String,
    /// Model attached to third-person players.
    pub player_model: String,
    /// Model of the weapon lying on the ground (dropped).
    #[serde(default)]
    pub world_model: Option<String>,
    /// Suffix of the player model's aim/shoot sequences (`ref_aim_<ext>`).
    pub anim_ext: String,
    /// The v_ model is authored left-handed and must be mirrored to sit in the right hand.
    #[serde(default)]
    pub view_left_handed: bool,
    /// Ammo type id (an entry of `WeaponDefs::ammo`); `None` for the knife.
    #[serde(default)]
    pub ammo: Option<String>,
    /// Resolved index of `ammo` in `WeaponDefs::ammo`.
    #[serde(skip)]
    pub ammo_index: Option<usize>,
    /// The most reserve ammo of that type a player can carry (resolved from `WeaponDefs::ammo`).
    #[serde(skip)]
    pub ammo_max: u32,
    /// For sale in the buy menu.
    #[serde(default)]
    pub buy: Option<Buy>,
    pub sequences: Sequences,
    pub sounds: Sounds,
    pub combat: Combat,
    /// Right-click behaviour, if any.
    #[serde(default)]
    pub secondary: Option<Secondary>,
    /// A thrown grenade (slot 4): its `combat.damage`/`range` are the blast's damage and radius,
    /// its ammo type is the count carried.
    #[serde(default)]
    pub grenade: Option<Grenade>,
    /// The C4 (slot 5): planted at a bomb site, its `combat.damage`/`range` are the blast's.
    #[serde(default)]
    pub bomb: Option<Bomb>,
    /// Held with the tactical shield (pistols but the Elites, the knife, grenades): its
    /// `models/shield/` view and player models.
    #[serde(default)]
    pub shield: Option<ShieldModels>,
    /// Its look in a paintball room (AMXX Paintball Mod swaps the models of the real weapons).
    #[serde(default)]
    pub paintball: Option<PaintballModels>,
}

/// A weapon's paintball skin: models, and sequences/fire sounds where they differ.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PaintballModels {
    pub view_model: String,
    /// The counter-terrorists' view model, if not `view_model` (the gun comes in team colours).
    #[serde(default)]
    pub view_model_ct: Option<String>,
    pub player_model: String,
    #[serde(default)]
    pub world_model: Option<String>,
    /// `None`: the weapon's own (and its secondary mode's) sequence names.
    #[serde(default)]
    pub sequences: Option<Sequences>,
    /// Replaces the fire sounds of both modes when given.
    #[serde(default)]
    pub fire: Vec<String>,
}

/// A weapon's tactical shield variant (ReGameDLL `Deploy` with `HasShield()`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShieldModels {
    pub view_model: String,
    pub player_model: String,
    pub sequences: Sequences,
    /// Raising and lowering the shield, and the idle while it is raised.
    pub up: String,
    pub down: String,
    pub idle_up: String,
}

/// The dropped tactical shield (CS `CWShield`).
pub const SHIELD_WORLD_MODEL: &str = "w_shield.mdl";
/// Kevlar and the assault suit lying on the floor (CS `armoury_entity` items 16, 17).
pub const KEVLAR_WORLD_MODEL: &str = "w_kevlar.mdl";
pub const SUIT_WORLD_MODEL: &str = "w_assault.mdl";
/// CS `SHIELDGUN_PRICE`.
pub const SHIELD_PRICE: u32 = 2200;
/// CS `ShieldSecondaryFire`: the speed with the shield raised.
pub const SHIELD_UP_MAX_SPEED: f32 = 180.0;

/// The player model's aim/shoot sequence suffix: CS `m_szAnimExtention` with a shield
/// ("shielded" raised, else "shieldgun"/"shieldknife"/"shieldgren"); the C4 is held as usual.
pub fn anim_ext(def: &WeaponDef, shield: bool, up: bool) -> &str {
    match (shield && def.shield.is_some(), up, def.anim_ext.as_str()) {
        (false, ..) => &def.anim_ext,
        (true, true, _) => "shielded",
        (true, false, "knife") => "shieldknife",
        (true, false, "grenade") => "shieldgren",
        _ => "shieldgun",
    }
}

/// The C4's planted model and sounds (ReGameDLL `wpn_c4.cpp`, `CGrenade::C4Think`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bomb {
    pub planted_model: String,
    pub plant: String,
    /// The beep of each wave, quieter-carrying as the timer runs down.
    pub beeps: Vec<String>,
    pub disarm: String,
    pub disarmed: String,
    pub explode: String,
    pub debris: Vec<String>,
}

/// CS `C4_ARMING_ON_TIME`.
pub const C4_ARMING_TIME: f32 = 3.0;
/// CS `mp_c4timer`: seconds from the plant to the blast.
pub const C4_TIMER: u32 = 45;

/// What a grenade does once thrown (ReGameDLL `ggrenade.cpp`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Grenade {
    pub kind: GrenadeKind,
    /// `pev->gravity` and `pev->friction` of the bouncing grenade.
    pub gravity: f32,
    pub friction: f32,
    /// CS flashbang: after a throw the player switches away even with one left (`RetireWeapon`).
    #[serde(default)]
    pub retire: bool,
    pub bounce: Vec<String>,
    pub explode: Vec<String>,
    /// Played with the explosion at volume 0.55 (HE).
    #[serde(default)]
    pub debris: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GrenadeKind {
    He,
    Flash,
    Smoke,
}

/// Seconds from the throw to the blast (all three CS grenades; smoke also waits to stop).
pub const GRENADE_FUSE: f32 = 1.5;

/// Buy menu entry (CS `WeaponInfoStruct`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Buy {
    pub price: u32,
    /// The only team that may buy it ("t" or "ct"); `None`: both.
    #[serde(default)]
    pub team: Option<String>,
    /// Buy menu category: "pistol", "shotgun", "smg", "rifle", "mg", "equipment".
    pub menu: String,
}

/// An ammo type (CS `AmmoInfoStruct`): what a player can carry and what a pack costs.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ammo {
    pub id: String,
    pub max: u32,
    pub price: u32,
    pub pack: u32,
}

/// What right click does. Each variant carrying `combat` defines a complete alternate mode.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "lowercase")]
pub enum Secondary {
    /// Toggles a silencer (CS M4A1, USP): while on, the weapon uses this mode. Takes `toggle_time`
    /// seconds, playing `attach`/`detach` on the viewmodel.
    Silencer { toggle_time: f32, attach: String, detach: String, sequences: Sequences, sounds: Sounds, combat: Combat },
    /// A different attack (CS knife stab) with this mode's numbers.
    Attack { sequences: Sequences, sounds: Sounds, combat: Combat },
    /// Toggles 3-round burst (CS FAMAS, Glock): while on, each trigger pull fires this mode's
    /// shot and then two more, `first` and then `interval` s apart (CS `FireRemaining`: FAMAS 0.05
    /// then 0.1; the Glock's has no time check, so its follow-ups come on the next ticks: 0, 0). The follow-up
    /// shots use `burst_spread` (or the first shot's spread when `None`) and
    /// `burst_range_modifier`, with no recoil.
    Burst { toggle_time: f32, first: f32, #[serde(default = "burst_interval")] interval: f32, burst_spread: Option<f32>, burst_range_modifier: f32, sequences: Sequences, sounds: Sounds, combat: Combat },
    /// Scope (CS snipers, AUG, SG552): right click cycles through `fov` (degrees; unzoomed is 90).
    /// While zoomed the weapon uses `max_speed`/`cycle_time` if given; unzoomed, `unscoped`
    /// `[base, scale]` is added to the spread. `resume`: a shot unzooms and the zoom comes back
    /// when the weapon is ready again (AWP, Scout).
    Zoom {
        toggle_time: f32,
        fov: Vec<f32>,
        #[serde(default)]
        max_speed: Option<f32>,
        #[serde(default)]
        cycle_time: Option<f32>,
        #[serde(default)]
        unscoped: [f32; 2],
        #[serde(default)]
        resume: bool,
    },
}

/// The sequences, sounds and numbers of one weapon mode.
#[derive(Clone, Copy)]
pub struct Mode<'a> {
    pub sequences: &'a Sequences,
    pub sounds: &'a Sounds,
    pub combat: &'a Combat,
}

impl WeaponDef {
    /// The base mode, or (`alt`) the secondary one: silencer on, burst on, or the right-click
    /// attack. Without such a secondary, always the base.
    pub fn mode(&self, alt: bool) -> Mode<'_> {
        match (&self.secondary, alt) {
            (Some(Secondary::Silencer { sequences, sounds, combat, .. } | Secondary::Attack { sequences, sounds, combat } | Secondary::Burst { sequences, sounds, combat, .. }), true) => Mode { sequences, sounds, combat },
            _ => Mode { sequences: &self.sequences, sounds: &self.sounds, combat: &self.combat },
        }
    }

    pub fn has_silencer(&self) -> bool {
        matches!(self.secondary, Some(Secondary::Silencer { .. }))
    }

    pub fn has_secondary_attack(&self) -> bool {
        matches!(self.secondary, Some(Secondary::Attack { .. }))
    }

    /// The zoom levels (FOVs), empty without a scope.
    pub fn zoom_fovs(&self) -> &[f32] {
        match &self.secondary {
            Some(Secondary::Zoom { fov, .. }) => fov,
            _ => &[],
        }
    }

    /// Buyable by `team` (protocol team: 0 T, 1 CT).
    pub fn buyable_by(&self, team: u8) -> bool {
        self.buy.as_ref().is_some_and(|b| match b.team.as_deref() {
            Some("t") => team == 0,
            Some("ct") => team == 1,
            _ => true,
        })
    }
}

/// The movement state a spread or recoil tier applies to, tested in the order listed (as CS
/// weapons test `FL_ONGROUND`, `velocity.Length2D() > N` and `FL_DUCKING`, each in its own
/// order). JSON: `"air"`, `"duck"`, `"speed>140"` or `"else"`.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(try_from = "String")]
pub enum When {
    Air,
    Duck,
    /// Horizontal speed above this.
    Speed(f32),
    Else,
}

impl TryFrom<String> for When {
    type Error = String;
    fn try_from(s: String) -> Result<When, String> {
        Ok(match s.as_str() {
            "air" => When::Air,
            "duck" => When::Duck,
            "else" => When::Else,
            _ => match s.strip_prefix("speed>").and_then(|n| n.parse::<f32>().ok()) {
                Some(n) if n.is_finite() && n >= 0.0 => When::Speed(n),
                _ => return Err(format!("unknown condition {s:?} (air, duck, speed>N, else)")),
            },
        })
    }
}

/// What the movement state contributes to spread and kick.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stance {
    pub on_ground: bool,
    pub ducked: bool,
    pub speed: f32,
}

impl When {
    pub fn matches(self, s: Stance) -> bool {
        match self {
            When::Air => !s.on_ground,
            When::Duck => s.ducked,
            When::Speed(n) => s.speed > n,
            When::Else => true,
        }
    }
}

/// The value of the first tier whose condition matches (validated: the last one is `else`), or
/// `None` without tiers.
pub fn tier<T: Copy>(tiers: &[(When, T)], s: Stance) -> Option<T> {
    tiers.iter().find(|(w, _)| w.matches(s)).map(|t| t.1)
}

/// Gameplay numbers. Values in `data/weapons.json` follow Counter-Strike 1.6 (ReGameDLL).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Combat {
    /// Base damage of one hit (one pellet) before range falloff and hitgroup multiplier.
    pub damage: f32,
    /// Maximum hit distance (8192 for most guns, 4096 for pistols, 48 for the knife).
    pub range: f32,
    /// Damage is multiplied by `range_modifier ^ (distance / 500)` (CS `FireBullets3`).
    pub range_modifier: f32,
    /// Shotguns (CS `FireBullets` buckshot): damage falls off linearly to 0 at `range` instead.
    #[serde(default)]
    pub linear_falloff: bool,
    /// Bullets per shot (shotguns: 9 or 6), spread over a fixed `cone` instead of `spread`.
    #[serde(default = "one")]
    pub pellets: u32,
    #[serde(default)]
    pub cone: f32,
    /// Seconds between shots.
    pub cycle_time: f32,
    /// Fires while held; otherwise needs a fresh press per shot.
    pub automatic: bool,
    /// Magazine size; `None` for weapons without ammo (knife).
    pub clip: Option<u32>,
    /// Seconds for a magazine reload, or (`shell_reload`) per inserted shell.
    #[serde(default)]
    pub reload_time: f32,
    /// Shotguns: `[start, insert]` seconds; shells go in one at a time and firing interrupts.
    #[serde(default)]
    pub shell_reload: Option<[f32; 2]>,
    /// Seconds after switching to the weapon before it can fire.
    pub deploy_time: f32,
    /// Player movement speed while holding it.
    pub max_speed: f32,
    /// `(when, [base, scale])` tiers: spread = base + scale * f, f from `accuracy`. Empty: no
    /// spread (knife; shotguns use `cone`).
    #[serde(default)]
    pub spread: Vec<(When, [f32; 2])>,
    pub accuracy: Accuracy,
    pub recoil: Recoil,
    /// Melee: damage multiplier when hitting a player from behind (CS knife stab: 3).
    #[serde(default)]
    pub backstab: Option<f32>,
    /// CS `armor_ratio`: the share of damage armor can't stop (Kevlar takes the rest, see the server).
    #[serde(default = "one_f")]
    pub armor_ratio: f32,
    /// CS wall penetration count. shortcut: recorded only; bullets stop at the first wall,
    /// implement `FireBullets3` penetration when wall-banging matters.
    #[serde(default)]
    pub penetration: u32,
}

fn one() -> u32 {
    1
}

fn one_f() -> f32 {
    1.0
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "lowercase")]
pub enum Accuracy {
    /// f = 1.
    None,
    /// CS rifles and SMGs: f = min(floor(shots^power / divisor) + offset, max) (integer division
    /// as in CS 1.6), where shots counts the current spray; `start` before the first shot.
    Spray {
        #[serde(default = "three")]
        power: u32,
        divisor: f32,
        offset: f32,
        max: f32,
        start: f32,
    },
    /// CS pistols: f = 1 - accuracy; each shot lowers accuracy by (window - time since last shot) * penalty,
    /// clamped to min..max; it recovers to `max` when shots are slower than `window`.
    Pistol { window: f32, penalty: f32, min: f32, max: f32 },
    /// CS auto-snipers: f = 1 - accuracy, accuracy = min((time since last shot) * rate + offset, max)
    /// (`max` for the first shot). `fresh`: the shot uses the accuracy computed for it (G3SG1);
    /// otherwise the one left by the previous shot (SG550).
    Sniper { rate: f32, offset: f32, max: f32, fresh: bool },
}

fn burst_interval() -> f32 {
    0.1
}

fn three() -> u32 {
    3
}

/// GoldSrc KickBack parameters: up_base, lateral_base, up_modifier, lateral_modifier, up_max,
/// lateral_max, direction_change.
pub type Kick = [f32; 7];

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "lowercase")]
pub enum Recoil {
    None,
    /// Fixed upward view punch per shot (degrees).
    Punch { pitch: f32 },
    /// Random upward punch per shot: `(when, [min, max])` tiers; `integer`: a whole number of
    /// degrees (CS shotguns' `RANDOM_LONG`); `carry`: plus this share of the current punch
    /// (CS auto-snipers); `yaw`: a random sideways punch in this range.
    Random {
        tiers: Vec<(When, [f32; 2])>,
        #[serde(default)]
        integer: bool,
        #[serde(default)]
        carry: f32,
        #[serde(default)]
        yaw: [f32; 2],
    },
    /// CS rifle kick, escalating with the spray length: `(when, kick)` tiers.
    Kick { tiers: Vec<(When, Kick)> },
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sequences {
    pub idle: String,
    pub draw: String,
    /// Magazine reload, or (shotguns) one shell going in.
    pub reload: Option<String>,
    /// Shotguns: before the first and after the last shell.
    #[serde(default)]
    pub start_reload: Option<String>,
    #[serde(default)]
    pub after_reload: Option<String>,
    /// One is picked per shot.
    pub shoot: Vec<String>,
    /// Dual Elites: shots alternate between `shoot` (right gun) and these (left gun).
    #[serde(default)]
    pub shoot_alt: Vec<String>,
    /// Played instead of `shoot` for the shot that empties the magazine, if given.
    #[serde(default)]
    pub shoot_empty: Option<String>,
    /// Grenades: pressing fire pulls the pin (the throw is `shoot`).
    #[serde(default)]
    pub pullpin: Option<String>,
    /// The C4: the hand going down to place it (arming is `shoot`).
    #[serde(default)]
    pub place: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sounds {
    /// Paths below `sound/`; one is picked per shot.
    pub fire: Vec<String>,
    /// Trigger pulled with an empty magazine.
    #[serde(default)]
    pub empty: Option<String>,
    /// Melee only: hitting a player / a wall.
    #[serde(default)]
    pub hit: Vec<String>,
    #[serde(default)]
    pub hit_wall: Vec<String>,
}

/// Effect sprites shipped in the common pak as `spr/<name>`: three muzzle flashes, the wall puff,
/// the explosion sprites (CS `Fireball3`, `Fireball2`, `Fireball`), the smoke puff, the C4's LED glow
/// and the smoke grenade's dark puffs (cs16-client `SMOKE_BLACK`).
pub const EFFECT_SPRITES: [&str; 14] = [
    "muzzleflash1.spr", "muzzleflash2.spr", "muzzleflash3.spr", "wall_puff1.spr", "fexplo.spr", "eexplo.spr", "zerogxplode.spr", "gas_puff_01.spr", "ledglow.spr",
    "black_smoke1.spr", "black_smoke2.spr", "black_smoke3.spr", "black_smoke4.spr",
    // Paintball Mod's splats: 18 frames per paint colour (red, blue, ...).
    "paintball.spr",
];
/// Bullet hole decals from `decals.wad`, shipped as `dcl/<name>` (raw miptex).
pub const DECALS: [&str; 5] = ["{shot1", "{shot2", "{shot3", "{shot4", "{shot5"];
/// The HE grenade's scorch marks (CS Explode3: `DECAL_SCORCH1` or `2`, 50/50), shipped the same way.
pub const SCORCH_DECALS: [&str; 2] = ["{scorch1", "{scorch2"];

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WeaponDefs {
    pub ammo: Vec<Ammo>,
    pub weapons: Vec<WeaponDef>,
}

impl WeaponDefs {
    pub fn from_json(s: &str) -> Result<WeaponDefs, String> {
        let mut defs: WeaponDefs = serde_json::from_str(s).map_err(|e| format!("weapons.json: {e}"))?;
        if defs.weapons.is_empty() || defs.weapons.len() > 32 {
            return Err("weapons.json: 1 to 32 weapons (the owned set is a u32 bitmask)".into());
        }
        for a in &defs.ammo {
            if a.max == 0 || a.pack == 0 || a.max > u16::MAX as u32 {
                return Err(format!("weapons.json: ammo {} needs a positive max and pack", a.id));
            }
        }
        let ammo = defs.ammo.clone();
        for w in &mut defs.weapons {
            let err = |m: &str| Err(format!("weapons.json: {} {m}", w.id));
            if !(slot::PRIMARY..=slot::C4).contains(&w.slot) {
                return err("has an invalid slot");
            }
            w.ammo_index = match &w.ammo {
                None => None,
                Some(id) => match ammo.iter().position(|a| &a.id == id) {
                    Some(i) => {
                        w.ammo_max = ammo[i].max;
                        Some(i)
                    }
                    None => return err("names an unknown ammo type"),
                },
            };
            if w.bomb.is_some() && (w.slot != slot::C4 || w.ammo_index.is_none() || w.combat.clip.is_some() || w.secondary.is_some() || w.buy.is_some()) {
                return err("the bomb needs slot 5, an ammo type, no clip, no secondary and no price");
            }
            if w.shield.is_some() && !matches!(w.slot, slot::PISTOL | slot::KNIFE | slot::GRENADE) {
                return err("only pistols, the knife and grenades are held with the shield");
            }
            if w.grenade.is_some() {
                if w.slot != slot::GRENADE || w.ammo_index.is_none() || w.combat.clip.is_some() || w.sequences.pullpin.is_none() || w.secondary.is_some() {
                    return err("grenade needs slot 4, an ammo type, no clip, no secondary and a pullpin sequence");
                }
            } else if w.combat.clip.is_some() != w.ammo_index.is_some() && w.bomb.is_none() {
                return err("needs an ammo type exactly when it has a clip");
            }
            if let Some(b) = &w.buy {
                let menu_ok = ["pistol", "shotgun", "smg", "rifle", "mg", "equipment"].contains(&b.menu.as_str());
                if !menu_ok || !matches!(b.team.as_deref(), None | Some("t") | Some("ct")) || b.price == 0 {
                    return err("has an invalid buy entry");
                }
            }
            check_mode(&w.id, w.mode(false), w.grenade.is_some() || w.bomb.is_some())?;
            match &w.secondary {
                None => {}
                Some(Secondary::Silencer { toggle_time, combat, .. } | Secondary::Burst { toggle_time, combat, .. }) => {
                    check_mode(&w.id, w.mode(true), false)?;
                    if !(toggle_time.is_finite() && *toggle_time > 0.0) || combat.clip != w.combat.clip {
                        return err("secondary mode needs a positive toggle_time and the same clip (ammo is shared)");
                    }
                }
                Some(Secondary::Attack { .. }) => check_mode(&w.id, w.mode(true), false)?,
                Some(Secondary::Zoom { toggle_time, fov, max_speed, cycle_time, .. }) => {
                    let fov_ok = !fov.is_empty() && fov.iter().all(|f| f.is_finite() && *f > 0.0 && *f < 90.0);
                    let pos = |v: &Option<f32>| v.is_none_or(|v| v.is_finite() && v > 0.0);
                    if !fov_ok || !(toggle_time.is_finite() && *toggle_time > 0.0) || !pos(max_speed) || !pos(cycle_time) {
                        return err("has an invalid zoom");
                    }
                }
            }
        }
        let mut ids: Vec<&str> = defs.weapons.iter().map(|w| w.id.as_str()).collect();
        ids.sort_unstable();
        if ids.windows(2).any(|p| p[0] == p[1]) {
            return Err("weapons.json: duplicate weapon id".into());
        }
        Ok(defs)
    }
}

fn check_tiers<T>(id: &str, tiers: &[(When, T)], what: &str) -> Result<(), String> {
    if tiers.last().is_some_and(|(w, _)| *w != When::Else) {
        return Err(format!("weapons.json: {id} {what} tiers must end with \"else\""));
    }
    Ok(())
}

/// `silent`: grenades and the C4 make no fire sound (their pin, plant and blast have their own).
fn check_mode(id: &str, m: Mode, silent: bool) -> Result<(), String> {
    if m.sequences.shoot.is_empty() || (m.sounds.fire.is_empty() && !silent) {
        return Err(format!("weapons.json: {id} needs at least one shoot sequence and fire sound"));
    }
    let c = m.combat;
    let positive = [c.damage, c.range, c.cycle_time, c.max_speed, c.range_modifier, c.armor_ratio];
    if positive.iter().any(|v| !v.is_finite() || *v <= 0.0) || c.range_modifier > 1.0 || c.clip == Some(0) || c.backstab.is_some_and(|b| !b.is_finite() || b < 1.0) || c.pellets == 0 || !c.cone.is_finite() || c.cone < 0.0 {
        return Err(format!("weapons.json: {id} has an out-of-range combat value"));
    }
    check_tiers(id, &c.spread, "spread")?;
    if c.spread.iter().flat_map(|(_, v)| v).any(|v| !v.is_finite() || *v < 0.0) {
        return Err(format!("weapons.json: {id} has a negative spread"));
    }
    if c.clip.is_some() && m.sequences.reload.is_none() {
        return Err(format!("weapons.json: {id} has ammo but no reload sequence"));
    }
    if c.shell_reload.is_some() && (m.sequences.start_reload.is_none() || m.sequences.after_reload.is_none()) {
        return Err(format!("weapons.json: {id} shell reload needs start_reload and after_reload sequences"));
    }
    match &c.recoil {
        Recoil::Kick { tiers } => {
            check_tiers(id, tiers, "kick")?;
            if tiers.iter().flat_map(|(_, k)| k).any(|v| !v.is_finite() || *v < 0.0) {
                return Err(format!("weapons.json: {id} has a negative kick value"));
            }
        }
        Recoil::Random { tiers, .. } => check_tiers(id, tiers, "recoil")?,
        Recoil::None | Recoil::Punch { .. } => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_weapons_json_parses() {
        let d = WeaponDefs::from_json(include_str!("../../../data/weapons.json")).unwrap();
        assert!(d.weapons.iter().any(|w| w.id == "ak47"));
    }

    #[test]
    fn rejects_bad_definitions() {
        assert!(WeaponDefs::from_json("{\"weapons\": []}").is_err());
        assert!(WeaponDefs::from_json("{\"weapons\": [], \"extra\": 1}").is_err());
        let dup = include_str!("../../../data/weapons.json").replace("\"m4a1\"", "\"ak47\"");
        assert!(WeaponDefs::from_json(&dup).is_err());
        let json = include_str!("../../../data/weapons.json");
        let bad_toggle = json.replace("\"toggle_time\": 2.0", "\"toggle_time\": 0");
        assert!(bad_toggle != json && WeaponDefs::from_json(&bad_toggle).is_err());
    }

    #[test]
    fn modes() {
        let d = WeaponDefs::from_json(include_str!("../../../data/weapons.json")).unwrap().weapons;
        let m4 = d.iter().find(|w| w.id == "m4a1").unwrap();
        assert!(m4.has_silencer());
        assert_eq!((m4.mode(false).combat.damage, m4.mode(true).combat.damage), (32.0, 33.0));
        let knife = d.iter().find(|w| w.id == "knife").unwrap();
        assert!(knife.has_secondary_attack());
        assert_eq!(knife.mode(true).combat.backstab, Some(3.0));
        let ak = d.iter().find(|w| w.id == "ak47").unwrap();
        assert_eq!(ak.mode(true).combat.damage, ak.combat.damage, "no secondary: base mode");
    }
}
