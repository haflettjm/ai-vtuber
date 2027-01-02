//! The local web server: the control page, the stage page with her avatar, and all that these pages
//! ask for. Live events and the sound meter go to them as one stream (`events`).
//!
//! It listens on 127.0.0.1 only. A request that changes something needs the header `x-vtuber: 1`:
//! browsers send a custom header to another origin only after asking this server, which never
//! agrees, so other websites cannot use it.
//!
//! The groups of routes: avatar (model, options, tuning, animations, telemetry), moves, voice and
//! model choice, mutes, the calls (Mumble and Discord), who is speaking, and the review of her
//! replies (`/audit`). The submodules have a page each: `book` her memory, `history` the saved
//! talk, `learning` what she learned, and `senses` pictures and sound for the stage page.

use crate::audit::{OperatorLabel, ReleaseOutcome, ReviewAction, ReviewQueue, Status};
use crate::brain::Brain;
use crate::events::Bus;
use crate::session::Meter;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures::stream::{Stream, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio_stream::wrappers::{BroadcastStream, IntervalStream};

use crate::wardrobe::Wardrobe;

mod book;
mod debug;
mod history;
mod learning;
mod senses;

const PAGE: &str = include_str!("ui/index.html");

/// What the handlers share. `None` in `brain`, `mumble` or `learner` means that this part is off,
/// and its routes answer 503.
#[derive(Clone)]
struct AppState {
    bus: Bus,
    meter: Arc<Mutex<Meter>>,
    /// The microphone of this computer. Used only when there is no `mumble`, which has its own
    /// mutes.
    muted: Arc<AtomicBool>,
    /// What the header of the page shows. The program updates it.
    status: Arc<Mutex<Value>>,
    brain: Option<Arc<Brain>>,
    /// The port that it really got. The camera for a call opens the stage page on it.
    port: u16,
    mumble: Option<Arc<crate::mumble_control::MumbleController>>,
    /// A held reply older than this, in seconds, can no longer be released.
    freshness_ttl_s: f64,
    /// For how many days a label on a turn is kept. 0: forever.
    label_retention_days: u32,
    /// The model file she wears now.
    active_vrm_path: Arc<Mutex<PathBuf>>,
    /// The folder with one folder for each avatar.
    avatars_root: PathBuf,
    wardrobe_path: PathBuf,
    wardrobe: Arc<Mutex<Wardrobe>>,
    animations_dir: PathBuf,
    avatar_tuning: Arc<Mutex<crate::avatar::AvatarTuning>>,
    /// The last 180 samples from the stage, the oldest first.
    avatar_telemetry: Arc<Mutex<std::collections::VecDeque<Value>>>,
    /// Latest JPEG snapshot captured from the live 3D stage.
    stage_snapshot: Arc<Mutex<Option<StageSnapshot>>>,
    snapshot_notify: Arc<tokio::sync::Notify>,
    voice_samples: crate::voice_sample::VoiceSamples,
    machine: Arc<crate::perf::Machine>,
    learner: Option<Arc<crate::evolve::learner::Learner>>,
    battle: crate::battle::BattleTracker,
    desktop_avatar: Arc<DesktopAvatar>,
}

#[derive(Debug, Clone, serde::Serialize, Deserialize)]
struct StageSnapshot {
    data_url: String,
    width: u32,
    height: u32,
    #[serde(default)]
    scene: String,
    #[serde(default)]
    facing_deg: f32,
    #[serde(default)]
    camera_shot: String,
    #[serde(default)]
    phase: String,
    #[serde(default)]
    emotion: String,
    #[serde(default)]
    active_clip: String,
    #[serde(default)]
    wall: f64,
}

struct RunningDesktop {
    child: std::process::Child,
    mode: &'static str,
}

#[derive(Default)]
struct DesktopAvatar {
    child: Mutex<Option<RunningDesktop>>,
}

const DESKTOP_PAGE: &str =
    "/embed/?nova=1&heavy=motion&lang=en&cameraIntro=0&controls=1&model=/avatar/model.vrm&scene=transparent&ui=chat";

fn find_desktop_binary() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(env_bin) = std::env::var_os("NOVA_DESKTOP_BIN") {
        candidates.push(PathBuf::from(env_bin));
    }
    candidates.push(PathBuf::from("desktop-app/project-nova"));
    candidates.push(PathBuf::from("theater/src-tauri/target/release/project-nova-desktop"));
    candidates.into_iter().find(|p| p.is_file())
}

fn has_display() -> bool {
    std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some()
}

impl DesktopAvatar {
    fn reap_locked(slot: &mut Option<RunningDesktop>) {
        if let Some(proc_info) = slot.as_mut() {
            match proc_info.child.try_wait() {
                Ok(Some(_)) | Err(_) => {
                    *slot = None;
                }
                Ok(None) => {}
            }
        }
    }

    fn status(&self) -> Value {
        let mut slot = self.child.lock().unwrap();
        Self::reap_locked(&mut slot);
        let (running, mode, pid) = match slot.as_ref() {
            Some(p) => (true, p.mode, Some(p.child.id())),
            None => (false, "none", None),
        };
        json!({
            "running": running,
            "mode": mode,
            "pid": pid,
            "binary_ready": find_desktop_binary().is_some(),
            "display": has_display(),
        })
    }

    fn stop(&self) -> Value {
        let old = {
            let mut slot = self.child.lock().unwrap();
            Self::reap_locked(&mut slot);
            slot.take()
        };
        if let Some(mut proc_info) = old {
            let _ = proc_info.child.kill();
            let _ = proc_info.child.wait();
        }
        self.status()
    }

    fn spawn(&self, port: u16) -> Result<Value, (StatusCode, String)> {
        {
            let mut slot = self.child.lock().unwrap();
            Self::reap_locked(&mut slot);
            if slot.is_some() {
                return Ok(self.status());
            }
        }
        if !has_display() {
            return Err((
                StatusCode::CONFLICT,
                "Nova cannot see a desktop display (DISPLAY/WAYLAND_DISPLAY) from inside this process. Run ./desktop-app/project-nova on your desktop.".into(),
            ));
        }
        let nova_url = format!("http://127.0.0.1:{port}");
        let spawned = if let Some(bin) = find_desktop_binary() {
            std::process::Command::new(bin)
                .env("NOVA_URL", &nova_url)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .map(|child| RunningDesktop { child, mode: "desktop-app" })
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("Could not launch desktop app: {e}")))?
        } else {
            let url = format!("{nova_url}{DESKTOP_PAGE}");
            let profile = std::env::var("HOME")
                .map(|h| format!("{h}/.cache/ai-vtuber-desktop-avatar"))
                .unwrap_or_default();
            let mut found = None;
            for browser in ["chromium-browser", "chromium", "google-chrome"] {
                let mut cmd = std::process::Command::new(browser);
                cmd.args([format!("--app={url}"), "--window-size=480,760".into()]);
                if !profile.is_empty() {
                    cmd.arg(format!("--user-data-dir={profile}"));
                }
                if let Ok(child) = cmd
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                {
                    found = Some(RunningDesktop { child, mode: "window" });
                    break;
                }
            }
            found.ok_or_else(|| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "No desktop avatar binary or Chromium browser found. Build it with scripts/build-desktop.sh.".into(),
                )
            })?
        };
        {
            let mut slot = self.child.lock().unwrap();
            *slot = Some(spawned);
        }
        std::thread::sleep(Duration::from_millis(80));
        let mut slot = self.child.lock().unwrap();
        if let Some(proc_info) = slot.as_mut() {
            match proc_info.child.try_wait() {
                Ok(Some(exit)) => {
                    let mode = proc_info.mode;
                    *slot = None;
                    if exit.success() {
                        drop(slot);
                        let mut st = self.status();
                        st["focused_existing"] = json!(true);
                        return Ok(st);
                    }
                    return Err((
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!("Desktop avatar ({mode}) exited right away ({exit})."),
                    ));
                }
                Ok(None) => {}
                Err(_) => {
                    *slot = None;
                }
            }
        }
        drop(slot);
        Ok(self.status())
    }

    fn set(&self, port: u16, want: Option<bool>) -> Result<Value, (StatusCode, String)> {
        let running = self.status()["running"].as_bool().unwrap_or(false);
        let target = want.unwrap_or(!running);
        if target {
            self.spawn(port)
        } else {
            Ok(self.stop())
        }
    }
}

#[derive(Default, Deserialize)]
struct DesktopBody {
    #[serde(default)]
    on: Option<bool>,
}

async fn get_desktop_avatar(State(s): State<AppState>) -> Response {
    use axum::http::header::CACHE_CONTROL;
    ([(CACHE_CONTROL, "no-store")], Json(s.desktop_avatar.status())).into_response()
}

async fn set_desktop_avatar(
    State(s): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if let Err(r) = require_vtuber(&headers) {
        return r;
    }
    let req: DesktopBody = if body.is_empty() {
        DesktopBody::default()
    } else {
        serde_json::from_slice(&body).unwrap_or_default()
    };
    let port = s.port;
    let ctrl = s.desktop_avatar.clone();
    match tokio::task::spawn_blocking(move || ctrl.set(port, req.on)).await {
        Ok(Ok(st)) => Json(st).into_response(),
        Ok(Err((code, msg))) => err_resp(code, msg),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, format!("desktop task failed: {e}")),
    }
}

/// Seconds since 1970.
fn now_wall() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// Refuses a request without the header `x-vtuber: 1`. See the top of this file.
fn require_vtuber(headers: &HeaderMap) -> Result<(), Response> {
    if headers.get("x-vtuber").and_then(|v| v.to_str().ok()) == Some("1") {
        Ok(())
    } else {
        Err((StatusCode::FORBIDDEN, Json(json!({"error": "missing x-vtuber: 1 header"}))).into_response())
    }
}

/// An error as `{"error": ...}`, which the pages show as it is.
fn err_resp(code: StatusCode, msg: impl Into<String>) -> Response {
    (code, Json(json!({"error": msg.into()}))).into_response()
}

/// The brain and its review queue, or 503 when one of them is off.
fn require_audit(s: &AppState) -> Result<(Arc<Brain>, Arc<ReviewQueue>), Response> {
    let b = s.brain.as_ref().ok_or_else(|| err_resp(StatusCode::SERVICE_UNAVAILABLE, "brain offline"))?;
    let q = b.audit_queue().ok_or_else(|| err_resp(StatusCode::SERVICE_UNAVAILABLE, "audit disabled"))?;
    Ok((b.clone(), q))
}

/// Starts the server without a brain and returns its address. `status` is shown in the header of
/// the page (brain on or off, model); update it any time.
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

/// As [`serve_with_avatar`], with the default avatar settings apart from the model file.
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

/// As [`serve_with_avatar_and_mumble`], without calls and without learning.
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
    serve_with_avatar_and_mumble(bus, meter, muted, status, port, brain, freshness_ttl_s,
        label_retention_days, avatar_cfg, None, None).await
}

