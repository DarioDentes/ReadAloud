//! Kokoro speech engine (sherpa-onnx).

use std::path::{Path, PathBuf};

use sherpa_onnx::{
    GenerationConfig, OfflineTts, OfflineTtsConfig, OfflineTtsKokoroModelConfig,
    OfflineTtsModelConfig,
};

pub const SAMPLE_RATE: u32 = 24_000;
pub const MODEL_NAME: &str = "kokoro-multi-lang-v1_0";

pub const DEFAULT_VOICE: i32 = 3;

/// English voices of the model: speaker number and name.
pub const VOICES: &[(i32, &str)] = &[
    (0, "Alloy - US woman"),
    (1, "Aoede - US woman"),
    (2, "Bella - US woman"),
    (3, "Heart - US woman"),
    (4, "Jessica - US woman"),
    (5, "Kore - US woman"),
    (6, "Nicole - US woman"),
    (7, "Nova - US woman"),
    (8, "River - US woman"),
    (9, "Sarah - US woman"),
    (10, "Sky - US woman"),
    (11, "Adam - US man"),
    (12, "Echo - US man"),
    (13, "Eric - US man"),
    (14, "Fenrir - US man"),
    (15, "Liam - US man"),
    (16, "Michael - US man"),
    (17, "Onyx - US man"),
    (18, "Puck - US man"),
    (19, "Santa - US man"),
    (20, "Alice - UK woman"),
    (21, "Emma - UK woman"),
    (22, "Isabella - UK woman"),
    (23, "Lily - UK woman"),
    (24, "Daniel - UK man"),
    (25, "Fable - UK man"),
    (26, "George - UK man"),
    (27, "Lewis - UK man"),
];

pub fn voice_name(voice: i32) -> &'static str {
    VOICES
        .iter()
        .find(|(id, _)| *id == voice)
        .map_or("?", |(_, name)| name)
}

/// %LOCALAPPDATA%\ReadAloud\kokoro-multi-lang-v1_0
pub fn model_dir() -> PathBuf {
    crate::install::data_dir().join(MODEL_NAME)
}

pub struct Engine {
    tts: OfflineTts,
}

impl Engine {
    pub fn load(dir: &Path, threads: i32) -> Result<Self, String> {
        let p = |name: &str| Some(dir.join(name).to_string_lossy().into_owned());
        if !dir.join("model.onnx").exists() {
            return Err(format!("Voice model not found in {}", dir.display()));
        }
        let config = OfflineTtsConfig {
            model: OfflineTtsModelConfig {
                kokoro: OfflineTtsKokoroModelConfig {
                    model: p("model.onnx"),
                    voices: p("voices.bin"),
                    tokens: p("tokens.txt"),
                    data_dir: p("espeak-ng-data"),
                    lexicon: p("lexicon-us-en.txt"),
                    lang: Some("en-us".into()),
                    ..Default::default()
                },
                num_threads: threads,
                provider: Some("cpu".into()),
                ..Default::default()
            },
            max_num_sentences: 1,
            ..Default::default()
        };
        let tts = OfflineTts::create(&config).ok_or("Voice model failed to load")?;
        Ok(Self { tts })
    }

    /// Makes audio for one piece of text: mono, 24 kHz, normal speed.
    pub fn speak(&self, text: &str, voice: i32) -> Vec<f32> {
        let config = GenerationConfig {
            sid: voice,
            speed: 1.0,
            ..Default::default()
        };
        match self
            .tts
            .generate_with_config(text, &config, None::<fn(&[f32], f32) -> bool>)
        {
            Some(audio) => audio.samples().to_vec(),
            None => Vec::new(),
        }
    }
}
