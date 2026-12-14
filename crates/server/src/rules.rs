//! CS 1.6 round rules with the game's default settings, as pure state: phases and their
//! timers, win conditions, the score, the time limit and money rewards. `Game` feeds it the team
//! counts every tick and applies the `Action`s it returns (respawns, freezing, money).
//! Numbers and money logic follow ReGameDLL (`multiplay_gamerules.cpp`, `gamerules.h`).

use sim::pmove::TICK_RATE;
use sim::protocol::{end, phase, team, DRAW};

const fn secs(s: u32) -> u32 {
    s * TICK_RATE
}

/// Defaults: mp_freezetime 6, mp_roundtime 5, mp_c4timer 45, mp_round_restart_delay 5.
pub const FREEZE_TICKS: u32 = secs(6);
pub const ROUND_TICKS: u32 = secs(5 * 60);
pub const BOMB_TICKS: u32 = secs(sim::weapons::C4_TIMER);
pub const ROUND_END_TICKS: u32 = secs(5);
pub const COMMENCE_TICKS: u32 = secs(3);
/// The intermission scoreboard (mp_chattime 10) before the match starts over.
pub const MATCH_END_TICKS: u32 = secs(10);
/// mp_timelimit 20 (cstrike/server.cfg): the match ends the moment it passes, even mid-round.
/// shortcut: with one map, a new match stands in for CS's map change.
pub const TIME_LIMIT_TICKS: u32 = secs(20 * 60);
/// mp_buytime 1.5 minutes, counted from the end of freeze time (buying is open during freeze).
pub const BUY_TICKS: u32 = secs(90);

pub const START_MONEY: u32 = 800;
pub const MAX_MONEY: u32 = 16000;
pub const KILL_REWARD: u32 = 300;
/// Win rewards on a bomb map (`Round_Cts`/`Round_Ts` pay the bomb amounts when the map has a target).
const WIN_ELIMINATION: u32 = 3250;
const WIN_TARGET_SAVED: u32 = 3250;
const WIN_TARGET_BOMBED: u32 = 3500;
const WIN_DEFUSED: u32 = 3250;
/// Terrorists get this when their planted bomb is defused.
const PLANT_BONUS: u32 = 800;
const LOSER_BONUS_DEFAULT: u32 = 1400;
const LOSER_BONUS_MIN: u32 = 1500;
const LOSER_BONUS_MAX: u32 = 3000;
const LOSER_BONUS_ADD: u32 = 500;

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Freeze time begins: respawn every player. `new_match`: scores and money start over.
    StartRound { new_match: bool },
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
    /// Tick the match began ("Game Commencing"), for the time limit.
    match_start: u32,
    /// Tick buying closes.
    buy_until: u32,
    /// Consecutive rounds lost, by team.
    losses: [u8; 2],
    /// CS keeps one loser bonus for both teams (`m_iLoserBonus`).
    loser_bonus: u32,
    planted: bool,
    /// The round that just ended was "Game commencing": the next one starts a new match.
    commencing: bool,
    /// The map has bomb sites. Without them (fy_, aim_ maps) a round that runs out of time is a
    /// draw (CS `m_bMapHasBombTarget`).
    pub bomb_map: bool,
}

