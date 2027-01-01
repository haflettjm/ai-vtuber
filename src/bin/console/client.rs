//! HTTP and SSE client for talking to a local, containerized, or remote Nova backend.
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::Path;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use vtuber::events::Event;
use vtuber::mute::MuteRoute;

pub const CONFIG_PATH: &str = "data/console.json";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ConsoleConfig {
    pub backend_url: String,
}

impl ConsoleConfig {
    pub fn load() -> Option<Self> {
        let raw = std::fs::read(CONFIG_PATH).ok()?;
        let cfg: Self = serde_json::from_slice(&raw).ok()?;
        (!cfg.backend_url.trim().is_empty()).then_some(cfg)
    }

    pub fn save(&self) -> Result<()> {
        let path = Path::new(CONFIG_PATH);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, serde_json::to_vec_pretty(self)?)?;
        Ok(())
    }
}

/// Normalize a user-supplied Nova URL (`http://host:port`, no trailing slash).
pub fn normalize_url(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        bail!("Backend URL cannot be empty");
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("http://{trimmed}")
    };
    let parsed = reqwest::Url::parse(&with_scheme).context("invalid backend URL")?;
    if !matches!(parsed.scheme(), "http" | "https") {
        bail!("Backend URL must use http:// or https://");
    }
    Ok(parsed.as_str().trim_end_matches('/').to_string())
}

/// Pick initial backend URL: CLI flag, `NOVA_URL`, `data/console.json`, then auto-probe.
pub async fn resolve_initial_url(cli_url: Option<&str>, token: Option<&str>) -> String {
    if let Some(u) = cli_url.and_then(|s| normalize_url(s).ok()) {
        return u;
    }
    if let Ok(env_u) = std::env::var("NOVA_URL")
        && let Ok(u) = normalize_url(&env_u)
    {
        return u;
    }
    if let Some(cfg) = ConsoleConfig::load()
        && let Ok(u) = normalize_url(&cfg.backend_url)
    {
        return u;
    }
    let probe = reqwest::Client::builder()
        .timeout(Duration::from_millis(350))
        .build()
        .unwrap_or_default();
    for candidate in ["http://127.0.0.1:8766", "http://127.0.0.1:8765"] {
        let mut req = probe.get(format!("{candidate}/status"));
        if let Some(tok) = token.filter(|s| !s.is_empty()) {
            req = req.bearer_auth(tok);
        }
        if let Ok(resp) = req.send().await
            && resp.status().is_success()
        {
            return candidate.to_string();
        }
    }
    "http://127.0.0.1:8765".to_string()
}

/// Cloneable HTTP client targeting one Nova instance. Always attaches `x-vtuber: 1` on POST.
#[derive(Clone)]
pub struct BackendClient {
    http: reqwest::Client,
    long_http: reqwest::Client,
    sse_http: reqwest::Client,
    pub base_url: String,
    pub token: Option<String>,
}

impl BackendClient {
    pub fn new(base_url: String, token: Option<String>) -> Result<Self> {
        let base_url = normalize_url(&base_url)?;
        let token = token.map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(10))
            .build()?;
        let long_http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(120))
            .build()?;
        let sse_http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(4))
            .build()?;
        Ok(Self { http, long_http, sse_http, base_url, token })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base_url)
    }

    fn apply_auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if let Some(tok) = &self.token {
            req.bearer_auth(tok)
        } else {
            req
        }
    }

    pub async fn get_json(&self, path: &str) -> Result<Value> {
        let resp = self
            .apply_auth(self.http.get(self.url(path)))
            .send()
            .await
            .with_context(|| format!("GET {path}"))?;
        parse_json_response(resp).await
    }

    pub async fn post_json(&self, path: &str, body: &Value) -> Result<Value> {
        self.post_with_client(&self.http, path, body).await
    }

    pub async fn post_json_long(&self, path: &str, body: &Value) -> Result<Value> {
        self.post_with_client(&self.long_http, path, body).await
    }

    async fn post_with_client(&self, client: &reqwest::Client, path: &str, body: &Value) -> Result<Value> {
        let resp = self
            .apply_auth(client.post(self.url(path)).header("x-vtuber", "1"))
            .json(body)
            .send()
            .await
            .with_context(|| format!("POST {path}"))?;
        parse_json_response(resp).await
    }

    pub async fn open_sse(&self) -> Result<reqwest::Response> {
        let resp = self
            .apply_auth(self.sse_http.get(self.url("/events")))
            .header("accept", "text/event-stream")
            .send()
            .await
            .context("GET /events")?;
        if !resp.status().is_success() {
            bail!("SSE stream refused: HTTP {}", resp.status());
        }
        Ok(resp)
    }
}

