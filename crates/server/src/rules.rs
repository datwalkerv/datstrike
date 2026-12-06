//! CS 1.6 competitive round rules, as pure state: phases and their timers, win conditions, the
//! score, halftime and money rewards. `Game` feeds it the team counts every tick and applies the
//! `Action`s it returns (respawns, freezing, money).

use sim::pmove::TICK_RATE;
use sim::protocol::{end, phase, team, DRAW};

const fn secs(s: u32) -> u32 {
    s * TICK_RATE
}

/// mp_freezetime 6, mp_roundtime 1.75, mp_c4timer 35; CS shows the result for 5 s.
pub const FREEZE_TICKS: u32 = secs(6);
pub const ROUND_TICKS: u32 = secs(105);
pub const BOMB_TICKS: u32 = secs(35);
pub const ROUND_END_TICKS: u32 = secs(5);
pub const COMMENCE_TICKS: u32 = secs(3);
pub const MATCH_END_TICKS: u32 = secs(10);

/// MR15: sides swap after 15 rounds; 16 wins the match, 15-15 is a draw.
pub const HALF: u8 = 15;
pub const WIN_ROUNDS: u8 = 16;

pub const START_MONEY: u32 = 800;
pub const MAX_MONEY: u32 = 16000;
pub const KILL_REWARD: u32 = 300;
const WIN_ELIMINATION: u32 = 3250;
const WIN_TIME: u32 = 3250;
const WIN_BOMB: u32 = 3500;
/// CS 1.6 loss bonus: 1400, then +500 per further consecutive loss, at most 3400.
const LOSS_BASE: u32 = 1400;
const LOSS_STEP: u32 = 500;
const LOSS_MAX: u32 = 3400;
/// Terrorists who planted and still lost get this on top.
const PLANT_BONUS: u32 = 800;

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Freeze time begins: respawn every player. `new_match`: scores and money start over;
    /// `swap`: halftime, the teams change sides (and money starts over).
    StartRound { new_match: bool, swap: bool },
    /// Freeze time is over.
    Live,
    /// `money[team]` goes to every player of that team.
    EndRound { winner: u8, reason: u8, money: [u32; 2] },
    MatchEnd { winner: u8 },
}

#[derive(Debug, Clone)]
pub struct Rules {
    pub phase: u8,
    /// Tick the current phase ends (unused in warmup).
    pub ends_at: u32,
    /// Rounds won, by team.
    pub score: [u8; 2],
    rounds: u8,
    loss_streak: [u8; 2],
    planted: bool,
    /// The round that just ended was "Game commencing": the next one starts a new match.
    commencing: bool,
}

impl Default for Rules {
    fn default() -> Self {
        Rules { phase: phase::WARMUP, ends_at: 0, score: [0; 2], rounds: 0, loss_streak: [0; 2], planted: false, commencing: false }
    }
}

fn other(t: u8) -> u8 {
    1 - t
}

impl Rules {
    /// Seconds left in the current phase.
    pub fn time_left(&self, now: u32) -> f32 {
        if self.phase == phase::WARMUP {
            0.0
        } else {
            self.ends_at.saturating_sub(now) as f32 / TICK_RATE as f32
        }
    }

    /// Players can buy and spawn: warmup and freeze time.
    pub fn spawning(&self) -> bool {
        matches!(self.phase, phase::WARMUP | phase::FREEZE)
    }

    /// Advance to tick `now`. `players`/`alive`: counts per team (T, CT).
    pub fn tick(&mut self, now: u32, players: [usize; 2], alive: [usize; 2]) -> Vec<Action> {
        let mut out = Vec::new();
        let both = players[0] > 0 && players[1] > 0;
        if !both {
            // CS waits for both teams; the match starts over once they are back.
            *self = Rules::default();
            return out;
        }
        match self.phase {
            phase::WARMUP => out.push(self.end_round(now, DRAW, end::COMMENCING)),
            phase::FREEZE if now >= self.ends_at => {
                self.phase = phase::LIVE;
                self.ends_at = now + ROUND_TICKS;
                out.push(Action::Live);
            }
            phase::LIVE | phase::PLANTED => {
                let [t, ct] = alive;
                if ct == 0 && t == 0 && !self.planted {
                    out.push(self.end_round(now, DRAW, end::DRAW));
                } else if ct == 0 {
                    out.push(self.end_round(now, team::T, end::ELIMINATED));
                } else if t == 0 && !self.planted {
                    out.push(self.end_round(now, team::CT, end::ELIMINATED));
                } else if now >= self.ends_at {
                    out.push(if self.planted { self.end_round(now, team::T, end::BOMB_EXPLODED) } else { self.end_round(now, team::CT, end::TIME) });
                }
            }
            phase::ROUND_END if now >= self.ends_at => {
                if !self.commencing && self.match_over() {
                    self.phase = phase::MATCH_END;
                    self.ends_at = now + MATCH_END_TICKS;
                    let winner = if self.score[0] > self.score[1] { team::T } else if self.score[1] > self.score[0] { team::CT } else { DRAW };
                    out.push(Action::MatchEnd { winner });
                } else {
                    out.push(self.start_round(now));
                }
            }
            phase::MATCH_END if now >= self.ends_at => {
                self.commencing = true;
                out.push(self.start_round(now));
            }
            _ => {}
        }
        out
    }

