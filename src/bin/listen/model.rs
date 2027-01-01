//! Incremental projection of the event stream for the native monitor.
use serde_json::{Map, Value};
use std::cmp::{Ordering, Reverse};
use std::collections::{BinaryHeap, VecDeque};
use vtuber::events::{self, Event};

const HISTORY_LIMIT: usize = 500;
const METRIC_LIMIT: usize = 500;

// Values are validated before insertion, so total ordering is well-defined.
#[derive(Clone, Copy, Debug)]
struct Sample(f64);

impl PartialEq for Sample {
    fn eq(&self, other: &Self) -> bool {
        self.0.total_cmp(&other.0) == Ordering::Equal
    }
}
impl Eq for Sample {}
impl PartialOrd for Sample {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Sample {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0)
    }
}

/// One measured value over the session.
#[derive(Default)]
pub struct Metric {
    pub latest: Option<f64>,
    /// The newest 500, for the small chart.
    pub trend: VecDeque<f64>,
    // The lower 95 percent and the rest, so that p95 is always on top without sorting.
    lower: BinaryHeap<Sample>,
    upper: BinaryHeap<Reverse<Sample>>,
    sum: f64,
}

impl Metric {
    // Missing, negative and broken values are ignored.
    fn push(&mut self, value: Option<f64>) {
        let Some(value) = value.filter(|v| v.is_finite() && *v >= 0.0) else {
            return;
        };
        if self.trend.len() == METRIC_LIMIT {
            self.trend.pop_front();
        }
        self.trend.push_back(value);
        self.sum += value;
        self.latest = Some(value);
        let sample = Sample(value);
        if self.lower.peek().is_none_or(|top| sample <= *top) {
            self.lower.push(sample);
        } else {
            self.upper.push(Reverse(sample));
        }
        let count = self.lower.len() + self.upper.len();
        let target = count - count / 20;
        while self.lower.len() > target {
            self.upper.push(Reverse(self.lower.pop().unwrap()));
        }
        while self.lower.len() < target {
            self.lower.push(self.upper.pop().unwrap().0);
        }
    }

    /// Over the whole session.
    pub fn mean(&self) -> Option<f64> {
        let count = self.lower.len() + self.upper.len();
        (count != 0).then(|| self.sum / count as f64)
    }

    /// 95 percent of all values are at or under this one.
    pub fn p95(&self) -> Option<f64> {
        self.lower.peek().map(|v| v.0)
    }
}

/// The operator's last judgement. Scores are 0 to 1.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GateSummary {
    pub source: String,
    pub action: String,
    pub addressed: f64,
    pub comedic: f64,
    pub turn_complete: f64,
    pub latency_ms: f64,
}

/// Everything the window shows, worked out from events.
#[derive(Default)]
pub struct Model {
    /// The newest 500 events of any kind.
    pub history: VecDeque<Event>,
    /// The events worth reading, without the many mouth poses and measurements. Not limited.
    pub session: VecDeque<Event>,
    pub board: Value,
    pub mood: Value,
    /// One point for each thought: pleasantness moved to 0 to 1, and energy.
    pub mood_history: Vec<[f32; 2]>,
    pub queue: Vec<(String, String)>,
    pub last_gate: Option<GateSummary>,
    pub situation_mode: String,
    pub situation_label: String,
    /// Name, role and similarity of the voice.
    pub last_speaker: Option<(String, String, Option<f64>)>,
    /// When a goal last changed, on the clock of the events.
    pub goal_changed: Option<f64>,
    pub partial: String,
    pub started: bool,
    pub ended: bool,
    /// Events that were lost because the window was too slow.
    pub missed: u64,
    /// Voice detection in ms, Whisper's real-time factor, memory search in ms, the model in seconds
    /// and the whole reply in seconds.
    pub metrics: [Metric; 5],
    pub vad_max: Metric,
    pub backlog: Metric,
    pub embed: Metric,
    pub audio: Metric,
    pub wait: Metric,
    pub end_wait: Metric,
    pub asr: Metric,
    pub ttfa: Metric,
    pub playback: Metric,
    voice: bool,
    speaking: bool,
    thinking: bool,
    utterance: Option<u64>,
    closed_utterance: Option<u64>,
}

