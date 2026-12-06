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
            if w.sequences.shoot.is_empty() || w.sounds.fire.is_empty() {
                return Err(format!("weapons.json: {} needs at least one shoot sequence and fire sound", w.id));
            }
            let c = &w.combat;
            let positive = [c.damage, c.range, c.cycle_time, c.max_speed, c.range_modifier];
            if positive.iter().any(|v| !v.is_finite() || *v <= 0.0) || c.range_modifier > 1.0 || c.clip == Some(0) {
                return Err(format!("weapons.json: {} has an out-of-range combat value", w.id));
            }
            if c.clip.is_some() && w.sequences.reload.is_none() {
                return Err(format!("weapons.json: {} has ammo but no reload sequence", w.id));
            }
            if let Recoil::Kick { air, moving, ducked, standing } = c.recoil {
                if [air, moving, ducked, standing].iter().flatten().any(|v| !v.is_finite() || *v < 0.0) {
                    return Err(format!("weapons.json: {} has a negative kick value", w.id));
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
    }
}
