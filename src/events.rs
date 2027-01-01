//! Events and the in-process event bus.
//!
//! Every part of the harness reports what happened as an [`Event`]. Parts never call
//! each other directly: they publish to the [`Bus`] and subscribe to what they need.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::LazyLock;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;

pub const SESSION_START: &str = "session_start";
pub const SESSION_END: &str = "session_end";
pub const VOICE_START: &str = "voice_start";
pub const VOICE_END: &str = "voice_end";
/// A clip that looked like speech but was noise (not transcribed).
pub const VOICE_DISCARD: &str = "voice_discard";
/// Laughter or cheering heard in the input: {kind, strength, speaker}.
pub const REACTION: &str = "reaction";
pub const PARTIAL_TEXT: &str = "partial_text";
pub const FINAL_TEXT: &str = "final_text";
pub const ERROR: &str = "error";
/// Once per second: VAD time per frame and audio backlog.
pub const PERF: &str = "perf";
/// Mic muted or unmuted from the window.
pub const MIC: &str = "mic";
/// Text typed in the window (treated like a finished spoken turn).
pub const TYPED_TEXT: &str = "typed_text";
/// One assembled user turn sent to the brain.
pub const USER_TURN: &str = "user_turn";
/// The AI's scripted reply, with mood, memories used, skills and timings.
pub const REPLY: &str = "reply";
/// The thinker updated the shared board (goal, plan, notes), saved facts, nudged mood.
pub const THOUGHT: &str = "thought";
pub const LLM_ERROR: &str = "llm_error";
pub const TURN_CANCEL: &str = "turn_cancel";
pub const SPEECH_START: &str = "speech_start";
pub const SPEECH_END: &str = "speech_end";
/// Current playback mouth pose: {viseme, weight, rms}, including a final neutral frame.
pub const SPEECH_VISEME: &str = "speech_viseme";
pub const SPEECH_FILLER: &str = "speech_filler";
pub const ECHO_DROPPED: &str = "echo_dropped";
pub const EPISODE_SUMMARY: &str = "episode_summary";
pub const GOAL_UPDATE: &str = "goal_update";
pub const OPINION_UPDATE: &str = "opinion_update";
pub const COMPUTER_ACTION: &str = "computer_action";
pub const AVATAR_STATE: &str = "avatar_state";
/// A move of her own begins with what she says: {emote, thought_of_s}.
pub const BODY_MOVE: &str = "body_move";
pub const AVATAR_TUNING: &str = "avatar_tuning";
pub const AVATAR_TELEMETRY: &str = "avatar_telemetry";
pub const AVATAR_CHANGED: &str = "avatar_changed";
pub const AVATAR_OPTIONS: &str = "avatar_options";
pub const OPERATOR_DECISION: &str = "operator_decision";
pub const SITUATION_CHANGE: &str = "situation_change";
/// She was wrong about her own state and someone said so: {turn_id, thought, was, speaker}.
pub const SELF_WRONG: &str = "self_wrong";
pub const CHAT_MESSAGE: &str = "chat_message";

static START: LazyLock<Instant> = LazyLock::new(Instant::now);

/// Seconds since the process started; use for latency maths.
pub fn now() -> f64 {
    START.elapsed().as_secs_f64()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    #[serde(rename = "type")]
    pub kind: String,
    pub data: Value,
    /// Monotonic seconds since process start (for latency).
    pub t: f64,
    /// Unix time (for humans and logs).
    pub wall: f64,
}

impl Event {
    pub fn new(kind: &str, data: Value) -> Self {
        let wall = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
        Self { kind: kind.to_string(), data, t: now(), wall }
    }

    pub fn uid(&self) -> Option<u64> {
        self.data.get("utterance_id").and_then(Value::as_u64)
    }

    pub fn text(&self) -> &str {
        self.data.get("text").and_then(Value::as_str).unwrap_or("")
    }
}

/// Fan-out bus. `publish` never blocks. Subscribers that fall more than
/// `CAPACITY` events behind miss events (they get a `Lagged` error), so keep consumers quick.
#[derive(Clone)]
pub struct Bus {
    tx: broadcast::Sender<Event>,
}

const CAPACITY: usize = 4096;

impl Default for Bus {
    fn default() -> Self {
        Self::new()
    }
}

impl Bus {
    pub fn new() -> Self {
        Self { tx: broadcast::channel(CAPACITY).0 }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.tx.subscribe()
    }

    pub fn publish(&self, e: Event) {
        let _ = self.tx.send(e); // no subscribers is fine
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn every_subscriber_gets_every_event() {
        let bus = Bus::new();
        let (mut a, mut b) = (bus.subscribe(), bus.subscribe());
        bus.publish(Event::new(VOICE_START, json!({"utterance_id": 1})));
        bus.publish(Event::new(PARTIAL_TEXT, json!({"utterance_id": 1, "text": "hi"})));
        for rx in [&mut a, &mut b] {
            assert_eq!(rx.recv().await.unwrap().kind, VOICE_START);
            assert_eq!(rx.recv().await.unwrap().text(), "hi");
        }
    }

    #[test]
    fn json_round_trip() {
        let e = Event::new(FINAL_TEXT, json!({"text": "héllo", "utterance_id": 3}));
        let back: Event = serde_json::from_str(&serde_json::to_string(&e).unwrap()).unwrap();
        assert_eq!(back, e);
        assert_eq!(back.uid(), Some(3));
    }
}