/// Starts the server in the background and returns its address, such as `http://127.0.0.1:8787/`.
/// With `port` 0 the system picks a free one. Fails when the port is taken.
///
/// `freshness_ttl_s` is how long a held reply can still be released, and `label_retention_days` how
/// long labels are kept (0: forever). The avatar that was chosen last wins over the one in
/// `avatar_cfg`.
#[allow(clippy::too_many_arguments)]
pub async fn serve_with_avatar_and_mumble(
    bus: Bus, meter: Arc<Mutex<Meter>>, muted: Arc<AtomicBool>, status: Arc<Mutex<Value>>,
    port: u16, brain: Option<Arc<Brain>>, freshness_ttl_s: f64, label_retention_days: u32,
    avatar_cfg: crate::avatar::AvatarConfig,
    mumble: Option<Arc<crate::mumble_control::MumbleController>>,
    learner: Option<Arc<crate::evolve::learner::Learner>>,
) -> anyhow::Result<String> {
    use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
    let vrm_path = PathBuf::from(&avatar_cfg.vrm_path);
    let avatars_root = vrm_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("assets/avatars"));
    let wardrobe_path = crate::wardrobe::path();
    let mut wardrobe_state = Wardrobe::load(&wardrobe_path, &avatars_root.join(".wardrobe_state.json"));
    // The avatar chosen last, when its folder is still there, or else the one from the config.
    let catalog = scan_avatars(&avatars_root);
    let mut initial_vrm = vrm_path.clone();
    if !wardrobe_state.active_id.is_empty() {
        if let Some(found) = catalog.iter().find(|a| a.id == wardrobe_state.active_id) {
            initial_vrm = found.vrm_path.clone();
        }
    }
    if wardrobe_state.active_id.is_empty() {
        wardrobe_state.active_id = resolve_active_id(&vrm_path, &catalog);
    }
    if let Some(a) = catalog.iter().find(|a| a.id == wardrobe_state.active_id) {
        crate::wardrobe::wear(&a.name, &a.manifest, &merged_values_for(&a.manifest, wardrobe_state.options_by_avatar.get(&a.id)));
    }
    let active_vrm_path = Arc::new(Mutex::new(initial_vrm));
    let wardrobe = Arc::new(Mutex::new(wardrobe_state));
    let animations_dir = PathBuf::from(&avatar_cfg.animations_dir);
    let avatar_tuning = Arc::new(Mutex::new(avatar_cfg.tuning()));
    let avatar_telemetry = Arc::new(Mutex::new(std::collections::VecDeque::with_capacity(180)));
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    let address = listener.local_addr()?;
    crate::thoughts::follow(&bus);
    // The pages and their files, then the data behind them.
    let battle = brain.as_ref().map(|b| b.battle()).unwrap_or_default();
    let app = Router::new()
        .route("/favicon.png", get(|| async {
            ([(CONTENT_TYPE, "image/png"), (CACHE_CONTROL, "no-cache")], &include_bytes!("ui/favicon.png")[..])
        }))
        .route("/favicon.ico", get(|| async {
            ([(CONTENT_TYPE, "image/x-icon"), (CACHE_CONTROL, "no-cache")], &include_bytes!("ui/favicon.ico")[..])
        }))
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
        .route("/avatar/catalog", get(get_avatar_catalog))
        .route("/avatar/select", post(select_avatar))
        .route("/avatar/options", post(set_avatar_options))
        .route("/avatar/assets/{avatar_id}/textures/{file}", get(get_avatar_texture))
        .route("/avatar/assets/{avatar_id}/sfx/{file}", get(get_avatar_sfx))
        .route("/avatar/gogo", get(get_avatar_gogo))
        .route("/avatar/tuning", get(get_avatar_tuning).post(set_avatar_tuning))
        .route("/avatar/telemetry", get(get_avatar_telemetry).post(post_avatar_telemetry))
        .route("/avatar/self", get(get_avatar_self))
        .route("/avatar/snapshot", get(get_stage_snapshot).post(post_stage_snapshot))
        .route("/avatar/snapshot/capture", post(capture_stage_snapshot))
        .route("/avatar/motion", get(|| async {
            ([(CONTENT_TYPE, "application/octet-stream"), (CACHE_CONTROL, "max-age=3600")], &include_bytes!("ui/people.motion")[..])
        }))
        .route("/stage", get(|| async { axum::response::Redirect::temporary(crate::stage::page()) }))
        .route("/avatar/stage", get(|| async { Json(crate::stage::look()) }).post(set_stage))
        .route("/avatar/voice", get(|| async { crate::stage::voice().await }))
        .route("/avatar/moves", get(|| async { ([(CACHE_CONTROL, "no-store")], Json(crate::moves::show())) }).post(make_move))
        .route("/avatar/moves/cancel", post(cancel_move))
        .route("/avatar/moves/{name}/rename", post(rename_move))
        .route("/avatar/moves/{name}/delete", post(delete_move))
        .route("/avatar/moves/{name}/played", post(played_move))
        .route("/avatar/moves/{name}/thumb", post(thumb_move))
        .route("/avatar/move-file/{id}", post(keep_move).layer(axum::extract::DefaultBodyLimit::max(crate::moves::MAX_FILE)))
        .route("/avatar/trial/{id}", post(trial_move).layer(axum::extract::DefaultBodyLimit::max(crate::moves::MAX_FILE)))
        .route("/avatar/animations", get(list_avatar_animations))
        .route("/avatar/animations/{name}", get(get_avatar_animation))
        .route("/avatar/desktop", get(get_desktop_avatar).post(set_desktop_avatar))
        .route("/", get(|| async {
            ([(CACHE_CONTROL, "no-store")], Html(PAGE))
        }))
        .route("/console", get(|| async {
            ([(CACHE_CONTROL, "no-store")], Html(PAGE))
        }))
        .route("/nova.css", get(|| async {
            ([(CONTENT_TYPE, "text/css; charset=utf-8"), (CACHE_CONTROL, "no-store")], include_str!("ui/nova.css"))
        }))
        .route("/nav.js", get(|| async {
            ([(CONTENT_TYPE, "text/javascript; charset=utf-8"), (CACHE_CONTROL, "no-store")], include_str!("ui/nav.js"))
        }))
        .route("/studio", get(|| async { Redirect::temporary("/studio/") }))
        .route("/studio/", get(|| async {
            ([(CACHE_CONTROL, "no-store")], Html(include_str!("ui/studio/index.html")))
        }))
        .route("/studio/studio.js", get(|| async {
            ([(CONTENT_TYPE, "text/javascript; charset=utf-8"), (CACHE_CONTROL, "no-store")], include_str!("ui/studio/studio.js"))
        }))
        .route("/studio/studio.css", get(|| async {
            ([(CONTENT_TYPE, "text/css; charset=utf-8"), (CACHE_CONTROL, "no-store")], include_str!("ui/studio/studio.css"))
        }))
        .route("/bones.js", get(|| async {
            ([(CONTENT_TYPE, "text/javascript; charset=utf-8"), (CACHE_CONTROL, "no-store")], include_str!("ui/bones.js"))
        }))
        .route("/feed.js", get(|| async {
            ([(CONTENT_TYPE, "text/javascript; charset=utf-8"), (CACHE_CONTROL, "no-store")], include_str!("ui/feed.js"))
        }))
        .route("/thoughts", get(|Query(q): Query<std::collections::HashMap<String, String>>| async move {
            let after = q.get("after").and_then(|v| v.parse().ok()).unwrap_or(0);
            ([(CACHE_CONTROL, "no-store")], Json(crate::thoughts::since(after)))
        }))
        .route("/thoughts/{id}", get(|AxumPath(id): AxumPath<u64>| async move {
            match crate::thoughts::one(id) {
                Some(entry) => ([(CACHE_CONTROL, "no-store")], Json(entry)).into_response(),
                None => err_resp(StatusCode::NOT_FOUND, "This is no longer kept."),
            }
        }))
        .route("/thoughts.js", get(|| async {
            ([(CONTENT_TYPE, "text/javascript; charset=utf-8"), (CACHE_CONTROL, "no-store")], include_str!("ui/thoughts.js"))
        }))
        .route("/perf.js", get(|| async {
            ([(CONTENT_TYPE, "text/javascript; charset=utf-8"), (CACHE_CONTROL, "no-store")], include_str!("ui/perf.js"))
        }))
        .route("/usage", get(crate::usage::page))
        .route("/perf", get(|State(s): State<AppState>| async move { Json(s.machine.read()) }))
        .route("/telemetry", get(|State(s): State<AppState>| async move {
            (
                [(axum::http::header::CACHE_CONTROL, "no-store")],
                Json(crate::telemetry::snapshot(s.machine.read())),
            )
        }))
        .route("/telemetry/traces/{trace_id}", get(|axum::extract::Path(trace_id): axum::extract::Path<String>| async move {
            match crate::telemetry::trace(&trace_id) {
                Some(tr) => ([(axum::http::header::CACHE_CONTROL, "no-store")], Json(tr)).into_response(),
                None => err_resp(StatusCode::NOT_FOUND, "Trace not found or expired."),
            }
        }))
        .route("/events", get(events))
        .route("/mute", post(set_mute))
        .route("/mutes", get(get_mutes).post(set_route_mute))
        .route("/say", post(say))
        .route("/voices", get(get_voices))
        .route("/voice", post(set_voice))
        .route("/brains", get(get_brains))
        .route("/brain", post(set_brain))
        .route("/voice/sample", post(voice_sample))
        .route("/integrations/mumble", get(mumble_status).post(mumble_connect))
        .route("/integrations/mumble/disconnect", post(mumble_disconnect))
        .route("/integrations/mumble/video", post(set_video))
        .route("/avatar/picture", post(avatar_picture))
        .route("/integrations/discord", get(discord_status).post(discord_connect))
        .route("/integrations/discord/disconnect", post(discord_disconnect))
        .route("/situation", get(get_situation).post(set_situation))
        .route("/flirtiness", get(get_flirtiness).post(set_flirtiness))
        .route("/safety/age", get(get_age_safety))
        .route("/safety/age/clear", post(clear_age_safety))
        .route("/mode", get(get_persona_mode).post(set_persona_mode))
        .route("/speakers", get(get_speakers))
        .route("/speakers/enroll", post(enroll_speaker))
        .route("/chat", post(post_chat))
        .route("/stream/event", post(post_stream_event))
        .route("/stream/battle", get(get_stream_battle))
        .route("/pi/status", get(get_pi_status))
        .route("/pi/task", post(post_pi_task))
        .route("/rag/status", get(get_rag_status))
        .route("/rag/docs", get(get_rag_docs))
        .route("/rag/ingest", post(post_rag_ingest))
        .route("/rag/search", post(post_rag_search))
        .route("/rag/forget", post(post_rag_forget))
        .route("/rag/visual", get(get_rag_visual).post(post_rag_visual))
        .route("/status", get(|State(s): State<AppState>| async move {
            Json(s.status.lock().unwrap().clone())
        }))
        .route("/__service/status", get(service_status))
        .route("/__service/power", post(service_power))
        .route("/audit/turns", get(audit_list_turns))
        .route("/audit/turns/{key}", get(audit_get_turn))
        .route("/audit/queue", get(audit_queue))
        .route("/audit/hold", post(audit_hold))
        .route("/audit/release/{key}", post(audit_release))
        .route("/audit/skip/{key}", post(audit_skip))
        .route("/audit/label/{key}", post(audit_label))
        .route("/interrupt", post(interrupt))
        .merge(book::routes())
        .merge(debug::routes())
        .merge(history::routes())
        .merge(learning::routes())
        .merge(senses::routes())
        .fallback(get(crate::stage::file))
        // The stage needs an isolated page for its threads, and so does each page that shows it in a frame.
        .layer(axum::middleware::map_response(|mut r: Response| async move {
            for (name, value) in [("cross-origin-opener-policy", "same-origin"), ("cross-origin-embedder-policy", "require-corp"), ("cross-origin-resource-policy", "same-origin")] {
                r.headers_mut().insert(name, axum::http::HeaderValue::from_static(value));
            }
            r
        }))
        // Every page and route, so that a new one cannot be forgotten: a website that points its
        // own name at 127.0.0.1 can neither listen in nor give orders.
        .layer(axum::middleware::from_fn(|request: axum::extract::Request, next: axum::middleware::Next| async move {
            if let Err(refused) = book::from_here(request.headers()) {
                return refused;
            }
            if !matches!(*request.method(), axum::http::Method::GET | axum::http::Method::HEAD)
                && let Err(refused) = require_vtuber(request.headers())
            {
                return refused;
            }
            next.run(request).await
        }))
        .with_state(AppState {
            bus,
            meter,
            muted,
            status,
            brain,
            mumble,
            port: address.port(),
            freshness_ttl_s,
            label_retention_days,
            active_vrm_path,
            avatars_root,
            wardrobe_path,
            wardrobe,
            animations_dir,
            avatar_tuning,
            avatar_telemetry,
            stage_snapshot: Arc::new(Mutex::new(None)),
            snapshot_notify: Arc::new(tokio::sync::Notify::new()),
            voice_samples: Default::default(),
            machine: Arc::default(),
            learner,
            battle,
            desktop_avatar: Arc::default(),
        });
    let url = format!("http://{address}/");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(url)
}

