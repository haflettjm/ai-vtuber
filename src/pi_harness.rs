//! Embedded Pi agent harness (`vt-4c2`): spawns the cloned, retooled `pi-harness`
//! in strict LF JSONL RPC mode (`--mode rpc`), isolated inside `data/pi-agent/`,
//! seeded with the operator's `web-search.json` and model routing configuration.
//!
//! Trust rule: only confirmed owner turns (`trusted == true`) or Nova's internal
//! Thinker may invoke tasks. Callers and stream chat can never trigger Pi tools.

use crate::events::{Bus, Event};
use crate::harness::CancelToken;
use crate::telemetry;
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

/// Bus event emitted for Pi harness lifecycle and tool updates.
pub const PI_ACTIVITY: &str = "pi_activity";
/// Usage job name under `src/usage.rs`.
pub const USAGE_JOB: &str = "Agent harness";

/// `[pi]` section of `config.toml`.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PiConfig {
    pub enabled: bool,
    /// Optional explicit Node binary (>=22.19.0). Empty auto-detects Pi-managed Node then `node`.
    pub node_path: String,
    /// Entry script relative to repo root.
    pub entry_path: String,
    /// Isolated Pi agent directory for Nova (never `~/.pi/agent/sessions`).
    pub agent_dir: String,
    /// Copy user's `~/.pi/agent/web-search.json` routing config into `agent_dir`.
    pub inherit_user_web_search: bool,
    /// Copy user's `~/.pi/agent/models.json` into `agent_dir`.
    pub inherit_user_models: bool,
    /// Load `pi-web-access` extension if present locally.
    pub allow_web_search: bool,
    /// Load `pi-harness/nova/extensions/nova-harness.ts` (`nova_create_skill`, `nova_memory_lookup`).
    pub allow_skill_authoring: bool,
    /// Maximum wall seconds for one Pi RPC task.
    pub timeout_s: u64,
}

impl Default for PiConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            node_path: String::new(),
            entry_path: "pi-harness/packages/coding-agent/dist/bundle/cli.js".into(),
            agent_dir: "data/pi-agent".into(),
            inherit_user_web_search: true,
            inherit_user_models: true,
            allow_web_search: true,
            allow_skill_authoring: true,
            timeout_s: 75,
        }
    }
}

/// Request handed to [`PiHarness::run_task`].
#[derive(Debug, Clone)]
pub struct PiTaskRequest {
    pub prompt: String,
    /// Must be true (owner turn or internal Thinker). Untrusted inputs are rejected.
    pub trusted: bool,
    /// Optional short label for telemetry/thoughts.
    pub label: String,
    /// Optional provider/model override (e.g. from `[llm]`).
    pub model: Option<String>,
}

/// Result returned from a completed Pi RPC run.
#[derive(Debug, Clone, Serialize)]
pub struct PiTaskResult {
    pub trace_id: String,
    pub answer: String,
    pub tools_used: Vec<String>,
    pub skill_changed: bool,
    pub elapsed_ms: f64,
}

/// Manages isolated setup and on-demand RPC execution against `pi-harness`.
#[derive(Clone)]
pub struct PiHarness {
    cfg: PiConfig,
    bus: Bus,
    busy: Arc<AtomicBool>,
    next_id: Arc<AtomicU64>,
    ui_port: u16,
}

