use crate::dsp::VoiceEffect;
use crate::win_util::{HotkeySpec, MUTE_HOTKEY_ID};
use anyhow::{Context, Result};
use std::io::Cursor;
use tray_icon::menu::{
    CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu,
};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetSystemMetrics, MSG, PM_REMOVE, PeekMessageW, SM_CXSMICON, SM_CYSMICON,
    TranslateMessage, WM_HOTKEY,
};

const ICON_IDLE_PNG: &[u8] = include_bytes!("../assets/mic_idle.png");
const ICON_SPEAKING_PNG: &[u8] = include_bytes!("../assets/mic_speaking.png");
const ICON_MUTED_PNG: &[u8] = include_bytes!("../assets/mic_muted.png");

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TrayState {
    Idle,
    Speaking,
    Muted,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DspMode {
    Normal,
    Strict,
    PureRnnoise,
    Bypass,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum QuickPreset {
    DiscordBalanced,
    StudioWarm,
    NoisyRoomStrict,
}

#[derive(Clone, PartialEq)]
pub enum TrayAction {
    ApplyPreset(QuickPreset),
    SetMode(DspMode),
    SetGain(f32),
    ToggleCompressor,
    ToggleRadioEq,
    ToggleDeEsser,
    SetVoiceEffect(VoiceEffect),
    ToggleMonitor,
    SetHotkey(HotkeySpec),
    CaptureCustomHotkey,
    ToggleAutostart,
    ToggleConsole,
    ToggleMute,
    Quit,
}

pub struct TrayInitState {
    pub mode: DspMode,
    pub gain_db: f32,
    pub compressor: bool,
    pub radio_eq: bool,
    pub deesser: bool,
    pub voice_effect: VoiceEffect,
    pub hotkey: HotkeySpec,
    pub autostart: bool,
    pub console_hidden: bool,
}

pub struct TrayController {
    tray: TrayIcon,
    icon_idle: Icon,
    icon_speaking: Icon,
    icon_muted: Icon,
    current_state: TrayState,
    preset_items: Vec<(QuickPreset, MenuItem)>,
    mode_items: Vec<(DspMode, CheckMenuItem)>,
    gain_items: Vec<(f32, CheckMenuItem)>,
    compressor_item: CheckMenuItem,
    radio_eq_item: CheckMenuItem,
    deesser_item: CheckMenuItem,
    effect_items: Vec<(VoiceEffect, CheckMenuItem)>,
    monitor_item: CheckMenuItem,
    hotkey_items: Vec<(HotkeySpec, CheckMenuItem)>,
    custom_hotkey_item: CheckMenuItem,
    autostart_item: CheckMenuItem,
    hide_console_item: CheckMenuItem,
    mute_item: CheckMenuItem,
    quit_id: MenuId,
    mute_id: MenuId,
}

impl TrayController {
    pub fn new(init: TrayInitState) -> Result<Self> {
        let icon_idle = load_png_icon(ICON_IDLE_PNG)?;
        let icon_speaking = load_png_icon(ICON_SPEAKING_PNG)?;
        let icon_muted = load_png_icon(ICON_MUTED_PNG)?;

        let menu = Menu::new();

        // 1. Mute & Monitor toggles at the top for fastest access
        let mute_item = CheckMenuItem::new("Mute Microphone", true, false, None);
        let mute_id = mute_item.id().clone();
        let monitor_item = CheckMenuItem::new("Listen to Myself (Monitor)", true, false, None);
        menu.append(&mute_item)?;
        menu.append(&monitor_item)?;
        menu.append(&PredefinedMenuItem::separator())?;

        // 2. Quick Presets submenu (3 clean, universal profiles)
        let preset_submenu = Submenu::new("Quick Presets", true);
        let preset_defs = [
            (QuickPreset::DiscordBalanced, "Discord Balanced (Normal, +6 dB)"),
            (QuickPreset::StudioWarm, "Studio / Warm Voice (Radio EQ, +6 dB)"),
            (QuickPreset::NoisyRoomStrict, "Noisy Room (Strict -32 dB, +8 dB)"),
        ];
        let mut preset_items = Vec::new();
        for (p, label) in preset_defs {
            let item = MenuItem::new(label, true, None);
            preset_submenu.append(&item)?;
            preset_items.push((p, item));
        }
        menu.append(&preset_submenu)?;

        // 3. Noise removal mode submenu
        let mode_submenu = Submenu::new("Noise Removal Mode", true);
        let mode_defs = [
            (DspMode::Normal, "Normal (RNNoise, -45 dB gate)"),
            (DspMode::Strict, "Strict / No Whisper (-32 dB gate)"),
            (DspMode::PureRnnoise, "Pure RNNoise (no dB gate)"),
            (DspMode::Bypass, "Bypass (raw microphone)"),
        ];
        let mut mode_items = Vec::new();
        for (m, label) in mode_defs {
            let item = CheckMenuItem::new(label, true, init.mode == m, None);
            mode_submenu.append(&item)?;
            mode_items.push((m, item));
        }
        menu.append(&mode_submenu)?;

        // 3. Gain submenu
        let gain_submenu = Submenu::new("Output Gain", true);
        let gain_presets = [0.0_f32, 6.0, 10.0, 14.0];
        let mut gain_items = Vec::new();
        for g in gain_presets {
            let label = if g == 0.0 {
                "0 dB (unity)".to_string()
            } else {
                format!("+{g:.0} dB")
            };
            let item = CheckMenuItem::new(label, true, (init.gain_db - g).abs() < 0.5, None);
            gain_submenu.append(&item)?;
            gain_items.push((g, item));
        }
        menu.append(&gain_submenu)?;

        // 4. Voice enhancement toggles
        let compressor_item =
            CheckMenuItem::new("Voice Compressor (Auto-Leveler)", true, init.compressor, None);
        let radio_eq_item =
            CheckMenuItem::new("Radio / Warm Voice EQ", true, init.radio_eq, None);
        let deesser_item =
            CheckMenuItem::new("De-Esser (Smooth S / SH)", true, init.deesser, None);
        menu.append(&compressor_item)?;
        menu.append(&radio_eq_item)?;
        menu.append(&deesser_item)?;

        // 5. Voice Changer submenu
        let effect_submenu = Submenu::new("Voice Changer", true);
        let effect_defs = [
            (VoiceEffect::None, "Off (normal voice)"),
            (VoiceEffect::Demon, "Demon (very low)"),
            (VoiceEffect::DarkLord, "Dark Lord (deep resonant)"),
            (VoiceEffect::Deep, "Deep / Giant (low)"),
            (VoiceEffect::Helium, "Helium (high)"),
            (VoiceEffect::Chipmunk, "Chipmunk (very high)"),
            (VoiceEffect::Robot, "Robot"),
            (VoiceEffect::WalkieTalkie, "Walkie-Talkie / Radio"),
        ];
        let mut effect_items = Vec::new();
        for (eff, label) in effect_defs {
            let item = CheckMenuItem::new(label, true, init.voice_effect == eff, None);
            effect_submenu.append(&item)?;
            effect_items.push((eff, item));
        }
        menu.append(&effect_submenu)?;
        menu.append(&PredefinedMenuItem::separator())?;

        // 6. Mute Hotkey submenu (presets + interactive custom key capture)
        let hotkey_submenu = Submenu::new("Mute Hotkey", true);
        let presets = HotkeySpec::presets();
        let is_preset = presets.iter().any(|p| p == &init.hotkey);
        let mut hotkey_items = Vec::new();
        for hk in presets {
            let item = CheckMenuItem::new(hk.format_label(), true, init.hotkey == hk, None);
            hotkey_submenu.append(&item)?;
            hotkey_items.push((hk, item));
        }
        hotkey_submenu.append(&PredefinedMenuItem::separator())?;
        let custom_label = if !is_preset && !init.hotkey.is_disabled() {
            format!("Custom ({}) - change...", init.hotkey.format_label())
        } else {
            "Set Custom Hotkey (press key)...".to_string()
        };
        let custom_hotkey_item = CheckMenuItem::new(custom_label, true, !is_preset, None);
        hotkey_submenu.append(&custom_hotkey_item)?;
        menu.append(&hotkey_submenu)?;

        // 7. Autostart & Hide console
        let autostart_item =
            CheckMenuItem::new("Start with Windows", true, init.autostart, None);
        let hide_console_item =
            CheckMenuItem::new("Hide Terminal Window", true, init.console_hidden, None);
        menu.append(&autostart_item)?;
        menu.append(&hide_console_item)?;
        menu.append(&PredefinedMenuItem::separator())?;

        // 8. Quit
        let quit_item = MenuItem::new("Quit", true, None);
        let quit_id = quit_item.id().clone();
        menu.append(&quit_item)?;

        let tray = TrayIconBuilder::new()
            .with_tooltip("Noise Remover - Idle")
            .with_icon(icon_idle.clone())
            .with_menu(Box::new(menu))
            .build()
            .context("Failed to create system tray icon")?;

        Ok(Self {
            tray,
            icon_idle,
            icon_speaking,
            icon_muted,
            current_state: TrayState::Idle,
            preset_items,
            mode_items,
            gain_items,
            compressor_item,
            radio_eq_item,
            deesser_item,
            effect_items,
            monitor_item,
            hotkey_items,
            custom_hotkey_item,
            autostart_item,
            hide_console_item,
            mute_item,
            quit_id,
            mute_id,
        })
    }

    pub fn set_state(&mut self, state: TrayState) {
        if self.current_state == state {
            return;
        }
        self.current_state = state;
        match state {
            TrayState::Idle => {
                let _ = self.tray.set_icon(Some(self.icon_idle.clone()));
                let _ = self.tray.set_tooltip(Some("Noise Remover - Idle"));
                self.mute_item.set_checked(false);
            }
            TrayState::Speaking => {
                let _ = self.tray.set_icon(Some(self.icon_speaking.clone()));
                let _ = self.tray.set_tooltip(Some("Noise Remover - Speaking"));
                self.mute_item.set_checked(false);
            }
            TrayState::Muted => {
                let _ = self.tray.set_icon(Some(self.icon_muted.clone()));
                let _ = self.tray.set_tooltip(Some("Noise Remover - Muted"));
                self.mute_item.set_checked(true);
            }
        }
    }

    pub fn set_checked_mute(&self, muted: bool) {
        self.mute_item.set_checked(muted);
    }

    pub fn set_checked_mode(&self, mode: DspMode) {
        for (m, item) in &self.mode_items {
            item.set_checked(*m == mode);
        }
    }

    pub fn set_checked_gain(&self, gain_db: f32) {
        for (g, item) in &self.gain_items {
            item.set_checked((gain_db - *g).abs() < 0.5);
        }
    }

    pub fn set_checked_compressor(&self, enabled: bool) {
        self.compressor_item.set_checked(enabled);
    }

    pub fn set_checked_radio_eq(&self, enabled: bool) {
        self.radio_eq_item.set_checked(enabled);
    }

    pub fn set_checked_deesser(&self, enabled: bool) {
        self.deesser_item.set_checked(enabled);
    }

    pub fn set_checked_monitor(&self, enabled: bool) {
        self.monitor_item.set_checked(enabled);
    }

    pub fn set_checked_effect(&self, effect: VoiceEffect) {
        for (e, item) in &self.effect_items {
            item.set_checked(*e == effect);
        }
    }

    pub fn set_checked_hotkey(&self, hk: &HotkeySpec) {
        let mut matched_preset = false;
        for (preset, item) in &self.hotkey_items {
            let m = preset == hk;
            item.set_checked(m);
            if m {
                matched_preset = true;
            }
        }
        if !matched_preset && !hk.is_disabled() {
            self.custom_hotkey_item
                .set_text(format!("Custom ({}) - change...", hk.format_label()));
            self.custom_hotkey_item.set_checked(true);
        } else {
            self.custom_hotkey_item
                .set_text("Set Custom Hotkey (press key)...");
            self.custom_hotkey_item.set_checked(false);
        }
    }

    pub fn set_checked_autostart(&self, enabled: bool) {
        self.autostart_item.set_checked(enabled);
    }

    pub fn set_checked_console_hidden(&self, hidden: bool) {
        self.hide_console_item.set_checked(hidden);
    }

    /// Pump pending Win32 messages (including global WM_HOTKEY) and collect all tray menu events.
    pub fn poll(&self) -> Vec<TrayAction> {
        let mut actions = Vec::new();

        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                if msg.message == WM_HOTKEY && msg.wParam == MUTE_HOTKEY_ID as usize {
                    actions.push(TrayAction::ToggleMute);
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        while let Ok(event) = MenuEvent::receiver().try_recv() {
            let id = event.id;
            if id == self.quit_id {
                actions.push(TrayAction::Quit);
            } else if id == self.mute_id {
                actions.push(TrayAction::ToggleMute);
            } else if id == *self.compressor_item.id() {
                actions.push(TrayAction::ToggleCompressor);
            } else if id == *self.radio_eq_item.id() {
                actions.push(TrayAction::ToggleRadioEq);
            } else if id == *self.deesser_item.id() {
                actions.push(TrayAction::ToggleDeEsser);
            } else if id == *self.monitor_item.id() {
                actions.push(TrayAction::ToggleMonitor);
            } else if id == *self.autostart_item.id() {
                actions.push(TrayAction::ToggleAutostart);
            } else if id == *self.hide_console_item.id() {
                actions.push(TrayAction::ToggleConsole);
            } else if id == *self.custom_hotkey_item.id() {
                actions.push(TrayAction::CaptureCustomHotkey);
            } else if let Some((p, _)) = self.preset_items.iter().find(|(_, it)| *it.id() == id) {
                actions.push(TrayAction::ApplyPreset(*p));
            } else if let Some((m, _)) = self.mode_items.iter().find(|(_, it)| *it.id() == id) {
                actions.push(TrayAction::SetMode(*m));
            } else if let Some((g, _)) = self.gain_items.iter().find(|(_, it)| *it.id() == id) {
                actions.push(TrayAction::SetGain(*g));
            } else if let Some((e, _)) = self.effect_items.iter().find(|(_, it)| *it.id() == id) {
                actions.push(TrayAction::SetVoiceEffect(*e));
            } else if let Some((hk, _)) = self.hotkey_items.iter().find(|(_, it)| *it.id() == id) {
                actions.push(TrayAction::SetHotkey(hk.clone()));
            }
        }

        actions
    }
}

fn load_png_icon(bytes: &[u8]) -> Result<Icon> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA);
    let mut reader = decoder.read_info().context("Failed to read PNG header")?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).context("Failed to decode PNG")?;
    let raw = &buf[..info.buffer_size()];

    let rgba = match info.color_type {
        png::ColorType::Rgba => raw.to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for px in raw.chunks_exact(3) {
                out.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for px in raw.chunks_exact(2) {
                out.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for &g in raw {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        other => anyhow::bail!("Unsupported PNG color format: {other:?}"),
    };

    let target_w = unsafe { GetSystemMetrics(SM_CXSMICON) }.clamp(16, 64) as u32;
    let target_h = unsafe { GetSystemMetrics(SM_CYSMICON) }.clamp(16, 64) as u32;
    let resized = resize_rgba_area(&rgba, info.width, info.height, target_w, target_h);

    Icon::from_rgba(resized, target_w, target_h).context("Failed to create tray icon from PNG")
}

/// High-quality premultiplied-alpha area downsampler so Windows taskbar renders
/// the tray icon 1:1 at native DPI without nearest-neighbor pixelation.
fn resize_rgba_area(src: &[u8], src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> Vec<u8> {
    if src_w == dst_w && src_h == dst_h {
        return src.to_vec();
    }

    let mut dst = vec![0u8; (dst_w * dst_h * 4) as usize];
    let scale_x = src_w as f32 / dst_w as f32;
    let scale_y = src_h as f32 / dst_h as f32;

    for dy in 0..dst_h {
        let sy0 = dy as f32 * scale_y;
        let sy1 = (dy + 1) as f32 * scale_y;
        let iy0 = sy0.floor() as u32;
        let iy1 = (sy1.ceil() as u32).min(src_h);

        for dx in 0..dst_w {
            let sx0 = dx as f32 * scale_x;
            let sx1 = (dx + 1) as f32 * scale_x;
            let ix0 = sx0.floor() as u32;
            let ix1 = (sx1.ceil() as u32).min(src_w);

            let mut acc_r = 0.0_f32;
            let mut acc_g = 0.0_f32;
            let mut acc_b = 0.0_f32;
            let mut acc_a = 0.0_f32;
            let mut total_w = 0.0_f32;

            for sy in iy0..iy1 {
                let wy = ((sy + 1) as f32).min(sy1) - (sy as f32).max(sy0);
                if wy <= 0.0 {
                    continue;
                }
                for sx in ix0..ix1 {
                    let wx = ((sx + 1) as f32).min(sx1) - (sx as f32).max(sx0);
                    if wx <= 0.0 {
                        continue;
                    }
                    let w = wx * wy;
                    let idx = ((sy * src_w + sx) * 4) as usize;
                    let a = src[idx + 3] as f32 / 255.0;
                    acc_r += (src[idx] as f32) * a * w;
                    acc_g += (src[idx + 1] as f32) * a * w;
                    acc_b += (src[idx + 2] as f32) * a * w;
                    acc_a += a * w;
                    total_w += w;
                }
            }

            let out_idx = ((dy * dst_w + dx) * 4) as usize;
            if total_w > 0.0 && acc_a > 1e-6 {
                let out_a = (acc_a / total_w).clamp(0.0, 1.0);
                dst[out_idx] = (acc_r / acc_a).round().clamp(0.0, 255.0) as u8;
                dst[out_idx + 1] = (acc_g / acc_a).round().clamp(0.0, 255.0) as u8;
                dst[out_idx + 2] = (acc_b / acc_a).round().clamp(0.0, 255.0) as u8;
                dst[out_idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }

    dst
}
