//! UI sound effects (synthesized, as the old Web Audio SFX were) and per-game preview music
//! with crossfades. Audio is optional: with no output device every call is a no-op.

use rodio::{buffer::SamplesBuffer, Decoder, MixerDeviceSink, Player};
use std::collections::HashMap;
use std::io::Cursor;
use std::num::NonZero;
use std::time::{Duration, Instant};

const SR: u32 = 48_000;
const CROSSFADE: f32 = 0.85;
const SWITCH_DEBOUNCE: Duration = Duration::from_millis(90);

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Sfx {
    Move,
    Step,
    Tab,
    Confirm,
    Back,
    Denied,
    Sortie,
    BootStep,
    BootReady,
}

struct Pulse {
    s: f32,
    d: f32,
    f0: f32,
    f1: f32,
    tau: f32,
    amp: f32,
}

const fn p(s: f32, d: f32, f0: f32, f1: f32, tau: f32, amp: f32) -> Pulse {
    Pulse { s, d, f0, f1, tau, amp }
}

/// Port of the Web Audio `addPulse`: a sine chirp from f0 to f1 with a fast attack and
/// exponential decay.
fn render(len: f32, pulses: &[Pulse]) -> Vec<f32> {
    let n = (SR as f32 * len).ceil() as usize;
    let mut out = vec![0f32; n];
    for o in pulses {
        let i0 = (o.s * SR as f32) as usize;
        let cnt = (o.d * SR as f32) as usize;
        let mut ph = 0f32;
        for i in 0..cnt {
            if i0 + i >= n {
                break;
            }
            let t = i as f32 / SR as f32;
            let f = o.f1 + (o.f0 - o.f1) * (-t / 0.005).exp();
            ph += 2.0 * std::f32::consts::PI * f / SR as f32;
            let env = (t / 0.0015).min(1.0) * (-t / o.tau).exp();
            out[i0 + i] += ph.sin() * env * o.amp;
        }
    }
    out
}

fn synth(s: Sfx) -> Vec<f32> {
    match s {
        Sfx::Move => render(0.045, &[p(0.0, 0.04, 980.0, 720.0, 0.012, 0.16)]),
        Sfx::Step => render(0.055, &[p(0.0, 0.05, 1180.0, 880.0, 0.016, 0.18)]),
        Sfx::Tab => render(0.08, &[p(0.0, 0.04, 660.0, 620.0, 0.015, 0.15), p(0.032, 0.045, 990.0, 930.0, 0.018, 0.16)]),
        Sfx::Confirm => render(0.11, &[p(0.0, 0.05, 760.0, 740.0, 0.02, 0.18), p(0.04, 0.07, 1140.0, 1100.0, 0.028, 0.2)]),
        Sfx::Back => render(0.09, &[p(0.0, 0.045, 760.0, 620.0, 0.018, 0.16), p(0.035, 0.05, 520.0, 420.0, 0.02, 0.15)]),
        Sfx::Denied => render(0.14, &[p(0.0, 0.06, 240.0, 200.0, 0.025, 0.22), p(0.065, 0.07, 210.0, 170.0, 0.025, 0.2)]),
        Sfx::Sortie => render(
            0.26,
            &[p(0.0, 0.08, 620.0, 587.0, 0.03, 0.22), p(0.045, 0.09, 820.0, 784.0, 0.035, 0.24), p(0.09, 0.16, 1095.0, 1046.0, 0.055, 0.26)],
        ),
        Sfx::BootStep => render(0.042, &[p(0.0, 0.036, 1320.0, 1180.0, 0.011, 0.11)]),
        Sfx::BootReady => render(0.24, &[p(0.0, 0.075, 880.0, 880.0, 0.028, 0.15), p(0.055, 0.16, 1320.0, 1318.0, 0.06, 0.17)]),
    }
}

struct Voice {
    key: String,
    player: Player,
    gain: f32,
    target: f32,
    rate: f32, // gain change per second
}

pub struct Audio {
    sink: Option<MixerDeviceSink>,
    sfx: HashMap<Sfx, Vec<f32>>,
    last_at: HashMap<Sfx, Instant>,
    /// 0..=100, from unified settings.
    pub master_volume: f32,
    pub muted: bool,
    /// Music is quieter on Settings / Mods, as in the old UI.
    pub ducked: bool,
    voices: Vec<Voice>,
    desired: Option<String>,
    desired_since: Instant,
    last_tick: Instant,
    /// Last key that had no decodable track.
    failed: Option<String>,
}

