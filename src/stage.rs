//! The motion stage: serves its files and sends it her voice.
//!
//! The stage moves her body from the sound of her voice, so it needs that sound before the speakers
//! play it. Each spoken line has an id. `pcm` and `end` go out while the line downloads, `play` says
//! when the speakers started, and `stop` says that the line was cut off.

use std::collections::VecDeque;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode, Uri};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use base64_encode::encode;
use futures::{Stream, StreamExt};
use serde_json::{json, Map, Value};
use tokio::sync::broadcast;

// Everything for the open stage pages. A page that falls 1024 messages behind misses some.
static TAP: LazyLock<broadcast::Sender<Arc<str>>> = LazyLock::new(|| broadcast::channel(1024).0);
static NEXT: AtomicU64 = AtomicU64::new(1);

/// Sends a message to every open stage page. `t` in it says what it is.
pub(crate) fn send(message: Value) {
    // Nobody listening is normal: the stage page is not open.
    let _ = TAP.send(message.to_string().into());
}

#[cfg(test)]
pub(crate) fn listen() -> broadcast::Receiver<Arc<str>> { TAP.subscribe() }

/// Whether a stage page is open.
pub(crate) fn watched() -> bool { TAP.receiver_count() > 0 }

/// One spoken line. Dropping it before `finish` tells the stage that the line was cut off.
pub(crate) struct Line {
    /// The id in the messages about this line.
    pub id: u64,
    started: bool,
    finished: bool,
}

impl Line {
    /// A new id; nothing is sent yet.
    pub fn new() -> Self {
        Self { id: NEXT.fetch_add(1, Ordering::Relaxed), started: false, finished: false }
    }

    /// The speakers took the first sound of this line.
    pub fn playing(&mut self) {
        if !std::mem::replace(&mut self.started, true) {
            let at = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64();
            send(json!({ "t": "play", "id": self.id, "at": at }));
        }
    }

    /// The line was spoken to its end, so dropping it sends nothing.
    pub fn finish(&mut self) {
        self.finished = true;
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        if !self.finished {
            send(json!({ "t": "stop", "id": self.id }));
        }
    }
}

/// A piece of sound for a line: 16 bit little endian mono at `rate` samples per second. Does
/// nothing while no page is open.
pub(crate) fn pcm(id: u64, rate: u32, sound: &[u8]) {
    if !sound.is_empty() && TAP.receiver_count() > 0 {
        send(json!({ "t": "pcm", "id": id, "rate": rate, "pcm": encode(sound) }));
    }
}

/// What the control page chose for the stage. Every open stage follows it, the call camera too.
static LOOK: LazyLock<Mutex<Map<String, Value>>> = LazyLock::new(|| {
    let saved = std::fs::read(LOOK_PATH).ok().and_then(|b| serde_json::from_slice::<Map<String, Value>>(&b).ok());
    Mutex::new(saved.unwrap_or_default().into_iter().filter(|(k, v)| setting_ok(k, v)).collect())
});
const LOOK_PATH: &str = "data/avatar_stage.json";

