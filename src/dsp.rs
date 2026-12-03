use nnnoiseless::DenoiseState;
use std::f32::consts::PI;

pub const RNNOISE_RATE: u32 = 48_000;
pub const FRAME_SIZE: usize = DenoiseState::FRAME_SIZE; // 480 samples (10ms @ 48kHz)

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum VoiceEffect {
    None = 0,
    Demon = 1,        // very low pitch (0.65x)
    DarkLord = 2,     // ominous low pitch (0.72x) + subtle metallic resonance
    Deep = 3,         // deep voice (0.80x)
    Helium = 4,       // high pitch (1.45x)
    Chipmunk = 5,     // very high pitch (1.75x)
    Robot = 6,        // ring-modulated robot voice
    WalkieTalkie = 7, // narrow 350Hz-2.8kHz radio bandpass + mild saturation
}

impl VoiceEffect {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Demon,
            2 => Self::DarkLord,
            3 => Self::Deep,
            4 => Self::Helium,
            5 => Self::Chipmunk,
            6 => Self::Robot,
            7 => Self::WalkieTalkie,
            _ => Self::None,
        }
    }
}

/// Generic 2nd-order Biquad filter (High-Pass, Low-Pass, Band-Pass, Peaking EQ).
pub struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Biquad {
    pub fn highpass(cutoff_hz: f32, sample_rate: f32) -> Self {
        let w0 = 2.0 * PI * cutoff_hz / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let q = std::f32::consts::FRAC_1_SQRT_2;
        let alpha = sin_w0 / (2.0 * q);
        let a0 = 1.0 + alpha;

        Self {
            b0: ((1.0 + cos_w0) * 0.5) / a0,
            b1: -(1.0 + cos_w0) / a0,
            b2: ((1.0 + cos_w0) * 0.5) / a0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    pub fn lowpass(cutoff_hz: f32, sample_rate: f32) -> Self {
        let w0 = 2.0 * PI * cutoff_hz / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let q = std::f32::consts::FRAC_1_SQRT_2;
        let alpha = sin_w0 / (2.0 * q);
        let a0 = 1.0 + alpha;

        Self {
            b0: ((1.0 - cos_w0) * 0.5) / a0,
            b1: (1.0 - cos_w0) / a0,
            b2: ((1.0 - cos_w0) * 0.5) / a0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    pub fn bandpass(center_hz: f32, q: f32, sample_rate: f32) -> Self {
        let w0 = 2.0 * PI * center_hz / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q);
        let a0 = 1.0 + alpha;

        Self {
            b0: alpha / a0,
            b1: 0.0,
            b2: -alpha / a0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    pub fn peaking(freq_hz: f32, q: f32, gain_db: f32, sample_rate: f32) -> Self {
        let a = 10.0_f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq_hz / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q);

        let a0 = 1.0 + alpha / a;
        Self {
            b0: (1.0 + alpha * a) / a0,
            b1: (-2.0 * cos_w0) / a0,
            b2: (1.0 - alpha * a) / a0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha / a) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

/// Warm "Radio / Broadcast" 2-band EQ (+3.5 dB warmth @ 150Hz, +3.0 dB clarity @ 3.2kHz).
pub struct RadioEq {
    low_warmth: Biquad,
    high_presence: Biquad,
}

impl RadioEq {
    pub fn new(sample_rate: f32) -> Self {
        Self {
            low_warmth: Biquad::peaking(150.0, 0.9, 3.5, sample_rate),
            high_presence: Biquad::peaking(3200.0, 1.2, 3.0, sample_rate),
        }
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let y = self.low_warmth.process(x);
        self.high_presence.process(y)
    }
}

/// Lightweight split-band De-Esser targeting harsh 5-8 kHz sibilance ("s", "sh", "ch").
pub struct DeEsser {
    sib_band: Biquad,
    env: f32,
    attack_coeff: f32,
    release_coeff: f32,
    threshold_db: f32,
}

impl DeEsser {
    pub fn new(sample_rate: f32) -> Self {
        Self {
            sib_band: Biquad::bandpass(6500.0, 1.4, sample_rate),
            env: 0.0,
            attack_coeff: 1.0 - (-1.0_f32 / (0.002 * sample_rate)).exp(),
            release_coeff: 1.0 - (-1.0_f32 / (0.045 * sample_rate)).exp(),
            threshold_db: -26.0,
        }
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let sib = self.sib_band.process(x);
        let abs_s = sib.abs();
        let coeff = if abs_s > self.env {
            self.attack_coeff
        } else {
            self.release_coeff
        };
        self.env += (abs_s - self.env) * coeff;

        let sib_db = linear_to_db(self.env);
        if sib_db > self.threshold_db {
            // Dynamically duck only the sibilant band up to ~9 dB
            let over = (sib_db - self.threshold_db).min(18.0);
            let reduction = 1.0 - 10.0_f32.powf(-(over * 0.5) / 20.0);
            x - sib * reduction
        } else {
            x
        }
    }
}

/// Smooth real-time Voice Compressor (Auto-Leveler).
pub struct VoiceCompressor {
    env: f32,
    attack_coeff: f32,
    release_coeff: f32,
    threshold_db: f32,
    ratio: f32,
    makeup_linear: f32,
}

impl VoiceCompressor {
    pub fn new(sample_rate: f32) -> Self {
        Self {
            env: 0.0,
            attack_coeff: 1.0 - (-1.0_f32 / (0.008 * sample_rate)).exp(),
            release_coeff: 1.0 - (-1.0_f32 / (0.120 * sample_rate)).exp(),
            threshold_db: -22.0,
            ratio: 3.5,
            makeup_linear: 10.0_f32.powf(3.5 / 20.0),
        }
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let abs_x = x.abs();
        let coeff = if abs_x > self.env {
            self.attack_coeff
        } else {
            self.release_coeff
        };
        self.env += (abs_x - self.env) * coeff;

        let level_db = linear_to_db(self.env);
        let gain_db = if level_db > self.threshold_db {
            let over = level_db - self.threshold_db;
            -(over * (1.0 - 1.0 / self.ratio))
        } else {
            0.0
        };
        let gain = 10.0_f32.powf(gain_db / 20.0);
        x * gain * self.makeup_linear
    }
}

/// Real-time low-latency dual-head Hann-windowed Pitch Shifter + Robot & Walkie-Talkie FX.
pub struct VoiceModulator {
    buf: Vec<f32>,
    write_pos: usize,
    phase: f32,
    robot_phase: f32,
    radio_hp: Biquad,
    radio_lp: Biquad,
}

impl VoiceModulator {
    const BUF_LEN: usize = 4096;
    const WINDOW: f32 = 1440.0; // 30 ms window @ 48 kHz

    pub fn new() -> Self {
        Self {
            buf: vec![0.0; Self::BUF_LEN],
            write_pos: 0,
            phase: 0.0,
            robot_phase: 0.0,
            radio_hp: Biquad::highpass(400.0, RNNOISE_RATE as f32),
            radio_lp: Biquad::lowpass(2700.0, RNNOISE_RATE as f32),
        }
    }

    pub fn reset(&mut self) {
        self.buf.fill(0.0);
        self.write_pos = 0;
        self.phase = 0.0;
        self.robot_phase = 0.0;
    }

    #[inline]
    pub fn process(&mut self, x: f32, effect: VoiceEffect) -> f32 {
        self.buf[self.write_pos] = x;
        let out = match effect {
            VoiceEffect::None => x,
            VoiceEffect::Robot => {
                let carrier = (2.0 * PI * self.robot_phase).sin();
                self.robot_phase = (self.robot_phase + 55.0 / RNNOISE_RATE as f32).fract();
                (x * carrier * 0.85) + (x * 0.25)
            }
            VoiceEffect::WalkieTalkie => {
                let bp = self.radio_lp.process(self.radio_hp.process(x));
                // Mild radio overdrive for authentic walkie-talkie grit
                (bp * 2.8).tanh() * 0.75
            }
            VoiceEffect::DarkLord => {
                let pitched = self.pitch_shift_sample(0.72);
                let carrier = (2.0 * PI * self.robot_phase).sin();
                self.robot_phase = (self.robot_phase + 28.0 / RNNOISE_RATE as f32).fract();
                pitched * 0.80 + (pitched * carrier * 0.25)
            }
            VoiceEffect::Demon | VoiceEffect::Deep | VoiceEffect::Helium | VoiceEffect::Chipmunk => {
                let ratio = match effect {
                    VoiceEffect::Demon => 0.65_f32,
                    VoiceEffect::Deep => 0.80_f32,
                    VoiceEffect::Helium => 1.45_f32,
                    VoiceEffect::Chipmunk => 1.75_f32,
                    _ => 1.0,
                };
                self.pitch_shift_sample(ratio)
            }
        };
        self.write_pos = (self.write_pos + 1) % Self::BUF_LEN;
        out
    }

    #[inline]
    fn pitch_shift_sample(&mut self, pitch_ratio: f32) -> f32 {
        let step = (1.0 - pitch_ratio) / Self::WINDOW;
        self.phase = (self.phase + step).rem_euclid(1.0);

        let p1 = self.phase;
        let p2 = (self.phase + 0.5).fract();

        let w1 = 0.5 * (1.0 - (2.0 * PI * p1).cos());
        let w2 = 0.5 * (1.0 - (2.0 * PI * p2).cos());

        let d1 = p1 * Self::WINDOW;
        let d2 = p2 * Self::WINDOW;

        let s1 = self.read_delayed(d1);
        let s2 = self.read_delayed(d2);

        s1 * w1 + s2 * w2
    }

    #[inline]
    fn read_delayed(&self, delay: f32) -> f32 {
        let len = Self::BUF_LEN as f32;
        let pos = (self.write_pos as f32 - delay).rem_euclid(len);
        let idx0 = pos.floor() as usize % Self::BUF_LEN;
        let idx1 = (idx0 + 1) % Self::BUF_LEN;
        let frac = pos - pos.floor();
        self.buf[idx0] + (self.buf[idx1] - self.buf[idx0]) * frac
    }
}

/// Lightweight streaming linear resampler for devices not running at 48 kHz.
pub struct LinearResampler {
    ratio: f64,
    pos: f64,
    prev: f32,
    initialized: bool,
}

impl LinearResampler {
    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        Self {
            ratio: in_rate as f64 / out_rate as f64,
            pos: 0.0,
            prev: 0.0,
            initialized: false,
        }
    }

    pub fn is_passthrough(&self) -> bool {
        (self.ratio - 1.0).abs() < 1e-6
    }

    pub fn process(&mut self, input: &[f32], output: &mut Vec<f32>) {
        if input.is_empty() {
            return;
        }
        if self.is_passthrough() {
            output.extend_from_slice(input);
            return;
        }

        if !self.initialized {
            self.prev = input[0];
            self.initialized = true;
        }

        let n = input.len() as f64;
        while self.pos < n {
            let idx = self.pos.floor() as isize;
            let frac = (self.pos - idx as f64) as f32;
            let s0 = if idx <= 0 {
                self.prev
            } else {
                input[(idx - 1) as usize]
            };
            let s1 = input[idx.min(input.len() as isize - 1) as usize];
            output.push(s0 + (s1 - s0) * frac);
            self.pos += self.ratio;
        }

        self.pos -= n;
        self.prev = *input.last().unwrap();
    }
}

#[derive(Clone, Copy)]
pub struct DspConfig {
    pub gain_db: f32,
    pub vad_threshold: f32,
    pub gate_db: f32,
    pub highpass_hz: f32,
    pub bypass: bool,
    pub compressor: bool,
    pub radio_eq: bool,
    pub deesser: bool,
    pub voice_effect: VoiceEffect,
}

pub struct FrameStats {
    pub vad: f32,
    pub input_peak: f32,
    pub output_peak: f32,
    pub level_db: f32,
    pub gate_open: bool,
}

/// Complete real-time voice enhancement pipeline running at 48 kHz mono.
pub struct VoiceProcessor {
    denoiser: Box<DenoiseState<'static>>,
    highpass: Option<Biquad>,
    deesser: DeEsser,
    compressor: VoiceCompressor,
    radio_eq: RadioEq,
    modulator: VoiceModulator,
    config: DspConfig,
    gain_linear: f32,
    gate_gain: f32,
    gate_is_open: bool,
    hold_frames: u32,
    in_buf: [f32; FRAME_SIZE],
    out_buf: [f32; FRAME_SIZE],
}

impl VoiceProcessor {
    pub fn new(config: DspConfig) -> Self {
        let highpass = if config.highpass_hz > 0.0 {
            Some(Biquad::highpass(config.highpass_hz, RNNOISE_RATE as f32))
        } else {
            None
        };
        let gain_linear = 10.0_f32.powf(config.gain_db / 20.0);

        Self {
            denoiser: DenoiseState::new(),
            highpass,
            deesser: DeEsser::new(RNNOISE_RATE as f32),
            compressor: VoiceCompressor::new(RNNOISE_RATE as f32),
            radio_eq: RadioEq::new(RNNOISE_RATE as f32),
            modulator: VoiceModulator::new(),
            config,
            gain_linear,
            gate_gain: 1.0,
            gate_is_open: true,
            hold_frames: 0,
            in_buf: [0.0; FRAME_SIZE],
            out_buf: [0.0; FRAME_SIZE],
        }
    }

    pub fn update_config(&mut self, config: DspConfig) {
        if self.config.voice_effect != config.voice_effect {
            self.modulator.reset();
        }
        self.config = config;
        self.gain_linear = 10.0_f32.powf(config.gain_db / 20.0);
    }

    /// Process exactly `FRAME_SIZE` (480) mono samples in `[-1.0, 1.0]` in-place.
    pub fn process_frame(&mut self, frame: &mut [f32; FRAME_SIZE]) -> FrameStats {
        let mut input_peak = 0.0_f32;
        for &s in frame.iter() {
            let a = s.abs();
            if a > input_peak {
                input_peak = a;
            }
        }

        if self.config.bypass {
            let mut output_peak = 0.0_f32;
            let mut sum_sq = 0.0_f32;
            for s in frame.iter_mut() {
                let modulated = self.modulator.process(*s, self.config.voice_effect);
                *s = soft_limit(modulated * self.gain_linear);
                output_peak = output_peak.max(s.abs());
                sum_sq += *s * *s;
            }
            let rms = (sum_sq / FRAME_SIZE as f32).sqrt();
            return FrameStats {
                vad: 1.0,
                input_peak,
                output_peak,
                level_db: linear_to_db(rms),
                gate_open: true,
            };
        }

        // 1. High-pass filter + scale to RNNoise expected 16-bit PCM range [-32768, 32767]
        for i in 0..FRAME_SIZE {
            let mut s = frame[i];
            if let Some(hp) = &mut self.highpass {
                s = hp.process(s);
            }
            self.in_buf[i] = s * 32768.0;
        }

        // 2. RNNoise neural network noise suppression
        let vad = self.denoiser.process_frame(&mut self.out_buf, &self.in_buf);

        // Compute denoised RMS level in dBFS for the dB noise gate
        let mut sum_sq = 0.0_f32;
        for &s in &self.out_buf {
            let norm = s / 32768.0;
            sum_sq += norm * norm;
        }
        let level_db = linear_to_db((sum_sq / FRAME_SIZE as f32).sqrt());

        // 3. Combined VAD + dB threshold noise gate with hysteresis and 250ms hold
        let vad_ok = self.config.vad_threshold <= 0.0 || vad >= self.config.vad_threshold;
        let db_gate_enabled = self.config.gate_db > -99.0;
        let db_ok = if !db_gate_enabled {
            true
        } else if self.gate_is_open {
            level_db >= (self.config.gate_db - 4.0)
        } else {
            level_db >= self.config.gate_db
        };

        let gate_active = self.config.vad_threshold > 0.0 || db_gate_enabled;
        let target_gate = if !gate_active {
            self.gate_is_open = true;
            1.0
        } else if vad_ok && db_ok {
            self.gate_is_open = true;
            self.hold_frames = 25; // 25 * 10ms = 250ms hold
            1.0
        } else if self.hold_frames > 0 {
            self.hold_frames -= 1;
            1.0
        } else {
            self.gate_is_open = false;
            0.0
        };

        let attack_coeff = 1.0 - (-1.0_f32 / (0.005 * RNNOISE_RATE as f32)).exp();
        let release_coeff = 1.0 - (-1.0_f32 / (0.060 * RNNOISE_RATE as f32)).exp();

        let mut output_peak = 0.0_f32;
        for i in 0..FRAME_SIZE {
            let coeff = if target_gate > self.gate_gain {
                attack_coeff
            } else {
                release_coeff
            };
            self.gate_gain += (target_gate - self.gate_gain) * coeff;

            let mut sample = (self.out_buf[i] / 32768.0) * self.gate_gain;

            // 4. Optional De-Esser (smooths harsh sibilance)
            if self.config.deesser {
                sample = self.deesser.process(sample);
            }

            // 5. Optional Radio / Warm EQ
            if self.config.radio_eq {
                sample = self.radio_eq.process(sample);
            }

            // 6. Optional Voice Compressor (Auto-Leveler)
            if self.config.compressor {
                sample = self.compressor.process(sample);
            }

            // 7. Optional Voice Modulation (Pitch Shifter / Robot / Walkie-Talkie)
            if self.config.voice_effect != VoiceEffect::None {
                sample = self.modulator.process(sample, self.config.voice_effect);
            }

            // 8. Output Gain + Soft Limiter
            let limited = soft_limit(sample * self.gain_linear);
            frame[i] = limited;

            let a = limited.abs();
            if a > output_peak {
                output_peak = a;
            }
        }

        FrameStats {
            vad,
            input_peak,
            output_peak,
            level_db,
            gate_open: target_gate > 0.5,
        }
    }
}

#[inline]
fn linear_to_db(x: f32) -> f32 {
    if x <= 1e-5 {
        -100.0
    } else {
        (20.0 * x.log10()).clamp(-100.0, 0.0)
    }
}

#[inline]
fn soft_limit(x: f32) -> f32 {
    const THRESHOLD: f32 = 0.85;
    let abs_x = x.abs();
    if abs_x <= THRESHOLD {
        x
    } else {
        let excess = abs_x - THRESHOLD;
        let compressed = THRESHOLD + (1.0 - THRESHOLD) * (excess / (1.0 - THRESHOLD)).tanh();
        compressed.copysign(x)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_cfg() -> DspConfig {
        DspConfig {
            gain_db: 0.0,
            vad_threshold: 0.35,
            gate_db: -100.0,
            highpass_hz: 80.0,
            bypass: false,
            compressor: false,
            radio_eq: false,
            deesser: false,
            voice_effect: VoiceEffect::None,
        }
    }

    #[test]
    fn test_voice_processor_reduces_constant_noise() {
        let mut proc = VoiceProcessor::new(base_cfg());

        let mut seed: u32 = 12345;
        let mut in_energy = 0.0_f32;
        let mut out_energy = 0.0_f32;
        for i in 0..60 {
            let mut frame = [0.0_f32; FRAME_SIZE];
            for s in frame.iter_mut() {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let r = ((seed >> 8) as f32 / (1 << 24) as f32) * 2.0 - 1.0;
                *s = r * 0.05;
            }
            if i >= 50 {
                in_energy += frame.iter().map(|s| s * s).sum::<f32>();
            }
            let _stats = proc.process_frame(&mut frame);
            if i >= 50 {
                out_energy += frame.iter().map(|s| s * s).sum::<f32>();
            }
        }

        assert!(
            out_energy < in_energy * 0.25,
            "Expected strong noise attenuation: in_energy={in_energy}, out_energy={out_energy}"
        );
    }

    #[test]
    fn test_soft_limiter_bounds() {
        assert!((soft_limit(0.5) - 0.5).abs() < 1e-6);
        assert!(soft_limit(5.0) <= 1.0);
        assert!(soft_limit(-5.0) >= -1.0);
    }

    #[test]
    fn test_db_gate_mutes_quiet_signal() {
        let mut cfg = base_cfg();
        cfg.vad_threshold = 0.0;
        cfg.gate_db = -20.0;
        cfg.highpass_hz = 0.0;
        let mut proc = VoiceProcessor::new(cfg);

        let mut last_out_peak = 1.0_f32;
        for f in 0..80 {
            let mut frame = [0.0_f32; FRAME_SIZE];
            for (i, s) in frame.iter_mut().enumerate() {
                let t = (f * FRAME_SIZE + i) as f32 / RNNOISE_RATE as f32;
                *s = (2.0 * PI * 440.0 * t).sin() * 0.01;
            }
            let stats = proc.process_frame(&mut frame);
            last_out_peak = stats.output_peak;
        }

        assert!(
            last_out_peak < 1e-4,
            "Expected quiet signal below -20 dB gate to be muted, got peak {last_out_peak}"
        );
    }

    #[test]
    fn test_deesser_compressor_eq_and_effects_bounded() {
        for effect in [
            VoiceEffect::Demon,
            VoiceEffect::DarkLord,
            VoiceEffect::WalkieTalkie,
            VoiceEffect::Chipmunk,
        ] {
            let mut cfg = base_cfg();
            cfg.vad_threshold = 0.0;
            cfg.compressor = true;
            cfg.radio_eq = true;
            cfg.deesser = true;
            cfg.voice_effect = effect;
            let mut proc = VoiceProcessor::new(cfg);

            for f in 0..15 {
                let mut frame = [0.0_f32; FRAME_SIZE];
                for (i, s) in frame.iter_mut().enumerate() {
                    let t = (f * FRAME_SIZE + i) as f32 / RNNOISE_RATE as f32;
                    *s = (2.0 * PI * 300.0 * t).sin() * 0.35
                        + (2.0 * PI * 6500.0 * t).sin() * 0.25;
                }
                let stats = proc.process_frame(&mut frame);
                assert!(stats.output_peak.is_finite() && stats.output_peak <= 1.0);
            }
        }
    }
}
