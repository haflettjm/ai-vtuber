//! Local edge gateway and native Tauri launcher for Nova Studio.
//!
//! Binds strictly to `127.0.0.1`, proxies the full Nova Studio web app (including
//! `/studio/`, `/?embed=studio`, `/embed/`, `/theater/`, `/memory`, `/learning`, and
//! streaming SSE `/events`) to any local, containerized, or remote Nova backend, handles
//! `/avatar/desktop` locally so the transparent corner avatar pet spawns on this host
//! desktop, and launches `desktop-app/nova-studio`.

#[path = "console/desktop_avatar.rs"]
mod desktop_avatar;

use anyhow::{bail, Context, Result};
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::header::{
    ACCEPT, ACCEPT_RANGES, CACHE_CONTROL, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, ETAG, HOST,
    IF_MODIFIED_SINCE, IF_NONE_MATCH, LOCATION, RANGE,
};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use clap::Parser;
use desktop_avatar::LocalDesktopAvatar;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::RwLock;

const CONFIG_PATH: &str = "data/console.json";
const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;

#[derive(Parser)]
#[command(about = "Nova Studio native desktop app and local edge gateway")]
struct Args {
    /// Backend Nova URL (local, container, or remote http/https server)
    #[arg(long)]
    url: Option<String>,
    /// Optional bearer token for authenticated reverse proxies (also reads NOVA_API_TOKEN)
    #[arg(long)]
    token: Option<String>,
    /// Local loopback gateway port (default 0 picks a free port)
    #[arg(long, default_value_t = 0)]
    listen_port: u16,
    /// Run the local edge gateway without launching the desktop window
    #[arg(long)]
    gateway_only: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ConsoleConfig {
    backend_url: String,
}

impl ConsoleConfig {
    fn load() -> Option<Self> {
        let raw = std::fs::read(CONFIG_PATH).ok()?;
        let cfg: Self = serde_json::from_slice(&raw).ok()?;
        (!cfg.backend_url.trim().is_empty()).then_some(cfg)
    }

    fn save(&self) -> Result<()> {
        let path = Path::new(CONFIG_PATH);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, serde_json::to_vec_pretty(self)?)?;
        Ok(())
    }
}

#[derive(Clone)]
struct UpstreamTarget {
    backend_url: String,
    token: Option<String>,
}

#[derive(Clone)]
struct GatewayState {
    target: Arc<RwLock<UpstreamTarget>>,
    gateway_origin: String,
    client: reqwest::Client,
    probe_client: reqwest::Client,
    desktop: Arc<Mutex<LocalDesktopAvatar>>,
    service_busy: Arc<AtomicBool>,
    service_stopped_by_user: Arc<AtomicBool>,
}

fn normalize_url(raw: &str) -> Result<String> {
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

fn is_loopback_url(url: &str) -> bool {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| matches!(h, "127.0.0.1" | "localhost" | "::1")))
        .unwrap_or(false)
}

fn is_loopback_host(host: &str) -> bool {
    if let Some(rest) = host.strip_prefix("[::1]") {
        return rest.is_empty() || rest.starts_with(':');
    }
    let name = host.rsplit_once(':').map_or(host, |(n, _)| n);
    matches!(name, "127.0.0.1" | "localhost")
}

fn require_loopback_host(headers: &HeaderMap) -> Result<(), Response> {
    let host = headers.get(HOST).and_then(|h| h.to_str().ok()).unwrap_or_default();
    if is_loopback_host(host) {
        Ok(())
    } else {
        Err((
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "loopback Host header required" })),
        )
            .into_response())
    }
}

fn require_vtuber(headers: &HeaderMap) -> Result<(), Response> {
    if headers.get("x-vtuber").and_then(|v| v.to_str().ok()) == Some("1") {
        Ok(())
    } else {
        Err((
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "missing x-vtuber: 1 header" })),
        )
            .into_response())
    }
}

async fn probe_status(client: &reqwest::Client, base_url: &str, token: Option<&str>) -> bool {
    let mut req = client.get(format!("{base_url}/status"));
    if let Some(tok) = token.filter(|s| !s.is_empty()) {
        req = req.bearer_auth(tok);
    }
    match vtuber::usage::send_free(req).await {
        Ok(resp) => resp.status().is_success(),
        Err(_) => false,
    }
}

