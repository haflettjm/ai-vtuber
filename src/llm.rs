//! Chat client for any OpenAI-compatible API (local llama-server by default) and Codex CLI.
//! Any API key is read from the environment variable named in config, never from files.
//!
//! [`Llm`] is what the rest of the program talks to. [`OpenAiCompat`] and [`CodexCli`] implement
//! it, and [`brains`] puts several models behind one `Llm` so that the console can switch.
//! [`build_chat_body`] is the one place that knows what each kind of server wants.

pub mod brains;

use anyhow::{anyhow, bail, Context, Result};
use crate::{thoughts, usage};
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

/// The `[llm]` part of the config. An unknown key is an error, so that a typo is noticed.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LlmConfig {
    /// "api" = OpenAI-compatible HTTP API; "codex-cli" = locked-down Codex CLI.
    pub backend: String,
    /// With the `/v1`, without a slash at the end.
    pub base_url: String,
    pub model: String,
    /// Name of the environment variable holding the API key (empty for keyless local servers).
    pub api_key_env: String,
    /// Speaker reasoning effort: off, low, medium, high (or minimal for codex-cli). Qwen models
    /// also take xhigh, and treat medium as low.
    pub reasoning_effort: String,
    /// Optional per-request reasoning budget (TabbyAPI); 0 ends reasoning immediately.
    pub reasoning_budget_tokens: Option<i32>,
    pub temperature: f32,
    /// The longest reply, in tokens, with any reasoning.
    pub max_tokens: u32,
    /// For the whole request, in seconds. A local model that has to load first gets more.
    pub timeout_s: u64,
    /// The slot of llama-server to use, so that its prompt cache is not pushed out by other jobs.
    /// Only sent to a local server.
    #[serde(default)]
    pub slot_id: Option<i32>,
    /// Wake a local model after this long without use, before someone waits for it (0 = never).
    /// Keep it below the time after which the model server unloads the model.
    pub warm_idle_s: u64,
    /// Pictures in chat: "auto" asks a local server whether its model can see, "on", "off".
    pub vision: String,
    /// The model takes instructions only at the start. Later ones go in as notes from the user side.
    pub one_system: bool,
    /// Sent as is with every request, for options only one provider has.
    pub extra_body: serde_json::Map<String, Value>,
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            backend: "api".into(),
            base_url: "http://127.0.0.1:8080/v1".into(),
            model: "qwen4-35b-a3b-uncensored".into(),
            api_key_env: String::new(),
            reasoning_effort: "off".into(),
            reasoning_budget_tokens: None,
            temperature: 0.8,
            max_tokens: 600,
            timeout_s: 30,
            slot_id: None,
            warm_idle_s: 480,
            vision: "auto".into(),
            one_system: false,
            extra_body: Default::default(),
        }
    }
}

/// One message of a chat.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Msg {
    /// `system`, `user` or `assistant`.
    pub role: String,
    pub content: String,
    /// Pictures as data URLs, sent with this message only.
    #[serde(skip)]
    pub pictures: Vec<std::sync::Arc<str>>,
}

impl Msg {
    /// Instructions, or notes from the program.
    pub fn system(c: impl Into<String>) -> Self {
        Self { role: "system".into(), content: c.into(), pictures: vec![] }
    }
    /// Something said to her.
    pub fn user(c: impl Into<String>) -> Self {
        Self { role: "user".into(), content: c.into(), pictures: vec![] }
    }
    /// Something she said.
    pub fn assistant(c: impl Into<String>) -> Self {
        Self { role: "assistant".into(), content: c.into(), pictures: vec![] }
    }
}

/// The answer of a model.
#[derive(Debug, Clone, Default)]
pub struct ChatReply {
    /// Without the reasoning and without code fences.
    pub text: String,
    /// 0 when the server did not report it. So is `completion_tokens`.
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    /// From the request to the end of the answer.
    pub secs: f64,
}

/// A language model. Shared between tasks, so every method takes `&self`.
pub trait Llm: Send + Sync {
    /// `json` asks the model for a single JSON object.
    fn chat(&self, messages: Vec<Msg>, json: bool) -> BoxFuture<'_, Result<ChatReply>>;

    /// Streams content deltas as they arrive; defaults to a single `chat` call.
    fn chat_stream(
        &self,
        messages: Vec<Msg>,
        json: bool,
        on_delta: Box<dyn FnMut(&str) + Send>,
    ) -> BoxFuture<'_, Result<ChatReply>> {
        Box::pin(async move {
            let mut cb = on_delta;
            let r = self.chat(messages, json).await?;
            if !r.text.is_empty() {
                cb(&r.text);
            }
            Ok(r)
        })
    }

    /// Whether this model can look at pictures, or the reason to show when it cannot.
    fn sees(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async { Err("Nova's model reads text only.".to_string()) })
    }

    /// Time since a local model last answered, Duration::MAX if it never did. None when
    /// that says nothing, as for a remote API.
    fn idle(&self) -> Option<Duration> { None }

    /// Makes a local model load itself and remember the start of the prompt. Backends that
    /// could cost money do nothing.
    fn warm(&self, _messages: Vec<Msg>) -> BoxFuture<'_, Result<()>> { Box::pin(async { Ok(()) }) }
}

/// A server that is still loading its model says 503. Longest time to wait for it.
const LOADING_WAIT: Duration = Duration::from_secs(40);

/// A client for one model on one server.
pub struct OpenAiCompat {
    http: reqwest::Client,
    cfg: LlmConfig,
    key: String,
    /// When the model last gave an answer. Tells how likely it is that a local one was unloaded.
    last_answer: std::sync::Mutex<Option<Instant>>,
    /// Cached result of checking whether the configured model supports image inputs.
    vision_cache: std::sync::Mutex<Option<Result<(), String>>>,
}

