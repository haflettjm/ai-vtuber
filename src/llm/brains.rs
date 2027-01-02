//! The models Nova can run on, and the switch between them on the console. `[llm]` in the config is
//! the first one; every `[[brains]]` adds one. The choice holds for her replies, her thinking and
//! new moves, and it is kept beside her memory. A model that fails is never swapped for another by
//! itself: words meant for this computer must not go to a service, or the other way round.

use super::{is_local_url, ChatReply, Llm, LlmConfig, Msg, OpenAiCompat};
use crate::config::Config;
use anyhow::{anyhow, bail, Result};
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Allowed thinking effort levels shown in the console.
pub const EFFORTS: [&str; 4] = ["off", "low", "medium", "high"];

/// Normalizes a thinking effort label (`none` maps to `off`).
pub fn normalize_effort(raw: &str) -> Result<String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "off" | "none" => Ok("off".into()),
        "low" => Ok("low".into()),
        "medium" => Ok("medium".into()),
        "high" => Ok("high".into()),
        "xhigh" => Ok("xhigh".into()),
        _ => bail!("Thinking effort must be off, low, medium, or high."),
    }
}

/// Independent model slots that can each pick their own entry from `Brains`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrainRole {
    Speaker,
    Thinker,
    Vision,
}

impl BrainRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Speaker => "speaker",
            Self::Thinker => "thinker",
            Self::Vision => "vision",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct SavedChoices {
    #[serde(default)]
    speaker: String,
    #[serde(default)]
    thinker: String,
    #[serde(default)]
    vision: String,
    #[serde(default)]
    efforts: BTreeMap<String, String>,
}

/// The file beside the memory database that holds the chosen model keys.
const FILE: &str = "brain-choice";
/// The key of the model in `[llm]`.
const FIRST: &str = "main";
/// How long the server of a model has to answer before the switch is refused.
const PATIENCE: Duration = Duration::from_secs(8);
/// The choices of the running program, for the console and for new moves.
static NOW: Mutex<Option<Arc<Brains>>> = Mutex::new(None);

/// One model that can be chosen: an entry of `[[brains]]`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BrainChoice {
    /// The name used in files and requests. `main` is taken by `[llm]`.
    pub key: String,
    /// Name on the console.
    pub label: String,
    /// One line below the name.
    pub note: String,
    /// The model reasons before it answers, but only for her own thinking, never for a reply.
    pub thinks: bool,
    /// Optional separate model id for the background thinker on the same endpoint.
    #[serde(default)]
    pub thinker_model: String,
    /// Optional reasoning effort override for the background thinker.
    #[serde(default)]
    pub thinker_effort: String,
    pub llm: LlmConfig,
}

impl BrainChoice {
    /// Whether this model choice accepts image inputs.
    pub fn has_vision(&self) -> bool {
        let v = self.llm.vision.trim();
        v.eq_ignore_ascii_case("on") || (!v.eq_ignore_ascii_case("off") && is_local_url(&self.llm.base_url))
    }
}

/// All models and which one is in use for each role.
pub struct Brains {
    list: Vec<BrainChoice>,
    speaker_at: AtomicUsize,
    thinker_at: AtomicUsize,
    vision_at: AtomicUsize,
    default_thinker_effort: String,
    efforts: Mutex<BTreeMap<String, String>>,
    file: PathBuf,
}

/// The host name alone, without any user name or key in the address.
fn host(url: &str) -> String { reqwest::Url::parse(url).ok().and_then(|u| u.host_str().map(String::from)).unwrap_or_default() }