    fn match_over(&self) -> bool {
        self.score.iter().any(|&s| s >= WIN_ROUNDS) || self.rounds >= 2 * HALF
    }

    fn start_round(&mut self, now: u32) -> Action {
        let new_match = std::mem::take(&mut self.commencing);
        let swap = !new_match && self.rounds == HALF;
        if new_match {
            let phase = self.phase;
            *self = Rules { phase, ..Rules::default() };
        } else if swap {
            self.score.swap(0, 1);
            self.loss_streak = [0; 2];
        }
        self.phase = phase::FREEZE;
        self.ends_at = now + FREEZE_TICKS;
        self.planted = false;
        Action::StartRound { new_match, swap }
    }

    /// The bomb was planted: the round clock becomes the bomb timer.
    #[allow(dead_code)] // the bomb arrives in milestone 4; tested here already
    pub fn bomb_planted(&mut self, now: u32) {
        if self.phase == phase::LIVE {
            self.phase = phase::PLANTED;
            self.planted = true;
            self.ends_at = now + BOMB_TICKS;
        }
    }

    /// The bomb was defused (only while planted).
    #[allow(dead_code)]
    pub fn bomb_defused(&mut self, now: u32) -> Option<Action> {
        (self.phase == phase::PLANTED).then(|| self.end_round(now, team::CT, end::BOMB_DEFUSED))
    }

