use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows_sys::Win32::System::Console::GetConsoleWindow;
use windows_sys::Win32::System::Diagnostics::Debug::Beep;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey,
    UnregisterHotKey, VK_CONTROL, VK_DELETE, VK_END, VK_ESCAPE, VK_F1, VK_F2, VK_F3, VK_F4, VK_F5,
    VK_F6, VK_F7, VK_F8, VK_F9, VK_F10, VK_F11, VK_F12, VK_HOME, VK_INSERT, VK_LWIN, VK_MENU,
    VK_NEXT, VK_NUMPAD0, VK_NUMPAD1, VK_NUMPAD2, VK_NUMPAD3, VK_NUMPAD4, VK_NUMPAD5, VK_NUMPAD6,
    VK_NUMPAD7, VK_NUMPAD8, VK_NUMPAD9, VK_OEM_3, VK_PAUSE, VK_PRIOR, VK_RWIN, VK_SCROLL, VK_SHIFT,
    VK_SPACE, VK_TAB,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOW, ShowWindow};

pub const MUTE_HOTKEY_ID: i32 = 1;
const RUN_REG_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE_NAME: &str = "NoiseRemover";

/// Ensures only one instance of Noise Remover can run at a time,
/// preventing two instances from double-feeding the same virtual audio cable.
pub struct SingleInstanceGuard {
    handle: HANDLE,
}

impl SingleInstanceGuard {
    pub fn acquire() -> Option<Self> {
        let name: Vec<u16> = "Local\\NoiseRemoverSingleInstanceMutex\0"
            .encode_utf16()
            .collect();
        unsafe {
            let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
            if handle.is_null() {
                return None;
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(handle);
                return None;
            }
            Some(Self { handle })
        }
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.handle);
        }
    }
}

/// Arbitrary Windows global hotkey (modifiers + virtual key), or disabled (`vk == 0`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HotkeySpec {
    pub modifiers: u32,
    pub vk: u32,
}

impl HotkeySpec {
    pub fn disabled() -> Self {
        Self {
            modifiers: 0,
            vk: 0,
        }
    }

    pub fn is_disabled(&self) -> bool {
        self.vk == 0
    }

    pub fn default_mute() -> Self {
        Self {
            modifiers: MOD_CONTROL | MOD_ALT,
            vk: b'M' as u32,
        }
    }

    pub fn presets() -> Vec<HotkeySpec> {
        vec![
            Self::default_mute(),
            Self {
                modifiers: 0,
                vk: VK_F9 as u32,
            },
            Self::disabled(),
        ]
    }

    pub fn format_label(&self) -> String {
        if self.is_disabled() {
            return "Disabled".to_string();
        }
        let mut parts = Vec::new();
        if self.modifiers & MOD_CONTROL != 0 {
            parts.push("Ctrl");
        }
        if self.modifiers & MOD_ALT != 0 {
            parts.push("Alt");
        }
        if self.modifiers & MOD_SHIFT != 0 {
            parts.push("Shift");
        }
        if self.modifiers & MOD_WIN != 0 {
            parts.push("Win");
        }
        let key_name = vk_to_name(self.vk);
        parts.push(&key_name);
        parts.join("+")
    }

    pub fn parse(s: &str) -> Option<Self> {
        let trimmed = s.trim();
        let lower = trimmed.to_lowercase();
        if lower.is_empty()
            || lower == "disabled"
            || lower == "off"
            || lower == "none"
            || lower == "wylaczony"
        {
            return Some(Self::disabled());
        }

        let mut modifiers = 0u32;
        let mut vk = 0u32;
        for part in trimmed.split('+') {
            let p = part.trim().to_lowercase();
            match p.as_str() {
                "ctrl" | "control" => modifiers |= MOD_CONTROL,
                "alt" => modifiers |= MOD_ALT,
                "shift" => modifiers |= MOD_SHIFT,
                "win" | "super" => modifiers |= MOD_WIN,
                other => {
                    vk = name_to_vk(other)?;
                }
            }
        }

        if vk == 0 {
            return None;
        }
        Some(Self { modifiers, vk })
    }
}

