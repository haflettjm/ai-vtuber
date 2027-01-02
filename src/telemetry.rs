//! Backend session telemetry: rolling p50/p95/p99 latency histograms (`vt-lv0.6`),
//! event-bus lag and throughput counters, and correlated turn/agent trace spans.
//! Modeled after `@earendil-works/pi-telemetry` without external collectors.

use crate::events::{self, Bus, Event};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Maximum samples retained in each rolling histogram ring buffer.
const RING_CAP: usize = 512;
/// Rolling window used for recent percentile summaries.
const WINDOW_S: f64 = 300.0;
/// Maximum correlated traces kept in memory.
const KEEP_TRACES: usize = 120;
/// Maximum spans per trace.
const MAX_SPANS_PER_TRACE: usize = 40;

fn wall_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64() * 1000.0)
}

#[derive(Debug, Clone, Default)]
struct Histogram {
    samples: VecDeque<(f64, f64)>, // (wall_s, value)
    count: u64,
    sum: f64,
    min: f64,
    max: f64,
}

impl Histogram {
    fn record(&mut self, value: f64, now_s: f64) {
        if !value.is_finite() || value < 0.0 {
            return;
        }
        if self.count == 0 {
            self.min = value;
            self.max = value;
        } else {
            self.min = self.min.min(value);
            self.max = self.max.max(value);
        }
        self.count += 1;
        self.sum += value;
        if self.samples.len() >= RING_CAP {
            self.samples.pop_front();
        }
        self.samples.push_back((now_s, value));
    }

