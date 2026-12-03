mod audio;
mod config;
mod dsp;
mod tray;
mod vbcable;
mod win_mute;
mod win_util;

use anyhow::{Result, anyhow, bail};
use audio::{
    DeviceInfo, LiveControls, has_virtual_mic_cable, is_vb_cable_input, is_virtual_cable_name,
    list_input_devices, list_output_devices, start_pipeline,
};
use clap::Parser;
use config::AppConfig;
use dsp::{DspConfig, VoiceEffect};
use std::io::{self, Write};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration, Instant};
use tray::{DspMode, QuickPreset, TrayAction, TrayController, TrayInitState, TrayState};
use win_mute::SystemMicMute;
use win_util::{
    HotkeySpec, SingleInstanceGuard, capture_custom_hotkey, is_autostart_enabled, play_mute_beep,
    register_mute_hotkey, set_autostart, set_console_visible, unregister_mute_hotkey,
};

#[derive(Parser, Debug)]
#[command(
    name = "noise-remover",
    about = "Ultra-lightweight real-time microphone noise remover & voice enhancer (RNNoise)",
    version
)]
struct Args {
    /// List available microphones and output devices
    #[arg(short, long)]
    list: bool,

    /// Start automatically with saved settings and hide window to system tray
    #[arg(long)]
    auto: bool,

    /// Download and install free VB-Cable virtual audio driver
    #[arg(long)]
    install_vbcable: bool,

    /// Custom global mute hotkey (e.g. "Ctrl+Shift+M", "F8", "Alt+Q", "Disabled")
    #[arg(long)]
    hotkey: Option<String>,

    /// Input microphone (device index or partial name)
    #[arg(short, long)]
    input: Option<String>,

    /// Output device, e.g. "CABLE Input" for Discord (index or partial name)
    #[arg(short, long)]
    output: Option<String>,

    /// Output voice gain in dB (e.g. 6 or 10; prompts interactively if omitted)
    #[arg(short, long, allow_hyphen_values = true)]
    gain: Option<f32>,

    /// Noise gate threshold in dBFS (e.g. -40 mutes quiet speech below -40 dB; -100 disables)
    #[arg(long, allow_hyphen_values = true)]
    gate: Option<f32>,

    /// VAD speech probability threshold (0.0 = off, 0.35 = recommended, max 0.95)
    #[arg(short, long, default_value_t = 0.35)]
    vad: f32,

    /// High-pass filter cutoff in Hz to remove desk rumble / hum (0 = off)
    #[arg(long, default_value_t = 80.0)]
    highpass: f32,

    /// Bypass noise suppression (useful for A/B testing raw mic vs processed)
    #[arg(long)]
    bypass: bool,
}

