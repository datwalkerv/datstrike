//! Rock the vote (AMXX rockthevote): `/rtv` from over half the room opens a timed map vote.
//! Pure bookkeeping; `Game` sends the menu and the chat lines.

use sim::pmove::TICK_RATE;
use std::collections::{BTreeMap, BTreeSet};

pub const VOTE_SECONDS: u8 = 10;

#[derive(Default)]
pub struct Rtv {
    /// The maps a vote offers (the room's list, current map included); under two: no voting.
    pub maps: Vec<String>,
    wants: BTreeSet<u8>,
    /// The running vote: its end tick and each voter's choice.
    vote: Option<(u32, BTreeMap<u8, u8>)>,
}

#[derive(Debug, PartialEq)]
pub enum Rock {
    /// This room has one map.
    Off,
    /// A vote is already running.
    Running,
    Again,
    /// Counted; this many more players needed.
    Needed(usize),
    /// The vote opens now.
    Start,
}

impl Rtv {
    /// `id` typed /rtv; `players`: everyone in the room.
    pub fn rock(&mut self, id: u8, players: usize, tick: u32) -> Rock {
        if self.maps.len() < 2 {
            return Rock::Off;
        }
        if self.vote.is_some() {
            return Rock::Running;
        }
        if !self.wants.insert(id) {
            return Rock::Again;
        }
        // shortcut: only checked on /rtv, so players leaving never start the vote themselves.
        let need = players / 2 + 1;
        if self.wants.len() < need {
            return Rock::Needed(need - self.wants.len());
        }
        self.vote = Some((tick + VOTE_SECONDS as u32 * TICK_RATE, BTreeMap::new()));
        Rock::Start
    }

    /// A vote: the chosen map, unless there's no vote, the choice is out of range or `id` voted.
    pub fn choose(&mut self, id: u8, choice: u8) -> Option<&str> {
        let (_, votes) = self.vote.as_mut()?;
        let map = self.maps.get(choice as usize)?;
        if votes.contains_key(&id) {
            return None;
        }
        votes.insert(id, choice);
        Some(map)
    }

    pub fn leave(&mut self, id: u8) {
        self.wants.remove(&id);
        if let Some((_, votes)) = &mut self.vote {
            votes.remove(&id);
        }
    }

    /// At the vote's end: the winner and its votes (most votes, ties to the earlier map), or None
    /// when nobody voted. Before the end, or without a vote: not ended (outer None).
    pub fn finish(&mut self, tick: u32) -> Option<Option<(String, usize)>> {
        let (ends, _) = self.vote.as_ref()?;
        if tick < *ends {
            return None;
        }
        let (_, votes) = self.vote.take()?;
        self.wants.clear();
        let mut count = vec![0usize; self.maps.len()];
        for &c in votes.values() {
            count[c as usize] += 1;
        }
        let best = count.iter().enumerate().max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(&a.0)))?;
        Some((*best.1 > 0).then(|| (self.maps[best.0].clone(), *best.1)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rtv() -> Rtv {
        Rtv { maps: vec!["de_dust2".into(), "de_dust2_snow".into()], ..Rtv::default() }
    }

    #[test]
    fn over_half_the_room_opens_the_vote() {
        let mut r = rtv();
        assert_eq!(r.rock(1, 3, 0), Rock::Needed(1));
        assert_eq!(r.rock(1, 3, 0), Rock::Again);
        assert_eq!(r.choose(1, 0), None, "no vote yet");
        assert_eq!(r.rock(2, 3, 0), Rock::Start);
        assert_eq!(r.rock(3, 3, 0), Rock::Running);
        assert_eq!(Rtv { maps: vec!["fy_snow".into()], ..Rtv::default() }.rock(1, 1, 0), Rock::Off);
    }

    #[test]
    fn the_most_voted_map_wins_after_ten_seconds() {
        let mut r = rtv();
        r.rock(1, 1, 100);
        assert_eq!(r.choose(1, 1), Some("de_dust2_snow"));
        assert_eq!(r.choose(1, 0), None, "one vote each");
        assert_eq!(r.choose(2, 9), None, "out of range");
        assert_eq!(r.choose(2, 0), Some("de_dust2"));
        assert_eq!(r.choose(3, 1), Some("de_dust2_snow"));
        let end = 100 + 10 * TICK_RATE;
        assert_eq!(r.finish(end - 1), None);
        assert_eq!(r.finish(end), Some(Some(("de_dust2_snow".into(), 2))));
        assert_eq!(r.finish(end + 1), None, "over");
        // A tie goes to the earlier map; no votes, no winner; the /rtv list starts over.
        r.rock(1, 1, 0);
        r.choose(1, 1);
        r.choose(2, 0);
        assert_eq!(r.finish(u32::MAX), Some(Some(("de_dust2".into(), 1))));
        assert_eq!(r.rock(1, 1, 0), Rock::Start);
        assert_eq!(r.finish(u32::MAX), Some(None));
    }
}
