//! UI sound effects (synthesized Raven Comms tactical relay/HUD SFX) and per-game preview music
//! with crossfades. Audio is optional: with no output device every call is a no-op.

use rodio::{buffer::SamplesBuffer, Decoder, MixerDeviceSink, Player};
use std::collections::HashMap;
use std::f32::consts::TAU;
use std::io::Cursor;
use std::num::NonZero;
use std::time::{Duration, Instant};

const SR: u32 = 48_000;
const SRF: f32 = SR as f32;
const CROSSFADE: f32 = 0.85;
const SWITCH_DEBOUNCE: Duration = Duration::from_millis(90);
/// Scales synthesized SFX to sit cleanly alongside preview music.
const SFX_TRIM: f32 = 0.95;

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

#[derive(Clone, Copy)]
enum Wave {
    Sine,
    Tri,
    Square,
    Pulse25,
    Saw,
}

struct Tone {
    dur: f32,
    f0: f32,
    f1: f32,
    tau: f32,
    amp: f32,
    wave: Wave,
    atk: f32,
    glide: f32,
    fm_ratio: f32,
    fm_idx: f32,
    fm_tau: f32,
}

impl Tone {
    const fn new(dur: f32, f0: f32, f1: f32, tau: f32, amp: f32, wave: Wave) -> Self {
        Self { dur, f0, f1, tau, amp, wave, atk: 0.0005, glide: 0.006, fm_ratio: 0.0, fm_idx: 0.0, fm_tau: 0.015 }
    }

    const fn atk(mut self, atk: f32) -> Self {
        self.atk = atk;
        self
    }

    const fn glide(mut self, glide: f32) -> Self {
        self.glide = glide;
        self
    }

    const fn fm(mut self, ratio: f32, idx: f32, tau: f32) -> Self {
        self.fm_ratio = ratio;
        self.fm_idx = idx;
        self.fm_tau = tau;
        self
    }

    fn render(&self) -> Vec<f32> {
        let n = (self.dur * SRF).ceil() as usize;
        let mut out = vec![0f32; n];
        let mut ph = 0f32;
        let mut mph = 0f32;
        let atk = self.atk.max(1e-5);
        let tau = self.tau.max(1e-5);
        let glide = self.glide.max(1e-5);
        let fm_tau = self.fm_tau.max(1e-5);
        for (i, slot) in out.iter_mut().enumerate() {
            let t = i as f32 / SRF;
            let f = self.f1 + (self.f0 - self.f1) * (-t / glide).exp();
            ph += TAU * f / SRF;
            let mod_v = if self.fm_idx != 0.0 && self.fm_ratio != 0.0 {
                mph += TAU * (f * self.fm_ratio) / SRF;
                mph.sin() * self.fm_idx * (-t / fm_tau).exp()
            } else {
                0.0
            };
            let mut env = (t / atk).min(1.0) * (-t / tau).exp();
            let rem = (n - 1 - i) as f32 / SRF;
            if rem < 0.003 {
                env *= rem / 0.003;
            }
            *slot = osc(self.wave, ph + mod_v) * env * self.amp;
        }
        out
    }
}

fn osc(wave: Wave, ph: f32) -> f32 {
    let p = (ph / TAU).rem_euclid(1.0);
    match wave {
        Wave::Sine => ph.sin(),
        Wave::Tri => 4.0 * (p - 0.5).abs() - 1.0,
        Wave::Square => if p < 0.5 { 1.0 } else { -1.0 },
        Wave::Pulse25 => if p < 0.25 { 1.0 } else { -1.0 },
        Wave::Saw => 2.0 * p - 1.0,
    }
}

fn biquad(samples: &[f32], b0: f32, b1: f32, b2: f32, a0: f32, a1: f32, a2: f32) -> Vec<f32> {
    let (b0, b1, b2, a1, a2) = (b0 / a0, b1 / a0, b2 / a0, a1 / a0, a2 / a0);
    let (mut x1, mut x2, mut y1, mut y2) = (0f32, 0f32, 0f32, 0f32);
    let mut out = vec![0f32; samples.len()];
    for (dst, &x0) in out.iter_mut().zip(samples) {
        let y0 = b0 * x0 + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2;
        *dst = y0;
        x2 = x1;
        x1 = x0;
        y2 = y1;
        y1 = y0;
    }
    out
}

fn biquad_bp(samples: &[f32], freq: f32, q: f32) -> Vec<f32> {
    let w0 = TAU * freq / SRF;
    let alpha = w0.sin() / (2.0 * q);
    biquad(samples, alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * w0.cos(), 1.0 - alpha)
}

