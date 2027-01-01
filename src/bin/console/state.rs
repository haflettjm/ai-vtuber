//! Shared state for the standalone native desktop control UI.
use super::bones;
use super::client::{ClientUpdate, MeterSnapshot};
use super::desktop_avatar::LocalDesktopAvatar;
use super::model::Model;
use serde_json::{json, Value};
use std::collections::VecDeque;
use vtuber::events::{self, Event};
use vtuber::mute::{MuteRoute, MuteSettings};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavView {
    Conversation,
    CallsBattle,
    AvatarStage,
    Performance,
    ThoughtsPi,
}

impl NavView {
    pub const ALL: [NavView; 5] = [
        NavView::Conversation,
        NavView::CallsBattle,
        NavView::AvatarStage,
        NavView::Performance,
        NavView::ThoughtsPi,
    ];

    pub fn label(self) -> &'static str {
        match self {
            NavView::Conversation => "Conversation",
            NavView::CallsBattle => "Calls & Battles",
            NavView::AvatarStage => "Avatar & Stage",
            NavView::Performance => "Performance",
            NavView::ThoughtsPi => "Thoughts & Pi",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConvFilter {
    All,
    LocalMic,
    Typed,
    Mumble,
    Discord,
    Chat,
}

impl ConvFilter {
    pub const ALL: [ConvFilter; 6] = [
        ConvFilter::All,
        ConvFilter::LocalMic,
        ConvFilter::Typed,
        ConvFilter::Mumble,
        ConvFilter::Discord,
        ConvFilter::Chat,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ConvFilter::All => "All",
            ConvFilter::LocalMic => "Local mic",
            ConvFilter::Typed => "Typed",
            ConvFilter::Mumble => "Mumble",
            ConvFilter::Discord => "Discord",
            ConvFilter::Chat => "TikTok & Chat",
        }
    }
}

/// One normalized line in the Conversation timeline (merged from persisted history + SSE).
#[derive(Debug, Clone)]
pub struct ConvEntry {
    pub key: String,
    pub source: ConvFilter,
    pub speaker: String,
    pub badge: String,
    pub emotion: String,
    pub text: String,
    pub wall_s: f64,
    pub is_nova: bool,
    pub is_error: bool,
    pub total_s: Option<f64>,
}

pub struct ConsoleState {
    pub view: NavView,
    pub backend_url: String,
    pub url_draft: String,
    pub token: Option<String>,
    pub connected: bool,
    pub latency_ms: Option<f64>,
    pub conn_error: String,
    pub notice: String,
    pub notice_ok: bool,

    pub status: Value,
    pub meter: MeterSnapshot,
    pub mutes: Option<MuteSettings>,
    pub mutes_error: String,
    pub desktop_remote: Value,
    pub local_desktop: LocalDesktopAvatar,

    pub model: Model,
    pub viewport: bones::Viewport,

    // Conversation view
    pub conv_filter: ConvFilter,
    pub history_turns: Vec<ConvEntry>,
    pub live_turns: VecDeque<ConvEntry>,
    pub composer: String,

    // Calls & Stream Battles view
    pub situation: Value,
    pub brains: Value,
    pub voices: Value,
    pub speakers: Value,
    pub enroll_name: String,
    pub enroll_role: String,
    pub mumble_status: Result<Value, String>,
    pub mumble_host: String,
    pub mumble_port: u16,
    pub mumble_user: String,
    pub mumble_channel: String,
    pub mumble_password: String,
    pub mumble_ca: String,
    pub mumble_insecure: bool,
    pub mumble_form_loaded: bool,
    pub discord_status: Result<Value, String>,
    pub discord_guild: String,
    pub discord_channel: String,
    pub discord_token: String,
    pub discord_form_loaded: bool,
    pub battle: Value,
    pub battle_opponent: String,
    pub battle_duration_s: u64,
    pub powerup_mult: u8,
    pub test_author: String,
    pub test_platform: String,
    pub test_text: String,
    pub test_gift_name: String,
    pub test_gift_diamonds: u64,