fn word(v: &Value) -> bool {
    v.as_str().is_some_and(|s| (1..=40).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
}

fn setting_ok(key: &str, v: &Value) -> bool {
    let within = |low: f64, high: f64| v.as_f64().is_some_and(|n| (low..=high).contains(&n));
    match key {
        "scene" | "time" | "shot" | "gogo_pose" => word(v),
        "light" => within(0.2, 2.0),
        "bow_night" => within(0.0, 1.0),
        "bow_key" | "bow_fill" | "bow_practical" => within(0.0, 2.0),
        "wind" => within(0.0, 3.0),
        "cam_pitch" => within(0.05, 3.10),
        "cam_dist" => within(0.2, 25.0),
        "cam_y" => within(-3.0, 3.0),
        "turn_deg" => within(-180.0, 180.0),
        "gogo_height" => within(-1.5, 1.5),
        "gogo_speed" => within(0.0, 2.5),
        "gaze" | "turn" | "gogo_stationary" => v.is_boolean(),
        _ => false,
    }
}

/// A request from the avatar controls on the console.
#[derive(serde::Deserialize)]
pub(crate) struct Control {
    /// Settings that stay: scene, camera, lighting, wind, gaze and turn.
    #[serde(default)]
    set: Map<String, Value>,
    /// Things to do once: gesture, expression, clip or move.
    #[serde(default, rename = "do")]
    act: Map<String, Value>,
}

/// The settings of the stage that are in use.
pub(crate) fn look() -> Value {
    Value::Object(LOOK.lock().unwrap().clone())
}

fn act_ok(key: &str, v: &Value) -> bool {
    match key {
        "gesture" | "expression" | "clip" | "move" | "sps_sfx" => word(v),
        "gogo_stop" => v.is_boolean() || word(v),
        "face" => v.as_str().is_some_and(|s| {
            (1..=96).contains(&s.len())
                && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"_+:. -".contains(&b))
        }),
        "turn_deg" => v.as_i64().is_some_and(|d| (-180..=180).contains(&d)),
        "cam" => v.as_object().is_some_and(|obj| {
            obj.get("shot").is_some_and(word)
                && obj.get("movement").is_none_or(word)
        }),
        _ => false,
    }
}

/// One frame in the rolling 10 FPS live stage vision stream (3.0 s window).
#[derive(Clone)]
struct StageStreamFrame {
    wall: f64,
    data_url: Arc<str>,
    phase: String,
    emotion: String,
    active_clip: String,
}

const STREAM_CAPACITY: usize = 30;
static LIVE_MOTION: LazyLock<Mutex<Value>> = LazyLock::new(|| Mutex::new(json!({})));
static LIVE_BY_KIND: LazyLock<Mutex<Map<String, Value>>> = LazyLock::new(|| Mutex::new(Map::new()));
static STAGE_STREAM: LazyLock<Mutex<VecDeque<StageStreamFrame>>> =
    LazyLock::new(|| Mutex::new(VecDeque::with_capacity(STREAM_CAPACITY)));

/// Stores a live stage JPEG frame in the rolling 10 FPS ring buffer.
pub(crate) fn note_snapshot(wall: f64, data_url: &str, phase: &str, emotion: &str, active_clip: &str) {
    if data_url.is_empty() {
        return;
    }
    let mut ring = STAGE_STREAM.lock().unwrap();
    if ring.len() >= STREAM_CAPACITY {
        ring.pop_front();
    }
    ring.push_back(StageStreamFrame {
        wall,
        data_url: Arc::from(data_url),
        phase: phase.to_string(),
        emotion: emotion.to_string(),
        active_clip: active_clip.to_string(),
    });
}

/// Returns the latest live stage snapshot if it is no older than `max_age_s`.
pub(crate) fn latest_snapshot(max_age_s: f64, now_wall: f64) -> Option<Arc<str>> {
    STAGE_STREAM
        .lock()
        .unwrap()
        .back()
        .filter(|f| (now_wall - f.wall) <= max_age_s)
        .map(|f| f.data_url.clone())
}

/// Returns up to `max_frames` chronological frames sampled evenly from the last `span_s` seconds
/// of the rolling 10 FPS stage vision buffer so vision models see live motion and expressions.
pub(crate) fn recent_stream_frames(max_frames: usize, span_s: f64, now_wall: f64) -> Vec<Arc<str>> {
    if max_frames == 0 {
        return Vec::new();
    }
    let ring = STAGE_STREAM.lock().unwrap();
    let eligible: Vec<&StageStreamFrame> = ring
        .iter()
        .filter(|f| (now_wall - f.wall) <= span_s.max(0.2))
        .collect();
    if eligible.is_empty() {
        return ring
            .back()
            .filter(|f| (now_wall - f.wall) <= 30.0)
            .map(|f| vec![f.data_url.clone()])
            .unwrap_or_default();
    }
    if eligible.len() <= max_frames {
        return eligible.into_iter().map(|f| f.data_url.clone()).collect();
    }
    let mut out = Vec::with_capacity(max_frames);
    let last = eligible.len() - 1;
    for i in 0..max_frames {
        let idx = if max_frames == 1 {
            last
        } else {
            (i * last) / (max_frames - 1)
        };
        out.push(eligible[idx].data_url.clone());
    }
    out
}