async fn resolve_initial_url(cli_url: Option<&str>, token: Option<&str>) -> String {
    if let Some(u) = cli_url.and_then(|s| normalize_url(s).ok()) {
        return u;
    }
    if let Ok(env_u) = std::env::var("NOVA_URL")
        && let Ok(u) = normalize_url(&env_u)
    {
        return u;
    }
    let probe = reqwest::Client::builder()
        .timeout(Duration::from_millis(400))
        .build()
        .unwrap_or_default();
    if let Some(cfg) = ConsoleConfig::load()
        && let Ok(saved) = normalize_url(&cfg.backend_url)
    {
        if !is_loopback_url(&saved) || probe_status(&probe, &saved, token).await {
            return saved;
        }
    }
    for candidate in ["http://127.0.0.1:8766", "http://127.0.0.1:8765"] {
        if probe_status(&probe, candidate, token).await {
            return candidate.to_string();
        }
    }
    "http://127.0.0.1:8766".to_string()
}

fn connect_page_html() -> &'static str {
    r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<link rel="icon" type="image/png" href="/favicon.png">
<title>Nova Studio Backend</title>
<style>
  :root {
    --bg: #0d0d0f;
    --card: #171719;
    --line: rgba(255, 255, 255, 0.1);
    --ink: #f7f3ef;
    --mute: rgba(247, 243, 239, 0.68);
    --accent: #ff9945;
    --accent-on: #16100b;
    --green: #4ade80;
    --red: #f87171;
  }
  * { box-sizing: border-box; }
  html, body { height: 100%; margin: 0; background: var(--bg); color: var(--ink); font: 14px/1.5 system-ui, -apple-system, sans-serif; }
  body { display: grid; place-items: center; padding: 24px; }
  .card { width: min(500px, 100%); background: var(--card); border: 1px solid var(--line); border-radius: 18px; padding: 26px; display: grid; gap: 16px; }
  .head { display: flex; align-items: center; gap: 12px; }
  .mark { width: 38px; height: 38px; border-radius: 11px; object-fit: contain; display: block; }
  h1 { margin: 0; font-size: 20px; font-weight: 600; }
  .sub { margin: 0; color: var(--mute); font-size: 13px; }
  label { display: grid; gap: 6px; font-size: 13px; color: var(--mute); }
  input { width: 100%; min-height: 40px; padding: 0 12px; border-radius: 10px; border: 1px solid var(--line); background: #0f0f12; color: var(--ink); font: inherit; }
  input:focus { outline: 2px solid rgba(255,153,69,.5); border-color: var(--accent); }
  .row { display: flex; gap: 8px; flex-wrap: wrap; align-items: center; }
  button, a.btn { min-height: 38px; padding: 0 14px; border-radius: 999px; border: 1px solid var(--line); background: rgba(255,255,255,.06); color: var(--ink); font: inherit; font-weight: 550; cursor: pointer; text-decoration: none; display: inline-flex; align-items: center; }
  button.primary { background: var(--accent); border-color: var(--accent); color: var(--accent-on); font-weight: 650; }
  button:hover, a.btn:hover { border-color: rgba(255,153,69,.55); }
  .presets { display: flex; gap: 8px; flex-wrap: wrap; }
  .preset { min-height: 30px; padding: 0 10px; font-size: 12px; }
  .status { font-size: 13px; display: flex; align-items: center; gap: 8px; }
  .dot { width: 8px; height: 8px; border-radius: 50%; background: var(--mute); }
  .dot.ok { background: var(--green); }
  .dot.bad { background: var(--red); }
</style>
</head>
<body>
  <form class="card" id="form">
    <div class="head">
      <img class="mark" src="/favicon.png" alt="Nova">
      <div>
        <h1>Nova Studio</h1>
        <p class="sub">Choose the Nova backend this desktop window connects to.</p>
      </div>
    </div>
    <div class="status"><span class="dot" id="dot"></span><span id="state">Checking connection...</span></div>
    <label>
      Backend URL
      <input id="url" type="text" placeholder="http://127.0.0.1:8766" autocomplete="off" required>
    </label>
    <div class="presets">
      <button type="button" class="preset" data-url="http://127.0.0.1:8766">Container (8766)</button>
      <button type="button" class="preset" data-url="http://127.0.0.1:8765">Local (8765)</button>
    </div>
    <label>
      Bearer token (optional, kept in memory only)
      <input id="token" type="password" placeholder="Leave blank for local Nova" autocomplete="off">
    </label>
    <div class="row">
      <button type="submit" class="primary">Connect</button>
      <a class="btn" href="/studio/">Back to Studio</a>
    </div>
  </form>
<script>
const urlEl = document.getElementById('url');
const tokEl = document.getElementById('token');
const dotEl = document.getElementById('dot');
const stateEl = document.getElementById('state');
let touched = false;
urlEl.addEventListener('input', () => touched = true);
for (const b of document.querySelectorAll('[data-url]')) {
  b.addEventListener('click', () => { urlEl.value = b.dataset.url; touched = true; });
}
async function poll(autoRedirect) {
  try {
    const r = await fetch('/__desktop/status', { cache: 'no-store' });
    const d = await r.json();
    if (!touched && !urlEl.value) urlEl.value = d.backend_url || '';
    if (d.connected) {
      dotEl.className = 'dot ok';
      stateEl.textContent = 'Connected to ' + d.backend_url;
      if (autoRedirect) location.href = '/studio/';
    } else {
      dotEl.className = 'dot bad';
      stateEl.textContent = 'Waiting for ' + d.backend_url;
    }
  } catch {
    dotEl.className = 'dot bad';
    stateEl.textContent = 'Desktop gateway unavailable';
  }
}
document.getElementById('form').addEventListener('submit', async (ev) => {
  ev.preventDefault();
  stateEl.textContent = 'Connecting...';
  const r = await fetch('/__desktop/connect', {
    method: 'POST',
    headers: { 'content-type': 'application/json', 'x-vtuber': '1' },
    body: JSON.stringify({ backend_url: urlEl.value, token: tokEl.value || null })
  });
  if (r.ok) {
    location.href = '/studio/';
  } else {
    const d = await r.json().catch(() => ({}));
    dotEl.className = 'dot bad';
    stateEl.textContent = d.error || 'Could not update backend URL.';
  }
});
const auto = location.pathname !== '/__desktop/connect';
void poll(auto);
setInterval(() => void poll(auto), 2500);
</script>
</body>
</html>
"#
}