    fn summary(&self, now_s: f64, window_s: Option<f64>) -> Value {
        let mut vals: Vec<f64> = self
            .samples
            .iter()
            .filter(|(t, _)| window_s.is_none_or(|w| now_s - *t <= w))
            .map(|(_, v)| *v)
            .collect();
        if vals.is_empty() {
            return json!({
                "count": 0,
                "total_count": self.count,
                "p50": Value::Null,
                "p95": Value::Null,
                "p99": Value::Null,
                "mean": Value::Null,
                "min": Value::Null,
                "max": Value::Null,
            });
        }
        vals.sort_by(f64::total_cmp);
        let sum: f64 = vals.iter().sum();
        json!({
            "count": vals.len(),
            "total_count": self.count,
            "p50": round2(percentile(&vals, 0.50)),
            "p95": round2(percentile(&vals, 0.95)),
            "p99": round2(percentile(&vals, 0.99)),
            "mean": round2(sum / vals.len() as f64),
            "min": round2(vals[0]),
            "max": round2(vals[vals.len() - 1]),
        })
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p.clamp(0.0, 1.0)).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredSpan {
    pub id: String,
    pub trace_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    pub name: String,
    pub started_ms: f64,
    pub ended_ms: f64,
    pub duration_ms: f64,
    pub status: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub attributes: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredTrace {
    pub trace_id: String,
    pub kind: String,
    pub started_ms: f64,
    pub updated_ms: f64,
    pub spans: Vec<StoredSpan>,
}

#[derive(Default)]
struct State {
    boot_wall_s: f64,
    histograms: BTreeMap<String, Histogram>,
    counters: BTreeMap<String, u64>,
    gauges: BTreeMap<String, f64>,
    traces: VecDeque<StoredTrace>,
    next_span: u64,
    next_trace: u64,
    // Correlation helpers for the bus follower.
    last_voice_end_wall_s: Option<f64>,
    last_voice_start_during_speech_s: Option<f64>,
    nova_speaking: bool,
    active_turn_trace: Option<String>,
    window_events: VecDeque<f64>,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| {
    let now_s = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    Mutex::new(State {
        boot_wall_s: now_s,
        ..Default::default()
    })
});

fn now_s() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

/// Record a timing or measurement in milliseconds (or native unit named by the key).
pub fn record(metric: &str, value: f64) {
    if !value.is_finite() || value < 0.0 {
        return;
    }
    if let Ok(mut s) = STATE.lock() {
        let t = now_s();
        s.histograms.entry(metric.to_string()).or_default().record(value, t);
    }
}

/// Increment a named counter by `delta`.
pub fn inc(counter: &str, delta: u64) {
    if let Ok(mut s) = STATE.lock() {
        *s.counters.entry(counter.to_string()).or_insert(0) += delta;
    }
}

/// Set a named gauge value.
pub fn gauge(name: &str, value: f64) {
    if value.is_finite() && let Ok(mut s) = STATE.lock() {
        s.gauges.insert(name.to_string(), round2(value));
    }
}

/// Record a broadcast subscriber lag event.
pub fn record_lag(subscriber: &str, missed: u64) {
    inc(&format!("bus_lagged.{subscriber}"), 1);
    inc(&format!("bus_missed.{subscriber}"), missed);
    inc("bus_lagged_total", 1);
    inc("bus_missed_events_total", missed);
}

/// Allocate a new correlated trace id (e.g. `turn-000001` or `pi-000003`).
pub fn new_trace(kind: &str) -> String {
    let mut s = STATE.lock().unwrap();
    s.next_trace += 1;
    let id = format!("{kind}-{:06}", s.next_trace);
    let now_ms = wall_ms();
    if s.traces.len() >= KEEP_TRACES {
        s.traces.pop_front();
    }
    s.traces.push_back(StoredTrace {
        trace_id: id.clone(),
        kind: kind.to_string(),
        started_ms: now_ms,
        updated_ms: now_ms,
        spans: Vec::new(),
    });
    id
}

/// RAII span that records its duration and attaches to a trace on drop.
pub struct Span {
    trace_id: String,
    parent_id: Option<String>,
    name: String,
    started_instant: Instant,
    started_ms: f64,
    status: &'static str,
    attributes: BTreeMap<String, Value>,
    metric: Option<String>,
}

impl Span {
    pub fn start(trace_id: impl Into<String>, name: impl Into<String>, metric: Option<&str>) -> Self {
        Self {
            trace_id: trace_id.into(),
            parent_id: None,
            name: name.into(),
            started_instant: Instant::now(),
            started_ms: wall_ms(),
            status: "ok",
            attributes: BTreeMap::new(),
            metric: metric.map(str::to_string),
        }
    }

    pub fn with_attr(mut self, key: &str, val: Value) -> Self {
        self.attributes.insert(key.to_string(), val);
        self
    }

    pub fn set_attr(&mut self, key: &str, val: Value) {
        self.attributes.insert(key.to_string(), val);
    }

    pub fn set_error(&mut self, message: &str) {
        self.status = "error";
        let short: String = message.chars().take(240).collect();
        self.attributes.insert("error".into(), json!(short));
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        let dur_ms = self.started_instant.elapsed().as_secs_f64() * 1000.0;
        let ended_ms = wall_ms();
        let t = ended_ms / 1000.0;
        if let Ok(mut s) = STATE.lock() {
            if let Some(m) = &self.metric {
                s.histograms.entry(m.clone()).or_default().record(dur_ms, t);
            }
            s.next_span += 1;
            let span = StoredSpan {
                id: format!("sp-{:06}", s.next_span),
                trace_id: self.trace_id.clone(),
                parent_id: self.parent_id.clone(),
                name: self.name.clone(),
                started_ms: self.started_ms,
                ended_ms,
                duration_ms: round2(dur_ms),
                status: self.status.to_string(),
                attributes: std::mem::take(&mut self.attributes),
            };
            if let Some(tr) = s.traces.iter_mut().rev().find(|x| x.trace_id == self.trace_id) {
                tr.updated_ms = ended_ms;
                if tr.spans.len() < MAX_SPANS_PER_TRACE {
                    tr.spans.push(span);
                }
            } else {
                if s.traces.len() >= KEEP_TRACES {
                    s.traces.pop_front();
                }
                s.traces.push_back(StoredTrace {
                    trace_id: self.trace_id.clone(),
                    kind: "custom".into(),
                    started_ms: self.started_ms,
                    updated_ms: ended_ms,
                    spans: vec![span],
                });
            }
        }
    }
}

fn push_event_span(trace_id: &str, name: &str, duration_ms: f64, status: &str, attrs: BTreeMap<String, Value>) {
    let ended_ms = wall_ms();
    let started_ms = (ended_ms - duration_ms.max(0.0)).max(0.0);
    if let Ok(mut s) = STATE.lock() {
        s.next_span += 1;
        let span = StoredSpan {
            id: format!("sp-{:06}", s.next_span),
            trace_id: trace_id.to_string(),
            parent_id: None,
            name: name.to_string(),
            started_ms,
            ended_ms,
            duration_ms: round2(duration_ms.max(0.0)),
            status: status.to_string(),
            attributes: attrs,
        };
        if let Some(tr) = s.traces.iter_mut().rev().find(|x| x.trace_id == trace_id) {
            tr.updated_ms = ended_ms;
            if tr.spans.len() < MAX_SPANS_PER_TRACE {
                tr.spans.push(span);
            }
        }
    }
}

/// Process an event from the bus into histograms, counters, and turn trace spans.
pub fn observe(e: &Event) {
    let t = now_s();
    let mut active_trace: Option<String> = None;
    {
        let mut s = STATE.lock().unwrap();
        *s.counters.entry("bus_events_total".into()).or_insert(0) += 1;
        s.window_events.push_back(t);
        while s.window_events.front().is_some_and(|w| t - *w > 10.0) {
            s.window_events.pop_front();
        }
        let d = &e.data;
        match e.kind.as_str() {
            events::PERF => {
                if let Some(v) = d.get("vad_us_avg").and_then(Value::as_f64) {
                    s.histograms.entry("vad_frame_us".into()).or_default().record(v, t);
                }
                if let Some(v) = d.get("backlog_ms_max").and_then(Value::as_f64) {
                    s.histograms.entry("audio_backlog_ms".into()).or_default().record(v, t);
                }
            }
            events::VOICE_START => {
                if s.nova_speaking {
                    s.last_voice_start_during_speech_s = Some(e.wall);
                }
            }
            events::VOICE_END => {
                s.last_voice_end_wall_s = Some(e.wall);
            }
            events::FINAL_TEXT => {
                if let Some(v) = d.get("asr_s").and_then(Value::as_f64) {
                    s.histograms.entry("asr_ms".into()).or_default().record(v * 1000.0, t);
                }
                if let Some(v) = d.get("wait_s").and_then(Value::as_f64) {
                    s.histograms.entry("asr_queue_ms".into()).or_default().record(v * 1000.0, t);
                }
            }
            "smart_turn" => {
                if let Some(v) = d.get("inference_ms").and_then(Value::as_f64) {
                    s.histograms.entry("smart_turn_ms".into()).or_default().record(v, t);
                }
            }
            events::OPERATOR_DECISION => {
                let lat = d.get("latency_ms").and_then(Value::as_f64);
                if let Some(v) = lat {
                    s.histograms.entry("operator_ms".into()).or_default().record(v, t);
                }
                let src = d.get("source").and_then(Value::as_str).unwrap_or("local");
                let fb = d.get("fallback_reason").and_then(Value::as_str).unwrap_or("");
                let key = if src == "jev" {
                    if let Some(v) = lat {
                        s.histograms.entry("jev_ms".into()).or_default().record(v, t);
                    }
                    if let Some(u) = d.get("usage") {
                        let input_toks = u.get("input_tokens")
                            .or_else(|| u.get("prompt_tokens"))
                            .and_then(Value::as_u64)
                            .unwrap_or(0);
                        let cost = u.get("cost")
                            .or_else(|| u.get("cost_usd"))
                            .and_then(Value::as_f64)
                            .unwrap_or_else(|| input_toks as f64 * (crate::usage::JEV_USD_PER_1M_INPUT / 1_000_000.0));
                        *s.counters.entry("jev.input_tokens_total".into()).or_insert(0) += input_toks;
                        let prev = s.gauges.get("jev.session_cost_usd").copied().unwrap_or(0.0);
                        s.gauges.insert("jev.session_cost_usd".into(), ((prev + cost) * 1_000_000.0).round() / 1_000_000.0);
                    }
                    *s.counters.entry("jev.calls_total".into()).or_insert(0) += 1;
                    "operator.jev_ok"
                } else if !fb.is_empty() && fb.contains("timeout") {
                    "operator.jev_timeout"
                } else if !fb.is_empty() {
                    "operator.jev_error"
                } else {
                    "operator.local_only"
                };
                *s.counters.entry(key.into()).or_insert(0) += 1;
                let ok = s.counters.get("operator.jev_ok").copied().unwrap_or(0);
                let to = s.counters.get("operator.jev_timeout").copied().unwrap_or(0);
                let er = s.counters.get("operator.jev_error").copied().unwrap_or(0);
                let attempted = ok + to + er;
                if attempted > 0 {
                    s.gauges.insert("jev.hit_rate_pct".into(), round2(100.0 * ok as f64 / attempted as f64));
                }
            }
            events::USER_TURN => {
                s.next_trace += 1;
                let id = format!("turn-{:06}", s.next_trace);
                let ms = wall_ms();
                if s.traces.len() >= KEEP_TRACES {
                    s.traces.pop_front();
                }
                s.traces.push_back(StoredTrace {
                    trace_id: id.clone(),
                    kind: "turn".into(),
                    started_ms: ms,
                    updated_ms: ms,
                    spans: Vec::new(),
                });
                s.active_turn_trace = Some(id);
            }
            events::REPLY => {
                active_trace = s.active_turn_trace.clone();
                if let Some(dropped) = d.get("validation").and_then(|v| v.get("removed_tags")).and_then(Value::as_array) {
                    if !dropped.is_empty() {
                        *s.counters.entry("script.dropped_tags".into()).or_insert(0) += dropped.len() as u64;
                    }
                }
                if let Some(cues) = d.get("cues").and_then(Value::as_array) {
                    *s.counters.entry("script.explicit_cues".into()).or_insert(0) += cues.len() as u64;
                }
                if let Some(tm) = d.get("timings") {
                    for (field, metric) in [
                        ("embed_ms", "embed_ms"),
                        ("retrieve_ms", "memory_retrieve_ms"),
                    ] {
                        if let Some(v) = tm.get(field).and_then(Value::as_f64) {
                            s.histograms.entry(metric.into()).or_default().record(v, t);
                        }
                    }
                    for (field, metric) in [
                        ("speaker_s", "speaker_total_ms"),
                        ("floor_wait_s", "floor_wait_ms"),
                        ("total_s", "turn_total_ms"),
                    ] {
                        if let Some(v) = tm.get(field).and_then(Value::as_f64) {
                            s.histograms.entry(metric.into()).or_default().record(v * 1000.0, t);
                        }
                    }
                }
            }
            events::SPEECH_START => {
                if d.get("filler").and_then(Value::as_bool) != Some(true) {
                    s.nova_speaking = true;
                }
            }
            events::SPEECH_END => {
                let is_filler = d.get("filler").and_then(Value::as_bool) == Some(true);
                if !is_filler {
                    s.nova_speaking = false;
                    active_trace = s.active_turn_trace.clone();
                    if let Some(ttfa) = d.get("ttfa_ms").and_then(Value::as_f64) {
                        s.histograms.entry("tts_ttfa_ms".into()).or_default().record(ttfa, t);
                        if let Some(ve) = s.last_voice_end_wall_s.take() {
                            let playback_s = d.get("playback_s").and_then(Value::as_f64).unwrap_or(0.0);
                            let m2e = ((e.wall - playback_s) - ve) * 1000.0;
                            if (0.0..60_000.0).contains(&m2e) {
                                s.histograms.entry("mouth_to_ear_ms".into()).or_default().record(m2e, t);
                            }
                        }
                    }
                }
            }
            events::TURN_CANCEL => {
                s.nova_speaking = false;
                if let Some(vs) = s.last_voice_start_during_speech_s.take() {
                    let stop_ms = (e.wall - vs) * 1000.0;
                    if (0.0..15_000.0).contains(&stop_ms) {
                        s.histograms.entry("barge_in_stop_ms".into()).or_default().record(stop_ms, t);
                    }
                }
                *s.counters.entry("turn_cancels".into()).or_insert(0) += 1;
            }
            events::THOUGHT => {
                if let Some(secs) = d.get("secs").and_then(Value::as_f64) {
                    s.histograms.entry("thinker_ms".into()).or_default().record(secs * 1000.0, t);
                }
            }
            events::CHAT_MESSAGE => {
                *s.counters.entry("stream.chat_in".into()).or_insert(0) += 1;
            }
            events::BODY_MOVE => {
                *s.counters.entry("moves.body_events".into()).or_insert(0) += 1;
            }
            events::AVATAR_STATE => {
                if d.get("allowed").and_then(Value::as_bool) == Some(true) {
                    match d["cmd"]["op"].as_str() {
                        Some("gesture") => *s.counters.entry("emotes.dispatched".into()).or_insert(0) += 1,
                        Some("expression") => *s.counters.entry("expressions.dispatched".into()).or_insert(0) += 1,
                        _ => {}
                    }
                }
            }
            events::AVATAR_TELEMETRY => {
                let smp = &d["sample"];
                for (field, metric) in [
                    ("fps", "stage_fps"),
                    ("knee_bend_deg", "stage_knee_bend_deg"),
                    ("smile_max", "stage_smile_max"),
                    ("brow_span", "stage_brow_span"),
                    ("foot_slide_cm", "stage_foot_slide_cm"),
                ] {
                    if let Some(v) = smp.get(field).and_then(Value::as_f64).filter(|&v| v > 0.0) {
                        s.histograms.entry(metric.into()).or_default().record(v, t);
                    }
                }
            }
            events::REACTION => {
                if let Some(k) = d.get("kind").and_then(Value::as_str) {
                    *s.counters.entry(format!("reactions.{k}")).or_insert(0) += 1;
                }
            }
            events::LLM_ERROR => {
                *s.counters.entry("llm_errors".into()).or_insert(0) += 1;
            }
            events::ERROR => {
                *s.counters.entry("errors".into()).or_insert(0) += 1;
            }
            _ => {}
        }
    }

    if let Some(trace_id) = active_trace {
        if e.kind == events::REPLY {
            let mut attrs = BTreeMap::new();
            if let Some(v) = e.data.get("proactive") {
                attrs.insert("proactive".into(), v.clone());
            }
            let dur = e.data["timings"]["speaker_s"].as_f64().unwrap_or(0.0) * 1000.0;
            push_event_span(&trace_id, "speaker_llm", dur, "ok", attrs);
        } else if e.kind == events::SPEECH_END {
            let mut attrs = BTreeMap::new();
            if let Some(v) = e.data.get("ttfa_ms") {
                attrs.insert("ttfa_ms".into(), v.clone());
            }
            if let Some(v) = e.data.get("interrupted") {
                attrs.insert("interrupted".into(), v.clone());
            }
            let dur = e.data["playback_s"].as_f64().unwrap_or(0.0) * 1000.0;
            push_event_span(&trace_id, "tts_playback", dur, "ok", attrs);
        }
    }
}

/// Subscribe to the bus and keep telemetry updated until shutdown.
pub fn follow(bus: &Bus) {
    let mut rx = bus.subscribe();
    let emit_bus = bus.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(5));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        tick.tick().await;
        loop {
            tokio::select! {
                ev = rx.recv() => match ev {
                    Ok(e) => observe(&e),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        record_lag("telemetry", n);
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                },
                _ = tick.tick() => {
                    let summary = compact_summary();
                    emit_bus.publish(Event::new("telemetry", summary));
                }
            }
        }
    });
}