/// Live 10 FPS stream health metrics and current visual metadata for `/debug/bundle` and prompts.
pub(crate) fn stream_meta(now_wall: f64) -> Value {
    let ring = STAGE_STREAM.lock().unwrap();
    let Some(latest) = ring.back() else {
        return json!({
            "available": false,
            "fps": 0.0,
            "buffered_frames": 0,
            "latest_age_ms": Value::Null,
        });
    };
    let recent: Vec<&StageStreamFrame> = ring.iter().filter(|f| (now_wall - f.wall) <= 2.0).collect();
    let fps = if recent.len() >= 2 {
        let span = (recent.last().unwrap().wall - recent.first().unwrap().wall).max(0.1);
        ((recent.len() - 1) as f64 / span).clamp(0.0, 60.0)
    } else if !recent.is_empty() {
        1.0
    } else {
        0.0
    };
    json!({
        "available": true,
        "fps": (fps * 10.0).round() / 10.0,
        "buffered_frames": ring.len(),
        "latest_age_ms": ((now_wall - latest.wall).max(0.0) * 1000.0).round(),
        "phase": latest.phase,
        "emotion": latest.emotion,
        "active_clip": latest.active_clip,
        "wall": latest.wall,
    })
}

/// Dispatches a composable built-in/custom facial expression recipe to every open stage.
pub(crate) fn face_cue(recipe: &str) {
    let trimmed = recipe.trim();
    if trimmed.is_empty() {
        return;
    }
    send(json!({ "t": "stage", "set": {}, "do": { "face": trimmed } }));
}

/// Records the latest animation/scene telemetry snapshot reported by an open stage.
pub(crate) fn note_telemetry(sample: &crate::avatar::AvatarTelemetrySample, warnings: &[String]) {
    let kind = if sample.stage_kind.is_empty() { "unknown" } else { sample.stage_kind.as_str() };
    let mut entry = serde_json::to_value(sample).unwrap_or_else(|_| json!({}));
    if let Some(obj) = entry.as_object_mut() {
        obj.insert("stage_kind".into(), json!(kind));
        obj.insert("warnings".into(), json!(warnings));
    }
    LIVE_BY_KIND.lock().unwrap().insert(kind.to_string(), entry.clone());
    *LIVE_MOTION.lock().unwrap() = entry;
}

/// Returns per-window (`desktop`, `studio`, `theater`) latest telemetry entries.
pub(crate) fn live_windows() -> Value {
    Value::Object(LIVE_BY_KIND.lock().unwrap().clone())
}

/// Returns the latest live motion and scene state reported by the stage.
pub(crate) fn live_motion() -> Value {
    LIVE_MOTION.lock().unwrap().clone()
}

/// Asks open stage pages to capture and upload a fresh JPEG snapshot.
pub(crate) fn request_snapshot() {
    send(json!({ "t": "snapshot" }));
}

