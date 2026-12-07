//! Settings file: %LOCALAPPDATA%\ReadAloud\settings.txt (key=value lines).

use std::path::PathBuf;
use std::sync::Mutex;

use crate::keys::{self, Binding};
use crate::player::{SPEED_DEFAULT, SPEED_MAX, SPEED_MIN};
use crate::tts;

#[derive(Clone)]
pub struct Settings {
    pub voice: i32,
    /// Show the Read button after a selection with the mouse.
    pub read_button: bool,
    /// Speed at the start of each reading.
    pub default_speed: f32,
    /// Shortcut keys of the panel.
    pub keys: Vec<Binding>,
}

static CURRENT: Mutex<Settings> = Mutex::new(Settings {
    voice: tts::DEFAULT_VOICE,
    read_button: true,
    default_speed: SPEED_DEFAULT,
    keys: Vec::new(),
});

fn path() -> PathBuf {
    crate::install::data_dir().join("settings.txt")
}

pub fn load() -> Settings {
    let mut s = CURRENT.lock().unwrap();
    let mut keys_saved = false;
    let mut keys_list = Vec::new();
    if let Ok(text) = std::fs::read_to_string(path()) {
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else { continue };
            match (key.trim(), value.trim()) {
                ("voice", v) => {
                    if let Ok(v) = v.parse::<i32>() {
                        if tts::VOICES.iter().any(|(id, _)| *id == v) {
                            s.voice = v;
                        }
                    }
                }
                ("read_button", v) => s.read_button = v != "0",
                ("default_speed", v) => {
                    if let Ok(v) = v.parse::<f32>() {
                        s.default_speed = v.clamp(SPEED_MIN, SPEED_MAX);
                    }
                }
                ("keys_saved", _) => keys_saved = true,
                ("key", v) => keys_list.extend(keys::from_line(v)),
                _ => {}
            }
        }
    }
    s.keys = if keys_saved { keys_list } else { keys::defaults() };
    s.clone()
}

pub fn get() -> Settings {
    CURRENT.lock().unwrap().clone()
}

/// Changes the settings and writes the file.
pub fn update(change: impl FnOnce(&mut Settings)) {
    let mut s = CURRENT.lock().unwrap();
    change(&mut s);
    let mut text = format!(
        "voice={}\nread_button={}\ndefault_speed={}\nkeys_saved=1\n",
        s.voice, s.read_button as u8, s.default_speed
    );
    for binding in &s.keys {
        text.push_str(&format!("key={}\n", keys::to_line(binding)));
    }
    let path = path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(path, text);
}