/// The state of the call, who is in it, and her camera.
async fn mumble_status(State(s): State<AppState>) -> Response {
    match s.mumble {
        Some(controller) => {
            let mut status = json!(controller.status());
            status["people"] = json!(controller.people());
            status["video"] = json!(controller.video().map(|v| v.status()));
            Json(status).into_response()
        }
        None => err_resp(StatusCode::SERVICE_UNAVAILABLE, "Mumble integration unavailable"),
    }
}

#[derive(Deserialize)]
struct MumbleConnectBody {
    settings: crate::mumble::MumbleSettings,
    password: Option<String>,
}

/// Joins a Mumble server. Answers when she is in, or with the reason why not.
async fn mumble_connect(State(s): State<AppState>, headers: HeaderMap, Json(body): Json<MumbleConnectBody>) -> Response {
    if let Err(r) = require_vtuber(&headers) { return r; }
    let Some(controller) = s.mumble else { return err_resp(StatusCode::SERVICE_UNAVAILABLE, "Mumble integration unavailable") };
    match controller.connect(body.settings, body.password).await {
        Ok(()) => Json(json!(controller.status())).into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

async fn mumble_disconnect(State(s): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(r) = require_vtuber(&headers) { return r; }
    let Some(controller) = s.mumble else { return err_resp(StatusCode::SERVICE_UNAVAILABLE, "Mumble integration unavailable") };
    controller.disconnect().await;
    Json(json!(controller.status())).into_response()
}

#[derive(Deserialize)]
struct VideoBody { on: bool }

/// Changes what the stage shows and where the voice comes from.
async fn set_stage(headers: HeaderMap, Json(body): Json<crate::stage::Control>) -> Response {
    if let Err(r) = require_vtuber(&headers) { return r; }
    match crate::stage::control(body) {
        Ok(look) => Json(look).into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Deserialize)]
struct MoveBody {
    about: String,
    seconds: Option<f64>,
    #[serde(default, rename = "loop")]
    looped: bool,
}

/// Starts making a move. Answers at once with the number of the job.
async fn make_move(headers: HeaderMap, Json(body): Json<MoveBody>) -> Response {
    if let Err(r) = require_vtuber(&headers) { return r; }
    match crate::moves::make(&body.about, body.seconds, body.looped, false) {
        Ok(id) => (StatusCode::ACCEPTED, Json(json!({"id": id}))).into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

async fn cancel_move(headers: HeaderMap) -> Response {
    if let Err(r) = require_vtuber(&headers) { return r; }
    crate::moves::cancel();
    StatusCode::NO_CONTENT.into_response()
}

#[derive(Deserialize)]
struct NameBody { name: String }

async fn rename_move(headers: HeaderMap, AxumPath(name): AxumPath<String>, Json(body): Json<NameBody>) -> Response {
    if let Err(r) = require_vtuber(&headers) { return r; }
    match crate::moves::rename(&name, &body.name) {
        Ok(name) => Json(json!({"name": name})).into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

async fn delete_move(headers: HeaderMap, AxumPath(name): AxumPath<String>) -> Response {
    if let Err(r) = require_vtuber(&headers) { return r; }
    match crate::moves::delete(&name) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Deserialize)]
struct PlayedBody { finished: bool }

/// An open stage says that a move is over, and whether it reached its end.
async fn played_move(headers: HeaderMap, AxumPath(name): AxumPath<String>, Json(body): Json<PlayedBody>) -> Response {
    if let Err(r) = require_vtuber(&headers) { return r; }
    match crate::moves::played(&name, body.finished) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

/// `good` is null to take the thumb away.
#[derive(Deserialize)]
struct ThumbBody { good: Option<bool>, #[serde(default)] reason: Option<crate::moves::Reason> }

async fn thumb_move(headers: HeaderMap, AxumPath(name): AxumPath<String>, Json(body): Json<ThumbBody>) -> Response {
    if let Err(r) = require_vtuber(&headers) { return r; }
    match crate::moves::thumb(&name, body.good, body.reason) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

/// An open stage sends the file it built for a move.
async fn keep_move(headers: HeaderMap, AxumPath(id): AxumPath<u64>, body: axum::body::Bytes) -> Response {
    if let Err(r) = require_vtuber(&headers) { return r; }
    match crate::moves::keep(id, &body) {
        Ok(made) => Json(json!(made)).into_response(),
        Err(crate::moves::Refused::Late) => err_resp(StatusCode::CONFLICT, "Nobody is waiting for this move."),
        Err(crate::moves::Refused::Bad(e)) => err_resp(StatusCode::BAD_REQUEST, e),
        Err(crate::moves::Refused::Disk(e)) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

/// An open stage sends the file it built only to be measured.
async fn trial_move(headers: HeaderMap, AxumPath(id): AxumPath<u64>, body: axum::body::Bytes) -> Response {
    if let Err(r) = require_vtuber(&headers) { return r; }
    match crate::moves::trial::answer(id, &body) {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => err_resp(StatusCode::CONFLICT, "Nobody is waiting for this move."),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

/// Turns her camera in the Mumble call on or off.
async fn set_video(State(s): State<AppState>, headers: HeaderMap, Json(body): Json<VideoBody>) -> Response {
    if let Err(r) = require_vtuber(&headers) { return r; }
    let Some(video) = s.mumble.and_then(|c| c.video()) else {
        return err_resp(StatusCode::CONFLICT, "Connect Nova to a Mumble call first");
    };
    if body.on {
        if let Err(e) = video.start(s.port).await { return err_resp(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")); }
    } else {
        video.stop().await;
    }
    Json(json!(video.status())).into_response()
}

/// One encoded picture of her camera, from the hidden stage page that the camera opened. 410 tells
/// that page to stop. `keyframe` in the answer asks for a full picture next.
async fn avatar_picture(State(s): State<AppState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    if let Err(r) = require_vtuber(&headers) { return r; }
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
    let Some(video) = s.mumble.and_then(|c| c.video()) else { return err_resp(StatusCode::GONE, "No call") };
    match video.picture(&header("x-camera"), header("x-keyframe") == "1", &body).await {
        Ok(Some(keyframe)) => Json(json!({"keyframe": keyframe})).into_response(),
        Ok(None) => err_resp(StatusCode::GONE, "This page is not her camera"),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

async fn discord_status(State(s): State<AppState>) -> Response {
    match s.mumble {
        Some(controller) => Json(json!(controller.discord_status())).into_response(),
        None => err_resp(StatusCode::SERVICE_UNAVAILABLE, "Discord integration unavailable"),
    }
}

#[derive(Deserialize)]
struct DiscordConnectBody {
    settings: crate::discord::DiscordSettings,
    token: String,
}

async fn discord_connect(State(s): State<AppState>, headers: HeaderMap, Json(body): Json<DiscordConnectBody>) -> Response {
    if let Err(r) = require_vtuber(&headers) { return r; }
    let Some(controller) = s.mumble else { return err_resp(StatusCode::SERVICE_UNAVAILABLE, "Discord integration unavailable") };
    match controller.discord_connect(body.settings, body.token).await {
        Ok(()) => Json(json!(controller.discord_status())).into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

async fn discord_disconnect(State(s): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(r) = require_vtuber(&headers) { return r; }
    let Some(controller) = s.mumble else { return err_resp(StatusCode::SERVICE_UNAVAILABLE, "Discord integration unavailable") };
    controller.discord_disconnect().await;
    Json(json!(controller.discord_status())).into_response()
}

// `status` is one of [`Status`], `source` where the turn came from, `limit` 1 to 500.
#[derive(Deserialize)]
struct TurnsQuery {
    status: Option<String>,
    source: Option<String>,
    limit: Option<usize>,
}

/// The newest turns in the review list.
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

/// One turn with its labels and everything that happened to it.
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

/// With hold on, her replies wait for the owner before they are said.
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
// `action` is "approve_once", "skip", "edit" with `edited_text`, or `{"edit": "..."}`.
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

/// Lets a held reply go, changed or not. She says it in the background.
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

// What the owner thinks of a turn. `retain_days` 0 keeps it forever.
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

/// Stops what she is saying or thinking.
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

/// Mutes or unmutes the microphone of this computer. With calls set up, the choice is also saved.
async fn set_mute(
    axum::extract::State(s): axum::extract::State<AppState>,
    headers: HeaderMap,
    axum::Json(body): axum::Json<MuteBody>,
) -> StatusCode {
    if headers.get("x-vtuber").and_then(|v| v.to_str().ok()) != Some("1") {
        return StatusCode::FORBIDDEN;
    }
    if let Some(controller) = &s.mumble {
        if controller.set_mute(crate::mute::MuteRoute::LocalInput, body.muted).await.is_err() {
            return StatusCode::INTERNAL_SERVER_ERROR;
        }
    } else {
        s.muted.store(body.muted, Ordering::Relaxed);
    }
    StatusCode::NO_CONTENT
}

// One of the mutes of [`crate::mute`].
#[derive(Deserialize)]
struct RouteMuteBody { route: crate::mute::MuteRoute, muted: bool }

async fn get_mutes(State(s): State<AppState>) -> Response {
    match s.mumble.as_ref().and_then(|c| c.mute_snapshot()) {
        Some(mutes) => Json(json!(mutes)).into_response(),
        None => err_resp(StatusCode::SERVICE_UNAVAILABLE, "Mute controls unavailable"),
    }
}

/// Changes one mute and saves it. Muting the output she speaks on also stops her turn.
async fn set_route_mute(State(s): State<AppState>, headers: HeaderMap, Json(body): Json<RouteMuteBody>) -> Response {
    if let Err(r) = require_vtuber(&headers) { return r; }
    let Some(controller) = s.mumble else { return err_resp(StatusCode::SERVICE_UNAVAILABLE, "Mute controls unavailable") };
    match controller.set_mute(body.route, body.muted).await {
        Ok(()) => {
            let deafened = body.route == crate::mute::MuteRoute::Deafened;
            if body.muted && (deafened || controller.output_is_active(body.route)) {
                if let Some(brain) = &s.brain { brain.cancel_active_turn(if deafened { "deafened" } else { "output_muted" }); }
            }
            Json(json!(controller.mute_snapshot())).into_response()
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, format!("Could not save mute setting: {e}")),
    }
}

#[derive(serde::Deserialize)]
struct SayBody {
    text: String,
}

/// A typed message, handled like a finished spoken turn. At most 2000 characters are used.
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

/// The voice in the config file and the ones to choose from.
async fn get_voices() -> Response {
    let cfg_path = std::path::Path::new("config.toml");
    let current = crate::voice::current_voice_id_in(cfg_path);
    Json(json!({
        "voice_id": current,
        "presets": crate::voice::VOICE_PRESETS,
    }))
    .into_response()
}

/// Writes the voice into `config.toml`. The voice engine reads it for every line, so it counts at
/// once.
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
struct BrainBody {
    #[serde(default)]
    brain: Option<String>,
    #[serde(default)]
    role: Option<crate::llm::brains::BrainRole>,
    #[serde(default)]
    effort: Option<String>,
}

/// The models she can run on, per role (speaker, thinker, vision), with per-model thinking effort.
async fn get_brains() -> Response {
    use crate::llm::brains::{BrainRole, EFFORTS};
    let Some(b) = crate::llm::brains::Brains::shared() else {
        return Json(json!({
            "brain": null,
            "speaker": null,
            "thinker": null,
            "vision": null,
            "speaker_effort": "off",
            "thinker_effort": "off",
            "vision_effort": "off",
            "efforts": EFFORTS,
            "choices": [],
        }))
        .into_response();
    };
    let choices: Vec<Value> = b
        .list()
        .iter()
        .map(|c| {
            json!({
                "key": c.key,
                "label": c.label,
                "note": c.note,
                "vision": c.has_vision(),
                "efforts": {
                    "speaker": b.effort_for_choice(BrainRole::Speaker, &c.key),
                    "thinker": b.effort_for_choice(BrainRole::Thinker, &c.key),
                    "vision": b.effort_for_choice(BrainRole::Vision, &c.key),
                }
            })
        })
        .collect();
    Json(json!({
        "brain": b.now_for(BrainRole::Speaker).key,
        "speaker": b.now_for(BrainRole::Speaker).key,
        "thinker": b.now_for(BrainRole::Thinker).key,
        "vision": b.now_for(BrainRole::Vision).key,
        "speaker_effort": b.effort_for(BrainRole::Speaker),
        "thinker_effort": b.effort_for(BrainRole::Thinker),
        "vision_effort": b.effort_for(BrainRole::Vision),
        "efforts": EFFORTS,
        "choices": choices,
    }))
    .into_response()
}

/// Changes one role's model and/or per-model thinking effort (or all roles when `role` is omitted).
async fn set_brain(State(s): State<AppState>, headers: HeaderMap, Json(body): Json<BrainBody>) -> Response {
    use crate::llm::brains::BrainRole;
    if let Err(r) = require_vtuber(&headers) { return r; }
    let Some(b) = crate::llm::brains::Brains::shared() else { return err_resp(StatusCode::SERVICE_UNAVAILABLE, "Nova's brain is off") };
    if body.brain.is_none() && body.effort.is_none() {
        return err_resp(StatusCode::BAD_REQUEST, "Specify a model or thinking effort.");
    }
    let mut picked_label: Option<String> = None;
    if let Some(ref key) = body.brain {
        let trimmed = key.trim();
        let skip_check = body.effort.is_some()
            && body.role.is_some_and(|role| b.now_for(role).key == trimmed);
        if !skip_check {
            let res = match body.role {
                Some(role) => b.choose_role(role, trimmed).await,
                None => b.choose(trimmed).await,
            };
            match res {
                Ok(c) => picked_label = Some(c.label.clone()),
                Err(e) => return err_resp(StatusCode::BAD_GATEWAY, e.to_string()),
            }
        } else if let Some(role) = body.role {
            picked_label = Some(b.now_for(role).label.clone());
        }
    }
    if let Some(ref eff) = body.effort {
        let target_role = body.role.unwrap_or(BrainRole::Speaker);
        if let Err(e) = b.set_effort(target_role, body.brain.as_deref(), eff) {
            return err_resp(StatusCode::BAD_REQUEST, e.to_string());
        }
        if picked_label.is_none() {
            picked_label = Some(b.now_for(target_role).label.clone());
        }
    }
    let spk = b.now_for(BrainRole::Speaker);
    let thk = b.now_for(BrainRole::Thinker);
    let vis = b.now_for(BrainRole::Vision);
    let spk_eff = b.effort_for(BrainRole::Speaker);
    let thk_eff = b.effort_for(BrainRole::Thinker);
    let vis_eff = b.effort_for(BrainRole::Vision);
    let mut status = s.status.lock().unwrap();
    if s.brain.is_some() {
        status["ok"] = json!(true);
        status["brain"] = json!(format!(
            "brain: {} [{}] (thinker: {} [{}], eyes: {} [{}])",
            spk.llm.model, spk_eff, thk.llm.model, thk_eff, vis.llm.model, vis_eff
        ));
    }
    Json(json!({
        "brain": spk.key,
        "role": body.role,
        "label": picked_label.unwrap_or_else(|| spk.label.clone()),
        "speaker": spk.key,
        "thinker": thk.key,
        "vision": vis.key,
        "speaker_effort": spk_eff,
        "thinker_effort": thk_eff,
        "vision_effort": vis_eff,
    }))
    .into_response()
}

/// Returns a short sample of a preset voice for the browser to play. It never reaches the call.
async fn voice_sample(State(s): State<AppState>, headers: HeaderMap, Json(body): Json<VoiceBody>) -> Response {
    use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
    if let Err(r) = require_vtuber(&headers) { return r; }
    let Some(voice_id) = crate::voice_sample::preset_voice_id(&body.voice) else {
        return err_resp(StatusCode::BAD_REQUEST, "unknown voice");
    };
    let Some(tts) = s.brain.as_ref().and_then(|b| b.voice_engine()) else {
        return err_resp(StatusCode::SERVICE_UNAVAILABLE, "Nova's voice is off");
    };
    match s.voice_samples.get(tts, voice_id).await {
        Ok(v) => ([(CONTENT_TYPE, v.mime), (CACHE_CONTROL, "no-store")], v.audio).into_response(),
        Err(e) => {
            eprintln!("voice sample: {e:#}");
            err_resp(StatusCode::BAD_GATEWAY, "The voice service did not answer")
        }
    }
}

// A mode of [`crate::brain::Brain::set_situation_mode`].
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

#[derive(serde::Deserialize)]
struct ModeBody {
    mode: String,
}

async fn get_persona_mode(State(s): State<AppState>) -> Response {
    let mode = s
        .brain
        .as_ref()
        .map(|b| b.persona_mode())
        .unwrap_or_default();
    Json(json!({ "mode": mode.as_str() })).into_response()
}

async fn set_persona_mode(
    State(s): State<AppState>,
    headers: HeaderMap,
    axum::Json(body): axum::Json<ModeBody>,
) -> Response {
    if let Err(r) = require_vtuber(&headers) {
        return r;
    }
    let Some(brain) = &s.brain else {
        return err_resp(StatusCode::SERVICE_UNAVAILABLE, "brain is off");
    };
    let Some(mode) = crate::situation::PersonaMode::parse(&body.mode) else {
        return err_resp(StatusCode::BAD_REQUEST, "mode must be assistant or streamer");
    };
    let snap = brain.set_persona_mode(mode).await;
    Json(json!({ "mode": mode.as_str(), "situation": snap })).into_response()
}

/// The voices she can tell apart.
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
struct FlirtinessBody {
    level: u32,
}

async fn get_flirtiness(State(s): State<AppState>) -> Response {
    let Some(brain) = &s.brain else {
        return err_resp(StatusCode::SERVICE_UNAVAILABLE, "brain is off");
    };
    match brain.flirtiness().await {
        Ok(level) => ([(axum::http::header::CACHE_CONTROL, "no-store")], Json(json!({"level": level}))).into_response(),
        Err(_) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, "Could not read the flirtiness setting"),
    }
}

async fn set_flirtiness(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<FlirtinessBody>,
) -> Response {
    if let Err(r) = require_vtuber(&headers) {
        return r;
    }
    if body.level > 100 {
        return err_resp(StatusCode::BAD_REQUEST, "Flirtiness must be between 0 and 100");
    }
    let Some(brain) = &s.brain else {
        return err_resp(StatusCode::SERVICE_UNAVAILABLE, "brain is off");
    };
    match brain.set_flirtiness(body.level as u8).await {
        Ok(()) => Json(json!({"level": body.level})).into_response(),
        Err(_) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, "Could not save the flirtiness setting"),
    }
}

async fn get_age_safety(State(s): State<AppState>) -> Response {
    let Some(brain) = &s.brain else {
        return err_resp(StatusCode::SERVICE_UNAVAILABLE, "brain is off");
    };
    ([(axum::http::header::CACHE_CONTROL, "no-store")], Json(brain.age_safety_status().await)).into_response()
}

async fn clear_age_safety(State(s): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(r) = require_vtuber(&headers) {
        return r;
    }
    let Some(brain) = &s.brain else {
        return err_resp(StatusCode::SERVICE_UNAVAILABLE, "brain is off");
    };
    match brain.clear_age_safety().await {
        Ok(()) => Json(brain.age_safety_status().await).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}

#[derive(serde::Deserialize)]
struct EnrollBody {
    #[serde(default)]
    name: String,
    #[serde(default)]
    role: String,
}

/// Learns the voice that spoke last. Without a name it is "Host", without a role the owner.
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
    #[serde(default)]
    emotes: Vec<crate::memory::VisualMediaTag>,
    #[serde(default)]
    gif: Option<crate::memory::VisualMediaTag>,
}

async fn expand_and_cache_visuals(
    brain: Option<&Arc<Brain>>,
    platform: &str,
    text: String,
    emotes: &[crate::memory::VisualMediaTag],
    gif: Option<&crate::memory::VisualMediaTag>,
) -> String {
    let Some(b) = brain else { return text };
    let mem = b.memory();
    for tag in emotes {
        if !tag.name.trim().is_empty() && !tag.description.trim().is_empty() {
            let _ = mem
                .upsert_visual_media(
                    Some(b.embedder().as_ref()),
                    crate::memory::VisualMediaInput {
                        kind: if tag.kind.trim().is_empty() { "emote".into() } else { tag.kind.clone() },
                        platform: platform.to_string(),
                        name: tag.name.clone(),
                        description: tag.description.clone(),
                        safe: tag.safe,
                    },
                )
                .await;
        }
    }
    if let Some(tag) = gif && !tag.name.trim().is_empty() && !tag.description.trim().is_empty() {
        let _ = mem
            .upsert_visual_media(
                Some(b.embedder().as_ref()),
                crate::memory::VisualMediaInput {
                    kind: "gif".into(),
                    platform: platform.to_string(),
                    name: tag.name.clone(),
                    description: tag.description.clone(),
                    safe: tag.safe,
                },
            )
            .await;
    }
    mem.expand_chat_visuals(platform, &text, emotes, gif).await
}

/// A chat message from a stream tool or a test. Long ones are cut: text at 500 characters, the
/// author at 64, the platform at 32.
async fn post_stream_event(
    State(s): State<AppState>,
    Json(mut ev): Json<crate::battle::StreamEvent>,
) -> Response {
    if let crate::battle::StreamEvent::Chat { platform, text, emotes, gif, .. } = &mut ev {
        let expanded = expand_and_cache_visuals(s.brain.as_ref(), platform, text.clone(), emotes, gif.as_ref()).await;
        *text = expanded;
    }
    let (stim, rag_docs) = s.battle.apply_event_with_rag(ev, &s.bus);
    let queued = stim.is_some();
    if let (Some(stim), Some(b)) = (stim, s.brain.as_ref()) {
        b.push_stimulus(stim);
    }
    if !rag_docs.is_empty() && let Some(b) = s.brain.clone() {
        tokio::spawn(async move {
            for doc in rag_docs {
                let _ = b.ingest_rag(doc).await;
            }
        });
    }
    Json(json!({ "ok": true, "queued": queued, "battle": s.battle.snapshot() })).into_response()
}

async fn get_stream_battle(State(s): State<AppState>) -> Response {
    ([(axum::http::header::CACHE_CONTROL, "no-store")], Json(s.battle.snapshot())).into_response()
}

async fn get_pi_status(State(s): State<AppState>) -> Response {
    let pi = s.brain.as_ref().and_then(|b| b.pi_harness()).unwrap_or_else(|| {
        crate::pi_harness::PiHarness::new(crate::pi_harness::PiConfig::default(), s.bus.clone(), s.port)
    });
    ([(axum::http::header::CACHE_CONTROL, "no-store")], Json(pi.status())).into_response()
}

#[derive(Deserialize)]
struct PiTaskBody {
    prompt: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    model: Option<String>,
}

async fn post_pi_task(State(s): State<AppState>, Json(body): Json<PiTaskBody>) -> Response {
    let prompt = body.prompt.trim().to_string();
    if prompt.is_empty() {
        return err_resp(StatusCode::BAD_REQUEST, "prompt is required");
    }
    let pi = s.brain.as_ref().and_then(|b| b.pi_harness()).unwrap_or_else(|| {
        crate::pi_harness::PiHarness::new(crate::pi_harness::PiConfig::default(), s.bus.clone(), s.port)
    });
    let label = if body.label.trim().is_empty() { "ui_task".into() } else { body.label.trim().to_string() };
    match pi.run_task(
        crate::pi_harness::PiTaskRequest { prompt: prompt.clone(), trusted: true, label, model: body.model },
        crate::harness::CancelToken::new(),
    ).await {
        Ok(res) => {
            if let Some(b) = s.brain.as_ref() && !res.answer.is_empty() {
                let _ = b.ingest_rag(crate::memory::RagDocInput {
                    doc_key: format!("pi:{}", res.trace_id),
                    source: "pi_research".into(),
                    title: format!("Pi research: {}", crate::memory::one_line(&prompt, 80)),
                    text: res.answer.clone(),
                    keywords: crate::memory::one_line(&prompt, 160),
                    importance: 7,
                    ..Default::default()
                }).await;
                b.push_stimulus(crate::harness::Stimulus {
                    id: 0,
                    priority: crate::harness::Priority::ToolResult,
                    source: "pi_harness".into(),
                    text: res.answer.clone(),
                    trusted: true,
                    created_at: std::time::Instant::now(),
                    ttl: Some(std::time::Duration::from_secs(90)),
                });
            }
            Json(res).into_response()
        }
        Err(e) => err_resp(StatusCode::BAD_GATEWAY, &format!("{e:#}")),
    }
}

async fn get_rag_status(State(s): State<AppState>) -> Response {
    let Some(b) = s.brain.as_ref() else {
        return err_resp(StatusCode::SERVICE_UNAVAILABLE, "brain is off");
    };
    match b.memory().rag_status().await {
        Ok(st) => ([(axum::http::header::CACHE_CONTROL, "no-store")], Json(st)).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &format!("{e:#}")),
    }
}

#[derive(Deserialize)]
struct RagDocsQuery {
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

async fn get_rag_docs(State(s): State<AppState>, axum::extract::Query(q): axum::extract::Query<RagDocsQuery>) -> Response {
    let Some(b) = s.brain.as_ref() else {
        return err_resp(StatusCode::SERVICE_UNAVAILABLE, "brain is off");
    };
    match b.memory().list_rag_docs(q.source.as_deref(), q.limit.unwrap_or(50)).await {
        Ok(docs) => ([(axum::http::header::CACHE_CONTROL, "no-store")], Json(json!({ "docs": docs }))).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &format!("{e:#}")),
    }
}

#[derive(Deserialize)]
struct RagIngestBody {
    #[serde(default)]
    doc_key: String,
    #[serde(default = "default_rag_source")]
    source: String,
    title: String,
    text: String,
    #[serde(default)]
    keywords: String,
    #[serde(default = "default_rag_imp")]
    importance: i64,
    #[serde(default)]
    append: bool,
}

fn default_rag_source() -> String { "note".into() }
fn default_rag_imp() -> i64 { 6 }

async fn post_rag_ingest(State(s): State<AppState>, Json(body): Json<RagIngestBody>) -> Response {
    let Some(b) = s.brain.as_ref() else {
        return err_resp(StatusCode::SERVICE_UNAVAILABLE, "brain is off");
    };
    let title = body.title.trim().to_string();
    let text = body.text.trim().to_string();
    if title.is_empty() || text.is_empty() {
        return err_resp(StatusCode::BAD_REQUEST, "title and text are required");
    }
    let doc_key = if body.doc_key.trim().is_empty() {
        let slug: String = title
            .to_ascii_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let slug = slug.trim_matches('-');
        format!("{}:{}", body.source.trim().to_ascii_lowercase(), if slug.is_empty() { "doc" } else { slug })
    } else {
        body.doc_key.trim().to_string()
    };
    match b
        .ingest_rag(crate::memory::RagDocInput {
            doc_key,
            source: body.source,
            title,
            text,
            keywords: body.keywords,
            importance: body.importance,
            append: body.append,
            ..Default::default()
        })
        .await
    {
        Ok(res) => Json(res).into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, &format!("{e:#}")),
    }
}

#[derive(Deserialize)]
struct RagSearchBody {
    query: String,
    #[serde(default)]
    k: Option<usize>,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    max_distance: Option<f64>,
}

async fn post_rag_search(State(s): State<AppState>, Json(body): Json<RagSearchBody>) -> Response {
    let Some(b) = s.brain.as_ref() else {
        return err_resp(StatusCode::SERVICE_UNAVAILABLE, "brain is off");
    };
    let query = body.query.trim();
    if query.is_empty() {
        return err_resp(StatusCode::BAD_REQUEST, "query is required");
    }
    let emb = match b.embed_text(query).await {
        Ok(v) => v,
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, &format!("{e:#}")),
    };
    let sources = body
        .source
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(|s| vec![s]);
    let opts = crate::memory::RagQueryOpts {
        k: body.k.unwrap_or(6).clamp(1, 20),
        max_distance: body.max_distance.unwrap_or(0.65),
        half_life_days: b.half_life_days(),
        sources,
        exclude_titles: vec![],
        allowed_visibilities: vec![],
    };
    match b.memory().retrieve_rag(&emb, query, &opts).await {
        Ok(hits) => Json(json!({ "hits": hits })).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &format!("{e:#}")),
    }
}

#[derive(Deserialize)]
struct RagForgetBody {
    #[serde(default)]
    doc_key: String,
    #[serde(default)]
    source: String,
}

async fn post_rag_forget(State(s): State<AppState>, Json(body): Json<RagForgetBody>) -> Response {
    let Some(b) = s.brain.as_ref() else {
        return err_resp(StatusCode::SERVICE_UNAVAILABLE, "brain is off");
    };
    if !body.doc_key.trim().is_empty() {
        return match b.memory().delete_rag_doc(body.doc_key.trim()).await {
            Ok(deleted) => Json(json!({ "deleted": deleted })).into_response(),
            Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &format!("{e:#}")),
        };
    }
    if !body.source.trim().is_empty() {
        return match b.memory().delete_rag_source(body.source.trim()).await {
            Ok(deleted) => Json(json!({ "deleted": deleted })).into_response(),
            Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &format!("{e:#}")),
        };
    }
    err_resp(StatusCode::BAD_REQUEST, "doc_key or source is required")
}

async fn get_rag_visual(State(s): State<AppState>) -> Response {
    let Some(b) = s.brain.as_ref() else {
        return err_resp(StatusCode::SERVICE_UNAVAILABLE, "brain is off");
    };
    match b.memory().list_visual_media(100).await {
        Ok(items) => ([(axum::http::header::CACHE_CONTROL, "no-store")], Json(json!({ "items": items }))).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, &format!("{e:#}")),
    }
}

async fn post_rag_visual(State(s): State<AppState>, Json(input): Json<crate::memory::VisualMediaInput>) -> Response {
    let Some(b) = s.brain.as_ref() else {
        return err_resp(StatusCode::SERVICE_UNAVAILABLE, "brain is off");
    };
    match b.memory().upsert_visual_media(Some(b.embedder().as_ref()), input).await {
        Ok(row) => Json(row).into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, &format!("{e:#}")),
    }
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
    let plat_label = if platform.is_empty() { "chat" } else { &platform };
    let expanded = expand_and_cache_visuals(s.brain.as_ref(), plat_label, text, &body.emotes, body.gif.as_ref()).await;
    s.bus.publish(crate::events::Event::new(
        crate::events::CHAT_MESSAGE,
        json!({
            "author": if author.is_empty() { "viewer" } else { &author },
            "platform": plat_label,
            "text": expanded,
        }),
    ));
    StatusCode::NO_CONTENT.into_response()
}

#[derive(Deserialize)]
struct ServicePowerBody {
    #[serde(default)]
    action: String,
}

async fn service_status() -> Response {
    ([(axum::http::header::CACHE_CONTROL, "no-store")], Json(json!({
        "managed": true,
        "running": true,
        "stopped_by_user": false,
        "busy": false,
    }))).into_response()
}

async fn service_power(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<ServicePowerBody>,
) -> Response {
    if let Err(r) = require_vtuber(&headers) {
        return r;
    }
    match body.action.trim().to_ascii_lowercase().as_str() {
        "stop" => {
            if let Some(m) = &s.mumble {
                let _ = m.disconnect().await;
            }
            let _ = s.desktop_avatar.stop();
            tokio::spawn(async {
                tokio::time::sleep(Duration::from_millis(150)).await;
                std::process::exit(0);
            });
            Json(json!({ "ok": true, "running": false, "stopped_by_user": true })).into_response()
        }
        _ => err_resp(StatusCode::CONFLICT, "Start or restart requires the local console gateway."),
    }
}

#[derive(Deserialize)]
struct AvatarModelQuery {
    id: Option<String>,
}

/// The active model or a model named by its catalog ID. A fresh checkout uses the built-in model.
async fn avatar_model(State(s): State<AppState>, Query(query): Query<AvatarModelQuery>, asked: HeaderMap) -> Response {
    use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
    // The browser may keep it, and asks each time whether it is still the one she wears.
    let headers = [(CONTENT_TYPE, "model/gltf-binary"), (CACHE_CONTROL, "no-cache")];
    let target = match query.id.as_deref().filter(|id| !id.is_empty() && *id != "default") {
        Some(id) => match scan_avatars(&s.avatars_root).into_iter().find(|entry| entry.id == id) {
            Some(entry) => entry.vrm_path,
            None => return StatusCode::NOT_FOUND.into_response(),
        },
        None => s.active_vrm_path.lock().unwrap().clone(),
    };
    let plain = headers.iter().map(|(k, v)| (k.clone(), axum::http::HeaderValue::from_static(v))).collect();
    match crate::stage::send_file(&target, &asked, plain).await {
        Ok(answer) => answer,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound
            && target == std::path::Path::new(&crate::avatar::AvatarConfig::default().vrm_path) => {
                (headers, &include_bytes!("ui/vendor/polydancer.vrm")[..]).into_response()
            }
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

/// One folder in the avatars folder.
struct CatalogEntry {
    /// The name of the folder.
    id: String,
    name: String,
    creator: String,
    vrm_path: PathBuf,
    /// `manifest.json` in the folder, or null. Its options and their defaults make up the wardrobe.
    manifest: Value,
}

/// The avatars that are there. A folder without a .vrm file, or with an unusual name, is left out.
fn scan_avatars(root: &std::path::Path) -> Vec<CatalogEntry> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(root) else {
        return out;
    };
    for entry in rd.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let Some(id) = dir.file_name().and_then(|n| n.to_str()).map(str::to_string) else {
            continue;
        };
        if !is_safe_anim_stem(&id) {
            continue;
        }
        let manifest_path = dir.join("manifest.json");
        let manifest: Value = std::fs::read_to_string(&manifest_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or(Value::Null);
        let vrm_from_manifest = manifest
            .get("vrm_file")
            .and_then(|v| v.as_str())
            .filter(|f| {
                !f.is_empty()
                    && !f.contains(['/', '\\'])
                    && !f.contains("..")
                    && f.to_ascii_lowercase().ends_with(".vrm")
            })
            .map(|f| dir.join(f))
            .filter(|p| {
                p.is_file()
                    && match (dir.canonicalize(), p.canonicalize()) {
                        (Ok(root), Ok(target)) => target.starts_with(root),
                        _ => false,
                    }
            });
        let vrm_path = match vrm_from_manifest {
            Some(p) => p,
            _ => {
                let mut found = None;
                if let Ok(sub) = std::fs::read_dir(&dir) {
                    let mut vrms: Vec<PathBuf> = sub
                        .flatten()
                        .map(|e| e.path())
                        .filter(|p| p.extension().and_then(|x| x.to_str()).is_some_and(|x| x.eq_ignore_ascii_case("vrm")))
                        .collect();
                    vrms.sort();
                    found = vrms.into_iter().next();
                }
                match found {
                    Some(p) => p,
                    None => continue,
                }
            }
        };
        let name = manifest.get("name").and_then(|v| v.as_str()).unwrap_or(&id).to_string();
        let creator = manifest.get("creator").and_then(|v| v.as_str()).unwrap_or("").to_string();
        out.push(CatalogEntry { id, name, creator, vrm_path, manifest });
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// The avatar that uses this model file, or the first one.
fn resolve_active_id(vrm_path: &std::path::Path, catalog: &[CatalogEntry]) -> String {
    if let Ok(canon) = std::fs::canonicalize(vrm_path) {
        for entry in catalog {
            if std::fs::canonicalize(&entry.vrm_path).ok().as_ref() == Some(&canon) {
                return entry.id.clone();
            }
        }
    }
    catalog.first().map(|c| c.id.clone()).unwrap_or_else(|| "default".into())
}

/// The values of the options: what the owner saved, on top of the defaults.
fn merged_values_for(manifest: &Value, saved: Option<&serde_json::Map<String, Value>>) -> Value {
    let mut map = manifest
        .get("defaults")
        .and_then(|d| d.as_object())
        .cloned()
        .unwrap_or_default();
    if let Some(ov) = saved {
        for (k, v) in ov {
            map.insert(k.clone(), v.clone());
        }
    }
    Value::Object(map)
}

async fn get_avatar_catalog(State(s): State<AppState>) -> Response {
    use axum::http::header::CACHE_CONTROL;
    let catalog = scan_avatars(&s.avatars_root);
    let w = s.wardrobe.lock().unwrap().clone();
    let active_id = if catalog.iter().any(|a| a.id == w.active_id) {
        w.active_id.clone()
    } else {
        resolve_active_id(&s.active_vrm_path.lock().unwrap(), &catalog)
    };
    let active_entry = catalog.iter().find(|a| a.id == active_id);
    let manifest = active_entry.map(|a| a.manifest.clone()).unwrap_or(Value::Null);
    let values = merged_values_for(&manifest, w.options_by_avatar.get(&active_id));
    let avatars: Vec<Value> = catalog
        .iter()
        .map(|a| json!({ "id": a.id, "name": a.name, "creator": a.creator }))
        .collect();
    ([(CACHE_CONTROL, "no-store")], Json(json!({
        "active_id": active_id,
        "avatars": avatars,
        "manifest": manifest,
        "values": values,
    }))).into_response()
}

#[derive(Deserialize)]
struct SelectAvatarBody {
    id: String,
}

/// Changes her avatar on every open stage and remembers it.
async fn select_avatar(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<SelectAvatarBody>,
) -> Response {
    if let Err(r) = require_vtuber(&headers) {
        return r;
    }
    let catalog = scan_avatars(&s.avatars_root);
    let Some(entry) = catalog.into_iter().find(|a| a.id == body.id) else {
        return err_resp(StatusCode::NOT_FOUND, format!("unknown avatar: {}", body.id));
    };
    let (payload, saved) = {
        let mut w = s.wardrobe.lock().unwrap();
        *s.active_vrm_path.lock().unwrap() = entry.vrm_path.clone();
        w.active_id = entry.id.clone();
        let values = merged_values_for(&entry.manifest, w.options_by_avatar.get(&entry.id));
        let saved = w.save(&s.wardrobe_path);
        crate::wardrobe::wear(&entry.name, &entry.manifest, &values);
        let payload = json!({
            "active_id": entry.id,
            "manifest": entry.manifest,
            "values": values,
        });
        s.bus.publish(crate::events::Event::new(crate::events::AVATAR_CHANGED, payload.clone()));
        (payload, saved)
    };
    look_response(payload, saved)
}

// One avatar parameter for VRChat. `kind` is "bool", "int" or "float".
#[derive(Deserialize)]
struct OscParamUpdate {
    param: String,
    kind: String,
    value: Value,
}

#[derive(Deserialize)]
struct AvatarOptionsBody {
    /// The avatar the page thinks is active. When another one was chosen meanwhile, nothing is
    /// saved.
    #[serde(default)]
    expected_active_id: Option<String>,
    #[serde(default)]
    values: serde_json::Map<String, Value>,
    #[serde(default)]
    osc: Vec<OscParamUpdate>,
}

/// Saves options of the avatar, shows them on every open stage and passes `osc` on to VRChat.
async fn set_avatar_options(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<AvatarOptionsBody>,
) -> Response {
    if let Err(r) = require_vtuber(&headers) {
        return r;
    }
    let catalog = scan_avatars(&s.avatars_root);
    let (payload, saved) = {
        let mut w = s.wardrobe.lock().unwrap();
        let aid = if catalog.iter().any(|a| a.id == w.active_id) {
            w.active_id.clone()
        } else {
            resolve_active_id(&s.active_vrm_path.lock().unwrap(), &catalog)
        };
        if body.expected_active_id.as_deref().is_some_and(|expected| expected != aid) {
            return err_resp(StatusCode::CONFLICT, "active avatar changed; options were not saved");
        }
        let entry = w.options_by_avatar.entry(aid.clone()).or_default();
        for (k, v) in body.values {
            entry.insert(k, v);
        }
        let manifest = catalog.iter().find(|a| a.id == aid).map(|a| &a.manifest).unwrap_or(&Value::Null);
        let merged = merged_values_for(manifest, Some(entry));
        if let Some(a) = catalog.iter().find(|a| a.id == aid) { crate::wardrobe::wear(&a.name, manifest, &merged); }
        let saved = w.save(&s.wardrobe_path);
        let payload = json!({ "active_id": aid, "values": merged });
        s.bus.publish(crate::events::Event::new(crate::events::AVATAR_OPTIONS, payload.clone()));
        (payload, saved)
    };
    if let Some(brain) = &s.brain {
        let rig = brain.avatar_rig();
        for item in body.osc {
            let cmd = match item.kind.as_str() {
                "bool" => item.value.as_bool().map(|v| crate::avatar::AvatarCmd::ParamBool { name: item.param, value: v }),
                "int" => item.value.as_i64().map(|v| crate::avatar::AvatarCmd::ParamInt { name: item.param, value: v as i32 }),
                "float" => item.value.as_f64().map(|v| crate::avatar::AvatarCmd::ParamFloat { name: item.param, value: v as f32 }),
                _ => None,
            };
            if let Some(c) = cmd {
                let _ = rig.apply(&c, true).await;
            }
        }
    }
    look_response(payload, saved)
}

/// The new look is on either way; `save_error` says that it will not survive a restart.
fn look_response(mut payload: Value, saved: Result<(), String>) -> Response {
    if let Err(e) = saved {
        eprintln!("Wardrobe: {e}");
        payload["save_error"] = json!(e);
    }
    Json(payload).into_response()
}

/// Only a plain picture name, so that it cannot point out of its folder.
fn is_safe_texture_file(name: &str) -> bool {
    (1..=120).contains(&name.len())
        && !name.contains("..")
        && !name.contains('/')
        && !name.contains('\\')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
        && (name.ends_with(".png") || name.ends_with(".jpg") || name.ends_with(".jpeg"))
}

async fn get_avatar_texture(
    State(s): State<AppState>,
    AxumPath((avatar_id, file)): AxumPath<(String, String)>,
) -> Response {
    use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
    if !is_safe_anim_stem(&avatar_id) || !is_safe_texture_file(&file) {
        return err_resp(StatusCode::BAD_REQUEST, "invalid texture path");
    }
    let path = s.avatars_root.join(&avatar_id).join("textures").join(&file);
    let ctype = if file.ends_with(".png") { "image/png" } else { "image/jpeg" };
    match tokio::fs::read(&path).await {
        Ok(bytes) => ([(CONTENT_TYPE, ctype), (CACHE_CONTROL, "no-store")], bytes).into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

fn is_safe_sfx_file(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && !name.contains("..")
        && !name.contains('/')
        && !name.contains('\\')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
        && (name.ends_with(".wav") || name.ends_with(".ogg") || name.ends_with(".mp3"))
}

async fn get_avatar_sfx(
    State(s): State<AppState>,
    AxumPath((avatar_id, file)): AxumPath<(String, String)>,
) -> Response {
    use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
    if !is_safe_anim_stem(&avatar_id) || !is_safe_sfx_file(&file) {
        return err_resp(StatusCode::BAD_REQUEST, "invalid sfx path");
    }
    let path = s.avatars_root.join(&avatar_id).join("sfx").join(&file);
    let ctype = if file.ends_with(".wav") {
        "audio/wav"
    } else if file.ends_with(".ogg") {
        "audio/ogg"
    } else {
        "audio/mpeg"
    };
    match tokio::fs::read(&path).await {
        Ok(bytes) => ([(CONTENT_TYPE, ctype), (CACHE_CONTROL, "no-store")], bytes).into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn get_avatar_gogo(State(s): State<AppState>) -> Response {
    use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
    let path = s.animations_dir.join("gogo_catalog.json");
    match tokio::fs::read(&path).await {
        Ok(bytes) => ([(CONTENT_TYPE, "application/json"), (CACHE_CONTROL, "no-store")], bytes).into_response(),
        Err(_) => ([(CACHE_CONTROL, "no-store")], Json(json!({ "groups": [], "poses": [] }))).into_response(),
    }
}

/// Whether a name is safe as a part of a path. Also used for avatar folders.
fn is_safe_anim_stem(stem: &str) -> bool {
    (1..=64).contains(&stem.len())
        && stem.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

// Left out, a value stays as it is. The rest is brought into range.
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

/// Changes how lively she moves, on every open stage. Not saved for the next start.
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

/// The names of all animations: the files of the folder and the moves she made.
async fn list_avatar_animations(State(s): State<AppState>) -> Response {
    use axum::http::header::CACHE_CONTROL;
    let mut names = Vec::new();
    if let Ok(mut rd) = tokio::fs::read_dir(&s.animations_dir).await {
        while let Ok(Some(entry)) = rd.next_entry().await {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("vrma")) {
                if let Some(stem) = path.file_stem().and_then(|n| n.to_str()) {
                    if is_safe_anim_stem(stem) && !stem.starts_with("gogo_") {
                        names.push(stem.to_string());
                    }
                }
            }
        }
    }
    names.extend(crate::moves::names());
    names.sort();
    ([(CACHE_CONTROL, "no-store")], Json(json!({ "animations": names }))).into_response()
}

async fn get_avatar_animation(State(s): State<AppState>, AxumPath(name): AxumPath<String>) -> Response {
    use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
    let stem = name.strip_suffix(".vrma").unwrap_or(&name);
    if !is_safe_anim_stem(stem) {
        return err_resp(StatusCode::BAD_REQUEST, "invalid animation name");
    }
    let path = crate::moves::file(stem).unwrap_or_else(|| s.animations_dir.join(format!("{stem}.vrma")));
    match tokio::fs::read(&path).await {
        Ok(bytes) => ([(CONTENT_TYPE, "model/gltf-binary"), (CACHE_CONTROL, "no-store")], bytes).into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

/// A sample of how the stage runs, which it sends now and then. Kept in memory only.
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
    crate::stage::note_telemetry(&sample, &warnings);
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

async fn get_avatar_self(State(s): State<AppState>) -> Response {
    use axum::http::header::CACHE_CONTROL;
    let now = now_wall();
    let appearance = crate::wardrobe::snapshot();
    let active_vrm = s.active_vrm_path.lock().unwrap().file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let tuning = s.avatar_tuning.lock().unwrap().clone();
    let latest_sample = s.avatar_telemetry.lock().unwrap().back().cloned();
    let connected = latest_sample
        .as_ref()
        .and_then(|v| v["sample"]["wall"].as_f64())
        .is_some_and(|w| (now - w) <= 3.0);
    let (mode, situation) = match &s.brain {
        Some(b) => (b.persona_mode().as_str(), json!(b.current_situation())),
        None => ("assistant", json!(null)),
    };
    let (speaker_sees, why_blind) = match &s.brain {
        Some(b) => match b.sees().await {
            Ok(()) => (true, None),
            Err(why) => (false, Some(why)),
        },
        None => (false, Some("Nova's brain is off.".into())),
    };
    let snap_meta = s.stage_snapshot.lock().unwrap().as_ref().map(|snap| {
        (true, (now - snap.wall).max(0.0))
    }).unwrap_or((false, 0.0));
    let learned_moves = crate::moves::show();
    (
        [(CACHE_CONTROL, "no-store")],
        Json(json!({
            "appearance": appearance,
            "active_vrm": active_vrm,
            "stage": crate::stage::look(),
            "mode": mode,
            "situation": situation,
            "animation": {
                "connected": connected,
                "stage_open": crate::stage::watched(),
                "latest": latest_sample,
                "live_motion": crate::stage::live_motion(),
                "tuning": tuning,
                "learned_moves": learned_moves,
            },
            "vision": {
                "speaker_sees": speaker_sees,
                "why_blind": why_blind,
                "snapshot_available": snap_meta.0,
                "snapshot_age_s": snap_meta.1,
            },
        })),
    ).into_response()
}

const MAX_SNAPSHOT_BYTES: usize = 512 * 1024;

async fn post_stage_snapshot(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(mut snap): Json<StageSnapshot>,
) -> Response {
    if let Err(r) = require_vtuber(&headers) {
        return r;
    }
    if !snap.data_url.starts_with("data:image/jpeg;base64,") {
        return err_resp(StatusCode::BAD_REQUEST, "snapshot must be a JPEG data URL");
    }
    if snap.data_url.len() > MAX_SNAPSHOT_BYTES {
        return err_resp(StatusCode::PAYLOAD_TOO_LARGE, "snapshot exceeds 512 KB");
    }
    if snap.wall <= 0.0 {
        snap.wall = now_wall();
    }
    crate::stage::note_snapshot(snap.wall, &snap.data_url, &snap.phase, &snap.emotion, &snap.active_clip);
    *s.stage_snapshot.lock().unwrap() = Some(snap);
    s.snapshot_notify.notify_waiters();
    StatusCode::NO_CONTENT.into_response()
}

async fn get_stage_snapshot(State(s): State<AppState>) -> Response {
    use axum::http::header::CACHE_CONTROL;
    let snap = s.stage_snapshot.lock().unwrap().clone();
    match snap {
        Some(v) => ([(CACHE_CONTROL, "no-store")], Json(v)).into_response(),
        None => err_resp(StatusCode::NOT_FOUND, "no stage snapshot captured yet"),
    }
}

async fn capture_stage_snapshot(State(s): State<AppState>, headers: HeaderMap) -> Response {
    use axum::http::header::CACHE_CONTROL;
    if let Err(r) = require_vtuber(&headers) {
        return r;
    }
    if crate::stage::watched() {
        let notified = s.snapshot_notify.notified();
        crate::stage::request_snapshot();
        let _ = tokio::time::timeout(std::time::Duration::from_millis(1500), notified).await;
    }
    let snap = s.stage_snapshot.lock().unwrap().clone();
    match snap {
        Some(v) => ([(CACHE_CONTROL, "no-store")], Json(v)).into_response(),
        None => err_resp(StatusCode::NOT_FOUND, "no live stage snapshot available yet"),
    }
}

/// The last samples and what they come to. `connected`: one came in the last 3 seconds.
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

/// The live stream for the pages: every event of the bus, and the sound meter ten times a second. A
/// page that is too slow misses events.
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
    // Counted for as long as the page is connected.
    let page = s.brain.as_ref().map(|b| b.pages.open());
    let ticks = ticks.inspect(move |_| { let _ = &page; });
    Sse::new(futures::stream::select(bus_events, ticks)).keep_alive(KeepAlive::default())
}

/// Opens the page as its own app window in Chromium or Chrome, or else in the default browser.
/// Never fails: without any of them, nothing happens.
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
    async fn mute_controls_are_guarded_independent_and_persistent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mutes.json");
        let store = crate::mute::MuteStore::open(&path).unwrap();
        let local = Arc::new(AtomicBool::new(false));
        let (restart, _) = crate::mumble_control::RestartCoordinator::new();
        let controller = crate::mumble_control::MumbleController::new(None, restart, true, None, false);
        controller.attach_mutes(store, local.clone());
        let url = serve_with_avatar_and_mumble(Bus::new(), Default::default(), local.clone(), Default::default(),
            0, None, 45.0, 30, Default::default(), Some(controller), None).await.unwrap();
        let client = reqwest::Client::new();
        let endpoint = format!("{url}mutes");
        let body = json!({"route":"local_input", "muted":true});
        assert_eq!(client.post(&endpoint).json(&body).send().await.unwrap().status(), StatusCode::FORBIDDEN);
        assert!(client.post(&endpoint).header("x-vtuber", "1").json(&body).send().await.unwrap().status().is_success());
        assert!(local.load(Ordering::Relaxed));
        let result: Value = client.get(&endpoint).send().await.unwrap().json().await.unwrap();
        assert_eq!(result["local_input"], true);
        assert_eq!(result["mumble_input"], false);
        assert_eq!(result["discord_output"], false);
        let output = json!({"route":"local_output", "muted":true});
        assert!(client.post(&endpoint).header("x-vtuber", "1").json(&output).send().await.unwrap().status().is_success());
        let result: Value = client.get(&endpoint).send().await.unwrap().json().await.unwrap();
        assert_eq!(result["local_output"], true);
        assert_eq!(result["local_input"], true);
        let deafen = json!({"route":"deafened", "muted":true});
        assert_eq!(client.post(&endpoint).json(&deafen).send().await.unwrap().status(), 403);
        let mutes: Value = client.post(&endpoint).header("x-vtuber", "1").json(&deafen).send().await.unwrap().json().await.unwrap();
        assert_eq!(mutes["deafened"], true);
        assert_eq!(mutes["mumble_input"], false, "deafening leaves the separate mutes alone");
        let saved = crate::mute::MuteStore::open(path).unwrap();
        assert!(saved.get(crate::mute::MuteRoute::Deafened));
        assert!(saved.get(crate::mute::MuteRoute::LocalInput));
        assert!(saved.get(crate::mute::MuteRoute::LocalOutput));
    }

    #[tokio::test]
    async fn discord_controls_require_header_and_do_not_expose_token() {
        let (restart, _) = crate::mumble_control::RestartCoordinator::new();
        let controller = crate::mumble_control::MumbleController::new(None, restart, true, None, false);
        let url = serve_with_avatar_and_mumble(
            Bus::new(), Default::default(), Default::default(), Default::default(),
            0, None, 45.0, 30, Default::default(), Some(controller), None,
        ).await.unwrap();
        let client = reqwest::Client::new();
        let body = json!({"settings":{"guild_id":"invalid","channel_id":"456"},"token":"test-secret"});
        let connect = format!("{url}integrations/discord");
        assert_eq!(client.post(&connect).json(&body).send().await.unwrap().status(), StatusCode::FORBIDDEN);
        let response = client.post(&connect).header("x-vtuber", "1").json(&body).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert!(!response.text().await.unwrap().contains("test-secret"));
        let status = client.get(&connect).send().await.unwrap().text().await.unwrap();
        assert!(status.contains("Connection failed"));
        assert!(!status.contains("test-secret"));
        let disconnect = format!("{url}integrations/discord/disconnect");
        assert_eq!(client.post(disconnect).send().await.unwrap().status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn moves_are_guarded_made_saved_played_and_deleted() {
        crate::moves::reset_for_test();
        let dir = tempfile::tempdir().unwrap();
        let bus = Bus::new();
        let url = serve_with_brain(bus.clone(), Default::default(), Default::default(), Default::default(), 0, None, 45.0, 30, dir.path().join("a.vrm")).await.unwrap();
        let client = reqwest::Client::new();
        let post = |path: &str| client.post(format!("{url}{path}")).header("x-vtuber", "1");
        for path in ["avatar/moves", "avatar/moves/cancel", "avatar/moves/x/rename", "avatar/moves/x/delete", "avatar/moves/x/played", "avatar/moves/x/thumb", "avatar/move-file/1", "avatar/trial/1"] {
            let sent = client.post(format!("{url}{path}")).json(&json!({"about": "hop", "name": "x", "finished": true})).send().await.unwrap();
            assert_eq!(sent.status(), StatusCode::FORBIDDEN, "{path}");
        }
        let error = |r: reqwest::Response| async move { (r.status(), r.json::<Value>().await.unwrap()["error"].as_str().unwrap().to_string()) };
        let (code, why) = error(post("avatar/moves").json(&json!({"about": "slow spin"})).send().await.unwrap()).await;
        assert!(code == StatusCode::BAD_REQUEST && why.contains("not connected"), "{why}");
        crate::moves::start(Arc::new(crate::llm::FakeLlm(|_, _| crate::moves::tests::jump().to_string())), bus);
        for bad in [json!({"about": "  "}), json!({"about": "x".repeat(350)}), json!({"about": "hop", "seconds": 99})] {
            assert_eq!(post("avatar/moves").json(&bad).send().await.unwrap().status(), StatusCode::BAD_REQUEST);
        }
        let id = post("avatar/moves").json(&json!({"about": "slow spin", "loop": true})).send().await.unwrap().json::<Value>().await.unwrap()["id"].as_u64().unwrap();
        let (_, why) = error(post("avatar/moves").json(&json!({"about": "other"})).send().await.unwrap()).await;
        assert!(why.contains("still working"), "{why}");
        let state = || async { client.get(format!("{url}avatar/moves")).send().await.unwrap().json::<Value>().await.unwrap() };
        let job = loop { let s = state().await; if s["job"]["step"] == "building" { break s["job"].clone(); } tokio::time::sleep(Duration::from_millis(20)).await; };
        assert_eq!(job["spec"]["loop"], true);
        let file = format!("avatar/move-file/{id}");
        assert_eq!(post(&file).body("not a move").send().await.unwrap().status(), StatusCode::BAD_REQUEST);
        assert_eq!(post(&file).body(vec![0u8; crate::moves::MAX_FILE + 1]).send().await.unwrap().status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(post(&file).body(crate::moves::tests::vrma()).send().await.unwrap().status(), StatusCode::OK);
        assert_eq!(post(&file).body(crate::moves::tests::vrma()).send().await.unwrap().status(), StatusCode::CONFLICT);
        let listed = client.get(format!("{url}avatar/animations")).send().await.unwrap().json::<Value>().await.unwrap();
        assert!(listed["animations"].as_array().unwrap().contains(&json!("slow_spin")), "{listed}");
        let got = client.get(format!("{url}avatar/animations/slow_spin.vrma")).send().await.unwrap().bytes().await.unwrap();
        assert_eq!(got.as_ref(), crate::moves::tests::vrma());
        assert_eq!(post("avatar/moves/slow_spin/played").json(&json!({"finished": true})).send().await.unwrap().status(), StatusCode::NO_CONTENT);
        assert_eq!(post("avatar/moves/nothing/played").json(&json!({"finished": true})).send().await.unwrap().status(), StatusCode::BAD_REQUEST);
        let thumb = |body: Value| post("avatar/moves/slow_spin/thumb").json(&body).send();
        assert_eq!(thumb(json!({"good": false, "reason": "too_fast"})).await.unwrap().status(), StatusCode::NO_CONTENT);
        assert_eq!(state().await["thumbs"]["slow_spin"], json!({"good": false, "reason": "too_fast"}));
        assert!(thumb(json!({"good": false, "reason": "<b>"})).await.unwrap().status().is_client_error());
        assert_eq!(thumb(json!({"good": null})).await.unwrap().status(), StatusCode::NO_CONTENT);
        assert_eq!(state().await["thumbs"], json!({}));
        assert_eq!(post("avatar/moves/nothing/thumb").json(&json!({"good": true})).send().await.unwrap().status(), StatusCode::BAD_REQUEST);
        let renamed = post("avatar/moves/slow_spin/rename").json(&json!({"name": "Big Spin"})).send().await.unwrap().json::<Value>().await.unwrap();
        assert_eq!(renamed["name"], "big_spin");
        assert_eq!(post("avatar/moves/..%2f..%2fx/delete").send().await.unwrap().status(), StatusCode::BAD_REQUEST);
        assert_eq!(post("avatar/moves/big_spin/delete").send().await.unwrap().status(), StatusCode::NO_CONTENT);
        assert_eq!(client.get(format!("{url}avatar/animations/big_spin")).send().await.unwrap().status(), StatusCode::NOT_FOUND);
        crate::moves::cancel();
    }

    #[tokio::test]
    async fn desktop_avatar_route_requires_header_and_reports_state() {
        let url = serve(Bus::new(), Default::default(), Default::default(), Default::default(), 0).await.unwrap();
        let client = reqwest::Client::new();
        let endpoint = format!("{url}avatar/desktop");
        assert_eq!(client.post(&endpoint).json(&json!({"on": true})).send().await.unwrap().status(), StatusCode::FORBIDDEN);
        let status: Value = client.get(&endpoint).send().await.unwrap().json().await.unwrap();
        assert_eq!(status["running"], false);
        assert!(status.get("binary_ready").is_some());
        assert!(status.get("display").is_some());
        let stopped: Value = client.post(&endpoint).header("x-vtuber", "1").json(&json!({"on": false})).send().await.unwrap().json().await.unwrap();
        assert_eq!(stopped["running"], false);
    }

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
        let alternate = dir.path().join("alternate");
        std::fs::create_dir(&alternate).unwrap();
        std::fs::write(alternate.join("model.vrm"), b"glTF-alternate").unwrap();
        let response = get("avatar/model.vrm?id=alternate").await.unwrap();
        assert_eq!(response.bytes().await.unwrap().as_ref(), b"glTF-alternate");
        assert_eq!(get("avatar/model.vrm?id=..%2Fsample.vrm").await.unwrap().status(), StatusCode::NOT_FOUND);
        assert_eq!(get("avatar/config.toml").await.unwrap().status(), StatusCode::NOT_FOUND);
        // The stage's files are served last, so Nova's own addresses never fall through to them.
        for path in ["voices", "status", "perf", "perf.js", "nova.css", "nav.js", "studio/", "avatar", "memory", "learning", "usage", "avatar/motion"] {
            assert_eq!(get(path).await.unwrap().status(), StatusCode::OK, "{path}");
        }
        assert_eq!(get("voice/sample").await.unwrap().status(), StatusCode::METHOD_NOT_ALLOWED);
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
        assert_eq!(gv["presets"].as_array().unwrap().len(), crate::voice::VOICE_PRESETS.len());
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

        // Voice samples: guarded, presets only, one request per voice, nothing spoken.
        let sample = |voice: &str| client.post(format!("{base}/voice/sample")).json(&json!({"voice": voice, "text": "say this instead"}));
        assert_eq!(sample("emma").send().await.unwrap().status(), reqwest::StatusCode::FORBIDDEN);
        let refused = sample("FGY2WhTYpPnrIDTdsKH5").header("x-vtuber", "1").send().await.unwrap();
        assert_eq!(refused.status(), reqwest::StatusCode::BAD_REQUEST);
        assert!(tts.samples.lock().unwrap().is_empty());
        for _ in 0..3 {
            let r = sample("emma").header("x-vtuber", "1").send().await.unwrap();
            assert_eq!(r.status(), reqwest::StatusCode::OK);
            assert_eq!(r.headers()["content-type"], "audio/wav");
            assert!(!r.bytes().await.unwrap().is_empty());
        }
        let made = tts.samples.lock().unwrap().clone();
        assert_eq!(made.len(), 1);
        assert_eq!(made[0].1, crate::voice_sample::SAMPLE_TEXT);
        assert_eq!(tts.logged(), vec!["audited reply"], "a sample is not spoken by Nova");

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

        // Catalog, options, and texture path traversal checks.
        let cat: Value = client.get(format!("{base}/avatar/catalog")).send().await.unwrap().json().await.unwrap();
        assert!(cat["avatars"].is_array());
        assert_eq!(
            client.post(format!("{base}/avatar/options")).json(&json!({"values": {"shorts": false}})).send().await.unwrap().status(),
            reqwest::StatusCode::FORBIDDEN
        );
        let conflict = client
            .post(format!("{base}/avatar/options"))
            .header("x-vtuber", "1")
            .json(&json!({"expected_active_id": "__not_the_active_avatar__", "values": {"shorts": false}}))
            .send().await.unwrap();
        assert_eq!(conflict.status(), reqwest::StatusCode::CONFLICT);
        let unchanged: Value = client.get(format!("{base}/avatar/catalog")).send().await.unwrap().json().await.unwrap();
        assert_eq!(unchanged["values"], cat["values"]);
        let opt_r = client
            .post(format!("{base}/avatar/options"))
            .header("x-vtuber", "1")
            .json(&json!({"values": {"shorts": false}}))
            .send()
            .await
            .unwrap();
        assert_eq!(opt_r.status(), reqwest::StatusCode::OK);
        let saved = crate::wardrobe::path();
        assert!(saved.starts_with(std::env::temp_dir()) && saved.is_file(), "tests save the outfit in a temporary folder");
        std::fs::remove_dir_all(saved.parent().unwrap()).unwrap();
        assert_eq!(
            client.get(format!("{base}/avatar/assets/nillie/textures/bad.exe")).send().await.unwrap().status(),
            reqwest::StatusCode::BAD_REQUEST
        );
    }
}