/// Whether an API address is on this computer. An address with a user name in it is not: what comes
/// before the `@` could be made to look local.
pub fn is_local_url(base_url: &str) -> bool {
    let lower = base_url.trim().to_ascii_lowercase();
    let rest = lower
        .strip_prefix("http://")
        .or_else(|| lower.strip_prefix("https://"))
        .unwrap_or(&lower);
    if rest.split('/').next().unwrap_or("").contains('@') {
        return false;
    }
    let host = rest.split(['/', ':']).next().unwrap_or("");
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

/// Some chat templates refuse a system message that is not the first one. The ones right after the
/// first join it, later ones keep their place, marked so that nobody seems to have said them.
fn notes_for_one_system(messages: &[Msg]) -> Vec<Msg> {
    let mut out: Vec<Msg> = Vec::with_capacity(messages.len());
    for m in messages {
        match out.last_mut() {
            Some(first) if m.role == "system" && first.role == "system" => { first.content.push_str("\n\n"); first.content.push_str(&m.content); }
            Some(_) if m.role == "system" => out.push(Msg::user(format!("[Private notes from your own program. Nobody said this.]\n{}", m.content))),
            _ => out.push(m.clone()),
        }
    }
    out
}

/// The request for a chat. Local servers get prompt caching and repetition penalties. Qwen models
/// get their reasoning setting as template arguments, others as `reasoning_effort`. `extra_body`
/// comes last and can replace anything.
///
/// JSON mode is not asked for when a Qwen model reasons, because the two do not go together.
pub fn build_chat_body(cfg: &LlmConfig, messages: &[Msg], json_mode: bool) -> Value {
    let noted;
    let messages = if cfg.one_system { noted = notes_for_one_system(messages); &noted[..] } else { messages };
    let messages: Vec<Value> = messages.iter().map(|m| {
        if m.pictures.is_empty() { return json!(m); }
        let mut parts = vec![json!({"type": "text", "text": m.content})];
        parts.extend(m.pictures.iter().map(|p| json!({"type": "image_url", "image_url": {"url": &**p}})));
        json!({"role": m.role, "content": parts})
    }).collect();
    let mut body = json!({
        "model": cfg.model,
        "messages": messages,
        "temperature": cfg.temperature,
        "max_tokens": cfg.max_tokens,
    });
    if let Some(budget) = cfg.reasoning_budget_tokens {
        body["reasoning_budget_tokens"] = json!(budget);
    }
    let is_openscale = cfg.base_url.to_ascii_lowercase().contains("openscale.so");
    let model_low = cfg.model.to_ascii_lowercase();
    let local_server = is_local_url(&cfg.base_url);
    let local_qwen = local_server && model_low.contains("qwen");
    let bool_only = ["glm-5.3", "kimi-k3.1-pro-abliterated", "ergo", "minimax-m4", "muse-ember"]
        .iter()
        .any(|p| model_low.contains(p));
    let effort = cfg.reasoning_effort.trim().to_ascii_lowercase();
    if json_mode && !(local_qwen && effort != "off") {
        body["response_format"] = json!({"type": "json_object"});
    }
    if local_server {
        body["cache_prompt"] = json!(true);
        if !json_mode {
            body["repeat_penalty"] = json!(1.12);
            body["presence_penalty"] = json!(0.25);
        }
        if let Some(slot) = cfg.slot_id {
            body["id_slot"] = json!(slot);
        }
    }
    if local_qwen {
        let kwargs = match effort.as_str() {
            "off" => Some(json!({"reasoning_effort": "off", "enable_thinking": false})),
            "low" | "medium" => Some(json!({"reasoning_effort": "low"})),
            "high" => Some(json!({"reasoning_effort": "high"})),
            "xhigh" => Some(json!({"reasoning_effort": "xhigh"})),
            _ => None,
        };
        if let Some(k) = kwargs {
            body["chat_template_kwargs"] = k;
        }
    } else if !effort.is_empty() {
        let no_medium = is_openscale
            && ["deepseek-v4.1-flash-abliterated", "glm-5.3", "kimi-k3.1-pro-abliterated"]
                .iter()
                .any(|p| model_low.contains(p));
        if effort == "off" {
            if bool_only {
                body["reasoning"] = json!({"enabled": false});
            } else {
                body["reasoning_effort"] = json!("none");
            }
        } else {
            let mapped = if effort == "medium" && no_medium { "low" } else { effort.as_str() };
            body["reasoning_effort"] = json!(mapped);
        }
    }
    for (name, value) in &cfg.extra_body {
        body[name.as_str()] = value.clone();
    }
    body
}

impl OpenAiCompat {
    /// Builds the client. Fails when a remote API has no key; a local server may have none.
    pub fn from_env(cfg: &LlmConfig) -> Result<Self> {
        let local = is_local_url(&cfg.base_url);
        let key = if cfg.api_key_env.trim().is_empty() {
            if !local {
                bail!("set [llm] api_key_env for remote API URL {}", cfg.base_url);
            }
            String::new()
        } else {
            match crate::config::env_var(&cfg.api_key_env) {
                Some(k) => k,
                None if local => String::new(),
                None => return Err(anyhow!("set the {} environment variable or .env entry to use the LLM", cfg.api_key_env)),
            }
        };
        let http = reqwest::Client::builder().timeout(Duration::from_secs(cfg.timeout_s)).build()?;
        Ok(Self { http, cfg: cfg.clone(), key, last_answer: Default::default(), vision_cache: Default::default() })
    }

    /// Builds a client whose API key may be added later to `runtime.env`. Only rejects a remote
    /// URL that has no `api_key_env` name configured at all.
    pub fn from_env_lazy(cfg: &LlmConfig) -> Result<Self> {
        let local = is_local_url(&cfg.base_url);
        if !local && cfg.api_key_env.trim().is_empty() {
            bail!("set [llm] api_key_env for remote API URL {}", cfg.base_url);
        }
        let key = if cfg.api_key_env.trim().is_empty() {
            String::new()
        } else {
            crate::config::env_var(&cfg.api_key_env).unwrap_or_default()
        };
        let http = reqwest::Client::builder().timeout(Duration::from_secs(cfg.timeout_s)).build()?;
        Ok(Self { http, cfg: cfg.clone(), key, last_answer: Default::default(), vision_cache: Default::default() })
    }

    /// Resolves the bearer token, re-reading env files when unset at startup.
    fn active_key(&self) -> Result<String> {
        if !self.key.is_empty() {
            return Ok(self.key.clone());
        }
        if is_local_url(&self.cfg.base_url) {
            return Ok(String::new());
        }
        let name = self.cfg.api_key_env.trim();
        if let Some(k) = crate::config::env_var(name) {
            return Ok(k);
        }
        bail!("set {name} in container-data/runtime.env")
    }

    /// Sends the request, and waits up to 40 seconds for a local server that is still loading. An
    /// error status is not an error here: the caller reads it.
    async fn send(&self, body: &Value) -> Result<usage::Reply> {
        let started = Instant::now();
        let cold = self.idle().is_some_and(|idle| idle >= crate::warm::COLD_AFTER);
        let key = self.active_key()?;
        loop {
            let mut req = self.http.post(format!("{}/chat/completions", self.cfg.base_url)).json(body);
            if cold {
                // Some servers hold the request while the model loads.
                req = req.timeout(crate::warm::COLD_PATIENCE.max(Duration::from_secs(self.cfg.timeout_s)));
            }
            if !key.is_empty() {
                req = req.bearer_auth(&key);
            }
            let r = usage::send(usage::Call::tokens(&self.cfg.base_url, &self.cfg.model), req).await?;
            let loading = r.status() == reqwest::StatusCode::SERVICE_UNAVAILABLE && is_local_url(&self.cfg.base_url);
            if !loading || started.elapsed() > LOADING_WAIT {
                return Ok(r);
            }
            r.not_run();
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    /// The model is loaded and has answered.
    fn answered(&self) { *self.last_answer.lock().unwrap() = Some(Instant::now()); }

    /// Model ids this key can use (GET /models).
    pub async fn models(&self) -> Result<Vec<String>> {
        let key = self.active_key()?;
        let mut req = self.http.get(format!("{}/models", self.cfg.base_url));
        if !key.is_empty() {
            req = req.bearer_auth(&key);
        }
        let r = usage::send_free(req).await?;
        let status = r.status();
        let body: Value = r.json().await.context("models response")?;
        if !status.is_success() {
            bail!("listing models failed ({status}): {}", body["error"]);
        }
        usage::learn_price(&self.cfg.base_url, &self.cfg.model, &body);
        Ok(body["data"].as_array().into_iter().flatten().filter_map(|m| m["id"].as_str().map(String::from)).collect())
    }

    /// What is left on the provider's account, for providers that tell (GET /credits).
    pub async fn balance(&self) -> Result<Value> {
        let key = self.active_key()?;
        let req = self.http.get(format!("{}/credits", self.cfg.base_url)).bearer_auth(&key).timeout(Duration::from_secs(10));
        let r = usage::send_free(req).await?;
        if r.status() == reqwest::StatusCode::NOT_FOUND {
            bail!("provider does not expose /credits");
        }
        let r = r.error_for_status()?;
        let d = &r.json::<Value>().await?["data"];
        if !d["remaining_usd"].is_number() { bail!("no balance in the answer"); }
        Ok(json!({ "remaining_usd": d["remaining_usd"], "balance_usd": d["balance_usd"], "pending_usd": d["pending_usage_usd"] }))
    }
    /// Sends a non-streaming chat completion using an override config while sharing the HTTP pool.
    pub fn chat_with_cfg<'a>(
        &'a self,
        cfg: &'a LlmConfig,
        messages: Vec<Msg>,
        json_mode: bool,
    ) -> BoxFuture<'a, Result<ChatReply>> {
        Box::pin(async move {
            let body = build_chat_body(cfg, &messages, json_mode);
            let t = Instant::now();
            let mut call = thoughts::Call::start(usage::job_now(), &cfg.model, &body);
            let r = self.send(&body).await.inspect_err(|e| call.failed(format!("{e:#}")))?;
            let status = r.status();
            let v: Value = r.json().await.inspect_err(|e| call.failed(e)).context("chat response")?;
            if !status.is_success() {
                let why = format!("LLM error ({status}): {}", if v["error"].is_null() { &v["detail"] } else { &v["error"] });
                call.failed(&why);
                bail!(why);
            }
            self.answered();
            let message = &v["choices"][0]["message"];
            let finish_reason = v["choices"][0]["finish_reason"].as_str().unwrap_or_default();
            let raw = message["content"].as_str().unwrap_or_default();
            call.answer = raw.into();
            call.reasoning = reasoning_of(message).into();
            call.tokens = (v["usage"]["prompt_tokens"].as_u64().unwrap_or(0), v["usage"]["completion_tokens"].as_u64().unwrap_or(0));
            let text = strip_think_and_fences(raw).to_string();
            if text.trim().is_empty() && finish_reason == "length" && !call.reasoning.is_empty() {
                let why = format!("LLM exhausted max_tokens ({}) during reasoning before producing content", cfg.max_tokens);
                call.failed(&why);
                bail!(why);
            }
            call.done();
            Ok(ChatReply {
                text,
                prompt_tokens: v["usage"]["prompt_tokens"].as_u64().unwrap_or(0),
                completion_tokens: v["usage"]["completion_tokens"].as_u64().unwrap_or(0),
                secs: t.elapsed().as_secs_f64(),
            })
        })
    }

    /// Sends a streaming chat completion using an override config while sharing the HTTP pool.
    pub fn chat_stream_with_cfg<'a>(
        &'a self,
        cfg: &'a LlmConfig,
        messages: Vec<Msg>,
        json_mode: bool,
        mut on_delta: Box<dyn FnMut(&str) + Send>,
    ) -> BoxFuture<'a, Result<ChatReply>> {
        Box::pin(async move {
            let mut body = build_chat_body(cfg, &messages, json_mode);
            body["stream"] = json!(true);
            body["stream_options"] = json!({"include_usage": true});
            let t = Instant::now();
            let mut call = thoughts::Call::start(usage::job_now(), &cfg.model, &body);
            let mut resp = self.send(&body).await.inspect_err(|e| call.failed(format!("{e:#}")))?;
            let status = resp.status();
            if !status.is_success() {
                let err_body = resp.text().await.unwrap_or_default();
                let why = format!("LLM error ({status}): {err_body}");
                call.failed(&why);
                bail!(why);
            }
            let mut line_buf = Vec::<u8>::new();
            let mut filter = ThinkStreamFilter::default();
            let mut full_raw = String::new();
            let mut prompt_tokens = 0u64;
            let mut completion_tokens = 0u64;
            let mut done = false;
            while let Some(chunk) = resp.chunk().await.inspect_err(|e| call.failed(e))? {
                line_buf.extend_from_slice(&chunk);
                let mut consumed = 0usize;
                while let Some(nl) = line_buf[consumed..].iter().position(|&b| b == b'\n') {
                    let line = String::from_utf8_lossy(&line_buf[consumed..consumed + nl]).trim().to_string();
                    consumed += nl + 1;
                    if let Some(ev) = parse_sse_line(&line) {
                        if let Some((pt, ct)) = ev.usage {
                            prompt_tokens = pt;
                            completion_tokens = ct;
                            call.tokens = (pt, ct);
                        }
                        if !ev.reasoning.is_empty() {
                            call.begun();
                            call.reasoning.push_str(&ev.reasoning);
                        }
                        if !ev.delta.is_empty() {
                            if full_raw.is_empty() { self.answered(); }
                            full_raw.push_str(&ev.delta);
                            call.begun();
                            call.answer.push_str(&ev.delta);
                            if let Some(out) = filter.push(&ev.delta) {
                                on_delta(&out);
                            }
                        }
                        if ev.done {
                            done = true;
                            break;
                        }
                    }
                }
                line_buf.drain(..consumed);
                if done {
                    break;
                }
            }
            if !done && !line_buf.is_empty() {
                let line = String::from_utf8_lossy(&line_buf).trim().to_string();
                if let Some(ev) = parse_sse_line(&line) {
                    if let Some((pt, ct)) = ev.usage {
                        prompt_tokens = pt;
                        completion_tokens = ct;
                        call.tokens = (pt, ct);
                    }
                    if !ev.delta.is_empty() {
                        full_raw.push_str(&ev.delta);
                        call.answer.push_str(&ev.delta);
                        if let Some(out) = filter.push(&ev.delta) {
                            on_delta(&out);
                        }
                    }
                }
            }
            if let Some(tail) = filter.flush() {
                on_delta(&tail);
            }
            call.done();
            self.answered();
            let text = strip_think_and_fences(&full_raw).to_string();
            Ok(ChatReply {
                text,
                prompt_tokens,
                completion_tokens,
                secs: t.elapsed().as_secs_f64(),
            })
        })
    }
}