fn main() -> Result<()> {
    let args = Args::parse();

    if args.install_vbcable {
        vbcable::install_vbcable()?;
        return Ok(());
    }

    let mut inputs = list_input_devices()?;
    let mut outputs = list_output_devices()?;

    if args.list {
        print_devices(&inputs, &outputs);
        return Ok(());
    }

    let _instance_guard = match SingleInstanceGuard::acquire() {
        Some(g) => g,
        None => {
            bail!(
                "Noise Remover is already running (check your system tray). Close the existing instance first to avoid double audio."
            );
        }
    };

    if inputs.is_empty() {
        bail!("No input microphone devices found.");
    }
    if outputs.is_empty() {
        bail!("No output audio devices found.");
    }

    println!();
    println!("  Noise Remover v{}", env!("CARGO_PKG_VERSION"));
    println!("  ----------------------------------------");

    // Check BOTH playback + recording endpoints to accurately detect a working virtual mic cable
    if !args.auto && args.output.is_none() && !has_virtual_mic_cable(&inputs, &outputs) {
        match vbcable::offer_vbcable_install() {
            Ok(true) => {
                inputs = list_input_devices()?;
                outputs = list_output_devices()?;
                if has_virtual_mic_cable(&inputs, &outputs) {
                    println!("  [OK] Virtual audio cable detected!");
                } else {
                    println!("  [Info] If CABLE Input/Output does not appear yet, restart Windows to finish driver setup.");
                }
            }
            Ok(false) => {}
            Err(e) => {
                eprintln!("  [Warning] {e}");
            }
        }
    }

    let mut saved_cfg = AppConfig::load();

    let input_dev = match &args.input {
        Some(query) => find_device(&inputs, query, "microphone")?,
        None if args.auto => pick_auto_input(&inputs, saved_cfg.input_name.as_deref()),
        None => prompt_input_device(&inputs, saved_cfg.input_name.as_deref())?,
    };

    let output_dev = match &args.output {
        Some(query) => find_device(&outputs, query, "output device")?,
        None if args.auto => pick_auto_output(&outputs, saved_cfg.output_name.as_deref()),
        None => prompt_output_device(&outputs, saved_cfg.output_name.as_deref())?,
    };

    let default_gain = saved_cfg.gain_db.unwrap_or(6.0);
    let gain_db = match args.gain {
        Some(v) => v,
        None if args.auto => default_gain,
        None => prompt_f32(
            "\n  Output gain in dB (0 = unity, 6 = louder, 12 = very loud)",
            default_gain,
            -24.0,
            24.0,
        )?,
    };

    let default_gate = saved_cfg.gate_db.unwrap_or(-45.0);
    let gate_db = match args.gate {
        Some(v) => v,
        None if args.auto => default_gate,
        None => prompt_f32(
            "  Noise gate threshold in dB (-45 = light, -32 = strict, -100 = off)",
            default_gate,
            -100.0,
            0.0,
        )?,
    };

    let compressor_enabled = saved_cfg.compressor.unwrap_or(true);
    let radio_eq_enabled = saved_cfg.radio_eq.unwrap_or(false);
    let deesser_enabled = saved_cfg.deesser.unwrap_or(true);
    let mut active_hotkey = args
        .hotkey
        .as_deref()
        .and_then(HotkeySpec::parse)
        .or_else(|| saved_cfg.mute_hotkey.as_deref().and_then(HotkeySpec::parse))
        .unwrap_or_else(HotkeySpec::default_mute);

    let input_name = input_dev.name.clone();
    let output_name = output_dev.name.clone();

    // Save choices for next launch
    saved_cfg.input_name = Some(input_name.clone());
    saved_cfg.output_name = Some(output_name.clone());
    saved_cfg.gain_db = Some(gain_db);
    saved_cfg.gate_db = Some(gate_db);
    saved_cfg.compressor = Some(compressor_enabled);
    saved_cfg.radio_eq = Some(radio_eq_enabled);
    saved_cfg.deesser = Some(deesser_enabled);
    saved_cfg.mute_hotkey = Some(active_hotkey.format_label());
    saved_cfg.save();

    let dsp_config = DspConfig {
        gain_db: gain_db.clamp(-24.0, 24.0),
        vad_threshold: args.vad.clamp(0.0, 0.95),
        gate_db: gate_db.clamp(-100.0, 0.0),
        highpass_hz: args.highpass.clamp(0.0, 300.0),
        bypass: args.bypass,
        compressor: compressor_enabled,
        radio_eq: radio_eq_enabled,
        deesser: deesser_enabled,
        voice_effect: VoiceEffect::None,
    };

    let controls = Arc::new(LiveControls::new(dsp_config));
    let mut pipeline = start_pipeline(&input_dev.device, &output_dev.device, Arc::clone(&controls))?;

    // Register global mute hotkey (works in fullscreen games)
    let hotkey_ok = register_mute_hotkey(&active_hotkey);

    let mut autostart_on = is_autostart_enabled();
    let mut console_hidden = args.auto;
    if console_hidden {
        set_console_visible(false);
    }

    let gate_label = if dsp_config.gate_db <= -99.0 {
        "OFF".to_string()
    } else {
        format!("{:.0} dB", dsp_config.gate_db)
    };

    println!();
    println!("  Active Session");
    println!("  ----------------------------------------");
    println!(
        "  Input    : {} ({} Hz, {} ch)",
        input_dev.name, pipeline.in_rate, pipeline.in_channels
    );
    println!(
        "  Output   : {} ({} Hz, {} ch)",
        output_dev.name, pipeline.out_rate, pipeline.out_channels
    );
    println!(
        "  DSP      : RNNoise={} | Gate={} | Comp={} | DeEss={} | EQ={} | Gain={:+.1} dB",
        if dsp_config.bypass { "OFF" } else { "ON" },
        gate_label,
        if dsp_config.compressor { "ON" } else { "OFF" },
        if dsp_config.deesser { "ON" } else { "OFF" },
        if dsp_config.radio_eq { "ON" } else { "OFF" },
        dsp_config.gain_db
    );
    println!(
        "  Hotkey   : {} {}",
        active_hotkey.format_label(),
        if hotkey_ok {
            "(global mute)"
        } else {
            "(in use by another app - change via tray menu)"
        }
    );
    if is_virtual_cable_name(&output_dev.name) {
        println!("  Discord  : Set Input Device to \"CABLE Output\" and turn Krisp OFF.");
    }

    let initial_mode = if dsp_config.bypass {
        DspMode::Bypass
    } else if dsp_config.gate_db <= -99.0 {
        DspMode::PureRnnoise
    } else if dsp_config.gate_db >= -36.0 {
        DspMode::Strict
    } else {
        DspMode::Normal
    };

    let mut tray = match TrayController::new(TrayInitState {
        mode: initial_mode,
        gain_db: dsp_config.gain_db,
        compressor: dsp_config.compressor,
        radio_eq: dsp_config.radio_eq,
        deesser: dsp_config.deesser,
        voice_effect: VoiceEffect::None,
        hotkey: active_hotkey.clone(),
        autostart: autostart_on,
        console_hidden,
    }) {
        Ok(t) => Some(t),
        Err(e) => {
            eprintln!("  [Warning] Could not create system tray icon: {e}");
            None
        }
    };

    println!("  ----------------------------------------");
    println!("  Running in tray. Right-click tray icon for modes, gain, EQ, voice changer & settings.");
    println!();

    let mut sys_mute = SystemMicMute::new();
    let mut last_reconnect_try = Instant::now() - Duration::from_secs(10);
    let mut stdout = io::stdout();
    'main_loop: loop {
        // Automatic stream recovery after USB mic replug or Windows sleep/wake
        if pipeline.needs_reconnect.load(Ordering::Relaxed)
            && last_reconnect_try.elapsed() >= Duration::from_secs(2)
        {
            last_reconnect_try = Instant::now();
            if !console_hidden {
                println!("\n  [Audio] Device disconnected or changed - reconnecting...");
            }
            if let (Ok(new_ins), Ok(new_outs)) = (list_input_devices(), list_output_devices()) {
                if !new_ins.is_empty() && !new_outs.is_empty() {
                    let in_d = pick_auto_input(&new_ins, Some(&input_name));
                    let out_d = pick_auto_output(&new_outs, Some(&output_name));
                    if let Ok(new_pipe) =
                        start_pipeline(&in_d.device, &out_d.device, Arc::clone(&controls))
                    {
                        pipeline = new_pipe;
                        if !console_hidden {
                            println!("  [Audio] Reconnected: {} -> {}", in_d.name, out_d.name);
                        }
                    }
                }
            }
        }

        if let Some(ref mut t) = tray {
            for action in t.poll() {
                match action {
                    TrayAction::Quit => {
                        println!("\n  Shutting down...");
                        break 'main_loop;
                    }
                    TrayAction::ToggleMute => {
                        let muted = controls.toggle_mute();
                        sys_mute.set_muted(muted);
                        play_mute_beep(muted);
                        t.set_checked_mute(muted);
                    }
                    TrayAction::ToggleMonitor => {
                        let mon = controls.toggle_monitor();
                        t.set_checked_monitor(mon);
                    }
                    TrayAction::ApplyPreset(preset) => {
                        let (mode, gate, vad, bypass, comp, eq, deess, gain) = match preset {
                            QuickPreset::DiscordBalanced => {
                                (DspMode::Normal, -45.0, 0.35, false, true, false, true, 6.0)
                            }
                            QuickPreset::StudioWarm => {
                                (DspMode::Normal, -45.0, 0.35, false, true, true, true, 6.0)
                            }
                            QuickPreset::NoisyRoomStrict => {
                                (DspMode::Strict, -32.0, 0.45, false, true, false, true, 8.0)
                            }
                        };
                        controls.set_mode(gate, vad, bypass);
                        controls.set_compressor(comp);
                        controls.set_radio_eq(eq);
                        controls.set_deesser(deess);
                        controls.set_gain_db(gain);

                        saved_cfg.gate_db = Some(gate);
                        saved_cfg.compressor = Some(comp);
                        saved_cfg.radio_eq = Some(eq);
                        saved_cfg.deesser = Some(deess);
                        saved_cfg.gain_db = Some(gain);
                        saved_cfg.save();

                        t.set_checked_mode(mode);
                        t.set_checked_compressor(comp);
                        t.set_checked_radio_eq(eq);
                        t.set_checked_deesser(deess);
                        t.set_checked_gain(gain);
                    }
                    TrayAction::SetMode(mode) => {
                        match mode {
                            DspMode::Normal => {
                                controls.set_mode(-45.0, 0.35, false);
                                saved_cfg.gate_db = Some(-45.0);
                            }
                            DspMode::Strict => {
                                controls.set_mode(-32.0, 0.45, false);
                                saved_cfg.gate_db = Some(-32.0);
                            }
                            DspMode::PureRnnoise => {
                                controls.set_mode(-100.0, 0.35, false);
                                saved_cfg.gate_db = Some(-100.0);
                            }
                            DspMode::Bypass => {
                                controls.set_mode(-100.0, 0.0, true);
                            }
                        }
                        saved_cfg.save();
                        t.set_checked_mode(mode);
                    }
                    TrayAction::SetGain(g) => {
                        controls.set_gain_db(g);
                        saved_cfg.gain_db = Some(g);
                        saved_cfg.save();
                        t.set_checked_gain(g);
                    }
                    TrayAction::ToggleCompressor => {
                        let next = controls.toggle_compressor();
                        saved_cfg.compressor = Some(next);
                        saved_cfg.save();
                        t.set_checked_compressor(next);
                    }
                    TrayAction::ToggleRadioEq => {
                        let next = controls.toggle_radio_eq();
                        saved_cfg.radio_eq = Some(next);
                        saved_cfg.save();
                        t.set_checked_radio_eq(next);
                    }
                    TrayAction::ToggleDeEsser => {
                        let next = controls.toggle_deesser();
                        saved_cfg.deesser = Some(next);
                        saved_cfg.save();
                        t.set_checked_deesser(next);
                    }
                    TrayAction::SetVoiceEffect(eff) => {
                        controls.set_voice_effect(eff);
                        t.set_checked_effect(eff);
                    }
                    TrayAction::SetHotkey(hk) => {
                        active_hotkey = hk;
                        let _ = register_mute_hotkey(&active_hotkey);
                        saved_cfg.mute_hotkey = Some(active_hotkey.format_label());
                        saved_cfg.save();
                        t.set_checked_hotkey(&active_hotkey);
                    }
                    TrayAction::CaptureCustomHotkey => {
                        let was_hidden = console_hidden;
                        if was_hidden {
                            set_console_visible(true);
                        }
                        println!("\n  >>> Press any key or combo for mute (e.g. Ctrl+Shift+M, F8, Alt+Q) or Esc to cancel...");
                        if let Some(new_hk) = capture_custom_hotkey() {
                            if register_mute_hotkey(&new_hk) {
                                println!(
                                    "  [OK] Custom mute hotkey set to: {}",
                                    new_hk.format_label()
                                );
                                active_hotkey = new_hk;
                                saved_cfg.mute_hotkey = Some(active_hotkey.format_label());
                                saved_cfg.save();
                            } else {
                                println!(
                                    "  [!] Hotkey {} is already in use. Restoring previous.",
                                    new_hk.format_label()
                                );
                                let _ = register_mute_hotkey(&active_hotkey);
                            }
                        } else {
                            println!(
                                "  [Cancelled] Keeping hotkey: {}",
                                active_hotkey.format_label()
                            );
                            let _ = register_mute_hotkey(&active_hotkey);
                        }
                        t.set_checked_hotkey(&active_hotkey);
                        if was_hidden {
                            set_console_visible(false);
                        }
                    }
                    TrayAction::ToggleAutostart => {
                        let next = !autostart_on;
                        if set_autostart(next) {
                            autostart_on = next;
                        }
                        t.set_checked_autostart(autostart_on);
                    }
                    TrayAction::ToggleConsole => {
                        console_hidden = !console_hidden;
                        set_console_visible(!console_hidden);
                        t.set_checked_console_hidden(console_hidden);
                    }
                }
            }
        }

        let is_muted = controls.is_muted();
        let active_cfg = controls.snapshot();
        let (vad, in_peak, out_peak, level_db, gate_open) = pipeline.stats.snapshot();

        let (state_label, tray_state) = if is_muted {
            ("MUTED ", TrayState::Muted)
        } else if active_cfg.bypass {
            (
                "BYPASS",
                if out_peak > 0.02 {
                    TrayState::Speaking
                } else {
                    TrayState::Idle
                },
            )
        } else if gate_open {
            ("SPEAK ", TrayState::Speaking)
        } else {
            ("IDLE  ", TrayState::Idle)
        };

        if let Some(ref mut t) = tray {
            t.set_state(tray_state);
        }

        if !console_hidden {
            let in_bar = level_bar(in_peak, 12);
            let out_bar = level_bar(out_peak, 12);
            print!(
                "\r  [{}] {:4.0} dB  IN:[{}] OUT:[{}]  VAD:{:3.0}%  Gain:{:+.0} dB   ",
                state_label,
                level_db,
                in_bar,
                out_bar,
                vad * 100.0,
                active_cfg.gain_db
            );
            let _ = stdout.flush();
        }
        thread::sleep(Duration::from_millis(50));
    }

    unregister_mute_hotkey();
    Ok(())
}

