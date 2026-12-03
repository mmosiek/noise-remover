# noise-remover

Lightweight real-time mic noise remover for Windows, written in Rust using RNNoise (`nnnoiseless`).
Single ~2 MB `.exe`, ~1-2% CPU, low latency.

## What it does

- Removes background noise (fans, keyboard, hum) with RNNoise + 80 Hz high-pass
- Smooth dB + VAD noise gate, voice compressor, de-esser, optional warm EQ
- Voice changer presets (Demon, Dark Lord, Deep, Helium, Chipmunk, Robot, Walkie-Talkie)
- System tray icon (gray = idle, green = speaking, red = muted) with live mode/gain/preset switching
- Global mute hotkey (system-wide Windows mic mute) + mic monitor + autostart
- Offers automatic VB-Cable setup if you don't have a virtual audio cable yet

## Setup (Discord / games)

1. Run `noise-remover.exe` (accept VB-Cable install if prompted).
2. Pick your mic as **Input** and **`CABLE Input`** as **Output**.
3. In Discord (*Voice & Video*), set **Input Device** to **`CABLE Output`** and turn **Krisp** off.
4. Right-click the tray icon to change presets, gain, hotkeys, or hide the terminal.

## CLI flags

```powershell
.\noise-remover.exe --list                 # list available mics & output devices
.\noise-remover.exe -i "USB" -o "CABLE Input" --gain 6 --gate -45 --hotkey "F9"
.\noise-remover.exe --auto                 # start with saved config & hide to tray
.\noise-remover.exe --install-vbcable      # download & install VB-Cable
.\noise-remover.exe --help                 # show all options
```

## Build

```powershell
cargo build --release
```

Output: `target\release\noise-remover.exe`

## License

MIT
