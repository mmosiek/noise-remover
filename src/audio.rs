use crate::dsp::{DspConfig, FRAME_SIZE, LinearResampler, RNNOISE_RATE, VoiceEffect, VoiceProcessor};
use anyhow::{Context, Result, anyhow};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, SampleFormat, Stream, StreamConfig};
use ringbuf::HeapRb;
use ringbuf::traits::{Consumer, Observer, Producer, Split};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub struct LiveStats {
    vad: AtomicU32,
    input_peak: AtomicU32,
    output_peak: AtomicU32,
    level_db: AtomicU32,
    gate_open: AtomicBool,
}

impl LiveStats {
    pub fn new() -> Self {
        Self {
            vad: AtomicU32::new(0.0_f32.to_bits()),
            input_peak: AtomicU32::new(0.0_f32.to_bits()),
            output_peak: AtomicU32::new(0.0_f32.to_bits()),
            level_db: AtomicU32::new((-100.0_f32).to_bits()),
            gate_open: AtomicBool::new(false),
        }
    }

    pub fn update(&self, vad: f32, in_peak: f32, out_peak: f32, level_db: f32, gate_open: bool) {
        self.vad.store(vad.to_bits(), Ordering::Relaxed);
        self.input_peak.store(in_peak.to_bits(), Ordering::Relaxed);
        self.output_peak.store(out_peak.to_bits(), Ordering::Relaxed);
        self.level_db.store(level_db.to_bits(), Ordering::Relaxed);
        self.gate_open.store(gate_open, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> (f32, f32, f32, f32, bool) {
        (
            f32::from_bits(self.vad.load(Ordering::Relaxed)),
            f32::from_bits(self.input_peak.load(Ordering::Relaxed)),
            f32::from_bits(self.output_peak.load(Ordering::Relaxed)),
            f32::from_bits(self.level_db.load(Ordering::Relaxed)),
            self.gate_open.load(Ordering::Relaxed),
        )
    }
}

pub struct DeviceInfo {
    pub index: usize,
    pub name: String,
    pub is_default: bool,
    pub device: Device,
}

pub fn list_input_devices() -> Result<Vec<DeviceInfo>> {
    let host = cpal::default_host();
    let default_name = host.default_input_device().and_then(|d| d.name().ok());

    let mut result = Vec::new();
    for (index, device) in host.input_devices()?.enumerate() {
        let name = device.name().unwrap_or_else(|_| format!("Input #{index}"));
        let is_default = default_name.as_deref() == Some(name.as_str());
        result.push(DeviceInfo {
            index,
            name,
            is_default,
            device,
        });
    }
    Ok(result)
}

pub fn list_output_devices() -> Result<Vec<DeviceInfo>> {
    let host = cpal::default_host();
    let default_name = host.default_output_device().and_then(|d| d.name().ok());

    let mut result = Vec::new();
    for (index, device) in host.output_devices()?.enumerate() {
        let name = device.name().unwrap_or_else(|_| format!("Output #{index}"));
        let is_default = default_name.as_deref() == Some(name.as_str());
        result.push(DeviceInfo {
            index,
            name,
            is_default,
            device,
        });
    }
    Ok(result)
}

pub fn is_vb_cable_input(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.contains("cable input") && !lower.contains("16ch")
}

pub fn is_virtual_cable_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.contains("cable input")
        || lower.contains("vb-audio")
        || lower.contains("voicemeeter")
        || lower.contains("virtual audio cable")
}

/// Returns true only if the system has BOTH a virtual cable playback endpoint
/// AND its matching virtual microphone capture endpoint.
pub fn has_virtual_mic_cable(inputs: &[DeviceInfo], outputs: &[DeviceInfo]) -> bool {
    let has_vb_cable = outputs.iter().any(|d| is_vb_cable_input(&d.name))
        && inputs
            .iter()
            .any(|d| d.name.to_lowercase().contains("cable output"));

    let has_voicemeeter = outputs
        .iter()
        .any(|d| d.name.to_lowercase().contains("voicemeeter"))
        && inputs
            .iter()
            .any(|d| d.name.to_lowercase().contains("voicemeeter"));

    let has_vac = outputs
        .iter()
        .any(|d| d.name.to_lowercase().contains("virtual audio cable"))
        && inputs
            .iter()
            .any(|d| d.name.to_lowercase().contains("virtual audio cable"));

    has_vb_cable || has_voicemeeter || has_vac
}

pub struct LiveControls {
    gain_db: AtomicU32,
    vad_threshold: AtomicU32,
    gate_db: AtomicU32,
    highpass_hz: AtomicU32,
    bypass: AtomicBool,
    compressor: AtomicBool,
    radio_eq: AtomicBool,
    deesser: AtomicBool,
    voice_effect: AtomicU8,
    muted: AtomicBool,
    monitor: AtomicBool,
}

impl LiveControls {
    pub fn new(cfg: DspConfig) -> Self {
        Self {
            gain_db: AtomicU32::new(cfg.gain_db.to_bits()),
            vad_threshold: AtomicU32::new(cfg.vad_threshold.to_bits()),
            gate_db: AtomicU32::new(cfg.gate_db.to_bits()),
            highpass_hz: AtomicU32::new(cfg.highpass_hz.to_bits()),
            bypass: AtomicBool::new(cfg.bypass),
            compressor: AtomicBool::new(cfg.compressor),
            radio_eq: AtomicBool::new(cfg.radio_eq),
            deesser: AtomicBool::new(cfg.deesser),
            voice_effect: AtomicU8::new(cfg.voice_effect as u8),
            muted: AtomicBool::new(false),
            monitor: AtomicBool::new(false),
        }
    }

