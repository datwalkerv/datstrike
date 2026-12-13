//! The announcer sounds addon (`sim::player::addons::SOUNDS`): Hungarian Quake-style callouts,
//! under `sound/datstrike/`.

/// Seconds left on the C4 when `bomba.wav` plays, before the 10..1 count.
const BOMBA_AT: u32 = 12;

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
    (1..=BOMBA_AT)
        .rev()
        .filter(|&n| n != 11 && left_from > n as f32 && n as f32 >= left_to)
        .map(|n| if n == BOMBA_AT { "datstrike/bomba.wav".to_string() } else { format!("datstrike/{n}.wav") })
        .collect()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn countdown_says_bomba_then_ten_to_one_once_each() {
        let mut said = Vec::new();
        let mut t = 0.0;
        while t < 45.0 {
            said.extend(countdown(t, t + 0.016, 45));
            t += 0.016;
        }
        let want: Vec<String> = std::iter::once("datstrike/bomba.wav".to_string()).chain((1..=10).rev().map(|n| format!("datstrike/{n}.wav"))).collect();
        assert_eq!(said, want);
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
