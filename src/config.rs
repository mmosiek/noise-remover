use std::fs;
use std::path::PathBuf;

#[derive(Clone, Debug, Default)]
pub struct AppConfig {
    pub input_name: Option<String>,
    pub output_name: Option<String>,
    pub gain_db: Option<f32>,
    pub gate_db: Option<f32>,
    pub compressor: Option<bool>,
    pub radio_eq: Option<bool>,
    pub deesser: Option<bool>,
    pub mute_hotkey: Option<String>,
}

fn config_path() -> PathBuf {
    if let Ok(appdata) = std::env::var("APPDATA") {
        let dir = PathBuf::from(appdata).join("noise-remover");
        return dir.join("config.ini");
    }
    PathBuf::from("noise-remover.ini")
}

impl AppConfig {
    pub fn load() -> Self {
        let path = config_path();
        let Ok(text) = fs::read_to_string(&path) else {
            return Self::default();
        };

        let mut cfg = Self::default();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                let key = k.trim();
                let val = v.trim();
                if val.is_empty() {
                    continue;
                }
                match key {
                    "input_name" => cfg.input_name = Some(val.to_string()),
                    "output_name" => cfg.output_name = Some(val.to_string()),
                    "gain_db" => cfg.gain_db = val.parse::<f32>().ok(),
                    "gate_db" => cfg.gate_db = val.parse::<f32>().ok(),
                    "compressor" => cfg.compressor = val.parse::<bool>().ok(),
                    "radio_eq" => cfg.radio_eq = val.parse::<bool>().ok(),
                    "deesser" => cfg.deesser = val.parse::<bool>().ok(),
                    "mute_hotkey" => cfg.mute_hotkey = Some(val.to_string()),
                    _ => {}
                }
            }
        }
        cfg
    }

    pub fn save(&self) {
        let path = config_path();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }

        let mut out = String::from("# Noise Remover - saved configuration\n");
        if let Some(ref v) = self.input_name {
            out.push_str(&format!("input_name={v}\n"));
        }
        if let Some(ref v) = self.output_name {
            out.push_str(&format!("output_name={v}\n"));
        }
        if let Some(v) = self.gain_db {
            out.push_str(&format!("gain_db={v}\n"));
        }
        if let Some(v) = self.gate_db {
            out.push_str(&format!("gate_db={v}\n"));
        }
        if let Some(v) = self.compressor {
            out.push_str(&format!("compressor={v}\n"));
        }
        if let Some(v) = self.radio_eq {
            out.push_str(&format!("radio_eq={v}\n"));
        }
        if let Some(v) = self.deesser {
            out.push_str(&format!("deesser={v}\n"));
        }
        if let Some(ref v) = self.mute_hotkey {
            out.push_str(&format!("mute_hotkey={v}\n"));
        }

        let _ = fs::write(&path, out);
    }
}
