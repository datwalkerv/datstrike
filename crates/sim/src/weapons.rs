//! Data-driven weapon definitions (`data/weapons.json`). Adding a weapon means adding an
//! entry there and its assets; no engine code changes.

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WeaponDef {
    pub id: String,
    pub name: String,
    /// Inventory slot: 1 primary, 2 pistol, 3 knife.
    pub slot: u8,
    /// First-person model file name in the common pak (`mdl/<name>`).
    pub view_model: String,
    /// Model attached to third-person players.
    pub player_model: String,
    /// Suffix of the player model's aim/shoot sequences (`ref_aim_<ext>`).
    pub anim_ext: String,
    /// The v_ model is authored left-handed and must be mirrored to sit in the right hand.
    #[serde(default)]
    pub view_left_handed: bool,
    pub sequences: Sequences,
    pub sounds: Sounds,
    pub combat: Combat,
    /// Right-click behaviour, if any.
    #[serde(default)]
    pub secondary: Option<Secondary>,
}

/// What right click does. Either variant carries a complete alternate mode.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "lowercase")]
pub enum Secondary {
    /// Toggles a silencer (CS M4A1): while on, the weapon uses this mode. Takes `toggle_time`
    /// seconds, playing `attach`/`detach` on the viewmodel.
    Silencer { toggle_time: f32, attach: String, detach: String, sequences: Sequences, sounds: Sounds, combat: Combat },
    /// A different attack (CS knife stab) with this mode's numbers.
    Attack { sequences: Sequences, sounds: Sounds, combat: Combat },
}

/// The sequences, sounds and numbers of one weapon mode.
#[derive(Clone, Copy)]
pub struct Mode<'a> {
    pub sequences: &'a Sequences,
    pub sounds: &'a Sounds,
    pub combat: &'a Combat,
}

impl WeaponDef {
    /// The base mode, or (`alt`) the secondary one: silencer on, or the right-click attack.
    /// Without a secondary, always the base.
    pub fn mode(&self, alt: bool) -> Mode<'_> {
        match (&self.secondary, alt) {
            (Some(Secondary::Silencer { sequences, sounds, combat, .. } | Secondary::Attack { sequences, sounds, combat }), true) => Mode { sequences, sounds, combat },
            _ => Mode { sequences: &self.sequences, sounds: &self.sounds, combat: &self.combat },
        }
    }

    pub fn has_silencer(&self) -> bool {
        matches!(self.secondary, Some(Secondary::Silencer { .. }))
    }

    pub fn has_secondary_attack(&self) -> bool {
        matches!(self.secondary, Some(Secondary::Attack { .. }))
    }
}

/// Gameplay numbers. Values in `data/weapons.json` follow Counter-Strike 1.6.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Combat {
    /// Base damage of one hit before range falloff and hitgroup multiplier.
    pub damage: f32,
    /// Maximum hit distance (8192 for guns, 48 for the knife).
    pub range: f32,
    /// Damage is multiplied by `range_modifier ^ (distance / 500)`.
    pub range_modifier: f32,
    /// Seconds between shots.
    pub cycle_time: f32,
    /// Fires while held; otherwise needs a fresh press per shot.
    pub automatic: bool,
    /// Magazine size; `None` for weapons without ammo (knife).
    pub clip: Option<u32>,
    #[serde(default)]
    pub reserve: u32,
    #[serde(default)]
    pub reload_time: f32,
    /// Seconds after switching to the weapon before it can fire.
    pub deploy_time: f32,
    /// Player movement speed while holding it.
    pub max_speed: f32,
    pub spread: Spread,
    pub accuracy: Accuracy,
    pub recoil: Recoil,
    /// Melee: damage multiplier when hitting a player from behind (CS knife stab: 3).
    #[serde(default)]
    pub backstab: Option<f32>,
}

/// Spread (tangent of the cone half-angle-ish, as CS uses it) per movement state, each
/// `[base, scale]`: spread = base + scale * f, where f comes from the accuracy model.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spread {
    pub air: [f32; 2],
    pub moving: [f32; 2],
    pub ducked: [f32; 2],
    pub standing: [f32; 2],
    /// Horizontal speed above which the `moving` spread applies.
    pub moving_speed: f32,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "lowercase")]