async fn parse_json_response(resp: reqwest::Response) -> Result<Value> {
    let status = resp.status();
    let bytes = resp.bytes().await?;
    if !status.is_success() {
        let msg = serde_json::from_slice::<Value>(&bytes)
            .ok()
            .and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_string))
            .unwrap_or_else(|| {
                let raw = String::from_utf8_lossy(&bytes);
                let short: String = raw.trim().chars().take(180).collect();
                if short.is_empty() { format!("HTTP {status}") } else { format!("HTTP {status}: {short}") }
            });
        return Err(anyhow!(msg));
    }
    if bytes.is_empty() {
        return Ok(Value::Null);
    }
    Ok(serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// Live audio meter snapshot sent by SSE `event: meter`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct MeterSnapshot {
    #[serde(default)]
    pub level: f32,
    #[serde(default)]
    pub prob: f32,
    #[serde(default)]
    pub speaking: bool,
    #[serde(default)]
    pub muted: bool,
}

#[derive(Debug)]
pub enum WorkerCmd {
    Reconnect { url: String, token: Option<String> },
    RefreshAll,
    FetchThoughtDetail(u64),
    FetchTraceDetail(String),
    Say(String),
    Interrupt,
    SetMute { route: MuteRoute, muted: bool },
    SetVideo(bool),
    DesktopAvatarRemote(Option<bool>),
    SetSituation(String),
    SetBrain(String),
    SetVoice(String),
    EnrollSpeaker { name: String, role: String },
    MumbleConnect { settings: Value, password: String },
    MumbleDisconnect,
    DiscordConnect { settings: Value, token: String },
    DiscordDisconnect,
    StreamEvent(Value),
    SelectAvatar(String),
    StageControl(Value),
    SetTuning(Value),
    PiTask { prompt: String, label: String, model: Option<String> },
}

#[derive(Debug)]
pub enum ClientUpdate {
    Reset { url: String },
    Connection { connected: bool, latency_ms: Option<f64>, error: Option<String> },
    Event(Event),
    Meter(MeterSnapshot),
    Status(Value),
    Conversation(Value),
    Mutes(Result<Value, String>),
    Situation(Value),
    Brains(Value),
    Voices(Value),
    Speakers(Value),
    Mumble(Result<Value, String>),
    Discord(Result<Value, String>),
    Battle(Value),
    AvatarCatalog(Value),
    AvatarStage(Value),
    AvatarTuning(Value),
    DesktopStatus(Value),
    Telemetry(Value),
    TraceDetail(Result<Value, String>),
    Usage(Value),
    Thoughts { boot: Option<u64>, entries: Vec<Value> },
    ThoughtDetail(Result<Value, String>),
    PiStatus(Value),
    PiResult(Result<Value, String>),
    ActionNote { ok: bool, message: String },
}

/// Starts the background Tokio worker thread and returns command/update channels.
pub fn spawn_worker(
    initial_url: Option<String>,
    initial_token: Option<String>,
    ctx: Option<eframe::egui::Context>,
) -> (mpsc::Sender<WorkerCmd>, mpsc::Receiver<ClientUpdate>) {
    let (cmd_tx, cmd_rx) = mpsc::channel(128);
    let (upd_tx, upd_rx) = mpsc::channel(1024);
    std::thread::Builder::new()
        .name("nova-console-net".into())
        .spawn(move || {
            let rt = match tokio::runtime::Runtime::new() {
                Ok(r) => r,
                Err(e) => {
                    let _ = upd_tx.try_send(ClientUpdate::Connection {
                        connected: false,
                        latency_ms: None,
                        error: Some(format!("runtime error: {e}")),
                    });
                    return;
                }
            };
            rt.block_on(worker_loop(initial_url, initial_token, cmd_rx, upd_tx, ctx));
        })
        .expect("spawn console network thread");
    (cmd_tx, upd_rx)
}