impl Brains {
    /// Reads the choices and the ones picked last. An added model that cannot work is left out.
    pub fn open(cfg: &Config) -> Arc<Self> {
        let is_openscale_two_speed = cfg.llm.base_url.to_ascii_lowercase().contains("openscale.so")
            && !cfg.brain.thinker_effort.trim().is_empty()
            && cfg.brain.thinker_effort.trim() != "off";
        let (label, note) = if cfg.llm.base_url.to_ascii_lowercase().contains("openscale.so") {
            (
                format!("OpenScale {}", cfg.llm.model),
                format!("Online, through {}.", host(&cfg.llm.base_url)),
            )
        } else {
            let place = if is_local_url(&cfg.llm.base_url) { "On this computer.".to_string() } else { format!("Online, through {}.", host(&cfg.llm.base_url)) };
            (cfg.llm.model.clone(), place)
        };
        let mut list = vec![BrainChoice {
            key: FIRST.into(),
            label,
            note,
            thinks: is_openscale_two_speed,
            thinker_model: String::new(),
            thinker_effort: if is_openscale_two_speed { cfg.brain.thinker_effort.clone() } else { String::new() },
            llm: cfg.llm.clone(),
        }];
        if cfg.llm.backend == "api" {
            for b in &cfg.brains {
                let taken = b.key.trim().is_empty() || list.iter().any(|l| l.key == b.key);
                let bad = if taken { Some("its key is empty or used twice".to_string()) } else { OpenAiCompat::from_env_lazy(&b.llm).err().map(|e| e.to_string()) };
                match bad {
                    Some(why) => eprintln!("Model \"{}\" left out: {why}", b.label),
                    None => list.push(b.clone()),
                }
            }
        }
        let file = std::path::Path::new(&cfg.brain.memory_db).with_file_name(FILE);
        let raw = std::fs::read_to_string(&file).unwrap_or_default();
        let trimmed = raw.trim();
        let first_vision = list.iter().position(BrainChoice::has_vision).unwrap_or(0);
        let default_thinker_effort = normalize_effort(&cfg.brain.thinker_effort).unwrap_or_else(|_| "medium".into());
        let mut efforts = BTreeMap::new();
        let (speaker_at, thinker_at, vision_at) = if let Ok(saved) = serde_json::from_str::<SavedChoices>(trimmed) {
            let find = |k: &str, fallback: usize| list.iter().position(|b| b.key == k.trim()).unwrap_or(fallback);
            let s = find(&saved.speaker, 0);
            let t = find(&saved.thinker, s);
            let v = list.iter().position(|b| b.key == saved.vision.trim() && b.has_vision()).unwrap_or(first_vision);
            for (k, v) in saved.efforts {
                if let Ok(norm) = normalize_effort(&v) {
                    efforts.insert(k, norm);
                }
            }
            (s, t, v)
        } else {
            let at = list.iter().position(|b| b.key == trimmed).unwrap_or(0);
            let v = if list[at].has_vision() { at } else { first_vision };
            (at, at, v)
        };
        Arc::new(Self {
            list,
            speaker_at: speaker_at.into(),
            thinker_at: thinker_at.into(),
            vision_at: vision_at.into(),
            default_thinker_effort,
            efforts: Mutex::new(efforts),
            file,
        })
    }

    /// Makes these the choices the console shows.
    pub fn share(self: &Arc<Self>) { *NOW.lock().unwrap() = Some(self.clone()); }

    /// The choices of the running program. `None` in tools and tests, where nothing is shared.
    pub fn shared() -> Option<Arc<Self>> { NOW.lock().unwrap().clone() }

    /// Every choice. The first is the one from `[llm]`.
    pub fn list(&self) -> &[BrainChoice] { &self.list }

    fn slot(&self, role: BrainRole) -> &AtomicUsize {
        match role {
            BrainRole::Speaker => &self.speaker_at,
            BrainRole::Thinker => &self.thinker_at,
            BrainRole::Vision => &self.vision_at,
        }
    }

    /// The speaker model in use.
    pub fn now(&self) -> &BrainChoice { self.now_for(BrainRole::Speaker) }

    /// The model in use for a specific role.
    pub fn now_for(&self, role: BrainRole) -> &BrainChoice { &self.list[self.slot(role).load(Relaxed)] }

    /// True when Speaker and Vision point to the same model choice.
    pub fn same_speaker_and_vision(&self) -> bool {
        self.speaker_at.load(Relaxed) == self.vision_at.load(Relaxed)
    }