impl Llm for OpenAiCompat {
    fn chat(&self, messages: Vec<Msg>, json_mode: bool) -> BoxFuture<'_, Result<ChatReply>> {
        self.chat_with_cfg(&self.cfg, messages, json_mode)
    }

    fn chat_stream(
        &self,
        messages: Vec<Msg>,
        json_mode: bool,
        on_delta: Box<dyn FnMut(&str) + Send>,
    ) -> BoxFuture<'_, Result<ChatReply>> {
        self.chat_stream_with_cfg(&self.cfg, messages, json_mode, on_delta)
    }

    fn sees(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            match self.cfg.vision.trim() {
                "on" => return Ok(()),
                "off" => return Err("Pictures are switched off in config.toml ([llm] vision).".into()),
                _ => {}
            }
            if let Some(cached) = self.vision_cache.lock().unwrap().clone() {
                return cached;
            }
            let unsure = "Nova could not find out whether her model can look at pictures. If it can, set vision = \"on\" under [llm] in config.toml.";
            if !is_local_url(&self.cfg.base_url) {
                let models_url = format!("{}/models", self.cfg.base_url.trim_end_matches('/'));
                let mut req = self.http.get(models_url).timeout(Duration::from_secs(4));
                if !self.key.is_empty() { req = req.bearer_auth(&self.key); }
                let body: Option<Value> = async { usage::send_free(req).await.ok()?.error_for_status().ok()?.json().await.ok() }.await;
                if let Some(entry) = body.and_then(|v| {
                    v["data"].as_array().and_then(|arr| {
                        arr.iter().find(|m| m["id"].as_str() == Some(self.cfg.model.as_str())).cloned()
                    })
                }) {
                    match model_entry_has_vision(&entry) {
                        Some(true) => {
                            *self.vision_cache.lock().unwrap() = Some(Ok(()));
                            return Ok(());
                        }
                        Some(false) => {
                            let msg = format!(
                                "{} reads text only. Switch Nova's brain to a vision model (such as Qwen4 35B-A3B Vision) to show her pictures directly.",
                                self.cfg.model
                            );
                            *self.vision_cache.lock().unwrap() = Some(Err(msg.clone()));
                            return Err(msg);
                        }
                        None => {}
                    }
                }
                return Err(format!("{unsure} Pictures then go to the model provider set there."));
            }
            // llama-server reports vision in /props; TabbyAPI reports the active model in /v1/model.
            let local_key = self.active_key().unwrap_or_default();
            let root = self.cfg.base_url.trim_end_matches('/').trim_end_matches("/v1");
            let mut req = self.http.get(format!("{root}/props")).timeout(Duration::from_secs(4));
            if !local_key.is_empty() { req = req.bearer_auth(&local_key); }
            let props: Option<Value> = async { usage::send_free(req).await.ok()?.error_for_status().ok()?.json().await.ok() }.await;
            match props.and_then(|p| p["modalities"]["vision"].as_bool()) {
                Some(true) => {
                    *self.vision_cache.lock().unwrap() = Some(Ok(()));
                    Ok(())
                }
                Some(false) => {
                    let msg = "The model Nova runs on reads text only. Load a vision model (with its mmproj file) in the model server to show her pictures.".to_string();
                    *self.vision_cache.lock().unwrap() = Some(Err(msg.clone()));
                    Err(msg)
                }
                None => {
                    let base = self.cfg.base_url.trim_end_matches('/');
                    let mut mreq = self.http.get(format!("{base}/model")).timeout(Duration::from_secs(4));
                    if !local_key.is_empty() { mreq = mreq.bearer_auth(&local_key); }
                    let active: Option<Value> = async { usage::send_free(mreq).await.ok()?.error_for_status().ok()?.json().await.ok() }.await;
                    if let Some(m) = active {
                        let id = m["id"].as_str().unwrap_or(&self.cfg.model).to_ascii_lowercase();
                        if model_entry_has_vision(&m) == Some(true) || id.contains("vision") {
                            *self.vision_cache.lock().unwrap() = Some(Ok(()));
                            return Ok(());
                        }
                    }
                    let mut lreq = self.http.get(format!("{base}/models")).timeout(Duration::from_secs(4));
                    if !local_key.is_empty() { lreq = lreq.bearer_auth(&local_key); }
                    let list: Option<Value> = async { usage::send_free(lreq).await.ok()?.error_for_status().ok()?.json().await.ok() }.await;
                    if let Some(entry) = list.and_then(|v| {
                        v["data"].as_array().and_then(|arr| {
                            arr.iter().find(|m| m["id"].as_str() == Some(self.cfg.model.as_str())).cloned()
                        })
                    }) {
                        let id = entry["id"].as_str().unwrap_or_default().to_ascii_lowercase();
                        if model_entry_has_vision(&entry) == Some(true) || id.contains("vision") {
                            *self.vision_cache.lock().unwrap() = Some(Ok(()));
                            return Ok(());
                        }
                    }
                    Err(unsure.into())
                }
            }
        })
    }

    fn idle(&self) -> Option<Duration> {
        is_local_url(&self.cfg.base_url).then(|| self.last_answer.lock().unwrap().map_or(Duration::MAX, |t| t.elapsed()))
    }

    fn warm(&self, messages: Vec<Msg>) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move {
            if !is_local_url(&self.cfg.base_url) { return Ok(()); }
            let mut body = build_chat_body(&self.cfg, &messages, false);
            body["max_tokens"] = json!(1);
            let r = self.send(&body).await?;
            if !r.status().is_success() { bail!("the model server answered {}", r.status()); }
            let _ = r.bytes().await?;
            self.answered();
            Ok(())
        })
    }
}