impl PiHarness {
    pub fn new(cfg: PiConfig, bus: Bus, ui_port: u16) -> Self {
        Self {
            cfg,
            bus,
            busy: Arc::new(AtomicBool::new(false)),
            next_id: Arc::new(AtomicU64::new(1)),
            ui_port,
        }
    }

    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::Relaxed)
    }

    /// Resolve Node >=22.19 executable, preferring Pi's managed Node binary.
    pub fn resolve_node(&self) -> PathBuf {
        if !self.cfg.node_path.trim().is_empty() {
            return PathBuf::from(self.cfg.node_path.trim());
        }
        for root in pi_home_candidates() {
            let pi_node = root.join(".local/share/pi-node/current/bin/node");
            if pi_node.is_file() {
                return pi_node;
            }
        }
        PathBuf::from("node")
    }

    /// Prepare isolated `data/pi-agent/` directory mirrored 1:1 with the user's `~/.pi/agent/`
    /// setup (extensions, hooks, skills, agents, rules, router, guard, npm packages, MCP, and
    /// context files) while keeping `sessions/` and `scratch/` completely isolated.
    pub fn prepare_agent_dir(&self) -> Result<PathBuf> {
        let dir = PathBuf::from(&self.cfg.agent_dir);
        std::fs::create_dir_all(dir.join("sessions"))?;
        std::fs::create_dir_all(dir.join("scratch"))?;
        std::fs::create_dir_all("data/skills")?;

        if let Some(user_pi) = find_user_pi_agent_dir() {
            if self.cfg.inherit_user_web_search {
                for file in ["web-search.json", "duckduckgo-cooldown.json"] {
                    sync_file_if_present(&user_pi.join(file), &dir.join(file), false);
                }
            }
            if self.cfg.inherit_user_models {
                for file in [
                    "models.json",
                    "settings.json",
                    "models-store.json",
                    "router.json",
                    "mcp.json",
                    "trust.json",
                    "AGENTS.md",
                    "CLAUDE.md",
                ] {
                    sync_file_if_present(&user_pi.join(file), &dir.join(file), false);
                }
                for secret in ["auth.json", "mcp-auth.json"] {
                    sync_file_if_present(&user_pi.join(secret), &dir.join(secret), true);
                }
            }
            for sub in [
                "extensions",
                "skills",
                "agents",
                "rules",
                "router",
                "guard",
                "npm",
                "bin",
                "install",
                "pi-subagents",
                "pi-web-access",
                "rsi",
                "imagegen",
                "videogen",
            ] {
                let src = user_pi.join(sub);
                if src.is_dir() {
                    sync_dir_symlink(&src, &dir.join(sub))?;
                }
            }
        }
        augment_pi_settings_skills(&dir.join("settings.json"))?;
        ensure_pi_models(&dir.join("models.json"))?;
        Ok(dir)
    }

    /// Resolve the Pi CLI bundle, preferring the cloned `pi-harness/` build and falling back
    /// to the managed user installation under `~/.pi/agent/install/`.
    pub fn resolve_entry(&self) -> Option<PathBuf> {
        let configured = PathBuf::from(&self.cfg.entry_path);
        if configured.is_file() {
            return Some(configured);
        }
        for root in pi_home_candidates() {
            let install = root.join(".pi/agent/install");
            if let Ok(ver) = std::fs::read_to_string(install.join("current-version")) {
                let fallback = install
                    .join("releases")
                    .join(ver.trim())
                    .join("node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js");
                if fallback.is_file() {
                    return Some(fallback);
                }
            }
        }
        None
    }

    /// Diagnostic status for `GET /pi/status`.
    pub fn status(&self) -> Value {
        let entry = self.resolve_entry();
        let node = self.resolve_node();
        let web_ext = user_web_access_path();
        let agent_dir = PathBuf::from(&self.cfg.agent_dir);
        json!({
            "enabled": self.cfg.enabled,
            "busy": self.is_busy(),
            "built": entry.is_some(),
            "entry_path": entry.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| self.cfg.entry_path.clone()),
            "node_path": node.to_string_lossy(),
            "agent_dir": self.cfg.agent_dir,
            "home": std::env::var("HOME").unwrap_or_default(),
            "extensions_synced": agent_dir.join("extensions").exists(),
            "npm_synced": agent_dir.join("npm").exists(),
            "mcp_config": agent_dir.join("mcp.json").is_file(),
            "full_1to1_parity": true,
            "web_search_available": web_ext.is_some(),
            "skill_authoring": self.cfg.allow_skill_authoring,
        })
    }

    /// Run a single task in a fresh Pi RPC subprocess using strict LF (`\n`) framing.
    pub async fn run_task(&self, req: PiTaskRequest, cancel: CancelToken) -> Result<PiTaskResult> {
        if !self.cfg.enabled {
            bail!("Pi harness is disabled in [pi] config.");
        }
        if !req.trusted {
            bail!("Pi harness refused untrusted request: owner or internal Thinker only.");
        }
        let entry = self.resolve_entry().ok_or_else(|| {
            anyhow!(
                "Pi harness bundle missing at {}. Run npm run build:offline in pi-harness/.",
                self.cfg.entry_path
            )
        })?;
        if self.busy.swap(true, Ordering::SeqCst) {
            bail!("Pi harness is already running a task.");
        }
        let _busy_guard = BusyGuard(self.busy.clone());

        let agent_dir = self.prepare_agent_dir()?;
        let node = self.resolve_node();
        let trace_id = telemetry::new_trace("pi");
        let _run_span = telemetry::Span::start(&trace_id, "pi_rpc_run", Some("pi_run_ms"))
            .with_attr("label", json!(req.label));
        telemetry::inc("pi_runs.started", 1);
        let started = std::time::Instant::now();

        let mut cmd = Command::new(&node);
        cmd.arg(&entry)
            .arg("--mode")
            .arg("rpc")
            .arg("--no-session")
            .arg("--thinking")
            .arg("off")
            .env("PI_OFFLINE", "1")
            .env("PI_CODING_AGENT_DIR", &agent_dir)
            .env("NOVA_UI_PORT", self.ui_port.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let nova_ext = PathBuf::from("pi-harness/nova/extensions/nova-harness.ts");
        if self.cfg.allow_skill_authoring && nova_ext.is_file() {
            cmd.arg("--extension").arg(&nova_ext);
        }
        let web_pkg_synced = agent_dir.join("npm/node_modules/pi-web-access").exists();
        if self.cfg.allow_web_search
            && !web_pkg_synced
            && let Some(web_ext) = user_web_access_path()
        {
            cmd.arg("--extension").arg(web_ext);
        }
        let chosen_model = req
            .model
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| default_pi_model(&agent_dir));
        if let Some(m) = chosen_model.as_deref() {
            cmd.arg("--model").arg(m);
        }

        let mut child = cmd
            .spawn()
            .with_context(|| format!("spawning Pi RPC with {}", node.display()))?;
        let mut stdin = child.stdin.take().context("pi stdin missing")?;
        let stdout = child.stdout.take().context("pi stdout missing")?;
        let mut reader = BufReader::new(stdout);

        let req_id = format!("nova-{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let guided_prompt = format!(
            "Tool rule: For web lookups, call web_search first with concise queries (never call get_search_content before web_search), do at most 2 searches, and reply concisely in plain text.\n\nTask: {}",
            req.prompt
        );
        let prompt_cmd = json!({
            "id": req_id,
            "type": "prompt",
            "message": guided_prompt,
        });
        let mut wire = serde_json::to_vec(&prompt_cmd)?;
        wire.push(b'\n');
        stdin.write_all(&wire).await?;
        stdin.flush().await?;

        self.bus.publish(Event::new(
            PI_ACTIVITY,
            json!({ "trace_id": trace_id, "stage": "started", "label": req.label }),
        ));

        let mut state = RpcParseState::default();
        let mut buf = Vec::new();
        let deadline = tokio::time::sleep(Duration::from_secs(self.cfg.timeout_s.max(10)));
        tokio::pin!(deadline);

        loop {
            buf.clear();
            tokio::select! {
                _ = &mut deadline => {
                    let _ = send_abort(&mut stdin).await;
                    let _ = child.kill().await;
                    telemetry::inc("pi_runs.failed", 1);
                    bail!("Pi harness timed out after {}s", self.cfg.timeout_s);
                }
                _ = cancel.cancelled() => {
                    let _ = send_abort(&mut stdin).await;
                    let _ = child.kill().await;
                    telemetry::inc("pi_runs.aborted", 1);
                    bail!("Pi harness cancelled.");
                }
                res = read_lf_line(&mut reader, &mut buf) => {
                    let n = res?;
                    if n == 0 {
                        break;
                    }
                    let Ok(record) = serde_json::from_slice::<Value>(&buf) else {
                        continue;
                    };
                    if let Some(cancel_reply) = headless_ui_cancel(&record) {
                        let mut line = serde_json::to_vec(&cancel_reply)?;
                        line.push(b'\n');
                        let _ = stdin.write_all(&line).await;
                        let _ = stdin.flush().await;
                        continue;
                    }
                    match state.apply(&record, &self.bus, &trace_id) {
                        RpcStep::Continue => {}
                        RpcStep::Done => break,
                        RpcStep::Error(err) => {
                            telemetry::inc("pi_runs.failed", 1);
                            let _ = child.kill().await;
                            return Err(anyhow!("{err}"));
                        }
                    }
                }
            }
        }

        drop(stdin);
        let _ = tokio::time::timeout(Duration::from_secs(3), child.wait()).await;
        if let Some(err) = state.last_error.filter(|_| state.answer.trim().is_empty()) {
            telemetry::inc("pi_runs.failed", 1);
            return Err(anyhow!("Pi model error: {err}"));
        }
        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
        let answer = state.answer.trim().to_string();
        let tools_used = state.tools_used;
        let skill_changed = state.skill_changed;
        if skill_changed {
            telemetry::inc("skills_dynamic_created", 1);
        }
        telemetry::inc("pi_runs.completed", 1);
        self.bus.publish(Event::new(
            PI_ACTIVITY,
            json!({
                "trace_id": trace_id,
                "stage": "done",
                "tools": tools_used,
                "skill_changed": skill_changed,
                "elapsed_ms": (elapsed_ms * 10.0).round() / 10.0,
            }),
        ));

        Ok(PiTaskResult {
            trace_id,
            answer,
            tools_used,
            skill_changed,
            elapsed_ms,
        })
    }
}

