//! Which model reviews her past replies, and whether she learns by herself. The owner picks it on
//! the /learning page and it is kept with the proposals. Until then `[evolve]` in the config
//! counts.

use super::store::{read, write_whole};
use super::{helper_config, place, EvolveConfig};
use crate::config::Config;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

const FILE: &str = "learning-settings.json";

/// Who reviews her replies. With `Off` she does not learn.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reviewer {
    Off,
    /// The one she talks with, from `[llm]`.
    #[default]
    Service,
    /// A model on this computer.
    Local,
}

fn default_auto_apply() -> bool { true }

/// What the owner chose on the page.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    pub reviewer: Reviewer,
    /// Address and name of the model on this computer. Kept while another reviewer is chosen.
    #[serde(default)]
    pub address: String,
    /// As the server names it.
    #[serde(default)]
    pub model: String,
    /// Learn by herself while nobody talks with her.
    #[serde(default)]
    pub idle: bool,
    /// Apply verified improvements automatically (Undo remains available on `/learning`).
    #[serde(default = "default_auto_apply")]
    pub auto_apply: bool,
}

fn path(cfg: &Config) -> PathBuf { Path::new(&cfg.evolve.dir).join(FILE) }

/// The same host and port. False when one of them cannot be read.
fn same_place(a: &str, b: &str) -> bool { matches!((place(a), place(b)), (Ok(a), Ok(b)) if a == b) }

/// "127.0.0.1:8080" is enough; the rest is always the same.
fn full_address(typed: &str) -> String {
    let typed = typed.trim().trim_end_matches('/');
    let url = if typed.is_empty() || typed.contains("://") { typed.to_string() } else { format!("http://{typed}") };
    match reqwest::Url::parse(&url) { Ok(u) if u.path() == "/" && u.query().is_none() => format!("{url}/v1"), _ => url }
}

impl Settings {
    /// What the config says, as if the owner had chosen it. Learning is on by default using `[llm]`
    /// whenever the active speaker model supports review.
    fn from_config(cfg: &Config) -> Self {
        let e = &cfg.evolve;
        if e.model.trim().is_empty() {
            return if service(cfg).is_ok() {
                Self { reviewer: Reviewer::Service, address: e.base_url.clone(), model: String::new(), idle: e.idle, auto_apply: e.auto_apply }
            } else {
                Self { reviewer: Reviewer::Off, address: e.base_url.clone(), model: String::new(), idle: false, auto_apply: e.auto_apply }
            };
        }
        let is_cloud = !e.base_url.trim().is_empty() && !crate::llm::is_local_url(&e.base_url);
        let service = cfg.llm.backend == "api" && (same_place(&e.base_url, &cfg.llm.base_url) || is_cloud);
        Self { reviewer: if service { Reviewer::Service } else { Reviewer::Local }, address: e.base_url.clone(), model: e.model.clone(), idle: e.idle, auto_apply: e.auto_apply }
    }

    /// The choice of the owner. The second part says when it could not be read: then learning is
    /// off, as the owner may have turned it off.
    pub fn load(cfg: &Config) -> (Self, Option<String>) {
        match read(&path(cfg)).and_then(|t| t.map(|t| Ok(serde_json::from_str(&t)?)).transpose()) {
            Ok(Some(s)) => (s, None),
            Ok(None) => (Self::from_config(cfg), None),
            Err(e) => (Self { reviewer: Reviewer::Off, ..Default::default() }, Some(format!("Your choice could not be read, so learning is off: {e:#}"))),
        }
    }