fn biquad_lp(samples: &[f32], freq: f32, q: f32) -> Vec<f32> {
    let w0 = TAU * freq / SRF;
    let cw = w0.cos();
    let alpha = w0.sin() / (2.0 * q);
    let half = (1.0 - cw) * 0.5;
    biquad(samples, half, 1.0 - cw, half, 1.0 + alpha, -2.0 * cw, 1.0 - alpha)
}

fn biquad_hp(samples: &[f32], freq: f32, q: f32) -> Vec<f32> {
    let w0 = TAU * freq / SRF;
    let cw = w0.cos();
    let alpha = w0.sin() / (2.0 * q);
    let half = (1.0 + cw) * 0.5;
    biquad(samples, half, -(1.0 + cw), half, 1.0 + alpha, -2.0 * cw, 1.0 - alpha)
}

/// Band-limits tones to a tactical field-comms mid-range without losing transient punch.
fn radio_band(samples: &[f32]) -> Vec<f32> {
    let lp = biquad_lp(samples, 3600.0, 0.9);
    biquad_hp(&lp, 220.0, 0.707)
}

fn noise_burst(dur: f32, tau: f32, amp: f32, bp_freq: f32, bp_q: f32, mut seed: u32) -> Vec<f32> {
    let n = (dur * SRF).ceil() as usize;
    let mut raw = vec![0f32; n];
    for slot in &mut raw {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        *slot = (seed as f32 / 2_147_483_648.0) - 1.0;
    }
    let mut filtered = biquad_bp(&raw, bp_freq, bp_q);
    for (i, slot) in filtered.iter_mut().enumerate() {
        let t = i as f32 / SRF;
        let env = (t / 0.0005).min(1.0) * (-t / tau).exp();
        *slot *= env * amp;
    }
    filtered
}

fn mix_into(dst: &mut [f32], src: &[f32], offset_s: f32) {
    let i0 = (offset_s * SRF) as usize;
    for (i, &v) in src.iter().enumerate() {
        if let Some(slot) = dst.get_mut(i0 + i) {
            *slot += v;
        }
    }
}

fn blank(dur: f32) -> Vec<f32> {
    vec![0f32; (dur * SRF).ceil() as usize]
}

