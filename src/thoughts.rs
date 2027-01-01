//! What goes on in Nova's head, for the Thoughts view of the console: the steps she takes, and
//! every call to a language model with the exact words that were sent and that came back.
//!
//! It is kept in memory only, and only the newest part of it. Nothing here is written to disk.

use crate::events::{self, Bus, Event};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Instant;

/// How many steps are kept.
const KEEP_STEPS: usize = 500;
/// How many model calls are kept with their words. One can hold 20,000 characters and more.
const KEEP_CALLS: usize = 80;
/// The kind of an entry that is a model call. The others have the name of their event.
const CALL: &str = "model_call";

/// The events that tell something about what she thinks, decides or does.
const KINDS: &[&str] = &[
    events::USER_TURN, events::REPLY, events::THOUGHT, events::LLM_ERROR, events::ERROR, events::TURN_CANCEL,
    events::EPISODE_SUMMARY, events::GOAL_UPDATE, events::OPINION_UPDATE, events::COMPUTER_ACTION, events::AVATAR_STATE,
    events::BODY_MOVE, events::OPERATOR_DECISION, events::SITUATION_CHANGE, events::SELF_WRONG, events::REACTION,
    events::ECHO_DROPPED, crate::brain::talk::REPEAT_CUT, crate::brain::talk::REPLY_LATE,
];

struct Entry {
    id: u64,
    wall: f64,
    kind: String,
    data: Value,
}

#[derive(Default)]
struct Log {
    last: u64,
    entries: VecDeque<Entry>,
}

static LOG: Mutex<Log> = Mutex::new(Log { last: 0, entries: VecDeque::new() });
static BOOT: std::sync::LazyLock<u64> = std::sync::LazyLock::new(|| {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64)
});

impl Log {
    fn push(&mut self, kind: &str, wall: f64, data: Value) {
        let call = kind == CALL;
        let limit = if call { KEEP_CALLS } else { KEEP_STEPS };
        if self.entries.iter().filter(|e| (e.kind == CALL) == call).count() >= limit
            && let Some(oldest) = self.entries.iter().position(|e| (e.kind == CALL) == call)
        {
            self.entries.remove(oldest);
        }
        self.last += 1;
        self.entries.push_back(Entry { id: self.last, wall, kind: kind.into(), data });
    }

    /// Entries newer than `after`, oldest first. A model call comes without its long texts.
    fn since(&self, after: u64) -> Value {
        // A page that stayed open while Nova was restarted knows higher numbers than there are.
        let after = if after > self.last { 0 } else { after };
        let list: Vec<Value> = self.entries.iter().filter(|e| e.id > after).map(|e| {
            let mut data = e.data.clone();
            if e.kind == CALL && let Some(d) = data.as_object_mut() {
                d.remove("sent");
                d.remove("reasoning");
                let raw = e.data["answer"].as_str().unwrap_or_default();
                let stripped = crate::llm::strip_think_and_fences(raw);
                let answer: String = stripped.chars().take(300).collect();
                d.insert("answer".into(), json!(answer));
                if let Some(err) = e.data["error"].as_str() {
                    let short: String = err.chars().take(300).collect();
                    d.insert("error".into(), json!(short));
                }
            }
            json!({"id": e.id, "wall": e.wall, "kind": e.kind, "data": data})
        }).collect();
        json!({"boot": *BOOT, "last": self.last, "entries": list})
    }

    fn one(&self, id: u64) -> Option<Value> {
        self.entries.iter().find(|e| e.id == id).map(|e| json!({"id": e.id, "wall": e.wall, "kind": e.kind, "data": e.data}))
    }
}

/// Entries newer than `after`, for the page that follows along.
pub fn since(after: u64) -> Value { LOG.lock().unwrap().since(after) }

/// One entry with everything that is known. `None` once it is too old.
pub fn one(id: u64) -> Option<Value> { LOG.lock().unwrap().one(id) }

fn keep(event: &Event) {
    if KINDS.contains(&event.kind.as_str()) {
        LOG.lock().unwrap().push(&event.kind, event.wall, event.data.clone());
    }
}

/// Collects her steps from the bus until Nova stops.
pub fn follow(bus: &Bus) {
    let mut rx = bus.subscribe();
    tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(event) => keep(&event),
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            }
        }
    });
}