    // Avatar & Stage view
    pub avatar_catalog: Value,
    pub avatar_stage: Value,
    pub tuning: [f32; 4], // spring, talk, gesture, idle
    pub tuning_loaded: bool,

    // Performance view
    pub telemetry: Value,
    pub selected_trace_id: Option<String>,
    pub trace_detail: Option<Result<Value, String>>,
    pub usage: Value,

    // Thoughts & Pi view
    pub thoughts: VecDeque<Value>,
    pub thoughts_boot: Option<u64>,
    pub selected_thought_id: Option<u64>,
    pub thought_detail: Option<Result<Value, String>>,
    pub thought_filter: String,
    pub pi_status: Value,
    pub pi_prompt: String,
    pub pi_label: String,
    pub pi_busy_local: bool,
    pub pi_last_result: Option<Result<Value, String>>,
}

impl ConsoleState {
    pub fn new(initial_url: String, token: Option<String>) -> Self {
        Self {
            view: NavView::Conversation,
            url_draft: initial_url.clone(),
            backend_url: initial_url,
            token,
            connected: false,
            latency_ms: None,
            conn_error: String::new(),
            notice: String::new(),
            notice_ok: true,
            status: json!({ "ok": false, "brain": "Connecting..." }),
            meter: MeterSnapshot::default(),
            mutes: None,
            mutes_error: String::new(),
            desktop_remote: Value::Null,
            local_desktop: LocalDesktopAvatar::default(),
            model: Model::default(),
            viewport: bones::Viewport::default(),
            conv_filter: ConvFilter::All,
            history_turns: Vec::new(),
            live_turns: VecDeque::new(),
            composer: String::new(),
            situation: Value::Null,
            brains: Value::Null,
            voices: Value::Null,
            speakers: Value::Null,
            enroll_name: "Host".into(),
            enroll_role: "owner".into(),
            mumble_status: Err("Loading...".into()),
            mumble_host: String::new(),
            mumble_port: 64738,
            mumble_user: "Nova".into(),
            mumble_channel: String::new(),
            mumble_password: String::new(),
            mumble_ca: String::new(),
            mumble_insecure: false,
            mumble_form_loaded: false,
            discord_status: Err("Loading...".into()),
            discord_guild: String::new(),
            discord_channel: String::new(),
            discord_token: String::new(),
            discord_form_loaded: false,
            battle: json!({ "phase": "idle", "our_score": 0, "opponent_score": 0, "remaining_s": 0, "top_mvps": [], "powerups": [] }),
            battle_opponent: "RivalVT".into(),
            battle_duration_s: 300,
            powerup_mult: 2,
            test_author: "Kai".into(),
            test_platform: "tiktok".into(),
            test_text: "Let's go Nova!".into(),
            test_gift_name: "Galaxy".into(),
            test_gift_diamonds: 1000,
            avatar_catalog: Value::Null,
            avatar_stage: json!({ "scene": "light", "time": "auto", "shot": "default", "light": 1.0, "wind": 0.0, "gaze": true, "turn": true }),
            tuning: [1.0, 1.0, 1.0, 1.0],
            tuning_loaded: false,
            telemetry: Value::Null,
            selected_trace_id: None,
            trace_detail: None,
            usage: Value::Null,
            thoughts: VecDeque::new(),
            thoughts_boot: None,
            selected_thought_id: None,
            thought_detail: None,
            thought_filter: "all".into(),
            pi_status: Value::Null,
            pi_prompt: String::new(),
            pi_label: "desktop_ui".into(),
            pi_busy_local: false,
            pi_last_result: None,
        }
    }

    pub fn activity_label(&self) -> &'static str {
        if !self.connected {
            "Reconnecting"
        } else {
            let a = self.model.activity();
            if matches!(a, "Starting" | "Ended") { "Idle" } else { a }
        }
    }