fn compact_summary() -> Value {
    let t = now_s();
    let s = STATE.lock().unwrap();
    let pick = |k: &str| {
        s.histograms.get(k).map(|h| h.summary(t, Some(WINDOW_S))).unwrap_or_else(|| json!({ "count": 0 }))
    };
    json!({
        "uptime_s": (t - s.boot_wall_s).max(0.0).round(),
        "bus_events_per_s": round2(s.window_events.len() as f64 / 10.0),
        "bus_lagged_total": s.counters.get("bus_lagged_total").copied().unwrap_or(0),
        "mouth_to_ear_ms": pick("mouth_to_ear_ms"),
        "asr_ms": pick("asr_ms"),
        "asr_queue_ms": pick("asr_queue_ms"),
        "barge_in_stop_ms": pick("barge_in_stop_ms"),
        "speaker_total_ms": pick("speaker_total_ms"),
        "tts_ttfa_ms": pick("tts_ttfa_ms"),
        "operator_ms": pick("operator_ms"),
        "jev_ms": pick("jev_ms"),
        "memory_retrieve_ms": pick("memory_retrieve_ms"),
        "pi_run_ms": pick("pi_run_ms"),
    })
}

/// Full snapshot for `GET /telemetry`.
pub fn snapshot(machine: Value) -> Value {
    let t = now_s();
    let s = STATE.lock().unwrap();
    let mut histograms = serde_json::Map::new();
    for (k, h) in &s.histograms {
        histograms.insert(
            k.clone(),
            json!({
                "window_5m": h.summary(t, Some(WINDOW_S)),
                "session": h.summary(t, None),
            }),
        );
    }
    let recent_traces: Vec<Value> = s
        .traces
        .iter()
        .rev()
        .take(30)
        .map(|tr| {
            let total_ms = (tr.updated_ms - tr.started_ms).max(0.0);
            let errors = tr.spans.iter().filter(|sp| sp.status == "error").count();
            json!({
                "trace_id": tr.trace_id,
                "kind": tr.kind,
                "started_ms": tr.started_ms,
                "duration_ms": round2(total_ms),
                "span_count": tr.spans.len(),
                "errors": errors,
            })
        })
        .collect();
    json!({
        "uptime_s": (t - s.boot_wall_s).max(0.0).round(),
        "window_s": WINDOW_S,
        "bus_events_per_s": round2(s.window_events.len() as f64 / 10.0),
        "machine": machine,
        "histograms": histograms,
        "counters": s.counters,
        "gauges": s.gauges,
        "recent_traces": recent_traces,
    })
}