#[derive(Default)]
struct RpcParseState {
    answer: String,
    tools_used: Vec<String>,
    skill_changed: bool,
    last_error: Option<String>,
}

enum RpcStep {
    Continue,
    Done,
    Error(String),
}

fn assistant_text_from_message(msg: &Value) -> String {
    let Some(parts) = msg.get("content").and_then(Value::as_array) else {
        return msg.get("content").and_then(Value::as_str).unwrap_or_default().to_string();
    };
    let mut out = String::new();
    for part in parts {
        if part.get("type").and_then(Value::as_str) == Some("text")
            && let Some(t) = part.get("text").and_then(Value::as_str)
        {
            out.push_str(t);
        }
    }
    out
}

impl RpcParseState {
    fn apply(&mut self, record: &Value, bus: &Bus, trace_id: &str) -> RpcStep {
        match record.get("type").and_then(Value::as_str).unwrap_or("") {
            "message_update" => {
                let ev = &record["assistantMessageEvent"];
                if ev["type"] == "text_delta"
                    && let Some(delta) = ev["delta"].as_str()
                {
                    self.answer.push_str(delta);
                }
            }
            "message_end" => {
                let msg = &record["message"];
                if msg["role"] == "assistant" && msg["stopReason"] == "error" {
                    let err = msg["errorMessage"].as_str().unwrap_or("unknown model error");
                    self.last_error = Some(err.to_string());
                }
            }
            "tool_execution_start" => {
                let tool = record["toolName"].as_str().unwrap_or("tool").to_string();
                self.tools_used.push(tool.clone());
                if tool == "nova_create_skill" {
                    self.skill_changed = true;
                }
                bus.publish(Event::new(
                    PI_ACTIVITY,
                    json!({ "trace_id": trace_id, "stage": "tool_start", "tool": tool }),
                ));
            }
            "tool_execution_end" => {
                let tool = record["toolName"].as_str().unwrap_or("tool");
                let is_err = record["isError"].as_bool().unwrap_or(false);
                bus.publish(Event::new(
                    PI_ACTIVITY,
                    json!({ "trace_id": trace_id, "stage": "tool_end", "tool": tool, "error": is_err }),
                ));
            }
            "response" => {
                if record["success"] == false {
                    let err = record["error"].as_str().unwrap_or("RPC error");
                    return RpcStep::Error(format!("Pi RPC error: {err}"));
                }
                // Note: response(command="prompt", disposition="handled") is only the command ACK,
                // emitted before agent_start and tool execution. Keep reading until agent_end.
            }
            "agent_end" => {
                if let Some(last_assistant) = record["messages"]
                    .as_array()
                    .and_then(|msgs| msgs.iter().rev().find(|m| m["role"] == "assistant"))
                {
                    if last_assistant["stopReason"] == "error" {
                        let err = last_assistant["errorMessage"]
                            .as_str()
                            .unwrap_or("unknown model error");
                        return RpcStep::Error(format!("Pi model error: {err}"));
                    }
                    if self.answer.trim().is_empty() {
                        let extracted = assistant_text_from_message(last_assistant);
                        if !extracted.trim().is_empty() {
                            self.answer = extracted;
                        }
                    }
                }
                return RpcStep::Done;
            }
            "agent_settled" => return RpcStep::Done,
            _ => {}
        }
        RpcStep::Continue
    }
}