fn vk_to_name(vk: u32) -> String {
    match vk as u16 {
        x if (b'A' as u16..=b'Z' as u16).contains(&x) => ((x as u8) as char).to_string(),
        x if (b'0' as u16..=b'9' as u16).contains(&x) => ((x as u8) as char).to_string(),
        x if x == VK_F1 => "F1".into(),
        x if x == VK_F2 => "F2".into(),
        x if x == VK_F3 => "F3".into(),
        x if x == VK_F4 => "F4".into(),
        x if x == VK_F5 => "F5".into(),
        x if x == VK_F6 => "F6".into(),
        x if x == VK_F7 => "F7".into(),
        x if x == VK_F8 => "F8".into(),
        x if x == VK_F9 => "F9".into(),
        x if x == VK_F10 => "F10".into(),
        x if x == VK_F11 => "F11".into(),
        x if x == VK_F12 => "F12".into(),
        x if x == VK_PAUSE => "Pause".into(),
        x if x == VK_SCROLL => "ScrollLock".into(),
        x if x == VK_INSERT => "Insert".into(),
        x if x == VK_DELETE => "Delete".into(),
        x if x == VK_HOME => "Home".into(),
        x if x == VK_END => "End".into(),
        x if x == VK_PRIOR => "PageUp".into(),
        x if x == VK_NEXT => "PageDown".into(),
        x if x == VK_SPACE => "Space".into(),
        x if x == VK_TAB => "Tab".into(),
        x if x == VK_OEM_3 => "Tilde".into(),
        x if x == VK_NUMPAD0 => "Numpad0".into(),
        x if x == VK_NUMPAD1 => "Numpad1".into(),
        x if x == VK_NUMPAD2 => "Numpad2".into(),
        x if x == VK_NUMPAD3 => "Numpad3".into(),
        x if x == VK_NUMPAD4 => "Numpad4".into(),
        x if x == VK_NUMPAD5 => "Numpad5".into(),
        x if x == VK_NUMPAD6 => "Numpad6".into(),
        x if x == VK_NUMPAD7 => "Numpad7".into(),
        x if x == VK_NUMPAD8 => "Numpad8".into(),
        x if x == VK_NUMPAD9 => "Numpad9".into(),
        other => format!("Key0x{other:02X}"),
    }
}

fn name_to_vk(name: &str) -> Option<u32> {
    if name.len() == 1 {
        let ch = name.chars().next()?.to_ascii_uppercase();
        if ch.is_ascii_alphanumeric() {
            return Some(ch as u32);
        }
    }
    let vk = match name {
        "f1" => VK_F1,
        "f2" => VK_F2,
        "f3" => VK_F3,
        "f4" => VK_F4,
        "f5" => VK_F5,
        "f6" => VK_F6,
        "f7" => VK_F7,
        "f8" => VK_F8,
        "f9" => VK_F9,
        "f10" => VK_F10,
        "f11" => VK_F11,
        "f12" => VK_F12,
        "pause" => VK_PAUSE,
        "scrolllock" | "scroll" => VK_SCROLL,
        "insert" | "ins" => VK_INSERT,
        "delete" | "del" => VK_DELETE,
        "home" => VK_HOME,
        "end" => VK_END,
        "pageup" | "pgup" => VK_PRIOR,
        "pagedown" | "pgdn" => VK_NEXT,
        "space" => VK_SPACE,
        "tab" => VK_TAB,
        "tilde" | "`" => VK_OEM_3,
        "numpad0" | "num0" => VK_NUMPAD0,
        "numpad1" | "num1" => VK_NUMPAD1,
        "numpad2" | "num2" => VK_NUMPAD2,
        "numpad3" | "num3" => VK_NUMPAD3,
        "numpad4" | "num4" => VK_NUMPAD4,
        "numpad5" | "num5" => VK_NUMPAD5,
        "numpad6" | "num6" => VK_NUMPAD6,
        "numpad7" | "num7" => VK_NUMPAD7,
        "numpad8" | "num8" => VK_NUMPAD8,
        "numpad9" | "num9" => VK_NUMPAD9,
        _ => {
            if let Some(hex) = name.strip_prefix("key0x") {
                return u32::from_str_radix(hex, 16).ok();
            }
            return None;
        }
    };
    Some(vk as u32)
}

pub fn register_mute_hotkey(spec: &HotkeySpec) -> bool {
    unsafe {
        let _ = UnregisterHotKey(std::ptr::null_mut(), MUTE_HOTKEY_ID);
        if spec.is_disabled() {
            return true;
        }
        RegisterHotKey(
            std::ptr::null_mut(),
            MUTE_HOTKEY_ID,
            spec.modifiers | MOD_NOREPEAT,
            spec.vk,
        ) != 0
    }
}

