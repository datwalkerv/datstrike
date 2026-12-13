//! The announcer sounds addon (`sim::player::addons::SOUNDS`): Hungarian Quake-style callouts,
//! under `sound/datstrike/`.

/// Played to everyone when a terrorist starts arming the C4.
pub const BOMBA: &str = "datstrike/bomba.wav";

/// Kill streak clips for 3, 4, ... kills in one life; the last repeats from 10 on.
const STREAK: [&str; 8] = [
    "datstrike/verfurdo.wav",
    "datstrike/sorozatgyilkos.wav",
    "datstrike/oriasi.wav",
    "datstrike/megallithatatlan.wav",
    "datstrike/legyozhetetlen.wav",
    "datstrike/legendas.wav",
    "datstrike/elpusztithatatlan.wav",
    "datstrike/arenakiralya.wav",
];

/// The countdown clips whose second the C4 crossed going from `from` to `to` seconds elapsed.
pub fn countdown(from: f32, to: f32, timer: u32) -> Vec<String> {
    let (left_from, left_to) = (timer as f32 - from, timer as f32 - to);
    (1..=10u32).rev().filter(|&n| left_from > n as f32 && n as f32 >= left_to).map(|n| format!("datstrike/{n}.wav")).collect()
}

/// The clip for a kill as one listener hears it. Knife and headshot clips go only to the killer
/// and the victim (`involved`) and come first; everyone else hears first blood or the streak.
/// `streak`: the killer's kills this life, this one included.
pub fn kill_clip(involved: bool, first_blood: bool, streak: u32, knife: bool, headshot: bool) -> Option<&'static str> {
    if involved && knife {
        Some("datstrike/knife.wav")
    } else if involved && headshot {
        Some("datstrike/fejloves.wav")
    } else if first_blood {
        Some("datstrike/elsogyilkossag.wav")
    } else if streak >= 3 {
        Some(STREAK[(streak as usize - 3).min(STREAK.len() - 1)])
    } else {
        None
    }
}

/// The round-end music addon (`addons::ROUND_MUSIC`): the song after a round, from the rounds won so far
/// (`RoundInfo::score`), so a room's players hear the same one and it moves on each round.
pub fn round_song(score: [u8; 2]) -> String {
    const SONGS: u32 = 18;
    format!("round_end/{}.mp3", (score[0] as u32 + score[1] as u32) % SONGS + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn countdown_says_ten_to_one_once_each() {
        let mut said = Vec::new();
        let mut t = 0.0;
        while t < 45.0 {
            said.extend(countdown(t, t + 0.016, 45));
            t += 0.016;
        }
        let want: Vec<String> = (1..=10).rev().map(|n| format!("datstrike/{n}.wav")).collect();
        assert_eq!(said, want);
    }

    #[test]
    fn round_songs_cycle_through_all_18() {
        assert_eq!(round_song([0, 0]), "round_end/1.mp3");
        assert_eq!(round_song([10, 7]), "round_end/18.mp3");
        assert_eq!(round_song([9, 9]), "round_end/1.mp3");
    }

    #[test]
    fn kill_clip_priority() {
        // The killer and victim hear the knife or headshot over first blood and streaks.
        assert_eq!(kill_clip(true, true, 5, true, true), Some("datstrike/knife.wav"));
        assert_eq!(kill_clip(true, false, 3, false, true), Some("datstrike/fejloves.wav"));
        assert_eq!(kill_clip(true, false, 3, false, false), Some("datstrike/verfurdo.wav"));
        // Everyone else hears first blood or the streak, never the knife or headshot.
        assert_eq!(kill_clip(false, true, 5, true, true), Some("datstrike/elsogyilkossag.wav"));
        assert_eq!(kill_clip(false, false, 14, true, false), Some("datstrike/arenakiralya.wav"));
        assert_eq!(kill_clip(false, false, 2, true, true), None);
    }
}
