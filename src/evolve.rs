//! Lets Nova learn from past sessions, after they end. `friction` finds the replies that went
//! wrong, `run` turns them into small, tested edits of her skill files, and `store` keeps those
//! until the owner says yes. Nothing here runs while she answers.
//!
//! The way of a lesson:
//! * `learner` starts a run, from the /learning page or by itself after a quiet time. The `evolve`
//!   program runs the same steps by hand. `lock` lets only one of them work at a time.
//! * `friction` reads the saved logs for replies that went wrong, and `banter` tells an insult in
//!   fun from a complaint.
//! * `propose` asks a model for a small edit of one skill file, and `compose` builds her prompt
//!   with that edit in it.
//! * `replay` answers the same turns with both prompts, `judge` compares the answers, and `golden`
//!   is the fixed set of turns that may not get worse.
//! * `store` keeps what passed until the owner approves or rejects it, and `explain` puts it into
//!   plain words for the page.
//!
//! `motion` and `emotes` do the same for how she moves and which emotes she uses. `settings` holds
//! what the owner chose on the page, and `skillset` which skills can be taught.

pub mod banter;
pub mod compose;
mod emotes;
pub mod explain;
pub mod friction;
pub mod golden;
pub mod judge;
pub mod learner;
pub mod lock;
pub mod motion;
pub mod propose;
pub mod replay;
pub mod run;
pub mod settings;
pub mod skillset;
pub mod store;

use crate::llm::LlmConfig;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Deserializer};

/// The `[evolve]` part of the config.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct EvolveConfig {
    /// Set to false only when the owner explicitly disables learning on the /learning page.
    pub enabled: bool,
    /// Proposes and judges. On this computer, or at the provider she already speaks with:
    /// recorded talk goes to no other place.
    pub base_url: String,
    /// Empty: inherits the model from `[llm]`.
    pub model: String,
    /// Name of the variable with the key. Empty: the one from `[llm]` when it is the same provider.
    pub api_key_env: String,
    /// As in `[llm]`. "off" turns thinking off.
    pub reasoning_effort: String,
    /// Apply an edit that passed everything without asking.
    pub auto_apply: bool,
    /// Where proposals are kept.
    pub dir: String,
    /// Calls at the same time. A model on this computer handles one.
    pub parallel: usize,
    /// Most model calls in one run.
    pub max_calls: u64,
    /// Learn by itself while nobody talks with her. This and the model are only the starting
    /// value: the choice on the /learning page counts once there is one, see `settings`.
    pub idle: bool,
    /// Minutes without talk before that.
    pub idle_after_min: f64,
    /// Least hours from one such run to the next.
    pub idle_every_h: f64,
    /// Most tokens that runs by itself may use in 24 hours.
    pub idle_daily_tokens: u64,
}

impl Default for EvolveConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            base_url: "http://127.0.0.1:8080/v1".into(),
            model: String::new(),
            api_key_env: String::new(),
            reasoning_effort: "off".into(),
            auto_apply: false,
            dir: "data/evolve".into(),
            parallel: 1,
            max_calls: 600,
            idle: true,
            idle_after_min: 15.0,
            idle_every_h: 2.0,
            idle_daily_tokens: 1_000_000,
        }
    }
}

/// Reads `[evolve]` so that a mistake in it only turns learning off and does not stop the program.
pub(crate) fn lenient<'de, D: Deserializer<'de>>(d: D) -> Result<EvolveConfig, D::Error> {
    let v = toml::Value::deserialize(d)?;
    Ok(v.try_into().unwrap_or_else(|e| {
        eprintln!("[evolve] in the config is not usable, learning from sessions is off: {e}");
        EvolveConfig::default()
    }))
}

/// Host and port, so that no spelling of an address can pass for another one.
fn place(url: &str) -> Result<(String, Option<u16>)> {
    let u = reqwest::Url::parse(url.trim()).with_context(|| format!("{url:?} is not an address"))?;
    let host = u.host_str().with_context(|| format!("{url:?} names no server"))?.to_lowercase();
    if !u.username().is_empty() || u.password().is_some() { bail!("{url:?} carries a login"); }
    if host.contains("typesafe") { bail!("TypeSafe is never used to learn from sessions"); }
    Ok((host, u.port_or_known_default()))
}