    fn end_round(&mut self, now: u32, winner: u8, reason: u8) -> Action {
        self.phase = phase::ROUND_END;
        let mut money = [0; 2];
        if reason == end::COMMENCING {
            self.commencing = true;
            self.ends_at = now + COMMENCE_TICKS;
            return Action::EndRound { winner, reason, money };
        }
        self.ends_at = now + ROUND_END_TICKS;
        self.rounds += 1;
        if winner != DRAW {
            let loser = other(winner);
            self.score[winner as usize] += 1;
            self.loss_streak[winner as usize] = 0;
            self.loss_streak[loser as usize] = self.loss_streak[loser as usize].saturating_add(1);
            money[winner as usize] = match reason {
                end::BOMB_EXPLODED | end::BOMB_DEFUSED => WIN_BOMB,
                end::TIME => WIN_TIME,
                _ => WIN_ELIMINATION,
            };
            let streak = self.loss_streak[loser as usize] as u32;
            money[loser as usize] = (LOSS_BASE + LOSS_STEP * (streak - 1)).min(LOSS_MAX);
            if loser == team::T && self.planted {
                money[loser as usize] += PLANT_BONUS;
            }
        }
        Action::EndRound { winner, reason, money }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: [usize; 2] = [5, 5];

    /// Warmup → "Game commencing" → the first freeze time.
    fn started(now: &mut u32) -> Rules {
        let mut r = Rules::default();
        assert!(r.tick(*now, [1, 0], [1, 0]).is_empty(), "one team only: warmup");
        assert_eq!(r.phase, phase::WARMUP);
        assert_eq!(r.tick(*now, FULL, FULL), vec![Action::EndRound { winner: DRAW, reason: end::COMMENCING, money: [0, 0] }]);
        *now += COMMENCE_TICKS;
        assert_eq!(r.tick(*now, FULL, FULL), vec![Action::StartRound { new_match: true, swap: false }]);
        assert_eq!(r.phase, phase::FREEZE);
        r
    }

    /// From freeze time, go live and end the round with the given alive counts after `after` ticks.
    fn play_round(r: &mut Rules, now: &mut u32, alive: [usize; 2], after: u32) -> Action {
        *now += FREEZE_TICKS;
        assert_eq!(r.tick(*now, FULL, FULL), vec![Action::Live]);
        *now += after;
        let mut a = r.tick(*now, FULL, alive);
        assert_eq!(a.len(), 1, "{a:?}");
        let a = a.remove(0);
        *now += ROUND_END_TICKS;
        r.tick(*now, FULL, FULL);
        a
    }

    #[test]
    fn win_conditions_and_money() {
        let mut now = 100;
        let mut r = started(&mut now);
        assert_eq!(play_round(&mut r, &mut now, [0, 3], 10), Action::EndRound { winner: team::CT, reason: end::ELIMINATED, money: [1400, 3250] });
        assert_eq!(play_round(&mut r, &mut now, [2, 0], 10), Action::EndRound { winner: team::T, reason: end::ELIMINATED, money: [3250, 1400] });
        // Time runs out with no plant: target saved.
        assert_eq!(play_round(&mut r, &mut now, FULL, ROUND_TICKS), Action::EndRound { winner: team::CT, reason: end::TIME, money: [1400, 3250] });
        assert_eq!(play_round(&mut r, &mut now, [0, 0], 10), Action::EndRound { winner: DRAW, reason: end::DRAW, money: [0, 0] });
        assert_eq!(r.score, [1, 2]);
    }

    #[test]
    fn loss_bonus_grows_and_caps() {
        let mut now = 0;
        let mut r = started(&mut now);
        let bonuses: Vec<u32> = (0..7)
            .map(|_| match play_round(&mut r, &mut now, [0, 5], 1) {
                Action::EndRound { money, .. } => money[0],
                a => panic!("{a:?}"),
            })
            .collect();
        assert_eq!(bonuses, [1400, 1900, 2400, 2900, 3400, 3400, 3400]);
        // A win resets the streak.
        play_round(&mut r, &mut now, [5, 0], 1);
        assert!(matches!(play_round(&mut r, &mut now, [0, 5], 1), Action::EndRound { money: [1400, _], .. }));
    }

    #[test]
    fn bomb_rounds() {
        let mut now = 0;
        let mut r = started(&mut now);
        now += FREEZE_TICKS;
        r.tick(now, FULL, FULL);
        r.bomb_planted(now);
        assert_eq!(r.phase, phase::PLANTED);
        assert_eq!(r.time_left(now), 35.0);
        // All Ts dead after the plant: the round goes on.
        assert!(r.tick(now + 1, FULL, [0, 5]).is_empty());
        assert_eq!(r.tick(now + BOMB_TICKS, FULL, [0, 5]), vec![Action::EndRound { winner: team::T, reason: end::BOMB_EXPLODED, money: [3500, 1400] }]);
        now += BOMB_TICKS + ROUND_END_TICKS;
        r.tick(now, FULL, FULL);
        now += FREEZE_TICKS;
        r.tick(now, FULL, FULL);
        r.bomb_planted(now);
        // Defused: Ts lose but get the plant bonus.
        assert_eq!(r.bomb_defused(now + 10), Some(Action::EndRound { winner: team::CT, reason: end::BOMB_DEFUSED, money: [1400 + 800, 3500] }));
    }

    #[test]
    fn halftime_swaps_and_the_match_ends_at_16() {
        let mut now = 0;
        let mut r = started(&mut now);
        for _ in 0..HALF - 1 {
            play_round(&mut r, &mut now, [5, 0], 1);
        }
        // The 15th round: its end leads into a swapped round.
        now += FREEZE_TICKS;
        r.tick(now, FULL, FULL);
        r.tick(now + 1, FULL, [5, 0]);
        now += 1 + ROUND_END_TICKS;
        assert_eq!(r.tick(now, FULL, FULL), vec![Action::StartRound { new_match: false, swap: true }]);
        assert_eq!(r.score, [0, 15], "the scores follow the players to the other side");
        // One more win for that team (now CT) ends the match.
        now += FREEZE_TICKS;
        r.tick(now, FULL, FULL);
        r.tick(now + 1, FULL, [0, 5]);
        now += 1 + ROUND_END_TICKS;
        assert_eq!(r.tick(now, FULL, FULL), vec![Action::MatchEnd { winner: team::CT }]);
        assert_eq!(r.phase, phase::MATCH_END);
        now += MATCH_END_TICKS;
        assert_eq!(r.tick(now, FULL, FULL), vec![Action::StartRound { new_match: true, swap: false }]);
        assert_eq!(r.score, [0, 0]);
    }

    #[test]
    fn an_empty_team_goes_back_to_warmup() {
        let mut now = 0;
        let mut r = started(&mut now);
        r.tick(now + 1, [3, 0], [3, 0]);
        assert_eq!(r.phase, phase::WARMUP);
    }
}
