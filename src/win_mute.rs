use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    DEVICE_STATE_ACTIVE, IMMDeviceEnumerator, MMDeviceEnumerator, eCapture,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows_sys::Win32::Foundation::BOOL;
use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;

static MUTED_BY_US: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn console_ctrl_handler(_ctrl_type: u32) -> BOOL {
    if MUTED_BY_US.swap(false, Ordering::SeqCst) {
        unsafe {
            let _ = apply_mute_all_capture_devices(false);
        }
    }
    0 // Let Windows proceed with default termination after restoring mic mute state
}

/// System-wide Windows microphone mute controller using Core Audio (WASAPI).
/// Mutes ALL active capture endpoints (physical mics, VB-Cable Output, Voicemeeter, etc.)
/// so muting works in every app on Windows, and restores unmuted state on Drop, Ctrl+C, or window close.
pub struct SystemMicMute;

impl SystemMicMute {
    pub fn new() -> Self {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let _ = SetConsoleCtrlHandler(Some(console_ctrl_handler), 1);
        }
        Self
    }

    pub fn set_muted(&mut self, mute: bool) {
        MUTED_BY_US.store(mute, Ordering::SeqCst);
        unsafe {
            let _ = apply_mute_all_capture_devices(mute);
        }
    }
}

impl Drop for SystemMicMute {
    fn drop(&mut self) {
        if MUTED_BY_US.swap(false, Ordering::SeqCst) {
            unsafe {
                let _ = apply_mute_all_capture_devices(false);
            }
        }
    }
}

unsafe fn apply_mute_all_capture_devices(mute: bool) -> windows::core::Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let collection = enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
        let count = collection.GetCount()?;

        for i in 0..count {
            if let Ok(device) = collection.Item(i) {
                if let Ok(vol) = device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) {
                    let _ = vol.SetMute(mute, std::ptr::null());
                }
            }
        }
    }

    Ok(())
}
