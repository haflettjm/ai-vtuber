//! Events and the in-process event bus.
//!
//! Every part of the harness reports what happened as an [`Event`]. Most parts never call each
//! other directly: they publish to the [`Bus`] and subscribe to what they need.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::LazyLock;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;

/// Listening has begun: {asr_model, asr_threads, device, vad}.
pub const SESSION_START: &str = "session_start";
/// The last event of a session, after which the event log closes: {utterances}.
pub const SESSION_END: &str = "session_end";
/// Someone began to speak: {utterance_id}.
pub const VOICE_START: &str = "voice_start";
/// They stopped, and the clip goes to Whisper: {utterance_id, duration_s}.
pub const VOICE_END: &str = "voice_end";
/// A clip that looked like speech but was noise (not transcribed).
/// {utterance_id, reason}, where the reason is "short" or "empty" when Whisper got it.
pub const VOICE_DISCARD: &str = "voice_discard";
/// Laughter or cheering heard in the input: {kind, strength, speaker}.
pub const REACTION: &str = "reaction";
/// A guess at the words while someone still talks: {utterance_id, text, audio_s, asr_s}.
pub const PARTIAL_TEXT: &str = "partial_text";
/// The words of a finished utterance: {utterance_id, text, speaker} with timings and confidence.
pub const FINAL_TEXT: &str = "final_text";
/// Something failed outside the language model: {where, message}.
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
/// A model call failed: {stage, error}.
pub const LLM_ERROR: &str = "llm_error";
/// A reply was cancelled, by speech, a mute or the console: {reason}, with {utterance_id, by} when
/// the brain knows who caused it.
pub const TURN_CANCEL: &str = "turn_cancel";
/// Her voice began to play: {filler, lines, mood}.
pub const SPEECH_START: &str = "speech_start";
/// Her voice stopped: {filler, turn_id, spoken_text, interrupted, muted, ttfa_ms, playback_s}.
pub const SPEECH_END: &str = "speech_end";
/// Current playback mouth pose: {viseme, weight, rms}, including a final neutral frame.
/// A pose can also hold {morphs, emotions, head}; see `face_policy::FaceExtras`.
pub const SPEECH_VISEME: &str = "speech_viseme";
/// A short line to fill the wait for a slow model: {text}.
pub const SPEECH_FILLER: &str = "speech_filler";
/// The microphone heard her own voice and the words were ignored: {text, overlap, stage}.
pub const ECHO_DROPPED: &str = "echo_dropped";
/// A diary entry was written: {id, session, start_turn, end_turn, summary, open_threads}.
pub const EPISODE_SUMMARY: &str = "episode_summary";
/// A goal was made or changed: {id, title, status, priority, next_step}.
pub const GOAL_UPDATE: &str = "goal_update";
/// An opinion was made or changed: {id, topic, stance, valence}.
pub const OPINION_UPDATE: &str = "opinion_update";
/// An action ran or was refused: {kind, tier, target, allowed, reason, result}.
pub const COMPUTER_ACTION: &str = "computer_action";
/// An avatar command was sent or refused: {cmd, kind, allowed, reason, result}.
pub const AVATAR_STATE: &str = "avatar_state";
/// A move of her own begins with what she says: {emote, thought_of_s}.
pub const BODY_MOVE: &str = "body_move";
/// Someone changed the movement sliders; the data is an `avatar::AvatarTuning`.
pub const AVATAR_TUNING: &str = "avatar_tuning";
/// One second of movement measured by the stage page; an `avatar::AvatarTelemetrySample` with
/// warnings.
pub const AVATAR_TELEMETRY: &str = "avatar_telemetry";
/// Another avatar was picked on the console.
pub const AVATAR_CHANGED: &str = "avatar_changed";
/// Clothes, hair or colours were changed on the console.
pub const AVATAR_OPTIONS: &str = "avatar_options";
/// The operator judged a line: {source, model, usage, scores, action, latency_ms, fallback_reason}.
pub const OPERATOR_DECISION: &str = "operator_decision";
/// The scene changed, for instance into a call; the data is a `situation::SituationSnapshot`.
pub const SITUATION_CHANGE: &str = "situation_change";
/// She was wrong about her own state and someone said so: {turn_id, thought, was, speaker}.
pub const SELF_WRONG: &str = "self_wrong";
/// A viewer or the console wrote something: {text, author, platform}.
pub const CHAT_MESSAGE: &str = "chat_message";

static START: LazyLock<Instant> = LazyLock::new(Instant::now);

/// Seconds since this clock was first read, which is close to the start of the process. Use it for
/// latency maths.
pub fn now() -> f64 {
    START.elapsed().as_secs_f64()
}

/// One thing that happened. This is also the format of a line in `runs/*.jsonl`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    /// One of the constants above. Called `type` in JSON.
    #[serde(rename = "type")]
    pub kind: String,
    /// What belongs to it; the fields depend on `kind`.
    pub data: Value,
    /// Seconds on the clock of [`now`] (for latency).
    #[serde(default)]
    pub t: f64,
    /// Unix time (for humans and logs).
    #[serde(default)]
    pub wall: f64,
}

impl Event {
    /// An event that happens now.
    pub fn new(kind: &str, data: Value) -> Self {
        let wall = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
        Self { kind: kind.to_string(), data, t: now(), wall }
    }

    /// The `utterance_id` in the data, if there is one.
    pub fn uid(&self) -> Option<u64> {
        self.data.get("utterance_id").and_then(Value::as_u64)
    }

    /// The `text` in the data, or an empty string.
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
    /// A bus without subscribers. It keeps the last 4,096 events for slow ones; one that falls
    /// further behind loses the oldest.
    pub fn new() -> Self {
        Self { tx: broadcast::channel(CAPACITY).0 }
    }

    /// Gets every event from now on, none from before.
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.tx.subscribe()
    }

    /// Sends to every subscriber. An event without subscribers is lost, which is fine.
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
