//! The current conversation state, changed only by applying events.
//! Later phases send this to Jev, so it holds what a judge needs to see right now.

use crate::events::{Event, FINAL_TEXT, PARTIAL_TEXT, VOICE_DISCARD, VOICE_END, VOICE_START};
use serde::Serialize;

/// Who is talking and what was said, worked out from events alone.
#[derive(Debug, Default, Clone, Serialize)]
pub struct ConversationState {
    pub user_speaking: bool,
    /// The utterance that is running or was the last one.
    pub utterance_id: Option<u64>,
    /// The latest guess at the current words; empty once they are final.
    pub partial_text: String,
    /// Every finished utterance of the session, oldest first.
    pub finals: Vec<String>,
}

impl ConversationState {
    /// Takes in one event. Kinds that do not matter here are ignored.
    pub fn apply(&mut self, e: &Event) {
        let uid = e.uid();
        match e.kind.as_str() {
            VOICE_START => {
                self.user_speaking = true;
                self.utterance_id = uid;
                self.partial_text.clear();
            }
            VOICE_END if uid == self.utterance_id => self.user_speaking = false,
            VOICE_DISCARD if uid == self.utterance_id => {
                self.user_speaking = false;
                self.partial_text.clear();
            }
            PARTIAL_TEXT if uid == self.utterance_id => self.partial_text = e.text().to_string(),
            FINAL_TEXT => {
                self.finals.push(e.text().to_string());
                if uid == self.utterance_id {
                    self.partial_text.clear();
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn utterance_lifecycle() {
        let mut s = ConversationState::default();
        s.apply(&Event::new(VOICE_START, json!({"utterance_id": 1})));
        assert!(s.user_speaking && s.utterance_id == Some(1));
        s.apply(&Event::new(PARTIAL_TEXT, json!({"utterance_id": 1, "text": "hel"})));
        assert_eq!(s.partial_text, "hel");
        s.apply(&Event::new(VOICE_END, json!({"utterance_id": 1})));
        assert!(!s.user_speaking);
        s.apply(&Event::new(FINAL_TEXT, json!({"utterance_id": 1, "text": "hello"})));
        assert_eq!(s.finals, vec!["hello"]);
        assert!(s.partial_text.is_empty());
    }

    #[test]
    fn stale_partial_is_ignored() {
        let mut s = ConversationState::default();
        s.apply(&Event::new(VOICE_START, json!({"utterance_id": 2})));
        s.apply(&Event::new(PARTIAL_TEXT, json!({"utterance_id": 1, "text": "old"})));
        assert!(s.partial_text.is_empty());
    }
}