fn pick_auto_input<'a>(inputs: &'a [DeviceInfo], saved_name: Option<&str>) -> &'a DeviceInfo {
    let idx = saved_name
        .and_then(|name| inputs.iter().position(|d| d.name == name))
        .or_else(|| inputs.iter().position(|d| d.is_default))
        .unwrap_or(0);
    &inputs[idx]
}

fn pick_auto_output<'a>(outputs: &'a [DeviceInfo], saved_name: Option<&str>) -> &'a DeviceInfo {
    let idx = saved_name
        .and_then(|name| outputs.iter().position(|d| d.name == name))
        .or_else(|| outputs.iter().position(|d| is_vb_cable_input(&d.name)))
        .or_else(|| outputs.iter().position(|d| is_virtual_cable_name(&d.name)))
        .or_else(|| outputs.iter().position(|d| d.is_default))
        .unwrap_or(0);
    &outputs[idx]
}

fn print_devices(inputs: &[DeviceInfo], outputs: &[DeviceInfo]) {
    println!("Input Microphones:");
    for d in inputs {
        let tag = if d.is_default { " [default]" } else { "" };
        println!("  [{}] {}{}", d.index, d.name, tag);
    }
    println!();
    println!("Output Devices (select CABLE Input for Discord):");
    for d in outputs {
        let mut tags = String::new();
        if is_vb_cable_input(&d.name) {
            tags.push_str(" [RECOMMENDED FOR DISCORD]");
        } else if is_virtual_cable_name(&d.name) {
            tags.push_str(" [virtual]");
        }
        if d.is_default {
            tags.push_str(" [default]");
        }
        println!("  [{}] {}{}", d.index, d.name, tags);
    }
}