    /// Checks the choice, tidies the address and keeps it in a file that only this user can read.
    /// Nothing is asked of the model. The error is meant for the page.
    pub fn save(mut self, cfg: &Config) -> Result<Self> {
        self.model = self.model.trim().into();
        self.address = if self.address.trim().is_empty() { String::new() } else { full_address(&self.address) };
        if self.address.len() > 200 || self.model.len() > 200 || self.model.chars().any(char::is_control) { bail!("That address or model name is too long or has odd characters."); }
        if self.reviewer == Reviewer::Off { self.idle = false; } else {
            if self.reviewer == Reviewer::Local && (self.model.is_empty() || self.address.is_empty()) { bail!("Fill in the address and the name of the model on this computer."); }
            let to = self.apply(cfg);
            let local = matches!(place(&to.base_url).context("That address does not work.")?.0.as_str(), "127.0.0.1" | "localhost" | "[::1]");
            if self.reviewer == Reviewer::Local && !local { bail!("That address is not on this computer. It starts with 127.0.0.1 or localhost."); }
            helper_config(&to, &cfg.llm)?;
        }
        let file = path(cfg);
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&cfg.evolve.dir)?;
        write_whole(&file, &serde_json::to_string_pretty(&self)?, 0o600)?;
        Ok(self)
    }

    /// `[evolve]` with the choice in it.
    pub fn apply(&self, cfg: &Config) -> EvolveConfig {
        let was = &cfg.evolve;
        let (base_url, model) = match self.reviewer {
            Reviewer::Off => return EvolveConfig { enabled: false, model: String::new(), idle: false, auto_apply: false, ..was.clone() },
            Reviewer::Service => {
                let cloud_override = !was.model.trim().is_empty()
                    && !was.base_url.trim().is_empty()
                    && same_place(&was.base_url, &cfg.llm.base_url);
                if cloud_override {
                    (was.base_url.clone(), was.model.clone())
                } else {
                    (cfg.llm.base_url.clone(), cfg.llm.model.clone())
                }
            }
            Reviewer::Local => (self.address.clone(), self.model.clone()),
        };
        // The name of a key goes only to the place it was set for.
        let api_key_env = if same_place(&was.base_url, &base_url) && !was.api_key_env.trim().is_empty() {
            was.api_key_env.clone()
        } else if same_place(&cfg.llm.base_url, &base_url) {
            cfg.llm.api_key_env.clone()
        } else {
            String::new()
        };
        EvolveConfig { enabled: true, base_url, model, api_key_env, idle: self.idle, auto_apply: self.auto_apply, ..was.clone() }
    }
}