impl Default for Rules {
    fn default() -> Self {
        Rules { phase: phase::WARMUP, ends_at: 0, score: [0; 2], match_start: 0, buy_until: 0, losses: [0; 2], loser_bonus: LOSER_BONUS_DEFAULT, planted: false, commencing: false, bomb_map: true }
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

    /// Whole seconds until the match time limit, while a match is on.
    pub fn match_time_left(&self, now: u32) -> Option<u32> {
        let on = !matches!(self.phase, phase::WARMUP | phase::MATCH_END) && !self.commencing;
        on.then(|| (self.match_start + TIME_LIMIT_TICKS).saturating_sub(now).div_ceil(TICK_RATE))
    }

    /// Players spawn when they join a team: warmup and freeze time.
    pub fn spawning(&self) -> bool {
        matches!(self.phase, phase::WARMUP | phase::FREEZE)
    }

    /// Buying is allowed (time only; the buy zone is checked by the caller).
    #[allow(dead_code)] // the buy menu uses it (next step)
    pub fn buy_time(&self, now: u32) -> bool {
        match self.phase {
            phase::WARMUP | phase::FREEZE => true,
            phase::LIVE | phase::PLANTED => now < self.buy_until,
            _ => false,
        }
    }

    /// Advance to tick `now`. `players`/`alive`: counts per team (T, CT).
    pub fn tick(&mut self, now: u32, players: [usize; 2], alive: [usize; 2]) -> Vec<Action> {
        let mut out = Vec::new();
        let both = players[0] > 0 && players[1] > 0;
        if !both {
            // CS waits for both teams; the match starts over once they are back.
            *self = Rules { bomb_map: self.bomb_map, ..Rules::default() };
            return out;
        }
        let playing = !matches!(self.phase, phase::WARMUP | phase::MATCH_END) && !self.commencing;
        if playing && now >= self.match_start + TIME_LIMIT_TICKS {
            self.phase = phase::MATCH_END;
            self.ends_at = now + MATCH_END_TICKS;
            let winner = match self.score[0].cmp(&self.score[1]) {
                std::cmp::Ordering::Greater => team::T,
                std::cmp::Ordering::Less => team::CT,
                std::cmp::Ordering::Equal => DRAW,
            };
            out.push(Action::MatchEnd { winner });
            return out;
        }
        match self.phase {
            phase::WARMUP => out.push(self.end_round(now, DRAW, end::COMMENCING)),
            phase::FREEZE if now >= self.ends_at => {
                self.phase = phase::LIVE;
                self.ends_at = now + ROUND_TICKS;
                self.buy_until = now + BUY_TICKS;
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
                    out.push(if self.planted {
                        self.end_round(now, team::T, end::BOMB_EXPLODED)
                    } else if self.bomb_map {
                        self.end_round(now, team::CT, end::TIME)
                    } else {
                        self.end_round(now, DRAW, end::DRAW)
                    });
                }
            }
            phase::ROUND_END if now >= self.ends_at => out.push(self.start_round(now)),
            phase::MATCH_END if now >= self.ends_at => {
                self.commencing = true;
                out.push(self.start_round(now));
            }
            _ => {}
        }
        out
    }

    fn start_round(&mut self, now: u32) -> Action {
        let new_match = std::mem::take(&mut self.commencing);
        if new_match {
            *self = Rules { match_start: now, bomb_map: self.bomb_map, ..Rules::default() };
        }
        self.phase = phase::FREEZE;
        self.ends_at = now + FREEZE_TICKS;
        self.planted = false;
        Action::StartRound { new_match }
    }