/// Parses JSON via `serde_json::Value` first so duplicate object keys emitted by some
/// cloud models deduplicate instead of failing struct deserialization.
pub fn parse_json_lenient<T: serde::de::DeserializeOwned>(raw: &str) -> serde_json::Result<T> {
    let val: Value = serde_json::from_str(raw)?;
    serde_json::from_value(val)
}

/// Detects vision capability on a `/v1/models` entry, supporting string and OpenScale schema-2.4 object modalities.
fn model_entry_has_vision(entry: &Value) -> Option<bool> {
    let has_image = entry["input_modalities"]
        .as_array()
        .is_some_and(|a| a.iter().any(|x| x.as_str() == Some("image") || x["type"].as_str() == Some("image")));
    let has_vision_tag = entry["tags"].as_array().is_some_and(|a| a.iter().any(|x| x.as_str() == Some("vision")));
    let multimodal = entry["modality"].as_str() == Some("multimodal");
    if has_image || has_vision_tag || multimodal {
        return Some(true);
    }
    entry["input_modalities"]
        .as_array()
        .is_some_and(|a| !a.is_empty())
        .then_some(false)
}

/// What one line of a stream holds.
#[derive(Default)]
struct SseLineOutcome {
    delta: String,
    /// Only for the Thoughts view; it is never part of the answer.
    reasoning: String,
    /// Prompt and completion tokens.
    usage: Option<(u64, u64)>,
    done: bool,
}