fn emit(tx: &mpsc::Sender<ClientUpdate>, ctx: &Option<eframe::egui::Context>, msg: ClientUpdate) {
    let _ = tx.try_send(msg);
    if let Some(c) = ctx {
        c.request_repaint();
    }
}

async fn worker_loop(
    initial_url: Option<String>,
    initial_token: Option<String>,
    mut cmd_rx: mpsc::Receiver<WorkerCmd>,
    upd_tx: mpsc::Sender<ClientUpdate>,
    ctx: Option<eframe::egui::Context>,
) {
    let start_url = resolve_initial_url(initial_url.as_deref(), initial_token.as_deref()).await;
    let mut client = match BackendClient::new(start_url.clone(), initial_token) {
        Ok(c) => c,
        Err(e) => {
            emit(&upd_tx, &ctx, ClientUpdate::Connection {
                connected: false,
                latency_ms: None,
                error: Some(e.to_string()),
            });
            BackendClient::new("http://127.0.0.1:8765".into(), None).expect("default URL valid")
        }
    };
    let mut thoughts_after: u64 = 0;
    let mut thoughts_boot: Option<u64> = None;
    let restart_sse = |client: BackendClient, tx: mpsc::Sender<ClientUpdate>, ctx: Option<eframe::egui::Context>| {
        tokio::spawn(async move {
            sse_loop(client, tx, ctx).await;
        })
    };

    emit(&upd_tx, &ctx, ClientUpdate::Reset { url: client.base_url.clone() });
    let mut sse_task = Some(restart_sse(client.clone(), upd_tx.clone(), ctx.clone()));
    fetch_all(&client, &upd_tx, &ctx, &mut thoughts_after, &mut thoughts_boot).await;

    let mut poll = tokio::time::interval(Duration::from_millis(2500));
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    poll.tick().await;

    loop {
        tokio::select! {
            maybe_cmd = cmd_rx.recv() => {
                let Some(cmd) = maybe_cmd else { break };
                match cmd {
                    WorkerCmd::Reconnect { url, token } => {
                        match BackendClient::new(url, token) {
                            Ok(next) => {
                                let _ = ConsoleConfig { backend_url: next.base_url.clone() }.save();
                                client = next;
                                thoughts_after = 0;
                                thoughts_boot = None;
                                if let Some(h) = sse_task.take() { h.abort(); }
                                emit(&upd_tx, &ctx, ClientUpdate::Reset { url: client.base_url.clone() });
                                sse_task = Some(restart_sse(client.clone(), upd_tx.clone(), ctx.clone()));
                                fetch_all(&client, &upd_tx, &ctx, &mut thoughts_after, &mut thoughts_boot).await;
                            }
                            Err(e) => emit(&upd_tx, &ctx, ClientUpdate::ActionNote { ok: false, message: e.to_string() }),
                        }
                    }
                    WorkerCmd::RefreshAll => {
                        fetch_all(&client, &upd_tx, &ctx, &mut thoughts_after, &mut thoughts_boot).await;
                    }
                    WorkerCmd::FetchThoughtDetail(id) => {
                        let c = client.clone();
                        let tx = upd_tx.clone();
                        let ctx = ctx.clone();
                        tokio::spawn(async move {
                            let res = c.get_json(&format!("/thoughts/{id}")).await.map_err(|e| e.to_string());
                            emit(&tx, &ctx, ClientUpdate::ThoughtDetail(res));
                        });
                    }
                    WorkerCmd::FetchTraceDetail(id) => {
                        let c = client.clone();
                        let tx = upd_tx.clone();
                        let ctx = ctx.clone();
                        tokio::spawn(async move {
                            let res = c.get_json(&format!("/telemetry/traces/{id}")).await.map_err(|e| e.to_string());
                            emit(&tx, &ctx, ClientUpdate::TraceDetail(res));
                        });
                    }
                    other => spawn_action(client.clone(), other, upd_tx.clone(), ctx.clone()),
                }
            }
            _ = poll.tick() => {
                fetch_periodic(&client, &upd_tx, &ctx, &mut thoughts_after, &mut thoughts_boot).await;
            }
        }
    }
    if let Some(h) = sse_task {
        h.abort();
    }
}