/// One model call on its way. It is written down when dropped, so a call that is stopped halfway
/// shows up too, with what had come back by then.
pub struct Call {
    started: Instant,
    job: &'static str,
    model: String,
    sent: Value,
    first: Option<f64>,
    /// As it came, with any `<think>` block.
    pub answer: String,
    /// Reasoning that the server sends apart from the answer.
    pub reasoning: String,
    /// Prompt and completion.
    pub tokens: (u64, u64),
    end: &'static str,
    error: String,
}

impl Call {
    /// `body` is the request; it holds no key.
    pub fn start(job: &'static str, model: &str, body: &Value) -> Self {
        Self {
            started: Instant::now(), job, model: model.into(), sent: without_pictures(&body["messages"]), first: None,
            answer: String::new(), reasoning: String::new(), tokens: (0, 0), end: "stopped", error: String::new(),
        }
    }

    /// The first words, or the first thoughts, have come.
    pub fn begun(&mut self) { self.first.get_or_insert(self.started.elapsed().as_secs_f64()); }

    /// The answer is complete.
    pub fn done(&mut self) { self.end = "done"; }

    /// It did not work out.
    pub fn failed(&mut self, why: impl std::fmt::Display) {
        self.end = "failed";
        self.error = why.to_string();
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        let wall = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
        let data = json!({
            "job": self.job, "model": self.model, "end": self.end, "error": self.error, "secs": self.started.elapsed().as_secs_f64(),
            "first_s": self.first, "prompt_tokens": self.tokens.0, "completion_tokens": self.tokens.1, "thought": !self.reasoning.is_empty(),
            "sent": self.sent.take(), "answer": std::mem::take(&mut self.answer), "reasoning": std::mem::take(&mut self.reasoning),
        });
        if let Ok(mut log) = LOG.lock() { log.push(CALL, wall, data); }
    }
}

/// The messages with plain text only. A picture is a megabyte of letters that nobody can read.
fn without_pictures(messages: &Value) -> Value {
    messages.as_array().into_iter().flatten().map(|m| {
        let text = match &m["content"] {
            Value::Array(parts) => parts.iter().map(|p| p["text"].as_str().unwrap_or("[a picture]")).collect::<Vec<_>>().join("\n"),
            other => other.as_str().unwrap_or_default().to_string(),
        };
        json!({"role": m["role"], "text": text})
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_and_calls_have_their_own_room_and_long_texts_come_on_request() {
        let mut log = Log::default();
        log.push("thought", 1.0, json!({"goal": "win"}));
        for i in 0..KEEP_CALLS + 5 {
            log.push(CALL, 2.0, json!({"job": "Speaking", "sent": [{"role": "user", "text": "hi"}], "reasoning": "hm", "answer": "x".repeat(900), "n": i}));
        }
        let all = log.since(0);
        let list = all["entries"].as_array().unwrap();
        assert_eq!(list.len(), KEEP_CALLS + 1, "many calls do not push her thoughts out");
        assert_eq!(list[0]["data"]["goal"], "win");
        assert_eq!((list[1]["data"]["n"].as_u64(), list[1]["data"]["answer"].as_str().unwrap().len()), (Some(5), 300));
        assert!(list[1]["data"].get("sent").is_none() && list[1]["data"].get("reasoning").is_none());
        let last = all["last"].as_u64().unwrap();
        assert_eq!(log.since(last)["entries"], json!([]));
        assert_eq!(log.since(last + 99)["entries"].as_array().unwrap().len(), KEEP_CALLS + 1, "after a restart the page starts over");
        let full = log.one(last).unwrap();
        assert_eq!((full["data"]["sent"][0]["text"].as_str(), full["data"]["answer"].as_str().unwrap().len()), (Some("hi"), 900));
        assert!(log.one(2).is_none(), "too old");
    }

    #[test]
    fn a_stopped_call_is_kept_and_pictures_are_not() {
        let body = json!({"messages": [{"role": "system", "content": "Be Nova."},
            {"role": "user", "content": [{"type": "text", "text": "look"}, {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA"}}]}]});
        let mut call = Call::start("Testing a stop", "m", &body);
        call.begun();
        call.answer.push_str("Well, I");
        drop(call);
        let kept = since(0)["entries"].as_array().unwrap().iter().rev().find(|e| e["data"]["job"] == "Testing a stop").unwrap()["id"].as_u64().unwrap();
        let d = one(kept).unwrap()["data"].clone();
        assert_eq!((d["end"].as_str(), d["answer"].as_str()), (Some("stopped"), Some("Well, I")));
        assert_eq!(d["sent"], json!([{"role": "system", "text": "Be Nova."}, {"role": "user", "text": "look\n[a picture]"}]));
        assert!(!d.to_string().contains("AAAA"));
    }
}