/// Reads one line of a server-sent event stream. `None` for a line that says nothing.
fn parse_sse_line(line: &str) -> Option<SseLineOutcome> {
    let payload = line.strip_prefix("data:")?.trim();
    if payload.is_empty() {
        return None;
    }
    if payload == "[DONE]" {
        return Some(SseLineOutcome { done: true, ..Default::default() });
    }
    let v: Value = serde_json::from_str(payload).ok()?;
    let mut out = SseLineOutcome::default();
    if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
        let pt = u["prompt_tokens"].as_u64().unwrap_or(0);
        let ct = u["completion_tokens"].as_u64().unwrap_or(0);
        if pt > 0 || ct > 0 {
            out.usage = Some((pt, ct));
        }
    }
    if let Some(delta) = v["choices"][0]["delta"]["content"].as_str() {
        out.delta = delta.to_string();
    }
    out.reasoning = reasoning_of(&v["choices"][0]["delta"]).to_string();
    Some(out)
}

/// Reasoning that a server sends beside the answer. Servers do not agree on its name.
fn reasoning_of(message: &Value) -> &str {
    message["reasoning_content"].as_str().or_else(|| message["reasoning"].as_str()).unwrap_or_default()
}

/// Holds back a `<think>` block at the start of a stream. Once it is over, or once the answer
/// starts without one, everything passes through.
#[derive(Default)]
struct ThinkStreamFilter {
    buf: String,
    streaming: bool,
}

impl ThinkStreamFilter {
    /// Takes the next piece and returns what may be shown of it.
    fn push(&mut self, delta: &str) -> Option<String> {
        if self.streaming {
            return (!delta.is_empty()).then(|| delta.to_string());
        }
        self.buf.push_str(delta);
        let trimmed = self.buf.trim_start();
        if trimmed.is_empty() {
            return None;
        }
        if trimmed.starts_with("<think>") {
            if let Some(end) = trimmed.find("</think>") {
                let after = trimmed[end + "</think>".len()..].trim_start().to_string();
                self.buf.clear();
                self.streaming = true;
                return (!after.is_empty()).then_some(after);
            }
            return None;
        }
        if "<think>".starts_with(trimmed) {
            return None;
        }
        let out = std::mem::take(&mut self.buf);
        self.streaming = true;
        Some(out)
    }

    /// What is still held back when the stream ends.
    fn flush(&mut self) -> Option<String> {
        if self.streaming || self.buf.is_empty() {
            return None;
        }
        self.streaming = true;
        let out = std::mem::take(&mut self.buf);
        let cleaned = strip_think_and_fences(&out).to_string();
        (!cleaned.is_empty()).then_some(cleaned)
    }
}

/// Uses the installed Codex CLI (`codex exec`) with its ChatGPT login. Every tool is switched off,
/// user config/plugins/MCP are ignored, nothing is saved, and our system prompt replaces Codex's
/// built-in instructions. It does not stream, and it reports no token counts.
pub struct CodexCli {
    model: String,
    effort: String,
    timeout: Duration,
    workdir: std::path::PathBuf,
}

/// The features of Codex that are switched off.
const CODEX_OFF: [&str; 15] = [
    "shell_tool", "unified_exec", "apps", "plugins", "browser_use", "browser_use_external", "computer_use",
    "image_generation", "view_image", "hooks", "goals", "in_app_browser", "code_mode_host", "sleep_tool", "tool_suggest",
];

impl CodexCli {
    /// Prepares the client and its private folder in `data/tmp`. Does not start Codex yet.
    pub fn new(cfg: &LlmConfig) -> Result<Self> {
        let workdir = std::path::PathBuf::from("data/tmp/codex");
        std::fs::create_dir_all(&workdir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&workdir, std::fs::Permissions::from_mode(0o700))?;
        }
        Ok(Self { model: cfg.model.clone(), effort: cfg.reasoning_effort.clone(), timeout: Duration::from_secs(cfg.timeout_s), workdir })
    }

    /// Makes one tiny call to see whether Codex is installed and signed in.
    pub async fn check(&self) -> Result<()> {
        usage::as_job(usage::SIGN_IN, usage::program("codex-cli", &self.model, self.run("You are a connection test.", "Reply with the single word: ok"))).await.map(|_| ())
    }

    /// One run of Codex. The system prompt goes through a private file and the prompt through
    /// stdin, so that neither shows up in the process list. Both files are deleted afterwards.
    async fn run(&self, system: &str, prompt: &str) -> Result<String> {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = format!("{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        let sys_file = self.workdir.join(format!("sys-{id}.md"));
        let out_file = self.workdir.join(format!("out-{id}.txt"));
        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&sys_file)?;
            f.write_all(system.as_bytes())?;
        }
        #[cfg(not(unix))]
        std::fs::write(&sys_file, system)?;
        let mut cmd = tokio::process::Command::new("codex");
        cmd.current_dir(&self.workdir)
            .args(["exec", "--ignore-user-config", "--ignore-rules", "--ephemeral", "--skip-git-repo-check"])
            .args(["--sandbox", "read-only", "-m", &self.model])
            .arg("-c").arg(format!("model_reasoning_effort={}", self.effort))
            .arg("-c").arg(format!("model_instructions_file={}", sys_file.display()))
            .args(["-c", "web_search=disabled", "-c", "approval_policy=never"]);
        for f in CODEX_OFF {
            cmd.args(["--disable", f]);
        }
        cmd.arg("-o").arg(&out_file).arg("-").stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped()).kill_on_drop(true);
        let mut child = cmd.spawn().map_err(|e| anyhow!("starting codex: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            use tokio::io::AsyncWriteExt;
            stdin.write_all(prompt.as_bytes()).await?;
        }
        let res = tokio::time::timeout(self.timeout, child.wait_with_output()).await;
        let text = std::fs::read_to_string(&out_file).unwrap_or_default().trim().to_string();
        let _ = std::fs::remove_file(&sys_file);
        let _ = std::fs::remove_file(&out_file);
        let out = res.map_err(|_| anyhow!("codex timed out"))??;
        if !out.status.success() || text.is_empty() {
            let err = String::from_utf8_lossy(&out.stderr);
            let msg = err.lines().filter(|l| l.contains("rror")).last().or(err.lines().last()).unwrap_or("no output");
            bail!("codex: {msg}");
        }
        Ok(text)
    }
}

impl Llm for CodexCli {
    fn chat(&self, messages: Vec<Msg>, json: bool) -> BoxFuture<'_, Result<ChatReply>> {
        Box::pin(async move {
            let (sys, prompt) = flatten(&messages);
            let mut system = if sys.is_empty() { NO_TOOLS.to_string() } else { format!("{NO_TOOLS}\n\n{sys}") };
            if json {
                system.push_str("\n\nRespond with the JSON object only: no code fences, no other text.");
            }
            let t = Instant::now();
            let raw = usage::program("codex-cli", &self.model, self.run(&system, &prompt)).await?;
            let text = if json { extract_json(&raw).unwrap_or(raw) } else { raw };
            Ok(ChatReply { text, prompt_tokens: 0, completion_tokens: 0, secs: t.elapsed().as_secs_f64() })
        })
    }
}