impl Audio {
    pub fn new() -> Self {
        let sink = open_sink();
        Self {
            sink,
            sfx: HashMap::new(),
            last_at: HashMap::new(),
            master_volume: 50.0,
            muted: false,
            ducked: false,
            voices: Vec::new(),
            desired: None,
            desired_since: Instant::now(),
            last_tick: Instant::now(),
            failed: None,
        }
    }

    fn level(&self) -> f32 {
        let lv = self.master_volume.clamp(0.0, 100.0) / 100.0;
        lv * lv
    }

    pub fn play(&mut self, s: Sfx) {
        if matches!(s, Sfx::Move | Sfx::Step) {
            let now = Instant::now();
            if self.last_at.get(&s).is_some_and(|t| now - *t < Duration::from_millis(28)) {
                return;
            }
            self.last_at.insert(s, now);
        }
        let g = self.level() * 0.7;
        let Some(sink) = &self.sink else { return };
        if g <= 0.0 {
            return;
        }
        let mono = self.sfx.entry(s).or_insert_with(|| synth(s));
        let samples: Vec<f32> = mono.iter().map(|v| v * g).collect();
        sink.mixer().add(SamplesBuffer::new(NonZero::new(1).unwrap(), NonZero::new(SR).unwrap(), samples));
    }

    /// Ask for a preview track (`key` identifies it, e.g. the title's music URL; `tick` loads
    /// it). `None` fades music out. Switches are debounced like the old BGM engine.
    pub fn want_music(&mut self, key: Option<&str>) {
        if self.desired.as_deref() != key {
            self.desired = key.map(String::from);
            self.desired_since = Instant::now();
        }
    }

    /// Fade music out right away (used when a game launches).
    pub fn fade_out_now(&mut self) {
        self.desired = None;
        for v in &mut self.voices {
            v.target = 0.0;
            v.rate = 1.0 / CROSSFADE;
        }
    }

    fn music_gain(&self) -> f32 {
        if self.muted {
            return 0.0;
        }
        self.level() * 0.55 * if self.ducked { 0.65 } else { 1.0 }
    }

    /// Call once per frame. `load` gives candidate bytes for the desired key (tried in order)
    /// when a new track starts.
    pub fn tick(&mut self, load: impl FnOnce(&str) -> Vec<Vec<u8>>) {
        let now = Instant::now();
        let dt = (now - self.last_tick).as_secs_f32().min(0.25);
        self.last_tick = now;
        let Some(sink) = &self.sink else { return };

        let want = if self.muted { None } else { self.desired.clone() };
        let current = self.voices.iter().rev().find(|v| v.target > 0.0).map(|v| v.key.clone());
        if want != current && want != self.failed && now - self.desired_since >= SWITCH_DEBOUNCE {
            let had_voice = current.is_some();
            for v in &mut self.voices {
                v.target = 0.0;
                v.rate = 1.0 / CROSSFADE;
            }
            if let Some(key) = want {
                match load(&key).into_iter().find_map(|b| Decoder::new_looped(Cursor::new(b)).ok()) {
                    Some(dec) => {
                        let player = Player::connect_new(sink.mixer());
                        player.set_volume(0.0);
                        player.append(dec);
                        let fade = if had_voice { CROSSFADE } else { 0.15 };
                        self.voices.push(Voice { key, player, gain: 0.0, target: 1.0, rate: 1.0 / fade });
                    }
                    // Don't re-read and re-decode a bad track every frame.
                    None => self.failed = Some(key),
                }
            }
        }

        let master = self.music_gain();
        for v in &mut self.voices {
            let step = v.rate * dt;
            v.gain = if v.gain < v.target { (v.gain + step).min(v.target) } else { (v.gain - step).max(v.target) };
            v.player.set_volume(v.gain * master);
        }
        self.voices.retain(|v| {
            let dead = v.target == 0.0 && v.gain == 0.0;
            if dead {
                v.player.stop();
            }
            !dead
        });
    }

    pub fn is_animating(&self) -> bool {
        // Repaint through the switch debounce so `tick` gets to start the new track.
        self.voices.iter().any(|v| v.gain != v.target) || self.desired_since.elapsed() < SWITCH_DEBOUNCE * 2
    }
}

fn open_sink() -> Option<MixerDeviceSink> {
    let mut s = rodio::DeviceSinkBuilder::open_default_sink().ok()?;
    s.log_on_drop(false);
    Some(s)
}
