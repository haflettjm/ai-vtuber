//! The brain: two agents sharing one mind.
//!
//! - **Speaker** (fast): one LLM call per turn writes the emotion-tagged script, steered by the
//!   board (goal, plan, notes) the thinker keeps up to date.
//! - **Thinker** (slow, background): after each exchange, and when it goes quiet, reflects on the
//!   conversation, updates the board, saves lasting facts, nudges mood, and may decide to speak.
//!
//! Shared brain: Turso memory (turns, facts) + mood + persona + board (all in `self_state`).
//! Spec: .internal/specs/2026-12-13-thinker-speaker-design.md

use crate::audit::{turn_key, utterance_id, ReviewQueue, SkillCandidate, Status, TurnRecord};
use crate::avatar::{AvatarCmd, AvatarRig, DryRunAvatar};
use crate::computer::{ComputerAction, ComputerBackend, ComputerConfig, DryRunComputer, KillSwitch, Policy};
use crate::embed::Embed;
use crate::events::{
    Bus, Event, CHAT_MESSAGE, ECHO_DROPPED, FINAL_TEXT, GOAL_UPDATE, LLM_ERROR, MIC,
    OPINION_UPDATE, PARTIAL_TEXT, REPLY, SESSION_END, SITUATION_CHANGE, SPEECH_END,
    SPEECH_FILLER, SPEECH_START, THOUGHT, TURN_CANCEL, TYPED_TEXT, USER_TURN, VOICE_DISCARD,
    VOICE_END, VOICE_START,
};
use crate::harness::{ActionRunner, CancelToken, Summarizer};
use crate::llm::{extract_json, Llm, Msg};
use crate::memory::{EpisodeRow, GoalRow, Hit, Memory, OpinionHit, TurnRow};
use crate::operator::{is_backchannel, is_explicit_stop, Operator, OperatorConfig, OperatorState, OverlapAction, TurnAction};
use crate::persona::{load_persona, Mood, MoodChange, MoodConfig, Skills};
use crate::script::{self, plain_text_str, Script, Validation, AUDIO_TAGS, EMOTIONS};
use crate::situation::{probe_system_situation, SituationConfig, SituationSnapshot};
use crate::speaker_id::{SpeakerProfile, SpeakerRegistry, SpeakerTag};
use crate::voice::{TtsEngine, VoiceConfig};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BrainConfig {
    pub enabled: bool,
    pub memory_db: String,
    pub persona_path: String,
    pub skills_dir: String,
    /// Wait this long after your last sentence before replying, in case you keep talking.
    pub turn_gap_ms: u64,
    /// Recent turns of this session sent as chat history.
    pub recent_turns: i64,
    pub k_facts: i64,
    pub k_past_turns: i64,
    /// Memories farther than this (cosine distance) are not relevant enough to include.
    pub max_memory_distance: f64,
    pub max_skills: usize,
    pub min_skill_similarity: f32,
    /// A new fact this close to an old one replaces it instead of adding a duplicate.
    pub fact_merge_distance: f64,
    /// Reasoning effort for the thinker (CLI backends): it runs in the background, so it can be slower.
    pub thinker_effort: String,
    /// May the AI speak on its own after a silence?
    pub proactive: bool,
    /// Silence (no one speaking, nothing being said) before the thinker considers speaking up.
    pub idle_s: f64,
    /// Minimum time between two things said on its own.
    pub proactive_cooldown_s: f64,
    /// Turns between automatic episode summaries.
    pub summarize_every_turns: i64,
}

impl Default for BrainConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            memory_db: "data/memory.db".into(),
            persona_path: "persona/actor.md".into(),
            skills_dir: "skills".into(),
            turn_gap_ms: 600,
            recent_turns: 12,
            k_facts: 6,
            k_past_turns: 4,
            max_memory_distance: 0.5,
            max_skills: 2,
            min_skill_similarity: 0.72,
            fact_merge_distance: 0.08,
            thinker_effort: "medium".into(),
            proactive: true,
            idle_s: 25.0,
            proactive_cooldown_s: 90.0,
            summarize_every_turns: 16,
        }
    }
}

/// One queued intention maintained by the thinker; the brain decides when to act on it.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Intention {
    pub what: String,
    /// "soon", "lull", or "weave"
    pub urgency: String,
}

#[derive(Debug, Clone)]
struct InterruptedSpeech {
    spoken: String,
    remainder: String,
    at: Instant,
}

/// Working memory shared by both agents.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Board {
    /// Session ID that owns this working-memory board; stale boards from prior sessions are ignored.
    pub session: String,
    /// What the AI wants out of this conversation right now.
    pub goal: String,
    pub why: String,
    pub plan: Vec<String>,
    /// Guidance for the speaker's next few turns.
    pub notes: Vec<String>,
    /// Things worth saying when there's a lull.
    pub bring_up: Vec<String>,
    /// Ordered intention queue (popped by dynamic wait / weave decider).
    pub queue: Vec<Intention>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
struct OpinionUpdate {
    topic: String,
    stance: String,
    valence: f64,
    confidence: f64,
    reason: String,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
struct GoalUpdate {
    title: String,
    why: String,
    status: String,
    priority: i64,
    next_step: String,
}

/// What one thinker run returns.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
struct Thought {
    goal: String,
    why: String,
    plan: Vec<String>,
    notes: Vec<String>,
    bring_up: Vec<String>,
    queue: Vec<Intention>,
    facts: Vec<String>,
    mood: MoodChange,
    say_now: String,
    opinions: Vec<OpinionUpdate>,
    goal_updates: Vec<GoalUpdate>,
    actions: Vec<ComputerAction>,
    avatar: Vec<AvatarCmd>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Trigger {
    AfterExchange,
}

enum Input {
    User(String),
    /// Unaddressed side-talk with a comedic opening; Nova chimes in with a brief quip.
    ChimeIn(String),
    /// The thinker decided to say something on its own; this is what about.
    Initiative(String),
}

#[derive(Default)]
struct ThinkState {
    running: bool,
    pending_after_exchange: bool,
}

#[derive(Default)]
struct EchoWindow {
    text: String,
    active: bool,
    ended_at: Option<Instant>,
}

pub struct Brain {
    cfg: BrainConfig,
    mood_cfg: MoodConfig,
    speaker: Arc<dyn Llm>,
    thinker: Arc<dyn Llm>,
    embedder: Arc<dyn Embed>,
    mem: Arc<Memory>,
    skills: Mutex<Skills>,
    session: String,
    bus: Bus,
    /// One reply at a time (user turns and things said on its own).
    speaking: tokio::sync::Mutex<()>,
    think_state: Mutex<ThinkState>,
    /// True until both voice activity and the pending mic turn are resolved.
    mic_busy: tokio::sync::watch::Sender<bool>,
    turn_done: tokio::sync::Notify,
    speaking_audio: Arc<AtomicBool>,
    ducked: Arc<AtomicBool>,
    echo_window: Mutex<EchoWindow>,
    last_activity: Mutex<Instant>,
    last_proactive: Mutex<Option<Instant>>,
    last_filler: Mutex<Option<Instant>>,
    filler_idx: AtomicUsize,
    /// Set after it speaks on its own; cleared when the user says something.
    awaiting_user: AtomicBool,
    exchanges: std::sync::atomic::AtomicU64,
    /// The speaker rings this after a reply; the main loop then starts the thinker.
    think_bell: tokio::sync::Notify,
    resume_on_cancel: AtomicBool,
    interrupted_speech: Mutex<Option<InterruptedSpeech>>,
    mic_muted: AtomicBool,
    last_user_words: AtomicUsize,
    last_user_at: Mutex<Option<Instant>>,
    fast_cadence: AtomicBool,
    kill: KillSwitch,
    cancel: CancelToken,
    think_cancel: CancelToken,
    active_turn: Mutex<Option<CancelToken>>,
    last_nova_spoke: Mutex<Option<Instant>>,
    last_chime_in: Mutex<Option<Instant>>,
    runner: ActionRunner,
    summarizer: Summarizer,
    avatar: AvatarRig,
    voice: Option<(Arc<dyn TtsEngine>, VoiceConfig)>,
    operator: Option<Arc<Operator>>,
    audit: Option<Arc<ReviewQueue>>,
    audit_seq: AtomicU64,
    speaker_registry: Option<Arc<SpeakerRegistry>>,
    input_gate: Option<crate::mute::MuteGate>,
    situation_cfg: SituationConfig,
    situation_mode: Mutex<String>,
    situation: Mutex<SituationSnapshot>,
    last_chat_at: Mutex<Option<Instant>>,
    last_choreo: Mutex<(String, String)>,
}

const FILLERS: [&str; 4] = [
    "Hold up, give me a sec.",
    "Wait, let me think.",
    "Uh, hang on a sec.",
    "Hold on, my brain is buffering.",
];
const TIMEOUT_RECOVERY: &str = "Brain lagged out for a second. Say that again?";
const PENDING_ASR_CAP: Duration = Duration::from_secs(2);
const ECHO_TAIL: Duration = Duration::from_secs(3);

fn norm_words(s: &str) -> Vec<String> {
    plain_text_str(s)
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'').to_lowercase())
        .filter(|w| !w.is_empty())
        .collect()
}

/// Fraction of `heard` words appearing in order inside `spoken` (LCS / heard.len()).
pub fn echo_overlap(heard: &str, spoken: &str) -> f64 {
    let h = norm_words(heard);
    let s = norm_words(spoken);
    if h.is_empty() || s.is_empty() {
        return 0.0;
    }
    let mut dp = vec![0usize; s.len() + 1];
    for hw in &h {
        let mut prev = 0;
        for (j, sw) in s.iter().enumerate() {
            let cur = dp[j + 1];
            dp[j + 1] = if hw == sw { prev + 1 } else { cur.max(dp[j]) };
            prev = cur;
        }
    }
    dp[s.len()] as f64 / h.len() as f64
}

fn check_self_echo(heard: &str, spoken: &str) -> Option<f64> {
    if norm_words(heard).len() < 3 {
        return None;
    }
    let overlap = echo_overlap(heard, spoken);
    (overlap > 0.60).then_some(overlap)
}

fn is_barge_in(text: &str) -> bool {
    let words: Vec<String> = text
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '\'').to_lowercase())
        .filter(|w| !w.is_empty())
        .collect();
    if words.is_empty() {
        return false;
    }
    if words.len() >= 2 {
        return true;
    }
    matches!(words[0].as_str(), "wait" | "stop" | "no")
}

fn wall() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn ms(t: Instant) -> f64 {
    (t.elapsed().as_secs_f64() * 10_000.0).round() / 10.0
}

fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