fn spawn_action(
    c: BackendClient,
    cmd: WorkerCmd,
    tx: mpsc::Sender<ClientUpdate>,
    ctx: Option<eframe::egui::Context>,
) {
    tokio::spawn(async move {
        let note = |ok: bool, message: String| emit(&tx, &ctx, ClientUpdate::ActionNote { ok, message });
        match cmd {
            WorkerCmd::Say(text) => {
                if let Err(e) = c.post_json("/say", &json!({ "text": text })).await {
                    note(false, format!("Send failed: {e}"));
                }
            }
            WorkerCmd::Interrupt => match c.post_json("/interrupt", &json!({})).await {
                Ok(_) => note(true, "Interrupt sent".into()),
                Err(e) => note(false, format!("Interrupt failed: {e}")),
            },
            WorkerCmd::SetMute { route, muted } => {
                match c.post_json("/mutes", &json!({ "route": route, "muted": muted })).await {
                    Ok(v) => emit(&tx, &ctx, ClientUpdate::Mutes(Ok(v))),
                    Err(e) => note(false, format!("Mute update failed: {e}")),
                }
            }
            WorkerCmd::SetVideo(on) => match c.post_json("/integrations/mumble/video", &json!({ "on": on })).await {
                Ok(_) => {
                    note(true, if on { "Mumble video started" } else { "Mumble video stopped" }.into());
                    let m = c.get_json("/integrations/mumble").await.map_err(|e| e.to_string());
                    emit(&tx, &ctx, ClientUpdate::Mumble(m));
                }
                Err(e) => note(false, format!("Video toggle failed: {e}")),
            },
            WorkerCmd::DesktopAvatarRemote(on) => {
                match c.post_json("/avatar/desktop", &json!({ "on": on })).await {
                    Ok(v) => emit(&tx, &ctx, ClientUpdate::DesktopStatus(v)),
                    Err(e) => note(false, format!("Desktop avatar: {e}")),
                }
            }
            WorkerCmd::SetSituation(mode) => match c.post_json("/situation", &json!({ "mode": mode })).await {
                Ok(v) => emit(&tx, &ctx, ClientUpdate::Situation(v)),
                Err(e) => note(false, format!("Situation failed: {e}")),
            },
            WorkerCmd::SetBrain(brain) => match c.post_json("/brain", &json!({ "brain": brain })).await {
                Ok(_) => {
                    if let Ok(b) = c.get_json("/brains").await { emit(&tx, &ctx, ClientUpdate::Brains(b)); }
                    if let Ok(s) = c.get_json("/status").await { emit(&tx, &ctx, ClientUpdate::Status(s)); }
                    note(true, format!("Brain switched to {brain}"));
                }
                Err(e) => note(false, format!("Brain switch failed: {e}")),
            },
            WorkerCmd::SetVoice(voice) => match c.post_json("/voice", &json!({ "voice": voice })).await {
                Ok(_) => {
                    if let Ok(v) = c.get_json("/voices").await { emit(&tx, &ctx, ClientUpdate::Voices(v)); }
                    note(true, "Voice updated".into());
                }
                Err(e) => note(false, format!("Voice switch failed: {e}")),
            },
            WorkerCmd::EnrollSpeaker { name, role } => {
                match c.post_json("/speakers/enroll", &json!({ "name": name, "role": role })).await {
                    Ok(_) => {
                        if let Ok(s) = c.get_json("/speakers").await { emit(&tx, &ctx, ClientUpdate::Speakers(s)); }
                        note(true, format!("Enrolled {name} ({role})"));
                    }
                    Err(e) => note(false, format!("Enroll failed: {e}")),
                }
            }
            WorkerCmd::MumbleConnect { settings, password } => {
                let body = json!({ "settings": settings, "password": if password.is_empty() { Value::Null } else { json!(password) } });
                match c.post_json_long("/integrations/mumble", &body).await {
                    Ok(v) => {
                        emit(&tx, &ctx, ClientUpdate::Mumble(Ok(v)));
                        note(true, "Mumble connected".into());
                    }
                    Err(e) => note(false, format!("Mumble connect failed: {e}")),
                }
            }
            WorkerCmd::MumbleDisconnect => match c.post_json("/integrations/mumble/disconnect", &json!({})).await {
                Ok(v) => emit(&tx, &ctx, ClientUpdate::Mumble(Ok(v))),
                Err(e) => note(false, format!("Mumble disconnect failed: {e}")),
            },
            WorkerCmd::DiscordConnect { settings, token } => {
                match c.post_json_long("/integrations/discord", &json!({ "settings": settings, "token": token })).await {
                    Ok(v) => {
                        emit(&tx, &ctx, ClientUpdate::Discord(Ok(v)));
                        note(true, "Discord connected".into());
                    }
                    Err(e) => note(false, format!("Discord connect failed: {e}")),
                }
            }
            WorkerCmd::DiscordDisconnect => match c.post_json("/integrations/discord/disconnect", &json!({})).await {
                Ok(v) => emit(&tx, &ctx, ClientUpdate::Discord(Ok(v))),
                Err(e) => note(false, format!("Discord disconnect failed: {e}")),
            },
            WorkerCmd::StreamEvent(ev) => match c.post_json("/stream/event", &ev).await {
                Ok(v) => {
                    if let Some(b) = v.get("battle") {
                        emit(&tx, &ctx, ClientUpdate::Battle(b.clone()));
                    }
                    note(true, "Stream event sent".into());
                }
                Err(e) => note(false, format!("Stream event failed: {e}")),
            },
            WorkerCmd::SelectAvatar(id) => match c.post_json("/avatar/select", &json!({ "id": id })).await {
                Ok(_) => {
                    if let Ok(cat) = c.get_json("/avatar/catalog").await {
                        emit(&tx, &ctx, ClientUpdate::AvatarCatalog(cat));
                    }
                    note(true, format!("Avatar switched to {id}"));
                }
                Err(e) => note(false, format!("Avatar select failed: {e}")),
            },
            WorkerCmd::StageControl(body) => match c.post_json("/avatar/stage", &body).await {
                Ok(v) => emit(&tx, &ctx, ClientUpdate::AvatarStage(v)),
                Err(e) => note(false, format!("Stage command failed: {e}")),
            },
            WorkerCmd::SetTuning(body) => match c.post_json("/avatar/tuning", &body).await {
                Ok(v) => emit(&tx, &ctx, ClientUpdate::AvatarTuning(v)),
                Err(e) => note(false, format!("Tuning failed: {e}")),
            },
            WorkerCmd::PiTask { prompt, label, model } => {
                let body = json!({ "prompt": prompt, "label": label, "model": model });
                let res = c.post_json_long("/pi/task", &body).await.map_err(|e| e.to_string());
                emit(&tx, &ctx, ClientUpdate::PiResult(res));
                if let Ok(st) = c.get_json("/pi/status").await {
                    emit(&tx, &ctx, ClientUpdate::PiStatus(st));
                }
            }
            _ => {}
        }
    });
}