    pub fn apply(&mut self, msg: ClientUpdate) {
        match msg {
            ClientUpdate::Reset { url } => {
                self.backend_url = url.clone();
                self.url_draft = url;
                self.history_turns.clear();
                self.live_turns.clear();
                self.thoughts.clear();
                self.thoughts_boot = None;
                self.selected_thought_id = None;
                self.thought_detail = None;
                self.selected_trace_id = None;
                self.trace_detail = None;
                self.mumble_form_loaded = false;
                self.discord_form_loaded = false;
                self.tuning_loaded = false;
                self.model = Model::default();
                self.viewport = bones::Viewport::default();
            }
            ClientUpdate::Connection { connected, latency_ms, error } => {
                self.connected = connected;
                if latency_ms.is_some() {
                    self.latency_ms = latency_ms;
                }
                self.conn_error = error.unwrap_or_default();
            }
            ClientUpdate::Meter(m) => self.meter = m,
            ClientUpdate::Event(e) => {
                self.viewport.apply(&e);
                self.push_live_event(&e);
                if e.kind == "battle_update" {
                    self.battle = e.data.clone();
                } else if e.kind == events::SITUATION_CHANGE {
                    self.situation = e.data.clone();
                }
                self.model.apply(e);
            }
            ClientUpdate::Status(v) => self.status = v,
            ClientUpdate::Conversation(v) => self.load_history(&v),
            ClientUpdate::Mutes(Ok(v)) => {
                self.mutes = serde_json::from_value(v).ok();
                self.mutes_error.clear();
            }
            ClientUpdate::Mutes(Err(e)) => {
                self.mutes = None;
                self.mutes_error = e;
            }
            ClientUpdate::Situation(v) => self.situation = v,
            ClientUpdate::Brains(v) => self.brains = v,
            ClientUpdate::Voices(v) => self.voices = v,
            ClientUpdate::Speakers(v) => self.speakers = v,
            ClientUpdate::Mumble(res) => {
                if let Ok(v) = &res
                    && !self.mumble_form_loaded
                    && let Some(s) = v.get("settings")
                {
                    self.mumble_host = s["host"].as_str().unwrap_or("").to_string();
                    self.mumble_port = s["port"].as_u64().unwrap_or(64738) as u16;
                    self.mumble_user = s["username"].as_str().unwrap_or("Nova").to_string();
                    self.mumble_channel = s["channel"].as_str().unwrap_or("").to_string();
                    self.mumble_ca = s["ca_file"].as_str().unwrap_or("").to_string();
                    self.mumble_insecure = s["insecure"].as_bool().unwrap_or(false);
                    self.mumble_form_loaded = true;
                }
                self.mumble_status = res;
            }
            ClientUpdate::Discord(res) => {
                if let Ok(v) = &res
                    && !self.discord_form_loaded
                    && let Some(s) = v.get("settings")
                {
                    self.discord_guild = s["guild_id"].as_str().unwrap_or("").to_string();
                    self.discord_channel = s["channel_id"].as_str().unwrap_or("").to_string();
                    self.discord_form_loaded = true;
                }
                self.discord_status = res;
            }
            ClientUpdate::Battle(v) => self.battle = v,
            ClientUpdate::AvatarCatalog(v) => self.avatar_catalog = v,
            ClientUpdate::AvatarStage(v) => self.avatar_stage = v,
            ClientUpdate::AvatarTuning(v) => {
                self.tuning = [
                    v["spring_stiffness"].as_f64().unwrap_or(1.0) as f32,
                    v["talk_amplitude"].as_f64().unwrap_or(1.0) as f32,
                    v["gesture_amplitude"].as_f64().unwrap_or(1.0) as f32,
                    v["idle_sway"].as_f64().unwrap_or(1.0) as f32,
                ];
                self.tuning_loaded = true;
            }
            ClientUpdate::DesktopStatus(v) => self.desktop_remote = v,
            ClientUpdate::Telemetry(v) => self.telemetry = v,
            ClientUpdate::TraceDetail(res) => self.trace_detail = Some(res),
            ClientUpdate::Usage(v) => self.usage = v,
            ClientUpdate::Thoughts { boot, entries } => {
                if self.thoughts_boot.is_some() && boot != self.thoughts_boot {
                    self.thoughts.clear();
                }
                self.thoughts_boot = boot;
                for item in entries {
                    let id = item["id"].as_u64();
                    if id.is_some() && self.thoughts.iter().any(|t| t["id"].as_u64() == id) {
                        continue;
                    }
                    self.thoughts.push_front(item);
                }
                while self.thoughts.len() > 300 {
                    self.thoughts.pop_back();
                }
            }
            ClientUpdate::ThoughtDetail(res) => self.thought_detail = Some(res),
            ClientUpdate::PiStatus(v) => self.pi_status = v,
            ClientUpdate::PiResult(res) => {
                self.pi_busy_local = false;
                self.pi_last_result = Some(res);
            }
            ClientUpdate::ActionNote { ok, message } => {
                self.notice_ok = ok;
                self.notice = message;
            }
        }
    }