fn find_device<'a>(list: &'a [DeviceInfo], query: &str, kind: &str) -> Result<&'a DeviceInfo> {
    if let Ok(idx) = query.trim().parse::<usize>() {
        return list
            .get(idx)
            .ok_or_else(|| anyhow!("Invalid {kind} index: {idx}"));
    }
    let q = query.to_lowercase();
    list.iter()
        .find(|d| d.name.to_lowercase().contains(&q))
        .ok_or_else(|| anyhow!("No {kind} matching \"{query}\" found"))
}

fn prompt_input_device<'a>(
    inputs: &'a [DeviceInfo],
    saved_name: Option<&str>,
) -> Result<&'a DeviceInfo> {
    let saved_idx = saved_name.and_then(|name| inputs.iter().position(|d| d.name == name));
    let default_idx = saved_idx
        .or_else(|| inputs.iter().position(|d| d.is_default))
        .unwrap_or(0);

    println!("\n  Select Microphone (Input):");
    for d in inputs {
        let mut tag = String::new();
        if saved_idx == Some(d.index) {
            tag.push_str(" [last used]");
        } else if d.is_default {
            tag.push_str(" [default]");
        }
        println!("    [{}] {}{}", d.index, d.name, tag);
    }
    prompt_choice(inputs, default_idx)
}