    /// One client per model bound to the speaker slot.
    pub fn client(self: &Arc<Self>, job: impl Fn(&BrainChoice) -> LlmConfig) -> Result<Arc<dyn Llm>> {
        self.client_for(BrainRole::Speaker, job)
    }

    /// One client per model bound to `role`. Calls go to whichever model is active for `role`.
    pub fn client_for(self: &Arc<Self>, role: BrainRole, job: impl Fn(&BrainChoice) -> LlmConfig) -> Result<Arc<dyn Llm>> {
        let each = self.list.iter().map(|b| Ok(Arc::new(OpenAiCompat::from_env_lazy(&job(b))?) as Arc<dyn Llm>)).collect::<Result<_>>()?;
        Ok(Arc::new(Switched { brains: self.clone(), role, each }))
    }

    fn default_effort_for(&self, role: BrainRole, choice: &BrainChoice) -> String {
        match role {
            BrainRole::Speaker => normalize_effort(&choice.llm.reasoning_effort).unwrap_or_else(|_| "off".into()),
            BrainRole::Thinker => {
                if !choice.thinker_effort.trim().is_empty() {
                    normalize_effort(&choice.thinker_effort).unwrap_or_else(|_| "medium".into())
                } else if choice.thinks || !is_local_url(&choice.llm.base_url) {
                    self.default_thinker_effort.clone()
                } else {
                    "off".into()
                }
            }
            BrainRole::Vision => "off".into(),
        }
    }

    /// Configured thinking effort for a specific `(role, model_key)` pair.
    pub fn effort_for_choice(&self, role: BrainRole, key: &str) -> Option<String> {
        let choice = self.list.iter().find(|b| b.key == key)?;
        let map_key = format!("{}:{key}", role.as_str());
        Some(self.efforts.lock().unwrap().get(&map_key).cloned().unwrap_or_else(|| self.default_effort_for(role, choice)))
    }

    /// Active thinking effort for `role` on its currently selected model.
    pub fn effort_for(&self, role: BrainRole) -> String {
        let key = &self.now_for(role).key;
        self.effort_for_choice(role, key).unwrap_or_else(|| "off".into())
    }