async fn desktop_status(State(s): State<GatewayState>, headers: HeaderMap) -> Response {
    if let Err(r) = require_loopback_host(&headers) {
        return r;
    }
    let target = s.target.read().await.clone();
    let connected = probe_status(&s.probe_client, &target.backend_url, target.token.as_deref()).await;
    (
        [(CACHE_CONTROL, "no-store")],
        Json(json!({
            "backend_url": target.backend_url,
            "has_token": target.token.as_ref().is_some_and(|t| !t.is_empty()),
            "connected": connected,
        })),
    )
        .into_response()
}

async fn desktop_connect_page(headers: HeaderMap) -> Response {
    if let Err(r) = require_loopback_host(&headers) {
        return r;
    }
    ([(CACHE_CONTROL, "no-store")], Html(connect_page_html())).into_response()
}

#[derive(Deserialize)]
struct ConnectBody {
    backend_url: String,
    #[serde(default)]
    token: Option<String>,
}

async fn desktop_connect_set(
    State(s): State<GatewayState>,
    headers: HeaderMap,
    Json(body): Json<ConnectBody>,
) -> Response {
    if let Err(r) = require_loopback_host(&headers) {
        return r;
    }
    if let Err(r) = require_vtuber(&headers) {
        return r;
    }
    let url = match normalize_url(&body.backend_url) {
        Ok(u) => u,
        Err(e) => {
            return (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response();
        }
    };
    let mut guard = s.target.write().await;
    guard.backend_url = url.clone();
    if let Some(tok) = body.token {
        let trimmed = tok.trim().to_string();
        guard.token = (!trimmed.is_empty()).then_some(trimmed);
    }
    let _ = ConsoleConfig { backend_url: url.clone() }.save();
    Json(json!({ "ok": true, "backend_url": url })).into_response()
}

#[derive(Default, Deserialize)]
struct DesktopAvatarBody {
    #[serde(default)]
    on: Option<bool>,
}

async fn get_desktop_avatar(State(s): State<GatewayState>, req: Request) -> Response {
    if let Err(r) = require_loopback_host(req.headers()) {
        return r;
    }
    if desktop_avatar::can_run_locally() {
        let st = s.desktop.lock().unwrap().status();
        return ([(CACHE_CONTROL, "no-store")], Json(st)).into_response();
    }
    proxy_request(State(s), req).await
}

async fn set_desktop_avatar(State(s): State<GatewayState>, req: Request) -> Response {
    if let Err(r) = require_loopback_host(req.headers()) {
        return r;
    }
    if let Err(r) = require_vtuber(req.headers()) {
        return r;
    }
    if !desktop_avatar::can_run_locally() {
        return proxy_request(State(s), req).await;
    }
    let body = match axum::body::to_bytes(req.into_body(), 64 * 1024).await {
        Ok(b) => b,
        Err(_) => {
            return (StatusCode::BAD_REQUEST, Json(json!({ "error": "invalid request body" })))
                .into_response();
        }
    };
    let parsed: DesktopAvatarBody = if body.is_empty() {
        DesktopAvatarBody::default()
    } else {
        serde_json::from_slice(&body).unwrap_or_default()
    };
    let origin = s.gateway_origin.clone();
    let desktop = s.desktop.clone();
    match tokio::task::spawn_blocking(move || desktop.lock().unwrap().set(&origin, parsed.on)).await {
        Ok(Ok(st)) => Json(st).into_response(),
        Ok(Err(msg)) => (StatusCode::CONFLICT, Json(json!({ "error": msg }))).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("desktop avatar task failed: {e}") })),
        )
            .into_response(),
    }
}