fn headless_ui_cancel(record: &Value) -> Option<Value> {
    if record.get("type").and_then(Value::as_str) != Some("extension_ui_request") {
        return None;
    }
    let method = record.get("method").and_then(Value::as_str)?;
    if !matches!(method, "select" | "confirm" | "input" | "editor") {
        return None;
    }
    let id = record.get("id").and_then(Value::as_str)?;
    Some(json!({ "type": "extension_ui_response", "id": id, "cancelled": true }))
}

/// Strictly split on LF (`\n`), stripping an optional preceding `\r`, never on U+2028/U+2029.
pub async fn read_lf_line<R: AsyncBufReadExt + Unpin>(reader: &mut R, out: &mut Vec<u8>) -> Result<usize> {
    out.clear();
    let n = reader.read_until(b'\n', out).await?;
    if out.last() == Some(&b'\n') {
        out.pop();
    }
    if out.last() == Some(&b'\r') {
        out.pop();
    }
    Ok(n)
}

async fn send_abort<W: AsyncWriteExt + Unpin>(stdin: &mut W) -> Result<()> {
    stdin.write_all(br#"{"type":"abort"}"#).await?;
    stdin.write_all(b"\n").await?;
    stdin.flush().await?;
    Ok(())
}

fn pi_home_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(home) = std::env::var("HOME") {
        let p = PathBuf::from(home);
        if !p.as_os_str().is_empty() {
            out.push(p);
        }
    }
    let tmp = PathBuf::from("/tmp");
    if !out.contains(&tmp) {
        out.push(tmp);
    }
    out
}