    /// Saves a thinking effort override for `(role, key)` (defaults to the active model for `role`).
    pub fn set_effort(&self, role: BrainRole, key: Option<&str>, effort: &str) -> Result<String> {
        let norm = normalize_effort(effort)?;
        let target_key = key
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| self.now_for(role).key.clone());
        let Some(choice) = self.list.iter().find(|b| b.key == target_key) else {
            bail!("There is no such model.");
        };
        if role == BrainRole::Vision && !choice.has_vision() {
            bail!("{} does not support vision.", choice.label);
        }
        self.efforts.lock().unwrap().insert(format!("{}:{target_key}", role.as_str()), norm.clone());
        self.save_choices()?;
        Ok(norm)
    }

    /// One client per model bound to `role` that resolves the active thinking effort on every call.
    pub fn client_for_dynamic(
        self: &Arc<Self>,
        role: BrainRole,
        job: impl Fn(&BrainChoice, &str) -> LlmConfig + Send + Sync + 'static,
    ) -> Result<Arc<dyn Llm>> {
        let each = self
            .list
            .iter()
            .map(|b| {
                let eff = self.default_effort_for(role, b);
                Ok(Arc::new(OpenAiCompat::from_env_lazy(&job(b, &eff))?))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Arc::new(DynamicSwitched { brains: self.clone(), role, each, job: Box::new(job) }))
    }

    fn save_choices(&self) -> Result<()> {
        let saved = SavedChoices {
            speaker: self.now_for(BrainRole::Speaker).key.clone(),
            thinker: self.now_for(BrainRole::Thinker).key.clone(),
            vision: self.now_for(BrainRole::Vision).key.clone(),
            efforts: self.efforts.lock().unwrap().clone(),
        };
        if let Some(parent) = self.file.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::write(&self.file, serde_json::to_string(&saved)?)?;
        Ok(())
    }

    async fn check_model(&self, role: BrainRole, key: &str) -> Result<(usize, &BrainChoice)> {
        let i = self.list.iter().position(|b| b.key == key).ok_or_else(|| anyhow!("There is no such model."))?;
        let b = &self.list[i];
        if role == BrainRole::Vision && !b.has_vision() {
            bail!("{} does not support vision.", b.label);
        }
        let models = tokio::time::timeout(PATIENCE, OpenAiCompat::from_env_lazy(&b.llm)?.models()).await;
        let Ok(Ok(models)) = models else {
            if let Ok(Err(e)) = models {
                let msg = format!("{e:#}");
                eprintln!("Model {}: {msg}", b.label);
                if msg.contains("runtime.env") || msg.contains("environment variable") {
                    bail!("{msg}");
                }
            }
            bail!("{} did not answer. {}", b.label, if is_local_url(&b.llm.base_url) { "Check that its model server is running." } else { "Try again in a moment." });
        };
        let wanted = if role == BrainRole::Thinker && !b.thinker_model.trim().is_empty() {
            b.thinker_model.trim()
        } else {
            b.llm.model.as_str()
        };
        if !models.contains(&wanted.to_string()) && !models.contains(&b.llm.model) {
            bail!("The server has no model named {}.", wanted);
        }
        Ok((i, b))
    }

    /// Changes speaker and thinker (and vision when capable) after the server confirms it has the model.
    pub async fn choose(&self, key: &str) -> Result<&BrainChoice> {
        let (i, b) = self.check_model(BrainRole::Speaker, key).await?;
        self.speaker_at.store(i, Relaxed);
        self.thinker_at.store(i, Relaxed);
        if b.has_vision() {
            self.vision_at.store(i, Relaxed);
        }
        self.save_choices()?;
        Ok(b)
    }

    /// Changes only one role's model after its server confirms availability.
    pub async fn choose_role(&self, role: BrainRole, key: &str) -> Result<&BrainChoice> {
        let (i, b) = self.check_model(role, key).await?;
        self.slot(role).store(i, Relaxed);
        self.save_choices()?;
        Ok(b)
    }
}

/// The settings of the model she talks with now.
pub fn talking(first: &LlmConfig) -> LlmConfig {
    Brains::shared().map_or_else(|| first.clone(), |b| {
        let mut llm = b.now().llm.clone();
        llm.reasoning_effort = b.effort_for(BrainRole::Speaker);
        llm
    })
}

/// The `Llm` that [`Brains::client`] hands out. It picks the model at the start of every call.
/// Every method of `Llm` must be passed on here, also those with a default.
struct Switched { brains: Arc<Brains>, role: BrainRole, each: Vec<Arc<dyn Llm>> }

impl Switched {
    fn now(&self) -> &Arc<dyn Llm> { &self.each[self.brains.slot(self.role).load(Relaxed)] }
}

impl Llm for Switched {
    fn chat(&self, messages: Vec<Msg>, json: bool) -> BoxFuture<'_, Result<ChatReply>> { self.now().chat(messages, json) }
    fn chat_stream(&self, messages: Vec<Msg>, json: bool, on_delta: Box<dyn FnMut(&str) + Send>) -> BoxFuture<'_, Result<ChatReply>> {
        self.now().chat_stream(messages, json, on_delta)
    }
    fn sees(&self) -> BoxFuture<'_, Result<(), String>> { self.now().sees() }
    fn idle(&self) -> Option<Duration> { self.now().idle() }
    fn warm(&self, messages: Vec<Msg>) -> BoxFuture<'_, Result<()>> { self.now().warm(messages) }
}

type DynamicJob = Box<dyn Fn(&BrainChoice, &str) -> LlmConfig + Send + Sync>;

struct DynamicSwitched {
    brains: Arc<Brains>,
    role: BrainRole,
    each: Vec<Arc<OpenAiCompat>>,
    job: DynamicJob,
}