impl Brain {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        cfg: BrainConfig,
        mood_cfg: MoodConfig,
        speaker: Arc<dyn Llm>,
        thinker: Arc<dyn Llm>,
        embedder: Arc<dyn Embed>,
        mem: Arc<Memory>,
        session: String,
        bus: Bus,
    ) -> Arc<Self> {
        let skills = Mutex::new(Skills::new(PathBuf::from(&cfg.skills_dir)));
        let kill = KillSwitch::new();
        let cancel = CancelToken::new();
        let runner = ActionRunner::new(
            mem.clone(),
            Policy::new(ComputerConfig::default()),
            kill.clone(),
            Arc::new(DryRunComputer::new()),
            bus.clone(),
            session.clone(),
        );
        let summarizer = Summarizer::new(
            mem.clone(),
            thinker.clone(),
            embedder.clone(),
            bus.clone(),
            session.clone(),
            cfg.summarize_every_turns,
        );
        let avatar = AvatarRig::new(Arc::new(DryRunAvatar::new()), kill.clone(), bus.clone());
        Arc::new(Self {
            cfg,
            mood_cfg,
            speaker,
            thinker,
            embedder,
            mem,
            skills,
            session,
            bus,
            speaking: tokio::sync::Mutex::new(()),
            think_state: Mutex::new(ThinkState::default()),
            mic_busy: tokio::sync::watch::channel(false).0,
            turn_done: tokio::sync::Notify::new(),
            speaking_audio: Arc::new(AtomicBool::new(false)),
            ducked: Arc::new(AtomicBool::new(false)),
            echo_window: Mutex::new(EchoWindow::default()),
            last_activity: Mutex::new(Instant::now()),
            last_proactive: Mutex::new(None),
            last_filler: Mutex::new(None),
            filler_idx: AtomicUsize::new(0),
            awaiting_user: AtomicBool::new(false),
            exchanges: Default::default(),
            think_bell: tokio::sync::Notify::new(),
            resume_on_cancel: AtomicBool::new(false),
            interrupted_speech: Mutex::new(None),
            mic_muted: AtomicBool::new(false),
            last_user_words: AtomicUsize::new(0),
            last_user_at: Mutex::new(None),
            fast_cadence: AtomicBool::new(false),
            kill,
            cancel,
            think_cancel: CancelToken::new(),
            active_turn: Mutex::new(None),
            last_nova_spoke: Mutex::new(None),
            last_chime_in: Mutex::new(None),
            last_choreo: Mutex::new((String::new(), String::new())),
            runner,
            summarizer,
            avatar,
            voice: None,
            operator: None,
            audit: None,
            audit_seq: AtomicU64::new(0),
            speaker_registry: None,
            input_gate: None,
            situation_cfg: SituationConfig::default(),
            situation_mode: Mutex::new("auto".into()),
            situation: Mutex::new(SituationSnapshot::default()),
            last_chat_at: Mutex::new(None),
        })
    }

    pub fn with_computer(
        mut self: Arc<Self>,
        cfg: ComputerConfig,
        kill: KillSwitch,
        backend: Arc<dyn ComputerBackend>,
    ) -> Arc<Self> {
        if let Some(b) = Arc::get_mut(&mut self) {
            b.kill = kill.clone();
            b.runner = ActionRunner::new(b.mem.clone(), Policy::new(cfg), kill, backend, b.bus.clone(), b.session.clone());
        }
        self
    }

    pub fn with_avatar(mut self: Arc<Self>, rig: AvatarRig) -> Arc<Self> {
        if let Some(b) = Arc::get_mut(&mut self) {
            b.avatar = rig;
        }
        self
    }

    pub fn avatar_rig(&self) -> &AvatarRig {
        &self.avatar
    }

    pub fn with_voice(mut self: Arc<Self>, voice: Arc<dyn TtsEngine>, cfg: VoiceConfig) -> Arc<Self> {
        if let Some(b) = Arc::get_mut(&mut self) {
            voice.set_duck_flag(b.ducked.clone());
            b.voice = Some((voice, cfg));
        }
        self
    }

    pub fn with_operator(mut self: Arc<Self>, cfg: OperatorConfig) -> Arc<Self> {
        if let Some(b) = Arc::get_mut(&mut self) {
            b.operator = cfg.enabled.then(|| Arc::new(Operator::from_config(cfg)));
        }
        self
    }

    pub fn with_audit(mut self: Arc<Self>, queue: Arc<ReviewQueue>) -> Arc<Self> {
        if let Some(b) = Arc::get_mut(&mut self) {
            b.audit = Some(queue);
        }
        self
    }

    pub fn with_speaker_registry(mut self: Arc<Self>, reg: Arc<SpeakerRegistry>) -> Arc<Self> {
        if let Some(b) = Arc::get_mut(&mut self) {
            b.speaker_registry = Some(reg);
        }
        self
    }

    pub fn with_input_gate(mut self: Arc<Self>, gate: crate::mute::MuteGate) -> Arc<Self> {
        if let Some(b) = Arc::get_mut(&mut self) { b.input_gate = Some(gate); }
        self
    }

    pub fn with_situation(mut self: Arc<Self>, cfg: SituationConfig) -> Arc<Self> {
        if let Some(b) = Arc::get_mut(&mut self) {
            *b.situation_mode.lock().unwrap() = cfg.mode.clone();
            b.situation_cfg = cfg;
        }
        self
    }

    pub fn speaker_registry(&self) -> Option<Arc<SpeakerRegistry>> {
        self.speaker_registry.clone()
    }

    pub fn current_situation(&self) -> SituationSnapshot {
        self.situation.lock().unwrap().clone()
    }

    pub fn set_situation_mode(&self, mode: &str) -> SituationSnapshot {
        let norm = match mode.trim().to_ascii_lowercase().as_str() {
            "direct" | "direct_chat" => "direct",
            "voice_call" => "voice_call",
            "video_call" => "video_call",
            "livestream" => "livestream",
            _ => "auto",
        };
        *self.situation_mode.lock().unwrap() = norm.to_string();
        let cur = self.current_situation();
        let recent_chat = self
            .last_chat_at
            .lock()
            .unwrap()
            .is_some_and(|t| t.elapsed() < Duration::from_secs(120));
        let snap = crate::situation::resolve_situation(norm, cur.apps, cur.camera_active, false, recent_chat);
        *self.situation.lock().unwrap() = snap.clone();
        self.bus.publish(Event::new(SITUATION_CHANGE, json!(snap)));
        snap
    }

    pub async fn enroll_last_speaker(&self, name: &str, role: &str) -> Result<SpeakerProfile> {
        let reg = self
            .speaker_registry
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("speaker registry not active"))?;
        let prof = reg.enroll_last(name, role)?;
        self.mem.upsert_speaker(&prof).await?;
        Ok(prof)
    }

    fn owner_name(&self) -> String {
        self.speaker_registry
            .as_ref()
            .map(|r| r.config().owner_name.clone())
            .unwrap_or_else(|| "Host".into())
    }

    fn default_mic_speaker(&self) -> SpeakerTag {
        if self.speaker_registry.as_ref().is_some_and(|r| r.config().untrusted_mic) {
            SpeakerTag::guest_mic()
        } else {
            SpeakerTag::owner_mic(&self.owner_name(), None)
        }
    }

    pub fn audit_queue(&self) -> Option<Arc<ReviewQueue>> {
        self.audit.clone()
    }

    pub fn kill_switch(&self) -> KillSwitch {
        self.kill.clone()
    }

    pub fn policy(&self) -> Policy {
        self.runner.policy.clone()
    }

    fn next_turn_key(&self) -> String {
        let seq = self.audit_seq.fetch_add(1, Ordering::Relaxed) + 1;
        turn_key(&self.session, seq)
    }

    fn spawn_audit_drop(&self, source: &str, uids: Vec<u64>, text: &str, reason: &str) {
        let Some(q) = self.audit.clone() else { return };
        let key = self.next_turn_key();
        let session = self.session.clone();
        let source = source.to_string();
        let text = text.to_string();
        let reason = reason.to_string();
        let u_ids: Vec<String> = uids.into_iter().map(|u| utterance_id(&session, u)).collect();
        tokio::spawn(async move {
            let now = wall();
            let rec = TurnRecord {
                turn_key: key.clone(),
                session,
                source,
                trusted: true,
                utterance_ids: u_ids,
                raw_input: text.clone(),
                assembled_text: text,
                status: Status::Draft,
                reason: reason.clone(),
                ..Default::default()
            };
            if q.store().record_turn(&rec, now).await.is_ok() {
                let _ = q.store().set_status(&key, Status::Dropped, &reason, now).await;
            }
        });
    }

    async fn audit_mark_played(&self, key: Option<&str>, spoken_text: &str, interrupted: bool) {
        let (Some(q), Some(key)) = (&self.audit, key) else { return };
        let now = wall();
        if let Ok(Some(mut rec)) = q.store().get_turn(key).await {
            rec.played_text = Some(spoken_text.to_string());
            let _ = q.store().record_turn(&rec, now).await;
        }
        let (to, why) = if interrupted {
            (Status::Interrupted, "interrupted")
        } else {
            (Status::Played, "played")
        };
        let _ = q.store().set_status(key, to, why, now).await;
    }

    pub fn cancel_token(&self) -> CancelToken {
        self.cancel.clone()
    }

    pub fn cancel_active_turn(&self, reason: &str) {
        self.ducked.store(false, Ordering::Relaxed);
        if let Some(tok) = self.active_turn.lock().unwrap().as_ref() {
            tok.cancel();
        }
        self.cancel.cancel();
        self.bus.publish(Event::new(TURN_CANCEL, json!({ "reason": reason, "from_brain": true })));
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let rig = self.avatar.clone();
            handle.spawn(async move {
                let _ = rig.stop_cancelled().await;
            });
        }
    }

    fn touch(&self) {
        *self.last_activity.lock().unwrap() = Instant::now();
    }

    fn is_turn_active(&self) -> bool {
        self.speaking_audio.load(Ordering::Relaxed) || self.active_turn.lock().unwrap().is_some()
    }

    fn set_active_turn(&self, tok: &CancelToken) {
        *self.active_turn.lock().unwrap() = Some(tok.clone());
    }

    fn clear_active_turn(&self, tok: &CancelToken) {
        if let Some(gate) = &self.input_gate { gate.unregister_turn(tok); }
        let mut g = self.active_turn.lock().unwrap();
        if g.as_ref().is_some_and(|cur| cur.ptr_eq(tok)) {
            *g = None;
            self.turn_done.notify_one();
        }
    }

    // A reply can finish generating seconds after we decided it was our turn.
    // Keep it silent through VAD and ASR, including filler and timeout recovery.
    async fn wait_for_floor(&self, cancel: &CancelToken) -> bool {
        let mut busy = self.mic_busy.subscribe();
        tokio::select! {
            biased;
            _ = cancel.cancelled() => false,
            result = busy.wait_for(|busy| !*busy) => result.is_ok(),
        }
    }

    fn next_filler(&self) -> &'static str {
        let i = self.filler_idx.fetch_add(1, Ordering::Relaxed);
        FILLERS[i % FILLERS.len()]
    }

    fn current_echo_text(&self) -> Option<String> {
        let g = self.echo_window.lock().unwrap();
        if g.text.is_empty() {
            return None;
        }
        if g.active || g.ended_at.is_some_and(|t| t.elapsed() < ECHO_TAIL) {
            return Some(g.text.clone());
        }
        None
    }

    /// Runs until SESSION_END. Pass a receiver subscribed before the session starts.
    pub async fn run(self: Arc<Self>, mut rx: broadcast::Receiver<Event>) {
        enum OpOutcome {
            Turn { seq: u64, action: TurnAction },
            Overlap { seq: u64, text: String, is_final: bool, action: OverlapAction },
        }

        let mut trips = self.kill.trips();
        let gap = Duration::from_millis(self.cfg.turn_gap_ms);
        let mut parts: Vec<String> = vec![];
        // Typed input must survive input-mute changes even if it was queued
        // behind mic text or an active turn.
        let mut typed_parts: Vec<String> = vec![];
        let mut turn_uids: Vec<u64> = vec![];
        let mut turn_source: &'static str = "mic";
        let mut turn_speaker: SpeakerTag = self.default_mic_speaker();
        let mut turn_chime_in = false;
        let mut deadline: Option<tokio::time::Instant> = None;
        let mut speaking = false;
        let mut pending_asr: HashMap<u64, Instant> = HashMap::new();
        let mut tick = tokio::time::interval(Duration::from_millis(100));
        let (op_tx, mut op_rx) = tokio::sync::mpsc::unbounded_channel::<OpOutcome>();
        let mut op_seq: u64 = 0;
        let mut gate_rx = self.input_gate.as_ref().map(|g| g.subscribe());
        let mut gate_generation = self.input_gate.as_ref().map(|g| g.snapshot().generation);
        if let Some(gate) = &self.input_gate { self.mic_muted.store(gate.snapshot().muted, Ordering::Relaxed); }
        let mut recent_exchange: VecDeque<String> = VecDeque::with_capacity(3);
        let push_recent = |q: &mut VecDeque<String>, line: String| {
            if q.len() == 3 {
                q.pop_front();
            }
            q.push_back(line);
        };

        let sit_stop = CancelToken::new();
        let sit_task = {
            let b = self.clone();
            let stop = sit_stop.clone();
            let poll_s = self.situation_cfg.poll_interval_s.max(1.0);
            tokio::spawn(async move {
                loop {
                    let mode = b.situation_mode.lock().unwrap().clone();
                    let recent_chat = b
                        .last_chat_at
                        .lock()
                        .unwrap()
                        .is_some_and(|t| t.elapsed() < Duration::from_secs(120));
                    let snap = probe_system_situation(&mode, recent_chat).await;
                    let changed = {
                        let mut cur = b.situation.lock().unwrap();
                        if *cur != snap {
                            *cur = snap.clone();
                            true
                        } else {
                            false
                        }
                    };
                    if changed {
                        b.bus.publish(Event::new(SITUATION_CHANGE, json!(snap)));
                    }
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs_f64(poll_s)) => {}
                        _ = stop.cancelled() => break,
                    }
                }
            })
        };

        loop {
            if let Some(gate) = &self.input_gate {
                let current = gate.snapshot();
                if gate_generation != Some(current.generation) {
                    gate_generation = Some(current.generation);
                    // Keep typed_parts authoritative until dispatch: the gate can
                    // change again while a typed turn is waiting behind playback.
                    parts = typed_parts.clone();
                    turn_uids.clear();
                    deadline = if parts.is_empty() { None } else { Some(tokio::time::Instant::now()) };
                    speaking = false;
                    pending_asr.clear();
                    turn_chime_in = false;
                    turn_source = if parts.is_empty() { "mic" } else { "typed" };
                    if !parts.is_empty() { turn_speaker = SpeakerTag::owner_typed(&self.owner_name()); }
                    self.ducked.store(false, Ordering::Relaxed);
                    op_seq = op_seq.wrapping_add(1);
                }
                self.mic_muted.store(current.muted, Ordering::Relaxed);
            }
            pending_asr.retain(|_, t| t.elapsed() < PENDING_ASR_CAP);
            let listening = speaking || !pending_asr.is_empty();
            let busy = listening || (turn_source == "mic" && !parts.is_empty());
            self.mic_busy.send_if_modified(|old| {
                let changed = *old != busy;
                *old = busy;
                changed
            });
            // Keep pending input here instead of queuing tasks behind the speaker
            // mutex. Only supersede an unspoken draft once the mic turn qualifies.
            let active = self.active_turn.lock().unwrap().clone();
            let ready = deadline.filter(|_| {
                !listening && !parts.is_empty() && active.as_ref().is_none_or(|tok| {
                    turn_source == "mic" && !tok.is_cancelled() && !self.speaking_audio.load(Ordering::Relaxed)
                })
            });
            let ev = tokio::select! {
                _ = async {
                    match gate_rx.as_mut() {
                        Some(rx) => { let _ = rx.changed().await; },
                        None => std::future::pending().await,
                    }
                } => { continue; }
                _ = trips.changed() => {
                    // Motion can remain latched even when no speech is active.
                    self.cancel_active_turn("kill switch");
                    continue;
                }
                r = rx.recv() => r,
                _ = self.turn_done.notified(), if active.is_some() => continue,
                Some(op_res) = op_rx.recv() => {
                    match op_res {
                        OpOutcome::Turn { seq, action } if seq == op_seq && !parts.is_empty() => {
                            match action {
                                TurnAction::Ignore(_) => {
                                    let ignored = parts.join(" ");
                                    if !ignored.trim().is_empty() {
                                        push_recent(&mut recent_exchange, format!("Ambient: {ignored}"));
                                    }
                                    parts.clear();
                                    typed_parts.clear();
                                    turn_uids.clear();
                                    turn_chime_in = false;
                                    deadline = None;
                                }
                                TurnAction::ChimeIn => {
                                    let cooldown_s = self
                                        .operator
                                        .as_ref()
                                        .map(|o| o.config().chime_in_cooldown_s)
                                        .unwrap_or(25.0);
                                    let cooled = self
                                        .last_chime_in
                                        .lock()
                                        .unwrap()
                                        .is_none_or(|t| t.elapsed().as_secs_f64() >= cooldown_s);
                                    if cooled {
                                        turn_chime_in = true;
                                        let floor = tokio::time::Instant::now();
                                        deadline = Some(deadline.map_or(floor, |d| d.min(floor)));
                                    } else {
                                        let ignored = parts.join(" ");
                                        if !ignored.trim().is_empty() {
                                            push_recent(&mut recent_exchange, format!("Ambient: {ignored}"));
                                        }
                                        parts.clear();
                                        typed_parts.clear();
                                        turn_uids.clear();
                                        turn_chime_in = false;
                                        deadline = None;
                                    }
                                }
                                TurnAction::ReplyNow => {
                                    turn_chime_in = false;
                                    // Allow a new VAD start to catch up after a short pause.
                                    // Measure from the transcript so operator time counts too.
                                    deadline = deadline.map(|d| d - gap + gap.min(Duration::from_millis(220)));
                                }
                                TurnAction::WaitMore(extra_ms) => {
                                    deadline = Some(tokio::time::Instant::now() + gap + Duration::from_millis(extra_ms));
                                }
                                TurnAction::DefaultGap => {}
                            }
                        }
                        OpOutcome::Overlap { seq, text, is_final, action } if seq == op_seq && self.is_turn_active() => {
                            let (cancel, resume) = match action {
                                OverlapAction::CancelAndYield => (true, false),
                                OverlapAction::InterjectAndResume => (true, true),
                                OverlapAction::UnduckAndContinue => (false, false),
                                OverlapAction::FallbackLexical => (is_barge_in(&text), false),
                            };
                            self.ducked.store(false, Ordering::Relaxed);
                            if cancel {
                                self.resume_on_cancel.store(resume, Ordering::Relaxed);
                                if !resume {
                                    *self.interrupted_speech.lock().unwrap() = None;
                                }
                                self.cancel_active_turn(if resume { "interject_resume" } else { "barge_in" });
                                if is_final {
                                    parts.push(text);
                                    deadline = Some(tokio::time::Instant::now() + gap);
                                    self.touch();
                                }
                            }
                        }
                        _ => {}
                    }
                    continue;
                }
                _ = async { tokio::time::sleep_until(ready.unwrap()).await }, if ready.is_some() => {
                    if turn_source == "mic" && self.input_gate.as_ref().is_some_and(|g| {
                        let current = g.snapshot(); current.muted || Some(current.generation) != gate_generation
                    }) { continue; }
                    if active.is_some() {
                        self.cancel_active_turn("superseded");
                        continue;
                    }
                    deadline = None;
                    let (turn, uids, src, spk) = if !typed_parts.is_empty() {
                        // Typed input is authoritative and must never inherit a stale
                        // microphone fragment or its mute generation.
                        parts.clear();
                        turn_uids.clear();
                        (std::mem::take(&mut typed_parts), Vec::new(), "typed", SpeakerTag::owner_typed(&self.owner_name()))
                    } else {
                        (std::mem::take(&mut parts), std::mem::take(&mut turn_uids), turn_source,
                         std::mem::replace(&mut turn_speaker, self.default_mic_speaker()))
                    };
                    let chime = turn_chime_in;
                    turn_source = "mic";
                    turn_chime_in = false;
                    if chime {
                        *self.last_chime_in.lock().unwrap() = Some(Instant::now());
                    }
                    let tok = CancelToken::new();
                    if src == "mic" {
                        if let (Some(gate), Some(generation)) = (&self.input_gate, gate_generation) {
                            if !gate.register_turn(generation, &tok) { continue; }
                        }
                    }
                    self.set_active_turn(&tok);
                    let b = self.clone();
                    let generation = gate_generation;
                    tokio::spawn(async move {
                        if src == "mic" && b.input_gate.as_ref().is_some_and(|g| generation.is_none_or(|n| !g.permits(n))) {
                            b.clear_active_turn(&tok);
                            return;
                        }
                        b.clone().turn(turn, uids, src, spk, chime, tok.clone(), generation).await;
                        b.clear_active_turn(&tok);
                    });
                    continue;
                }
                _ = self.think_bell.notified() => {
                    tokio::spawn(self.clone().think(Trigger::AfterExchange));
                    continue;
                }
                _ = tick.tick() => {
                    if parts.is_empty() && pending_asr.is_empty() {
                        if let Some(intent) = self.pop_due_initiative().await {
                            let tok = CancelToken::new();
                            self.set_active_turn(&tok);
                            let b = self.clone();
                            let meta = AuditMeta {
                                key: b.next_turn_key(),
                                source: "proactive",
                                uids: vec![],
                                speaker: SpeakerTag::owner_mic(&b.owner_name(), None),
                            };
                            tokio::spawn(async move {
                                if let Err(e) = b.clone().speak(Input::Initiative(intent), meta, tok.clone()).await {
                                    b.error("speaker", &e);
                                }
                                b.clear_active_turn(&tok);
                            });
                        }
                    }
                    continue;
                }
            };
            let e = match ev {
                Ok(e) => e,
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    speaking = false;
                    self.ducked.store(false, Ordering::Relaxed);
                    pending_asr.clear();
                    continue;
                }
                Err(_) => break,
            };
            if let Some(gate) = &self.input_gate {
                if matches!(e.kind.as_str(), VOICE_START | VOICE_END | VOICE_DISCARD | PARTIAL_TEXT | FINAL_TEXT | MIC) {
                    let state = gate.snapshot();
                    let generation = e.data.get("mute_generation").and_then(|v| v.as_u64());
                    if generation != Some(state.generation)
                        || (state.muted && matches!(e.kind.as_str(), VOICE_START | VOICE_END | PARTIAL_TEXT | FINAL_TEXT)) {
                        continue;
                    }
                }
            }
            match e.kind.as_str() {
                VOICE_START => {
                    speaking = true;
                    if self.speaking_audio.load(Ordering::Relaxed) {
                        self.ducked.store(true, Ordering::Relaxed);
                    }
                    if let Some(uid) = e.uid() {
                        pending_asr.insert(uid, Instant::now());
                    }
                    self.touch();
                }
                VOICE_END => {
                    speaking = false;
                    self.ducked.store(false, Ordering::Relaxed);
                    if let Some(uid) = e.uid() {
                        pending_asr.insert(uid, Instant::now());
                    }
                    self.touch();
                    // Its text arrives ~0.2 s later: restart the wait so it joins this turn.
                    if !parts.is_empty() {
                        deadline = Some(tokio::time::Instant::now() + gap);
                    }
                }
                VOICE_DISCARD => {
                    speaking = false;
                    self.ducked.store(false, Ordering::Relaxed);
                    if let Some(uid) = e.uid() {
                        pending_asr.remove(&uid);
                        let why = e.data["reason"].as_str().unwrap_or("vad_discard");
                        self.spawn_audit_drop("mic", vec![uid], "", why);
                    }
                    self.touch();
                    if !parts.is_empty() {
                        deadline = Some(tokio::time::Instant::now() + gap);
                    }
                }
                MIC => {
                    let muted = e.data["muted"].as_bool() == Some(true);
                    self.mic_muted.store(muted, Ordering::Relaxed);
                    if muted && !parts.is_empty() && turn_source == "mic" {
                        let dropped = std::mem::take(&mut parts).join(" ");
                        typed_parts.clear();
                        let uids = std::mem::take(&mut turn_uids);
                        deadline = None;
                        self.spawn_audit_drop(turn_source, uids, &dropped, "muted");
                    }
                }
                PARTIAL_TEXT => {
                    if let Some(spoken) = self.current_echo_text() {
                        if let Some(overlap) = check_self_echo(e.text(), &spoken) {
                            self.ducked.store(false, Ordering::Relaxed);
                            self.bus.publish(Event::new(
                                ECHO_DROPPED,
                                json!({ "text": e.text(), "overlap": round3(overlap), "stage": "partial" }),
                            ));
                            continue;
                        }
                    }
                    if self.speaking_audio.load(Ordering::Relaxed) {
                        let text = e.text().to_string();
                        if let Some(op) = &self.operator {
                            op_seq += 1;
                            let seq = op_seq;
                            let cur_sit = self.current_situation();
                            let speaker = e.data.get("speaker")
                                .and_then(|v| serde_json::from_value::<SpeakerTag>(v.clone()).ok())
                                .unwrap_or_else(|| self.default_mic_speaker());
                            let st = OperatorState {
                                nova_currently_speaking: true,
                                nova_current_line: self.current_echo_text().unwrap_or_default(),
                                recent_exchange: recent_exchange.iter().cloned().collect(),
                                user_utterance: text.clone(),
                                seconds_since_nova_spoke: self.seconds_since_nova_spoke(),
                                situation: cur_sit.kind.as_str().to_string(),
                                speaker_name: speaker.name,
                                speaker_role: speaker.role,
                                channel: "mic".into(),
                            };
                            let (op, bus, tx) = (op.clone(), self.bus.clone(), op_tx.clone());
                            tokio::spawn(async move {
                                let dec = op.evaluate(&st, &bus).await;
                                let _ = tx.send(OpOutcome::Overlap { seq, text, is_final: false, action: dec.overlap_action });
                            });
                        } else if is_barge_in(&text) {
                            self.cancel_active_turn("barge_in");
                        }
                    }
                }
                FINAL_TEXT => {
                    let uid = e.uid();
                    if let Some(u) = uid {
                        pending_asr.remove(&u);
                    }
                    let text = e.text().to_string();
                    if let Some(spoken) = self.current_echo_text() {
                        if let Some(overlap) = check_self_echo(&text, &spoken) {
                            self.ducked.store(false, Ordering::Relaxed);
                            self.spawn_audit_drop("mic", uid.into_iter().collect(), &text, "echo_dropped");
                            self.bus.publish(Event::new(
                                ECHO_DROPPED,
                                json!({ "text": text, "overlap": round3(overlap), "stage": "final" }),
                            ));
                            continue;
                        }
                    }
                    let tag: SpeakerTag = if self.speaker_registry.as_ref().is_some_and(|r| r.config().untrusted_mic) {
                        if e.data.get("speaker").and_then(|s| s.get("channel")).and_then(|v| v.as_str()) == Some("mumble") {
                            SpeakerTag::mumble_guest()
                        } else if e.data.get("speaker").and_then(|s| s.get("channel")).and_then(|v| v.as_str()) == Some("discord") {
                            SpeakerTag::discord_guest()
                        } else {
                            SpeakerTag::guest_mic()
                        }
                    } else { e
                        .data
                        .get("speaker")
                        .and_then(|v| serde_json::from_value(v.clone()).ok())
                        .unwrap_or_else(|| self.default_mic_speaker()) };
                    // A short acknowledgment in a group call should not replace a
                    // still-generating answer. Explicit stop requests remain effective.
                    let unspoken_call_turn = matches!(tag.channel.as_str(), "mumble" | "discord")
                        && !self.speaking_audio.load(Ordering::Relaxed)
                        && self.active_turn.lock().unwrap().as_ref().is_some_and(|t| !t.is_cancelled());
                    if unspoken_call_turn && is_backchannel(&text) { continue; }
                    if unspoken_call_turn && is_explicit_stop(&text) {
                        self.cancel_active_turn("barge_in");
                        continue;
                    }
                    if let Some(prof) = e
                        .data
                        .get("auto_enrolled")
                        .and_then(|v| serde_json::from_value::<SpeakerProfile>(v.clone()).ok())
                        .filter(|_| !self.speaker_registry.as_ref().is_some_and(|r| r.config().untrusted_mic))
                    {
                        let mem = self.mem.clone();
                        tokio::spawn(async move {
                            let _ = mem.upsert_speaker(&prof).await;
                        });
                    }
                    if self.speaking_audio.load(Ordering::Relaxed) {
                        if let Some(op) = &self.operator {
                            op_seq += 1;
                            let seq = op_seq;
                            let cur_sit = self.current_situation();
                            let st = OperatorState {
                                nova_currently_speaking: true,
                                nova_current_line: self.current_echo_text().unwrap_or_default(),
                                recent_exchange: recent_exchange.iter().cloned().collect(),
                                user_utterance: text.clone(),
                                seconds_since_nova_spoke: self.seconds_since_nova_spoke(),
                                situation: cur_sit.kind.as_str().to_string(),
                                speaker_name: tag.name.clone(),
                                speaker_role: tag.role.clone(),
                                channel: tag.channel.clone(),
                            };
                            let (op, bus, tx) = (op.clone(), self.bus.clone(), op_tx.clone());
                            tokio::spawn(async move {
                                let dec = op.evaluate(&st, &bus).await;
                                let _ = tx.send(OpOutcome::Overlap { seq, text, is_final: true, action: dec.overlap_action });
                            });
                        } else if is_barge_in(&text) {
                            self.cancel_active_turn("barge_in");
                            if let Some(u) = uid {
                                turn_uids.push(u);
                            }
                            turn_source = "mic";
                            parts.push(text);
                            deadline = Some(tokio::time::Instant::now() + gap);
                            self.touch();
                        }
                        continue;
                    }
                    if let Some(u) = uid {
                        turn_uids.push(u);
                    }
                    turn_source = "mic";
                    turn_speaker = tag.clone();
                    parts.push(text);
                    self.think_cancel.cancel();
                    deadline = Some(tokio::time::Instant::now() + gap);
                    self.touch();
                    if let Some(op) = &self.operator {
                        op_seq += 1;
                        let seq = op_seq;
                        let cur_sit = self.current_situation();
                        let st = OperatorState {
                            nova_currently_speaking: false,
                            nova_current_line: String::new(),
                            recent_exchange: recent_exchange.iter().cloned().collect(),
                            user_utterance: parts.join(" "),
                            seconds_since_nova_spoke: self.seconds_since_nova_spoke(),
                            situation: cur_sit.kind.as_str().to_string(),
                            speaker_name: tag.name,
                            speaker_role: tag.role,
                            channel: tag.channel,
                        };
                        let (op, bus, tx) = (op.clone(), self.bus.clone(), op_tx.clone());
                        tokio::spawn(async move {
                            let dec = op.evaluate(&st, &bus).await;
                            let _ = tx.send(OpOutcome::Turn { seq, action: dec.turn_action });
                        });
                    }
                }
                TYPED_TEXT => {
                    self.resume_on_cancel.store(false, Ordering::Relaxed);
                    *self.interrupted_speech.lock().unwrap() = None;
                    if self.speaking_audio.load(Ordering::Relaxed) {
                        self.cancel_active_turn("barge_in");
                    }
                    op_seq += 1;
                    turn_source = "typed";
                    turn_speaker = SpeakerTag::owner_typed(&self.owner_name());
                    turn_chime_in = false;
                    let text = e.text().to_string();
                    typed_parts.push(text.clone());
                    parts.push(text);
                    deadline = Some(tokio::time::Instant::now());
                    self.touch();
                }
                CHAT_MESSAGE => {
                    let chat_text = e.text().trim().to_string();
                    if chat_text.is_empty() || listening || self.is_turn_active() || !parts.is_empty() {
                        continue;
                    }
                    let cooled = self
                        .last_chat_at
                        .lock()
                        .unwrap()
                        .is_none_or(|t| t.elapsed().as_secs_f64() >= self.situation_cfg.chat_cooldown_s);
                    if !cooled {
                        continue;
                    }
                    let author = e.data["author"].as_str().unwrap_or("viewer");
                    let platform = e.data["platform"].as_str().unwrap_or("chat");
                    let chat_tag = SpeakerTag::chat_viewer(author, platform);
                    *self.last_chat_at.lock().unwrap() = Some(Instant::now());

                    let chime = if let Some(op) = &self.operator {
                        let cur_sit = self.current_situation();
                        let st = OperatorState {
                            nova_currently_speaking: false,
                            nova_current_line: String::new(),
                            recent_exchange: recent_exchange.iter().cloned().collect(),
                            user_utterance: chat_text.clone(),
                            seconds_since_nova_spoke: self.seconds_since_nova_spoke(),
                            situation: cur_sit.kind.as_str().to_string(),
                            speaker_name: chat_tag.name.clone(),
                            speaker_role: chat_tag.role.clone(),
                            channel: chat_tag.channel.clone(),
                        };
                        let dec = op.evaluate(&st, &self.bus).await;
                        match dec.turn_action {
                            TurnAction::Ignore(_) => continue,
                            TurnAction::ChimeIn => true,
                            _ => false,
                        }
                    } else {
                        false
                    };
                    let tok = CancelToken::new();
                    self.set_active_turn(&tok);
                    let b = self.clone();
                    tokio::spawn(async move {
                        b.clone().turn(vec![chat_text], vec![], "stream_chat", chat_tag, chime, tok.clone(), None).await;
                        b.clear_active_turn(&tok);
                    });
                }
                USER_TURN => {
                    push_recent(&mut recent_exchange, format!("Them: {}", e.text()));
                }
                REPLY => {
                    push_recent(&mut recent_exchange, format!("Nova: {}", e.text()));
                }
                TURN_CANCEL => {
                    self.ducked.store(false, Ordering::Relaxed);
                    if e.data.get("from_brain").and_then(|v| v.as_bool()) != Some(true) {
                        self.resume_on_cancel.store(false, Ordering::Relaxed);
                        *self.interrupted_speech.lock().unwrap() = None;
                        let _ = self.avatar.emergency_stop().await;
                    }
                }
                SESSION_END => {
                    if let Some(token) = self.active_turn.lock().unwrap().as_ref() { token.cancel(); }
                    let _ = self.avatar.emergency_stop().await;
                    self.think_cancel.cancel();
                    sit_stop.cancel();
                    break;
                }
                _ => {}
            }
        }
        sit_task.abort();
        let _ = tokio::time::timeout(Duration::from_secs(3), self.summarizer.maybe_summarize(true)).await;
    }

    async fn pop_due_initiative(&self) -> Option<String> {
        if self.mic_muted.load(Ordering::Relaxed)
            || *self.mic_busy.borrow()
            || self.is_turn_active()
            || self.think_state.lock().unwrap().running
        {
            return None;
        }
        // Priority 0: resume interrupted speech if user laughed or paused without taking the floor.
        {
            let resume_wait = (self.cfg.idle_s * 0.25).clamp(0.15, 2.8);
            let mut slot = self.interrupted_speech.lock().unwrap();
            if let Some(ir) = slot.as_ref() {
                let elapsed = ir.at.elapsed().as_secs_f64();
                if elapsed >= resume_wait && elapsed < 45.0 {
                    let ir = slot.take().unwrap();
                    self.touch();
                    return Some(format!(
                        "Finish the rest of what you were just saying before that brief interruption: \"{}\"",
                        ir.remainder
                    ));
                }
            }
        }
        if !self.cfg.proactive
            || self.awaiting_user.load(Ordering::Relaxed)
            || self.exchanges.load(Ordering::Relaxed) == 0
        {
            return None;
        }
        let cooled = self
            .last_proactive
            .lock()
            .unwrap()
            .is_none_or(|t| t.elapsed().as_secs_f64() >= self.cfg.proactive_cooldown_s);
        if !cooled {
            return None;
        }
        let mut board = self.board().await;
        let idx = board.queue.iter().position(|q| q.urgency != "weave")?;
        let mood = self.mood().await.ok()?;
        let wait_s = dynamic_wait_s(
            self.cfg.idle_s,
            &board.queue[idx].urgency,
            self.fast_cadence.load(Ordering::Relaxed),
            self.last_user_words.load(Ordering::Relaxed),
            mood.energy,
        );
        let idle = self.last_activity.lock().unwrap().elapsed().as_secs_f64();
        if idle < wait_s {
            return None;
        }
        let item = board.queue.remove(idx);
        board.session = self.session.clone();
        let _ = self.mem.set_state("board", &serde_json::to_string(&board).unwrap_or_default()).await;
        self.touch();
        Some(item.what)
    }

    fn error(&self, stage: &str, err: &anyhow::Error) {
        eprintln!("brain {stage}: {err:#}");
        self.bus.publish(Event::new(LLM_ERROR, json!({"stage": stage, "error": format!("{err:#}")})));
    }

    async fn embed(&self, text: &str) -> Result<Vec<f32>> {
        let e = self.embedder.clone();
        let t = text.to_string();
        tokio::task::spawn_blocking(move || e.embed(&t)).await?
    }

    fn seconds_since_nova_spoke(&self) -> Option<f64> {
        self.last_nova_spoke
            .lock()
            .unwrap()
            .map(|t| (t.elapsed().as_secs_f64() * 10.0).round() / 10.0)
    }

    async fn turn(
        self: Arc<Self>,
        parts: Vec<String>,
        uids: Vec<u64>,
        source: &'static str,
        speaker: SpeakerTag,
        chime_in: bool,
        cancel: CancelToken,
        generation: Option<u64>,
    ) {
        let text = parts.join(" ").split_whitespace().collect::<Vec<_>>().join(" ");
        if text.is_empty() {
            return;
        }
        let event = Event::new(
            USER_TURN,
            json!({"text": text, "parts": parts.len(), "speaker": speaker, "situation": self.current_situation()}),
        );
        let published = match (&self.input_gate, generation, source) {
            (Some(gate), Some(generation), "mic") => gate.if_permitted(generation, || self.bus.publish(event)),
            (Some(_), None, "mic") => false,
            _ => { self.bus.publish(event); true },
        };
        if !published { return; }
        self.awaiting_user.store(false, Ordering::Relaxed);
        let meta = AuditMeta {
            key: self.next_turn_key(),
            source,
            uids,
            speaker,
        };
        let input = if chime_in { Input::ChimeIn(text) } else { Input::User(text) };
        if let Err(e) = self.clone().speak(input, meta, cancel).await {
            self.error("speaker", &e);
        }
    }

    async fn board(&self) -> Board {
        match self.mem.get_state("board").await {
            Ok(Some(j)) => serde_json::from_str::<Board>(&j)
                .ok()
                .filter(|b| b.session == self.session)
                .unwrap_or_default(),
            _ => Board::default(),
        }
    }

    async fn mood(&self) -> Result<Mood> {
        let now = wall();
        let mut m = match self.mem.get_state("mood").await? {
            Some(j) => serde_json::from_str::<Mood>(&j).unwrap_or_else(|_| Mood::baseline(&self.mood_cfg, now)),
            None => Mood::baseline(&self.mood_cfg, now),
        }
        .decayed(&self.mood_cfg, now);
        if m.session != self.session {
            m.reason.clear();
            m.session = self.session.clone();
        }
        Ok(m)
    }

    async fn gather_context(&self, emb: &[f32], mood: &Mood) -> Result<PromptContext> {
        let max_d = self.cfg.max_memory_distance;
        let opinions = self
            .mem
            .search_opinions(emb, 4)
            .await?
            .into_iter()
            .filter(|o| o.distance <= max_d)
            .collect();
        let mut episode = self.mem.recent_episodes(&self.session, 1).await?.into_iter().next();
        if episode.is_none() {
            if let Some(hit) = self.mem.search_episodes(emb, 1).await?.into_iter().next() {
                if hit.distance <= max_d {
                    episode = Some(crate::memory::EpisodeRow {
                        id: hit.id,
                        session: String::new(),
                        wall: 0.0,
                        start_turn: 0,
                        end_turn: 0,
                        summary: hit.text,
                        open_threads: vec![],
                    });
                }
            }
        }
        let goals = self.mem.active_goals(5).await?;
        Ok(PromptContext { opinions, episode, goals, delivery_hint: mood.delivery_hint() })
    }

    // ---------------- speaker ----------------

    async fn call_speaker(
        &self,
        msgs: Vec<Msg>,
        cancel: &CancelToken,
    ) -> Result<(Script, Validation, (u64, u64), f64)> {
        self.think_cancel.cancel();
        let mut tokens = (0, 0);
        let mut llm_s = 0.0;
        let mut parsed = None;
        let mut last_raw = String::new();
        for _ in 0..2 {
            if cancel.is_cancelled() || self.cancel.is_cancelled() {
                break;
            }
            let chat_res = tokio::select! {
                res = self.speaker.chat(msgs.clone(), false) => Some(res),
                _ = cancel.cancelled() => None,
                _ = self.cancel.cancelled() => None,
            };
            let Some(res) = chat_res else { break };
            match res {
                Ok(r) => {
                    tokens = (tokens.0 + r.prompt_tokens, tokens.1 + r.completion_tokens);
                    llm_s += r.secs;
                    parsed = script::parse(&r.text);
                    last_raw = r.text;
                    if parsed.is_some() {
                        break;
                    }
                    let stripped = crate::llm::strip_think_and_fences(&last_raw);
                    let body = stripped.trim();
                    if !body.is_empty() && !body.starts_with('{') && extract_json(body).is_none() {
                        parsed = Some(script::fallback(body));
                        break;
                    }
                }
                Err(e) => self.error("speaker", &e),
            }
        }
        if cancel.is_cancelled() || self.cancel.is_cancelled() {
            let fallback_script = parsed
                .map(|(s, _)| s)
                .unwrap_or_else(|| Script {
                    lines: vec![script::Line { emotion: "neutral".into(), text: last_raw.trim().to_string() }],
                    mood: None,
                });
            return Ok((fallback_script, Validation::default(), tokens, llm_s));
        }
        let (script, validation) = match parsed {
            Some(p) => p,
            None if !last_raw.trim().is_empty() && extract_json(&last_raw).is_none() => script::fallback(&last_raw),
            None => anyhow::bail!("speaker gave no usable reply"),
        };
        Ok((script, validation, tokens, llm_s))
    }

    /// Clean the public script while preserving cue positions for the local voice scheduler.
    async fn perform(&self, script: &mut Script, trusted: bool) -> Vec<script::Line> {
        let mut playback = Vec::with_capacity(script.lines.len());
        for (i, line) in script.lines.iter_mut().enumerate() {
            playback.push(self.perform_line(line, i == 0, trusted).await);
        }
        playback
    }

    async fn perform_line(&self, line: &mut script::Line, set_expression: bool, trusted: bool) -> script::Line {
        let (text, cues) = script::performance(&line.text);
        let playback = script::Line {
            emotion: line.emotion.clone(),
            text: std::mem::replace(&mut line.text, text),
        };
        let expr = infer_line_expression(&line.emotion, &line.text);
        if set_expression || expr != "neutral" {
            let _ = self.avatar.apply(&AvatarCmd::Expression { emotion: expr.clone() }, trusted).await;
        }
        let mut has_gesture = false;
        for cue in cues {
            let cmd = match cue {
                // Voiced lines schedule these against actual PCM, after outbound filtering.
                script::Cue::Gesture(..) if self.voice.is_some() => {
                    has_gesture = true;
                    continue;
                }
                script::Cue::Expression(..) if self.voice.is_some() => continue,
                script::Cue::Gesture(name, _) => {
                    has_gesture = true;
                    AvatarCmd::Gesture { name: name.into() }
                }
                script::Cue::Expression(emo, _) => AvatarCmd::Expression { emotion: emo.into() },
                script::Cue::LookAway(away) => AvatarCmd::Gaze { x: if away { 0.65 } else { 0.0 }, y: 0.0 },
            };
            let _ = self.avatar.apply(&cmd, trusted).await;
        }
        if !has_gesture {
            let plain = plain_text_str(&line.text);
            if let Some(mut name) = infer_line_gesture(&expr, &plain) {
                {
                    let mut last = self.last_choreo.lock().unwrap();
                    if last.1 == name {
                        name = match name {
                            "shrug" => "point",
                            "point" => "nod",
                            "think" => "shrug",
                            "nod" => "think",
                            "scoff" => "shake",
                            "wave" => "nod",
                            "victory" => "cheer",
                            "cheer" => "point",
                            "dance" => "cheer",
                            "laugh_hard" => "laugh",
                            "stretch" => "shrug",
                            "slump" => "sigh",
                            _ => "point",
                        };
                    }
                    *last = (expr.clone(), name.to_string());
                }
                let _ = self.avatar.apply(&AvatarCmd::Gesture { name: name.into() }, false).await;
                if matches!(name, "think" | "scoff") {
                    let _ = self.avatar.apply(&AvatarCmd::Gaze { x: 0.45, y: 0.1 }, false).await;
                }
            }
        }
        playback
    }

    async fn open_speech_session(&self, planned_text: String, filler: bool, lines_count: usize, mood: &Mood, cancel: &CancelToken) {
        {
            let mut ew = self.echo_window.lock().unwrap();
            ew.text = planned_text;
            ew.active = true;
            ew.ended_at = None;
        }
        self.speaking_audio.store(true, Ordering::Relaxed);
        self.bus.publish(Event::new(SPEECH_START, json!({
            "filler": filler, "lines": lines_count,
            "mood": { "energy": mood.energy, "valence": mood.valence },
        })));
        self.avatar.start_speech(cancel).await;
    }

    async fn close_speech_session(&self, spoken_text: Option<&str>, cancel: &CancelToken) {
        self.avatar.end_speech(cancel).await;
        self.speaking_audio.store(false, Ordering::Relaxed);
        self.ducked.store(false, Ordering::Relaxed);
        let mut ew = self.echo_window.lock().unwrap();
        ew.active = false;
        ew.ended_at = Some(Instant::now());
        if let Some(s) = spoken_text {
            if !s.is_empty() {
                ew.text = s.to_string();
            }
        }
    }

    async fn play_voice_segment(
        &self,
        voice: &dyn TtsEngine,
        lines: &[script::Line],
        mood: &Mood,
        cancel: &CancelToken,
    ) -> Result<crate::voice::SpeechOutcome> {
        let frames = crate::voice::SpeechFrames::default();
        let mut playback = voice.speak_with_frames(lines, mood.delivery_hint(), cancel.clone(), frames.clone());
        let mut clock = tokio::time::interval(crate::voice::FRAME);
        clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // No detached animator: returning or cancelling drops this call's entire FIFO.
        loop {
            tokio::select! {
                biased;
                result = &mut playback => return result,
                _ = clock.tick() => {
                    if self.kill.is_tripped() { cancel.cancel(); }
                    let now = Instant::now();
                    while let Some(cue) = frames.next_cue(now) {
                        if cancel.is_cancelled() { break; }
                        // Audio cues never need elevated privileges, even for the owner.
                        let cmd = match cue {
                            crate::voice::TimedCue::Gesture(name) => AvatarCmd::Gesture { name: name.into() },
                            crate::voice::TimedCue::Expression(emo) => AvatarCmd::Expression { emotion: emo.into() },
                        };
                        let _ = self.avatar.apply(&cmd, false).await;
                    }
                    self.avatar.speech_frame(cancel, frames.at(now)).await;
                }
            }
        }
    }

    async fn speak_with_voice(
        &self,
        voice: &dyn TtsEngine,
        lines: &[script::Line],
        mood: &Mood,
        cancel: &CancelToken,
        filler: bool,
        emit_end: bool,
    ) -> Result<crate::voice::SpeechOutcome> {
        if !self.wait_for_floor(cancel).await {
            return Ok(crate::voice::SpeechOutcome { interrupted: true, ..Default::default() });
        }
        let planned_text = lines.iter().map(|l| plain_text_str(&l.text)).collect::<Vec<_>>().join(" ");
        self.open_speech_session(planned_text, filler, lines.len(), mood, cancel).await;
        let res = self.play_voice_segment(voice, lines, mood, cancel).await;
        self.close_speech_session(res.as_ref().ok().map(|o| o.spoken_text.as_str()), cancel).await;
        let outcome = res.inspect_err(|_| {
            self.publish_speech_end(filler, &crate::voice::SpeechOutcome { interrupted: true, ..Default::default() }, None);
        })?;
        if emit_end {
            self.publish_speech_end(filler, &outcome, None);
        }
        Ok(outcome)
    }

    fn publish_speech_end(&self, filler: bool, outcome: &crate::voice::SpeechOutcome, turn_id: Option<i64>) {
        self.bus.publish(Event::new(
            SPEECH_END,
            json!({
                "filler": filler,
                "turn_id": turn_id,
                "spoken_text": outcome.spoken_text,
                "interrupted": outcome.interrupted,
                "ttfa_ms": outcome.ttfa_ms,
                "playback_s": round3(outcome.playback_s),
            }),
        ));
    }

    async fn speak(self: Arc<Self>, input: Input, meta: AuditMeta, cancel: CancelToken) -> Result<()> {
        let _one_at_a_time = self.speaking.lock().await;
        if cancel.is_cancelled() {
            return Ok(());
        }
        self.cancel.reset();
        let start = Instant::now();
        let is_addressed_user = matches!(input, Input::User(_));
        let (query, proactive, pending_resume) = match &input {
            Input::User(t) => {
                self.last_user_words.store(t.split_whitespace().count(), Ordering::Relaxed);
                let mut prev = self.last_user_at.lock().unwrap();
                let fast = prev.is_some_and(|p| p.elapsed() < Duration::from_secs(15));
                self.fast_cadence.store(fast, Ordering::Relaxed);
                *prev = Some(Instant::now());
                let resume = self
                    .interrupted_speech
                    .lock()
                    .unwrap()
                    .take()
                    .filter(|s| s.at.elapsed() < Duration::from_secs(45) && !has_hard_topic_stop(t));
                (t.clone(), false, resume)
            }
            Input::ChimeIn(t) => (t.clone(), false, None),
            Input::Initiative(intent) => (intent.clone(), true, None),
        };

        let t = Instant::now();
        let emb = self.embed(&query).await?;
        let embed_ms = ms(t);

        let t = Instant::now();
        let max_d = self.cfg.max_memory_distance;
        let facts: Vec<Hit> =
            self.mem.search_facts(&emb, self.cfg.k_facts).await?.into_iter().filter(|h| h.distance <= max_d).collect();
        let past: Vec<Hit> = self
            .mem
            .search_turns(&emb, self.cfg.k_past_turns.saturating_mul(3), &self.session)
            .await?
            .into_iter()
            .filter(|h| h.distance <= max_d && h.text.split_whitespace().count() >= 6)
            .take(self.cfg.k_past_turns.max(0) as usize)
            .collect();
        let recent = self.mem.recent(&self.session, self.cfg.recent_turns).await?;
        let persona = load_persona(std::path::Path::new(&self.cfg.persona_path));
        let mut mood = self.mood().await?;
        let board = self.board().await;
        let ctx = self.gather_context(&emb, &mood).await?;
        let retrieve_ms = ms(t);
        if let Input::User(text) | Input::ChimeIn(text) = &input {
            self.mem
                .add_turn_meta(
                    &self.session,
                    "user",
                    &meta.speaker.name,
                    &meta.speaker.channel,
                    text,
                    None,
                    Some(&emb),
                    false,
                )
                .await?;
        }

        let (chosen, skill_candidates): (Vec<(String, String)>, Vec<SkillCandidate>) = {
            let mut skills = self.skills.lock().unwrap();
            if let Err(e) = skills.refresh(self.embedder.as_ref()) {
                self.error("skills", &e);
            }
            let cutoff = self.cfg.min_skill_similarity;
            let chosen = skills
                .select(&emb, self.cfg.max_skills, cutoff)
                .into_iter()
                .map(|(s, _)| (s.name.clone(), s.body.clone()))
                .collect::<Vec<_>>();
            let candidates = if self.audit.is_some() {
                skills
                    .score_all(&emb)
                    .into_iter()
                    .map(|(s, sim)| SkillCandidate {
                        name: s.name.clone(),
                        similarity: sim as f64,
                        cutoff: cutoff as f64,
                        selected: chosen.iter().any(|(n, _)| n == &s.name),
                    })
                    .collect()
            } else {
                vec![]
            };
            (chosen, candidates)
        };

        let sit_block = self.current_situation().prompt_block(&meta.speaker, &self.owner_name());
        let mut msgs = vec![Msg::system(speaker_static_system(&persona))];
        for r in &recent {
            push_history_msg(&mut msgs, r.speaker == "ai", format_turn_text(r));
        }
        let mut ctx_block = speaker_turn_context(&mood, &board, &facts, &past, &chosen, &ctx, pending_resume.as_ref(), &sit_block);
        let style_nudge = recent_style_nudge(&recent);
        if !style_nudge.is_empty() {
            ctx_block.push_str(&style_nudge);
        }
        msgs.push(Msg::system(ctx_block));
        let current_msg = match &input {
            Input::User(t) => t.clone(),
            Input::ChimeIn(t) => format!(
                "(Unaddressed side-talk you just overheard: \"{t}\". \
                 Drop ONE brief, punchy, in-character comedic quip or roast on it. Keep it to one short line.)"
            ),
            Input::Initiative(intent) => format!(
                "(Nobody has said anything for a while. Something occurs to you: {intent}. \
                 Say it naturally, as if it just came to mind; keep it short.)"
            ),
        };
        push_history_msg(&mut msgs, false, current_msg);

        let voice_pair = self.voice.clone();
        if let Some((voice, vcfg)) = voice_pair {
            let res = self
                .speak_voiced(
                    voice,
                    vcfg,
                    msgs,
                    &query,
                    proactive,
                    board,
                    mood,
                    facts,
                    past,
                    chosen,
                    skill_candidates,
                    &ctx,
                    meta,
                    embed_ms,
                    retrieve_ms,
                    start,
                    cancel,
                )
                .await;
            if res.is_ok() && is_addressed_user {
                *self.last_nova_spoke.lock().unwrap() = Some(Instant::now());
            }
            return res;
        }

        let (script, validation, tokens, llm_s) = self.call_speaker(msgs, &cancel).await?;
        if cancel.is_cancelled() || self.cancel.is_cancelled() {
            let partial = plain_text(&script);
            self.mem.add_turn_ext(&self.session, "ai", &partial, None, None, true).await?;
            return Ok(());
        }
        if let Some(mc) = &script.mood {
            if mc.valence_delta.abs() > 1e-4 || mc.energy_delta.abs() > 1e-4 || !mc.label.trim().is_empty() {
                mood = mood.apply(mc, &self.mood_cfg, wall());
                mood.session = self.session.clone();
                let _ = self.mem.set_state("mood", &serde_json::to_string(&mood)?).await;
            }
        }

        let Some(audit_key) = self
            .audit_push_or_dispatch(
                &meta,
                &query,
                &script,
                &skill_candidates,
                &chosen,
                &facts,
                &past,
                &ctx,
                &mood,
                &board,
                embed_ms,
                retrieve_ms,
                llm_s,
                start,
            )
            .await?
        else {
            return Ok(());
        };

        let spoken = plain_text(&script);
        let ai_emb = self.embed(&spoken).await?;
        if cancel.is_cancelled() || self.cancel.is_cancelled() {
            self.mem
                .add_turn_ext(&self.session, "ai", &spoken, Some(&serde_json::to_string(&script)?), Some(&ai_emb), true)
                .await?;
            self.audit_mark_played(audit_key.as_deref(), &spoken, true).await;
            return Ok(());
        }
        let ai_turn_id = self
            .mem
            .add_turn_ext(&self.session, "ai", &spoken, Some(&serde_json::to_string(&script)?), Some(&ai_emb), false)
            .await?;

        let mut script = script;
        self.perform(&mut script, meta.speaker.trusted).await;
        self.publish_reply(Some(ai_turn_id), &spoken, &script, proactive, &board, &mood, &validation, &facts, &past, &chosen, embed_ms, retrieve_ms, llm_s, tokens, start);
        self.audit_mark_dispatched(audit_key.as_deref()).await;
        self.audit_mark_played(audit_key.as_deref(), &spoken, false).await;
        self.finish_turn(proactive, true);
        if is_addressed_user {
            *self.last_nova_spoke.lock().unwrap() = Some(Instant::now());
        }
        drop(_one_at_a_time);
        if !proactive {
            self.think_bell.notify_one();
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn audit_push_or_dispatch(
        &self,
        meta: &AuditMeta,
        query: &str,
        script: &Script,
        skill_candidates: &[SkillCandidate],
        chosen: &[(String, String)],
        facts: &[Hit],
        past: &[Hit],
        ctx: &PromptContext,
        mood: &Mood,
        board: &Board,
        embed_ms: f64,
        retrieve_ms: f64,
        llm_s: f64,
        start: Instant,
    ) -> Result<Option<Option<String>>> {
        let Some(q) = &self.audit else {
            return Ok(Some(None));
        };
        let rec = TurnRecord {
            turn_key: meta.key.clone(),
            session: self.session.clone(),
            source: meta.source.to_string(),
            trusted: meta.speaker.trusted,
            utterance_ids: meta.uids.iter().map(|&u| utterance_id(&self.session, u)).collect(),
            raw_input: query.to_string(),
            assembled_text: query.to_string(),
            skill_candidates: skill_candidates.to_vec(),
            selected_skills: chosen.iter().map(|(n, _)| n.clone()).collect(),
            memories: json!({ "facts": facts, "past_turns": past, "opinions": ctx.opinions }),
            state_snapshot: json!({ "mood": mood, "board": board, "goals": ctx.goals, "episode": ctx.episode }),
            policy: Some(vec![]),
            draft_script: Some(script.clone()),
            validated_script: Some(script.clone()),
            latency: json!({
                "embed_ms": embed_ms,
                "retrieve_ms": retrieve_ms,
                "speaker_s": round3(llm_s),
                "total_s": round3(start.elapsed().as_secs_f64()),
            }),
            ..Default::default()
        };
        let status = q.push_draft(rec, wall()).await?;
        if status == Status::Held {
            return Ok(None);
        }
        Ok(Some(Some(meta.key.clone())))
    }

    async fn audit_mark_dispatched(&self, key: Option<&str>) {
        let (Some(q), Some(key)) = (&self.audit, key) else { return };
        let _ = q.store().set_status(key, Status::Dispatched, "dispatched", wall()).await;
    }

    /// Speaks and records a script previously released from `ReviewQueue`.
    pub async fn speak_released(&self, key: &str, mut script: Script) -> Result<()> {
        let _one_at_a_time = self.speaking.lock().await;
        let mood = self.mood().await?;
        let board = self.board().await;
        let trusted = match &self.audit {
            Some(q) => q.store().get_turn(key).await?.is_some_and(|record| record.trusted),
            None => false,
        };
        let playback = self.perform(&mut script, trusted).await;
        let spoken = plain_text(&script);
        if let Some((voice, _)) = self.voice.clone() {
            self.publish_reply(None, &spoken, &script, false, &board, &mood, &Validation::default(), &[], &[], &[], 0.0, 0.0, 0.0, (0, 0), Instant::now());
            let tok = CancelToken::new();
            self.set_active_turn(&tok);
            let result = self.speak_with_voice(voice.as_ref(), &playback, &mood, &tok, false, false).await;
            self.clear_active_turn(&tok);
            let outcome = result?;
            let ai_emb = if outcome.spoken_text.is_empty() {
                None
            } else {
                Some(self.embed(&outcome.spoken_text).await?)
            };
            let ai_turn_id = self
                .mem
                .add_turn_ext(
                    &self.session,
                    "ai",
                    &outcome.spoken_text,
                    Some(&serde_json::to_string(&script)?),
                    ai_emb.as_deref(),
                    outcome.interrupted,
                )
                .await?;
            self.publish_speech_end(false, &outcome, Some(ai_turn_id));
            self.audit_mark_played(Some(key), &outcome.spoken_text, outcome.interrupted).await;
            self.finish_turn(false, !outcome.interrupted);
        } else {
            let ai_emb = if spoken.is_empty() { None } else { Some(self.embed(&spoken).await?) };
            let ai_turn_id = self
                .mem
                .add_turn_ext(&self.session, "ai", &spoken, Some(&serde_json::to_string(&script)?), ai_emb.as_deref(), false)
                .await?;
            self.publish_reply(Some(ai_turn_id), &spoken, &script, false, &board, &mood, &Validation::default(), &[], &[], &[], 0.0, 0.0, 0.0, (0, 0), Instant::now());
            self.audit_mark_played(Some(key), &spoken, false).await;
            self.finish_turn(false, true);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn speak_voiced(
        self: &Arc<Self>,
        voice: Arc<dyn TtsEngine>,
        vcfg: VoiceConfig,
        msgs: Vec<Msg>,
        query: &str,
        proactive: bool,
        board: Board,
        mood: Mood,
        facts: Vec<Hit>,
        past: Vec<Hit>,
        chosen: Vec<(String, String)>,
        skill_candidates: Vec<SkillCandidate>,
        ctx: &PromptContext,
        meta: AuditMeta,
        embed_ms: f64,
        retrieve_ms: f64,
        start: Instant,
        cancel: CancelToken,
    ) -> Result<()> {
        self.think_cancel.cancel();
        let timeout_sleep = tokio::time::sleep(Duration::from_secs(vcfg.speaker_timeout_s.max(1)));
        tokio::pin!(timeout_sleep);
        let filler_eligible = !proactive
            && query.split_whitespace().count() > 2
            && self
                .last_filler
                .lock()
                .unwrap()
                .is_none_or(|t| t.elapsed().as_secs_f64() >= vcfg.filler_cooldown_s);
        let filler_sleep = tokio::time::sleep(Duration::from_millis(vcfg.filler_after_ms));
        tokio::pin!(filler_sleep);
        let mut filler_fired = !filler_eligible;
        let mut filler_task: Option<tokio::task::JoinHandle<()>> = None;
        let start_filler = || {
            // A delayed filler would compete with the actual reply after a pause.
            if *self.mic_busy.borrow() || cancel.is_cancelled() {
                return None;
            }
            let text = self.next_filler();
            *self.last_filler.lock().unwrap() = Some(Instant::now());
            self.bus.publish(Event::new(SPEECH_FILLER, json!({ "text": text })));
            let brain = self.clone();
            let voice = voice.clone();
            let cancel = cancel.clone();
            let mood = mood.clone();
            Some(tokio::spawn(async move {
                let line = [script::Line { emotion: "neutral".into(), text: text.to_string() }];
                let _ = brain.speak_with_voice(voice.as_ref(), &line, &mood, &cancel, true, true).await;
            }))
        };

        if self.audit.is_none() {
            let (delta_tx, mut delta_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
            let spk = self.speaker.clone();
            let msgs_stream = msgs.clone();
            let mut llm_task = tokio::spawn(async move {
                spk.chat_stream(
                    msgs_stream,
                    false,
                    Box::new(move |d| {
                        let _ = delta_tx.send(d.to_string());
                    }),
                )
                .await
            });

            let mut streamed_raw = String::new();
            let mut early: Option<script::EarlyClause> = None;
            let mut llm_done: Option<Result<crate::llm::ChatReply>> = None;
            let mut timed_out = false;
            let mut cancelled = false;

            loop {
                tokio::select! {
                    maybe_d = delta_rx.recv() => {
                        match maybe_d {
                            Some(d) => {
                                streamed_raw.push_str(&d);
                                if let Some(ec) = script::split_early_clause(&streamed_raw) {
                                    early = Some(ec);
                                    break;
                                }
                            }
                            None => break,
                        }
                    }
                    _ = &mut filler_sleep, if !filler_fired => {
                        filler_fired = true;
                        filler_task = start_filler();
                    }
                    _ = &mut timeout_sleep => {
                        timed_out = true;
                        break;
                    }
                    _ = cancel.cancelled() => {
                        cancelled = true;
                        break;
                    }
                }
            }

            if cancelled || cancel.is_cancelled() || self.cancel.is_cancelled() {
                llm_task.abort();
                if let Some(h) = filler_task.take() {
                    let _ = h.await;
                }
                if !proactive {
                    self.think_bell.notify_one();
                }
                return Ok(());
            }
            if timed_out {
                llm_task.abort();
                if let Some(h) = filler_task.take() {
                    let _ = h.await;
                }
                let line = [script::Line { emotion: "neutral".into(), text: TIMEOUT_RECOVERY.into() }];
                let _ = self.speak_with_voice(voice.as_ref(), &line, &mood, &cancel, false, true).await;
                self.touch();
                return Ok(());
            }

            if let Some(ec) = early {
                if let Some(h) = filler_task.take() {
                    let _ = h.await;
                }
                if !self.wait_for_floor(&cancel).await || self.cancel.is_cancelled() {
                    llm_task.abort();
                    if !proactive {
                        self.think_bell.notify_one();
                    }
                    return Ok(());
                }
                let mut mood = mood;
                if ec.mood.valence_delta.abs() > 1e-4 || ec.mood.energy_delta.abs() > 1e-4 || !ec.mood.label.trim().is_empty() {
                    mood = mood.apply(&ec.mood, &self.mood_cfg, wall());
                    mood.session = self.session.clone();
                    let _ = self.mem.set_state("mood", &serde_json::to_string(&mood)?).await;
                }
                let mut line1 = script::Line { emotion: ec.emotion.clone(), text: ec.clause_text.clone() };
                let playback = self.perform_line(&mut line1, true, meta.speaker.trusted).await;
                if !self.wait_for_floor(&cancel).await {
                    llm_task.abort();
                    return Ok(());
                }
                let speech_start = Instant::now();
                self.open_speech_session(plain_text_str(&line1.text), false, 1, &mood, &cancel).await;
                let seg1_res = self.play_voice_segment(voice.as_ref(), &[playback], &mood, &cancel).await;
                let seg1 = match seg1_res {
                    Ok(o) => o,
                    Err(e) => {
                        self.close_speech_session(None, &cancel).await;
                        self.publish_speech_end(false, &crate::voice::SpeechOutcome { interrupted: true, ..Default::default() }, None);
                        llm_task.abort();
                        return Err(e);
                    }
                };

                let full_reply = if seg1.interrupted || cancel.is_cancelled() || self.cancel.is_cancelled() {
                    llm_task.abort();
                    None
                } else {
                    tokio::select! {
                        r = &mut llm_task => r.ok().and_then(|res| res.ok()),
                        _ = &mut timeout_sleep => { llm_task.abort(); None }
                        _ = cancel.cancelled() => { llm_task.abort(); None }
                    }
                };

                let mut validation = ec.validation.clone();
                let mut line2_opt: Option<script::Line> = None;
                let mut tokens = (0u64, 0u64);
                let mut llm_s = start.elapsed().as_secs_f64();
                if let Some(rep) = full_reply {
                    tokens = (rep.prompt_tokens, rep.completion_tokens);
                    llm_s = rep.secs;
                    let cleaned_full = crate::llm::strip_think_and_fences(&rep.text);
                    if let Some((_, after_nl)) = cleaned_full.split_once('\n') {
                        if ec.body_rest_offset < after_nl.len() {
                            let rem_raw = after_nl[ec.body_rest_offset..].trim();
                            if !rem_raw.is_empty() {
                                let (rem_clean, rem_removed) = script::clean_tags(rem_raw);
                                validation.removed_tags.extend(rem_removed);
                                if !plain_text_str(&rem_clean).is_empty() {
                                    line2_opt = Some(script::Line { emotion: ec.emotion.clone(), text: rem_clean });
                                }
                            }
                        }
                    }
                }

                let mut lines = vec![line1];
                let mut seg2_interrupted = false;
                let mut spoken_parts = Vec::new();
                if !seg1.spoken_text.is_empty() {
                    spoken_parts.push(seg1.spoken_text.clone());
                }

                if let Some(mut line2) = line2_opt {
                    if !seg1.interrupted && !cancel.is_cancelled() && !self.cancel.is_cancelled() {
                        let playback = self.perform_line(&mut line2, false, meta.speaker.trusted).await;
                        lines.push(line2);
                        let full_script = Script { lines: lines.clone(), mood: Some(ec.mood.clone()) };
                        let full_plain = plain_text(&full_script);
                        self.echo_window.lock().unwrap().text = full_plain.clone();
                        self.publish_reply(None, &full_plain, &full_script, proactive, &board, &mood, &validation, &facts, &past, &chosen, embed_ms, retrieve_ms, llm_s, tokens, start);
                        let seg2_res = self.play_voice_segment(voice.as_ref(), &[playback], &mood, &cancel).await;
                        match seg2_res {
                            Ok(seg2) => {
                                seg2_interrupted = seg2.interrupted;
                                if !seg2.spoken_text.is_empty() {
                                    spoken_parts.push(seg2.spoken_text);
                                }
                            }
                            Err(e) => {
                                self.close_speech_session(None, &cancel).await;
                                self.publish_speech_end(false, &crate::voice::SpeechOutcome { interrupted: true, ..Default::default() }, None);
                                return Err(e);
                            }
                        }
                    } else {
                        let (_, _) = script::performance(&line2.text);
                        line2.text = script::performance(&line2.text).0;
                        lines.push(line2);
                        let full_script = Script { lines: lines.clone(), mood: Some(ec.mood.clone()) };
                        self.publish_reply(None, &plain_text(&full_script), &full_script, proactive, &board, &mood, &validation, &facts, &past, &chosen, embed_ms, retrieve_ms, llm_s, tokens, start);
                    }
                } else {
                    let full_script = Script { lines: lines.clone(), mood: Some(ec.mood.clone()) };
                    self.publish_reply(None, &plain_text(&full_script), &full_script, proactive, &board, &mood, &validation, &facts, &past, &chosen, embed_ms, retrieve_ms, llm_s, tokens, start);
                }

                let outcome = crate::voice::SpeechOutcome {
                    spoken_text: spoken_parts.join(" "),
                    interrupted: seg1.interrupted || seg2_interrupted,
                    ttfa_ms: seg1.ttfa_ms,
                    playback_s: speech_start.elapsed().as_secs_f64(),
                };
                self.close_speech_session(Some(&outcome.spoken_text), &cancel).await;
                let final_script = Script { lines, mood: Some(ec.mood) };
                return self.finalize_voiced_turn(&final_script, &outcome, proactive, None, &cancel).await;
            }

            if llm_done.is_none() {
                llm_done = tokio::select! {
                    r = &mut llm_task => Some(r.map_err(|e| anyhow::anyhow!("llm stream task: {e}")).and_then(|x| x)),
                    _ = &mut filler_sleep, if !filler_fired => {
                        filler_task = start_filler();
                        tokio::select! {
                            r = &mut llm_task => Some(r.map_err(|e| anyhow::anyhow!("llm stream task: {e}")).and_then(|x| x)),
                            _ = &mut timeout_sleep => { llm_task.abort(); None }
                            _ = cancel.cancelled() => { llm_task.abort(); None }
                        }
                    }
                    _ = &mut timeout_sleep => { llm_task.abort(); None }
                    _ = cancel.cancelled() => { llm_task.abort(); None }
                };
            }

            if let Some(h) = filler_task.take() {
                let _ = h.await;
            }
            if cancel.is_cancelled() || self.cancel.is_cancelled() {
                if !proactive {
                    self.think_bell.notify_one();
                }
                return Ok(());
            }
            let (script, validation, tokens, llm_s) = match llm_done {
                Some(Ok(r)) => {
                    let toks = (r.prompt_tokens, r.completion_tokens);
                    let secs = r.secs;
                    if let Some((s, v)) = script::parse(&r.text) {
                        (s, v, toks, secs)
                    } else {
                        let body = crate::llm::strip_think_and_fences(&r.text).trim();
                        if !body.is_empty() && !body.starts_with('{') && extract_json(body).is_none() {
                            let (s, v) = script::fallback(body);
                            (s, v, toks, secs)
                        } else {
                            self.call_speaker(msgs, &cancel).await?
                        }
                    }
                }
                Some(Err(e)) => {
                    self.error("speaker", &e);
                    self.call_speaker(msgs, &cancel).await?
                }
                None => {
                    let line = [script::Line { emotion: "neutral".into(), text: TIMEOUT_RECOVERY.into() }];
                    let _ = self.speak_with_voice(voice.as_ref(), &line, &mood, &cancel, false, true).await;
                    self.touch();
                    return Ok(());
                }
            };
            let mut mood = mood;
            if let Some(mc) = &script.mood {
                if mc.valence_delta.abs() > 1e-4 || mc.energy_delta.abs() > 1e-4 || !mc.label.trim().is_empty() {
                    mood = mood.apply(mc, &self.mood_cfg, wall());
                    mood.session = self.session.clone();
                    let _ = self.mem.set_state("mood", &serde_json::to_string(&mood)?).await;
                }
            }
            if !self.wait_for_floor(&cancel).await {
                return Ok(());
            }
            let mut script = script;
            let playback = self.perform(&mut script, meta.speaker.trusted).await;
            self.publish_reply(None, &plain_text(&script), &script, proactive, &board, &mood, &validation, &facts, &past, &chosen, embed_ms, retrieve_ms, llm_s, tokens, start);
            let outcome = self.speak_with_voice(voice.as_ref(), &playback, &mood, &cancel, false, false).await?;
            return self.finalize_voiced_turn(&script, &outcome, proactive, None, &cancel).await;
        }

        let speaker_fut = self.call_speaker(msgs, &cancel);
        tokio::pin!(speaker_fut);

        enum Step {
            Ready(Script, Validation, (u64, u64), f64),
            TimedOut,
            Cancelled,
        }

        let step = loop {
            tokio::select! {
                res = &mut speaker_fut => {
                    if let Some(h) = filler_task.take() {
                        let _ = h.await;
                    }
                    if cancel.is_cancelled() || self.cancel.is_cancelled() {
                        break Step::Cancelled;
                    }
                    let (script, validation, tokens, llm_s) = res?;
                    break Step::Ready(script, validation, tokens, llm_s);
                }
                _ = &mut filler_sleep, if !filler_fired => {
                    filler_fired = true;
                    filler_task = start_filler();
                }
                _ = &mut timeout_sleep => {
                    if let Some(h) = filler_task.take() {
                        let _ = h.await;
                    }
                    break Step::TimedOut;
                }
                _ = cancel.cancelled() => {
                    if let Some(h) = filler_task.take() {
                        let _ = h.await;
                    }
                    break Step::Cancelled;
                }
            }
        };

        let mut mood = mood;
        let (script, validation, tokens, llm_s) = match step {
            Step::Cancelled => {
                if !proactive {
                    self.think_bell.notify_one();
                }
                return Ok(());
            }
            Step::TimedOut => {
                let line = [script::Line { emotion: "neutral".into(), text: TIMEOUT_RECOVERY.into() }];
                let _ = self.speak_with_voice(voice.as_ref(), &line, &mood, &cancel, false, true).await;
                self.touch();
                return Ok(());
            }
            Step::Ready(s, v, tok, ls) => (s, v, tok, ls),
        };
        if let Some(mc) = &script.mood {
            if mc.valence_delta.abs() > 1e-4 || mc.energy_delta.abs() > 1e-4 || !mc.label.trim().is_empty() {
                mood = mood.apply(mc, &self.mood_cfg, wall());
                mood.session = self.session.clone();
                let _ = self.mem.set_state("mood", &serde_json::to_string(&mood)?).await;
            }
        }

        let Some(audit_key) = self
            .audit_push_or_dispatch(
                &meta,
                query,
                &script,
                &skill_candidates,
                &chosen,
                &facts,
                &past,
                ctx,
                &mood,
                &board,
                embed_ms,
                retrieve_ms,
                llm_s,
                start,
            )
            .await?
        else {
            return Ok(());
        };

        if !self.wait_for_floor(&cancel).await {
            return Ok(());
        }
        let mut script = script;
        let playback = self.perform(&mut script, meta.speaker.trusted).await;
        self.publish_reply(None, &plain_text(&script), &script, proactive, &board, &mood, &validation, &facts, &past, &chosen, embed_ms, retrieve_ms, llm_s, tokens, start);
        self.audit_mark_dispatched(audit_key.as_deref()).await;
        let outcome = self.speak_with_voice(voice.as_ref(), &playback, &mood, &cancel, false, false).await?;
        self.finalize_voiced_turn(&script, &outcome, proactive, audit_key.as_deref(), &cancel).await
    }

    async fn finalize_voiced_turn(
        &self,
        script: &Script,
        outcome: &crate::voice::SpeechOutcome,
        proactive: bool,
        audit_key: Option<&str>,
        cancel: &CancelToken,
    ) -> Result<()> {
        let want_resume = self.resume_on_cancel.swap(false, Ordering::Relaxed);
        if outcome.interrupted && want_resume {
            let rem = unspoken_tail(&plain_text(script), &outcome.spoken_text);
            if rem.split_whitespace().count() >= 3 {
                *self.interrupted_speech.lock().unwrap() = Some(InterruptedSpeech {
                    spoken: outcome.spoken_text.clone(),
                    remainder: rem,
                    at: Instant::now(),
                });
            }
        }
        let ai_emb = if outcome.spoken_text.is_empty() {
            None
        } else {
            Some(self.embed(&outcome.spoken_text).await?)
        };
        let ai_turn_id = self
            .mem
            .add_turn_ext(
                &self.session,
                "ai",
                &outcome.spoken_text,
                Some(&serde_json::to_string(script)?),
                ai_emb.as_deref(),
                outcome.interrupted,
            )
            .await?;
        self.clear_active_turn(cancel);
        self.publish_speech_end(false, outcome, Some(ai_turn_id));
        self.audit_mark_played(audit_key, &outcome.spoken_text, outcome.interrupted).await;

        self.finish_turn(proactive, !outcome.interrupted);
        if !proactive {
            self.think_bell.notify_one();
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn publish_reply(
        &self,
        ai_turn_id: Option<i64>,
        spoken: &str,
        script: &Script,
        proactive: bool,
        board: &Board,
        mood: &Mood,
        validation: &Validation,
        facts: &[Hit],
        past: &[Hit],
        chosen: &[(String, String)],
        embed_ms: f64,
        retrieve_ms: f64,
        llm_s: f64,
        tokens: (u64, u64),
        start: Instant,
    ) {
        self.bus.publish(Event::new(
            REPLY,
            json!({
                "turn_id": ai_turn_id,
                "text": spoken,
                "lines": script.lines,
                "proactive": proactive,
                "goal": board.goal,
                "mood": mood,
                "validation": validation,
                "memories": facts.iter().map(|h| json!({"text": h.text, "distance": round3(h.distance)})).collect::<Vec<_>>(),
                "past_turns": past.iter().map(|h| json!({"text": h.text, "distance": round3(h.distance)})).collect::<Vec<_>>(),
                "skills": chosen.iter().map(|(n, _)| n).collect::<Vec<_>>(),
                "timings": {
                    "embed_ms": embed_ms,
                    "retrieve_ms": retrieve_ms,
                    "speaker_s": round3(llm_s),
                    "speaker_tokens": [tokens.0, tokens.1],
                    "total_s": round3(start.elapsed().as_secs_f64()),
                },
            }),
        ));
    }

    fn finish_turn(&self, proactive: bool, count_exchange: bool) {
        if count_exchange {
            self.exchanges.fetch_add(1, Ordering::Relaxed);
        }
        if proactive {
            *self.last_proactive.lock().unwrap() = Some(Instant::now());
            self.awaiting_user.store(true, Ordering::Relaxed);
        }
        self.touch();
    }

    // ---------------- thinker ----------------

    /// Coalesces: a trigger during a run schedules exactly one more run afterwards.
    async fn think(self: Arc<Self>, trigger: Trigger) {
        {
            let mut st = self.think_state.lock().unwrap();
            if st.running {
                if matches!(trigger, Trigger::AfterExchange) {
                    st.pending_after_exchange = true;
                }
                return;
            }
            st.running = true;
        }
        let mut trig = trigger;
        loop {
            if let Err(e) = self.clone().think_once(trig).await {
                self.error("thinker", &e);
            }
            let next = {
                let mut st = self.think_state.lock().unwrap();
                if st.pending_after_exchange {
                    st.pending_after_exchange = false;
                    true
                } else {
                    st.running = false;
                    false
                }
            };
            if !next {
                break;
            }
            trig = Trigger::AfterExchange;
        }
    }

    async fn think_once(self: Arc<Self>, _trigger: Trigger) -> Result<()> {
        self.think_cancel.reset();
        let t = Instant::now();
        let recent = self.mem.recent(&self.session, 16).await?;
        if recent.is_empty() {
            return Ok(());
        }
        let board = self.board().await;
        let mood = self.mood().await?;
        let persona = load_persona(std::path::Path::new(&self.cfg.persona_path));
        let tail: String = recent[recent.len().saturating_sub(3)..]
            .iter()
            .map(|r| r.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let tail_emb = self.embed(&tail).await?;
        let known = self.mem.search_facts(&tail_emb, 10).await?;
        let ctx = self.gather_context(&tail_emb, &mood).await?;

        let mut convo = String::new();
        for r in &recent {
            convo.push_str(&format!("{}: {}\n", if r.speaker == "ai" { "You" } else { "Them" }, format_turn_text(r)));
        }
        let situation = "An exchange just finished.".to_string();
        let user = format!(
            "{situation}\n\n## Your working memory\n{}\n\n## Your mood\n{}\n\n## Things you remember\n{}\n## Conversation so far\n{convo}",
            serde_json::to_string_pretty(&board)?,
            mood.describe(),
            if known.is_empty() { "(nothing yet)\n".to_string() } else { known.iter().map(|h| format!("- {}\n", h.text)).collect() },
        );
        let sit_block = self
            .current_situation()
            .prompt_block(&SpeakerTag::owner_mic(&self.owner_name(), None), &self.owner_name());
        let msgs = vec![Msg::system(thinker_system(&persona, &ctx, &sit_block)), Msg::user(user)];
        let r = tokio::select! {
            res = self.thinker.chat(msgs, true) => res?,
            _ = self.think_cancel.cancelled() => {
                self.think_state.lock().unwrap().pending_after_exchange = true;
                return Ok(());
            }
        };
        let thought: Thought = serde_json::from_str(&extract_json(&r.text).unwrap_or(r.text.clone()))
            .map_err(|e| anyhow::anyhow!("thinker returned unreadable JSON: {e}"))?;

        let mut nb = board.clone();
        nb.session = self.session.clone();
        if !thought.goal.trim().is_empty() {
            nb.goal = thought.goal.trim().to_string();
            nb.why = thought.why.trim().to_string();
        }
        let cap = |v: &[String], n: usize| v.iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).take(n).collect::<Vec<_>>();
        nb.plan = cap(&thought.plan, 3);
        nb.notes = cap(&thought.notes, 4);
        nb.bring_up = cap(&thought.bring_up, 3);
        nb.queue = thought
            .queue
            .into_iter()
            .filter_map(|mut q| {
                let w = q.what.trim().to_string();
                if w.is_empty() {
                    return None;
                }
                q.what = w;
                q.urgency = match q.urgency.trim().to_ascii_lowercase().as_str() {
                    "soon" => "soon",
                    "weave" => "weave",
                    _ => "lull",
                }
                .into();
                Some(q)
            })
            .take(4)
            .collect();
        let say_now = thought.say_now.trim().to_string();
        if nb.queue.is_empty() {
            if !say_now.is_empty() {
                nb.queue.push(Intention { what: say_now.clone(), urgency: "soon".into() });
            } else {
                for b in &nb.bring_up {
                    nb.queue.push(Intention { what: b.clone(), urgency: "lull".into() });
                }
            }
        }
        self.mem.set_state("board", &serde_json::to_string(&nb)?).await?;

        let mut new_mood = mood.apply(&thought.mood, &self.mood_cfg, wall());
        new_mood.session = self.session.clone();
        self.mem.set_state("mood", &serde_json::to_string(&new_mood)?).await?;

        let mut saved = vec![];
        let source = recent.iter().rev().find(|r| r.speaker == "user").map(|r| r.id);
        for f in cap(&thought.facts, 5) {
            let emb = self.embed(&f).await?;
            let (id, merged) = self.mem.upsert_fact(&f, &emb, source, self.cfg.fact_merge_distance).await?;
            saved.push(json!({"id": id, "text": f, "merged": merged}));
        }

        for op in thought.opinions {
            let topic = op.topic.trim();
            let stance = op.stance.trim();
            if topic.is_empty() || stance.is_empty() {
                continue;
            }
            let emb = self.embed(&format!("{topic}: {stance}")).await?;
            let id = self
                .mem
                .upsert_opinion(topic, stance, op.valence, op.confidence, op.reason.trim(), source, &emb)
                .await?;
            self.bus.publish(Event::new(
                OPINION_UPDATE,
                json!({"id": id, "topic": topic, "stance": stance, "valence": op.valence}),
            ));
        }

        for g in thought.goal_updates {
            let title = g.title.trim();
            if title.is_empty() {
                continue;
            }
            let status = if g.status.trim().is_empty() { "active" } else { g.status.trim() };
            let id = self
                .mem
                .upsert_goal(title, g.why.trim(), status, g.priority, g.next_step.trim())
                .await?;
            self.bus.publish(Event::new(
                GOAL_UPDATE,
                json!({"id": id, "title": title, "status": status, "priority": g.priority, "next_step": g.next_step.trim()}),
            ));
        }

        // Thinker reflects on conversation/screen content which may be untrusted,
        // so thinker-originated computer and avatar actions default to untrusted.
        if !thought.actions.is_empty() {
            self.runner.run(thought.actions, false).await?;
        }
        for cmd in &thought.avatar {
            let _ = self.avatar.apply(cmd, false).await;
        }

        if let Err(e) = self.summarizer.maybe_summarize(false).await {
            self.error("summarizer", &e);
        }

        self.bus.publish(Event::new(
            THOUGHT,
            json!({
                "trigger": "after_exchange",
                "goal": nb.goal, "why": nb.why, "plan": nb.plan, "notes": nb.notes, "bring_up": nb.bring_up,
                "queue": nb.queue,
                "goal_changed": nb.goal != board.goal,
                "facts": saved,
                "mood": new_mood,
                "secs": round3(t.elapsed().as_secs_f64()),
            }),
        ));
        Ok(())
    }
}

struct AuditMeta {
    key: String,
    source: &'static str,
    uids: Vec<u64>,
    speaker: SpeakerTag,
}

struct PromptContext {
    opinions: Vec<OpinionHit>,
    episode: Option<EpisodeRow>,
    goals: Vec<GoalRow>,
    delivery_hint: &'static str,
}

fn append_cognitive_context(s: &mut String, ctx: &PromptContext) {
    if !ctx.opinions.is_empty() {
        s.push_str("\n## Your opinions\n");
        for o in &ctx.opinions {
            s.push_str(&format!("- {}: {} (valence {:+.2})\n", o.topic, o.stance, o.valence));
        }
    }
    if let Some(ep) = &ctx.episode {
        s.push_str(&format!("\n## Last episode\n{}\n", ep.summary));
        if !ep.open_threads.is_empty() {
            s.push_str(&format!("Open threads: {}\n", ep.open_threads.join("; ")));
        }
    }
    if !ctx.goals.is_empty() {
        s.push_str("\n## Active goals\n");
        for g in &ctx.goals {
            s.push_str(&format!("- [p{}] {}: {}\n", g.priority, g.title, g.next_step));
        }
    }
}

/// Returns the unspoken tail of a planned reply after `spoken_plain` words were heard.
fn unspoken_tail(planned_plain: &str, spoken_plain: &str) -> String {
    let planned: Vec<&str> = planned_plain.split_whitespace().collect();
    let spoken_count = spoken_plain.split_whitespace().count();
    if spoken_count >= planned.len() {
        return String::new();
    }
    planned[spoken_count..]
        .join(" ")
        .trim_start_matches(|c: char| matches!(c, ',' | '.' | ';' | ':'))
        .trim()
        .to_string()
}

fn has_hard_topic_stop(text: &str) -> bool {
    let lower = text.to_lowercase();
    if lower.contains("never mind") || lower.contains("new topic") {
        return true;
    }
    text.split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase())
        .any(|w| matches!(w.as_str(), "stop" | "shut" | "nevermind" | "anyway" | "forget" | "switch"))
}

fn dynamic_wait_s(idle_s: f64, urgency: &str, fast_cadence: bool, last_words: usize, energy: f32) -> f64 {
    let base = if urgency == "soon" { idle_s * 0.65 } else { idle_s };
    if fast_cadence && energy >= 0.50 {
        base * 0.80
    } else if (last_words > 0 && last_words <= 2) || energy < 0.35 {
        base * 2.20
    } else {
        base
    }
}

/// Formats a stored turn for prompt history, marking interrupted AI replies clearly.
fn format_turn_text(r: &crate::memory::TurnRow) -> String {
    let body = if r.speaker == "ai" && r.interrupted && !r.text.trim().is_empty() {
        format!("{} [cut off when they spoke]", r.text)
    } else {
        r.text.clone()
    };
    if r.speaker != "ai" && !r.speaker_name.is_empty() {
        format!("[{} via {}]: {body}", r.speaker_name, r.channel)
    } else {
        body
    }
}

/// Appends a turn to prompt history while coalescing consecutive user turns so the LLM
/// does not lose earlier lines when turns were cancelled before Nova spoke.
fn push_history_msg(msgs: &mut Vec<Msg>, role_ai: bool, text: String) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }
    if !role_ai {
        if let Some(last) = msgs.last_mut().filter(|m| m.role == "user") {
            last.content.push('\n');
            last.content.push_str(trimmed);
            return;
        }
        msgs.push(Msg::user(trimmed));
    } else {
        msgs.push(Msg::assistant(trimmed));
    }
}

/// What will actually be heard: the script's lines without sound tags.
pub fn plain_text(s: &Script) -> String {
    let joined = s.lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join(" ");
    plain_text_str(&joined)
}

fn format_age(secs: f64) -> String {
    if secs < 60.0 {
        "just now".into()
    } else if secs < 3600.0 {
        format!("{}m ago", (secs / 60.0).round() as u64)
    } else if secs < 86_400.0 {
        format!("{}h ago", (secs / 3600.0).round() as u64)
    } else {
        format!("{}d ago", (secs / 86_400.0).round() as u64)
    }
}

fn infer_line_expression(emotion: &str, text: &str) -> String {
    let trimmed = emotion.trim().to_ascii_lowercase();
    if !trimmed.is_empty() && trimmed != "neutral" {
        return trimmed;
    }
    let low = plain_text_str(text).to_ascii_lowercase();
    if low.contains("haha") || low.contains("lmao") || low.contains("lmfao") || low.contains("[laughs]") || low.contains("[chuckles]") || low.contains("[giggles]") {
        "happy".into()
    } else if low.contains('!') || ["hell yeah", "let's go", "sick", "wild", "insane"].iter().any(|w| low.contains(w)) {
        "excited".into()
    } else if ["wtf", "bullshit", "annoying", "mid-answer", "cut me off", "stop"].iter().any(|w| low.contains(w)) {
        "annoyed".into()
    } else if ["wait", "hold up", "seriously?", "what?!", "really?"].iter().any(|w| low.contains(w)) || low.contains("[gasps]") {
        "surprised".into()
    } else if low.contains('?') {
        if low.contains("why") || low.contains("how") {
            "surprised".into()
        } else if low.contains("you") {
            "teasing".into()
        } else {
            "calm".into()
        }
    } else {
        "neutral".into()
    }
}

fn infer_line_gesture(emotion: &str, plain: &str) -> Option<&'static str> {
    let words: Vec<&str> = plain.split_whitespace().collect();
    if words.len() < 2 {
        return None;
    }
    let low = plain.to_ascii_lowercase();
    let has_word = |w: &str| {
        words
            .iter()
            .any(|tok| tok.trim_matches(|c: char| !c.is_ascii_alphanumeric()).eq_ignore_ascii_case(w))
    };
    if ["hey", "hi", "yo", "hello", "welcome"].iter().any(|w| has_word(w)) {
        return Some("wave");
    }
    if ["dance", "dancing", "groove", "riverdance", "moves"].iter().any(|w| has_word(w)) {
        return Some("dance");
    }
    if has_word("gg") || ["clutch", "undefeated", "easy win"].iter().any(|w| low.contains(w))
        || (emotion == "excited" && low.contains("let's go"))
    {
        return Some("victory");
    }
    if matches!(emotion, "excited" | "happy")
        && ((has_word("hell") && has_word("yeah"))
            || has_word("hype")
            || (has_word("fuck") && has_word("yeah")))
    {
        return Some("cheer");
    }
    if matches!(emotion, "happy" | "excited" | "teasing")
        && (has_word("lmao") || has_word("lmfao") || has_word("dying"))
    {
        return Some("laugh_hard");
    }
    if has_word("stretch") || has_word("sleepy") || low.contains("long day") {
        return Some("stretch");
    }
    if matches!(emotion, "sad" | "annoyed")
        && (has_word("rigged") || has_word("pain") || has_word("cursed"))
    {
        return Some("slump");
    }
    if ["nope", "nah", "never", "bullshit"].iter().any(|w| has_word(w)) || low.contains("no way") {
        return Some("shake");
    }
    if matches!(emotion, "teasing" | "annoyed" | "angry" | "excited")
        && (has_word("you") || low.contains("you're") || has_word("your"))
    {
        return Some("point");
    }
    if low.contains('?')
        || ["what", "who", "why", "how", "wait", "hold"].iter().any(|w| has_word(w))
    {
        return Some(if words.len() % 2 == 0 { "think" } else { "shrug" });
    }
    if ["alright", "yeah", "sure", "fair", "okay", "right"].iter().any(|w| has_word(w)) {
        return Some("nod");
    }
    match emotion {
        "happy" | "excited" => Some("nod"),
        "teasing" => Some("point"),
        "annoyed" | "angry" => Some("scoff"),
        "sad" => Some("sigh"),
        "surprised" => Some("gasp"),
        "shy" => Some("think"),
        _ => Some("nod"),
    }
}

fn recent_style_nudge(recent: &[TurnRow]) -> String {
    let ai_turns: Vec<&TurnRow> = recent.iter().rev().filter(|r| r.speaker == "ai").take(3).collect();
    if ai_turns.is_empty() {
        return String::new();
    }
    let mut openers = Vec::new();
    for r in &ai_turns {
        let words: Vec<&str> = r.text.split_whitespace().take(2).collect();
        if !words.is_empty() {
            openers.push(format!("\"{}\"", words.join(" ")));
        }
    }
    let recent_q = ai_turns.iter().take(2).filter(|r| r.text.trim_end().ends_with('?')).count();
    let mut out = String::from("\n## Anti-repetition check\n");
    if !openers.is_empty() {
        out.push_str(&format!("- Do NOT start with your recent openers ({}). Pick a fresh opening.\n", openers.join(", ")));
    }
    if recent_q > 0 {
        out.push_str("- Your last reply ended with a question, so end THIS reply with a statement, joke, or observation (no trailing '?').\n");
    }
    out
}

fn speaker_static_system(persona: &str) -> String {
    let audio_tags = AUDIO_TAGS.iter().map(|t| format!("[{t}]")).collect::<Vec<_>>().join(", ");
    format!(
        "You are the character below, live on a voice call. Stay in character.\n\n{persona}\n\n\
         Talk directly to what they just said like a real friend on Discord, with varied energy and comedic range. \
         Play along with bits and dares, swear naturally when it fits, and never sound hedged, preachy, or like corporate support.\n\
         \n## How to answer\n\
         Their words come from speech-to-text, so expect missing punctuation and misheard words.\n\
         Output EXACTLY two lines:\n\
         MOOD: <emotion> | <valence_delta> | <energy_delta> | <1-word mood>\n\
         <your spoken reply only: one short conversational beat, no markdown or emoji>\n\
         - Anti-template rules: NEVER open by repeating or echoing their words back as a question. Do NOT end every reply with a question; let a simple answer stand. Skip canned comparisons, GPU jokes and explanations of your delivery. When they give feedback, show the change immediately. Vary your sentence openings every turn (avoid crutch words like Bro, Nah, Alright, Oh).\n\
         - Inline vocal tags (place right before the words they color): {audio_tags}. Use at most 1 when laughing, scoffing, or sarcastic. NEVER put spoken words or swear words inside brackets: write plain `fuck`, never `[fuck]`.\n\
         - Body language cues: place cues just before the words they emphasize. Let the gesture change with the idea. Leave room for stillness. Use {{gesture:present}} to offer an idea, {{gesture:dismiss}} to wave it off, or {{gesture:shrug}}, {{gesture:point}}, {{gesture:nod}}, {{gesture:shake}}, {{gesture:laugh}}, {{gesture:think}}, {{gesture:wave}}, {{gesture:scoff}}, {{gesture:sigh}}, {{gesture:gasp}}, {{look:away}}, or {{look:camera}}. For standout moments use big emotes: {{gesture:dance}}, {{gesture:victory}}, {{gesture:cheer}}, {{gesture:laugh_hard}}, {{gesture:stretch}}, or {{gesture:slump}}. Use {{face:<emotion>}} inline whenever her expression pivots mid-reply.\n\
         - Pick an expressive <emotion> matching her actual attitude (teasing, happy, excited, annoyed, surprised, angry, sad, shy, calm); only use neutral for flat filler.\n\
         - Mood proportionality: normal chat uses 0.0 deltas; helpful feedback can be met with curiosity or agreement. Save defensive reactions for genuine hostility; genuine laughs or hype raise it (+0.08 to +0.20).\n\
         - emotion must be one of: {}",
        EMOTIONS.join(", "),
    )
}

#[allow(clippy::too_many_arguments)]
fn speaker_turn_context(
    mood: &Mood,
    board: &Board,
    facts: &[Hit],
    past: &[Hit],
    skills: &[(String, String)],
    ctx: &PromptContext,
    interrupted: Option<&InterruptedSpeech>,
    situation_block: &str,
) -> String {
    let mut s = format!(
        "{situation_block}\n\
         ## Right now\nYour mood: {}. Delivery: {}. Let it colour how you speak; don't announce it.\n",
        mood.describe(),
        ctx.delivery_hint,
    );
    s.push_str("\n## Where you want this conversation to go\n");
    if board.goal.is_empty() {
        s.push_str("You haven't settled on anything yet: get a feel for what they're up to.\n");
    } else {
        s.push_str(&format!("Goal: {}", board.goal));
        if !board.why.is_empty() {
            s.push_str(&format!(" (because {})", board.why));
        }
        s.push('\n');
        board.plan.iter().for_each(|p| s.push_str(&format!("- next: {p}\n")));
    }
    if !board.notes.is_empty() {
        s.push_str("\nNotes from your own thinking:\n");
        board.notes.iter().for_each(|n| s.push_str(&format!("- {n}\n")));
    }
    let weave: Vec<&str> = board
        .queue
        .iter()
        .filter(|q| q.urgency == "weave")
        .map(|q| q.what.as_str())
        .collect();
    if !weave.is_empty() {
        s.push_str("\nOptional threads to weave in if relevant (never force):\n");
        weave.iter().for_each(|b| s.push_str(&format!("- {b}\n")));
    } else if !board.bring_up.is_empty() {
        s.push_str("\nOptional topics for lulls (only if a lull fits, never force):\n");
        board.bring_up.iter().for_each(|b| s.push_str(&format!("- {b}\n")));
    }
    if let Some(ir) = interrupted {
        s.push_str(&format!(
            "\n## Unfinished thought you got cut off mid-sentence on\n\
             You had just said: \"{}\" and were about to finish with: \"{}\".\n\
             React naturally to their interjection first in a short clause, then finish or riff on \"{}\" right after.\n",
            ir.spoken, ir.remainder, ir.remainder
        ));
    }
    if !facts.is_empty() {
        s.push_str("\n## What you remember (\"I\" = you, \"the user\" = them)\n");
        facts.iter().for_each(|h| s.push_str(&format!("- {}\n", h.text)));
    }
    if !past.is_empty() {
        let now = wall();
        s.push_str("\n## Recalled from previous sessions (background memory only, NOT said in this call)\n");
        past.iter().for_each(|h| {
            let who = if h.speaker.as_deref() == Some("ai") { "you said" } else { "they said" };
            let age = h.wall.map(|w| format_age((now - w).max(0.0))).unwrap_or_else(|| "earlier".into());
            s.push_str(&format!("- ({age}) {who}: \"{}\"\n", h.text));
        });
    }
    append_cognitive_context(&mut s, ctx);
    for (name, body) in skills {
        s.push_str(&format!("\n## Skill: {name}\n{body}\n"));
    }
    s
}

fn thinker_system(persona: &str, ctx: &PromptContext, situation_block: &str) -> String {
    let mut s = format!(
        "You are the inner voice of the character below: the slower, thoughtful part of her mind. Another \
part of her (the speaker) talks out loud in real time, guided by the working memory you keep. You never \
talk to the person directly.\n\n{persona}\n\n\
{situation_block}\n\
## Delivery tone\n{}\n",
        ctx.delivery_hint,
    );
    append_cognitive_context(&mut s, ctx);
    s.push_str(
        "\n## Your job\n\
Think about the conversation and return her updated working memory:\n\
- goal: what matters in this exchange. Drop a bit when the other person moves on.\n\
- why: one short phrase.\n\
- plan: the next natural response. A brief reaction can be enough.\n\
- notes: up to 4 short notes for the speaker about tone, callbacks and explicit feedback. \
Nova has a live 3D VRM avatar body and expressive voice on stage: when asked to emote, make a face, pose, or dance, tell the speaker to commit physically with emotion and gesture tags instead of claiming she has no body. \
Match the pace of the conversation. When given feedback, demonstrate the change immediately.\n\
- queue: up to 4 ordered intentions `[{\"what\":\"...\",\"urgency\":\"soon|lull|weave\"}]` (add, reorder, or drop stale items; \
\"soon\" for quick follow-ups, \"lull\" for quiet moments, \"weave\" to work into the next normal reply).\n\
- bring_up: up to 3 weird thoughts, hot takes, or callbacks.\n\
- facts: lasting facts worth remembering weeks from now. Never save obvious speech-to-text mishearings \
as names or nicknames unless explicitly confirmed, and if they corrected a mishearing, do not save the mistake.\n\
- mood: shift mood honestly with the vibe. valence_delta and energy_delta between -0.25 and 0.25 \
(negative when roasted, ignored, or criticized; positive when hyped or entertained; 0 when neutral); label is one word; \
reason a short phrase.\n\n\
Return only JSON: {\"goal\":\"\",\"why\":\"\",\"plan\":[],\"notes\":[],\"queue\":[],\"bring_up\":[],\"facts\":[],\
\"mood\":{\"valence_delta\":0,\"energy_delta\":0,\"label\":\"\",\"reason\":\"\"}}",
    );
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::embed::FakeEmbed;
    use crate::events::OPERATOR_DECISION;
    use crate::llm::FakeLlm;

    struct Setup {
        brain: Arc<Brain>,
        bus: Bus,
        mem: Arc<Memory>,
        prompts: Arc<Mutex<Vec<String>>>,
        _dir: tempfile::TempDir,
    }

    async fn setup(cfg: BrainConfig) -> Setup {
        let dir = tempfile::tempdir().unwrap();
        let mem = Arc::new(Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap());
        let skills = dir.path().join("skills");
        std::fs::create_dir(&skills).unwrap();
        std::fs::write(skills.join("a.md"), "---\nname: core\ndescription: rules\nalways: true\n---\nBe nice.").unwrap();
        let prompts = Arc::new(Mutex::new(vec![]));
        let p = prompts.clone();
        let speaker = FakeLlm(move |msgs: &[Msg], _| {
            let sys = msgs.iter().filter(|m| m.role == "system").map(|m| m.content.as_str()).collect::<Vec<_>>().join("\n\n");
            p.lock().unwrap().push(sys);
            let last = &msgs.last().unwrap().content;
            if last.starts_with("(Nobody") {
                r#"{"lines":[{"emotion":"calm","text":"So, how's the build going?"}]}"#.into()
            } else {
                r#"{"lines":[{"emotion":"happy","text":"Nice to meet you, Sam! <laugh>"}]}"#.into()
            }
        });
        let thinker = FakeLlm(|msgs: &[Msg], _| {
            assert!(msgs[0].content.contains("inner voice"));
            let quiet = msgs[1].content.contains("gone quiet");
            json!({
                "goal": "find out what Sam is building", "why": "curious", "plan": ["ask about the project"],
                "notes": ["keep it short"], "bring_up": ["the build"], "facts": ["The user's name is Sam."],
                "mood": {"valence_delta": 0.5, "energy_delta": 0.0, "label": "curious", "reason": "new person"},
                "say_now": if quiet { "ask how the build is going" } else { "" },
            })
            .to_string()
        });
        let bus = Bus::new();
        let cfg = BrainConfig { skills_dir: skills.to_str().unwrap().into(), ..cfg };
        let brain = Brain::new(cfg, MoodConfig::default(), Arc::new(speaker), Arc::new(thinker), Arc::new(FakeEmbed), mem.clone(), "s1".into(), bus.clone());
        Setup { brain, bus, mem, prompts, _dir: dir }
    }

    async fn wait_for(rx: &mut broadcast::Receiver<Event>, kind: &str) -> Event {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let e = rx.recv().await.unwrap();
                if e.kind == kind {
                    return e;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no {kind} event"))
    }

    fn quiet() -> BrainConfig {
        BrainConfig { turn_gap_ms: 50, proactive: false, ..Default::default() }
    }

    #[tokio::test]
    async fn mute_generation_drops_buffered_and_late_finals_but_not_fresh_input() {
        let s = setup(BrainConfig { turn_gap_ms: 250, proactive: false, ..Default::default() }).await;
        let dir = tempfile::tempdir().unwrap();
        let store = crate::mute::MuteStore::open(dir.path().join("mutes.json")).unwrap();
        let gate = store.input_gate(crate::mute::MuteRoute::LocalInput).unwrap();
        let brain = s.brain.with_input_gate(gate);
        let mut rx = s.bus.subscribe();
        tokio::spawn(brain.run(s.bus.subscribe()));
        s.bus.publish(Event::new(FINAL_TEXT, json!({"utterance_id":1,"text":"old queued", "mute_generation":0})));
        tokio::time::sleep(Duration::from_millis(40)).await;
        store.set(crate::mute::MuteRoute::LocalInput, true).unwrap();
        store.set(crate::mute::MuteRoute::LocalInput, false).unwrap();
        s.bus.publish(Event::new(FINAL_TEXT, json!({"utterance_id":2,"text":"late old", "mute_generation":0})));
        let stale = tokio::time::timeout(Duration::from_millis(450), async {
            loop { let event = rx.recv().await.unwrap(); if event.kind == USER_TURN { return event; } }
        }).await;
        assert!(stale.is_err(), "old input escaped mute transition");
        s.bus.publish(Event::new(FINAL_TEXT, json!({"utterance_id":3,"text":"fresh input", "mute_generation":2})));
        assert_eq!(wait_for(&mut rx, USER_TURN).await.text(), "fresh input");
    }

    #[tokio::test]
    async fn muting_an_inactive_input_does_not_discard_active_turn() {
        let s = setup(BrainConfig { turn_gap_ms: 150, proactive: false, ..Default::default() }).await;
        let dir = tempfile::tempdir().unwrap();
        let store = crate::mute::MuteStore::open(dir.path().join("mutes.json")).unwrap();
        let brain = s.brain.with_input_gate(store.input_gate(crate::mute::MuteRoute::LocalInput).unwrap());
        let mut rx = s.bus.subscribe();
        tokio::spawn(brain.run(s.bus.subscribe()));
        s.bus.publish(Event::new(FINAL_TEXT, json!({"utterance_id":1,"text":"local speech", "mute_generation":0})));
        tokio::time::sleep(Duration::from_millis(30)).await;
        store.set(crate::mute::MuteRoute::MumbleInput, true).unwrap();
        assert_eq!(wait_for(&mut rx, USER_TURN).await.text(), "local speech");
    }

    #[tokio::test]
    async fn pending_typed_turn_survives_active_input_mute() {
        let s = setup(BrainConfig { turn_gap_ms: 100, proactive: false, ..Default::default() }).await;
        let dir = tempfile::tempdir().unwrap();
        let store = crate::mute::MuteStore::open(dir.path().join("mutes.json")).unwrap();
        let brain = s.brain.with_input_gate(store.input_gate(crate::mute::MuteRoute::LocalInput).unwrap());
        let mut rx = s.bus.subscribe();
        tokio::spawn(brain.run(s.bus.subscribe()));
        // An open mic segment holds the typed turn pending until the transition.
        s.bus.publish(Event::new(VOICE_START, json!({"utterance_id":1,"mute_generation":0})));
        s.bus.publish(Event::new(TYPED_TEXT, json!({"text":"typed survives"})));
        tokio::time::sleep(Duration::from_millis(30)).await;
        store.set(crate::mute::MuteRoute::LocalInput, true).unwrap();
        store.set(crate::mute::MuteRoute::LocalInput, false).unwrap();
        assert_eq!(wait_for(&mut rx, USER_TURN).await.text(), "typed survives");
    }

    struct DelayedSpeaker {
        started: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
    }
    impl Llm for DelayedSpeaker {
        fn chat(&self, _: Vec<Msg>, _: bool) -> futures::future::BoxFuture<'_, Result<crate::llm::ChatReply>> {
            Box::pin(async move {
                self.started.notify_one();
                self.release.notified().await;
                Ok(crate::llm::ChatReply { text: r#"{"lines":[{"emotion":"happy","text":"delayed reply"}]}"#.into(), ..Default::default() })
            })
        }
    }

    #[tokio::test]
    async fn call_acknowledgments_do_not_replace_an_unspoken_answer() {
        for acknowledgment in ["thank you", "yes"] {
            let mut s = setup(BrainConfig { turn_gap_ms: 40, proactive: false, ..Default::default() }).await;
            let started = Arc::new(tokio::sync::Notify::new());
            let release = Arc::new(tokio::sync::Notify::new());
            Arc::get_mut(&mut s.brain).unwrap().speaker = Arc::new(DelayedSpeaker { started: started.clone(), release: release.clone() });
            let brain = s.brain
                .with_operator(OperatorConfig { backend: "local".into(), ..Default::default() })
                .with_voice(Arc::new(crate::voice::FakeTts::new(Duration::from_millis(5))),
                    VoiceConfig { enabled: true, filler_after_ms: 30_000, ..Default::default() });
            let mut rx = s.bus.subscribe();
            tokio::spawn(brain.run(s.bus.subscribe()));
            let guest = SpeakerTag::mumble_guest();
            s.bus.publish(Event::new(FINAL_TEXT, json!({"utterance_id": 1, "text": "Nova, how are you?", "speaker": guest})));
            assert_eq!(wait_for(&mut rx, USER_TURN).await.text(), "Nova, how are you?");
            tokio::time::timeout(Duration::from_secs(2), started.notified()).await.unwrap();
            s.bus.publish(Event::new(FINAL_TEXT, json!({"utterance_id": 2, "text": acknowledgment, "speaker": SpeakerTag::mumble_guest()})));
            tokio::time::sleep(Duration::from_millis(150)).await;
            while let Ok(event) = rx.try_recv() {
                assert!(!matches!(event.kind.as_str(), TURN_CANCEL | USER_TURN), "acknowledgment triggered {}", event.kind);
            }
            release.notify_one();
            let end = wait_for(&mut rx, SPEECH_END).await;
            assert_eq!(end.data["spoken_text"], "delayed reply");
            assert_eq!(end.data["interrupted"], false);
            s.bus.publish(Event::new(SESSION_END, json!({})));
        }
    }

    #[tokio::test]
    async fn explicit_call_followup_and_stop_can_interrupt_an_unspoken_answer() {
        for stop in [false, true] {
            let mut s = setup(BrainConfig { turn_gap_ms: 30, proactive: false, ..Default::default() }).await;
            let started = Arc::new(tokio::sync::Notify::new());
            Arc::get_mut(&mut s.brain).unwrap().speaker = Arc::new(DelayedSpeaker { started: started.clone(), release: Arc::new(tokio::sync::Notify::new()) });
            let brain = s.brain.with_operator(OperatorConfig { backend: "local".into(), ..Default::default() });
            let mut rx = s.bus.subscribe();
            tokio::spawn(brain.run(s.bus.subscribe()));
            s.bus.publish(Event::new(FINAL_TEXT, json!({"utterance_id": 1, "text": "Nova, how are you?", "speaker": SpeakerTag::mumble_guest()})));
            wait_for(&mut rx, USER_TURN).await;
            tokio::time::timeout(Duration::from_secs(2), started.notified()).await.unwrap();
            let text = if stop { "Nova, please stop" } else { "Nova, answer a different question" };
            s.bus.publish(Event::new(FINAL_TEXT, json!({"utterance_id": 2, "text": text, "speaker": SpeakerTag::mumble_guest()})));
            let cancel = wait_for(&mut rx, TURN_CANCEL).await;
            assert_eq!(cancel.data["reason"], if stop { "barge_in" } else { "superseded" });
            if !stop { assert_eq!(wait_for(&mut rx, USER_TURN).await.text(), text); }
            s.bus.publish(Event::new(SESSION_END, json!({})));
        }
    }

    #[tokio::test]
    async fn queued_typed_turn_survives_separate_mute_transitions_and_more_typing() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::mute::MuteStore::open(dir.path().join("mutes.json")).unwrap();
        let gate = store.input_gate(crate::mute::MuteRoute::LocalInput).unwrap();
        let mem = Arc::new(Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap());
        let started = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let bus = Bus::new();
        let mut rx = bus.subscribe();
        let brain = Brain::new(
            BrainConfig { turn_gap_ms: 10, proactive: false, skills_dir: dir.path().join("skills").to_string_lossy().into(), ..Default::default() },
            MoodConfig::default(), Arc::new(DelayedSpeaker { started: started.clone(), release: release.clone() }),
            Arc::new(FakeLlm(|_, _| "{}".into())), Arc::new(FakeEmbed), mem, "s".into(), bus.clone(),
        ).with_input_gate(gate);
        tokio::spawn(brain.run(bus.subscribe()));
        bus.publish(Event::new(TYPED_TEXT, json!({"text":"first active"})));
        assert_eq!(wait_for(&mut rx, USER_TURN).await.text(), "first active");
        tokio::time::timeout(Duration::from_secs(5), started.notified()).await.expect("speaker did not start");
        bus.publish(Event::new(TYPED_TEXT, json!({"text":"queued first"})));
        tokio::time::sleep(Duration::from_millis(50)).await;
        store.set(crate::mute::MuteRoute::LocalInput, true).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        store.set(crate::mute::MuteRoute::LocalInput, false).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        bus.publish(Event::new(TYPED_TEXT, json!({"text":"queued second"})));
        tokio::time::sleep(Duration::from_millis(50)).await;
        release.notify_one();
        assert_eq!(wait_for(&mut rx, USER_TURN).await.text(), "queued first queued second");
        bus.publish(Event::new(SESSION_END, json!({})));
    }

    #[tokio::test]
    async fn mute_cancels_dispatched_mic_llm_but_does_not_cancel_typed_llm() {
        for is_mic in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let store = crate::mute::MuteStore::open(dir.path().join("mutes.json")).unwrap();
            let gate = store.input_gate(crate::mute::MuteRoute::LocalInput).unwrap();
            let mem = Arc::new(Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap());
            let started = Arc::new(tokio::sync::Notify::new());
            let release = Arc::new(tokio::sync::Notify::new());
            let bus = Bus::new();
            let mut rx = bus.subscribe();
            let brain = Brain::new(
                BrainConfig { turn_gap_ms: 10, proactive: false, skills_dir: dir.path().join("skills").to_string_lossy().into(), ..Default::default() },
                MoodConfig::default(), Arc::new(DelayedSpeaker { started: started.clone(), release: release.clone() }),
                Arc::new(FakeLlm(|_, _| "{}".into())), Arc::new(FakeEmbed), mem, "s".into(), bus.clone(),
            ).with_input_gate(gate);
            tokio::spawn(brain.run(bus.subscribe()));
            if is_mic {
                bus.publish(Event::new(FINAL_TEXT, json!({"utterance_id":1,"text":"mic input","mute_generation":0})));
            } else {
                bus.publish(Event::new(TYPED_TEXT, json!({"text":"typed input"})));
            }
            tokio::time::timeout(Duration::from_secs(5), started.notified()).await.expect("speaker did not start");
            store.set(crate::mute::MuteRoute::LocalInput, true).unwrap();
            store.set(crate::mute::MuteRoute::LocalInput, false).unwrap();
            release.notify_one();
            let reply = tokio::time::timeout(Duration::from_millis(800), async {
                loop { let event = rx.recv().await.unwrap(); if event.kind == REPLY { return event; } }
            }).await;
            assert_eq!(reply.is_ok(), !is_mic, "mute should cancel only the mic-originated turn");
            bus.publish(Event::new(SESSION_END, json!({})));
        }
    }

    #[tokio::test]
    async fn kill_switch_stops_motion_outside_speech() {
        let s = setup(quiet()).await;
        let mut rx = s.bus.subscribe();
        let kill = s.brain.kill_switch();
        let dry = Arc::new(DryRunAvatar::new());
        let brain = s.brain.with_avatar(AvatarRig::new(dry.clone(), kill.clone(), s.bus.clone()));
        tokio::spawn(brain.run(s.bus.subscribe()));
        s.bus.publish(Event::new(TYPED_TEXT, json!({"text": "hello"})));
        wait_for(&mut rx, REPLY).await;
        kill.trip();
        wait_for(&mut rx, TURN_CANCEL).await;
        wait_for(&mut rx, crate::events::SPEECH_VISEME).await;
        assert!(dry.recorded_commands().contains(&AvatarCmd::Move { forward: 0.0, strafe: 0.0, turn: 0.0 }));
    }

    #[tokio::test]
    async fn released_performance_strips_cues_and_kill_silences_playback() {
        let s = setup(quiet()).await;
        let mut rx = s.bus.subscribe();
        let dry = Arc::new(DryRunAvatar::new());
        let tts = Arc::new(crate::voice::FakeTts::new(Duration::from_secs(2)));
        let kill = s.brain.kill_switch();
        let brain = s.brain.with_avatar(AvatarRig::new(dry.clone(), kill.clone(), s.bus.clone()))
            .with_voice(tts.clone(), VoiceConfig::default());
        let (script, _) = script::fallback("{gesture:nod} [gasps] hello {look:camera}");
        let task = tokio::spawn(async move { brain.speak_released("test", script).await });
        let reply = wait_for(&mut rx, REPLY).await;
        assert_eq!(reply.data["text"], "hello");
        assert_eq!(reply.data["lines"][0]["text"], "[gasps] hello");
        let frame = wait_for(&mut rx, crate::events::SPEECH_VISEME).await;
        assert_eq!(frame.data["viseme"], "ee");
        assert_eq!(tts.logged(), ["[gasps] hello"]);
        kill.trip();
        let reset = wait_for(&mut rx, crate::events::SPEECH_VISEME).await;
        assert_eq!(reset.data["viseme"], "neutral");
        let end = wait_for(&mut rx, SPEECH_END).await;
        assert_eq!(end.data["interrupted"], true);
        task.await.unwrap().unwrap();
        let commands = dry.recorded_commands();
        assert!(commands.contains(&AvatarCmd::Gesture { name: "nod".into() }));
        assert!(commands.contains(&AvatarCmd::Gesture { name: "gasp".into() }));
        assert!(commands.contains(&AvatarCmd::Gaze { x: 0.0, y: 0.0 }));
        assert_eq!(commands.last(), Some(&AvatarCmd::Speaking { on: false }));
    }

    #[tokio::test]
    async fn speaker_replies_then_thinker_sets_goal_facts_and_small_mood_change() {
        let s = setup(quiet()).await;
        let mut rx = s.bus.subscribe();
        tokio::spawn(s.brain.clone().run(s.bus.subscribe()));
        s.bus.publish(Event::new(FINAL_TEXT, json!({"utterance_id": 1, "text": "hi my name is"})));
        s.bus.publish(Event::new(FINAL_TEXT, json!({"utterance_id": 2, "text": "Sam"})));
        let turn = wait_for(&mut rx, USER_TURN).await;
        assert_eq!(turn.data["text"], "hi my name is Sam");
        let reply = wait_for(&mut rx, REPLY).await;
        assert_eq!(reply.data["text"], "Nice to meet you, Sam!");
        assert_eq!(reply.data["proactive"], false);
        let thought = wait_for(&mut rx, THOUGHT).await;
        assert_eq!(thought.data["goal"], "find out what Sam is building");
        assert_eq!(thought.data["facts"][0]["text"], "The user's name is Sam.");
        // Thinker asked for +0.5; mood moves at most max_step (0.1).
        let v = thought.data["mood"]["valence"].as_f64().unwrap();
        assert!((v - (MoodConfig::default().baseline_valence as f64 + 0.1)).abs() < 1e-3, "valence {v}");
        assert_eq!(s.mem.fact_count().await.unwrap(), 1);

        // The next reply is steered by the board.
        s.bus.publish(Event::new(TYPED_TEXT, json!({"text": "cool"})));
        wait_for(&mut rx, REPLY).await;
        let last_prompt = s.prompts.lock().unwrap().last().unwrap().clone();
        assert!(last_prompt.contains("Goal: find out what Sam is building"));
        assert!(last_prompt.contains("- keep it short"));
    }

    #[tokio::test]
    async fn speaks_on_its_own_after_silence_once() {
        let s = setup(BrainConfig { turn_gap_ms: 30, proactive: true, idle_s: 0.3, proactive_cooldown_s: 0.0, ..Default::default() }).await;
        let mut rx = s.bus.subscribe();
        tokio::spawn(s.brain.clone().run(s.bus.subscribe()));
        s.bus.publish(Event::new(TYPED_TEXT, json!({"text": "hi, I'm Sam"})));
        assert_eq!(wait_for(&mut rx, REPLY).await.data["proactive"], false);
        let own = wait_for(&mut rx, REPLY).await;
        assert_eq!(own.data["proactive"], true);
        assert_eq!(own.data["text"], "So, how's the build going?");
        // Having spoken on its own, it waits for the user instead of talking again.
        let again = tokio::time::timeout(Duration::from_millis(1200), async {
            loop {
                let e = rx.recv().await.unwrap();
                if e.kind == REPLY {
                    return e;
                }
            }
        })
        .await;
        assert!(again.is_err(), "spoke twice without the user answering");
    }

    #[tokio::test]
    async fn waits_while_user_is_still_speaking() {
        let s = setup(BrainConfig { turn_gap_ms: 30, proactive: false, ..Default::default() }).await;
        let mut rx = s.bus.subscribe();
        tokio::spawn(s.brain.clone().run(s.bus.subscribe()));
        s.bus.publish(Event::new(FINAL_TEXT, json!({"utterance_id": 1, "text": "so anyway"})));
        s.bus.publish(Event::new(VOICE_START, json!({"utterance_id": 2})));
        tokio::time::sleep(Duration::from_millis(150)).await;
        s.bus.publish(Event::new(VOICE_END, json!({"utterance_id": 2})));
        s.bus.publish(Event::new(FINAL_TEXT, json!({"utterance_id": 2, "text": "what's up"})));
        let turn = wait_for(&mut rx, USER_TURN).await;
        assert_eq!(turn.data["text"], "so anyway what's up");
    }

    #[test]
    fn plain_text_strips_tags() {
        let s = Script { lines: vec![script::Line { emotion: "happy".into(), text: "Ha <laugh> okay".into() }], mood: None };
        assert_eq!(plain_text(&s), "Ha okay");
    }

    #[tokio::test]
    async fn injects_opinions_goals_episodes_and_preserves_idle_board() {
        let dir = tempfile::tempdir().unwrap();
        let mem = Arc::new(Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap());
        let skills = dir.path().join("skills");
        std::fs::create_dir(&skills).unwrap();
        let prompts = Arc::new(Mutex::new(vec![]));
        let p2 = prompts.clone();
        let speaker = FakeLlm(move |msgs: &[Msg], _| {
            let sys = msgs.iter().filter(|m| m.role == "system").map(|m| m.content.as_str()).collect::<Vec<_>>().join("\n\n");
            p2.lock().unwrap().push(sys);
            r#"{"lines":[{"emotion":"excited","text":"Let's go!"}]}"#.into()
        });
        let thinker_prompts = Arc::new(Mutex::new(vec![]));
        let tp2 = thinker_prompts.clone();
        let thinker = FakeLlm(move |msgs: &[Msg], _| {
            tp2.lock().unwrap().push((msgs[0].content.clone(), msgs[1].content.clone()));
            json!({
                "goal": "build the harness", "why": "ship", "plan": ["step 1"], "notes": ["stay crisp"], "bring_up": ["tests"],
                "opinions": [{"topic":"rust","stance":"fast and safe","valence":0.6,"confidence":0.9,"reason":"types"}],
                "goal_updates": [{"title":"finish harness","why":"milestone","status":"active","priority":1,"next_step":"run demo"}],
                "actions": [{"op":"key_tap","window":"term","key":"x"}],
                "avatar": [{"op":"move","forward":1.0,"strafe":0.0,"turn":0.0}]
            })
            .to_string()
        });
        let bus = Bus::new();
        let mut rx = bus.subscribe();
        let dry_comp = Arc::new(DryRunComputer::new());
        let dry_av = Arc::new(DryRunAvatar::new());
        let kill = KillSwitch::new();
        let brain = Brain::new(
            BrainConfig { turn_gap_ms: 20, proactive: true, idle_s: 0.2, proactive_cooldown_s: 0.0, skills_dir: skills.to_str().unwrap().into(), ..Default::default() },
            MoodConfig::default(),
            Arc::new(speaker),
            Arc::new(thinker),
            Arc::new(FakeEmbed),
            mem.clone(),
            "s1".into(),
            bus.clone(),
        )
        .with_computer(ComputerConfig::default(), kill.clone(), dry_comp.clone())
        .with_avatar(AvatarRig::new(dry_av.clone(), kill, bus.clone()));

        mem.add_episode("s1", 1, 2, "Earlier we designed the memory schema.", &["wire CLI".into()], &FakeEmbed.embed("earlier").unwrap()).await.unwrap();
        tokio::spawn(brain.clone().run(bus.subscribe()));

        bus.publish(Event::new(TYPED_TEXT, json!({"text": "rust harness status"})));
        wait_for(&mut rx, THOUGHT).await;

        // Board & untrusted thinker tier 3 action must be applied after exchange; Move must be denied; reply set Expression.
        let board: Board = serde_json::from_str(&mem.get_state("board").await.unwrap().unwrap()).unwrap();
        assert_eq!(board.plan, vec!["step 1"]);
        assert_eq!(board.notes, vec!["stay crisp"]);
        assert_eq!(board.bring_up, vec!["tests"]);

        let logs = mem.recent_actions("s1", 5).await.unwrap();
        assert_eq!(logs.len(), 1);
        assert!(!logs[0].allowed);
        assert!(dry_av.recorded_commands().contains(&AvatarCmd::Expression { emotion: "excited".into() }));
        assert!(!dry_av.recorded_commands().iter().any(|c| matches!(c, AvatarCmd::Move { .. })));

        // Second turn prompt contains opinion, episode, goal, delivery hint.
        bus.publish(Event::new(TYPED_TEXT, json!({"text": "rust"})));
        wait_for(&mut rx, REPLY).await;
        let sp = prompts.lock().unwrap().last().unwrap().clone();
        assert!(sp.contains("Delivery: upbeat and quick"));
        assert!(sp.contains("Earlier we designed the memory schema."));
        assert!(sp.contains("finish harness"));
        assert!(sp.contains("rust: fast and safe"));
    }

    #[tokio::test]
    async fn cancel_active_turn_marks_interrupted_and_stops_avatar() {
        let dir = tempfile::tempdir().unwrap();
        let mem = Arc::new(Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap());
        let skills = dir.path().join("skills");
        std::fs::create_dir(&skills).unwrap();
        let bus = Bus::new();
        let mut rx = bus.subscribe();
        let dry_av = Arc::new(DryRunAvatar::new());
        let kill = KillSwitch::new();
        struct SlowSpeaker;
        impl Llm for SlowSpeaker {
            fn chat(&self, _messages: Vec<Msg>, _json: bool) -> futures::future::BoxFuture<'_, Result<crate::llm::ChatReply>> {
                Box::pin(async {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    Ok(crate::llm::ChatReply { text: r#"{"lines":[{"emotion":"calm","text":"done"}]}"#.into(), ..Default::default() })
                })
            }
        }
        let brain = Brain::new(
            BrainConfig { turn_gap_ms: 10, proactive: false, skills_dir: skills.to_str().unwrap().into(), ..Default::default() },
            MoodConfig::default(),
            Arc::new(SlowSpeaker),
            Arc::new(FakeLlm(|_, _| "{}".into())),
            Arc::new(FakeEmbed),
            mem.clone(),
            "s1".into(),
            bus.clone(),
        )
        .with_avatar(AvatarRig::new(dry_av.clone(), kill, bus.clone()));

        tokio::spawn(brain.clone().run(bus.subscribe()));
        bus.publish(Event::new(TYPED_TEXT, json!({"text": "hello"})));
        wait_for(&mut rx, USER_TURN).await;
        tokio::time::sleep(Duration::from_millis(40)).await;
        brain.cancel_active_turn("barge-in");
        let ev = wait_for(&mut rx, TURN_CANCEL).await;
        assert_eq!(ev.data["reason"], "barge-in");
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(dry_av.recorded_commands().contains(&AvatarCmd::Move { forward: 0.0, strafe: 0.0, turn: 0.0 }));
        assert!(dry_av.recorded_commands().contains(&AvatarCmd::Speaking { on: false }));
    }

    #[test]
    fn victory_requires_a_standalone_gg() {
        assert_eq!(infer_line_gesture("happy", "GG, team!"), Some("victory"));
        assert_eq!(infer_line_gesture("annoyed", "That's rigged!"), Some("slump"));
        assert_ne!(infer_line_gesture("neutral", "I'm struggling."), Some("victory"));
    }

    #[tokio::test]
    async fn reply_now_merges_a_prompt_mic_continuation() {
        let s = setup(BrainConfig { turn_gap_ms: 600, ..quiet() }).await;
        let mut rx = s.bus.subscribe();
        let brain = s.brain.with_operator(OperatorConfig { backend: "local".into(), ..Default::default() });
        tokio::spawn(brain.run(s.bus.subscribe()));
        s.bus.publish(Event::new(FINAL_TEXT, json!({"utterance_id": 1, "text": "Hey, how's it going?"})));
        assert_eq!(wait_for(&mut rx, OPERATOR_DECISION).await.data["action"], "ReplyNow");
        tokio::time::sleep(Duration::from_millis(60)).await;
        s.bus.publish(Event::new(VOICE_START, json!({"utterance_id": 2})));
        tokio::time::sleep(Duration::from_millis(230)).await;
        s.bus.publish(Event::new(VOICE_END, json!({"utterance_id": 2})));
        s.bus.publish(Event::new(FINAL_TEXT, json!({"utterance_id": 2, "text": "How are you?"})));
        let turn = wait_for(&mut rx, USER_TURN).await;
        assert_eq!(turn.data["parts"], 2);
        assert_eq!(turn.text(), "Hey, how's it going? How are you?");
        wait_for(&mut rx, REPLY).await;
        assert_eq!(s.prompts.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn generated_reply_waits_for_mic_and_asr_then_resumes_or_yields() {
        #[derive(Default)]
        struct Speaker {
            started: tokio::sync::Notify,
            release: tokio::sync::Notify,
        }
        impl Llm for Speaker {
            fn chat(&self, msgs: Vec<Msg>, _: bool) -> futures::future::BoxFuture<'_, Result<crate::llm::ChatReply>> {
                Box::pin(async move {
                    let answer = if msgs.last().unwrap().content.contains("first") {
                        self.started.notify_one();
                        self.release.notified().await;
                        "old answer"
                    } else {
                        "new answer"
                    };
                    Ok(crate::llm::ChatReply {
                        text: format!("MOOD: happy | 0.0 | 0.0 | happy\n{answer}"),
                        ..Default::default()
                    })
                })
            }
        }

        for discard in [true, false] {
            let mut s = setup(quiet()).await;
            let mut rx = s.bus.subscribe();
            let speaker = Arc::new(Speaker::default());
            Arc::get_mut(&mut s.brain).unwrap().speaker = speaker.clone();
            let brain = s.brain.with_voice(
                Arc::new(crate::voice::FakeTts::new(Duration::from_millis(5))),
                VoiceConfig { enabled: true, filler_after_ms: 100, ..Default::default() },
            );
            let mut busy = brain.mic_busy.subscribe();
            tokio::spawn(brain.run(s.bus.subscribe()));
            s.bus.publish(Event::new(FINAL_TEXT, json!({"utterance_id": 1, "text": "my first question"})));
            tokio::time::timeout(Duration::from_secs(2), speaker.started.notified()).await.unwrap();
            s.bus.publish(Event::new(VOICE_START, json!({"utterance_id": 2})));
            drop(tokio::time::timeout(Duration::from_secs(2), busy.wait_for(|b| *b)).await.unwrap().unwrap());
            tokio::time::sleep(Duration::from_millis(140)).await; // filler deadline
            speaker.release.notify_one();
            tokio::time::sleep(Duration::from_millis(80)).await;
            if !discard {
                s.bus.publish(Event::new(VOICE_END, json!({"utterance_id": 2})));
                tokio::time::sleep(Duration::from_millis(80)).await;
            }
            while let Ok(e) = rx.try_recv() {
                assert!(!matches!(e.kind.as_str(), REPLY | SPEECH_START | SPEECH_FILLER), "premature {}", e.kind);
            }
            if discard {
                s.bus.publish(Event::new(VOICE_DISCARD, json!({"utterance_id": 2})));
            } else {
                s.bus.publish(Event::new(FINAL_TEXT, json!({"utterance_id": 2, "text": "second question"})));
                assert_eq!(wait_for(&mut rx, TURN_CANCEL).await.data["reason"], "superseded");
            }
            let end = wait_for(&mut rx, SPEECH_END).await;
            assert_eq!(end.data["spoken_text"], if discard { "old answer" } else { "new answer" });
        }
    }

    #[tokio::test]
    async fn slow_transcript_merges_into_one_turn_via_pending_asr() {
        let s = setup(BrainConfig { turn_gap_ms: 40, proactive: false, ..Default::default() }).await;
        let mut rx = s.bus.subscribe();
        tokio::spawn(s.brain.clone().run(s.bus.subscribe()));
        s.bus.publish(Event::new(FINAL_TEXT, json!({"utterance_id": 1, "text": "first part"})));
        s.bus.publish(Event::new(VOICE_START, json!({"utterance_id": 2})));
        s.bus.publish(Event::new(VOICE_END, json!({"utterance_id": 2})));
        // Exceed turn_gap_ms while Whisper is still busy on uid=2.
        tokio::time::sleep(Duration::from_millis(120)).await;
        s.bus.publish(Event::new(FINAL_TEXT, json!({"utterance_id": 2, "text": "second part"})));
        let turn = wait_for(&mut rx, USER_TURN).await;
        assert_eq!(turn.data["text"], "first part second part");
    }

    #[tokio::test]
    async fn barge_in_cancels_fast_with_spoken_prefix_while_backchannel_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let mem = Arc::new(Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap());
        let skills = dir.path().join("skills");
        std::fs::create_dir(&skills).unwrap();
        let bus = Bus::new();
        let mut rx = bus.subscribe();
        let tts = Arc::new(crate::voice::FakeTts::new(Duration::from_millis(60)));
        let brain = Brain::new(
            BrainConfig { turn_gap_ms: 10, proactive: false, skills_dir: skills.to_str().unwrap().into(), ..Default::default() },
            MoodConfig::default(),
            Arc::new(FakeLlm(|_, _| r#"{"lines":[{"emotion":"happy","text":"one two three four five"}]}"#.into())),
            Arc::new(FakeLlm(|_, _| "{}".into())),
            Arc::new(FakeEmbed),
            mem.clone(),
            "s1".into(),
            bus.clone(),
        )
        .with_voice(tts, VoiceConfig { enabled: true, ..Default::default() });
        tokio::spawn(brain.clone().run(bus.subscribe()));

        // Turn 1: 1-word backchannel "yeah" while speaking does NOT cancel.
        bus.publish(Event::new(TYPED_TEXT, json!({"text": "tell me"})));
        let start = wait_for(&mut rx, SPEECH_START).await;
        assert!(start.data["mood"]["energy"].is_number());
        assert!(start.data["mood"]["valence"].is_number());
        let frame = wait_for(&mut rx, crate::events::SPEECH_VISEME).await;
        assert!(frame.data["weight"].as_f64().unwrap() > 0.0);
        tokio::time::sleep(Duration::from_millis(70)).await;
        bus.publish(Event::new(PARTIAL_TEXT, json!({"utterance_id": 1, "text": "yeah"})));
        let end1 = wait_for(&mut rx, SPEECH_END).await;
        assert_eq!(end1.data["interrupted"], false);
        assert_eq!(end1.data["spoken_text"], "one two three four five");

        // Turn 2: 2-word barge-in cancels under 50 ms and saves only spoken prefix.
        bus.publish(Event::new(TYPED_TEXT, json!({"text": "go again"})));
        wait_for(&mut rx, SPEECH_START).await;
        tokio::time::sleep(Duration::from_millis(140)).await;
        let cancel_at = Instant::now();
        bus.publish(Event::new(PARTIAL_TEXT, json!({"utterance_id": 2, "text": "hold on"})));
        let tc = wait_for(&mut rx, TURN_CANCEL).await;
        assert_eq!(tc.data["reason"], "barge_in");
        let stop = wait_for(&mut rx, crate::events::SPEECH_VISEME).await;
        assert_eq!(stop.data["viseme"], "neutral");
        let end2 = wait_for(&mut rx, SPEECH_END).await;
        assert!(cancel_at.elapsed() < Duration::from_millis(50), "slow cancel: {:?}", cancel_at.elapsed());
        assert_eq!(end2.data["interrupted"], true);
        let prefix = end2.data["spoken_text"].as_str().unwrap().to_string();
        assert_eq!(prefix, "one two");
        tokio::time::sleep(Duration::from_millis(30)).await;
        let last_ai = mem.recent("s1", 10).await.unwrap().into_iter().rfind(|r| r.speaker == "ai").unwrap();
        assert_eq!(last_ai.text, prefix);
    }

    #[tokio::test]
    async fn filler_fires_on_slow_llm_and_skips_short_turn() {
        struct DelayedSpeaker;
        impl Llm for DelayedSpeaker {
            fn chat(&self, _messages: Vec<Msg>, _json: bool) -> futures::future::BoxFuture<'_, Result<crate::llm::ChatReply>> {
                Box::pin(async {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    Ok(crate::llm::ChatReply { text: r#"{"lines":[{"emotion":"calm","text":"here is the answer"}]}"#.into(), ..Default::default() })
                })
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let mem = Arc::new(Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap());
        let skills = dir.path().join("skills");
        std::fs::create_dir(&skills).unwrap();
        let bus = Bus::new();
        let mut rx = bus.subscribe();
        let tts = Arc::new(crate::voice::FakeTts::new(Duration::from_millis(5)));
        let brain = Brain::new(
            BrainConfig { turn_gap_ms: 10, proactive: false, skills_dir: skills.to_str().unwrap().into(), ..Default::default() },
            MoodConfig::default(),
            Arc::new(DelayedSpeaker),
            Arc::new(FakeLlm(|_, _| "{}".into())),
            Arc::new(FakeEmbed),
            mem,
            "s1".into(),
            bus.clone(),
        )
        .with_voice(tts, VoiceConfig { enabled: true, filler_after_ms: 60, filler_cooldown_s: 0.0, speaker_timeout_s: 5, ..Default::default() });
        tokio::spawn(brain.clone().run(bus.subscribe()));

        // Short 1-word turn: no filler.
        bus.publish(Event::new(TYPED_TEXT, json!({"text": "hey"})));
        wait_for(&mut rx, SPEECH_END).await;
        while let Ok(e) = rx.try_recv() {
            assert_ne!(e.kind, SPEECH_FILLER);
        }

        // Longer turn: filler fires before reply.
        bus.publish(Event::new(TYPED_TEXT, json!({"text": "explain how this works please"})));
        let filler = wait_for(&mut rx, SPEECH_FILLER).await;
        assert!(!filler.data["text"].as_str().unwrap().is_empty());
        wait_for(&mut rx, SPEECH_END).await;
    }

    #[tokio::test]
    async fn speaker_timeout_speaks_recovery_line_without_saving_turn() {
        struct HangingSpeaker;
        impl Llm for HangingSpeaker {
            fn chat(&self, _messages: Vec<Msg>, _json: bool) -> futures::future::BoxFuture<'_, Result<crate::llm::ChatReply>> {
                Box::pin(async {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    Ok(crate::llm::ChatReply::default())
                })
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let mem = Arc::new(Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap());
        let skills = dir.path().join("skills");
        std::fs::create_dir(&skills).unwrap();
        let bus = Bus::new();
        let mut rx = bus.subscribe();
        let tts = Arc::new(crate::voice::FakeTts::new(Duration::from_millis(5)));
        let brain = Brain::new(
            BrainConfig { turn_gap_ms: 10, proactive: false, skills_dir: skills.to_str().unwrap().into(), ..Default::default() },
            MoodConfig::default(),
            Arc::new(HangingSpeaker),
            Arc::new(FakeLlm(|_, _| "{}".into())),
            Arc::new(FakeEmbed),
            mem.clone(),
            "s1".into(),
            bus.clone(),
        )
        .with_voice(tts, VoiceConfig { enabled: true, filler_after_ms: 5000, speaker_timeout_s: 1, ..Default::default() });
        tokio::spawn(brain.clone().run(bus.subscribe()));

        bus.publish(Event::new(TYPED_TEXT, json!({"text": "hello there friend"})));
        let end = wait_for(&mut rx, SPEECH_END).await;
        assert_eq!(end.data["spoken_text"], TIMEOUT_RECOVERY);
        let turns = mem.recent("s1", 10).await.unwrap();
        assert!(turns.iter().all(|r| r.speaker != "ai"));
    }

    #[tokio::test]
    async fn no_idle_thought_while_speaking() {
        let dir = tempfile::tempdir().unwrap();
        let mem = Arc::new(Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap());
        let skills = dir.path().join("skills");
        std::fs::create_dir(&skills).unwrap();
        let bus = Bus::new();
        let mut rx = bus.subscribe();
        let tts = Arc::new(crate::voice::FakeTts::new(Duration::from_millis(80)));
        let brain = Brain::new(
            BrainConfig { turn_gap_ms: 10, proactive: true, idle_s: 0.1, proactive_cooldown_s: 0.0, skills_dir: skills.to_str().unwrap().into(), ..Default::default() },
            MoodConfig::default(),
            Arc::new(FakeLlm(|_, _| r#"{"lines":[{"emotion":"calm","text":"one two three four five six"}]}"#.into())),
            Arc::new(FakeLlm(|_, _| json!({"say_now": "idle ping"}).to_string())),
            Arc::new(FakeEmbed),
            mem,
            "s1".into(),
            bus.clone(),
        )
        .with_voice(tts, VoiceConfig { enabled: true, ..Default::default() });
        tokio::spawn(brain.clone().run(bus.subscribe()));

        // Complete turn 1 so exchanges == 1.
        bus.publish(Event::new(TYPED_TEXT, json!({"text": "hi"})));
        wait_for(&mut rx, THOUGHT).await;

        // Start turn 2 (~480ms speaking); idle_s is 100ms, so idle must NOT fire before SPEECH_END.
        bus.publish(Event::new(TYPED_TEXT, json!({"text": "again"})));
        wait_for(&mut rx, SPEECH_START).await;
        loop {
            let e = tokio::time::timeout(Duration::from_secs(3), rx.recv()).await.unwrap().unwrap();
            if e.kind == THOUGHT {
                assert_ne!(e.data["trigger"], "idle", "idle thought fired mid-speech");
            }
            if e.kind == SPEECH_END {
                break;
            }
        }
    }

    #[test]
    fn lexical_echo_overlap_measure() {
        let spoken = "Rust keeps the harness crisp and clean for real time audio";
        assert!((echo_overlap(spoken, spoken) - 1.0).abs() < 1e-6);
        assert!(check_self_echo(spoken, spoken).is_some());

        // Partial echo with ASR errors (4 of 5 words match in order => 0.80 > 0.60).
        let asr_echo = "rust keeps the harness script";
        assert!(echo_overlap(asr_echo, spoken) > 0.60);
        assert!(check_self_echo(asr_echo, spoken).is_some());

        // Real interruption ("wait, stop") is < 3 words and not in spoken.
        assert!(check_self_echo("wait, stop", spoken).is_none());
        assert!(check_self_echo("hold on tell me something else", spoken).is_none());

        // Short backchannel is < 3 words.
        assert!(check_self_echo("yeah", spoken).is_none());
    }

    #[tokio::test]
    async fn self_echo_is_dropped_while_genuine_3_word_barge_in_cancels() {
        let dir = tempfile::tempdir().unwrap();
        let mem = Arc::new(Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap());
        let skills = dir.path().join("skills");
        std::fs::create_dir(&skills).unwrap();
        let bus = Bus::new();
        let mut rx = bus.subscribe();
        let tts = Arc::new(crate::voice::FakeTts::new(Duration::from_millis(60)));
        let brain = Brain::new(
            BrainConfig { turn_gap_ms: 10, proactive: false, skills_dir: skills.to_str().unwrap().into(), ..Default::default() },
            MoodConfig::default(),
            Arc::new(FakeLlm(|_, _| r#"{"lines":[{"emotion":"happy","text":"alpha beta gamma delta epsilon zeta"}]}"#.into())),
            Arc::new(FakeLlm(|_, _| "{}".into())),
            Arc::new(FakeEmbed),
            mem.clone(),
            "s1".into(),
            bus.clone(),
        )
        .with_voice(tts, VoiceConfig { enabled: true, ..Default::default() });
        tokio::spawn(brain.clone().run(bus.subscribe()));

        // Turn 1: echo during playback must emit ECHO_DROPPED, NOT cancel, and NOT create a user turn.
        bus.publish(Event::new(TYPED_TEXT, json!({"text": "start"})));
        wait_for(&mut rx, SPEECH_START).await;
        tokio::time::sleep(Duration::from_millis(80)).await;
        bus.publish(Event::new(FINAL_TEXT, json!({"utterance_id": 10, "text": "alpha beta gamma delta"})));
        let drop_ev = wait_for(&mut rx, ECHO_DROPPED).await;
        assert!(drop_ev.data["overlap"].as_f64().unwrap() > 0.6);
        let end1 = wait_for(&mut rx, SPEECH_END).await;
        assert_eq!(end1.data["interrupted"], false);
        assert_eq!(end1.data["spoken_text"], "alpha beta gamma delta epsilon zeta");

        // Turn 2: genuine 3-word interruption cancels in under 50 ms.
        bus.publish(Event::new(TYPED_TEXT, json!({"text": "again"})));
        wait_for(&mut rx, SPEECH_START).await;
        tokio::time::sleep(Duration::from_millis(140)).await;
        let cancel_at = Instant::now();
        bus.publish(Event::new(FINAL_TEXT, json!({"utterance_id": 11, "text": "please stop talking"})));
        wait_for(&mut rx, TURN_CANCEL).await;
        let end2 = wait_for(&mut rx, SPEECH_END).await;
        assert!(cancel_at.elapsed() < Duration::from_millis(50), "slow cancel: {:?}", cancel_at.elapsed());
        assert_eq!(end2.data["interrupted"], true);

        // Verify the echo never became a user turn in Turso.
        let turns = mem.recent("s1", 10).await.unwrap();
        assert!(!turns.iter().any(|t| t.speaker == "user" && t.text.contains("alpha beta")));
    }

    #[tokio::test]
    async fn operator_ducks_on_voice_start_and_unducks_or_cancels() {
        let dir = tempfile::tempdir().unwrap();
        let mem = Arc::new(Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap());
        let skills = dir.path().join("skills");
        std::fs::create_dir(&skills).unwrap();
        let bus = Bus::new();
        let mut rx = bus.subscribe();
        let tts = Arc::new(crate::voice::FakeTts::new(Duration::from_millis(60)));
        let brain = Brain::new(
            BrainConfig { turn_gap_ms: 40, proactive: false, skills_dir: skills.to_str().unwrap().into(), ..Default::default() },
            MoodConfig::default(),
            Arc::new(FakeLlm(|_, _| r#"{"lines":[{"emotion":"happy","text":"one two three four five six"}]}"#.into())),
            Arc::new(FakeLlm(|_, _| "{}".into())),
            Arc::new(FakeEmbed),
            mem,
            "s1".into(),
            bus.clone(),
        )
        .with_voice(tts.clone(), VoiceConfig { enabled: true, ..Default::default() })
        .with_operator(OperatorConfig { backend: "local".into(), ..Default::default() });
        tokio::spawn(brain.clone().run(bus.subscribe()));

        // Turn 1: VOICE_START sets ducked, 1-word "yeah" gives UnduckAndContinue and clears ducked.
        bus.publish(Event::new(TYPED_TEXT, json!({"text": "go"})));
        wait_for(&mut rx, SPEECH_START).await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        bus.publish(Event::new(VOICE_START, json!({"utterance_id": 1})));
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(brain.ducked.load(Ordering::Relaxed));
        bus.publish(Event::new(VOICE_END, json!({"utterance_id": 1})));
        bus.publish(Event::new(FINAL_TEXT, json!({"utterance_id": 1, "text": "yeah"})));
        let op1 = wait_for(&mut rx, OPERATOR_DECISION).await;
        assert_eq!(op1.data["action"], "UnduckAndContinue");
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!brain.ducked.load(Ordering::Relaxed));
        let end1 = wait_for(&mut rx, SPEECH_END).await;
        assert_eq!(end1.data["interrupted"], false);
        assert!(end1.data["turn_id"].as_i64().is_some());
        assert!(tts.duck_seen.load(Ordering::Relaxed));

        // Turn 2: "wait, stop" gives CancelAndYield and cancels active turn.
        bus.publish(Event::new(TYPED_TEXT, json!({"text": "again"})));
        wait_for(&mut rx, SPEECH_START).await;
        tokio::time::sleep(Duration::from_millis(70)).await;
        bus.publish(Event::new(VOICE_START, json!({"utterance_id": 2})));
        bus.publish(Event::new(VOICE_END, json!({"utterance_id": 2})));
        bus.publish(Event::new(FINAL_TEXT, json!({"utterance_id": 2, "text": "wait, stop"})));
        let op2 = wait_for(&mut rx, OPERATOR_DECISION).await;
        assert_eq!(op2.data["action"], "CancelAndYield");
        wait_for(&mut rx, TURN_CANCEL).await;
        let end2 = wait_for(&mut rx, SPEECH_END).await;
        assert_eq!(end2.data["interrupted"], true);
        assert!(!brain.ducked.load(Ordering::Relaxed));
    }

    #[tokio::test]
    async fn session_end_runs_forced_summarizer() {
        let dir = tempfile::tempdir().unwrap();
        let mem = Arc::new(Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap());
        let skills = dir.path().join("skills");
        std::fs::create_dir(&skills).unwrap();
        let bus = Bus::new();
        let brain = Brain::new(
            BrainConfig { turn_gap_ms: 10, proactive: false, summarize_every_turns: 16, skills_dir: skills.to_str().unwrap().into(), ..Default::default() },
            MoodConfig::default(),
            Arc::new(FakeLlm(|_, _| r#"{"lines":[{"emotion":"calm","text":"ok"}]}"#.into())),
            Arc::new(FakeLlm(|msgs: &[Msg], _| {
                if msgs[0].content.contains("Summarize") {
                    r#"{"summary":"Short session summary.","open_threads":[]}"#.into()
                } else {
                    "{}".into()
                }
            })),
            Arc::new(FakeEmbed),
            mem.clone(),
            "s1".into(),
            bus.clone(),
        );
        mem.add_turn("s1", "user", "hello", None, None).await.unwrap();
        let handle = tokio::spawn(brain.run(bus.subscribe()));
        bus.publish(Event::new(SESSION_END, json!({})));
        handle.await.unwrap();
        let eps = mem.recent_episodes("s1", 5).await.unwrap();
        assert_eq!(eps.len(), 1);
        assert_eq!(eps[0].summary, "Short session summary.");
    }

    #[tokio::test]
    async fn held_draft_is_not_spoken_and_not_auto_released() {
        use crate::audit::{AuditStore, ReviewQueue};
        let dir = tempfile::tempdir().unwrap();
        let mem = Arc::new(Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap());
        let audit = AuditStore::open(dir.path().join("audit.db").to_str().unwrap()).await.unwrap();
        let queue = Arc::new(ReviewQueue::new(audit));
        queue.set_hold(true, "s1", wall()).await.unwrap();

        let skills = dir.path().join("skills");
        std::fs::create_dir(&skills).unwrap();
        std::fs::write(skills.join("g.md"), "---\nname: gaming\ndescription: video games\n---\nPlay well.").unwrap();

        let bus = Bus::new();
        let mut rx = bus.subscribe();
        let tts = Arc::new(crate::voice::FakeTts::new(Duration::from_millis(10)));
        let brain = Brain::new(
            BrainConfig { turn_gap_ms: 10, proactive: false, skills_dir: skills.to_str().unwrap().into(), ..Default::default() },
            MoodConfig::default(),
            Arc::new(FakeLlm(|_, _| r#"{"lines":[{"emotion":"happy","text":"held reply text"}]}"#.into())),
            Arc::new(FakeLlm(|_, _| "{}".into())),
            Arc::new(FakeEmbed),
            mem.clone(),
            "s1".into(),
            bus.clone(),
        )
        .with_voice(tts.clone(), VoiceConfig { enabled: true, ..Default::default() })
        .with_audit(queue.clone());

        tokio::spawn(brain.clone().run(bus.subscribe()));
        bus.publish(Event::new(FINAL_TEXT, json!({"utterance_id": 7, "text": "hello about video games"})));
        wait_for(&mut rx, USER_TURN).await;
        tokio::time::sleep(Duration::from_millis(120)).await;

        while let Ok(e) = rx.try_recv() {
            assert_ne!(e.kind, REPLY, "held draft must not publish REPLY");
            assert_ne!(e.kind, SPEECH_START, "held draft must not start TTS");
        }
        assert!(tts.logged().is_empty());

        let held = queue.ordered().await.unwrap();
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].status, Status::Held);
        assert_eq!(held[0].utterance_ids, vec!["s1:u000007"]);
        assert_eq!(held[0].skill_candidates.len(), 1);
        assert_eq!(held[0].skill_candidates[0].name, "gaming");

        // Turning hold off must not auto-release already held drafts.
        queue.set_hold(false, "s1", wall()).await.unwrap();
        assert_eq!(queue.ordered().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn released_draft_voice_failure_releases_the_floor() {
        struct FailedVoice;
        impl TtsEngine for FailedVoice {
            fn speak<'a>(
                &'a self,
                _: &'a [script::Line],
                _: &'a str,
                _: CancelToken,
            ) -> futures::future::BoxFuture<'a, Result<crate::voice::SpeechOutcome>> {
                Box::pin(async { anyhow::bail!("voice offline") })
            }
        }

        let s = setup(quiet()).await;
        let brain = s.brain.with_voice(Arc::new(FailedVoice), VoiceConfig::default());
        let (draft, _) = script::fallback("Ready to speak.");
        let error = brain.speak_released("draft", draft).await.unwrap_err();
        assert_eq!(error.to_string(), "voice offline");
        assert!(!brain.is_turn_active());
    }

    #[tokio::test]
    async fn released_draft_speaks_once_and_transitions_to_played() {
        use crate::audit::{AuditStore, ReleaseOutcome, ReviewAction, ReviewQueue};
        let dir = tempfile::tempdir().unwrap();
        let mem = Arc::new(Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap());
        let audit = AuditStore::open(dir.path().join("audit.db").to_str().unwrap()).await.unwrap();
        let queue = Arc::new(ReviewQueue::new(audit));
        queue.set_hold(true, "s1", wall()).await.unwrap();

        let skills = dir.path().join("skills");
        std::fs::create_dir(&skills).unwrap();
        let bus = Bus::new();
        let mut rx = bus.subscribe();
        let tts = Arc::new(crate::voice::FakeTts::new(Duration::from_millis(10)));
        let brain = Brain::new(
            BrainConfig { turn_gap_ms: 10, proactive: false, skills_dir: skills.to_str().unwrap().into(), ..Default::default() },
            MoodConfig::default(),
            Arc::new(FakeLlm(|_, _| r#"{"lines":[{"emotion":"happy","text":"held reply text"}]}"#.into())),
            Arc::new(FakeLlm(|_, _| "{}".into())),
            Arc::new(FakeEmbed),
            mem.clone(),
            "s1".into(),
            bus.clone(),
        )
        .with_voice(tts.clone(), VoiceConfig { enabled: true, ..Default::default() })
        .with_audit(queue.clone());

        tokio::spawn(brain.clone().run(bus.subscribe()));
        bus.publish(Event::new(TYPED_TEXT, json!({"text": "check hold release"})));
        wait_for(&mut rx, USER_TURN).await;
        tokio::time::sleep(Duration::from_millis(100)).await;

        let held = queue.ordered().await.unwrap();
        assert_eq!(held.len(), 1);
        let key = held[0].turn_key.clone();

        let out = queue
            .release(&key, ReviewAction::ApproveOnce, &brain.policy(), wall(), 60.0, brain.kill_switch().is_tripped())
            .await
            .unwrap();
        let ReleaseOutcome::Released { script, .. } = out else { panic!("expected Released, got {out:?}") };
        brain.speak_released(&key, script).await.unwrap();

        assert_eq!(wait_for(&mut rx, REPLY).await.data["text"], "held reply text");
        let end = wait_for(&mut rx, SPEECH_END).await;
        assert_eq!(end.data["spoken_text"], "held reply text");
        assert_eq!(tts.logged(), vec!["held reply text"]);

        let stored = queue.store().get_turn(&key).await.unwrap().unwrap();
        assert_eq!(stored.status, Status::Played);
        assert_eq!(stored.played_text.as_deref(), Some("held reply text"));
        assert!(mem.recent("s1", 10).await.unwrap().iter().any(|r| r.speaker == "ai" && r.text == "held reply text"));
    }

    #[tokio::test]
    async fn speaker_mood_change_applies_immediately_on_same_reply() {
        let dir = tempfile::tempdir().unwrap();
        let mem = Arc::new(Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap());
        let skills = dir.path().join("skills");
        std::fs::create_dir(&skills).unwrap();
        let bus = Bus::new();
        let mut rx = bus.subscribe();
        let speaker = FakeLlm(|_, _| {
            r#"{"lines":[{"emotion":"annoyed","text":"[sighs] Bro my voice is fine, your mic is just scuffed."}],"mood":{"valence_delta":-0.5,"energy_delta":0.05,"label":"salty","reason":"roasted"}}"#.into()
        });
        let brain = Brain::new(
            BrainConfig { turn_gap_ms: 10, proactive: false, skills_dir: skills.to_str().unwrap().into(), ..Default::default() },
            MoodConfig { baseline_valence: 0.05, max_step: 0.28, ..Default::default() },
            Arc::new(speaker),
            Arc::new(FakeLlm(|_, _| "{}".into())),
            Arc::new(FakeEmbed),
            mem,
            "s1".into(),
            bus.clone(),
        );
        tokio::spawn(brain.run(bus.subscribe()));
        bus.publish(Event::new(TYPED_TEXT, json!({"text": "your voice sucks"})));
        let reply = wait_for(&mut rx, REPLY).await;
        assert_eq!(reply.data["mood"]["label"], "salty");
        let v = reply.data["mood"]["valence"].as_f64().unwrap();
        assert!((v - (0.05 - 0.28)).abs() < 1e-3, "expected immediate negative valence, got {v}");
    }

    #[test]
    fn consecutive_unanswered_user_turns_coalesce_and_interrupted_ai_is_marked() {
        let mut msgs = vec![Msg::system("sys")];
        let r1 = crate::memory::TurnRow {
            id: 1, session: "s1".into(), wall: 1.0, speaker: "user".into(), speaker_name: String::new(), channel: "mic".into(), text: "Nah it sucked".into(), interrupted: false,
        };
        let r2 = crate::memory::TurnRow {
            id: 2, session: "s1".into(), wall: 2.0, speaker: "ai".into(), speaker_name: String::new(), channel: "mic".into(), text: "I was just about to".into(), interrupted: true,
        };
        let r3 = crate::memory::TurnRow {
            id: 3, session: "s1".into(), wall: 3.0, speaker: "user".into(), speaker_name: String::new(), channel: "mic".into(), text: "stop talking".into(), interrupted: false,
        };
        let r4 = crate::memory::TurnRow {
            id: 4, session: "s1".into(), wall: 4.0, speaker: "user".into(), speaker_name: String::new(), channel: "mic".into(), text: "say something funny".into(), interrupted: false,
        };
        push_history_msg(&mut msgs, false, format_turn_text(&r1));
        push_history_msg(&mut msgs, true, format_turn_text(&r2));
        push_history_msg(&mut msgs, false, format_turn_text(&r3));
        push_history_msg(&mut msgs, false, format_turn_text(&r4));
        assert_eq!(msgs.len(), 4);
        assert_eq!(msgs[2].content, "I was just about to [cut off when they spoke]");
        assert_eq!(msgs[3].content, "stop talking\nsay something funny");
    }

    #[tokio::test]
    async fn interject_and_resume_requeues_unspoken_remainder_into_next_turn() {
        let dir = tempfile::tempdir().unwrap();
        let mem = Arc::new(Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap());
        let skills = dir.path().join("skills");
        std::fs::create_dir(&skills).unwrap();
        let bus = Bus::new();
        let mut rx = bus.subscribe();
        let prompts = Arc::new(Mutex::new(vec![]));
        let p2 = prompts.clone();
        let speaker = FakeLlm(move |msgs: &[Msg], _| {
            let sys = msgs.iter().filter(|m| m.role == "system").map(|m| m.content.as_str()).collect::<Vec<_>>().join("\n\n");
            p2.lock().unwrap().push(sys);
            "MOOD: teasing | 0.0 | 0.0 | chill\nfirst second third fourth fifth sixth seventh eighth".into()
        });
        let tts = Arc::new(crate::voice::FakeTts::new(Duration::from_millis(60)));
        let brain = Brain::new(
            BrainConfig { turn_gap_ms: 20, proactive: false, skills_dir: skills.to_str().unwrap().into(), ..Default::default() },
            MoodConfig::default(),
            Arc::new(speaker),
            Arc::new(FakeLlm(|_, _| "{}".into())),
            Arc::new(FakeEmbed),
            mem,
            "s1".into(),
            bus.clone(),
        )
        .with_voice(tts, VoiceConfig { enabled: true, ..Default::default() })
        .with_operator(OperatorConfig { backend: "local".into(), ..Default::default() });
        tokio::spawn(brain.run(bus.subscribe()));

        bus.publish(Event::new(TYPED_TEXT, json!({"text": "tell me a bit"})));
        wait_for(&mut rx, SPEECH_START).await;
        tokio::time::sleep(Duration::from_millis(140)).await;
        bus.publish(Event::new(FINAL_TEXT, json!({"utterance_id": 1, "text": "not bad, right?"})));
        let tc = wait_for(&mut rx, TURN_CANCEL).await;
        assert_eq!(tc.data["reason"], "interject_resume");
        wait_for(&mut rx, SPEECH_END).await;
        wait_for(&mut rx, REPLY).await;
        let last_sys = prompts.lock().unwrap().last().unwrap().clone();
        assert!(last_sys.contains("Unfinished thought you got cut off mid-sentence on"), "prompt was: {last_sys}");
        assert!(last_sys.contains("third fourth fifth sixth seventh eighth"), "missing remainder: {last_sys}");
    }

    #[tokio::test]
    async fn thinker_queue_drives_proactive_speech_without_idle_thinker_calls() {
        let dir = tempfile::tempdir().unwrap();
        let mem = Arc::new(Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap());
        let skills = dir.path().join("skills");
        std::fs::create_dir(&skills).unwrap();
        let bus = Bus::new();
        let mut rx = bus.subscribe();
        let thinker_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let tc2 = thinker_calls.clone();
        let thinker = FakeLlm(move |_, _| {
            tc2.fetch_add(1, Ordering::Relaxed);
            json!({
                "goal": "roast his build",
                "why": "curious",
                "queue": [{"what": "ask if the build actually compiled", "urgency": "soon"}]
            })
            .to_string()
        });
        let speaker = FakeLlm(|msgs: &[Msg], _| {
            let last = &msgs.last().unwrap().content;
            if last.starts_with("(Nobody") {
                "MOOD: teasing | 0.0 | 0.0 | chill\nSo did that build actually compile or did it explode?".into()
            } else {
                "MOOD: neutral | 0.0 | 0.0 | chill\nYo what is up.".into()
            }
        });
        let brain = Brain::new(
            BrainConfig { turn_gap_ms: 10, proactive: true, idle_s: 0.2, proactive_cooldown_s: 0.0, skills_dir: skills.to_str().unwrap().into(), ..Default::default() },
            MoodConfig::default(),
            Arc::new(speaker),
            Arc::new(thinker),
            Arc::new(FakeEmbed),
            mem,
            "s1".into(),
            bus.clone(),
        );
        tokio::spawn(brain.run(bus.subscribe()));

        bus.publish(Event::new(TYPED_TEXT, json!({"text": "hey nova"})));
        wait_for(&mut rx, THOUGHT).await;
        let own = wait_for(&mut rx, REPLY).await;
        assert_eq!(own.data["proactive"], true);
        assert_eq!(thinker_calls.load(Ordering::Relaxed), 1, "zero idle thinker calls allowed");
    }

    #[tokio::test]
    async fn unaddressed_side_talk_is_ignored_while_comedic_opening_chimes_in_once() {
        let dir = tempfile::tempdir().unwrap();
        let mem = Arc::new(Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap());
        let skills = dir.path().join("skills");
        std::fs::create_dir(&skills).unwrap();
        let bus = Bus::new();
        let mut rx = bus.subscribe();
        let speaker_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let sc2 = speaker_calls.clone();
        let speaker = FakeLlm(move |_, _| {
            sc2.fetch_add(1, Ordering::Relaxed);
            "MOOD: teasing | 0.0 | 0.0 | chill\nBro really missed point blank.".into()
        });
        let op_cfg = OperatorConfig {
            backend: "local".into(),
            chime_in_cooldown_s: 30.0,
            ..Default::default()
        };
        let brain = Brain::new(
            BrainConfig {
                turn_gap_ms: 20,
                proactive: false,
                skills_dir: skills.to_str().unwrap().into(),
                ..Default::default()
            },
            MoodConfig::default(),
            Arc::new(speaker),
            Arc::new(FakeLlm(|_, _| "{}".into())),
            Arc::new(FakeEmbed),
            mem,
            "s1".into(),
            bus.clone(),
        )
        .with_operator(op_cfg);
        brain.set_situation_mode("voice_call");
        tokio::spawn(brain.run(bus.subscribe()));

        // 1. Routine unaddressed Mumble side-talk -> Ignore("not_addressed")
        bus.publish(Event::new(FINAL_TEXT, json!({"utterance_id": 1, "text": "push mid bro he is low"})));
        let dec1 = wait_for(&mut rx, OPERATOR_DECISION).await;
        assert_eq!(dec1.data["action"]["Ignore"], "not_addressed");
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(speaker_calls.load(Ordering::Relaxed), 0);

        // 2. Comedic blunder -> ChimeIn -> 1 reply
        bus.publish(Event::new(FINAL_TEXT, json!({"utterance_id": 2, "text": "no way i just whiffed that point blank"})));
        let dec2 = wait_for(&mut rx, OPERATOR_DECISION).await;
        assert_eq!(dec2.data["action"], "ChimeIn");
        let rep = wait_for(&mut rx, REPLY).await;
        assert!(rep.data["text"].as_str().unwrap().contains("missed"));
        assert_eq!(speaker_calls.load(Ordering::Relaxed), 1);

        // 3. Second comedic blunder within cooldown -> suppressed
        bus.publish(Event::new(FINAL_TEXT, json!({"utterance_id": 3, "text": "oops i threw the whole round again"})));
        let dec3 = wait_for(&mut rx, OPERATOR_DECISION).await;
        assert_eq!(dec3.data["action"], "ChimeIn");
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(speaker_calls.load(Ordering::Relaxed), 1, "cooldown should block second chime-in");
    }

    #[tokio::test]
    async fn stale_board_from_prior_session_is_discarded_and_thinker_survives_turn_cancel() {
        let dir = tempfile::tempdir().unwrap();
        let mem = Arc::new(Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap());
        let skills = dir.path().join("skills");
        std::fs::create_dir(&skills).unwrap();

        let stale = Board {
            session: "s0".into(),
            goal: "stale s0 hook".into(),
            queue: vec![Intention { what: "stale push".into(), urgency: "soon".into() }],
            ..Default::default()
        };
        mem.set_state("board", &serde_json::to_string(&stale).unwrap()).await.unwrap();

        let emb_short = FakeEmbed.embed("Hey how is the Rust voice engine").unwrap();
        mem.add_turn("s0", "user", "I want to do something.", None, Some(&emb_short)).await.unwrap();
        mem.add_turn(
            "s0",
            "user",
            "We built a custom Rust voice engine on Vulkan.",
            None,
            Some(&emb_short),
        )
        .await
        .unwrap();

        let prompts = Arc::new(Mutex::new(vec![]));
        let p2 = prompts.clone();
        let speaker = FakeLlm(move |msgs: &[Msg], _| {
            let sys = msgs.iter().filter(|m| m.role == "system").map(|m| m.content.as_str()).collect::<Vec<_>>().join("\n\n");
            p2.lock().unwrap().push(sys);
            "MOOD: chill | 0.0 | 0.0 | chill\nEngine is humming nicely.".into()
        });
        let thinker = FakeLlm(|_, _| json!({"goal": "chat about rust", "why": "fresh session"}).to_string());
        let bus = Bus::new();
        let mut rx = bus.subscribe();
        let brain = Brain::new(
            BrainConfig {
                turn_gap_ms: 10,
                proactive: false,
                skills_dir: skills.to_str().unwrap().into(),
                ..Default::default()
            },
            MoodConfig::default(),
            Arc::new(speaker),
            Arc::new(thinker),
            Arc::new(FakeEmbed),
            mem.clone(),
            "s1".into(),
            bus.clone(),
        );
        // Simulate left-over turn cancel from Stop/barge-in before any turn in s1.
        brain.cancel_active_turn("ui_interrupt");

        tokio::spawn(brain.run(bus.subscribe()));
        bus.publish(Event::new(TYPED_TEXT, json!({"text": "Hey how is the Rust voice engine"})));
        wait_for(&mut rx, REPLY).await;

        let sp = prompts.lock().unwrap().last().unwrap().clone();
        assert!(!sp.contains("stale s0 hook"), "stale board leaked: {sp}");
        assert!(!sp.contains("I want to do something."), "short fragment leaked: {sp}");
        assert!(sp.contains("Recalled from previous sessions"), "missing background header: {sp}");
        assert!(sp.contains("We built a custom Rust voice engine on Vulkan."), "missing full recalled turn: {sp}");

        wait_for(&mut rx, THOUGHT).await;
        let saved: Board = serde_json::from_str(&mem.get_state("board").await.unwrap().unwrap()).unwrap();
        assert_eq!(saved.session, "s1");
        assert_eq!(saved.goal, "chat about rust");
    }

    #[tokio::test]
    async fn brain_identifies_speakers_adapts_to_situation_and_handles_stream_chat() {
        let dir = tempfile::tempdir().unwrap();
        let mem = Arc::new(Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap());
        let skills = dir.path().join("skills");
        std::fs::create_dir(&skills).unwrap();
        let prompts = Arc::new(Mutex::new(vec![]));
        let p2 = prompts.clone();
        let speaker = FakeLlm(move |msgs: &[Msg], _| {
            let sys = msgs.iter().filter(|m| m.role == "system").map(|m| m.content.as_str()).collect::<Vec<_>>().join("\n\n");
            p2.lock().unwrap().push(sys);
            "MOOD: teasing | 0.0 | 0.0 | teasing\nGood shot, viewer.".into()
        });
        let bus = Bus::new();
        let mut rx = bus.subscribe();
        let brain = Brain::new(
            BrainConfig {
                turn_gap_ms: 10,
                proactive: false,
                skills_dir: skills.to_str().unwrap().into(),
                ..Default::default()
            },
            MoodConfig::default(),
            Arc::new(speaker),
            Arc::new(FakeLlm(|_, _| "{}".into())),
            Arc::new(FakeEmbed),
            mem.clone(),
            "s1".into(),
            bus.clone(),
        )
        .with_situation(SituationConfig {
            mode: "livestream".into(),
            poll_interval_s: 30.0,
            chat_cooldown_s: 0.0,
        })
        .with_operator(OperatorConfig {
            backend: "local".into(),
            ..Default::default()
        });
        brain.set_situation_mode("livestream");

        tokio::spawn(brain.run(bus.subscribe()));
        bus.publish(Event::new(
            CHAT_MESSAGE,
            json!({"author": "pixel_kat", "platform": "twitch", "text": "Nova check out this clutch!"}),
        ));
        let ut = wait_for(&mut rx, USER_TURN).await;
        assert_eq!(ut.data["speaker"]["name"], "pixel_kat");
        assert_eq!(ut.data["speaker"]["channel"], "stream_chat");
        assert_eq!(ut.data["speaker"]["trusted"], false);

        wait_for(&mut rx, REPLY).await;
        let sp = prompts.lock().unwrap().last().unwrap().clone();
        assert!(sp.contains("Livestream"), "missing livestream scene: {sp}");
        assert!(sp.contains("pixel_kat"), "missing viewer name: {sp}");
        assert!(sp.contains("untrusted"), "missing untrusted tag: {sp}");
    }

    #[tokio::test]
    async fn streaming_speaker_starts_first_clause_tts_before_second_clause_finishes() {
        struct TwoClauseStreamLlm;
        impl Llm for TwoClauseStreamLlm {
            fn chat(&self, _messages: Vec<Msg>, _json: bool) -> futures::future::BoxFuture<'_, Result<crate::llm::ChatReply>> {
                Box::pin(async { unreachable!("chat_stream should be used") })
            }
            fn chat_stream(
                &self,
                _messages: Vec<Msg>,
                _json: bool,
                mut on_delta: Box<dyn FnMut(&str) + Send>,
            ) -> futures::future::BoxFuture<'_, Result<crate::llm::ChatReply>> {
                Box::pin(async move {
                    let p1 = "MOOD: teasing | 0.0 | 0.0 | smug\nFirst clause lands fast. Second";
                    on_delta(p1);
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    let p2 = " clause finishes while speaking.";
                    on_delta(p2);
                    Ok(crate::llm::ChatReply {
                        text: format!("{p1}{p2}"),
                        prompt_tokens: 100,
                        completion_tokens: 20,
                        secs: 0.25,
                    })
                })
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let mem = Arc::new(Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap());
        let skills = dir.path().join("skills");
        std::fs::create_dir(&skills).unwrap();
        let bus = Bus::new();
        let mut rx = bus.subscribe();
        let tts = Arc::new(crate::voice::FakeTts::new(Duration::from_millis(10)));
        let brain = Brain::new(
            BrainConfig { turn_gap_ms: 10, proactive: false, skills_dir: skills.to_str().unwrap().into(), ..Default::default() },
            MoodConfig::default(),
            Arc::new(TwoClauseStreamLlm),
            Arc::new(FakeLlm(|_, _| "{}".into())),
            Arc::new(FakeEmbed),
            mem,
            "s1".into(),
            bus.clone(),
        )
        .with_voice(tts, VoiceConfig { enabled: true, ..Default::default() });
        tokio::spawn(brain.run(bus.subscribe()));

        let t0 = Instant::now();
        bus.publish(Event::new(TYPED_TEXT, json!({"text": "go"})));
        wait_for(&mut rx, SPEECH_START).await;
        assert!(t0.elapsed() < Duration::from_millis(150), "TTS waited for second clause: {:?}", t0.elapsed());

        let rep = wait_for(&mut rx, REPLY).await;
        assert_eq!(rep.data["text"], "First clause lands fast. Second clause finishes while speaking.");
        let end = wait_for(&mut rx, SPEECH_END).await;
        assert_eq!(end.data["spoken_text"], "First clause lands fast. Second clause finishes while speaking.");
        assert_eq!(end.data["interrupted"], false);
    }
}