impl Model {
    /// Takes in one event.
    pub fn apply(&mut self, e: Event) {
        if e.kind == events::SESSION_START {
            *self = Self::default();
            self.started = true;
        }
        if !self.ended {
            match e.kind.as_str() {
                events::SESSION_END => {
                    self.ended = true;
                    self.voice = false;
                    self.speaking = false;
                    self.thinking = false;
                    self.partial.clear();
                }
                events::VOICE_START => {
                    self.voice = true;
                    self.utterance = e.uid();
                    self.partial.clear();
                }
                events::VOICE_END => {
                    self.end_wait
                        .push(e.data.get("silence_wait_s").and_then(Value::as_f64));
                    if e.uid().is_none() || e.uid() == self.utterance {
                        self.voice = false;
                    }
                }
                events::PARTIAL_TEXT => {
                    let uid = e.uid();
                    let newer_than_closed = match (uid, self.closed_utterance) {
                        (Some(id), Some(closed)) => id > closed,
                        _ => true,
                    };
                    if newer_than_closed && (self.utterance.is_none() || uid == self.utterance) {
                        self.partial = e.text().to_owned();
                    }
                }
                events::FINAL_TEXT | events::VOICE_DISCARD => {
                    if let Some(id) = e.uid() {
                        self.closed_utterance =
                            Some(self.closed_utterance.map_or(id, |old| old.max(id)));
                    }
                    if e.uid().is_none() || e.uid() == self.utterance {
                        self.partial.clear();
                        self.voice = false;
                    }
                    if e.kind == events::FINAL_TEXT {
                        self.metrics[1].push(e.data.get("rtf").and_then(Value::as_f64));
                        self.audio
                            .push(e.data.get("audio_s").and_then(Value::as_f64));
                        self.wait.push(e.data.get("wait_s").and_then(Value::as_f64));
                        self.asr.push(e.data.get("asr_s").and_then(Value::as_f64));
                    }
                }
                events::USER_TURN => {
                    self.thinking = true;
                    self.partial.clear();
                    if let Some(spk) = e.data.get("speaker") {
                        let name = spk["name"].as_str().unwrap_or("Host").to_string();
                        let role = spk["role"].as_str().unwrap_or("owner").to_string();
                        let sim = spk["similarity"].as_f64();
                        self.last_speaker = Some((name, role, sim));
                    }
                }
                events::REPLY => {
                    self.thinking = false;
                    if let Some(mood) = e.data.get("mood").filter(|v| v.is_object()) {
                        self.mood = mood.clone();
                    }
                    if let Some(goal) = e.data.get("goal") {
                        self.set_board_field("goal", goal);
                    }
                    self.embed.push(
                        e.data
                            .get("timings")
                            .and_then(|v| v.get("embed_ms"))
                            .and_then(Value::as_f64),
                    );
                    for (index, key) in [(2, "retrieve_ms"), (3, "speaker_s"), (4, "total_s")] {
                        self.metrics[index].push(
                            e.data
                                .get("timings")
                                .and_then(|v| v.get(key))
                                .and_then(Value::as_f64),
                        );
                    }
                }
                events::THOUGHT => {
                    if e.data["goal_changed"] == true {
                        self.goal_changed = Some(e.t);
                    }
                    let mood = &e.data["mood"];
                    if let (Some(v), Some(a)) = (mood["valence"].as_f64(), mood["energy"].as_f64())
                    {
                        self.mood_history.push([((v + 1.) / 2.) as f32, a as f32]);
                    }
                    for key in ["goal", "why", "plan", "notes", "bring_up"] {
                        if let Some(value) = e.data.get(key) {
                            self.set_board_field(key, value);
                        }
                    }
                    if let Some(mood) = e.data.get("mood").filter(|v| v.is_object()) {
                        self.mood = mood.clone();
                    }
                    if let Some(items) = e.data.get("queue").and_then(Value::as_array) {
                        self.queue = items
                            .iter()
                            .filter_map(|q| {
                                let what = q.get("what").and_then(Value::as_str)?.trim();
                                if what.is_empty() {
                                    return None;
                                }
                                let urgency = q.get("urgency").and_then(Value::as_str).unwrap_or("lull");
                                Some((what.to_string(), urgency.to_string()))
                            })
                            .collect();
                    }
                }
                events::OPERATOR_DECISION => {
                    let action = format_gate_action(&e.data["action"]);
                    let scores = &e.data["scores"];
                    self.last_gate = Some(GateSummary {
                        source: e.data["source"].as_str().unwrap_or("local").to_string(),
                        action,
                        addressed: scores["addressed_to_nova"].as_f64().unwrap_or(0.0),
                        comedic: scores["comedic_opening"].as_f64().unwrap_or(0.0),
                        turn_complete: scores["turn_complete"].as_f64().unwrap_or(0.0),
                        latency_ms: e.data["latency_ms"].as_f64().unwrap_or(0.0),
                    });
                }
                events::SITUATION_CHANGE => {
                    self.situation_mode = e.data["mode"].as_str().unwrap_or("auto").to_string();
                    self.situation_label = e.data["label"].as_str().unwrap_or("Auto: Direct 1:1").to_string();
                }
                events::PERF => {
                    self.metrics[0].push(
                        e.data
                            .get("vad_us_avg")
                            .and_then(Value::as_f64)
                            .map(|v| v / 1000.0),
                    );
                    self.vad_max.push(
                        e.data
                            .get("vad_us_max")
                            .and_then(Value::as_f64)
                            .map(|v| v / 1000.0),
                    );
                    self.backlog
                        .push(e.data.get("backlog_ms_max").and_then(Value::as_f64));
                }
                events::SPEECH_START => self.speaking = true,
                events::SPEECH_END => {
                    self.speaking = false;
                    self.ttfa
                        .push(e.data.get("ttfa_ms").and_then(Value::as_f64));
                    self.playback
                        .push(e.data.get("playback_s").and_then(Value::as_f64));
                }
                events::TURN_CANCEL => {
                    self.speaking = false;
                    self.thinking = false;
                }
                events::LLM_ERROR => self.thinking = false,

                _ => {}
            }
        }
        if !matches!(
            e.kind.as_str(),
            events::SPEECH_VISEME | events::AVATAR_TELEMETRY | events::PERF | events::PARTIAL_TEXT
        ) {
            self.session.push_back(e.clone());
        }
        if self.history.len() == HISTORY_LIMIT {
            self.history.pop_front();
        }
        self.history.push_back(e);
    }

