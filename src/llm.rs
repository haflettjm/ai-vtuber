//! Chat client for any OpenAI-compatible API (local llama-server by default) and Codex CLI.
//! Any API key is read from the environment variable named in config, never from files.

use anyhow::{anyhow, bail, Context, Result};
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LlmConfig {
    /// "api" = OpenAI-compatible HTTP API; "codex-cli" = locked-down Codex CLI.
    pub backend: String,
    pub base_url: String,
    pub model: String,
    /// Name of the environment variable holding the API key (empty for keyless local servers).
    pub api_key_env: String,
    /// Speaker reasoning effort: off, low, medium, high (or minimal for codex-cli).
    pub reasoning_effort: String,
    pub temperature: f32,
    pub max_tokens: u32,
    pub timeout_s: u64,
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            backend: "api".into(),
            base_url: "http://127.0.0.1:8080/v1".into(),
            model: "qwen4-35b-a3b-uncensored".into(),
            api_key_env: String::new(),
            reasoning_effort: "off".into(),
            temperature: 0.8,
            max_tokens: 600,
            timeout_s: 30,
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Msg {
    pub role: String,
    pub content: String,
}

impl Msg {
    pub fn system(c: impl Into<String>) -> Self {
        Self { role: "system".into(), content: c.into() }
    }
    pub fn user(c: impl Into<String>) -> Self {
        Self { role: "user".into(), content: c.into() }
    }
    pub fn assistant(c: impl Into<String>) -> Self {
        Self { role: "assistant".into(), content: c.into() }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ChatReply {
    pub text: String,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub secs: f64,
}

pub trait Llm: Send + Sync {
    /// `json` asks the model for a single JSON object.
    fn chat(&self, messages: Vec<Msg>, json: bool) -> BoxFuture<'_, Result<ChatReply>>;
}

pub struct OpenAiCompat {
    http: reqwest::Client,
    cfg: LlmConfig,
    key: String,
}

pub fn is_local_url(base_url: &str) -> bool {
    let lower = base_url.trim().to_ascii_lowercase();
    let rest = lower
        .strip_prefix("http://")
        .or_else(|| lower.strip_prefix("https://"))
        .unwrap_or(&lower);
    let host = rest.split(['/', ':']).next().unwrap_or("");
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

pub fn build_chat_body(cfg: &LlmConfig, messages: &[Msg], json_mode: bool) -> Value {
    let mut body = json!({
        "model": cfg.model,
        "messages": messages,
        "temperature": cfg.temperature,
        "max_tokens": cfg.max_tokens,
    });
    let local_qwen = is_local_url(&cfg.base_url) || cfg.model.to_ascii_lowercase().contains("qwen4");
    let effort = cfg.reasoning_effort.trim().to_ascii_lowercase();
    if json_mode && !(local_qwen && effort != "off") {
        body["response_format"] = json!({"type": "json_object"});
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
    }
    body
}

impl OpenAiCompat {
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
        Ok(Self { http, cfg: cfg.clone(), key })
    }

    /// Model ids this key can use (GET /models).
    pub async fn models(&self) -> Result<Vec<String>> {
        let mut req = self.http.get(format!("{}/models", self.cfg.base_url));
        if !self.key.is_empty() {
            req = req.bearer_auth(&self.key);
        }
        let r = req.send().await?;
        let status = r.status();
        let body: Value = r.json().await.context("models response")?;
        if !status.is_success() {
            bail!("listing models failed ({status}): {}", body["error"]);
        }
        Ok(body["data"].as_array().into_iter().flatten().filter_map(|m| m["id"].as_str().map(String::from)).collect())
    }
}

impl Llm for OpenAiCompat {
    fn chat(&self, messages: Vec<Msg>, json_mode: bool) -> BoxFuture<'_, Result<ChatReply>> {
        Box::pin(async move {
            let body = build_chat_body(&self.cfg, &messages, json_mode);
            let t = Instant::now();
            let mut req = self
                .http
                .post(format!("{}/chat/completions", self.cfg.base_url))
                .json(&body);
            if !self.key.is_empty() {
                req = req.bearer_auth(&self.key);
            }
            let r = req.send().await?;
            let status = r.status();
            let v: Value = r.json().await.context("chat response")?;
            if !status.is_success() {
                bail!("LLM error ({status}): {}", v["error"]);
            }
            let raw = v["choices"][0]["message"]["content"].as_str().unwrap_or_default();
            let text = strip_think_and_fences(raw).to_string();
            Ok(ChatReply {
                text,
                prompt_tokens: v["usage"]["prompt_tokens"].as_u64().unwrap_or(0),
                completion_tokens: v["usage"]["completion_tokens"].as_u64().unwrap_or(0),
                secs: t.elapsed().as_secs_f64(),
            })
        })
    }
}

/// Uses the installed Codex CLI (`codex exec`) with its ChatGPT login. Every tool is
/// switched off, user config/plugins/MCP are ignored, nothing is saved, and our system
/// prompt replaces Codex's built-in instructions.
pub struct CodexCli {
    model: String,
    effort: String,
    timeout: Duration,
    workdir: std::path::PathBuf,
}

const CODEX_OFF: [&str; 15] = [
    "shell_tool", "unified_exec", "apps", "plugins", "browser_use", "browser_use_external", "computer_use",
    "image_generation", "view_image", "hooks", "goals", "in_app_browser", "code_mode_host", "sleep_tool", "tool_suggest",
];

impl CodexCli {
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

    pub async fn check(&self) -> Result<()> {
        self.run("You are a connection test.", "Reply with the single word: ok").await.map(|_| ())
    }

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
            let raw = self.run(&system, &prompt).await?;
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

/// Flattens chat history into one prompt (the CLI takes a single prompt per call).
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

const NO_TOOLS: &str = "IMPORTANT: You have no tools and no access to any files, shell, web or workspace. \
Never try to look anything up or inspect anything. Everything you need is in this message. Answer directly, \
in your first response, with only what is asked for.";

/// Strips a leading `<think>...</think>` block and outer markdown JSON fences.
pub fn strip_think_and_fences(s: &str) -> &str {
    let trimmed = s.trim();
    let after_think = if trimmed.starts_with("<think>") {
        trimmed.find("</think>").map(|end| trimmed[end + "</think>".len()..].trim()).unwrap_or(trimmed)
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

/// The JSON object inside agent narration ("I'll check the workspace... {...}").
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
}

/// Test double: answers with a function of the messages.
pub struct FakeLlm<F: Fn(&[Msg], bool) -> String + Send + Sync>(pub F);

impl<F: Fn(&[Msg], bool) -> String + Send + Sync> Llm for FakeLlm<F> {
    fn chat(&self, messages: Vec<Msg>, json: bool) -> BoxFuture<'_, Result<ChatReply>> {
        let text = (self.0)(&messages, json);
        Box::pin(async move { Ok(ChatReply { text, prompt_tokens: 10, completion_tokens: 5, secs: 0.001 }) })
    }
}
