//! Local window: serves one page and streams bus events + the live meter to it (SSE).
//! Binds to 127.0.0.1 only.

use crate::audit::{OperatorLabel, ReleaseOutcome, ReviewAction, ReviewQueue, Status};
use crate::brain::Brain;
use crate::events::Bus;
use crate::session::Meter;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures::stream::{Stream, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio_stream::wrappers::{BroadcastStream, IntervalStream};

const PAGE: &str = include_str!("ui/index.html");

#[derive(Clone)]
struct AppState {
    bus: Bus,
    meter: Arc<Mutex<Meter>>,
    muted: Arc<AtomicBool>,
    status: Arc<Mutex<Value>>,
    brain: Option<Arc<Brain>>,
    freshness_ttl_s: f64,
    label_retention_days: u32,
    vrm_path: std::path::PathBuf,
    animations_dir: std::path::PathBuf,
    avatar_tuning: Arc<Mutex<crate::avatar::AvatarTuning>>,
    avatar_telemetry: Arc<Mutex<std::collections::VecDeque<Value>>>,
}

fn now_wall() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn require_vtuber(headers: &HeaderMap) -> Result<(), Response> {
    if headers.get("x-vtuber").and_then(|v| v.to_str().ok()) == Some("1") {
        Ok(())
    } else {
        Err((StatusCode::FORBIDDEN, Json(json!({"error": "missing x-vtuber: 1 header"}))).into_response())
    }
}

fn err_resp(code: StatusCode, msg: impl Into<String>) -> Response {
    (code, Json(json!({"error": msg.into()}))).into_response()
}

fn require_audit(s: &AppState) -> Result<(Arc<Brain>, Arc<ReviewQueue>), Response> {
    let b = s.brain.as_ref().ok_or_else(|| err_resp(StatusCode::SERVICE_UNAVAILABLE, "brain offline"))?;
    let q = b.audit_queue().ok_or_else(|| err_resp(StatusCode::SERVICE_UNAVAILABLE, "audit disabled"))?;
    Ok((b.clone(), q))
}

/// `status` is shown in the window's header (brain on/off, model); update it any time.
pub async fn serve(
    bus: Bus,
    meter: Arc<Mutex<Meter>>,
    muted: Arc<AtomicBool>,
    status: Arc<Mutex<Value>>,
    port: u16,
) -> anyhow::Result<String> {
    serve_with_brain(bus, meter, muted, status, port, None, 45.0, 30,
        crate::avatar::AvatarConfig::default().vrm_path.into()).await
}

#[allow(clippy::too_many_arguments)]
pub async fn serve_with_brain(
    bus: Bus,
    meter: Arc<Mutex<Meter>>,
    muted: Arc<AtomicBool>,
    status: Arc<Mutex<Value>>,
    port: u16,
    brain: Option<Arc<Brain>>,
    freshness_ttl_s: f64,
    label_retention_days: u32,
    vrm_path: std::path::PathBuf,
) -> anyhow::Result<String> {
    let avatar_cfg = crate::avatar::AvatarConfig {
        vrm_path: vrm_path.to_string_lossy().into_owned(),
        ..Default::default()
    };
    serve_with_avatar(bus, meter, muted, status, port, brain, freshness_ttl_s, label_retention_days, avatar_cfg).await
}

#[allow(clippy::too_many_arguments)]
pub async fn serve_with_avatar(
    bus: Bus,
    meter: Arc<Mutex<Meter>>,
    muted: Arc<AtomicBool>,
    status: Arc<Mutex<Value>>,
    port: u16,
    brain: Option<Arc<Brain>>,
    freshness_ttl_s: f64,
    label_retention_days: u32,
    avatar_cfg: crate::avatar::AvatarConfig,
) -> anyhow::Result<String> {
    use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
    let vrm_path = std::path::PathBuf::from(&avatar_cfg.vrm_path);
    let animations_dir = std::path::PathBuf::from(&avatar_cfg.animations_dir);
    let avatar_tuning = Arc::new(Mutex::new(avatar_cfg.tuning()));
    let avatar_telemetry = Arc::new(Mutex::new(std::collections::VecDeque::with_capacity(180)));
    let app = Router::new()
        .route("/avatar", get(|| async {
            ([(CACHE_CONTROL, "no-store")], Html(include_str!("ui/avatar.html")))
        }))
        .route("/avatar.js", get(|| async {
            ([(CONTENT_TYPE, "text/javascript; charset=utf-8"), (CACHE_CONTROL, "no-store")], include_str!("ui/avatar.js"))
        }))
        .route("/avatar/vendor.js", get(|| async {
            ([(CONTENT_TYPE, "text/javascript; charset=utf-8")], include_str!("ui/vendor/avatar.js"))
        }))
        .route("/avatar/model.vrm", get(avatar_model))
        .route("/avatar/tuning", get(get_avatar_tuning).post(set_avatar_tuning))
        .route("/avatar/telemetry", get(get_avatar_telemetry).post(post_avatar_telemetry))
        .route("/avatar/animations", get(list_avatar_animations))
        .route("/avatar/animations/{name}", get(get_avatar_animation))
        .route("/", get(|| async {
            ([(CACHE_CONTROL, "no-store")], Html(PAGE))
        }))
        .route("/bones.js", get(|| async {
            ([(CONTENT_TYPE, "text/javascript; charset=utf-8"), (CACHE_CONTROL, "no-store")], include_str!("ui/bones.js"))
        }))
        .route("/events", get(events))
        .route("/mute", post(set_mute))
        .route("/say", post(say))
        .route("/voices", get(get_voices))
        .route("/voice", post(set_voice))
        .route("/situation", get(get_situation).post(set_situation))
        .route("/speakers", get(get_speakers))
        .route("/speakers/enroll", post(enroll_speaker))
        .route("/chat", post(post_chat))
        .route("/status", get(|State(s): State<AppState>| async move {
            Json(s.status.lock().unwrap().clone())
        }))
        .route("/audit/turns", get(audit_list_turns))
        .route("/audit/turns/{key}", get(audit_get_turn))
        .route("/audit/queue", get(audit_queue))
        .route("/audit/hold", post(audit_hold))
        .route("/audit/release/{key}", post(audit_release))
        .route("/audit/skip/{key}", post(audit_skip))
        .route("/audit/label/{key}", post(audit_label))
        .route("/interrupt", post(interrupt))
        .with_state(AppState {
            bus,
            meter,
            muted,
            status,
            brain,
            freshness_ttl_s,
            label_retention_days,
            vrm_path,
            animations_dir,
            avatar_tuning,
            avatar_telemetry,
        });
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    let url = format!("http://{}/", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(url)
}

#[derive(Deserialize)]
struct TurnsQuery {
    status: Option<String>,
    source: Option<String>,
    limit: Option<usize>,
}

async fn audit_list_turns(State(s): State<AppState>, Query(q): Query<TurnsQuery>) -> Response {
    let (_, queue) = match require_audit(&s) {
        Ok(x) => x,
        Err(r) => return r,
    };
    let status = match q.status.as_deref().filter(|v| !v.is_empty()) {
        Some(raw) => match Status::parse(raw) {
            Some(st) => Some(st),
            None => return err_resp(StatusCode::BAD_REQUEST, format!("unknown status: {raw}")),
        },
        None => None,
    };
    let source = q.source.as_deref().filter(|v| !v.is_empty());
    let limit = q.limit.unwrap_or(50).clamp(1, 500);
    match queue.store().list_turns(status, source, limit).await {
        Ok(turns) => Json(json!({"turns": turns})).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn audit_get_turn(State(s): State<AppState>, AxumPath(key): AxumPath<String>) -> Response {
    let (_, queue) = match require_audit(&s) {
        Ok(x) => x,
        Err(r) => return r,
    };
    let turn = match queue.store().get_turn(&key).await {
        Ok(Some(t)) => t,
        Ok(None) => return err_resp(StatusCode::NOT_FOUND, format!("unknown turn: {key}")),
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    let labels = queue.store().labels_for(&key).await.unwrap_or_default();
    let log: Vec<Value> = queue
        .store()
        .state_log_for(&key)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|(kind, payload)| json!({"kind": kind, "payload": payload}))
        .collect();
    Json(json!({"turn": turn, "labels": labels, "log": log})).into_response()
}

async fn audit_queue(State(s): State<AppState>) -> Response {
    let (_, queue) = match require_audit(&s) {
        Ok(x) => x,
        Err(r) => return r,
    };
    match queue.snapshot(now_wall()).await {
        Ok(view) => Json(view).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
struct HoldBody {
    #[serde(alias = "on")]
    hold: bool,
}

async fn audit_hold(State(s): State<AppState>, headers: HeaderMap, Json(body): Json<HoldBody>) -> Response {
    if let Err(r) = require_vtuber(&headers) {
        return r;
    }
    let (_, queue) = match require_audit(&s) {
        Ok(x) => x,
        Err(r) => return r,
    };
    match queue.set_hold(body.hold, "", now_wall()).await {
        Ok(()) => Json(json!({"holding": queue.is_holding()})).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
struct ReleaseBody {
    action: Value,
    edited_text: Option<String>,
}

fn parse_review_action(body: ReleaseBody) -> Result<ReviewAction, Response> {
    match body.action {
        Value::String(ref s) if s == "approve_once" => Ok(ReviewAction::ApproveOnce),
        Value::String(ref s) if s == "skip" => Ok(ReviewAction::Skip),
        Value::String(ref s) if s == "edit" => {
            let txt = body.edited_text.ok_or_else(|| err_resp(StatusCode::BAD_REQUEST, "missing edited_text"))?;
            Ok(ReviewAction::Edit(txt))
        }
        Value::Object(ref map) => match map.get("edit").and_then(Value::as_str) {
            Some(txt) => Ok(ReviewAction::Edit(txt.to_string())),
            None => Err(err_resp(StatusCode::BAD_REQUEST, "invalid release action object")),
        },
        _ => Err(err_resp(StatusCode::BAD_REQUEST, "invalid release action")),
    }
}

async fn audit_release(
    State(s): State<AppState>,
    headers: HeaderMap,
    AxumPath(key): AxumPath<String>,
    Json(body): Json<ReleaseBody>,
) -> Response {
    if let Err(r) = require_vtuber(&headers) {
        return r;
    }
    let (brain, queue) = match require_audit(&s) {
        Ok(x) => x,
        Err(r) => return r,
    };
    let action = match parse_review_action(body) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let killed = brain.kill_switch().is_tripped();
    let policy = brain.policy();
    match queue.release(&key, action, &policy, now_wall(), s.freshness_ttl_s, killed).await {
        Ok(ReleaseOutcome::Released { script, blocked_actions, .. }) => {
            let b = brain.clone();
            let k = key.clone();
            let sc = script.clone();
            tokio::spawn(async move {
                let _ = b.speak_released(&k, sc).await;
            });
            Json(json!({"outcome": "released", "script": script, "blocked_actions": blocked_actions})).into_response()
        }
        Ok(ReleaseOutcome::Skipped) => Json(json!({"outcome": "skipped"})).into_response(),
        Ok(ReleaseOutcome::Expired) => Json(json!({"outcome": "expired"})).into_response(),
        Ok(ReleaseOutcome::NotReleasable(why)) => {
            let code = if why.contains("unknown") { StatusCode::NOT_FOUND } else { StatusCode::CONFLICT };
            (code, Json(json!({"outcome": "not_releasable", "reason": why, "error": why}))).into_response()
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn audit_skip(State(s): State<AppState>, headers: HeaderMap, AxumPath(key): AxumPath<String>) -> Response {
    if let Err(r) = require_vtuber(&headers) {
        return r;
    }
    let (brain, queue) = match require_audit(&s) {
        Ok(x) => x,
        Err(r) => return r,
    };
    match queue
        .release(&key, ReviewAction::Skip, &brain.policy(), now_wall(), s.freshness_ttl_s, false)
        .await
    {
        Ok(ReleaseOutcome::Skipped) => Json(json!({"outcome": "skipped"})).into_response(),
        Ok(ReleaseOutcome::NotReleasable(why)) => {
            let code = if why.contains("unknown") { StatusCode::NOT_FOUND } else { StatusCode::CONFLICT };
            (code, Json(json!({"outcome": "not_releasable", "reason": why, "error": why}))).into_response()
        }
        Ok(_) => err_resp(StatusCode::CONFLICT, "unexpected skip outcome"),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct LabelBody {
    transcription: Option<String>,
    intent: Option<String>,
    routing: Option<String>,
    policy: Option<String>,
    response_quality: Option<u8>,
    expected_skill: Option<String>,
    expected_output: Option<String>,
    notes: Option<String>,
    sampled: bool,
    retain_days: Option<u32>,
}

async fn audit_label(
    State(s): State<AppState>,
    headers: HeaderMap,
    AxumPath(key): AxumPath<String>,
    Json(body): Json<LabelBody>,
) -> Response {
    if let Err(r) = require_vtuber(&headers) {
        return r;
    }
    let (_, queue) = match require_audit(&s) {
        Ok(x) => x,
        Err(r) => return r,
    };
    match queue.store().get_turn(&key).await {
        Ok(Some(_)) => {}
        Ok(None) => return err_resp(StatusCode::NOT_FOUND, format!("unknown turn: {key}")),
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
    let now = now_wall();
    let days = body.retain_days.unwrap_or(s.label_retention_days);
    let expires = if days == 0 { 0.0 } else { now + days as f64 * 86_400.0 };
    let label = OperatorLabel {
        id: 0,
        turn_key: key,
        created: now,
        expires,
        transcription: body.transcription,
        intent: body.intent,
        routing: body.routing,
        policy: body.policy,
        response_quality: body.response_quality,
        expected_skill: body.expected_skill,
        expected_output: body.expected_output,
        notes: body.notes,
        sampled: body.sampled,
    };
    match queue.store().add_label(&label).await {
        Ok(id) => Json(json!({"id": id})).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn interrupt(State(s): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(r) = require_vtuber(&headers) {
        return r;
    }
    let Some(brain) = &s.brain else {
        return err_resp(StatusCode::SERVICE_UNAVAILABLE, "brain offline");
    };
    brain.cancel_active_turn("ui_interrupt");
    Json(json!({"interrupted": true})).into_response()
}

#[derive(serde::Deserialize)]
struct MuteBody {
    muted: bool,
}

/// Mutes or unmutes the mic. Requires the custom `x-vtuber` header: browsers only send
/// custom headers cross-origin after a CORS preflight, which this server never approves,
/// so other websites can't flip the mic.
async fn set_mute(
    axum::extract::State(s): axum::extract::State<AppState>,
    headers: HeaderMap,
    axum::Json(body): axum::Json<MuteBody>,
) -> StatusCode {
    if headers.get("x-vtuber").and_then(|v| v.to_str().ok()) != Some("1") {
        return StatusCode::FORBIDDEN;
    }
    s.muted.store(body.muted, Ordering::Relaxed);
    StatusCode::NO_CONTENT
}

#[derive(serde::Deserialize)]
struct SayBody {
    text: String,
}

/// Typed message from the window, handled like a finished spoken turn. Same header guard.
async fn say(
    axum::extract::State(s): axum::extract::State<AppState>,
    headers: HeaderMap,
    axum::Json(body): axum::Json<SayBody>,
) -> StatusCode {
    if headers.get("x-vtuber").and_then(|v| v.to_str().ok()) != Some("1") {
        return StatusCode::FORBIDDEN;
    }
    let text: String = body.text.trim().chars().take(2000).collect();
    if text.is_empty() {
        return StatusCode::BAD_REQUEST;
    }
    s.bus.publish(crate::events::Event::new(crate::events::TYPED_TEXT, serde_json::json!({"text": text})));
    StatusCode::NO_CONTENT
}

#[derive(serde::Deserialize)]
struct VoiceBody {
    voice: String,
}

async fn get_voices() -> Response {
    let cfg_path = std::path::Path::new("config.toml");
    let current = crate::voice::current_voice_id_in(cfg_path);
    Json(json!({
        "voice_id": current,
        "presets": crate::voice::VOICE_PRESETS,
    }))
    .into_response()
}

async fn set_voice(headers: HeaderMap, axum::Json(body): axum::Json<VoiceBody>) -> Response {
    if headers.get("x-vtuber").and_then(|v| v.to_str().ok()) != Some("1") {
        return StatusCode::FORBIDDEN.into_response();
    }
    let cfg_path = std::path::Path::new("config.toml");
    match crate::voice::set_voice_id_in_file(cfg_path, &body.voice) {
        Ok(voice_id) => Json(json!({ "voice_id": voice_id })).into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

#[derive(serde::Deserialize)]
struct SituationBody {
    mode: String,
}

async fn get_situation(State(s): State<AppState>) -> Response {
    let snap = s
        .brain
        .as_ref()
        .map(|b| b.current_situation())
        .unwrap_or_default();
    Json(snap).into_response()
}

async fn set_situation(
    State(s): State<AppState>,
    headers: HeaderMap,
    axum::Json(body): axum::Json<SituationBody>,
) -> Response {
    if let Err(r) = require_vtuber(&headers) {
        return r;
    }
    let Some(brain) = &s.brain else {
        return err_resp(StatusCode::SERVICE_UNAVAILABLE, "brain is off");
    };
    let snap = brain.set_situation_mode(&body.mode);
    Json(snap).into_response()
}

async fn get_speakers(State(s): State<AppState>) -> Response {
    let profiles: Vec<Value> = s
        .brain
        .as_ref()
        .and_then(|b| b.speaker_registry())
        .map(|r| {
            r.profiles()
                .into_iter()
                .map(|p| json!({"id": p.id, "name": p.name, "role": p.role, "trusted": p.trusted, "samples": p.samples}))
                .collect()
        })
        .unwrap_or_default();
    Json(json!({ "speakers": profiles })).into_response()
}

#[derive(serde::Deserialize)]
struct EnrollBody {
    #[serde(default)]
    name: String,
    #[serde(default)]
    role: String,
}

async fn enroll_speaker(
    State(s): State<AppState>,
    headers: HeaderMap,
    axum::Json(body): axum::Json<EnrollBody>,
) -> Response {
    if let Err(r) = require_vtuber(&headers) {
        return r;
    }
    let Some(brain) = &s.brain else {
        return err_resp(StatusCode::SERVICE_UNAVAILABLE, "brain is off");
    };
    let name = if body.name.trim().is_empty() { "Host" } else { body.name.trim() };
    let role = if body.role.trim().is_empty() { "owner" } else { body.role.trim() };
    match brain.enroll_last_speaker(name, role).await {
        Ok(p) => Json(json!({"id": p.id, "name": p.name, "role": p.role, "samples": p.samples})).into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

#[derive(serde::Deserialize)]
struct ChatBody {
    #[serde(default)]
    author: String,
    #[serde(default)]
    platform: String,
    text: String,
}

async fn post_chat(
    State(s): State<AppState>,
    headers: HeaderMap,
    axum::Json(body): axum::Json<ChatBody>,
) -> Response {
    if let Err(r) = require_vtuber(&headers) {
        return r;
    }
    let text: String = body.text.trim().chars().take(500).collect();
    if text.is_empty() {
        return err_resp(StatusCode::BAD_REQUEST, "empty chat text");
    }
    let author: String = body.author.trim().chars().take(64).collect();
    let platform: String = body.platform.trim().chars().take(32).collect();
    s.bus.publish(crate::events::Event::new(
        crate::events::CHAT_MESSAGE,
        json!({
            "author": if author.is_empty() { "viewer" } else { &author },
            "platform": if platform.is_empty() { "chat" } else { &platform },
            "text": text,
        }),
    ));
    StatusCode::NO_CONTENT.into_response()
}

// No user-controlled filenames and no directory serving. A fresh checkout works offline.
async fn avatar_model(State(s): State<AppState>) -> Response {
    use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
    let headers = [(CONTENT_TYPE, "model/gltf-binary"), (CACHE_CONTROL, "no-store")];
    match tokio::fs::read(&s.vrm_path).await {
        Ok(bytes) => (headers, bytes).into_response(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound
            && s.vrm_path == std::path::Path::new(&crate::avatar::AvatarConfig::default().vrm_path) => {
                (headers, &include_bytes!("ui/vendor/polydancer.vrm")[..]).into_response()
            }
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

fn is_safe_anim_stem(stem: &str) -> bool {
    (1..=64).contains(&stem.len())
        && stem.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

#[derive(Deserialize)]
struct AvatarTuningPatch {
    spring_stiffness: Option<f32>,
    talk_amplitude: Option<f32>,
    gesture_amplitude: Option<f32>,
    idle_sway: Option<f32>,
}

async fn get_avatar_tuning(State(s): State<AppState>) -> Response {
    use axum::http::header::CACHE_CONTROL;
    let tuning = *s.avatar_tuning.lock().unwrap();
    ([(CACHE_CONTROL, "no-store")], Json(tuning)).into_response()
}

async fn set_avatar_tuning(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<AvatarTuningPatch>,
) -> Response {
    if let Err(r) = require_vtuber(&headers) {
        return r;
    }
    let next = {
        let mut guard = s.avatar_tuning.lock().unwrap();
        let mut t = *guard;
        if let Some(v) = body.spring_stiffness { t.spring_stiffness = v; }
        if let Some(v) = body.talk_amplitude { t.talk_amplitude = v; }
        if let Some(v) = body.gesture_amplitude { t.gesture_amplitude = v; }
        if let Some(v) = body.idle_sway { t.idle_sway = v; }
        let clamped = t.clamped();
        *guard = clamped;
        clamped
    };
    s.bus.publish(crate::events::Event::new(
        crate::events::AVATAR_TUNING,
        serde_json::to_value(next).unwrap_or_default(),
    ));
    Json(next).into_response()
}

async fn list_avatar_animations(State(s): State<AppState>) -> Response {
    use axum::http::header::CACHE_CONTROL;
    let mut names = Vec::new();
    if let Ok(mut rd) = tokio::fs::read_dir(&s.animations_dir).await {
        while let Ok(Some(entry)) = rd.next_entry().await {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("vrma")) {
                if let Some(stem) = path.file_stem().and_then(|n| n.to_str()) {
                    if is_safe_anim_stem(stem) {
                        names.push(stem.to_string());
                    }
                }
            }
        }
    }
    names.sort();
    ([(CACHE_CONTROL, "no-store")], Json(json!({ "animations": names }))).into_response()
}

async fn get_avatar_animation(State(s): State<AppState>, AxumPath(name): AxumPath<String>) -> Response {
    use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
    let stem = name.strip_suffix(".vrma").unwrap_or(&name);
    if !is_safe_anim_stem(stem) {
        return err_resp(StatusCode::BAD_REQUEST, "invalid animation name");
    }
    let path = s.animations_dir.join(format!("{stem}.vrma"));
    match tokio::fs::read(&path).await {
        Ok(bytes) => ([(CONTENT_TYPE, "model/gltf-binary"), (CACHE_CONTROL, "no-store")], bytes).into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn post_avatar_telemetry(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(mut sample): Json<crate::avatar::AvatarTelemetrySample>,
) -> Response {
    if let Err(r) = require_vtuber(&headers) {
        return r;
    }
    if sample.wall <= 0.0 {
        sample.wall = now_wall();
    }
    let warnings = sample.diagnose();
    let payload = json!({ "sample": sample, "warnings": warnings });
    {
        let mut ring = s.avatar_telemetry.lock().unwrap();
        if ring.len() >= 180 {
            ring.pop_front();
        }
        ring.push_back(payload.clone());
    }
    s.bus.publish(crate::events::Event::new(crate::events::AVATAR_TELEMETRY, payload));
    StatusCode::NO_CONTENT.into_response()
}

async fn get_avatar_telemetry(State(s): State<AppState>) -> Response {
    use axum::http::header::CACHE_CONTROL;
    let items: Vec<Value> = {
        let ring = s.avatar_telemetry.lock().unwrap();
        ring.iter().cloned().collect()
    };
    let now = now_wall();
    let count = items.len();
    let latest = items.last().cloned();
    let connected = latest
        .as_ref()
        .and_then(|v| v["sample"]["wall"].as_f64())
        .is_some_and(|w| (now - w) <= 3.0);

    let mut fps_sum = 0.0f64;
    let mut fps_n = 0usize;
    let mut total_snaps = 0u64;
    let mut total_occluded = 0u64;
    let mut total_dropped_not_speaking = 0u64;
    let mut min_clearance: Option<f64> = None;
    let mut spk_n = 0usize;
    let (mut spk_torso, mut spk_arms, mut spk_hips, mut spk_head) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    let mut recent_warnings: Vec<String> = Vec::new();

    for item in &items {
        let smp = &item["sample"];
        if let Some(fps) = smp["fps"].as_f64().filter(|&f| f > 0.0) {
            fps_sum += fps;
            fps_n += 1;
        }
        total_snaps += smp["snap_count"].as_u64().unwrap_or(0);
        total_occluded += smp["face_occluded_frames"].as_u64().unwrap_or(0);
        total_dropped_not_speaking += smp["visemes_dropped_not_speaking"].as_u64().unwrap_or(0);
        if let Some(c) = smp["min_hand_mouth_cm"].as_f64().filter(|&v| v > 0.0) {
            min_clearance = Some(min_clearance.map_or(c, |m| m.min(c)));
        }
        if smp["phase"].as_str() == Some("speaking") {
            spk_n += 1;
            spk_torso += smp["torso_span_deg"].as_f64().unwrap_or(0.0);
            spk_arms += smp["arms_span_deg"].as_f64().unwrap_or(0.0);
            spk_hips += smp["hips_shift_cm"].as_f64().unwrap_or(0.0);
            spk_head += smp["head_span_deg"].as_f64().unwrap_or(0.0);
        }
        if let Some(ws) = item["warnings"].as_array() {
            for w in ws {
                if let Some(ws_str) = w.as_str() {
                    if recent_warnings.len() < 20 {
                        recent_warnings.push(ws_str.to_string());
                    }
                }
            }
        }
    }

    let recent: Vec<Value> = items.iter().rev().take(20).cloned().collect::<Vec<_>>().into_iter().rev().collect();
    let body = json!({
        "count": count,
        "connected": connected,
        "avg_fps": if fps_n > 0 { fps_sum / fps_n as f64 } else { 0.0 },
        "total_snaps": total_snaps,
        "total_face_occluded_frames": total_occluded,
        "total_dropped_not_speaking": total_dropped_not_speaking,
        "min_hand_mouth_cm": min_clearance.unwrap_or(0.0),
        "speaking_samples": spk_n,
        "speaking_avg_torso_deg": if spk_n > 0 { spk_torso / spk_n as f64 } else { 0.0 },
        "speaking_avg_arms_deg": if spk_n > 0 { spk_arms / spk_n as f64 } else { 0.0 },
        "speaking_avg_hips_cm": if spk_n > 0 { spk_hips / spk_n as f64 } else { 0.0 },
        "speaking_avg_head_deg": if spk_n > 0 { spk_head / spk_n as f64 } else { 0.0 },
        "recent_warnings": recent_warnings,
        "latest": latest,
        "recent": recent,
    });
    ([(CACHE_CONTROL, "no-store")], Json(body)).into_response()
}

async fn events(
    axum::extract::State(s): axum::extract::State<AppState>,
) -> Sse<impl Stream<Item = Result<SseEvent, Infallible>>> {
    let bus_events = BroadcastStream::new(s.bus.subscribe()).filter_map(|r| async move {
        r.ok().and_then(|e| SseEvent::default().json_data(&e).ok()).map(Ok)
    });
    let meter = s.meter.clone();
    let ticks = IntervalStream::new(tokio::time::interval(Duration::from_millis(100))).map(move |_| {
        let m = meter.lock().unwrap().clone();
        Ok(SseEvent::default().event("meter").json_data(&m).unwrap_or_default())
    });
    Sse::new(futures::stream::select(bus_events, ticks)).keep_alive(KeepAlive::default())
}

/// Opens the page as its own app window (Chromium), falling back to the default browser.
pub fn open_window(url: &str) {
    let profile = std::env::var("HOME").map(|h| format!("{h}/.cache/ai-vtuber-window")).unwrap_or_default();
    for browser in ["chromium-browser", "chromium", "google-chrome"] {
        let ok = std::process::Command::new(browser)
            .args([format!("--app={url}"), format!("--user-data-dir={profile}"), "--window-size=1100,800".into()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .is_ok();
        if ok {
            return;
        }
    }
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::{AuditStore, ReviewQueue, Status};
    use crate::brain::BrainConfig;
    use crate::embed::FakeEmbed;
    use crate::events::TURN_CANCEL;
    use crate::llm::FakeLlm;
    use crate::memory::Memory;
    use crate::persona::MoodConfig;
    use crate::voice::{FakeTts, VoiceConfig};

    #[tokio::test]
    async fn avatar_stage_serves_local_assets_and_only_configured_model() {
        let dir = tempfile::tempdir().unwrap();
        let model = dir.path().join("sample.vrm");
        let url = serve_with_brain(
            Bus::new(), Default::default(), Default::default(), Default::default(),
            0, None, 45.0, 30, model.clone(),
        ).await.unwrap();
        assert!(url.starts_with("http://127.0.0.1:"));
        let get = |path: &str| reqwest::get(format!("{url}{path}"));
        assert!(get("avatar").await.unwrap().text().await.unwrap().contains("/avatar.js"));
        for path in ["avatar.js", "avatar/vendor.js"] {
            let response = get(path).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()["content-type"], "text/javascript; charset=utf-8");
        }
        assert_eq!(get("avatar/model.vrm").await.unwrap().status(), StatusCode::NOT_FOUND);
        std::fs::write(model, b"glTF-test").unwrap();
        let response = get("avatar/model.vrm?path=config.toml").await.unwrap();
        assert_eq!(response.headers()["content-type"], "model/gltf-binary");
        assert_eq!(response.bytes().await.unwrap().as_ref(), b"glTF-test");
        assert_eq!(get("avatar/config.toml").await.unwrap().status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn audit_routes_enforce_csrf_header_and_drive_review_lifecycle() {
        let dir = tempfile::tempdir().unwrap();
        let mem = Arc::new(Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap());
        let audit = AuditStore::open(dir.path().join("audit.db").to_str().unwrap()).await.unwrap();
        let queue = Arc::new(ReviewQueue::new(audit));
        let skills = dir.path().join("skills");
        std::fs::create_dir(&skills).unwrap();

        let bus = Bus::new();
        let mut rx = bus.subscribe();
        let tts = Arc::new(FakeTts::new(Duration::from_millis(5)));
        let brain = Brain::new(
            BrainConfig { turn_gap_ms: 10, proactive: false, skills_dir: skills.to_str().unwrap().into(), ..Default::default() },
            MoodConfig::default(),
            Arc::new(FakeLlm(|_, _| r#"{"lines":[{"emotion":"happy","text":"audited reply"}]}"#.into())),
            Arc::new(FakeLlm(|_, _| "{}".into())),
            Arc::new(FakeEmbed),
            mem,
            "s1".into(),
            bus.clone(),
        )
        .with_voice(tts.clone(), VoiceConfig { enabled: true, ..Default::default() })
        .with_audit(queue.clone());

        tokio::spawn(brain.clone().run(bus.subscribe()));

        let url = serve_with_brain(
            bus.clone(),
            Arc::new(Mutex::new(Meter::default())),
            Arc::new(AtomicBool::new(false)),
            Arc::new(Mutex::new(json!({"ok": true}))),
            0,
            Some(brain.clone()),
            45.0,
            30,
            Default::default(),
        )
        .await
        .unwrap();
        let base = url.trim_end_matches('/');
        let client = reqwest::Client::new();

        // Missing x-vtuber: 1 header must return 403 Forbidden.
        assert_eq!(
            client.post(format!("{base}/audit/hold")).json(&json!({"hold": true})).send().await.unwrap().status(),
            reqwest::StatusCode::FORBIDDEN
        );
        assert_eq!(
            client.post(format!("{base}/audit/release/k")).json(&json!({"action": "approve_once"})).send().await.unwrap().status(),
            reqwest::StatusCode::FORBIDDEN
        );
        assert_eq!(
            client.post(format!("{base}/interrupt")).send().await.unwrap().status(),
            reqwest::StatusCode::FORBIDDEN
        );

        // Toggle hold on with header, submit turn, confirm held in GET /audit/queue.
        let r = client.post(format!("{base}/audit/hold")).header("x-vtuber", "1").json(&json!({"hold": true})).send().await.unwrap();
        assert_eq!(r.status(), reqwest::StatusCode::OK);
        let hold_json: Value = r.json().await.unwrap();
        assert_eq!(hold_json["holding"], true);

        bus.publish(crate::events::Event::new(crate::events::TYPED_TEXT, json!({"text": "hello review"})));
        tokio::time::sleep(Duration::from_millis(120)).await;

        let qv: Value = client.get(format!("{base}/audit/queue")).send().await.unwrap().json().await.unwrap();
        assert_eq!(qv["backlog"], 1);
        let key = qv["items"][0]["turn_key"].as_str().unwrap().to_string();

        // Release draft and verify speech + Played transition.
        let rel = client
            .post(format!("{base}/audit/release/{key}"))
            .header("x-vtuber", "1")
            .json(&json!({"action": "approve_once"}))
            .send()
            .await
            .unwrap();
        assert_eq!(rel.status(), reqwest::StatusCode::OK);
        let rel_json: Value = rel.json().await.unwrap();
        assert_eq!(rel_json["outcome"], "released");

        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(tts.logged(), vec!["audited reply"]);

        let turn_before = queue.store().get_turn(&key).await.unwrap().unwrap();
        assert_eq!(turn_before.status, Status::Played);

        // Store operator label and verify audit_turns evidence is untouched.
        let lbl = client
            .post(format!("{base}/audit/label/{key}"))
            .header("x-vtuber", "1")
            .json(&json!({"response_quality": 5, "notes": "clean"}))
            .send()
            .await
            .unwrap();
        assert_eq!(lbl.status(), reqwest::StatusCode::OK);
        let lbl_json: Value = lbl.json().await.unwrap();
        assert!(lbl_json["id"].as_i64().unwrap() > 0);
        assert_eq!(queue.store().get_turn(&key).await.unwrap().unwrap(), turn_before);

        let detail: Value = client.get(format!("{base}/audit/turns/{key}")).send().await.unwrap().json().await.unwrap();
        assert_eq!(detail["labels"].as_array().unwrap().len(), 1);
        assert!(!detail["log"].as_array().unwrap().is_empty());

        // Interrupt route triggers TURN_CANCEL.
        let int_r = client.post(format!("{base}/interrupt")).header("x-vtuber", "1").send().await.unwrap();
        assert_eq!(int_r.status(), reqwest::StatusCode::OK);
        let cancelled = tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                let e = rx.recv().await.unwrap();
                if e.kind == TURN_CANCEL {
                    return e;
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(cancelled.data["reason"], "ui_interrupt");

        // Voice routes: GET /voices lists presets; POST /voice enforces x-vtuber: 1 and validates input.
        let gv: Value = client.get(format!("{base}/voices")).send().await.unwrap().json().await.unwrap();
        assert_eq!(gv["presets"].as_array().unwrap().len(), 4);
        assert_eq!(
            client.post(format!("{base}/voice")).json(&json!({"voice": "sakura"})).send().await.unwrap().status(),
            reqwest::StatusCode::FORBIDDEN
        );
        assert_eq!(
            client
                .post(format!("{base}/voice"))
                .header("x-vtuber", "1")
                .json(&json!({"voice": "invalid-voice"}))
                .send()
                .await
                .unwrap()
                .status(),
            reqwest::StatusCode::BAD_REQUEST
        );

        // Situation and chat routes enforce CSRF header and update state.
        assert_eq!(
            client.post(format!("{base}/situation")).json(&json!({"mode": "livestream"})).send().await.unwrap().status(),
            reqwest::StatusCode::FORBIDDEN
        );
        let sit_r = client
            .post(format!("{base}/situation"))
            .header("x-vtuber", "1")
            .json(&json!({"mode": "livestream"}))
            .send()
            .await
            .unwrap();
        assert_eq!(sit_r.status(), reqwest::StatusCode::OK);
        let sit_json: Value = sit_r.json().await.unwrap();
        assert_eq!(sit_json["kind"], "livestream");

        assert_eq!(
            client.post(format!("{base}/chat")).json(&json!({"author": "alice", "text": "hi"})).send().await.unwrap().status(),
            reqwest::StatusCode::FORBIDDEN
        );
        assert_eq!(
            client
                .post(format!("{base}/chat"))
                .header("x-vtuber", "1")
                .json(&json!({"author": "alice", "platform": "twitch", "text": "hello chat"}))
                .send()
                .await
                .unwrap()
                .status(),
            reqwest::StatusCode::NO_CONTENT
        );

        // Avatar tuning GET/POST enforces x-vtuber: 1, clamps values, and broadcasts AVATAR_TUNING.
        let t0: crate::avatar::AvatarTuning = client
            .get(format!("{base}/avatar/tuning"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(t0, crate::avatar::AvatarTuning::default());
        assert_eq!(
            client
                .post(format!("{base}/avatar/tuning"))
                .json(&json!({"spring_stiffness": 1.4}))
                .send()
                .await
                .unwrap()
                .status(),
            reqwest::StatusCode::FORBIDDEN
        );
        let t1: crate::avatar::AvatarTuning = client
            .post(format!("{base}/avatar/tuning"))
            .header("x-vtuber", "1")
            .json(&json!({"spring_stiffness": 9.0, "talk_amplitude": 1.35}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(t1.spring_stiffness, 2.5);
        assert_eq!(t1.talk_amplitude, 1.35);
        let tuning_evt = tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                let e = rx.recv().await.unwrap();
                if e.kind == crate::events::AVATAR_TUNING {
                    return e;
                }
            }
        })
        .await
        .unwrap();
        assert!((tuning_evt.data["talk_amplitude"].as_f64().unwrap() - 1.35).abs() < 1e-5);

        // Animations listing & traversal rejection.
        let anims: Value = client
            .get(format!("{base}/avatar/animations"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(anims["animations"].is_array());
        assert_eq!(
            client
                .get(format!("{base}/avatar/animations/bad.name"))
                .send()
                .await
                .unwrap()
                .status(),
            reqwest::StatusCode::BAD_REQUEST
        );

        // Avatar telemetry POST enforces x-vtuber: 1, runs diagnose(), broadcasts, and aggregates.
        assert_eq!(
            client
                .post(format!("{base}/avatar/telemetry"))
                .json(&json!({"fps": 60.0}))
                .send()
                .await
                .unwrap()
                .status(),
            reqwest::StatusCode::FORBIDDEN
        );
        let bad_sample = crate::avatar::AvatarTelemetrySample {
            fps: 60.0,
            phase: "speaking".into(),
            visemes_ok: 30,
            torso_span_deg: 0.8,
            arms_span_deg: 3.2,
            snap_count: 2,
            max_step_deg: 11.4,
            worst_bone: "leftUpperArm".into(),
            min_hand_mouth_cm: 24.0,
            ..Default::default()
        };
        assert_eq!(
            client
                .post(format!("{base}/avatar/telemetry"))
                .header("x-vtuber", "1")
                .json(&bad_sample)
                .send()
                .await
                .unwrap()
                .status(),
            reqwest::StatusCode::NO_CONTENT
        );
        let tel_evt = tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                let e = rx.recv().await.unwrap();
                if e.kind == crate::events::AVATAR_TELEMETRY {
                    return e;
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(tel_evt.data["sample"]["snap_count"], 2);
        let ws = tel_evt.data["warnings"].as_array().unwrap();
        assert!(ws.iter().any(|w| w.as_str().unwrap_or("").starts_with("pose_snap:")));
        assert!(ws.iter().any(|w| w.as_str().unwrap_or("").starts_with("minimal_torso_motion:")));

        let summary: Value = client
            .get(format!("{base}/avatar/telemetry"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(summary["count"], 1);
        assert_eq!(summary["total_snaps"], 2);
        assert_eq!(summary["speaking_samples"], 1);
    }
}