fn find_user_pi_agent_dir() -> Option<PathBuf> {
    for root in pi_home_candidates() {
        let p = root.join(".pi/agent");
        if p.is_dir() {
            return Some(p);
        }
    }
    None
}

fn sync_file_if_present(src: &std::path::Path, dst: &std::path::Path, private: bool) {
    if !src.is_file() {
        return;
    }
    if std::fs::copy(src, dst).is_ok() && private {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(dst, std::fs::Permissions::from_mode(0o600));
        }
    }
}

fn sync_dir_symlink(src: &std::path::Path, dst: &std::path::Path) -> Result<()> {
    #[cfg(unix)]
    {
        if let Ok(meta) = std::fs::symlink_metadata(dst) {
            if meta.file_type().is_symlink() {
                if std::fs::read_link(dst).ok().as_deref() == Some(src) {
                    return Ok(());
                }
                let _ = std::fs::remove_file(dst);
            } else {
                return Ok(());
            }
        }
        std::os::unix::fs::symlink(src, dst)
            .with_context(|| format!("symlink {} -> {}", dst.display(), src.display()))?;
    }
    Ok(())
}

fn augment_pi_settings_skills(path: &std::path::Path) -> Result<()> {
    let mut root = std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .unwrap_or_else(|| json!({}));
    if !root.is_object() {
        root = json!({});
    }
    let skills_entry = root
        .as_object_mut()
        .unwrap()
        .entry("skills")
        .or_insert_with(|| json!([]));
    if let Some(arr) = skills_entry.as_array_mut() {
        for rel in ["skills", "data/skills"] {
            if let Ok(canon) = std::fs::canonicalize(rel) {
                let s = canon.to_string_lossy().into_owned();
                if !arr.iter().any(|v| v.as_str() == Some(s.as_str())) {
                    arr.push(json!(s));
                }
            }
        }
    }
    std::fs::write(path, serde_json::to_string_pretty(&root)?)?;
    Ok(())
}