/// Host and model she talks with, or why that one cannot review.
pub fn service(cfg: &Config) -> Result<String> {
    if cfg.llm.backend != "api" { bail!("She talks through {}, which cannot review replies.", cfg.llm.backend); }
    let (host, port) = place(&cfg.llm.base_url)?;
    Ok(match port { Some(443 | 80) | None => format!("{host}, {}", cfg.llm.model), Some(p) => format!("{host}:{p}, {}", cfg.llm.model) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(dir: &Path, evolve: &str) -> Config {
        let mut c: Config = toml::from_str(&format!("[llm]\nbase_url = 'https://api.example.org/v1'\nmodel = 'glm'\napi_key_env = 'K'\n{evolve}")).unwrap();
        c.evolve.dir = dir.join("data/evolve").to_str().unwrap().into();
        c
    }

    #[test]
    fn it_is_on_by_default_and_the_choice_outlives_the_config() {
        let tmp = tempfile::tempdir().unwrap();
        let c = cfg(tmp.path(), "");
        let loaded = Settings::load(&c).0;
        assert_eq!(loaded.reviewer, Reviewer::Service);
        assert!(loaded.idle);
        assert_eq!(loaded.apply(&c).model, "glm");
        let s = Settings { reviewer: Reviewer::Service, idle: true, ..Default::default() }.save(&c).unwrap();
        assert_eq!(Settings::load(&c), (s.clone(), None));
        let e = s.apply(&c);
        assert_eq!((e.base_url.as_str(), e.model.as_str(), e.idle), ("https://api.example.org/v1", "glm", true));
        assert_eq!(helper_config(&e, &c.llm).unwrap().api_key_env, "K");
        // Off on the page wins over a model in the config, and takes the idle runs with it.
        let c = cfg(tmp.path(), "[evolve]\nmodel = 'judge'\nidle = true\nbase_url = 'https://api.example.org/v1'");
        assert!(Settings { reviewer: Reviewer::Off, idle: true, ..Default::default() }.save(&c).is_ok_and(|s| !s.idle));
        let off_applied = Settings::load(&c).0.apply(&c);
        assert!(!off_applied.enabled && off_applied.model.is_empty());
        assert!(helper_config(&off_applied, &c.llm).is_err());
        // Damage still fails closed to Off.
        std::fs::write(path(&c), "{").unwrap();
        let (s, why) = Settings::load(&c);
        assert!(s.reviewer == Reviewer::Off && why.is_some());
    }

    #[test]
    fn the_config_is_the_starting_value() {
        let tmp = tempfile::tempdir().unwrap();
        let c = cfg(tmp.path(), "[evolve]\nmodel = 'judge'\nidle = true\nbase_url = 'https://api.example.org/v1'\napi_key_env = 'J'");
        let s = Settings::load(&c).0;
        assert_eq!((s.reviewer, s.idle, s.apply(&c)), (Reviewer::Service, true, c.evolve.clone()));
        let c = cfg(tmp.path(), "[evolve]\nmodel = 'qwen'\napi_key_env = 'J'");
        let s = Settings::load(&c).0;
        assert_eq!((s.reviewer, s.apply(&c)), (Reviewer::Local, c.evolve.clone()));
        // The key that was set for this computer does not travel to the service; the speaker key stays.
        assert_eq!(Settings { reviewer: Reviewer::Service, ..s }.apply(&c).api_key_env, "K");
    }

    #[test]
    fn service_reviewer_follows_speaker_provider_switch() {
        let tmp = tempfile::tempdir().unwrap();
        let mut c = cfg(
            tmp.path(),
            "[evolve]\nbase_url = 'https://api.openuncensored.com/v1'\nmodel = 'glm-flash'\napi_key_env = 'OU_API_KEY'",
        );
        // Active speaker switched to OpenScale (different host from [evolve]).
        c.llm.base_url = "https://api.openscale.so/v1".into();
        c.llm.model = "deepseek/deepseek-v4.1-flash".into();
        c.llm.api_key_env = "OPENSCALE_API_KEY".into();
        let applied = Settings { reviewer: Reviewer::Service, idle: true, auto_apply: true, ..Default::default() }.apply(&c);
        assert_eq!(applied.base_url, "https://api.openscale.so/v1");
        assert_eq!(applied.model, "deepseek/deepseek-v4.1-flash");
        assert_eq!(applied.api_key_env, "OPENSCALE_API_KEY");
        let helper = helper_config(&applied, &c.llm).unwrap();
        assert_eq!((helper.base_url.as_str(), helper.model.as_str()), ("https://api.openscale.so/v1", "deepseek/deepseek-v4.1-flash"));

        // Active speaker switched to local port 8081.
        c.llm.base_url = "http://127.0.0.1:8081/v1".into();
        c.llm.model = "minicpm-o-5.5-uncensored".into();
        c.llm.api_key_env = "NOVA_LOCAL_LLM_KEY".into();
        let local = Settings { reviewer: Reviewer::Service, idle: true, auto_apply: true, ..Default::default() }.apply(&c);
        assert_eq!(local.base_url, "http://127.0.0.1:8081/v1");
        assert_eq!(local.model, "minicpm-o-5.5-uncensored");
        assert!(helper_config(&local, &c.llm).is_ok());
    }

    #[test]
    fn only_this_computer_can_be_typed_in() {
        let tmp = tempfile::tempdir().unwrap();
        let c = cfg(tmp.path(), "");
        let at = |address: &str| Settings { reviewer: Reviewer::Local, address: address.into(), model: "qwen".into(), idle: false, auto_apply: false }.save(&c);
        for ok in ["127.0.0.1:8080", "http://localhost:8080/", "http://127.0.0.1:8080/v1", "http://[::1]:9/v1"] { assert!(at(ok).unwrap().address.ends_with("/v1"), "{ok}"); }
        let kept = Settings::load(&c).0;
        for bad in ["", "https://api.example.org/v1", "https://api.typesafe.ai/v1", "http://127.0.0.1.evil.net/v1", "http://127.0.0.1@evil.net/v1", "http://192.168.1.5:8080", "file:///etc/passwd"] {
            assert!(at(bad).is_err(), "{bad}");
        }
        assert!(Settings { model: " ".into(), ..kept.clone() }.save(&c).is_err());
        assert_eq!(Settings::load(&c).0, kept, "a refused choice changes nothing");
        // TypeSafe is refused also when she talks with it.
        let mut ts = c.clone();
        ts.llm.base_url = "https://api.typesafe.ai/v1".into();
        assert!(Settings { reviewer: Reviewer::Service, ..Default::default() }.save(&ts).is_err() && service(&ts).is_err());
    }
}