pub fn unregister_mute_hotkey() {
    unsafe {
        let _ = UnregisterHotKey(std::ptr::null_mut(), MUTE_HOTKEY_ID);
    }
}

/// Interactive live key capture (press any key/combo, or Esc to cancel; 15s timeout).
pub fn capture_custom_hotkey() -> Option<HotkeySpec> {
    unregister_mute_hotkey();

    // Candidate non-modifier virtual keys to listen for
    let mut candidates: Vec<u16> = Vec::new();
    for k in b'A'..=b'Z' {
        candidates.push(k as u16);
    }
    for k in b'0'..=b'9' {
        candidates.push(k as u16);
    }
    candidates.extend_from_slice(&[
        VK_F1, VK_F2, VK_F3, VK_F4, VK_F5, VK_F6, VK_F7, VK_F8, VK_F9, VK_F10, VK_F11, VK_F12,
        VK_PAUSE, VK_SCROLL, VK_INSERT, VK_DELETE, VK_HOME, VK_END, VK_PRIOR, VK_NEXT, VK_SPACE,
        VK_TAB, VK_OEM_3, VK_NUMPAD0, VK_NUMPAD1, VK_NUMPAD2, VK_NUMPAD3, VK_NUMPAD4, VK_NUMPAD5,
        VK_NUMPAD6, VK_NUMPAD7, VK_NUMPAD8, VK_NUMPAD9,
    ]);

    // Brief settle so any held key from menu selection is released
    thread::sleep(Duration::from_millis(250));

    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        unsafe {
            if (GetAsyncKeyState(VK_ESCAPE as i32) as u16 & 0x8000) != 0 {
                return None;
            }

            let mut mods = 0u32;
            if (GetAsyncKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0 {
                mods |= MOD_CONTROL;
            }
            if (GetAsyncKeyState(VK_MENU as i32) as u16 & 0x8000) != 0 {
                mods |= MOD_ALT;
            }
            if (GetAsyncKeyState(VK_SHIFT as i32) as u16 & 0x8000) != 0 {
                mods |= MOD_SHIFT;
            }
            if ((GetAsyncKeyState(VK_LWIN as i32) as u16 & 0x8000) != 0)
                || ((GetAsyncKeyState(VK_RWIN as i32) as u16 & 0x8000) != 0)
            {
                mods |= MOD_WIN;
            }

            for &vk in &candidates {
                if (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 {
                    // Wait slightly until key is released so it doesn't leak
                    thread::sleep(Duration::from_millis(180));
                    return Some(HotkeySpec {
                        modifiers: mods,
                        vk: vk as u32,
                    });
                }
            }
        }
        thread::sleep(Duration::from_millis(15));
    }

    None
}

/// Non-blocking Discord-style audio cue on mute/unmute.
pub fn play_mute_beep(muted: bool) {
    thread::spawn(move || unsafe {
        if muted {
            let _ = Beep(620, 55);
            let _ = Beep(440, 75);
        } else {
            let _ = Beep(520, 55);
            let _ = Beep(760, 75);
        }
    });
}

/// Show or hide the console window cleanly so the app can live in the system tray.
pub fn set_console_visible(visible: bool) {
    unsafe {
        let hwnd = GetConsoleWindow();
        if !hwnd.is_null() {
            ShowWindow(hwnd, if visible { SW_SHOW } else { SW_HIDE });
        }
    }
}

pub fn is_autostart_enabled() -> bool {
    Command::new("reg")
        .args(["query", RUN_REG_KEY, "/v", RUN_VALUE_NAME])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

pub fn set_autostart(enable: bool) -> bool {
    if enable {
        let Ok(exe) = std::env::current_exe() else {
            return false;
        };
        let value = format!("\"{}\" --auto", exe.display());
        Command::new("reg")
            .args([
                "add",
                RUN_REG_KEY,
                "/v",
                RUN_VALUE_NAME,
                "/t",
                "REG_SZ",
                "/d",
                &value,
                "/f",
            ])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    } else {
        Command::new("reg")
            .args(["delete", RUN_REG_KEY, "/v", RUN_VALUE_NAME, "/f"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }
}