    fn set_board_field(&mut self, key: &str, value: &Value) {
        if !self.board.is_object() {
            self.board = Value::Object(Map::new());
        }
        self.board
            .as_object_mut()
            .unwrap()
            .insert(key.to_owned(), value.clone());
    }

    /// Notes that `n` events were lost. What she is doing is unknown until the next event.
    pub fn lagged(&mut self, n: u64) {
        self.missed = self.missed.saturating_add(n);
        self.voice = false;
        self.speaking = false;
        self.thinking = false;
        self.partial.clear();
        if let Some(id) = self.utterance.take() {
            self.closed_utterance = Some(self.closed_utterance.map_or(id, |old| old.max(id)));
        }
    }

    /// One word for what she is doing now.
    pub fn activity(&self) -> &'static str {
        if self.ended {
            "Ended"
        } else if !self.started {
            "Starting"
        } else if self.speaking {
            "Speaking"
        } else if self.voice {
            "Listening"
        } else if self.thinking {
            "Thinking"
        } else {
            "Idle"
        }
    }
}

fn format_gate_action(v: &Value) -> String {
    if let Some(s) = v.as_str() {
        return s.to_string();
    }
    if let Some(obj) = v.as_object() {
        if let Some(why) = obj.get("Ignore").and_then(Value::as_str) {
            return format!("Ignored ({})", why.replace('_', " "));
        }
        if let Some(ms) = obj.get("WaitMore").and_then(Value::as_u64) {
            return format!("Hold (+{ms} ms)");
        }
    }
    "--".into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn event(kind: &str, data: Value) -> Event {
        Event::new(kind, data)
    }
    #[test]
    fn session_survives_speech_frames_and_resets_only_on_new_session() {
        let mut m = Model::default();
        m.apply(event(events::SESSION_START, json!({})));
        m.apply(event(events::FINAL_TEXT, json!({"text":"Hello"})));
        m.apply(event(events::REPLY, json!({"text":"Hey!"})));
        for _ in 0..6000 {
            m.apply(event(events::SPEECH_VISEME, json!({"viseme":"aa"})));
        }
        for kind in [events::AVATAR_TELEMETRY, events::PERF, events::PARTIAL_TEXT] {
            m.apply(event(kind, json!({})));
        }
        m.apply(event(events::SESSION_END, json!({})));
        assert_eq!(m.history.len(), HISTORY_LIMIT);
        assert_eq!(m.session.len(), 4);
        assert_eq!(m.session[1].text(), "Hello");
        assert_eq!(m.session[2].text(), "Hey!");
        m.apply(event(events::SESSION_START, json!({})));
        assert_eq!(m.session.len(), 1);
    }

    #[test]
    fn history_eviction_preserves_projection_and_metrics() {
        let mut m = Model::default();
        m.apply(event(events::SESSION_START, json!({})));
        m.apply(event(
            events::THOUGHT,
            json!({"goal":"help", "mood":{"valence":1}}),
        ));
        m.apply(event(events::PERF, json!({"vad_us_avg": 2000})));
        for i in 0..510 {
            m.apply(event("other", json!({"i":i})));
        }
        assert_eq!(m.history.len(), 500);
        assert_eq!(m.history[0].data["i"], 10);
        assert_eq!(m.board["goal"], "help");
        assert_eq!(m.mood["valence"], 1);
        assert_eq!(m.metrics[0].latest, Some(2.0));
    }
    #[test]
    fn lifecycle_stale_text_cancel_lag_and_reset() {
        let mut m = Model::default();
        assert_eq!(m.activity(), "Starting");
        m.apply(event(events::SESSION_START, json!({})));
        m.apply(event(events::VOICE_START, json!({"utterance_id":2})));
        m.apply(event(
            events::PARTIAL_TEXT,
            json!({"utterance_id":2,"text":"new"}),
        ));
        m.apply(event(events::FINAL_TEXT, json!({"utterance_id":1})));
        assert_eq!(m.partial, "new");
        m.apply(event(events::FINAL_TEXT, json!({"utterance_id":2})));
        m.apply(event(
            events::PARTIAL_TEXT,
            json!({"utterance_id":2,"text":"stale"}),
        ));
        assert!(m.partial.is_empty());
        m.apply(event(events::USER_TURN, json!({})));
        assert_eq!(m.activity(), "Thinking");
        m.apply(event(events::REPLY, json!({})));
        assert_eq!(m.activity(), "Idle");
        m.apply(event(events::SPEECH_START, json!({})));
        assert_eq!(m.activity(), "Speaking");
        m.apply(event(events::TURN_CANCEL, json!({})));
        assert_eq!(m.activity(), "Idle");
        m.lagged(4);
        m.lagged(3);
        assert_eq!(m.missed, 7);
        m.apply(event(events::SESSION_END, json!({})));
        m.apply(event(events::SPEECH_START, json!({})));
        assert_eq!(m.activity(), "Ended");
        m.apply(event(events::SESSION_START, json!({})));
        assert_eq!(m.activity(), "Idle");
        assert_eq!(m.missed, 0);
        assert_eq!(m.history.len(), 1);
    }
    #[test]
    fn metrics_cover_the_session_and_validate_input() {
        let mut m = Model::default();
        m.apply(event(events::PERF, json!({"vad_us_avg":-1})));
        m.apply(event(events::PERF, json!({"vad_us_avg":"bad"})));
        assert_eq!(m.metrics[0].mean(), None);
        for i in 1..=1000 {
            m.apply(event(events::FINAL_TEXT, json!({"rtf":i})));
        }
        assert_eq!(m.metrics[1].trend.len(), 500);
        assert_eq!(m.metrics[1].mean(), Some(500.5));
        assert_eq!(m.metrics[1].p95(), Some(950.0));
        m.apply(event(
            events::PERF,
            json!({"vad_us_max": 3000, "backlog_ms_max": 4}),
        ));
        m.apply(event(events::VOICE_END, json!({"silence_wait_s": 0.5})));
        m.apply(event(
            events::FINAL_TEXT,
            json!({"audio_s": 2, "wait_s": 0.1, "asr_s": 0.3}),
        ));
        m.apply(event(events::REPLY, json!({"timings": {"embed_ms": 6}})));
        m.apply(event(
            events::SPEECH_END,
            json!({"ttfa_ms": 120, "playback_s": 1.2}),
        ));
        assert_eq!(m.ttfa.latest, Some(120.0));
        assert_eq!(m.playback.latest, Some(1.2));
        assert_eq!(m.vad_max.latest, Some(3.0));
        assert_eq!(m.backlog.latest, Some(4.0));
        assert_eq!(m.embed.latest, Some(6.0));
        assert_eq!(m.audio.latest, Some(2.0));
        assert_eq!(m.wait.latest, Some(0.1));
        assert_eq!(m.end_wait.latest, Some(0.5));
        assert_eq!(m.asr.latest, Some(0.3));

        m.apply(event(
            events::OPERATOR_DECISION,
            json!({
                "source": "local",
                "latency_ms": 0.4,
                "action": {"Ignore": "not_addressed"},
                "scores": {"addressed_to_nova": 0.2, "comedic_opening": 0.15, "turn_complete": 0.85}
            }),
        ));
        let gate = m.last_gate.as_ref().unwrap();
        assert_eq!(gate.action, "Ignored (not addressed)");
        assert_eq!(gate.source, "local");
    }
}