/// Builds the configured backend. CLI backends are checked with one tiny call.
pub async fn from_config(cfg: &LlmConfig) -> Result<std::sync::Arc<dyn Llm>> {
    Ok(match cfg.backend.as_str() {
        "codex-cli" => {
            let c = CodexCli::new(cfg)?;
            c.check().await.map_err(|e| anyhow!("{e:#} (sign in with: codex login)"))?;
            std::sync::Arc::new(c)
        }
        "api" => std::sync::Arc::new(OpenAiCompat::from_env(cfg)?),
        other => bail!("unknown [llm] backend \"{other}\" (use api or codex-cli)"),
    })
}

/// Flattens chat history into the system text and one prompt (the CLI takes a single prompt per
/// call). Pictures are left out.
pub fn flatten(messages: &[Msg]) -> (String, String) {
    let system = messages.iter().filter(|m| m.role == "system").map(|m| m.content.as_str()).collect::<Vec<_>>().join("\n\n");
    let rest: Vec<&Msg> = messages.iter().filter(|m| m.role != "system").collect();
    let mut prompt = String::new();
    if rest.len() > 1 {
        prompt.push_str("Conversation so far:\n");
        for m in &rest[..rest.len() - 1] {
            let who = if m.role == "assistant" { "You" } else { "Them" };
            prompt.push_str(&format!("{who}: {}\n", m.content));
        }
        prompt.push_str("\nNow reply to their latest message:\n");
    }
    if let Some(last) = rest.last() {
        prompt.push_str(&last.content);
    }
    (system, prompt)
}

/// Put before every system prompt for the Codex CLI.
const NO_TOOLS: &str = "IMPORTANT: You have no tools and no access to any files, shell, web or workspace. \
Never try to look anything up or inspect anything. Everything you need is in this message. Answer directly, \
in your first response, with only what is asked for.";

/// Strips a leading `<think>...</think>` block and outer markdown JSON fences. A block that was
/// opened in the prompt, and so has only its end here, is stripped too.
pub fn strip_think_and_fences(s: &str) -> &str {
    let trimmed = s.trim();
    let after_think = if trimmed.starts_with("<think>") {
        // Cut off while still thinking: there is no answer, and the thoughts are not for the room.
        trimmed.find("</think>").map_or("", |end| trimmed[end + "</think>".len()..].trim())
    } else if let Some(end) = trimmed.find("</think>") {
        trimmed[end + "</think>".len()..].trim()
    } else {
        trimmed
    };
    let unfenced = after_think
        .strip_prefix("```json")
        .or_else(|| after_think.strip_prefix("```"))
        .unwrap_or(after_think);
    unfenced.strip_suffix("```").unwrap_or(unfenced).trim()
}