fn user_web_access_path() -> Option<PathBuf> {
    for root in pi_home_candidates() {
        let p = root.join(".pi/agent/npm/node_modules/pi-web-access/dist/index.js");
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

struct BusyGuard(Arc<AtomicBool>);
impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

fn provider_has_credentials(provider: &str, agent_dir: &std::path::Path) -> bool {
    match provider {
        "openscale" => std::env::var("OPENSCALE_API_KEY").ok().is_some_and(|v| !v.trim().is_empty()),
        "uncensored-api" => std::env::var("OU_API_KEY").ok().is_some_and(|v| !v.trim().is_empty()),
        "local" => true,
        other => std::fs::read_to_string(agent_dir.join("auth.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .is_some_and(|v| v.get(other).is_some()),
    }
}

fn default_pi_model(agent_dir: &std::path::Path) -> Option<String> {
    if let Some(settings) = std::fs::read_to_string(agent_dir.join("settings.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
    {
        let prov = settings.get("defaultProvider").and_then(Value::as_str).map(str::trim).unwrap_or("");
        let model = settings.get("defaultModel").and_then(Value::as_str).map(str::trim).unwrap_or("");
        if !prov.is_empty() && !model.is_empty() && provider_has_credentials(prov, agent_dir) {
            return Some(format!("{prov}/{model}"));
        }
    }
    if std::env::var("OPENSCALE_API_KEY").ok().is_some_and(|v| !v.trim().is_empty()) {
        return Some("openscale/deepseek/deepseek-v4.1-flash".into());
    }
    if std::env::var("OU_API_KEY").ok().is_some_and(|v| !v.trim().is_empty()) {
        return Some("uncensored-api/glm-5.3-flash-uncensored".into());
    }
    None
}

fn ensure_pi_models(path: &PathBuf) -> Result<()> {
    let mut root = std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .unwrap_or_else(|| json!({ "providers": {} }));
    if !root.is_object() {
        root = json!({ "providers": {} });
    }
    let providers = root
        .as_object_mut()
        .unwrap()
        .entry("providers")
        .or_insert_with(|| json!({}));
    if !providers.is_object() {
        *providers = json!({});
    }
    let pmap = providers.as_object_mut().unwrap();
    let os_entry = pmap.entry("openscale").or_insert_with(|| {
        json!({
            "name": "OpenScale",
            "baseUrl": "https://api.openscale.so/v1",
            "api": "openai-completions",
            "apiKey": "$OPENSCALE_API_KEY",
            "models": [{
                "id": "deepseek/deepseek-v4.1-flash",
                "name": "DeepSeek V4.1 Flash",
                "reasoning": false,
                "input": ["text"],
                "contextWindow": 128000,
                "maxTokens": 4096,
                "compat": { "maxTokensField": "max_tokens" }
            }]
        })
    });
    if let Some(obj) = os_entry.as_object_mut()
        && obj
            .get("apiKey")
            .and_then(Value::as_str)
            .is_some_and(|s| s.starts_with('!') || s == "OPENSCALE_API_KEY")
        && std::env::var("OPENSCALE_API_KEY").ok().is_some_and(|v| !v.trim().is_empty())
    {
        obj.insert("apiKey".into(), json!("$OPENSCALE_API_KEY"));
    }
    let ou = pmap.entry("uncensored-api").or_insert_with(|| {
        json!({
            "name": "OpenUncensored",
            "baseUrl": "https://api.openuncensored.com/v1",
            "api": "openai-completions",
            "apiKey": "$OU_API_KEY",
            "models": []
        })
    });
    if let Some(obj) = ou.as_object_mut() {
        if obj
            .get("apiKey")
            .and_then(Value::as_str)
            .is_some_and(|s| s.starts_with('!') || s == "OU_API_KEY")
            && std::env::var("OU_API_KEY").ok().is_some_and(|v| !v.trim().is_empty())
        {
            obj.insert("apiKey".into(), json!("$OU_API_KEY"));
        }
        obj.entry("apiKey").or_insert_with(|| json!("$OU_API_KEY"));
        obj.entry("api").or_insert_with(|| json!("openai-completions"));
        let models = obj.entry("models").or_insert_with(|| json!([]));
        if let Some(arr) = models.as_array_mut() {
            let has_flash = arr
                .iter()
                .any(|m| m.get("id").and_then(Value::as_str) == Some("glm-5.3-flash-uncensored"));
            if !has_flash {
                arr.push(json!({
                    "id": "glm-5.3-flash-uncensored",
                    "name": "GLM 5.3 Flash Uncensored",
                    "reasoning": false,
                    "input": ["text"],
                    "contextWindow": 128000,
                    "maxTokens": 4096,
                    "compat": { "maxTokensField": "max_tokens" }
                }));
            }
        }
    }
    std::fs::write(path, serde_json::to_string_pretty(&root)?)?;
    Ok(())
}

/// Deterministic check for whether an owner utterance explicitly asks Nova to research online
/// or author a new dynamic skill.
pub fn wants_agent_task(text: &str) -> bool {
    let low = text.to_ascii_lowercase();
    let mentions_pi = ["on pi ", "on pi.", "on pi,", "on pi?", "pi harness"]
        .iter()
        .any(|p| low.contains(p))
        || low.ends_with("on pi");
    mentions_pi
        || [
            "search the web",
            "search up",
            "search stuff",
            "search for ",
            "look that up",
            "look up ",
            "look into ",
            "research ",
            "google ",
            "check online",
            "find some news",
            "browse ",
            "latest patch",
            "make a skill",
            "create a skill",
            "learn a skill",
            "new skill for",
        ]
        .iter()
        .any(|p| low.contains(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn read_lf_line_preserves_unicode_separators() {
        let input = b"{\"text\":\"a\xe2\x80\xa8b\"}\r\n{\"ok\":true}\n";
        let mut reader = BufReader::new(&input[..]);
        let mut buf = Vec::new();
        assert!(read_lf_line(&mut reader, &mut buf).await.unwrap() > 0);
        let v: Value = serde_json::from_slice(&buf).unwrap();
        assert_eq!(v["text"], "a\u{2028}b");
        assert!(read_lf_line(&mut reader, &mut buf).await.unwrap() > 0);
        let v2: Value = serde_json::from_slice(&buf).unwrap();
        assert_eq!(v2["ok"], true);
    }

    #[tokio::test]
    async fn untrusted_requests_are_rejected() {
        let h = PiHarness::new(PiConfig::default(), Bus::new(), 8765);
        let err = h
            .run_task(
                PiTaskRequest {
                    prompt: "search something".into(),
                    trusted: false,
                    label: "chat".into(),
                    model: None,
                },
                CancelToken::new(),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("untrusted"));
    }

    #[test]
    fn detects_owner_agent_requests() {
        assert!(wants_agent_task("Hey Nova, search the web for the latest Elden Ring patch"));
        assert!(wants_agent_task("make a skill for TikTok PK battles"));
        assert!(!wants_agent_task("what do you think about pineapple on pizza"));
    }

    #[test]
    fn rpc_ignores_prompt_ack_and_waits_for_agent_end() {
        let bus = Bus::new();
        let mut st = RpcParseState::default();
        assert!(matches!(
            st.apply(&json!({"type": "response", "command": "prompt", "success": true, "data": {"disposition": "handled"}}), &bus, "t1"),
            RpcStep::Continue
        ));
        assert!(matches!(st.apply(&json!({"type": "agent_start"}), &bus, "t1"), RpcStep::Continue));
        assert!(matches!(
            st.apply(&json!({"type": "tool_execution_start", "toolName": "web_search"}), &bus, "t1"),
            RpcStep::Continue
        ));
        assert!(matches!(
            st.apply(&json!({"type": "tool_execution_end", "toolName": "web_search", "isError": false}), &bus, "t1"),
            RpcStep::Continue
        ));
        assert!(matches!(
            st.apply(&json!({"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "delta": "Rust 2024 "}}), &bus, "t1"),
            RpcStep::Continue
        ));
        assert!(matches!(
            st.apply(&json!({"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "delta": "is out."}}), &bus, "t1"),
            RpcStep::Continue
        ));
        assert!(matches!(
            st.apply(&json!({"type": "agent_end", "messages": []}), &bus, "t1"),
            RpcStep::Done
        ));
        assert_eq!(st.tools_used, vec!["web_search"]);
        assert_eq!(st.answer, "Rust 2024 is out.");
    }

    #[test]
    fn rpc_extracts_agent_end_text_and_surfaces_errors() {
        let bus = Bus::new();
        let mut st = RpcParseState::default();
        let step = st.apply(
            &json!({
                "type": "agent_end",
                "messages": [
                    {"role": "user", "content": "hi"},
                    {"role": "assistant", "stopReason": "stop", "content": [{"type": "text", "text": "Fallback reply."}]}
                ]
            }),
            &bus,
            "t2",
        );
        assert!(matches!(step, RpcStep::Done));
        assert_eq!(st.answer, "Fallback reply.");

        let mut err_st = RpcParseState::default();
        let err_step = err_st.apply(
            &json!({
                "type": "agent_end",
                "messages": [
                    {"role": "assistant", "stopReason": "error", "errorMessage": "rate limited"}
                ]
            }),
            &bus,
            "t3",
        );
        match err_step {
            RpcStep::Error(e) => assert!(e.contains("rate limited")),
            _ => panic!("expected error step"),
        }
    }

    #[test]
    fn headless_ui_cancel_only_cancels_blocking_dialogs() {
        assert!(headless_ui_cancel(&json!({"type": "extension_ui_request", "id": "1", "method": "setStatus"})).is_none());
        let cancel = headless_ui_cancel(&json!({"type": "extension_ui_request", "id": "2", "method": "confirm"})).unwrap();
        assert_eq!(cancel["id"], "2");
        assert_eq!(cancel["cancelled"], true);
    }
}