async fn fetch_all(
    c: &BackendClient,
    tx: &mpsc::Sender<ClientUpdate>,
    ctx: &Option<eframe::egui::Context>,
    thoughts_after: &mut u64,
    thoughts_boot: &mut Option<u64>,
) {
    fetch_periodic(c, tx, ctx, thoughts_after, thoughts_boot).await;
    if let Ok(v) = c.get_json("/conversation?limit=100").await { emit(tx, ctx, ClientUpdate::Conversation(v)); }
    if let Ok(v) = c.get_json("/situation").await { emit(tx, ctx, ClientUpdate::Situation(v)); }
    if let Ok(v) = c.get_json("/brains").await { emit(tx, ctx, ClientUpdate::Brains(v)); }
    if let Ok(v) = c.get_json("/voices").await { emit(tx, ctx, ClientUpdate::Voices(v)); }
    if let Ok(v) = c.get_json("/speakers").await { emit(tx, ctx, ClientUpdate::Speakers(v)); }
    if let Ok(v) = c.get_json("/avatar/catalog").await { emit(tx, ctx, ClientUpdate::AvatarCatalog(v)); }
    if let Ok(v) = c.get_json("/avatar/stage").await { emit(tx, ctx, ClientUpdate::AvatarStage(v)); }
    if let Ok(v) = c.get_json("/avatar/tuning").await { emit(tx, ctx, ClientUpdate::AvatarTuning(v)); }
    if let Ok(v) = c.get_json("/avatar/desktop").await { emit(tx, ctx, ClientUpdate::DesktopStatus(v)); }
}