/// The JSON object inside agent narration ("I'll check the workspace... {...}"). `None` when there
/// is no valid one.
pub fn extract_json(s: &str) -> Option<String> {
    let clean = strip_think_and_fences(s);
    let start = clean.find('{')?;
    let end = clean.rfind('}')?;
    let cand = &clean[start..=end];
    serde_json::from_str::<Value>(cand).ok().map(|_| cand.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_becomes_a_content_part_and_text_stays_text() {
        let mut m = Msg::user("look");
        m.pictures = vec!["data:image/png;base64,AA==".into()];
        let body = build_chat_body(&LlmConfig::default(), &[Msg::system("s"), m], false);
        assert_eq!(body["messages"][0], json!({"role": "system", "content": "s"}));
        assert_eq!(body["messages"][1]["content"][1]["image_url"]["url"], "data:image/png;base64,AA==");
    }

    #[tokio::test]
    async fn a_remote_model_gets_pictures_only_when_the_owner_says_so() {
        let cfg = LlmConfig { base_url: "http://model.invalid/v1".into(), ..Default::default() };
        let llm = |cfg: &LlmConfig| OpenAiCompat { http: reqwest::Client::new(), cfg: cfg.clone(), key: String::new(), last_answer: Default::default(), vision_cache: Default::default() };
        assert!(llm(&cfg).sees().await.unwrap_err().contains("model provider"));
        assert!(llm(&LlmConfig { vision: "on".into(), ..cfg }).sees().await.is_ok());
    }

    #[test]
    fn provider_options_from_config_reach_the_request() {
        let cfg: LlmConfig = toml::from_str(
            "base_url = 'https://api.example.org/v1'\nmodel = 'glm'\nreasoning_effort = 'off'\n[extra_body]\nrouting = { compliance = ['zdr'] }",
        ).unwrap();
        let body = build_chat_body(&cfg, &[Msg::user("hi")], false);
        assert_eq!(body["routing"]["compliance"][0], "zdr");
        assert_eq!(body["reasoning_effort"], "none");
        assert_eq!(body["messages"][0]["content"], "hi");
        let thinker = LlmConfig { reasoning_effort: "medium".into(), ..cfg };
        assert_eq!(build_chat_body(&thinker, &[Msg::user("hi")], true)["reasoning_effort"], "medium");
    }

    #[test]
    fn strips_agent_narration() {
        let raw = "I'll check the workspace first.\n\n{\"lines\":[{\"emotion\":\"happy\",\"text\":\"Hey!\"}]}";
        assert_eq!(extract_json(raw).unwrap(), "{\"lines\":[{\"emotion\":\"happy\",\"text\":\"Hey!\"}]}");
    }

    #[test]
    fn flatten_keeps_history_and_last_message() {
        let (sys, prompt) = flatten(&[Msg::system("be nice"), Msg::user("hi"), Msg::assistant("hey!"), Msg::user("what's up")]);
        assert_eq!(sys, "be nice");
        assert_eq!(prompt, "Conversation so far:\nThem: hi\nYou: hey!\n\nNow reply to their latest message:\nwhat's up");
        assert_eq!(flatten(&[Msg::system("s"), Msg::user("only")]).1, "only");
    }

    #[test]
    fn keyless_localhost_works_while_remote_requires_key() {
        let local = LlmConfig {
            backend: "api".into(),
            base_url: "http://127.0.0.1:8080/v1".into(),
            api_key_env: "VTUBER_NONEXISTENT_TEST_KEY".into(),
            ..Default::default()
        };
        assert!(OpenAiCompat::from_env(&local).is_ok());

        let localhost = LlmConfig {
            base_url: "http://localhost:8080/v1".into(),
            api_key_env: String::new(),
            ..local.clone()
        };
        assert!(OpenAiCompat::from_env(&localhost).is_ok());

        let remote = LlmConfig {
            base_url: "https://api.example.com/v1".into(),
            api_key_env: "VTUBER_NONEXISTENT_TEST_KEY".into(),
            ..local
        };
        assert!(OpenAiCompat::from_env(&remote).is_err());
    }

    #[tokio::test]
    async fn warming_asks_a_local_model_for_one_token_and_waits_while_it_loads() {
        use axum::{http::StatusCode, routing::post, Json, Router};
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
        let log = seen.clone();
        let app = Router::new().route("/v1/chat/completions", post(move |Json(body): Json<Value>| {
            let mut log = log.lock().unwrap();
            log.push(body);
            let code = if log.len() == 1 { StatusCode::SERVICE_UNAVAILABLE } else { StatusCode::OK };
            async move { (code, Json(json!({"choices":[{"message":{"content":"x"}}]}))) }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let llm = OpenAiCompat::from_env(&LlmConfig { base_url, ..Default::default() }).unwrap();
        assert_eq!(llm.idle(), Some(Duration::MAX));
        llm.warm(vec![Msg::system("s"), Msg::user("hi")]).await.unwrap();
        assert!(llm.idle().unwrap() < Duration::from_secs(5));
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[1]["max_tokens"], 1);
    }

    #[tokio::test]
    async fn a_server_that_holds_the_request_while_loading_gets_the_longer_time() {
        use axum::{routing::post, Json, Router};
        let app = Router::new().route("/v1/chat/completions", post(|| async {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            Json(json!({"choices":[{"message":{"content":"x"}}]}))
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let llm = OpenAiCompat::from_env(&LlmConfig { base_url, timeout_s: 1, ..Default::default() }).unwrap();
        llm.chat(vec![Msg::user("hi")], false).await.unwrap();
        assert!(llm.chat(vec![Msg::user("hi")], false).await.is_err(), "a loaded model has the normal limit");
    }

    #[test]
    fn a_model_with_one_system_message_gets_later_ones_as_notes() {
        let msgs = [Msg::system("a"), Msg::system("b"), Msg::user("hi"), Msg::assistant("yo"), Msg::system("c"), Msg::user("well")];
        let roles = |on| -> Vec<String> {
            let body = build_chat_body(&LlmConfig { one_system: on, ..Default::default() }, &msgs, false);
            body["messages"].as_array().unwrap().iter().map(|m| format!("{}:{}", m["role"].as_str().unwrap(), m["content"].as_str().unwrap().lines().last().unwrap())).collect()
        };
        assert_eq!(roles(false).len(), 6);
        assert_eq!(roles(true), ["system:b", "user:hi", "assistant:yo", "user:c", "user:well"]);
    }

    #[tokio::test]
    async fn a_remote_api_is_never_warmed() {
        // Nothing listens there: a request would fail.
        let cfg = LlmConfig { base_url: "http://192.0.2.1:9/v1".into(), api_key_env: "PATH".into(), timeout_s: 1, ..Default::default() };
        let llm = OpenAiCompat::from_env(&cfg).unwrap();
        assert_eq!(llm.idle(), None);
        llm.warm(vec![Msg::user("hi")]).await.unwrap();
    }

    #[test]
    fn optional_reasoning_budget_is_only_sent_when_configured() {
        let messages = [Msg::user("hello")];
        let default_cfg: LlmConfig = toml::from_str("").unwrap();
        assert!(build_chat_body(&default_cfg, &messages, false)
            .get("reasoning_budget_tokens").is_none());
        for budget in [0, 128, -1] {
            let cfg: LlmConfig = toml::from_str(&format!("reasoning_budget_tokens = {budget}")).unwrap();
            assert_eq!(build_chat_body(&cfg, &messages, false)["reasoning_budget_tokens"], json!(budget));
            assert_eq!(build_chat_body(&cfg, &messages, true)["reasoning_budget_tokens"], json!(budget));
        }
    }

    #[test]
    fn local_reasoning_body_mapping() {
        let msgs = vec![Msg::user("hi")];
        let base = LlmConfig {
            base_url: "http://127.0.0.1:8080/v1".into(),
            model: "qwen4-35b-a3b-uncensored".into(),
            ..Default::default()
        };

        let off = build_chat_body(&LlmConfig { reasoning_effort: "off".into(), ..base.clone() }, &msgs, true);
        assert_eq!(off["chat_template_kwargs"], json!({"reasoning_effort": "off", "enable_thinking": false}));
        assert_eq!(off["response_format"], json!({"type": "json_object"}));

        let low = build_chat_body(&LlmConfig { reasoning_effort: "low".into(), ..base.clone() }, &msgs, true);
        assert_eq!(low["chat_template_kwargs"], json!({"reasoning_effort": "low"}));
        assert!(low.get("response_format").is_none());

        let med = build_chat_body(&LlmConfig { reasoning_effort: "medium".into(), ..base.clone() }, &msgs, false);
        assert_eq!(med["chat_template_kwargs"], json!({"reasoning_effort": "low"}));

        let high = build_chat_body(&LlmConfig { reasoning_effort: "high".into(), ..base }, &msgs, false);
        assert_eq!(high["chat_template_kwargs"], json!({"reasoning_effort": "high"}));
    }

    #[test]
    fn strips_think_block_and_fences_before_parse() {
        let raw = "<think>let me consider {\"fake\": 1}</think>\n```json\n{\"lines\":[{\"emotion\":\"calm\",\"text\":\"ok\"}]}\n```";
        assert_eq!(extract_json(raw).unwrap(), r#"{"lines":[{"emotion":"calm","text":"ok"}]}"#);
    }

    #[test]
    fn local_body_sets_cache_prompt_and_slot_id_and_remote_omits_them() {
        let msgs = vec![Msg::user("hi")];
        let local = LlmConfig {
            base_url: "http://127.0.0.1:8080/v1".into(),
            model: "qwen4-35b-a3b-uncensored".into(),
            slot_id: Some(0),
            ..Default::default()
        };
        let b = build_chat_body(&local, &msgs, false);
        assert_eq!(b["cache_prompt"], json!(true));
        assert_eq!(b["id_slot"], json!(0));

        let remote = LlmConfig {
            base_url: "https://api.openai.com/v1".into(),
            model: "gpt-6-luna".into(),
            slot_id: Some(0),
            ..Default::default()
        };
        let rb = build_chat_body(&remote, &msgs, false);
        assert!(rb.get("cache_prompt").is_none());
        assert!(rb.get("id_slot").is_none());
    }

    #[test]
    fn sse_stream_and_think_filter_emit_clean_deltas() {
        let mut filter = ThinkStreamFilter::default();
        let chunks = [
            r#"data: {"choices":[{"delta":{"content":"<thi"}}]}"#,
            r#"data: {"choices":[{"delta":{"content":"nk>secret thought</think>\nMOOD: happy | 0.1 | 0.0 | warm\n"}}]}"#,
            r#"data: {"choices":[{"delta":{"content":"Hey bro."}}],"usage":{"prompt_tokens":120,"completion_tokens":18}}"#,
            "data: [DONE]",
        ];
        let mut emitted = String::new();
        let mut usage = (0, 0);
        let mut done = false;
        for line in chunks {
            let ev = parse_sse_line(line).unwrap();
            if let Some(u) = ev.usage {
                usage = u;
            }
            if !ev.delta.is_empty() {
                if let Some(out) = filter.push(&ev.delta) {
                    emitted.push_str(&out);
                }
            }
            if ev.done {
                done = true;
            }
        }
        assert!(done);
        assert_eq!(usage, (120, 18));
        assert_eq!(emitted, "MOOD: happy | 0.1 | 0.0 | warm\nHey bro.");
    }

    #[test]
    fn thoughts_that_were_cut_off_are_never_an_answer() {
        assert_eq!(strip_think_and_fences("<think>they seem sad, so I should"), "");
        assert_eq!(strip_think_and_fences("<think>hm</think>Hey."), "Hey.");
        let mut filter = ThinkStreamFilter::default();
        assert_eq!(filter.push("<think>they seem sad, so I should"), None);
        assert_eq!(filter.flush(), None);
    }

    #[test]
    fn openscale_body_normalizes_reasoning_and_excludes_local_qwen() {
        let msgs = vec![Msg::user("hi")];
        let ds_off = build_chat_body(&LlmConfig {
            base_url: "https://api.openscale.so/v1".into(),
            model: "deepseek/deepseek-v4.1-flash-abliterated:fast".into(),
            reasoning_effort: "off".into(),
            ..Default::default()
        }, &msgs, false);
        assert_eq!(ds_off["reasoning_effort"], json!("none"));
        assert!(ds_off.get("chat_template_kwargs").is_none());

        let ds_med = build_chat_body(&LlmConfig {
            base_url: "https://api.openscale.so/v1".into(),
            model: "deepseek/deepseek-v4.1-flash-abliterated".into(),
            reasoning_effort: "medium".into(),
            ..Default::default()
        }, &msgs, false);
        assert_eq!(ds_med["reasoning_effort"], json!("low"));

        let qwen = build_chat_body(&LlmConfig {
            base_url: "https://api.openscale.so/v1".into(),
            model: "qwen/qwen4-35b-abliterated".into(),
            reasoning_effort: "off".into(),
            ..Default::default()
        }, &msgs, false);
        assert_eq!(qwen["reasoning_effort"], json!("none"));
        assert!(qwen.get("chat_template_kwargs").is_none());

        let glm_off = build_chat_body(&LlmConfig {
            base_url: "https://api.openscale.so/v1".into(),
            model: "z-ai/glm-5.3-flash-abliterated".into(),
            reasoning_effort: "off".into(),
            ..Default::default()
        }, &msgs, false);
        assert_eq!(glm_off["reasoning"], json!({"enabled": false}));
        assert!(glm_off.get("reasoning_effort").is_none());
    }

    #[test]
    fn openscale_schema_24_input_modalities_detects_vision() {
        let vision_obj = json!({
            "id": "deepseek/deepseek-v4.1-flash-abliterated:fast",
            "input_modalities": [{"type": "text"}, {"type": "image"}]
        });
        assert_eq!(model_entry_has_vision(&vision_obj), Some(true));

        let vision_str = json!({
            "id": "legacy-vision",
            "input_modalities": ["text", "image"]
        });
        assert_eq!(model_entry_has_vision(&vision_str), Some(true));

        let text_only = json!({
            "id": "text-only",
            "input_modalities": [{"type": "text"}]
        });
        assert_eq!(model_entry_has_vision(&text_only), Some(false));

        assert_eq!(model_entry_has_vision(&json!({"id": "unknown"})), None);
    }

    #[test]
    fn remote_qwen_never_receives_local_chat_template_kwargs() {
        let msgs = vec![Msg::user("hi")];
        let ou_qwen = build_chat_body(&LlmConfig {
            base_url: "https://api.openuncensored.com/v1".into(),
            model: "qwen4-35b-a3b-uncensored".into(),
            reasoning_effort: "off".into(),
            ..Default::default()
        }, &msgs, false);
        assert!(ou_qwen.get("chat_template_kwargs").is_none());
        assert_eq!(ou_qwen["reasoning_effort"], json!("none"));

        let local_qwen = build_chat_body(&LlmConfig {
            base_url: "http://127.0.0.1:8080/v1".into(),
            model: "huihui-qwen4-abliterated".into(),
            reasoning_effort: "off".into(),
            ..Default::default()
        }, &msgs, false);
        assert!(local_qwen.get("chat_template_kwargs").is_some());
        assert_eq!(local_qwen["cache_prompt"], json!(true));

        let local_gemma = build_chat_body(&LlmConfig {
            base_url: "http://127.0.0.1:8080/v1".into(),
            model: "gemma4-12b-vision-uncensored".into(),
            reasoning_effort: "off".into(),
            ..Default::default()
        }, &msgs, false);
        assert_eq!(local_gemma["cache_prompt"], json!(true));
        assert!(local_gemma.get("chat_template_kwargs").is_none());
    }

    #[test]
    fn openuncensored_glm53_off_sends_reasoning_enabled_false() {
        let msgs = vec![Msg::user("hi")];
        let off = build_chat_body(&LlmConfig {
            base_url: "https://api.openuncensored.com/v1".into(),
            model: "glm-5.3-flash-uncensored".into(),
            reasoning_effort: "off".into(),
            ..Default::default()
        }, &msgs, false);
        assert_eq!(off["reasoning"], json!({"enabled": false}));
        assert!(off.get("reasoning_effort").is_none());

        let low = build_chat_body(&LlmConfig {
            base_url: "https://api.openuncensored.com/v1".into(),
            model: "glm-5.3-flash-uncensored".into(),
            reasoning_effort: "low".into(),
            ..Default::default()
        }, &msgs, false);
        assert_eq!(low["reasoning_effort"], json!("low"));
    }

    #[test]
    fn parse_json_lenient_deduplicates_repeated_keys() {
        #[derive(Deserialize, Debug, PartialEq)]
        struct Sample {
            goal: String,
            bring_up: Vec<String>,
        }
        let s: Sample = parse_json_lenient(r#"{"bring_up":["a"],"goal":"g","bring_up":["b"]}"#).unwrap();
        assert_eq!(s.goal, "g");
        assert_eq!(s.bring_up, vec!["b"]);
    }
}

/// Test double: answers with a function of the messages.
pub struct FakeLlm<F: Fn(&[Msg], bool) -> String + Send + Sync>(pub F);

impl<F: Fn(&[Msg], bool) -> String + Send + Sync> Llm for FakeLlm<F> {
    fn chat(&self, messages: Vec<Msg>, json: bool) -> BoxFuture<'_, Result<ChatReply>> {
        let text = (self.0)(&messages, json);
        Box::pin(async move { Ok(ChatReply { text, prompt_tokens: 10, completion_tokens: 5, secs: 0.001 }) })
    }
}