pub enum Accuracy {
    /// f = 1.
    None,
    /// CS rifles: f = min(shots^3 / divisor + offset, max), where shots counts the current spray.
    Spray { divisor: f32, offset: f32, max: f32, start: f32 },
    /// CS pistols: f = 1 - accuracy; each shot lowers accuracy by (window - time since last shot) * penalty,
    /// clamped to min..max; it recovers to `max` when shots are slower than `window`.
    Pistol { window: f32, penalty: f32, min: f32, max: f32 },
}

/// GoldSrc KickBack parameters: up_base, lateral_base, up_modifier, lateral_modifier, up_max,
/// lateral_max, direction_change.
pub type Kick = [f32; 7];

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "lowercase")]
pub enum Recoil {
    None,
    /// Fixed upward view punch per shot (degrees).
    Punch { pitch: f32 },
    /// CS rifle kick, escalating with the spray length; one parameter set per movement state.
    Kick { air: Kick, moving: Kick, ducked: Kick, standing: Kick },
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sequences {
    pub idle: String,
    pub draw: String,
    pub reload: Option<String>,
    /// One is picked per shot.
    pub shoot: Vec<String>,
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

/// Shot effect sprites shipped in the common pak as `spr/<name>`: muzzle flashes, then the wall puff.
pub const EFFECT_SPRITES: [&str; 4] = ["muzzleflash1.spr", "muzzleflash2.spr", "muzzleflash3.spr", "wall_puff1.spr"];
/// Bullet hole decals from `decals.wad`, shipped as `dcl/<name>` (raw miptex).
pub const DECALS: [&str; 5] = ["{shot1", "{shot2", "{shot3", "{shot4", "{shot5"];

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WeaponDefs {
    pub weapons: Vec<WeaponDef>,
}

impl WeaponDefs {
    pub fn from_json(s: &str) -> Result<WeaponDefs, String> {
        let defs: WeaponDefs = serde_json::from_str(s).map_err(|e| format!("weapons.json: {e}"))?;
        if defs.weapons.is_empty() {
            return Err("weapons.json: no weapons".into());
        }
        for w in &defs.weapons {
            check_mode(&w.id, w.mode(false))?;
            match &w.secondary {
                None => {}
                Some(Secondary::Silencer { toggle_time, combat, .. }) => {
                    check_mode(&w.id, w.mode(true))?;
                    if !(toggle_time.is_finite() && *toggle_time > 0.0) || combat.clip != w.combat.clip || combat.reserve != w.combat.reserve {
                        return Err(format!("weapons.json: {} silencer needs a positive toggle_time and the same clip/reserve (ammo is shared)", w.id));
                    }
                }
                Some(Secondary::Attack { .. }) => check_mode(&w.id, w.mode(true))?,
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

fn check_mode(id: &str, m: Mode) -> Result<(), String> {
    if m.sequences.shoot.is_empty() || m.sounds.fire.is_empty() {
        return Err(format!("weapons.json: {id} needs at least one shoot sequence and fire sound"));
    }
    let c = m.combat;
    let positive = [c.damage, c.range, c.cycle_time, c.max_speed, c.range_modifier];
    if positive.iter().any(|v| !v.is_finite() || *v <= 0.0) || c.range_modifier > 1.0 || c.clip == Some(0) || c.backstab.is_some_and(|b| !b.is_finite() || b < 1.0) {
        return Err(format!("weapons.json: {id} has an out-of-range combat value"));
    }
    if c.clip.is_some() && m.sequences.reload.is_none() {
        return Err(format!("weapons.json: {id} has ammo but no reload sequence"));
    }
    if let Recoil::Kick { air, moving, ducked, standing } = c.recoil {
        if [air, moving, ducked, standing].iter().flatten().any(|v| !v.is_finite() || *v < 0.0) {
            return Err(format!("weapons.json: {id} has a negative kick value"));
        }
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