fn wants_html(method: &axum::http::Method, headers: &HeaderMap) -> bool {
    *method == axum::http::Method::GET
        && headers
            .get(ACCEPT)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|a| a.contains("text/html"))
}

fn build_upstream_url(base: &str, uri: &axum::http::Uri) -> String {
    let pq = uri.path_and_query().map(|p| p.as_str()).unwrap_or("/");
    format!("{base}{pq}")
}

fn rewrite_location(loc: &str, backend_url: &str) -> String {
    let prefix = format!("{backend_url}/");
    if let Some(rest) = loc.strip_prefix(&prefix) {
        format!("/{rest}")
    } else if loc == backend_url {
        "/".to_string()
    } else {
        loc.to_string()
    }
}

async fn proxy_request(State(s): State<GatewayState>, req: Request) -> Response {
    if let Err(r) = require_loopback_host(req.headers()) {
        return r;
    }
    let (parts, body) = req.into_parts();
    let target = s.target.read().await.clone();
    let upstream_url = build_upstream_url(&target.backend_url, &parts.uri);

    let mut out = s.client.request(parts.method.clone(), &upstream_url);
    for name in [
        CONTENT_TYPE,
        ACCEPT,
        RANGE,
        IF_NONE_MATCH,
        IF_MODIFIED_SINCE,
        CACHE_CONTROL,
    ] {
        if let Some(val) = parts.headers.get(&name) {
            out = out.header(name, val);
        }
    }
    if let Some(val) = parts.headers.get("x-vtuber") {
        out = out.header("x-vtuber", val);
    }
    if let Some(tok) = target.token.as_deref().filter(|t| !t.is_empty()) {
        out = out.bearer_auth(tok);
    }
    if !matches!(parts.method, axum::http::Method::GET | axum::http::Method::HEAD) {
        let bytes: Bytes = match axum::body::to_bytes(body, MAX_BODY_BYTES).await {
            Ok(b) => b,
            Err(e) => {
                return (
                    StatusCode::PAYLOAD_TOO_LARGE,
                    Json(json!({ "error": format!("request body error: {e}") })),
                )
                    .into_response();
            }
        };
        if !bytes.is_empty() {
            out = out.body(bytes);
        }
    }

    let resp = match vtuber::usage::send_free(out).await {
        Ok(r) => r,
        Err(e) => {
            if wants_html(&parts.method, &parts.headers) {
                return (
                    StatusCode::BAD_GATEWAY,
                    [(CACHE_CONTROL, "no-store")],
                    Html(connect_page_html()),
                )
                    .into_response();
            }
            return (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "error": format!("Could not reach {}: {e}", target.backend_url) })),
            )
                .into_response();
        }
    };

    let status = resp.status();
    let src_headers = resp.headers().clone();
    let stream = futures::stream::unfold(resp, |mut r| async move {
        match r.chunk().await {
            Ok(Some(chunk)) => Some((Ok::<_, std::io::Error>(chunk), r)),
            Ok(None) => None,
            Err(e) => Some((Err(std::io::Error::other(e)), r)),
        }
    });
    let mut builder = Response::builder().status(status);
    for name in [
        CONTENT_TYPE,
        CACHE_CONTROL,
        ETAG,
        ACCEPT_RANGES,
        CONTENT_RANGE,
        CONTENT_LENGTH,
    ] {
        if let Some(val) = src_headers.get(&name) {
            builder = builder.header(name, val);
        }
    }
    for name in [
        axum::http::HeaderName::from_static("cross-origin-opener-policy"),
        axum::http::HeaderName::from_static("cross-origin-embedder-policy"),
        axum::http::HeaderName::from_static("cross-origin-resource-policy"),
    ] {
        if let Some(val) = src_headers.get(&name) {
            builder = builder.header(name, val);
        }
    }
    if let Some(loc) = src_headers.get(LOCATION).and_then(|v| v.to_str().ok()) {
        let rewritten = rewrite_location(loc, &target.backend_url);
        if let Ok(val) = HeaderValue::from_str(&rewritten) {
            builder = builder.header(LOCATION, val);
        }
    }
    builder
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