    /// The bomb was planted: the round clock becomes the bomb timer.
    #[allow(dead_code)] // the bomb arrives in a later milestone; tested here already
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
        if winner == DRAW {
            return Action::EndRound { winner, reason, money };
        }
        let loser = other(winner);
        self.score[winner as usize] += 1;
        money[winner as usize] = match reason {
            end::BOMB_EXPLODED => WIN_TARGET_BOMBED,
            end::BOMB_DEFUSED => WIN_DEFUSED,
            end::TIME => WIN_TARGET_SAVED,
            _ => WIN_ELIMINATION,
        };
        if reason == end::BOMB_DEFUSED {
            money[team::T as usize] += PLANT_BONUS;
        }
        // CS 1.6 loser bonus (RestartRound): breaking a streak of 2+ resets it to the minimum; it
        // grows by 500 while the loser keeps losing, checked against the max *before* adding, so
        // it tops out at 3400.
        if self.losses[winner as usize] > 1 {
            self.loser_bonus = LOSER_BONUS_MIN;
        }
        self.losses[winner as usize] = 0;
        self.losses[loser as usize] = self.losses[loser as usize].saturating_add(1);
        if self.losses[loser as usize] > 1 && self.loser_bonus < LOSER_BONUS_MAX {
            self.loser_bonus += LOSER_BONUS_ADD;
        }
        money[loser as usize] += self.loser_bonus;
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
        assert_eq!(r.tick(*now, FULL, FULL), vec![Action::StartRound { new_match: true }]);
        assert_eq!(r.phase, phase::FREEZE);
        r
    }

    #[test]
    fn time_runs_out_as_a_draw_without_bomb_sites() {
        let mut now = 0;
        let mut r = started(&mut now);
        r.bomb_map = false;
        assert_eq!(play_round(&mut r, &mut now, FULL, ROUND_TICKS), Action::EndRound { winner: DRAW, reason: end::DRAW, money: [0, 0] });
        assert_eq!(r.score, [0, 0]);
        assert!(!r.bomb_map, "a new round keeps the map's kind");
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
    fn loss_bonus_follows_cs() {
        let mut now = 0;
        let mut r = started(&mut now);
        let t_bonus = |r: &mut Rules, now: &mut u32, alive| match play_round(r, now, alive, 1) {
            Action::EndRound { money, .. } => money,
            a => panic!("{a:?}"),
        };
        let bonuses: Vec<u32> = (0..7).map(|_| t_bonus(&mut r, &mut now, [0, 5])[0]).collect();
        assert_eq!(bonuses, [1400, 1900, 2400, 2900, 3400, 3400, 3400]);
        // Ts break their streak: the bonus drops to the minimum, for the CTs' first loss.
        assert_eq!(t_bonus(&mut r, &mut now, [5, 0]), [3250, 1500]);
        assert_eq!(t_bonus(&mut r, &mut now, [5, 0]), [3250, 2000]);
    }

    #[test]
    fn bomb_rounds() {
        let mut now = 0;
        let mut r = started(&mut now);
        now += FREEZE_TICKS;
        r.tick(now, FULL, FULL);
        r.bomb_planted(now);
        assert_eq!(r.phase, phase::PLANTED);
        assert_eq!(r.time_left(now), 45.0);
        // All Ts dead after the plant: the round goes on.
        assert!(r.tick(now + 1, FULL, [0, 5]).is_empty());
        assert_eq!(r.tick(now + BOMB_TICKS, FULL, [0, 5]), vec![Action::EndRound { winner: team::T, reason: end::BOMB_EXPLODED, money: [3500, 1400] }]);
        now += BOMB_TICKS + ROUND_END_TICKS;
        r.tick(now, FULL, FULL);
        now += FREEZE_TICKS;
        r.tick(now, FULL, FULL);
        r.bomb_planted(now);
        // Defused: Ts lose but get the plant bonus.
        assert_eq!(r.bomb_defused(now + 10), Some(Action::EndRound { winner: team::CT, reason: end::BOMB_DEFUSED, money: [800 + 1400, 3250] }));
    }

    #[test]
    fn the_time_limit_ends_the_match_mid_round() {
        let mut now = 0;
        let mut r = started(&mut now);
        let start = now;
        play_round(&mut r, &mut now, [5, 0], 1);
        now += FREEZE_TICKS;
        r.tick(now, FULL, FULL);
        assert!(r.buy_time(now + BUY_TICKS - 1) && !r.buy_time(now + BUY_TICKS));
        // A round that runs out of time mid-way leaves the limit alone.
        assert!(r.tick(start + TIME_LIMIT_TICKS - 1, FULL, FULL).iter().all(|a| !matches!(a, Action::MatchEnd { .. })));
        assert_eq!(r.tick(start + TIME_LIMIT_TICKS, FULL, FULL), vec![Action::MatchEnd { winner: DRAW }], "1-1 after the CT time win");
        now = start + TIME_LIMIT_TICKS + MATCH_END_TICKS;
        assert_eq!(r.tick(now, FULL, FULL), vec![Action::StartRound { new_match: true }]);
        assert_eq!(r.score, [0, 0]);
        // The limit counts from the new match.
        assert!(r.tick(now + TIME_LIMIT_TICKS - 1, FULL, FULL).iter().all(|a| !matches!(a, Action::MatchEnd { .. })));
    }

    #[test]
    fn an_empty_team_goes_back_to_warmup() {
        let mut now = 0;
        let mut r = started(&mut now);
        r.tick(now + 1, [3, 0], [3, 0]);
        assert_eq!(r.phase, phase::WARMUP);
    }
}