    fn load_history(&mut self, v: &Value) {
        let Some(turns) = v.get("turns").and_then(Value::as_array) else { return };
        self.history_turns.clear();
        for t in turns {
            let role = t["role"].as_str().unwrap_or("user");
            let is_nova = role == "nova";
            let ch = t["channel"].as_str().unwrap_or("");
            let source = match ch {
                "mumble" => ConvFilter::Mumble,
                "discord" => ConvFilter::Discord,
                "stream_chat" => ConvFilter::Chat,
                "typed" => ConvFilter::Typed,
                _ if is_nova => ConvFilter::All,
                _ => ConvFilter::LocalMic,
            };
            let emotion = t["lines"]
                .as_array()
                .and_then(|l| l.first())
                .and_then(|l| l["emotion"].as_str())
                .unwrap_or("")
                .to_string();
            let text = t["text"].as_str().unwrap_or("").to_string();
            let speaker = if is_nova {
                "Nova".to_string()
            } else {
                t["name"].as_str().filter(|s| !s.is_empty()).unwrap_or("User").to_string()
            };
            let badge = if is_nova {
                if t["interrupted"].as_bool() == Some(true) { "interrupted" } else { "" }
            } else {
                ch
            };
            self.history_turns.push(ConvEntry {
                key: format!("h-{}", t["id"].as_i64().unwrap_or(0)),
                source,
                speaker,
                badge: badge.to_string(),
                emotion,
                text,
                wall_s: t["wall"].as_f64().unwrap_or(0.0),
                is_nova,
                is_error: false,
                total_s: None,
            });
        }
    }