    pub fn snapshot(&self) -> DspConfig {
        DspConfig {
            gain_db: f32::from_bits(self.gain_db.load(Ordering::Relaxed)),
            vad_threshold: f32::from_bits(self.vad_threshold.load(Ordering::Relaxed)),
            gate_db: f32::from_bits(self.gate_db.load(Ordering::Relaxed)),
            highpass_hz: f32::from_bits(self.highpass_hz.load(Ordering::Relaxed)),
            bypass: self.bypass.load(Ordering::Relaxed),
            compressor: self.compressor.load(Ordering::Relaxed),
            radio_eq: self.radio_eq.load(Ordering::Relaxed),
            deesser: self.deesser.load(Ordering::Relaxed),
            voice_effect: VoiceEffect::from_u8(self.voice_effect.load(Ordering::Relaxed)),
        }
    }

    pub fn set_mode(&self, gate_db: f32, vad_threshold: f32, bypass: bool) {
        self.gate_db.store(gate_db.to_bits(), Ordering::Relaxed);
        self.vad_threshold.store(vad_threshold.to_bits(), Ordering::Relaxed);
        self.bypass.store(bypass, Ordering::Relaxed);
    }

    pub fn set_gain_db(&self, gain_db: f32) {
        self.gain_db
            .store(gain_db.clamp(-24.0, 24.0).to_bits(), Ordering::Relaxed);
    }

    pub fn set_compressor(&self, on: bool) {
        self.compressor.store(on, Ordering::Relaxed);
    }

    pub fn toggle_compressor(&self) -> bool {
        let next = !self.compressor.load(Ordering::Relaxed);
        self.compressor.store(next, Ordering::Relaxed);
        next
    }

    pub fn set_radio_eq(&self, on: bool) {
        self.radio_eq.store(on, Ordering::Relaxed);
    }

    pub fn toggle_radio_eq(&self) -> bool {
        let next = !self.radio_eq.load(Ordering::Relaxed);
        self.radio_eq.store(next, Ordering::Relaxed);
        next
    }

    pub fn set_deesser(&self, on: bool) {
        self.deesser.store(on, Ordering::Relaxed);
    }