/// Full span list for one trace (`GET /telemetry/traces/{trace_id}`).
pub fn trace(trace_id: &str) -> Option<StoredTrace> {
    let s = STATE.lock().unwrap();
    s.traces.iter().rev().find(|t| t.trace_id == trace_id).cloned()
}

/// Evaluates current histograms, stage telemetry, custom moves, and skill overrides into
/// structured actionable findings (`severity`, `code`, `subsystem`, `metric`, `value`, `target`,
/// `summary`, `suggested_action`).
pub fn actionable_diagnostics(stage_latest: &Value, moves_summary: &Value, skill_overrides: &[String]) -> Vec<Value> {
    let t = now_s();
    let s = STATE.lock().unwrap();
    let p95 = |k: &str| s.histograms.get(k).and_then(|h| h.summary(t, Some(WINDOW_S))["p95"].as_f64());
    let mut findings = Vec::new();
    let mut push = |severity: &str, code: &str, subsystem: &str, metric: &str, value: Value, target: &str, summary: String, action: &str| {
        findings.push(json!({
            "severity": severity,
            "code": code,
            "subsystem": subsystem,
            "metric": metric,
            "value": value,
            "target": target,
            "summary": summary,
            "suggested_action": action,
        }));
    };

    if !skill_overrides.is_empty() {
        push(
            "warn",
            "shadowed_skill_overrides",
            "skills",
            "data_skills_shadowing_builtin",
            json!(skill_overrides),
            "0 overrides",
            format!("{} file(s) in data/skills/ shadow built-in skills/*.md", skill_overrides.len()),
            "Clear redundant overrides so updated built-in motion and persona rules apply immediately.",
        );
    }
    if let Some(avg_st) = moves_summary["avg_stretch_ratio"].as_f64().filter(|&v| v > 1.35) {
        push(
            "warn",
            "move_duration_stretch",
            "moves",
            "avg_stretch_ratio",
            json!(avg_st),
            "<= 1.35x",
            format!("Saved custom moves average {avg_st:.2}x longer than requested duration"),
            "Purge stale auto moves so new poses rebuild with the tuned animate.js timing solver.",
        );
    }
    if let Some(slide) = moves_summary["max_foot_slide_cm"].as_f64().filter(|&v| v > 6.0) {
        push(
            "warn",
            "move_foot_slide",
            "moves",
            "max_foot_slide_cm",
            json!(slide),
            "<= 6.0 cm",
            format!("Worst cached custom move slides planted feet by {slide:.1} cm"),
            "Purge bad auto moves and regenerate with updated feet.js planted-stance solver.",
        );
    }
    if let Some(move_p95) = p95("move_llm_ms").filter(|&v| v > 4000.0) {
        push(
            "warn",
            "slow_move_synthesis",
            "moves",
            "move_llm_ms_p95",
            json!(round2(move_p95)),
            "<= 4000 ms",
            format!("Custom move LLM synthesis p95 is {:.1}s", move_p95 / 1000.0),
            "Route move generation to a fast Speaker model with reasoning off.",
        );
    }
    if let Some(spk_p95) = p95("speaker_total_ms").filter(|&v| v > 5000.0) {
        push(
            "warn",
            "slow_speaker_llm",
            "speaker",
            "speaker_total_ms_p95",
            json!(round2(spk_p95)),
            "<= 5000 ms",
            format!("Speaker response p95 is {:.1}s", spk_p95 / 1000.0),
            "Switch Speaker role to a faster Flash preset or reduce context size.",
        );
    }
    if let Some(asr_p95) = p95("asr_ms").filter(|&v| v > 1500.0) {
        push(
            "error",
            "slow_asr_whisper",
            "asr",
            "asr_ms_p95",
            json!(round2(asr_p95)),
            "<= 1500 ms",
            format!("Whisper speech recognition p95 is {:.1}s", asr_p95 / 1000.0),
            "Verify /usr/local/bin/nova-listen links libvulkan.so.1 (NOVA_FEATURES=gpu) and /dev/dri/renderD128 is mounted.",
        );
    }
    let jev_to = s.counters.get("operator.jev_timeout").copied().unwrap_or(0);
    if jev_to > 0 {
        push(
            "warn",
            "jev_timeouts",
            "operator",
            "operator.jev_timeout",
            json!(jev_to),
            "0 timeouts",
            format!("Jev decision model timed out {jev_to} time(s) this session"),
            "Check network latency to api.typesafe.ai or raise operator timeout.",
        );
    }
    let llm_errs = s.counters.get("llm_errors").copied().unwrap_or(0);
    if llm_errs > 0 {
        push(
            "error",
            "llm_errors_present",
            "llm",
            "llm_errors",
            json!(llm_errs),
            "0 errors",
            format!("{llm_errs} LLM error(s) recorded this session"),
            "Inspect recent model calls in /studio/#performance or /debug traces.",
        );
    }
    if let Some(ws) = stage_latest["warnings"].as_array() {
        for w in ws.iter().filter_map(Value::as_str).take(6) {
            push(
                "warn",
                "stage_telemetry_warning",
                "stage",
                "live_warning",
                json!(w),
                "no warnings",
                w.to_string(),
                "Check active clip, knee bend, foot slide, and face channel activity on /debug.",
            );
        }
    }
    findings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn histogram_computes_percentiles_and_ignores_invalid() {
        let mut h = Histogram::default();
        for v in [10.0, 20.0, 30.0, 40.0, 100.0] {
            h.record(v, 100.0);
        }
        h.record(-5.0, 100.0);
        h.record(f64::NAN, 100.0);
        let s = h.summary(120.0, Some(300.0));
        assert_eq!(s["count"], 5);
        assert_eq!(s["p50"], 30.0);
        assert_eq!(s["p95"], 100.0);
        assert_eq!(s["mean"], 40.0);
        assert_eq!(h.summary(500.0, Some(300.0))["count"], 0);
        assert_eq!(h.summary(500.0, None)["count"], 5);
    }

    #[test]
    fn traces_and_spans_record_duration_and_errors() {
        let tid = new_trace("test");
        {
            let mut sp = Span::start(tid.clone(), "op", Some("test_op_ms"))
                .with_attr("k", json!("v"));
            sp.set_error("boom");
        }
        let got = trace(&tid).expect("trace exists");
        assert_eq!(got.spans.len(), 1);
        assert_eq!(got.spans[0].name, "op");
        assert_eq!(got.spans[0].status, "error");
        assert_eq!(got.spans[0].attributes["error"], "boom");
    }
}