    fn push_live_event(&mut self, e: &Event) {
        let entry = match e.kind.as_str() {
            events::TYPED_TEXT => ConvEntry {
                key: format!("e-{:.3}-typed", e.wall),
                source: ConvFilter::Typed,
                speaker: "Host".into(),
                badge: "typed".into(),
                emotion: String::new(),
                text: e.text().to_string(),
                wall_s: e.wall,
                is_nova: false,
                is_error: false,
                total_s: None,
            },
            events::FINAL_TEXT => {
                let ch = e.data["channel"].as_str().unwrap_or("");
                let src = match ch {
                    "mumble" => ConvFilter::Mumble,
                    "discord" => ConvFilter::Discord,
                    _ => ConvFilter::LocalMic,
                };
                let spk = e.data["speaker"]["name"].as_str().unwrap_or("Mic").to_string();
                let badge = match e.data["speaker"]["similarity"].as_f64() {
                    Some(sim) => format!("mic {:.0}%", sim * 100.0),
                    None => if ch.is_empty() { "mic".into() } else { ch.into() },
                };
                ConvEntry {
                    key: format!("e-{:.3}-final", e.wall),
                    source: src,
                    speaker: spk,
                    badge,
                    emotion: String::new(),
                    text: e.text().to_string(),
                    wall_s: e.wall,
                    is_nova: false,
                    is_error: false,
                    total_s: None,
                }
            }
            events::CHAT_MESSAGE => ConvEntry {
                key: format!("e-{:.3}-chat", e.wall),
                source: ConvFilter::Chat,
                speaker: e.data["author"].as_str().unwrap_or("viewer").to_string(),
                badge: e.data["platform"].as_str().unwrap_or("tiktok").to_string(),
                emotion: String::new(),
                text: e.text().to_string(),
                wall_s: e.wall,
                is_nova: false,
                is_error: false,
                total_s: None,
            },
            events::REPLY => {
                let emotion = e.data["lines"]
                    .as_array()
                    .and_then(|l| l.first())
                    .and_then(|l| l["emotion"].as_str())
                    .unwrap_or("")
                    .to_string();
                let badge = if e.data["proactive"] == true { "proactive" } else { "" };
                ConvEntry {
                    key: format!("e-{:.3}-reply", e.wall),
                    source: ConvFilter::All,
                    speaker: "Nova".into(),
                    badge: badge.into(),
                    emotion,
                    text: e.text().to_string(),
                    wall_s: e.wall,
                    is_nova: true,
                    is_error: false,
                    total_s: e.data["timings"]["total_s"].as_f64(),
                }
            }
            events::ERROR | events::LLM_ERROR => ConvEntry {
                key: format!("e-{:.3}-err", e.wall),
                source: ConvFilter::All,
                speaker: "System".into(),
                badge: "error".into(),
                emotion: String::new(),
                text: e.data["error"]
                    .as_str()
                    .or_else(|| e.data["message"].as_str())
                    .unwrap_or("Error")
                    .to_string(),
                wall_s: e.wall,
                is_nova: false,
                is_error: true,
                total_s: None,
            },
            _ => return,
        };
        if self.live_turns.len() >= 300 {
            self.live_turns.pop_front();
        }
        self.live_turns.push_back(entry);
    }

    /// Combine persisted history turns with newer live SSE turns (deduplicating overlaps).
    pub fn visible_turns(&self) -> Vec<&ConvEntry> {
        let last_hist_wall = self.history_turns.last().map(|t| t.wall_s).unwrap_or(0.0);
        let matches_filter = |t: &ConvEntry| {
            self.conv_filter == ConvFilter::All
                || t.is_error
                || t.source == ConvFilter::All
                || t.source == self.conv_filter
        };
        let mut out: Vec<&ConvEntry> = self.history_turns.iter().filter(|t| matches_filter(t)).collect();
        for t in &self.live_turns {
            if t.wall_s >= last_hist_wall - 0.01 && matches_filter(t) {
                let dup = self.history_turns.iter().rev().take(8).any(|h| {
                    h.is_nova == t.is_nova && h.text == t.text && (h.wall_s - t.wall_s).abs() < 2.0
                });
                if !dup {
                    out.push(t);
                }
            }
        }
        out
    }

    pub fn active_mute_routes(&self) -> (MuteRoute, MuteRoute) {
        let mumble_on = self
            .mumble_status
            .as_ref()
            .ok()
            .and_then(|v| v["state"].as_str())
            .is_some_and(|s| matches!(s, "connected" | "waiting"));
        let discord_on = self
            .discord_status
            .as_ref()
            .ok()
            .and_then(|v| v["state"].as_str())
            .is_some_and(|s| s == "connected");
        if mumble_on {
            (MuteRoute::MumbleInput, MuteRoute::MumbleOutput)
        } else if discord_on {
            (MuteRoute::DiscordInput, MuteRoute::DiscordOutput)
        } else {
            (MuteRoute::LocalInput, MuteRoute::LocalOutput)
        }
    }
}