async fn isolation_headers(req: Request, next: axum::middleware::Next) -> Response {
    let mut resp = next.run(req).await;
    let h = resp.headers_mut();
    for (name, value) in [
        ("cross-origin-opener-policy", "same-origin"),
        ("cross-origin-embedder-policy", "require-corp"),
        ("cross-origin-resource-policy", "same-origin"),
    ] {
        let key = axum::http::HeaderName::from_static(name);
        h.entry(key).or_insert_with(|| HeaderValue::from_static(value));
    }
    resp
}

#[derive(Default, Deserialize)]
struct HostScreenQuery {
    window: Option<String>,
}

async fn get_host_screen(
    headers: HeaderMap,
    axum::extract::Query(query): axum::extract::Query<HostScreenQuery>,
) -> Response {
    if let Err(r) = require_loopback_host(&headers) {
        return r;
    }
    if let Err(r) = require_vtuber(&headers) {
        return r;
    }
    match vtuber::computer::capture_local_screen_frame(query.window.as_deref()).await {
        Ok(Some(data_url)) => (
            [(CACHE_CONTROL, "no-store")],
            Json(json!({ "ok": true, "data_url": data_url })),
        )
            .into_response(),
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": "no local screen frame available" })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": format!("{e:#}") })),
        )
            .into_response(),
    }
}

async fn get_service_status(State(s): State<GatewayState>, headers: HeaderMap) -> Response {
    if let Err(r) = require_loopback_host(&headers) {
        return r;
    }
    let target = s.target.read().await.clone();
    let running = probe_status(&s.probe_client, &target.backend_url, target.token.as_deref()).await;
    let busy = s.service_busy.load(Ordering::SeqCst);
    let stopped_by_user = s.service_stopped_by_user.load(Ordering::SeqCst);
    let container_running = tokio::task::spawn_blocking(|| {
        let out = Command::new("podman")
            .args(["inspect", "-f", "{{.State.Running}}", "nova-vtuber"])
            .output();
        match out {
            Ok(o) if o.status.success() => {
                String::from_utf8_lossy(&o.stdout).trim().eq_ignore_ascii_case("true")
            }
            _ => false,
        }
    })
    .await
    .unwrap_or(false);
    (
        [(CACHE_CONTROL, "no-store")],
        Json(json!({
            "running": running,
            "container_running": container_running,
            "busy": busy,
            "stopped_by_user": stopped_by_user,
            "backend_url": target.backend_url,
            "can_manage": true,
        })),
    )
        .into_response()
}

#[derive(Deserialize)]
struct ServicePowerBody {
    action: String,
}