impl DynamicSwitched {
    fn current(&self) -> (&Arc<OpenAiCompat>, LlmConfig) {
        let i = self.brains.slot(self.role).load(Relaxed);
        let choice = &self.brains.list[i];
        let effort = self.brains.effort_for_choice(self.role, &choice.key).unwrap_or_else(|| "off".into());
        (&self.each[i], (self.job)(choice, &effort))
    }
}

impl Llm for DynamicSwitched {
    fn chat(&self, messages: Vec<Msg>, json: bool) -> BoxFuture<'_, Result<ChatReply>> {
        let (client, cfg) = self.current();
        let client = client.clone();
        Box::pin(async move { client.chat_with_cfg(&cfg, messages, json).await })
    }
    fn chat_stream(&self, messages: Vec<Msg>, json: bool, on_delta: Box<dyn FnMut(&str) + Send>) -> BoxFuture<'_, Result<ChatReply>> {
        let (client, cfg) = self.current();
        let client = client.clone();
        Box::pin(async move { client.chat_stream_with_cfg(&cfg, messages, json, on_delta).await })
    }
    fn sees(&self) -> BoxFuture<'_, Result<(), String>> {
        let i = self.brains.slot(self.role).load(Relaxed);
        self.each[i].sees()
    }
    fn idle(&self) -> Option<Duration> {
        let i = self.brains.slot(self.role).load(Relaxed);
        self.each[i].idle()
    }
    fn warm(&self, messages: Vec<Msg>) -> BoxFuture<'_, Result<()>> {
        let i = self.brains.slot(self.role).load(Relaxed);
        self.each[i].warm(messages)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{routing::{get, post}, Json, Router};
    use serde_json::json;

    async fn server(model: &'static str) -> String {
        let app = Router::new()
            .route("/v1/models", get(move || async move { Json(json!({"data": [{"id": model}]})) }))
            .route("/v1/chat/completions", post(move || async move { Json(json!({"choices": [{"message": {"content": model}}]})) }));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        url
    }

    #[tokio::test]
    async fn a_choice_moves_every_client_and_outlives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (server("a").await, server("b").await);
        let cfg: Config = toml::from_str(&format!(
            "[llm]\nbase_url='{a}'\nmodel='a'\n[brain]\nmemory_db='{}'\n\
             [[brains]]\nkey='b'\nlabel='B'\nthinks=true\n[brains.llm]\nbase_url='{b}'\nmodel='b'\n\
             [[brains]]\nkey='gone'\nlabel='Gone'\n[brains.llm]\nbase_url='http://127.0.0.1:9/v1'\nmodel='x'\n\
             [[brains]]\nkey='other'\nlabel='Other'\n[brains.llm]\nbase_url='{b}'\nmodel='not there'\n\
             [[brains]]\nkey='b'\nlabel='Twice'\n", dir.path().join("memory.db").display())).unwrap();
        let brains = Brains::open(&cfg);
        assert_eq!(brains.list().iter().map(|b| b.key.as_str()).collect::<Vec<_>>(), ["main", "b", "gone", "other"]);
        let (talk, think) = (brains.client(|b| b.llm.clone()).unwrap(), brains.client(|b| b.llm.clone()).unwrap());
        let ask = |l: Arc<dyn Llm>| async move { l.chat(vec![Msg::user("hi")], false).await.unwrap().text };
        assert_eq!(ask(talk.clone()).await, "a");
        assert_eq!(brains.choose("b").await.unwrap().label, "B");
        assert_eq!((ask(talk).await, ask(think).await), ("b".into(), "b".into()));
        for (key, why) in [("gone", "did not answer"), ("other", "no model named"), ("?", "no such model")] {
            assert!(brains.choose(key).await.err().unwrap().to_string().contains(why));
        }
        assert_eq!((brains.now().key.as_str(), Brains::open(&cfg).now().key.as_str()), ("b", "b"));
    }

    #[tokio::test]
    async fn separate_roles_switch_independently_and_persist() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b, v) = (server("a").await, server("b").await, server("v").await);
        let cfg: Config = toml::from_str(&format!(
            "[llm]\nbase_url='{a}'\nmodel='a'\nvision='off'\n[brain]\nmemory_db='{}'\n\
             [[brains]]\nkey='b'\nlabel='B'\nthinks=true\n[brains.llm]\nbase_url='{b}'\nmodel='b'\nvision='off'\n\
             [[brains]]\nkey='v'\nlabel='V'\n[brains.llm]\nbase_url='{v}'\nmodel='v'\nvision='on'\n",
            dir.path().join("memory.db").display()
        )).unwrap();
        let brains = Brains::open(&cfg);
        let speaker = brains.client_for(BrainRole::Speaker, |x| x.llm.clone()).unwrap();
        let thinker = brains.client_for(BrainRole::Thinker, |x| x.llm.clone()).unwrap();
        let vision = brains.client_for(BrainRole::Vision, |x| x.llm.clone()).unwrap();
        let ask = |l: Arc<dyn Llm>| async move { l.chat(vec![Msg::user("hi")], false).await.unwrap().text };
        assert_eq!(ask(speaker.clone()).await, "a");
        assert_eq!(ask(vision.clone()).await, "v");
        assert!(brains.choose_role(BrainRole::Vision, "b").await.err().unwrap().to_string().contains("does not support vision"));
        brains.choose_role(BrainRole::Thinker, "b").await.unwrap();
        assert_eq!(ask(speaker.clone()).await, "a");
        assert_eq!(ask(thinker.clone()).await, "b");
        assert_eq!(ask(vision.clone()).await, "v");
        assert!(!brains.same_speaker_and_vision());
        let reopened = Brains::open(&cfg);
        assert_eq!(reopened.now_for(BrainRole::Speaker).key, "main");
        assert_eq!(reopened.now_for(BrainRole::Thinker).key, "b");
        assert_eq!(reopened.now_for(BrainRole::Vision).key, "v");
    }

    #[tokio::test]
    async fn per_model_efforts_persist_and_switch_dynamically() {
        let dir = tempfile::tempdir().unwrap();
        let a = server("a").await;
        let b = server("b").await;
        let cfg: Config = toml::from_str(&format!(
            "[llm]\nbase_url='{a}'\nmodel='a'\nreasoning_effort='off'\n[brain]\nmemory_db='{}'\nthinker_effort='medium'\n\
             [[brains]]\nkey='b'\nlabel='B'\nthinks=true\n[brains.llm]\nbase_url='{b}'\nmodel='b'\nreasoning_effort='low'\n",
            dir.path().join("memory.db").display()
        )).unwrap();
        let brains = Brains::open(&cfg);
        assert_eq!(brains.effort_for_choice(BrainRole::Speaker, "main").as_deref(), Some("off"));
        assert_eq!(brains.effort_for_choice(BrainRole::Speaker, "b").as_deref(), Some("low"));
        assert_eq!(brains.effort_for_choice(BrainRole::Thinker, "main").as_deref(), Some("off"));
        assert_eq!(brains.effort_for_choice(BrainRole::Thinker, "b").as_deref(), Some("medium"));
        assert_eq!(brains.set_effort(BrainRole::Speaker, Some("main"), "high").unwrap(), "high");
        assert_eq!(brains.set_effort(BrainRole::Thinker, Some("b"), "off").unwrap(), "off");
        assert!(brains.set_effort(BrainRole::Speaker, Some("main"), "invalid").is_err());

        let reopened = Brains::open(&cfg);
        assert_eq!(reopened.effort_for_choice(BrainRole::Speaker, "main").as_deref(), Some("high"));
        assert_eq!(reopened.effort_for_choice(BrainRole::Speaker, "b").as_deref(), Some("low"));
        assert_eq!(reopened.effort_for_choice(BrainRole::Thinker, "b").as_deref(), Some("off"));

        let dyn_spk = reopened.client_for_dynamic(BrainRole::Speaker, |c, eff| LlmConfig {
            reasoning_effort: eff.into(),
            ..c.llm.clone()
        }).unwrap();
        assert_eq!(dyn_spk.chat(vec![Msg::user("hi")], false).await.unwrap().text, "a");
    }
}