fn synth(s: Sfx) -> Vec<f32> {
    let mut out = match s {
        Sfx::Move => {
            let mut b = blank(0.040);
            mix_into(&mut b, &noise_burst(0.012, 0.0026, 0.48, 2400.0, 2.2, 501), 0.0);
            mix_into(
                &mut b,
                &Tone::new(0.024, 1280.0, 960.0, 0.0055, 0.22, Wave::Tri).atk(0.0004).glide(0.003).fm(2.3, 0.8, 0.004).render(),
                0.0,
            );
            b
        }
        Sfx::Step => {
            let mut b = blank(0.040);
            mix_into(&mut b, &noise_burst(0.010, 0.0020, 0.50, 3200.0, 2.8, 502), 0.0);
            mix_into(
                &mut b,
                &Tone::new(0.022, 1720.0, 1400.0, 0.005, 0.20, Wave::Tri).atk(0.0003).glide(0.002).fm(2.1, 0.6, 0.003).render(),
                0.0,
            );
            b
        }
        Sfx::Tab => {
            let mut b = blank(0.090);
            mix_into(&mut b, &noise_burst(0.024, 0.0055, 0.36, 2200.0, 1.8, 503), 0.0);
            let mut body = blank(0.090);
            mix_into(&mut body, &Tone::new(0.032, 820.0, 820.0, 0.009, 0.22, Wave::Pulse25).render(), 0.004);
            mix_into(&mut body, &Tone::new(0.046, 1230.0, 1230.0, 0.012, 0.22, Wave::Pulse25).render(), 0.030);
            mix_into(&mut b, &radio_band(&body), 0.0);
            b
        }
        Sfx::Confirm => {
            let mut b = blank(0.120);
            mix_into(&mut b, &noise_burst(0.014, 0.0028, 0.42, 2800.0, 2.0, 504), 0.0);
            let mut body = blank(0.120);
            mix_into(
                &mut body,
                &Tone::new(0.036, 980.0, 980.0, 0.012, 0.24, Wave::Pulse25).atk(0.0004).fm(1.5, 0.4, 0.006).render(),
                0.0,
            );
            mix_into(&mut body, &Tone::new(0.068, 1470.0, 1470.0, 0.020, 0.26, Wave::Pulse25).atk(0.0004).render(), 0.032);
            mix_into(&mut b, &radio_band(&body), 0.0);
            mix_into(&mut b, &noise_burst(0.014, 0.0032, 0.24, 3400.0, 2.2, 505), 0.072);
            b
        }
        Sfx::Back => {
            let mut b = blank(0.090);
            mix_into(&mut b, &noise_burst(0.016, 0.0035, 0.36, 2000.0, 2.0, 506), 0.0);
            let mut body = blank(0.090);
            mix_into(&mut body, &Tone::new(0.034, 960.0, 720.0, 0.010, 0.23, Wave::Pulse25).glide(0.007).render(), 0.0);
            mix_into(&mut body, &Tone::new(0.046, 620.0, 440.0, 0.014, 0.23, Wave::Pulse25).glide(0.009).render(), 0.030);
            mix_into(&mut b, &radio_band(&body), 0.0);
            b
        }
        Sfx::Denied => {
            let mut b = blank(0.160);
            for (off, f) in [(0.0, 210.0), (0.070, 175.0)] {
                let r1 = Tone::new(0.056, f, f * 0.96, 0.022, 0.32, Wave::Saw).atk(0.0008).glide(0.004).render();
                let r2 = Tone::new(0.056, f * 1.48, f * 1.44, 0.018, 0.20, Wave::Square).atk(0.0008).glide(0.004).render();
                let sum: Vec<f32> = r1.iter().zip(&r2).map(|(a, c)| a + c).collect();
                mix_into(&mut b, &biquad_lp(&sum, 1400.0, 1.8), off);
                mix_into(&mut b, &noise_burst(0.016, 0.004, 0.26, 1600.0, 2.0, 507), off);
            }
            b
        }
        Sfx::BootStep => {
            let mut b = blank(0.036);
            mix_into(&mut b, &noise_burst(0.009, 0.0018, 0.38, 3600.0, 2.8, 508), 0.0);
            let t = Tone::new(0.022, 1580.0, 1580.0, 0.0055, 0.18, Wave::Pulse25).atk(0.0003).render();
            mix_into(&mut b, &biquad_lp(&t, 3600.0, 0.707), 0.0);
            b
        }
        Sfx::BootReady => {
            let mut b = blank(0.280);
            mix_into(&mut b, &noise_burst(0.020, 0.0045, 0.34, 2600.0, 2.0, 509), 0.0);
            let mut body = blank(0.280);
            mix_into(&mut body, &Tone::new(0.060, 880.0, 880.0, 0.020, 0.22, Wave::Pulse25).render(), 0.008);
            mix_into(
                &mut body,
                &Tone::new(0.170, 1318.5, 1318.5, 0.055, 0.24, Wave::Pulse25).fm(2.0, 0.35, 0.015).render(),
                0.058,
            );
            mix_into(&mut b, &radio_band(&body), 0.0);
            mix_into(&mut b, &noise_burst(0.018, 0.004, 0.22, 3200.0, 2.2, 510), 0.160);
            b
        }
        Sfx::Sortie => {
            let mut b = blank(0.340);
            mix_into(&mut b, &noise_burst(0.024, 0.0055, 0.34, 2400.0, 2.0, 511), 0.0);
            let mut body = blank(0.340);
            for (off, f, d, tau) in [(0.006, 587.3, 0.055, 0.018), (0.054, 880.0, 0.065, 0.022), (0.104, 1174.7, 0.190, 0.065)] {
                mix_into(&mut body, &Tone::new(d, f, f, tau, 0.25, Wave::Pulse25).fm(1.5, 0.4, 0.012).render(), off);
            }
            mix_into(&mut b, &radio_band(&body), 0.0);
            mix_into(&mut b, &Tone::new(0.170, 200.0, 92.0, 0.048, 0.28, Wave::Sine).atk(0.001).glide(0.025).render(), 0.104);
            b
        }
    };
    for v in &mut out {
        *v = (*v * SFX_TRIM).tanh();
    }
    out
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_sfx_render_cleanly() {
        let all = [
            Sfx::Move,
            Sfx::Step,
            Sfx::Tab,
            Sfx::Confirm,
            Sfx::Back,
            Sfx::Denied,
            Sfx::Sortie,
            Sfx::BootStep,
            Sfx::BootReady,
        ];
        for s in all {
            let buf = synth(s);
            assert!(!buf.is_empty(), "{s:?} produced empty buffer");
            assert!(buf.iter().all(|v| v.is_finite()), "{s:?} contains non-finite sample");
            let peak = buf.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            assert!(peak > 0.05 && peak <= 1.0, "{s:?} peak out of expected range: {peak}");
        }
    }
}