fn prompt_output_device<'a>(
    outputs: &'a [DeviceInfo],
    saved_name: Option<&str>,
) -> Result<&'a DeviceInfo> {
    let saved_idx = saved_name.and_then(|name| outputs.iter().position(|d| d.name == name));
    let vb_cable_idx = outputs.iter().position(|d| is_vb_cable_input(&d.name));
    let virtual_idx =
        vb_cable_idx.or_else(|| outputs.iter().position(|d| is_virtual_cable_name(&d.name)));
    let default_idx = saved_idx
        .or(virtual_idx)
        .or_else(|| outputs.iter().position(|d| d.is_default))
        .unwrap_or(0);

    println!("\n  Select Virtual Cable (Output):");
    for d in outputs {
        let mut tag = String::new();
        if saved_idx == Some(d.index) {
            tag.push_str(" <-- [last used]");
        } else if is_vb_cable_input(&d.name) {
            tag.push_str(" <-- [RECOMMENDED -> select CABLE Output in Discord]");
        } else if is_virtual_cable_name(&d.name) {
            tag.push_str(" [virtual]");
        } else if d.is_default {
            tag.push_str(" [speakers/headphones - monitor only]");
        }
        println!("    [{}] {}{}", d.index, d.name, tag);
    }
    if virtual_idx.is_none() {
        println!("    (No VB-Cable found. You can test on headphones, or run with --install-vbcable)");
    }
    prompt_choice(outputs, default_idx)
}

