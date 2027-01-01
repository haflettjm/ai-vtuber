//! The models Nova can run on, and the switch between them on the console. `[llm]` in the config is
//! the first one; every `[[brains]]` adds one. The choice holds for her replies, her thinking and
//! new moves, and it is kept beside her memory. A model that fails is never swapped for another by
//! itself: words meant for this computer must not go to a service, or the other way round.

use super::{is_local_url, ChatReply, Llm, LlmConfig, Msg, OpenAiCompat};
use crate::config::Config;
use anyhow::{anyhow, bail, Result};
use futures::future::BoxFuture;
use serde::Deserialize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The file beside the memory database that holds the key of the chosen model.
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
    pub llm: LlmConfig,
}

/// All models and which one is in use.
pub struct Brains {
    list: Vec<BrainChoice>,
    /// The place in `list` of the model in use.
    at: AtomicUsize,
    file: PathBuf,
}

/// The host name alone, without any user name or key in the address.
fn host(url: &str) -> String { reqwest::Url::parse(url).ok().and_then(|u| u.host_str().map(String::from)).unwrap_or_default() }

impl Brains {
    /// Reads the choices and the one picked last. An added model that cannot work is left out.
    pub fn open(cfg: &Config) -> Arc<Self> {
        let place = if is_local_url(&cfg.llm.base_url) { "On this computer.".to_string() } else { format!("Online, through {}.", host(&cfg.llm.base_url)) };
        let mut list = vec![BrainChoice { key: FIRST.into(), label: cfg.llm.model.clone(), note: place, thinks: false, llm: cfg.llm.clone() }];
        if cfg.llm.backend == "api" {
            for b in &cfg.brains {
                let taken = b.key.trim().is_empty() || list.iter().any(|l| l.key == b.key);
                let bad = if taken { Some("its key is empty or used twice".to_string()) } else { OpenAiCompat::from_env(&b.llm).err().map(|e| e.to_string()) };
                match bad {
                    Some(why) => eprintln!("Model \"{}\" left out: {why}", b.label),
                    None => list.push(b.clone()),
                }
            }
        }
        let file = std::path::Path::new(&cfg.brain.memory_db).with_file_name(FILE);
        let picked = std::fs::read_to_string(&file).unwrap_or_default();
        let at = list.iter().position(|b| b.key == picked.trim()).unwrap_or(0);
        Arc::new(Self { list, at: at.into(), file })
    }

    /// Makes these the choices the console shows.
    pub fn share(self: &Arc<Self>) { *NOW.lock().unwrap() = Some(self.clone()); }

    /// The choices of the running program. `None` in tools and tests, where nothing is shared.
    pub fn shared() -> Option<Arc<Self>> { NOW.lock().unwrap().clone() }

    /// Every choice. The first is the one from `[llm]`.
    pub fn list(&self) -> &[BrainChoice] { &self.list }

    /// The model in use.
    pub fn now(&self) -> &BrainChoice { &self.list[self.at.load(Relaxed)] }

    /// One client per model, each with the settings of `job`. Calls go to the chosen one.
    pub fn client(self: &Arc<Self>, job: impl Fn(&BrainChoice) -> LlmConfig) -> Result<Arc<dyn Llm>> {
        let each = self.list.iter().map(|b| Ok(Arc::new(OpenAiCompat::from_env(&job(b))?) as Arc<dyn Llm>)).collect::<Result<_>>()?;
        Ok(Arc::new(Switched { brains: self.clone(), each }))
    }

    /// Changes the model after its server said that it has it. Otherwise nothing changes.
    pub async fn choose(&self, key: &str) -> Result<&BrainChoice> {
        let i = self.list.iter().position(|b| b.key == key).ok_or_else(|| anyhow!("There is no such model."))?;
        let b = &self.list[i];
        let models = tokio::time::timeout(PATIENCE, OpenAiCompat::from_env(&b.llm)?.models()).await;
        let Ok(Ok(models)) = models else {
            if let Ok(Err(e)) = models { eprintln!("Model {}: {e:#}", b.label); }
            bail!("{} did not answer. {}", b.label, if is_local_url(&b.llm.base_url) { "Check that its model server is running." } else { "Try again in a moment." });
        };
        if !models.contains(&b.llm.model) { bail!("The server has no model named {}.", b.llm.model); }
        std::fs::write(&self.file, &b.key)?;
        self.at.store(i, Relaxed);
        Ok(b)
    }
}

/// The settings of the model she talks with now.
pub fn talking(first: &LlmConfig) -> LlmConfig { Brains::shared().map_or_else(|| first.clone(), |b| b.now().llm.clone()) }

/// The `Llm` that [`Brains::client`] hands out. It picks the model at the start of every call.
/// Every method of `Llm` must be passed on here, also those with a default.
struct Switched { brains: Arc<Brains>, each: Vec<Arc<dyn Llm>> }

impl Switched {
    fn now(&self) -> &Arc<dyn Llm> { &self.each[self.brains.at.load(Relaxed)] }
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
}
