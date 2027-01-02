//! Loads config.toml. Secrets are never read from this file: they come from env vars.

use anyhow::{Context, Result};
use serde::Deserialize;
use std::path::Path;

/// The `[audio]` section: where sound comes from.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AudioConfig {
    /// PipeWire source name; empty = system default mic.
    pub device: String,
    /// Not used: capture always runs at 16 kHz.
    pub sample_rate: u32,
    /// Samples per frame. Must be 512, which Silero VAD needs; a session refuses other values.
    pub frame_samples: usize,
    /// Save the whole session as `runs/<session>/session.wav` (for replay and tuning).
    pub record_session: bool,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self { device: String::new(), sample_rate: 16_000, frame_samples: 512, record_session: true }
    }
}

/// The `[vad]` section: when an utterance starts and ends. Probabilities run from 0 to 1, and a
/// frame is 32 ms.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VadConfig {
    /// Speech probability from which a frame counts as speech.
    pub start_prob: f32,
    /// Under this a frame counts as silence. Lower than `start_prob`, so quiet ends are not cut
    /// off.
    pub end_prob: f32,
    /// Speech frames in a row that start an utterance.
    pub start_frames: usize,
    /// Stricter VAD bar used while Nova is speaking, to reject speaker leakage.
    pub speaking_start_prob: f32,
    /// The same as `start_frames`, while Nova is speaking.
    pub speaking_start_frames: usize,
    /// Silence that ends an utterance. With Smart Turn this is when it is first asked.
    pub end_ms: u32,
    /// Sound kept from before the start, so that the first syllable is not lost.
    pub preroll_ms: u32,
    /// Longer utterances are cut here. Whisper reads 30 seconds at a time.
    pub max_utterance_s: f32,
    /// Silence kept at the end of an utterance; the rest is trimmed before Whisper.
    pub tail_keep_ms: u32,
    /// Utterances with fewer frames at/above start_prob are discarded as noise.
    pub min_speech_frames: usize,
    /// Minimum absolute sample peak required to transcribe (0.0 disables).
    pub min_peak: f32,
}

impl Default for VadConfig {
    fn default() -> Self {
        Self {
            start_prob: 0.5,
            end_prob: 0.35,
            start_frames: 3,
            speaking_start_prob: 0.75,
            speaking_start_frames: 6,
            end_ms: 700,
            preroll_ms: 300,
            max_utterance_s: 30.0,
            tail_keep_ms: 250,
            min_speech_frames: 4,
            min_peak: 0.0,
        }
    }
}

/// The `[asr]` section: speech to text with Whisper.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AsrConfig {
    /// A ggml model file for whisper.cpp.
    pub model_path: String,
    /// Seconds between two guesses while someone is still talking.
    pub partial_interval_s: f32,
    /// CPU threads for Whisper.
    pub threads: i32,
    /// Beam width for the final pass (1 = fastest guess). Partials always use 1.
    pub final_beam_size: i32,
    /// Optional domain vocabulary prompt passed to Whisper.
    pub initial_prompt: String,
    /// Auto-gain quiet speech clips up to a clean level before Whisper.
    pub normalize_audio: bool,
}

impl Default for AsrConfig {
    fn default() -> Self {
        Self {
            model_path: "models/ggml-large-v3-turbo-q5_0.bin".into(),
            partial_interval_s: 0.3,
            threads: 8,
            final_beam_size: 5,
            initial_prompt: String::new(),
            normalize_audio: true,
        }
    }
}

/// The `[ui]` section: the console page.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UiConfig {
    /// Port of the console on this computer.
    pub port: u16,
}

/// The `[smart_turn]` section: a small model that hears whether a sentence is finished.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SmartTurnConfig {
    /// Off: a pause of `vad.end_ms` always ends the utterance.
    pub enabled: bool,
    pub model_path: String,
}

impl Default for SmartTurnConfig {
    fn default() -> Self {
        Self { enabled: true, model_path: "models/smart-turn-v3.2-cpu.onnx".into() }
    }
}

impl Default for UiConfig {
    fn default() -> Self {
        Self { port: 8765 }
    }
}

/// The `[audit]` section: the private trail of turns and the review queue.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AuditConfig {
    /// Off: nothing is recorded and drafts cannot be held.
    pub enabled: bool,
    pub db_path: String,
    /// Seconds after which a held draft is too old to release.
    pub freshness_ttl_s: f64,
    /// Days that operator labels are kept by default.
    pub label_retention_days: u32,
}

impl Default for AuditConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            db_path: "data/audit.db".into(),
            freshness_ttl_s: 45.0,
            label_retention_days: 30,
        }
    }
}

/// The whole of config.toml. Every section and key is optional; an unknown key is an error, so that
/// a typing mistake does not go unnoticed.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub audio: AudioConfig,
    pub vad: VadConfig,
    pub smart_turn: SmartTurnConfig,
    pub reactions: crate::reactions::ReactionConfig,
    pub emotes: crate::emotes::EmoteConfig,
    pub asr: AsrConfig,
    pub ui: UiConfig,
    pub llm: crate::llm::LlmConfig,
    /// More models to choose from on the console.
    pub brains: Vec<crate::llm::brains::BrainChoice>,
    pub brain: crate::brain::BrainConfig,
    pub mood: crate::persona::MoodConfig,
    pub computer: crate::computer::ComputerConfig,
    pub avatar: crate::avatar::AvatarConfig,
    pub voice: crate::voice::VoiceConfig,
    pub operator: crate::operator::OperatorConfig,
    pub safety: crate::safety::SafetyConfig,
    pub audit: AuditConfig,
    pub identity: crate::speaker_id::IdentityConfig,
    pub situation: crate::situation::SituationConfig,
    /// Read leniently: a mistake here switches learning off, it does not keep Nova from starting.
    #[serde(deserialize_with = "crate::evolve::lenient")]
    pub evolve: crate::evolve::EvolveConfig,
    pub pi: crate::pi_harness::PiConfig,
}

