//! First-person weapon: which sequence plays, its frame, and the sound events
//! (studio event 5004) crossed since the last update.

use crate::anim::{find_sequence, frame_at, sequence_duration};
use formats::mdl::{Mdl, EVENT_CLIENT_SOUND};
use sim::weapons::WeaponDef;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Draw,
    Idle,
    Shoot,
    Reload,
}

/// Sequence indices resolved once against the view model.
#[derive(Debug, Clone)]
pub struct ViewSequences {
    pub idle: usize,
    pub draw: usize,
    pub reload: Option<usize>,
    pub shoot: Vec<usize>,
}

impl ViewSequences {
    pub fn resolve(def: &WeaponDef, mdl: &Mdl) -> Result<ViewSequences, String> {
        let find = |n: &str| find_sequence(mdl, n).ok_or_else(|| format!("{}: sequence {n:?} not in {}", def.id, def.view_model));
        Ok(ViewSequences {
            idle: find(&def.sequences.idle)?,
            draw: find(&def.sequences.draw)?,
            reload: def.sequences.reload.as_deref().map(find).transpose()?,
            shoot: def.sequences.shoot.iter().map(|s| find(s)).collect::<Result<_, _>>()?,
        })
    }
}

pub struct ViewAnim {
    pub seq: usize,
    pub action: Action,
    time: f32,
    /// Last integer frame whose events have fired (-1 before the first frame).
    fired_through: i32,
    shot_counter: usize,
}

impl ViewAnim {
    pub fn new(seqs: &ViewSequences) -> ViewAnim {
        ViewAnim { seq: seqs.draw, action: Action::Draw, time: 0.0, fired_through: -1, shot_counter: 0 }
    }

    pub fn play(&mut self, seqs: &ViewSequences, action: Action) {
        self.seq = match action {
            Action::Draw => seqs.draw,
            Action::Idle => seqs.idle,
            Action::Reload => seqs.reload.unwrap_or(seqs.idle),
            Action::Shoot => {
                self.shot_counter += 1;
                seqs.shoot[self.shot_counter % seqs.shoot.len()]
            }
        };
        self.action = action;
        self.time = 0.0;
        self.fired_through = -1;
    }

    /// Advance; pushes sound paths of events crossed into `sounds`. Returns to idle when a
    /// one-shot sequence ends.
    pub fn update(&mut self, mdl: &Mdl, seqs: &ViewSequences, dt: f32, sounds: &mut Vec<String>) {
        self.time += dt;
        let s = &mdl.sequences[self.seq];
        let frame = (self.time * s.fps) as i32;
        for e in &s.events {
            if e.event == EVENT_CLIENT_SOUND && e.frame > self.fired_through && e.frame <= frame {
                sounds.push(e.options.clone());
            }
        }
        self.fired_through = self.fired_through.max(frame.min(s.num_frames as i32 - 1));
        if self.action != Action::Idle && self.time >= sequence_duration(mdl, self.seq) {
            self.play(seqs, Action::Idle);
        } else if s.looping() && frame >= s.num_frames as i32 {
            // Looping idle wrapped: allow its events to fire again.
            self.time = self.time.rem_euclid(s.num_frames as f32 / s.fps);
            self.fired_through = -1;
        }
    }

    pub fn frame(&self, mdl: &Mdl) -> f32 {
        frame_at(mdl, self.seq, self.time)
    }

    pub fn busy(&self) -> bool {
        matches!(self.action, Action::Draw | Action::Reload)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sim::weapons::WeaponDefs;

    #[test]
    fn ak_reload_fires_clip_sounds_in_order_then_idles() {
        let p = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/models/weapons/ak47/v_ak47.mdl");
        let Ok(d) = std::fs::read(p) else {
            eprintln!("SKIP: {p}");
            return;
        };
        let mdl = Mdl::parse(&d).unwrap();
        let defs = WeaponDefs::from_json(include_str!("../../../data/weapons.json")).unwrap();
        let def = defs.weapons.iter().find(|w| w.id == "ak47").unwrap();
        let seqs = ViewSequences::resolve(def, &mdl).unwrap();
        let mut a = ViewAnim::new(&seqs);
        a.play(&seqs, Action::Reload);
        let mut sounds = Vec::new();
        for _ in 0..(3.0 * 60.0) as usize {
            a.update(&mdl, &seqs, 1.0 / 60.0, &mut sounds);
        }
        assert_eq!(a.action, Action::Idle, "returns to idle after reload");
        let out = sounds.iter().position(|s| s.contains("clipout")).expect("clipout fired");
        let inn = sounds.iter().position(|s| s.contains("clipin")).expect("clipin fired");
        assert!(out < inn, "{sounds:?}");
        assert_eq!(sounds.iter().filter(|s| s.contains("clipout")).count(), 1, "fired once: {sounds:?}");
    }
}