async fn post_service_power(
    State(s): State<GatewayState>,
    headers: HeaderMap,
    Json(body): Json<ServicePowerBody>,
) -> Response {
    if let Err(r) = require_loopback_host(&headers) {
        return r;
    }
    if let Err(r) = require_vtuber(&headers) {
        return r;
    }
    let action = body.action.trim().to_ascii_lowercase();
    if !matches!(action.as_str(), "stop" | "start" | "restart") {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "action must be stop, start, or restart" })),
        )
            .into_response();
    }
    if s.service_busy
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return (
            StatusCode::CONFLICT,
            Json(json!({ "ok": false, "error": "a service power change is already in progress" })),
        )
            .into_response();
    }
    let target = s.target.read().await.clone();
    let result = match action.as_str() {
        "stop" => {
            s.service_stopped_by_user.store(true, Ordering::SeqCst);
            // Best-effort disconnect active calls before stopping container.
            for id in ["mumble", "discord"] {
                let mut req = s.probe_client.post(format!("{}/integrations/{id}/disconnect", target.backend_url));
                req = req.header("x-vtuber", "1");
                if let Some(tok) = target.token.as_deref().filter(|t| !t.is_empty()) {
                    req = req.bearer_auth(tok);
                }
                let _ = vtuber::usage::send_free(req).await;
            }
            let desktop = s.desktop.clone();
            let origin = s.gateway_origin.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let _ = desktop.lock().unwrap().set(&origin, Some(false));
            })
            .await;
            let podman_ok = tokio::task::spawn_blocking(|| {
                Command::new("podman")
                    .args(["stop", "-t", "4", "nova-vtuber"])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .map(|st| st.success())
                    .unwrap_or(false)
            })
            .await
            .unwrap_or(false);
            if !podman_ok {
                let mut req = s.probe_client.post(format!("{}/__service/power", target.backend_url));
                req = req.header("x-vtuber", "1").json(&json!({ "action": "stop" }));
                if let Some(tok) = target.token.as_deref().filter(|t| !t.is_empty()) {
                    req = req.bearer_auth(tok);
                }
                let _ = vtuber::usage::send_free(req).await;
            }
            Ok("stopped")
        }
        "start" | "restart" => {
            s.service_stopped_by_user.store(false, Ordering::SeqCst);
            let run = tokio::task::spawn_blocking(|| {
                let output = Command::new("bash")
                    .arg("scripts/start-nova-container.sh")
                    .output();
                match output {
                    Ok(o) if o.status.success() => Ok(()),
                    Ok(o) => Err(format!(
                        "start script failed: {}",
                        String::from_utf8_lossy(&o.stderr).trim()
                    )),
                    Err(e) => Err(format!("could not run start script: {e}")),
                }
            })
            .await
            .unwrap_or_else(|e| Err(format!("start task failed: {e}")));
            match run {
                Ok(()) => Ok("started"),
                Err(msg) => Err(msg),
            }
        }
        _ => unreachable!(),
    };
    s.service_busy.store(false, Ordering::SeqCst);
    match result {
        Ok(state_str) => {
            let running = probe_status(&s.probe_client, &target.backend_url, target.token.as_deref()).await;
            Json(json!({
                "ok": true,
                "state": state_str,
                "running": running,
                "stopped_by_user": s.service_stopped_by_user.load(Ordering::SeqCst),
            }))
            .into_response()
        }
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": err })),
        )
            .into_response(),
    }
}

fn build_router(state: GatewayState) -> Router {
    Router::new()
        .route("/favicon.png", get(|| async {
            ([(CONTENT_TYPE, "image/png"), (CACHE_CONTROL, "no-cache")], &include_bytes!("../ui/favicon.png")[..])
        }))
        .route("/favicon.ico", get(|| async {
            ([(CONTENT_TYPE, "image/x-icon"), (CACHE_CONTROL, "no-cache")], &include_bytes!("../ui/favicon.ico")[..])
        }))
        .route("/__desktop/status", get(desktop_status))
        .route("/__desktop/connect", get(desktop_connect_page).post(desktop_connect_set))
        .route("/__service/status", get(get_service_status))
        .route("/__service/power", axum::routing::post(post_service_power))
        .route("/avatar/desktop", get(get_desktop_avatar).post(set_desktop_avatar))
        .route("/host/screen", get(get_host_screen))
        .fallback(proxy_request)
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(axum::middleware::from_fn(isolation_headers))
        .with_state(state)
}

fn build_gateway_state(backend_url: String, token: Option<String>, gateway_origin: String) -> Result<GatewayState> {
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(4))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let probe_client = reqwest::Client::builder()
        .connect_timeout(Duration::from_millis(600))
        .timeout(Duration::from_millis(800))
        .build()?;
    Ok(GatewayState {
        target: Arc::new(RwLock::new(UpstreamTarget { backend_url, token })),
        gateway_origin,
        client,
        probe_client,
        desktop: Arc::new(Mutex::new(LocalDesktopAvatar::default())),
        service_busy: Arc::new(AtomicBool::new(false)),
        service_stopped_by_user: Arc::new(AtomicBool::new(false)),
    })
}