/// Reads the config. A missing file gives the defaults; a broken one is an error that names it.
pub fn load(path: &Path) -> Result<Config> {
    if !path.exists() {
        return Ok(Config::default());
    }
    let text = std::fs::read_to_string(path)?;
    toml::from_str(&text).with_context(|| format!("reading {}", path.display()))
}

/// Parses `KEY=value` (with optional `export ` prefix, quotes, or unquoted `#` comments).
/// The last one wins when a key is there twice. None when it is missing or empty. Without quotes,
/// everything after a `#` is cut off.
pub fn parse_dotenv_value(contents: &str, key: &str) -> Option<String> {
    let mut found = None;
    for raw_line in contents.lines() {
        let mut line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("export") {
            if rest.starts_with(char::is_whitespace) {
                line = rest.trim_start();
            }
        }
        let Some((lhs, rhs)) = line.split_once('=') else {
            continue;
        };
        if lhs.trim() != key {
            continue;
        }
        let rhs = rhs.trim();
        let val = if (rhs.starts_with('"') && rhs.ends_with('"') && rhs.len() >= 2)
            || (rhs.starts_with('\'') && rhs.ends_with('\'') && rhs.len() >= 2)
        {
            rhs[1..rhs.len() - 1].to_string()
        } else {
            rhs.split('#').next().unwrap_or("").trim().to_string()
        };
        if !val.is_empty() {
            found = Some(val);
        }
    }
    found
}

/// Reads `key` from process environment first, falling back to `.env`, `data/runtime.env`,
/// `container-data/runtime.env`, and (for API key variables on native runs) the user's bash
/// profile. None when missing or empty in all of them.
pub fn env_var(key: &str) -> Option<String> {
    if let Ok(v) = std::env::var(key) {
        let trimmed = v.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    if let Some(val) = env_var_from_files(key, &[".env", "data/runtime.env", "container-data/runtime.env"]) {
        return Some(val);
    }
    bash_profile_var(key)
}

#[cfg(test)]
fn bash_profile_var(_key: &str) -> Option<String> {
    None
}

#[cfg(not(test))]
fn bash_profile_var(key: &str) -> Option<String> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};

    let valid_ident = !key.is_empty()
        && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && (key.ends_with("_API_KEY") || key.ends_with("_LLM_KEY"));
    if !valid_ident {
        return None;
    }
    static CACHE: OnceLock<Mutex<HashMap<String, Option<String>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(hit) = cache.lock().unwrap().get(key) {
        return hit.clone();
    }
    let mut found = std::process::Command::new("bash")
        .args(["-lic", &format!("printenv {key}")])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| {
            let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
            (!s.is_empty()).then_some(s)
        });
    if found.is_none() && key == "OPENSCALE_API_KEY" {
        if let Ok(home) = std::env::var("HOME") {
            let path = std::path::Path::new(&home).join(".config/openscale/api-key");
            found = std::fs::read_to_string(path).ok().and_then(|s| {
                let t = s.trim().to_string();
                (!t.is_empty()).then_some(t)
            });
        }
    }
    cache.lock().unwrap().insert(key.to_string(), found.clone());
    found
}

fn env_var_from_files(key: &str, files: &[&str]) -> Option<String> {
    for path in files {
        let Ok(contents) = std::fs::read_to_string(path) else {
            continue;
        };
        if let Some(val) = parse_dotenv_value(&contents, key) {
            return Some(val);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    #[test]
    fn repo_config_parses() {
        let cfg = super::load(std::path::Path::new("config.toml")).unwrap();
        assert_eq!(cfg.audio.frame_samples, 512);
        assert_eq!(cfg.llm.backend, "api");
        assert!(crate::llm::OpenAiCompat::from_env(&cfg.llm).is_ok());
    }

    #[test]
    fn parse_dotenv_handles_exports_quotes_and_comments() {
        let raw = r#"
            # comment
            EMPTY=
            PLAIN=abc123 # trailing comment
            export QUOTED="hello world"
            SINGLE='xyz#789'
        "#;
        assert_eq!(super::parse_dotenv_value(raw, "EMPTY"), None);
        assert_eq!(super::parse_dotenv_value(raw, "PLAIN").as_deref(), Some("abc123"));
        assert_eq!(super::parse_dotenv_value(raw, "QUOTED").as_deref(), Some("hello world"));
        assert_eq!(super::parse_dotenv_value(raw, "SINGLE").as_deref(), Some("xyz#789"));
    }

    #[test]
    fn env_var_from_files_respects_fallback_order() {
        let dir = tempfile::tempdir().unwrap();
        let f1 = dir.path().join(".env");
        let f2 = dir.path().join("data.env");
        let f3 = dir.path().join("container.env");
        std::fs::write(&f1, "FIRST=one\n").unwrap();
        std::fs::write(&f2, "FIRST=two\nSECOND=from_data\n").unwrap();
        std::fs::write(&f3, "SECOND=from_container\nTHIRD=from_container\n").unwrap();
        let paths = [
            f1.to_str().unwrap(),
            f2.to_str().unwrap(),
            f3.to_str().unwrap(),
        ];
        assert_eq!(super::env_var_from_files("FIRST", &paths).as_deref(), Some("one"));
        assert_eq!(super::env_var_from_files("SECOND", &paths).as_deref(), Some("from_data"));
        assert_eq!(super::env_var_from_files("THIRD", &paths).as_deref(), Some("from_container"));
        assert_eq!(super::env_var_from_files("MISSING", &paths), None);
    }
}
