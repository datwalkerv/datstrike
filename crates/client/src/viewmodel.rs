//! First-person weapon: which sequence plays, its frame, and the sound events
//! (studio event 5004) crossed since the last update.

use crate::anim::{find_sequence, frame_at, sequence_duration};
use formats::mdl::{Mdl, EVENT_CLIENT_SOUND};
use sim::weapons::{Sequences, WeaponDef};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Draw,
    Idle,
    Shoot,
    Reload,
    /// A one-off sequence, e.g. attaching the silencer.
    Special,
    /// Stays on its last frame until the next action (a grenade with the pin out).
    Hold,
}

/// Sequence indices resolved once against the view model.
#[derive(Debug, Clone)]
pub struct ViewSequences {
    pub idle: usize,
    pub draw: usize,
    pub reload: Option<usize>,
    pub shoot: Vec<usize>,
    /// Dual Elites' left gun.
    pub shoot_alt: Vec<usize>,
    pub shoot_empty: Option<usize>,
    /// Shotguns: before the first and after the last shell (`reload` is one shell).
    pub start_reload: Option<usize>,
    pub after_reload: Option<usize>,
    pub pullpin: Option<usize>,
    pub place: Option<usize>,
}

impl ViewSequences {
    pub fn resolve(seqs: &Sequences, def: &WeaponDef, mdl: &Mdl) -> Result<ViewSequences, String> {
        let find = |n: &str| find_sequence(mdl, n).ok_or_else(|| format!("{}: sequence {n:?} not in {}", def.id, def.view_model));
        Ok(ViewSequences {
            idle: find(&seqs.idle)?,
            draw: find(&seqs.draw)?,
            reload: seqs.reload.as_deref().map(find).transpose()?,
            shoot: seqs.shoot.iter().map(|s| find(s)).collect::<Result<_, _>>()?,
            shoot_alt: seqs.shoot_alt.iter().map(|s| find(s)).collect::<Result<_, _>>()?,
            shoot_empty: seqs.shoot_empty.as_deref().map(find).transpose()?,
            start_reload: seqs.start_reload.as_deref().map(find).transpose()?,
            after_reload: seqs.after_reload.as_deref().map(find).transpose()?,
            pullpin: seqs.pullpin.as_deref().map(find).transpose()?,
            place: seqs.place.as_deref().map(find).transpose()?,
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
    /// Playback rate of the current sequence (a reload stretched to the gun's reload time).
    pub speed: f32,
}

impl ViewAnim {
    pub fn new(seqs: &ViewSequences) -> ViewAnim {
        ViewAnim { seq: seqs.draw, action: Action::Draw, time: 0.0, fired_through: -1, shot_counter: 0, speed: 1.0 }
    }

    pub fn play(&mut self, seqs: &ViewSequences, action: Action) {
        self.seq = match action {
            Action::Draw => seqs.draw,
            Action::Idle => seqs.idle,
            Action::Reload | Action::Special => seqs.reload.unwrap_or(seqs.idle),
            Action::Hold => seqs.pullpin.unwrap_or(seqs.idle),
            Action::Shoot => {
                self.shot_counter += 1;
                seqs.shoot[self.shot_counter % seqs.shoot.len()]
            }
        };
        self.action = action;
        self.time = 0.0;
        self.fired_through = -1;
        self.speed = 1.0;
    }

    /// A shot: from the left gun (Elites' `shoot_alt`), or the magazine's last (`shoot_empty`).
    pub fn play_shot(&mut self, seqs: &ViewSequences, left: bool, last: bool) {
        match (seqs.shoot_empty, left && !seqs.shoot_alt.is_empty()) {
            (Some(e), _) if last => self.play_seq_as(e, Action::Shoot),
            (_, true) => {
                self.shot_counter += 1;
                self.play_seq_as(seqs.shoot_alt[self.shot_counter % seqs.shoot_alt.len()], Action::Shoot);
            }
            _ => self.play(seqs, Action::Shoot),
        }
    }

    /// Play `seq` as part of `action` (busy while it runs, then back to idle).
    pub fn play_seq_as(&mut self, seq: usize, action: Action) {
        self.seq = seq;
        self.action = action;
        self.time = 0.0;
        self.fired_through = -1;
        self.speed = 1.0;
    }

    /// Play a sequence that is not part of a mode's set (returns to the active set's idle).
    pub fn play_seq(&mut self, seq: usize) {
        self.seq = seq;
        self.action = Action::Special;
        self.time = 0.0;
        self.fired_through = -1;
        self.speed = 1.0;
    }

    /// Advance; pushes sound paths of events crossed into `sounds`. Returns to idle when a
    /// one-shot sequence ends.
    pub fn update(&mut self, mdl: &Mdl, seqs: &ViewSequences, dt: f32, sounds: &mut Vec<String>) {
        self.time += dt * self.speed;
        let s = &mdl.sequences[self.seq];
        let frame = (self.time * s.fps) as i32;
        for e in &s.events {
            if e.event == EVENT_CLIENT_SOUND && e.frame > self.fired_through && e.frame <= frame {
                sounds.push(e.options.clone());
            }
        }
        self.fired_through = self.fired_through.max(frame.min(s.num_frames as i32 - 1));
        if !matches!(self.action, Action::Idle | Action::Hold) && self.time >= sequence_duration(mdl, self.seq) {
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
        matches!(self.action, Action::Draw | Action::Reload | Action::Special)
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
        let seqs = ViewSequences::resolve(&def.sequences, def, &mdl).unwrap();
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

    #[test]
    fn every_sequence_exists_in_the_view_models() {
        let defs = WeaponDefs::from_json(include_str!("../../../data/weapons.json")).unwrap();
        for def in &defs.weapons {
            let p = format!("{}/../../assets/models/weapons/{}/{}", env!("CARGO_MANIFEST_DIR"), def.id, def.view_model);
            let Ok(d) = std::fs::read(&p) else {
                eprintln!("SKIP: {p}");
                continue;
            };
            let mdl = Mdl::parse(&d).unwrap();
            ViewSequences::resolve(&def.sequences, def, &mdl).unwrap();
            ViewSequences::resolve(def.mode(true).sequences, def, &mdl).unwrap();
            if let Some(sim::weapons::Secondary::Silencer { attach, detach, .. }) = &def.secondary {
                assert!(find_sequence(&mdl, attach).is_some() && find_sequence(&mdl, detach).is_some());
            }
        }
    }

    /// The paintball skins (assets/models/paintball) resolve like the scene does: their own
    /// sequence set if given, else the weapon's names, for both modes and both team colours.
    #[test]
    fn every_paintball_sequence_exists() {
        let defs = WeaponDefs::from_json(include_str!("../../../data/weapons.json")).unwrap();
        for def in &defs.weapons {
            let Some(pb) = &def.paintball else { continue };
            for model in std::iter::once(&pb.view_model).chain(&pb.view_model_ct) {
                let p = format!("{}/../../assets/models/paintball/{model}", env!("CARGO_MANIFEST_DIR"));
                let Ok(d) = std::fs::read(&p) else {
                    eprintln!("SKIP: {p}");
                    continue;
                };
                let mdl = Mdl::parse(&d).unwrap();
                ViewSequences::resolve(pb.sequences.as_ref().unwrap_or(&def.sequences), def, &mdl).unwrap_or_else(|e| panic!("{model}: {e}"));
                ViewSequences::resolve(pb.sequences.as_ref().unwrap_or(def.mode(true).sequences), def, &mdl).unwrap_or_else(|e| panic!("{model}: {e}"));
                if let Some(sim::weapons::Secondary::Silencer { attach, detach, .. }) = &def.secondary {
                    assert!(find_sequence(&mdl, attach).is_some() && find_sequence(&mdl, detach).is_some(), "{model}");
                }
            }
        }
    }
}