/// The model that proposes and judges. Fails when learning is off, and for any place that would be
/// new to recorded talk: only this computer and the provider in `speaker` are allowed.
pub fn helper_config(cfg: &EvolveConfig, speaker: &LlmConfig) -> Result<LlmConfig> {
    if !cfg.enabled { bail!("learning is off"); }
    if speaker.backend == "api" { place(&speaker.base_url)?; }
    let (base_url, model) = if cfg.model.trim().is_empty() {
        if speaker.backend != "api" || speaker.model.trim().is_empty() {
            bail!("learning is off: set model (and base_url) under [evolve] in the config");
        }
        (speaker.base_url.trim().to_string(), speaker.model.trim().to_string())
    } else {
        (cfg.base_url.trim().to_string(), cfg.model.trim().to_string())
    };
    let to = place(&base_url)?;
    let same = speaker.backend == "api" && place(&speaker.base_url)? == to;
    let local = matches!(to.0.as_str(), "127.0.0.1" | "localhost" | "[::1]");
    if !same && !local { bail!("{} is neither this computer nor the provider she speaks with, so recorded talk is not sent there", to.0); }
    // The same provider keeps its extra options, such as the one that forbids storing the talk.
    let base = if same { speaker.clone() } else { LlmConfig::default() };
    Ok(LlmConfig {
        backend: "api".into(),
        base_url,
        model,
        api_key_env: if cfg.api_key_env.trim().is_empty() { base.api_key_env.clone() } else { cfg.api_key_env.clone() },
        reasoning_effort: cfg.reasoning_effort.clone(),
        temperature: 0.3,
        max_tokens: 3000,
        timeout_s: 180,
        ..base
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn learning_is_on_by_default_and_a_bad_section_does_not_stop_her() {
        let cfg: Config = toml::from_str("").unwrap();
        assert_eq!(cfg.evolve, EvolveConfig::default());
        assert!(cfg.evolve.enabled && cfg.evolve.idle && !cfg.evolve.auto_apply);
        let inherited = helper_config(&cfg.evolve, &cfg.llm).unwrap();
        assert_eq!(inherited.model, cfg.llm.model);
        assert_eq!(inherited.base_url, cfg.llm.base_url);
        let disabled = EvolveConfig { enabled: false, ..cfg.evolve.clone() };
        assert!(helper_config(&disabled, &cfg.llm).unwrap_err().to_string().contains("off"));
        let cfg: Config = toml::from_str("[evolve]\nmodel = 'm'\nauto_aply = true\n").unwrap();
        assert_eq!((cfg.evolve.model.as_str(), cfg.evolve.auto_apply), ("m", false));
        let cfg: Config = toml::from_str("[evolve]\nmodel = 5\nauto_apply = true\n").unwrap();
        assert_eq!(cfg.evolve, EvolveConfig::default());
        let cfg: Config = toml::from_str("evolve = 'yes'").unwrap();
        assert_eq!(cfg.evolve, EvolveConfig::default());
    }

    #[test]
    fn recorded_talk_goes_to_no_new_place() {
        let speaker: LlmConfig = toml::from_str("base_url = 'https://api.example.org/v1'\nmodel = 'glm'\napi_key_env = 'K'\n[extra_body]\nrouting = { compliance = ['zdr'] }").unwrap();
        let at = |url: &str| helper_config(&EvolveConfig { base_url: url.into(), model: "judge".into(), ..Default::default() }, &speaker);
        let same = at("https://api.example.org/v1").unwrap();
        assert_eq!((same.model.as_str(), same.api_key_env.as_str(), same.extra_body.contains_key("routing")), ("judge", "K", true));
        let local = at("http://127.0.0.1:8080/v1").unwrap();
        assert_eq!((local.api_key_env.as_str(), local.extra_body.is_empty()), ("", true));
        for bad in ["https://api.other.org/v1", "https://api.example.org.evil.net/v1", "https://api.example.org@evil.net/v1", "http://127.0.0.1.evil.net/v1", "https://api.typesafe.ai", "https://api.example.org:444/v1", "nonsense"] {
            assert!(at(bad).is_err(), "{bad}");
        }
        let typesafe = LlmConfig { base_url: "https://api.typesafe.ai/v1".into(), ..speaker.clone() };
        assert!(helper_config(&EvolveConfig { model: "m".into(), ..Default::default() }, &typesafe).is_err());
    }
}
