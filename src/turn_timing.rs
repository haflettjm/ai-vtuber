//! How long to wait after someone stops talking before Nova answers.
//!
//! The wait exists so people can go on after a short pause. It used to start when the
//! transcript arrived, a second or more after they stopped, although a new start of speech
//! is noticed at once and holds the turn by itself. When Smart Turn is confident that the
//! sentence was finished, the wait counts from the moment they stopped.
use std::time::Duration;
use tokio::time::Instant;

/// Smart Turn ends an utterance above 0.5. Below this it could still be a pause.
const CONFIDENT: f64 = 0.8;
/// The gap when the operator says to answer now.
pub const REPLY_NOW_GAP: Duration = Duration::from_millis(220);

/// Remembers when a speaker finished, so that she can answer sooner than after the full pause.
#[derive(Default)]
pub struct TurnTiming {
    /// The last utterance that sounded finished.
    finished: Option<u64>,
    stopped: Option<(u64, Instant)>,
}

impl TurnTiming {
    /// What Smart Turn said about an utterance, 0 to 1.
    pub fn smart_turn(&mut self, uid: u64, probability: f64) {
        self.finished = (probability >= CONFIDENT).then_some(uid);
    }

    /// The utterance ended at `now`.
    pub fn voice_end(&mut self, uid: u64, now: Instant) {
        self.stopped = Some((uid, now));
    }

    /// When `uid` stopped, if it surely was the end of the sentence.
    pub fn finished_at(&self, uid: Option<u64>) -> Option<Instant> {
        let (stopped, at) = self.stopped?;
        (uid == Some(stopped) && self.finished == uid).then_some(at)
    }
}

/// When to answer. `deadline` is the full gap after the transcript.
pub fn answer_at(deadline: Instant, full_gap: Duration, gap: Duration, finished_at: Option<Instant>, now: Instant) -> Instant {
    let gap = gap.min(full_gap);
    match finished_at {
        Some(at) => (at + gap).max(now),
        None => deadline - full_gap + gap,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: Duration = Duration::from_millis(600);

    #[test]
    fn a_finished_sentence_is_not_waited_for_twice() {
        let stopped = Instant::now();
        let text = stopped + Duration::from_millis(1200);
        let mut t = TurnTiming::default();
        t.smart_turn(7, 0.97);
        t.voice_end(7, stopped);
        assert_eq!(t.finished_at(Some(7)), Some(stopped));
        assert_eq!(answer_at(text + FULL, FULL, REPLY_NOW_GAP, t.finished_at(Some(7)), text), text);
        // A quick transcript still leaves them time to go on.
        let quick = stopped + Duration::from_millis(100);
        assert_eq!(answer_at(quick + FULL, FULL, REPLY_NOW_GAP, t.finished_at(Some(7)), quick), stopped + REPLY_NOW_GAP);
    }

    #[test]
    fn an_unsure_ending_keeps_the_old_wait() {
        let stopped = Instant::now();
        let text = stopped + Duration::from_millis(1200);
        let mut t = TurnTiming::default();
        t.smart_turn(1, 0.97);
        t.voice_end(1, stopped);
        // The next one ended on silence alone, or without Smart Turn being sure.
        t.voice_end(2, stopped);
        assert_eq!(t.finished_at(Some(2)), None);
        t.smart_turn(2, 0.6);
        assert_eq!(t.finished_at(Some(2)), None);
        assert_eq!(t.finished_at(None), None);
        assert_eq!(answer_at(text + FULL, FULL, REPLY_NOW_GAP, None, text), text + REPLY_NOW_GAP);
        assert_eq!(answer_at(text + FULL, FULL, FULL, None, text), text + FULL);
    }
}