    pub fn toggle_deesser(&self) -> bool {
        let next = !self.deesser.load(Ordering::Relaxed);
        self.deesser.store(next, Ordering::Relaxed);
        next
    }

    pub fn set_voice_effect(&self, effect: VoiceEffect) {
        self.voice_effect.store(effect as u8, Ordering::Relaxed);
    }

    pub fn is_muted(&self) -> bool {
        self.muted.load(Ordering::Relaxed)
    }

    pub fn toggle_mute(&self) -> bool {
        let next = !self.muted.load(Ordering::Relaxed);
        self.muted.store(next, Ordering::Relaxed);
        next
    }

    pub fn is_monitoring(&self) -> bool {
        self.monitor.load(Ordering::Relaxed)
    }

    pub fn toggle_monitor(&self) -> bool {
        let next = !self.monitor.load(Ordering::Relaxed);
        self.monitor.store(next, Ordering::Relaxed);
        next
    }
}

pub struct AudioPipeline {
    _in_stream: Stream,
    _out_stream: Stream,
    _mon_stream: Option<Stream>,
    stop_flag: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    pub stats: Arc<LiveStats>,
    pub needs_reconnect: Arc<AtomicBool>,
    pub in_rate: u32,
    pub out_rate: u32,
    pub in_channels: u16,
    pub out_channels: u16,
}

impl Drop for AudioPipeline {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

pub fn start_pipeline(
    input_device: &Device,
    output_device: &Device,
    controls: Arc<LiveControls>,
) -> Result<AudioPipeline> {
    let in_supported = input_device
        .default_input_config()
        .context("Failed to read microphone configuration")?;
    let out_supported = output_device
        .default_output_config()
        .context("Failed to read output device configuration")?;

    let in_format = in_supported.sample_format();
    let out_format = out_supported.sample_format();
    let in_config: StreamConfig = in_supported.into();
    let out_config: StreamConfig = out_supported.into();

    let in_rate = in_config.sample_rate.0;
    let out_rate = out_config.sample_rate.0;
    let in_channels = in_config.channels;
    let out_channels = out_config.channels;

    // Optional self-monitor stream on Windows default playback device (headphones/speakers)
    let out_name = output_device.name().unwrap_or_default();
    let host = cpal::default_host();
    let mon_device = host.default_output_device().filter(|d| {
        d.name()
            .map(|n| n != out_name && !is_virtual_cable_name(&n))
            .unwrap_or(false)
    });

    let in_cap = ((in_rate as usize) / 8).max(FRAME_SIZE * 6);
    let out_cap = ((out_rate as usize) / 8).max(FRAME_SIZE * 6);
    let (mut in_prod, mut in_cons) = HeapRb::<f32>::new(in_cap).split();
    let (mut out_prod, mut out_cons) = HeapRb::<f32>::new(out_cap).split();

    // Prepare optional monitor ring buffer & stream
    let (mut mon_prod_opt, mon_rate, mon_stream) = if let Some(mdev) = mon_device {
        if let Ok(m_sup) = mdev.default_output_config() {
            let m_fmt = m_sup.sample_format();
            let m_cfg: StreamConfig = m_sup.into();
            let m_rate = m_cfg.sample_rate.0;
            let m_ch = m_cfg.channels as usize;
            let m_cap = ((m_rate as usize) / 12).max(FRAME_SIZE * 4);
            let (m_prod, mut m_cons) = HeapRb::<f32>::new(m_cap).split();
            let ctrl_mon = Arc::clone(&controls);
            let err_mon = |err| eprintln!("\n[Monitor stream error]: {err}");

            let stream_res = build_output_stream_for_format(
                &mdev,
                &m_cfg,
                m_fmt,
                m_ch,
                move || {
                    let popped = m_cons.try_pop().unwrap_or(0.0);
                    if ctrl_mon.is_monitoring() && !ctrl_mon.is_muted() {
                        popped
                    } else {
                        0.0
                    }
                },
                err_mon,
            );

            match stream_res {
                Ok(s) if s.play().is_ok() => (Some(m_prod), m_rate, Some(s)),
                _ => (None, RNNOISE_RATE, None),
            }
        } else {
            (None, RNNOISE_RATE, None)
        }
    } else {
        (None, RNNOISE_RATE, None)
    };

    let stats = Arc::new(LiveStats::new());
    let stats_worker = Arc::clone(&stats);
    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_worker = Arc::clone(&stop_flag);
    let controls_worker = Arc::clone(&controls);
    let needs_reconnect = Arc::new(AtomicBool::new(false));

    let worker = thread::Builder::new()
        .name("rnnoise-dsp".into())
        .spawn(move || {
            let mut processor = VoiceProcessor::new(controls_worker.snapshot());
            let mut in_resampler = LinearResampler::new(in_rate, RNNOISE_RATE);
            let mut out_resampler = LinearResampler::new(RNNOISE_RATE, out_rate);
            let mut mon_resampler = LinearResampler::new(RNNOISE_RATE, mon_rate);

            let mut raw_chunk = [0.0_f32; 512];
            let mut resampled_in = Vec::with_capacity(1024);
            let mut resampled_out = Vec::with_capacity(1024);
            let mut resampled_mon = Vec::with_capacity(1024);
            let mut frame_acc = [0.0_f32; FRAME_SIZE];
            let mut frame_pos = 0usize;

            let soft_out_queued = ((out_rate as usize) * 35 / 1000).max(FRAME_SIZE * 2);
            let max_out_queued = ((out_rate as usize) * 65 / 1000).max(FRAME_SIZE * 4);
            let max_mon_queued = ((mon_rate as usize) * 65 / 1000).max(FRAME_SIZE * 4);

            while !stop_worker.load(Ordering::Relaxed) {
                let n = in_cons.pop_slice(&mut raw_chunk);
                if n == 0 {
                    thread::sleep(Duration::from_millis(1));
                    continue;
                }

                resampled_in.clear();
                in_resampler.process(&raw_chunk[..n], &mut resampled_in);

                for &sample in &resampled_in {
                    frame_acc[frame_pos] = sample;
                    frame_pos += 1;

                    if frame_pos == FRAME_SIZE {
                        processor.update_config(controls_worker.snapshot());
                        let frame_stats = processor.process_frame(&mut frame_acc);
                        let is_muted = controls_worker.is_muted();
                        if is_muted {
                            frame_acc.fill(0.0);
                        }
                        stats_worker.update(
                            frame_stats.vad,
                            frame_stats.input_peak,
                            if is_muted { 0.0 } else { frame_stats.output_peak },
                            frame_stats.level_db,
                            !is_muted && frame_stats.gate_open,
                        );

                        resampled_out.clear();
                        out_resampler.process(&frame_acc, &mut resampled_out);
                        // Prefer dropping excess drift frames during silence so speech is never clipped
                        let q_len = out_prod.occupied_len();
                        let drop_for_drift =
                            q_len >= max_out_queued || (!frame_stats.gate_open && q_len >= soft_out_queued);
                        if !drop_for_drift {
                            let _ = out_prod.push_slice(&resampled_out);
                        }

                        if let Some(ref mut mon_prod) = mon_prod_opt {
                            if controls_worker.is_monitoring() && !is_muted {
                                resampled_mon.clear();
                                mon_resampler.process(&frame_acc, &mut resampled_mon);
                                if mon_prod.occupied_len() < max_mon_queued {
                                    let _ = mon_prod.push_slice(&resampled_mon);
                                }
                            }
                        }

                        frame_pos = 0;
                    }
                }
            }
        })
        .context("Failed to spawn DSP worker thread")?;

    let recon_in = Arc::clone(&needs_reconnect);
    let err_in = move |err| {
        eprintln!("\n[Input stream error]: {err}");
        recon_in.store(true, Ordering::Relaxed);
    };
    let recon_out = Arc::clone(&needs_reconnect);
    let err_out = move |err| {
        eprintln!("\n[Output stream error]: {err}");
        recon_out.store(true, Ordering::Relaxed);
    };

    let in_ch = in_channels as usize;
    let in_stream = match in_format {
        SampleFormat::F32 => input_device.build_input_stream(
            &in_config,
            move |data: &[f32], _| {
                for frame in data.chunks_exact(in_ch) {
                    let mono = frame.iter().copied().sum::<f32>() / in_ch as f32;
                    let _ = in_prod.try_push(mono);
                }
            },
            err_in,
            None,
        )?,
        SampleFormat::I16 => input_device.build_input_stream(
            &in_config,
            move |data: &[i16], _| {
                for frame in data.chunks_exact(in_ch) {
                    let mono =
                        frame.iter().map(|&s| s as f32 / 32768.0).sum::<f32>() / in_ch as f32;
                    let _ = in_prod.try_push(mono);
                }
            },
            err_in,
            None,
        )?,
        SampleFormat::U16 => input_device.build_input_stream(
            &in_config,
            move |data: &[u16], _| {
                for frame in data.chunks_exact(in_ch) {
                    let mono = frame
                        .iter()
                        .map(|&s| (s as f32 - 32768.0) / 32768.0)
                        .sum::<f32>()
                        / in_ch as f32;
                    let _ = in_prod.try_push(mono);
                }
            },
            err_in,
            None,
        )?,
        other => return Err(anyhow!("Unsupported input sample format: {other:?}")),
    };

    let out_ch = out_channels as usize;
    let controls_out = Arc::clone(&controls);
    let out_stream = build_output_stream_for_format(
        output_device,
        &out_config,
        out_format,
        out_ch,
        move || {
            let popped = out_cons.try_pop().unwrap_or(0.0);
            if controls_out.is_muted() { 0.0 } else { popped }
        },
        err_out,
    )?;

    in_stream.play().context("Failed to start microphone stream")?;
    out_stream.play().context("Failed to start output audio stream")?;

    Ok(AudioPipeline {
        _in_stream: in_stream,
        _out_stream: out_stream,
        _mon_stream: mon_stream,
        stop_flag,
        worker: Some(worker),
        stats,
        needs_reconnect,
        in_rate,
        out_rate,
        in_channels,
        out_channels,
    })
}

fn build_output_stream_for_format<F, E>(
    device: &Device,
    config: &StreamConfig,
    format: SampleFormat,
    channels: usize,
    mut next_sample: F,
    err_fn: E,
) -> Result<Stream>
where
    F: FnMut() -> f32 + Send + 'static,
    E: FnMut(cpal::StreamError) + Send + 'static,
{
    let stream = match format {
        SampleFormat::F32 => device.build_output_stream(
            config,
            move |data: &mut [f32], _| {
                for frame in data.chunks_exact_mut(channels) {
                    frame.fill(next_sample());
                }
            },
            err_fn,
            None,
        )?,
        SampleFormat::I16 => device.build_output_stream(
            config,
            move |data: &mut [i16], _| {
                for frame in data.chunks_exact_mut(channels) {
                    let s = (next_sample().clamp(-1.0, 1.0) * 32767.0) as i16;
                    frame.fill(s);
                }
            },
            err_fn,
            None,
        )?,
        SampleFormat::U16 => device.build_output_stream(
            config,
            move |data: &mut [u16], _| {
                for frame in data.chunks_exact_mut(channels) {
                    let s = ((next_sample().clamp(-1.0, 1.0) * 32767.0) + 32768.0) as u16;
                    frame.fill(s);
                }
            },
            err_fn,
            None,
        )?,
        other => return Err(anyhow!("Unsupported output sample format: {other:?}")),
    };
    Ok(stream)
}