fn find_studio_binary() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(env_bin) = std::env::var_os("NOVA_STUDIO_BIN") {
        candidates.push(PathBuf::from(env_bin));
    }
    candidates.push(PathBuf::from("desktop-app/nova-studio"));
    candidates.push(PathBuf::from("theater/src-tauri/target/release/nova-studio-desktop"));
    candidates.into_iter().find(|p| p.is_file())
}

fn spawn_studio_window(studio_url: &str) -> Result<Child> {
    let prefer_tauri = std::env::var("NOVA_STUDIO_ENGINE").ok().as_deref() == Some("tauri");
    if prefer_tauri
        && let Some(bin) = find_studio_binary()
    {
        return Command::new(&bin)
            .env("NOVA_STUDIO_URL", studio_url)
            .stdin(Stdio::null())
            .spawn()
            .with_context(|| format!("failed to launch {}", bin.display()));
    }
    let profile = PathBuf::from("data/studio-desktop-profile");
    let _ = std::fs::create_dir_all(&profile);
    for browser in ["chromium-browser", "chromium", "google-chrome"] {
        let mut cmd = Command::new(browser);
        cmd.args([
            format!("--app={studio_url}"),
            "--class=nova-studio".into(),
            format!("--user-data-dir={}", profile.display()),
            "--window-size=1440,900".into(),
            "--no-first-run".into(),
            "--no-default-browser-check".into(),
            "--disable-backgrounding-occluded-windows".into(),
            "--disable-renderer-backgrounding".into(),
            "--disable-background-timer-throttling".into(),
        ]);
        if let Ok(child) = cmd.stdin(Stdio::null()).spawn() {
            return Ok(child);
        }
    }
    if let Some(bin) = find_studio_binary() {
        return Command::new(&bin)
            .env("NOVA_STUDIO_URL", studio_url)
            .stdin(Stdio::null())
            .spawn()
            .with_context(|| format!("failed to launch {}", bin.display()));
    }
    bail!("No Chromium browser or native Nova Studio binary found.");
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let token = args
        .token
        .or_else(|| std::env::var("NOVA_API_TOKEN").ok())
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());
    let backend_url = resolve_initial_url(args.url.as_deref(), token.as_deref()).await;

    let listener = tokio::net::TcpListener::bind(("127.0.0.1", args.listen_port))
        .await
        .context("bind local Nova Studio gateway")?;
    let addr = listener.local_addr()?;
    let gateway_origin = format!("http://127.0.0.1:{}", addr.port());
    let studio_url = format!("{gateway_origin}/studio/");

    let state = build_gateway_state(backend_url.clone(), token, gateway_origin)?;
    let app = build_router(state);

    eprintln!("Nova Studio gateway: {studio_url} -> {backend_url}");
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    if args.gateway_only {
        tokio::signal::ctrl_c().await?;
    } else {
        let started = std::time::Instant::now();
        let mut child = spawn_studio_window(&studio_url)?;
        let _ = tokio::task::spawn_blocking(move || child.wait()).await;
        // Chromium exits quickly when delegating the window to an existing browser process.
        if started.elapsed() < std::time::Duration::from_secs(3) {
            tokio::signal::ctrl_c().await?;
        }
    }
    server.abort();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::response::sse::{Event as SseEvent, Sse};
    use axum::response::Redirect;
    use axum::routing::post;
    use futures::stream;
    use serde_json::Value;
    use std::convert::Infallible;

    async fn spawn_mock_backend() -> String {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new()
            .route("/status", get(|| async { Json(json!({ "ok": true })) }))
            .route("/studio/", get(|| async { Html("<h1>Nova Studio Mock</h1>") }))
            .route("/studio", get(|| async { Redirect::temporary("/studio/") }))
            .route("/", get(|| async { Html("<h1>Console Embed Mock</h1>") }))
            .route(
                "/say",
                post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                    let has_csrf = headers.get("x-vtuber").and_then(|v| v.to_str().ok()) == Some("1");
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_string();
                    Json(json!({ "csrf": has_csrf, "auth": auth, "text": body["text"] }))
                }),
            )
            .route(
                "/events",
                get(|| async {
                    let items = vec![
                        Ok::<_, Infallible>(SseEvent::default().event("meter").data(r#"{"level":0.2}"#)),
                        Ok::<_, Infallible>(SseEvent::default().event("reply").data(r#"{"text":"hi"}"#)),
                    ];
                    Sse::new(stream::iter(items))
                }),
            );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        format!("http://127.0.0.1:{}", addr.port())
    }

    async fn spawn_gateway(backend_url: String, token: Option<String>) -> String {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let origin = format!("http://127.0.0.1:{}", addr.port());
        let state = build_gateway_state(backend_url, token, origin.clone()).unwrap();
        let app = build_router(state);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        origin
    }

    #[tokio::test]
    async fn proxies_studio_embed_csrf_redirect_and_sse() {
        let backend = spawn_mock_backend().await;
        let gw = spawn_gateway(backend, Some("secret-tok".into())).await;
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();

        let studio = vtuber::usage::send_free(http.get(format!("{gw}/studio/"))).await.unwrap();
        assert_eq!(studio.status(), StatusCode::OK);
        assert_eq!(studio.headers().get("cross-origin-opener-policy").unwrap(), "same-origin");
        assert_eq!(studio.headers().get("cross-origin-embedder-policy").unwrap(), "require-corp");
        assert!(studio.text().await.unwrap().contains("Nova Studio Mock"));

        let embed = vtuber::usage::send_free(http.get(format!("{gw}/?embed=studio"))).await.unwrap();
        assert_eq!(embed.status(), StatusCode::OK);
        assert!(embed.text().await.unwrap().contains("Console Embed Mock"));

        let redir = vtuber::usage::send_free(http.get(format!("{gw}/studio"))).await.unwrap();
        assert_eq!(redir.status(), StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(redir.headers().get(LOCATION).unwrap(), "/studio/");

        let say = vtuber::usage::send_free(
            http.post(format!("{gw}/say"))
                .header("x-vtuber", "1")
                .json(&json!({ "text": "hello" })),
        )
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
        assert_eq!(say["csrf"], true);
        assert_eq!(say["auth"], "Bearer secret-tok");
        assert_eq!(say["text"], "hello");

        let mut sse = vtuber::usage::send_free(http.get(format!("{gw}/events"))).await.unwrap();
        assert_eq!(sse.status(), StatusCode::OK);
        let mut seen = String::new();
        while let Some(chunk) = sse.chunk().await.unwrap() {
            seen.push_str(&String::from_utf8_lossy(&chunk));
        }
        assert!(seen.contains("event: meter"));
        assert!(seen.contains("event: reply"));
    }

    #[tokio::test]
    async fn rejects_non_loopback_host() {
        let backend = spawn_mock_backend().await;
        let gw = spawn_gateway(backend, None).await;
        let http = reqwest::Client::new();
        let r = vtuber::usage::send_free(http.get(format!("{gw}/studio/")).header("host", "evil.example"))
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn desktop_avatar_enforces_csrf_and_returns_schema() {
        let backend = spawn_mock_backend().await;
        let gw = spawn_gateway(backend, None).await;
        let http = reqwest::Client::new();
        let st = vtuber::usage::send_free(http.get(format!("{gw}/avatar/desktop")))
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert!(st.get("running").is_some());
        assert!(st.get("mode").is_some());
        assert!(st.get("binary_ready").is_some());
        assert!(st.get("display").is_some());

        let denied = vtuber::usage::send_free(http.post(format!("{gw}/avatar/desktop")))
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn desktop_connect_switches_backend_url_live() {
        let b1 = spawn_mock_backend().await;
        let b2 = spawn_mock_backend().await;
        let gw = spawn_gateway(b1.clone(), None).await;
        let http = reqwest::Client::new();

        let r = vtuber::usage::send_free(
            http.post(format!("{gw}/__desktop/connect"))
                .header("x-vtuber", "1")
                .json(&json!({ "backend_url": b2 })),
        )
        .await
        .unwrap();
        assert_eq!(r.status(), StatusCode::OK);

        let st = vtuber::usage::send_free(http.get(format!("{gw}/__desktop/status")))
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(st["backend_url"], b2);
        assert_eq!(st["connected"], true);
    }
}
