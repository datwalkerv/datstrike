//! WebAudio playback of WAV assets.
//!
//! WAVs are decoded once on first use into cached `AudioBuffer`s. Positional sounds go
//! through a fixed pool of reused gain+panner voices (HRTF); the player's own sounds
//! (weapon, footsteps) use a separate pool of 2D voices. Per play, only the one-shot
//! `AudioBufferSourceNode` WebAudio requires is created.

use formats::{pak::Pak, wav::Wav};
use glam::Vec3;
use std::collections::{HashMap, HashSet};
use web_sys::{AudioBuffer, AudioBufferSourceNode, AudioContext, DistanceModelType, GainNode, PannerNode, PanningModelType};

const VOICES_3D: usize = 24;
const VOICES_2D: usize = 8;

struct Voice {
    gain: GainNode,
    panner: Option<PannerNode>,
    busy_until: f64,
}

pub struct Audio {
    ctx: AudioContext,
    master: GainNode,
    /// Raw common pak; `sounds` maps `weapons/ak47-1.wav` -> byte range in it.
    data: Vec<u8>,
    sounds: HashMap<String, (usize, usize)>,
    cache: HashMap<String, AudioBuffer>,
    voices_3d: Vec<Voice>,
    voices_2d: Vec<Voice>,
    reported_missing: HashSet<String>,
}

/// GoldSrc is Z-up; WebAudio is Y-up and right-handed.
fn to_web(v: Vec3) -> (f32, f32, f32) {
    (v.x, v.z, -v.y)
}

fn js<T>(r: Result<T, wasm_bindgen::JsValue>) -> Result<T, String> {
    r.map_err(|e| format!("WebAudio: {e:?}"))
}

impl Audio {
    pub fn new(common_pak: Vec<u8>) -> Result<Audio, String> {
        let mut sounds = HashMap::new();
        {
            let pak = Pak::parse(&common_pak).map_err(|e| e.to_string())?;
            for (name, bytes) in &pak.entries {
                if let Some(path) = name.strip_prefix("snd/") {
                    let start = bytes.as_ptr() as usize - common_pak.as_ptr() as usize;
                    sounds.insert(path.to_string(), (start, start + bytes.len()));
                }
            }
        }
        let ctx = js(AudioContext::new())?;
        let master = js(ctx.create_gain())?;
        master.gain().set_value(0.8);
        js(master.connect_with_audio_node(&ctx.destination()))?;
        let mut voices_3d = Vec::with_capacity(VOICES_3D);
        for _ in 0..VOICES_3D {
            let gain = js(ctx.create_gain())?;
            let panner = js(ctx.create_panner())?;
            panner.set_panning_model(PanningModelType::Hrtf);
            panner.set_distance_model(DistanceModelType::Linear);
            panner.set_ref_distance(64.0);
            panner.set_max_distance(2400.0);
            js(gain.connect_with_audio_node(&panner))?;
            js(panner.connect_with_audio_node(&master))?;
            voices_3d.push(Voice { gain, panner: Some(panner), busy_until: 0.0 });
        }
        let mut voices_2d = Vec::with_capacity(VOICES_2D);
        for _ in 0..VOICES_2D {
            let gain = js(ctx.create_gain())?;
            js(gain.connect_with_audio_node(&master))?;
            voices_2d.push(Voice { gain, panner: None, busy_until: 0.0 });
        }
        Ok(Audio { ctx, master, data: common_pak, sounds, cache: HashMap::new(), voices_3d, voices_2d, reported_missing: HashSet::new() })
    }

    /// Master volume from the 0..1 slider. Gain is its square, so the slider tracks perceived
    /// loudness: the default 0.5 is a quarter of the sounds' full level, 1 is full.
    pub fn set_volume(&self, v: f32) {
        self.master.gain().set_value(v.clamp(0.0, 1.0).powi(2));
    }

    /// Browsers start audio suspended until a user gesture.
    pub fn resume(&self) {
        let _ = self.ctx.resume();
    }

    #[allow(deprecated)] // positionX/forwardX AudioParams are not in web-sys; the setters are universally supported.
    pub fn set_listener(&self, eye: Vec3, forward: Vec3) {
        let l = self.ctx.listener();
        let (x, y, z) = to_web(eye);
        l.set_position(x as f64, y as f64, z as f64);
        let (fx, fy, fz) = to_web(forward);
        l.set_orientation(fx as f64, fy as f64, fz as f64, 0.0, 1.0, 0.0);
    }

    fn buffer(&mut self, path: &str) -> Option<AudioBuffer> {
        let key = path.replace('\\', "/").to_lowercase();
        if let Some(b) = self.cache.get(&key) {
            return Some(b.clone());
        }
        let decoded = self.sounds.get(&key).ok_or_else(|| "not in common.pak".to_string()).and_then(|&(a, b)| {
            let w = Wav::parse(&self.data[a..b]).map_err(|e| e.to_string())?;
            let ch = w.channels as usize;
            let frames = w.frames();
            let buf = js(self.ctx.create_buffer(ch as u32, frames as u32, w.sample_rate as f32))?;
            let mut plane = vec![0.0f32; frames];
            for c in 0..ch {
                for (i, s) in plane.iter_mut().enumerate() {
                    *s = w.samples[i * ch + c];
                }
                js(buf.copy_to_channel(&plane, c as i32))?;
            }
            Ok(buf)
        });
        match decoded {
            Ok(b) => {
                self.cache.insert(key, b.clone());
                Some(b)
            }
            Err(e) => {
                // Missing assets are reported once, never replaced by a placeholder sound.
                if self.reported_missing.insert(key.clone()) {
                    web_sys::console::warn_1(&format!("sound {key}: {e}").into());
                }
                None
            }
        }
    }

    /// Play `path` (below `sound/`). `at = None` plays it as the listener's own (2D) sound.
    /// Returns the source, for sounds that must stop early (`stop()` on it).
    pub fn play(&mut self, path: &str, at: Option<Vec3>, volume: f32) -> Option<AudioBufferSourceNode> {
        let buf = self.buffer(path)?;
        let now = self.ctx.current_time();
        let pool = if at.is_some() { &mut self.voices_3d } else { &mut self.voices_2d };
        // A free voice, else steal the one closest to finishing.
        let v = pool.iter_mut().min_by(|a, b| a.busy_until.total_cmp(&b.busy_until)).expect("non-empty pool");
        v.busy_until = now + buf.duration();
        v.gain.gain().set_value(volume);
        if let (Some(p), Some(pos)) = (&v.panner, at) {
            let (x, y, z) = to_web(pos);
            #[allow(deprecated)]
            p.set_position(x as f64, y as f64, z as f64);
        }
        let src = self.ctx.create_buffer_source().ok()?;
        src.set_buffer(Some(&buf));
        src.connect_with_audio_node(&v.gain).ok()?;
        src.start().ok()?;
        Some(src)
    }

    pub fn cached(&self) -> usize {
        self.cache.len()
    }
}
