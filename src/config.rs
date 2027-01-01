//! Loads config.toml. Secrets are never read from this file: they come from env vars.

use anyhow::{Context, Result};
use serde::Deserialize;
use std::path::Path;

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AudioConfig {
    /// PipeWire source name; empty = system default mic.
    pub device: String,
    pub sample_rate: u32,
    pub frame_samples: usize,
    /// Save the whole session as runs/<session>/session.wav (for replay and tuning).
    pub record_session: bool,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self { device: String::new(), sample_rate: 16_000, frame_samples: 512, record_session: true }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VadConfig {
    pub start_prob: f32,
    pub end_prob: f32,
    pub start_frames: usize,
    /// Stricter VAD bar used while Nova is speaking, to reject speaker leakage.
    pub speaking_start_prob: f32,
    pub speaking_start_frames: usize,
    pub end_ms: u32,
    pub preroll_ms: u32,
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

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AsrConfig {
    pub model_path: String,
    pub partial_interval_s: f32,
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

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UiConfig {
    pub port: u16,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SmartTurnConfig {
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

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AuditConfig {
    pub enabled: bool,
    pub db_path: String,
    pub freshness_ttl_s: f64,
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
}

pub fn load(path: &Path) -> Result<Config> {
    if !path.exists() {
        return Ok(Config::default());
    }
    let text = std::fs::read_to_string(path)?;
    toml::from_str(&text).with_context(|| format!("reading {}", path.display()))
}

/// Parses `KEY=value` (with optional `export ` prefix, quotes, or unquoted `#` comments).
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

/// Reads `key` from process environment first, falling back to `.env` in the working directory.
pub fn env_var(key: &str) -> Option<String> {
    if let Ok(v) = std::env::var(key) {
        let trimmed = v.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    let contents = std::fs::read_to_string(".env").ok()?;
    parse_dotenv_value(&contents, key)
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
}