/// Returns the latest live body posture summary reported by an open stage.
pub(crate) fn posture_line() -> Option<String> {
    if !watched() {
        return None;
    }
    let live = LIVE_MOTION.lock().unwrap();
    live["posture_summary"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Concise stage, scene, and live animation summary for Speaker and Thinker prompts.
pub(crate) fn prompt_summary() -> String {
    if !watched() {
        return "## Stage, scene, and body motion right now\nNo stage window is open right now.\n".into();
    }
    let look = look();
    let live = live_motion();
    let scene = live["scene"].as_str().filter(|s| !s.is_empty())
        .or_else(|| look["scene"].as_str())
        .unwrap_or("light");
    let time = look["time"].as_str().unwrap_or("auto");
    let shot = live["camera_shot"].as_str().filter(|s| !s.is_empty())
        .or_else(|| look["shot"].as_str())
        .unwrap_or("default");
    let facing = live["facing_deg"].as_f64().unwrap_or(0.0);
    let emotion = live["emotion"].as_str().filter(|s| !s.is_empty()).unwrap_or("neutral");
    let vrma = live["active_vrma"].as_str().filter(|s| !s.is_empty()).unwrap_or("none");
    let gestures: Vec<&str> = live["active_gestures"].as_array()
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let fps = live["fps"].as_f64().unwrap_or(0.0);
    let warnings: Vec<&str> = live["warnings"].as_array()
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let gesture_str = if gestures.is_empty() { "idle".into() } else { gestures.join(", ") };
    let warn_line = if warnings.is_empty() {
        String::new()
    } else {
        format!("Motion notes: {}\n", warnings.join("; "))
    };
    let posture_line = live["posture_summary"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("Body stance: {s}\n"))
        .unwrap_or_default();
    let stream = stream_meta(SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64());
    let stream_fps = stream["fps"].as_f64().unwrap_or(0.0);
    let gogo_pose = look["gogo_pose"].as_str().filter(|s| !s.is_empty() && *s != "none");
    let gogo_line = gogo_pose.map(|p| format!("Active GoGo Loco pose: {p}\n")).unwrap_or_default();
    format!(
        "## Stage, scene, and body motion right now\n\
         Scene: {scene} (time: {time}, camera: {shot}, facing: {facing:.0} deg)\n\
         {posture_line}\
         {gogo_line}\
         Expression: {emotion} | Clip: {vrma} | Gestures: {gesture_str} | Stage FPS: {fps:.0} | Vision Stream: {stream_fps:.1} FPS\n\
         {warn_line}"
    )
}

/// Sends a body facing turn angle in degrees to every open stage.
pub(crate) fn turn_body(deg: i16) {
    let deg = deg.clamp(-180, 180);
    if let Some(obj) = LIVE_MOTION.lock().unwrap().as_object_mut() {
        obj.insert("facing_deg".into(), json!(deg as f32));
    }
    LOOK.lock().unwrap().insert("turn_deg".into(), json!(deg));
    send(json!({ "t": "stage", "set": {}, "do": { "turn_deg": deg } }));
}

/// Sends a streamer camera shot and optional movement to every open stage.
pub(crate) fn camera_cue(shot: &str, movement: &str) {
    if let Some(obj) = LIVE_MOTION.lock().unwrap().as_object_mut() {
        obj.insert("camera_shot".into(), json!(shot));
        obj.insert("camera_movement".into(), json!(movement));
    }
    send(json!({ "t": "stage", "set": {}, "do": { "cam": { "shot": shot, "movement": movement } } }));
}

/// Returns the settings now in use, or what was wrong with the request.
pub(crate) fn control(mut c: Control) -> Result<Value, String> {
    if let Some((k, _)) = c.set.iter().find(|(k, v)| !setting_ok(k, v)) {
        return Err(format!("Nova's stage has no such setting: {k}"));
    }
    if let Some((k, _)) = c.act.iter().find(|(k, v)| !act_ok(k, v)) {
        return Err(format!("Nova's stage cannot do that: {k}"));
    }
    let has_manual_cam = ["cam_pitch", "cam_dist", "cam_y"].iter().any(|k| c.set.contains_key(*k));
    let selecting_preset_shot = c.set.get("shot").and_then(Value::as_str).is_some_and(|s| s != "custom") && !has_manual_cam;
    if has_manual_cam && !c.set.contains_key("shot") {
        c.set.insert("shot".into(), json!("custom"));
    }
    let now = {
        let mut look = LOOK.lock().unwrap();
        if selecting_preset_shot {
            for k in ["cam_pitch", "cam_dist", "cam_y"] {
                look.remove(k);
            }
        }
        look.extend(c.set.clone());
        if let Some(deg) = c.act.get("turn_deg").cloned() {
            look.insert("turn_deg".into(), deg);
        }
        if (!c.set.is_empty() || c.act.contains_key("turn_deg")) && !cfg!(test) {
            let saved = serde_json::to_vec_pretty(&*look).map_err(|e| e.to_string())?;
            std::fs::write(LOOK_PATH, saved).map_err(|e| format!("Could not save the stage settings: {e}"))?;
        }
        Value::Object(look.clone())
    };
    if !c.act.is_empty() { crate::emotes::page_played(); }
    for does in ["clip", "gesture"] { if let Some(name) = c.act.get(does).and_then(Value::as_str) { crate::moves::began(name); } }
    send(json!({ "t": "stage", "set": c.set, "do": c.act }));
    Ok(now)
}

/// All sound of this line has been sent. It may still be playing.
pub(crate) fn end(id: u64) {
    send(json!({ "t": "end", "id": id }));
}

fn subscribe_with_look() -> (Arc<str>, broadcast::Receiver<Arc<str>>) {
    let look = LOOK.lock().unwrap();
    let receiver = TAP.subscribe();
    let snapshot = json!({ "t": "stage", "snapshot": true, "set": &*look }).to_string();
    (snapshot.into(), receiver)
}

fn stage_updates() -> impl Stream<Item = Arc<str>> {
    let (snapshot, receiver) = subscribe_with_look();
    futures::stream::iter([snapshot]).chain(futures::stream::unfold(receiver, |mut receiver| async move {
        match receiver.recv().await {
            Ok(message) => Some((message, receiver)),
            // Drop buffered actions after a gap. Resume with current settings and fresh cues.
            Err(broadcast::error::RecvError::Lagged(_)) => Some(subscribe_with_look()),
            Err(broadcast::error::RecvError::Closed) => None,
        }
    }))
}

/// The current saved look followed by live messages for one page, as server-sent events.
pub(crate) async fn voice() -> Sse<impl Stream<Item = Result<SseEvent, std::convert::Infallible>>> {
    let lines = stage_updates().map(|message| Ok(SseEvent::default().data(&*message)));
    Sse::new(lines).keep_alive(KeepAlive::default())
}

mod base64_encode {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    pub fn encode(data: &[u8]) -> String {
        let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
        for c in data.chunks(3) {
            let n = u32::from(c[0]) << 16 | u32::from(*c.get(1).unwrap_or(&0)) << 8 | u32::from(*c.get(2).unwrap_or(&0));
            for i in 0..4 {
                out.push(if i <= c.len() { ABC[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
            }
        }
        out
    }
}

/// Where the built stage is: `NOVA_STAGE_DIR`, or `stage` next to the program's working directory.
fn root() -> PathBuf {
    std::env::var_os("NOVA_STAGE_DIR").map_or_else(|| PathBuf::from("stage"), PathBuf::from)
}

/// The page that shows her: the motion stage, or the older page when the stage is not installed.
pub(crate) fn page() -> &'static str {
    if root().join("embed/index.html").is_file() {
        "/embed/?nova=1&heavy=motion&lang=en&cameraIntro=0&controls=1&model=/avatar/model.vrm&scene=light"
    } else {
        "/avatar?transparent=1&cam=half"
    }
}

/// The same stage inside the learning page: it shows single moves and hears nothing. None: it was not built.
pub(crate) fn clips() -> Option<&'static str> {
    root().join("embed/index.html").is_file().then_some("/embed/?nova=1&lang=en&cameraIntro=0&controls=1&model=/avatar/model.vrm&scene=light#clips")
}

fn kind(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "wasm" => "application/wasm",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
}

// The file for an address, or None when it could lead out of the stage's folder.
fn locate(root: &Path, url_path: &str) -> Option<PathBuf> {
    let relative = Path::new(url_path.trim_start_matches('/'));
    // Plain names only: no parent folders, no absolute paths, nothing percent-encoded.
    if url_path.contains(['%', '\\']) || !relative.components().all(|c| matches!(c, Component::Normal(_))) {
        return None;
    }
    let path = root.join(relative);
    Some(if path.is_dir() { path.join("index.html") } else { path })
}

/// Sends a file in pieces, or only says that the browser's own copy is still right. The models are
/// up to 150 MB, and every open page asks for them.
pub(crate) async fn send_file(path: &std::path::Path, asked: &HeaderMap, mut headers: HeaderMap) -> std::io::Result<Response> {
    use tokio::io::AsyncReadExt;
    let file = tokio::fs::File::open(path).await?;
    let about = file.metadata().await?;
    if !about.is_file() { return Err(std::io::ErrorKind::NotFound.into()); }
    let mut name = std::hash::DefaultHasher::new();
    std::hash::Hash::hash(&(path, about.len(), about.modified()?), &mut name);
    let tag = HeaderValue::from_str(&format!("\"{:x}\"", std::hash::Hasher::finish(&name))).expect("hex");
    let same = asked.get(header::IF_NONE_MATCH) == Some(&tag);
    headers.insert(header::ETAG, tag);
    if same { return Ok((StatusCode::NOT_MODIFIED, headers).into_response()); }
    headers.insert(header::CONTENT_LENGTH, about.len().into());
    let pieces = futures::stream::try_unfold(file.take(about.len()), |mut file| async move {
        let mut piece = Vec::with_capacity(256 * 1024);
        let n = file.read_buf(&mut piece).await?;
        Ok::<_, std::io::Error>((n > 0).then_some((piece, file)))
    });
    Ok((headers, axum::body::Body::from_stream(pieces)).into_response())
}

/// Any address that is not one of Nova's own is a file of the stage.
pub(crate) async fn file(uri: Uri, asked: HeaderMap) -> Response {
    let Some(path) = locate(&root(), uri.path()) else { return StatusCode::NOT_FOUND.into_response() };
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind(&path)));
    // File names in assets/ change with their contents.
    let cache = if uri.path().starts_with("/assets/") { "max-age=31536000, immutable" } else { "no-cache" };
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    // Together these let the page use several processor threads for the motion model.
    for (name, value) in [
        ("cross-origin-opener-policy", "same-origin"),
        ("cross-origin-embedder-policy", "require-corp"),
        ("cross-origin-resource-policy", "same-origin"),
    ] {
        headers.insert(HeaderName::from_static(name), HeaderValue::from_static(value));
    }
    send_file(&path, &asked, headers).await.unwrap_or_else(|_| StatusCode::NOT_FOUND.into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sound_survives_the_trip_as_text() {
        for n in 0..8u8 {
            let data: Vec<u8> = (0..n).map(|i| i.wrapping_mul(97).wrapping_add(200)).collect();
            assert_eq!(crate::voice::decode_base64(&encode(&data)).unwrap(), data);
        }
    }

    #[tokio::test]
    async fn a_file_is_sent_whole_once_and_again_after_it_changed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("her.vrm");
        let data: Vec<u8> = (0..700_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&path, &data).unwrap();
        let first = send_file(&path, &HeaderMap::new(), HeaderMap::new()).await.unwrap();
        let tag = first.headers()[header::ETAG].clone();
        assert_eq!(first.headers()[header::CONTENT_LENGTH], "700000");
        assert_eq!(axum::body::to_bytes(first.into_body(), usize::MAX).await.unwrap(), data);
        let asked: HeaderMap = [(header::IF_NONE_MATCH, tag)].into_iter().collect();
        let again = send_file(&path, &asked, HeaderMap::new()).await.unwrap();
        assert_eq!(again.status(), StatusCode::NOT_MODIFIED);
        assert!(axum::body::to_bytes(again.into_body(), usize::MAX).await.unwrap().is_empty());
        std::fs::write(&path, "another one").unwrap();
        assert_eq!(send_file(&path, &asked, HeaderMap::new()).await.unwrap().status(), StatusCode::OK);
        assert!(send_file(dir.path(), &asked, HeaderMap::new()).await.is_err());
    }

    #[test]
    fn stage_files_stay_inside_their_folder() {
        let dir = std::env::temp_dir().join(format!("nova-stage-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("embed")).unwrap();
        assert_eq!(locate(&dir, "/embed/"), Some(dir.join("embed/index.html")));
        assert_eq!(locate(&dir, "/assets/a.js"), Some(dir.join("assets/a.js")));
        for bad in ["/../secret", "/a/../../secret", "/%2e%2e/secret", "/..\\secret"] {
            assert_eq!(locate(&dir, bad), None, "{bad}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_line_that_is_cut_off_says_so() {
        let mut heard = TAP.subscribe();
        let mut line = Line::new();
        let id = line.id;
        pcm(id, 24000, &[1, 2]);
        line.playing();
        line.playing();
        drop(line);
        let mut kinds = vec![];
        while let Ok(m) = heard.try_recv() {
            let m: Value = serde_json::from_str(&m).unwrap();
            if m["id"] == id { kinds.push(m["t"].as_str().unwrap().to_string()); }
        }
        assert_eq!(kinds, ["pcm", "play", "stop"]);
    }

    #[test]
    fn controls_keep_settings_and_refuse_unknown_ones() {
        let ask = |v: serde_json::Value| super::control(serde_json::from_value(v).unwrap());
        let now = ask(json!({"set":{"scene":"beach3d","light":1.2},"do":{"gesture":"wave"}})).unwrap();
        assert_eq!(now["scene"], "beach3d");
        assert_eq!(ask(json!({"do":{"clip":"rumbaDance"}})).unwrap()["scene"], "beach3d");
        for bad in [json!({"set":{"light":9}}), json!({"set":{"path":"x"}}), json!({"set":{"scene":"../x"}}), json!({"do":{"run":"x"}})] {
            assert!(ask(bad).is_err());
        }
    }

    #[tokio::test]
    async fn stage_viewers_catch_up_without_replaying_actions() {
        let set = |light| control(serde_json::from_value(json!({
            "set": { "light": light }, "do": { "gesture": "wave" }
        })).unwrap()).unwrap();
        let read = |message: Arc<str>| serde_json::from_str::<Value>(&message).unwrap();

        set(0.8);
        let left = stage_updates();
        let right = stage_updates();
        futures::pin_mut!(left, right);
        let snapshot = read(left.next().await.unwrap());
        assert_eq!(snapshot["set"]["light"], 0.8);
        assert_eq!(snapshot["snapshot"], true);
        assert!(snapshot.get("do").is_none());
        assert_eq!(snapshot, read(right.next().await.unwrap()));

        set(1.2);
        let update = read(left.next().await.unwrap());
        assert_eq!(update["set"]["light"], 1.2);
        assert_eq!(update["do"]["gesture"], "wave");
        assert_eq!(update, read(right.next().await.unwrap()));

        for _ in 0..1025 { send(json!({ "t": "snapshot" })); }
        set(1.6);
        let reconnected = stage_updates();
        futures::pin_mut!(reconnected);
        let snapshot = read(reconnected.next().await.unwrap());
        assert_eq!(snapshot["set"]["light"], 1.6);
        assert!(snapshot.get("do").is_none());
        assert_eq!(snapshot, read(right.next().await.unwrap()));
    }

    #[test]
    fn note_telemetry_populates_live_posture_in_prompt_summary() {
        let _keep = TAP.subscribe();
        let sample = crate::avatar::AvatarTelemetrySample {
            scene: "bowroom".into(),
            posture_summary: "crouched / knees bent, wide stance (36 cm), weight on left leg, facing 18 deg, torso upright, left hand on hip/waist, right hand at side".into(),
            posture: json!({ "stance": "crouched / knees bent", "crouch_cm": 16 }),
            ..Default::default()
        };
        note_telemetry(&sample, &[]);
        let summary = prompt_summary();
        assert!(summary.contains("Body stance: crouched / knees bent, wide stance (36 cm)"), "{summary}");
        assert_eq!(
            posture_line().as_deref(),
            Some("crouched / knees bent, wide stance (36 cm), weight on left leg, facing 18 deg, torso upright, left hand on hip/waist, right hand at side")
        );
    }
}