async fn fetch_periodic(
    c: &BackendClient,
    tx: &mpsc::Sender<ClientUpdate>,
    ctx: &Option<eframe::egui::Context>,
    thoughts_after: &mut u64,
    thoughts_boot: &mut Option<u64>,
) {
    let t0 = Instant::now();
    match c.get_json("/status").await {
        Ok(st) => {
            emit(tx, ctx, ClientUpdate::Connection {
                connected: true,
                latency_ms: Some(t0.elapsed().as_secs_f64() * 1000.0),
                error: None,
            });
            emit(tx, ctx, ClientUpdate::Status(st));
        }
        Err(e) => {
            emit(tx, ctx, ClientUpdate::Connection {
                connected: false,
                latency_ms: None,
                error: Some(e.to_string()),
            });
            return;
        }
    }
    emit(tx, ctx, ClientUpdate::Mutes(c.get_json("/mutes").await.map_err(|e| e.to_string())));
    emit(tx, ctx, ClientUpdate::Mumble(c.get_json("/integrations/mumble").await.map_err(|e| e.to_string())));
    emit(tx, ctx, ClientUpdate::Discord(c.get_json("/integrations/discord").await.map_err(|e| e.to_string())));
    if let Ok(v) = c.get_json("/stream/battle").await { emit(tx, ctx, ClientUpdate::Battle(v)); }
    if let Ok(v) = c.get_json("/telemetry").await { emit(tx, ctx, ClientUpdate::Telemetry(v)); }
    if let Ok(v) = c.get_json("/usage").await { emit(tx, ctx, ClientUpdate::Usage(v)); }
    if let Ok(v) = c.get_json("/pi/status").await { emit(tx, ctx, ClientUpdate::PiStatus(v)); }
    if let Ok(v) = c.get_json(&format!("/thoughts?after={thoughts_after}")).await {
        let boot = v.get("boot").and_then(Value::as_u64);
        if thoughts_boot.is_some() && boot != *thoughts_boot {
            *thoughts_after = 0;
        }
        *thoughts_boot = boot;
        let last = v.get("last").and_then(Value::as_u64).unwrap_or(*thoughts_after);
        let entries = v.get("entries").and_then(Value::as_array).cloned().unwrap_or_default();
        if last >= *thoughts_after || !entries.is_empty() {
            *thoughts_after = last;
            emit(tx, ctx, ClientUpdate::Thoughts { boot, entries });
        }
    }
}

async fn sse_loop(c: BackendClient, tx: mpsc::Sender<ClientUpdate>, ctx: Option<eframe::egui::Context>) {
    loop {
        match c.open_sse().await {
            Ok(mut resp) => {
                let mut parser = SseParser::default();
                while let Ok(Some(chunk)) = resp.chunk().await {
                    for (ev_name, data) in parser.push(&chunk) {
                        if ev_name == "meter" {
                            if let Ok(m) = serde_json::from_str::<MeterSnapshot>(&data) {
                                emit(&tx, &ctx, ClientUpdate::Meter(m));
                            }
                        } else if let Ok(ev) = serde_json::from_str::<Event>(&data) {
                            emit(&tx, &ctx, ClientUpdate::Event(ev));
                        }
                    }
                }
            }
            Err(e) => {
                emit(&tx, &ctx, ClientUpdate::Connection {
                    connected: false,
                    latency_ms: None,
                    error: Some(e.to_string()),
                });
            }
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

/// Incremental parser for SSE frames (`event:` and `data:` separated by blank lines).
#[derive(Default)]
pub struct SseParser {
    buf: String,
    event: String,
    data: Vec<String>,
}

impl SseParser {
    pub fn push(&mut self, bytes: &[u8]) -> Vec<(String, String)> {
        self.buf.push_str(&String::from_utf8_lossy(bytes));
        let mut out = Vec::new();
        while let Some(pos) = self.buf.find('\n') {
            let line = self.buf[..pos].trim_end_matches('\r').to_string();
            self.buf.drain(..=pos);
            if line.is_empty() {
                if !self.data.is_empty() {
                    let ev = if self.event.is_empty() { "message".to_string() } else { std::mem::take(&mut self.event) };
                    out.push((ev, self.data.join("\n")));
                    self.data.clear();
                } else {
                    self.event.clear();
                }
            } else if let Some(rest) = line.strip_prefix("event:") {
                self.event = rest.trim().to_string();
            } else if let Some(rest) = line.strip_prefix("data:") {
                self.data.push(rest.trim_start().to_string());
            }
        }
        out
    }
}