fn prompt_choice(list: &[DeviceInfo], default_idx: usize) -> Result<&DeviceInfo> {
    print!("  Choice [Enter = {}]: ", default_idx);
    io::stdout().flush()?;

    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Ok(&list[default_idx]);
    }
    let idx: usize = trimmed
        .parse()
        .map_err(|_| anyhow!("Please enter a valid device number."))?;
    list.get(idx)
        .ok_or_else(|| anyhow!("Device index out of range: {idx}"))
}

fn prompt_f32(label: &str, default_val: f32, min: f32, max: f32) -> Result<f32> {
    print!("{label} [Enter = {default_val}]: ");
    io::stdout().flush()?;

    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    let trimmed = line.trim().replace(',', ".");
    if trimmed.is_empty() {
        return Ok(default_val);
    }
    let val: f32 = trimmed
        .parse()
        .map_err(|_| anyhow!("Please enter a valid number (e.g. {default_val})."))?;
    Ok(val.clamp(min, max))
}

fn level_bar(peak: f32, width: usize) -> String {
    let norm = (peak.clamp(0.0, 1.0).powf(0.45) * width as f32).round() as usize;
    let filled = norm.min(width);
    let mut s = String::with_capacity(width);
    for i in 0..width {
        s.push(if i < filled { '#' } else { '-' });
    }
    s
}
