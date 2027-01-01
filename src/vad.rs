//! Voice activity detection: turns audio frames into utterances.
//!
//! [`SileroVad`] gives a speech probability per 32 ms frame. [`Segmenter`] adds hysteresis
//! so a cough doesn't start an utterance and a short pause doesn't end one.

use crate::config::VadConfig;
use anyhow::Result;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Length of one frame: 512 samples at 16 kHz.
pub const FRAME_MS: u32 = 32;

/// Says how likely a frame is speech. Closures work too, for tests.
pub trait SpeechProb: Send {
    /// 0 to 1 for one frame of 512 samples at 16 kHz. Call it for every frame in order.
    fn prob(&mut self, frame: &[f32]) -> f32;
    /// Forgets the sound so far. Call it when the input was interrupted.
    fn reset(&mut self) {}
}

impl<F: FnMut(&[f32]) -> f32 + Send> SpeechProb for F {
    fn prob(&mut self, frame: &[f32]) -> f32 {
        self(frame)
    }
}

/// Where `scripts/fetch-models.sh` puts the model.
pub const SILERO_MODEL: &str = "models/silero_vad.onnx";
// Samples of the last frame that go in front of the next one.
const CONTEXT: usize = 64;

/// Silero VAD v5/v6 (ONNX on CPU), fed the way the official code does: each 512-sample
/// chunk is prefixed with the last 64 samples of the previous one, and the recurrent
/// state is carried between chunks. Without the prefix the probabilities are unreliable.
pub struct SileroVad {
    session: ort::session::Session,
    state: ndarray::Array3<f32>,
    context: Vec<f32>,
}

impl SileroVad {
    /// Loads the model from [`SILERO_MODEL`].
    pub fn new() -> Result<Self> {
        Self::load(SILERO_MODEL)
    }

    /// Fails when the file is missing or is not an ONNX model.
    pub fn load(path: &str) -> Result<Self> {
        use ort::session::{builder::GraphOptimizationLevel, Session};
        let session = Session::builder()?
            .with_optimization_level(GraphOptimizationLevel::Level3)?
            .with_intra_threads(1)?
            .with_inter_threads(1)?
            .commit_from_file(path)
            .map_err(|e| anyhow::anyhow!("loading {path}: {e} (run scripts/fetch-models.sh)"))?;
        Ok(Self { session, state: ndarray::Array3::zeros((2, 1, 128)), context: vec![0.0; CONTEXT] })
    }

    fn run(&mut self, frame: &[f32]) -> Result<f32> {
        use ort::value::Tensor;
        anyhow::ensure!(frame.len() == 512, "Silero VAD requires 512-sample frames, got {}", frame.len());
        let mut input = Vec::with_capacity(CONTEXT + frame.len());
        input.extend_from_slice(&self.context);
        input.extend_from_slice(frame);
        let input = ndarray::Array2::from_shape_vec((1, input.len()), input)?;
        let sr = ndarray::arr0::<i64>(16_000);
        let outputs = self.session.run(ort::inputs![
            Tensor::from_array(input)?,
            Tensor::from_array(self.state.clone())?,
            Tensor::from_array(sr)?,
        ])?;
        self.state = outputs["stateN"].try_extract_array::<f32>()?.to_owned().into_dimensionality()?;
        let p = outputs["output"].try_extract_array::<f32>()?[[0, 0]];
        self.context.copy_from_slice(&frame[frame.len() - CONTEXT..]);
        Ok(p)
    }
}

impl SpeechProb for SileroVad {
    // A frame that fails counts as silence, so a broken model never starts an utterance.
    fn prob(&mut self, frame: &[f32]) -> f32 {
        self.run(frame).unwrap_or(0.0)
    }

    fn reset(&mut self) {
        self.state.fill(0.0);
        self.context.fill(0.0);
    }
}

/// What a new frame led to.
#[derive(Debug, PartialEq)]
pub enum Segment {
    /// Someone began to speak.
    Start,
    /// A silence boundary awaiting a local turn-completion judgment.
    /// Only with Smart Turn. Answer with [`Segmenter::resolve_pause`]; `audio` is the last 8
    /// seconds at most.
    Pause { id: u64, audio: Vec<f32> },
    /// The whole utterance, including pre-roll.
    End(Vec<f32>),
    /// Started like speech but had too few confident speech frames (a cough, a scratch,
    /// a click). Not transcribed: Whisper invents phrases like "Thank you." for noise.
    /// Too short or too quiet to be speech. `confident_frames` is how many frames passed
    /// `start_prob`.
    Discard { audio_s: f32, confident_frames: usize },
}

/// Cuts the stream of frames into utterances. Feed it with [`push`](Self::push).
pub struct Segmenter {
    cfg: VadConfig,
    prob: Box<dyn SpeechProb>,
    preroll: VecDeque<Vec<f32>>,
    preroll_frames: usize,
    end_frames: usize,
    max_frames: usize,
    // Speech frames in a row, before an utterance has begun.
    speech_run: usize,
    // Silent frames in a row, within an utterance.
    silence_run: usize,
    /// Frames in the current utterance at or above start_prob.
    confident: usize,
    // The current utterance; None between utterances.
    frames: Option<Vec<Vec<f32>>>,
    nova_speaking: Arc<AtomicBool>,
    /// Speech probability of the newest frame, for the meter on the console.
    pub last_prob: f32,
    smart_turn: bool,
    pause_sequence: u64,
    // The pause that waits for an answer.
    pause_id: Option<u64>,
    // The answer for this pause was "not finished". It is not asked again before they speak.
    pause_rejected: bool,
}

impl Segmenter {
    /// Times in `cfg` are rounded down to whole frames.
    pub fn new(cfg: VadConfig, prob: Box<dyn SpeechProb>) -> Self {
        let preroll_frames = (cfg.preroll_ms / FRAME_MS).max(1) as usize;
        let end_frames = (cfg.end_ms / FRAME_MS).max(1) as usize;
        let max_frames = (cfg.max_utterance_s * 1000.0 / FRAME_MS as f32) as usize;
        Self {
            cfg,
            prob,
            preroll: VecDeque::with_capacity(preroll_frames),
            preroll_frames,
            end_frames,
            max_frames,
            speech_run: 0,
            silence_run: 0,
            confident: 0,
            frames: None,
            nova_speaking: Arc::new(AtomicBool::new(false)),
            last_prob: 0.0,
            smart_turn: false, pause_sequence: 0, pause_id: None, pause_rejected: false,
        }
    }

    /// Shares the flag that is true while Nova speaks. The stricter start values apply then.
    pub fn with_speaking_flag(mut self, flag: Arc<AtomicBool>) -> Self {
        self.nova_speaking = flag;
        self
    }

    /// Enable bounded semantic endpoint checks at silence boundaries.
    pub fn with_smart_turn(mut self) -> Self { self.smart_turn = true; self }

    /// Whether an answer for this pause is still wanted. Any new sound makes it outdated.
    pub fn pause_is_current(&self, id: u64) -> bool { self.pause_id == Some(id) }

    /// Accept or reject only the currently pending silence boundary.
    /// With `complete` the utterance ends here. An outdated id changes nothing.
    pub fn resolve_pause(&mut self, id: u64, complete: bool) -> Option<Segment> {
        if self.pause_id != Some(id) { return None; }
        self.pause_id = None;
        if complete {
            if let Some(frames) = self.frames.as_mut() {
                let keep = (self.cfg.tail_keep_ms / FRAME_MS) as usize;
                let drop = self.silence_run.saturating_sub(keep).min(frames.len().saturating_sub(1));
                frames.truncate(frames.len() - drop);
            }
            self.speech_run = 0;
            self.flush()
        } else { self.pause_rejected = true; None }
    }

    /// Whether an utterance is running.
    pub fn speaking(&self) -> bool {
        self.frames.is_some()
    }

    /// Throws away the current utterance and all state. Call it after a mute or a change of input.
    pub fn reset(&mut self) {
        self.preroll.clear();
        self.frames = None;
        self.speech_run = 0;
        self.silence_run = 0;
        self.confident = 0;
        self.last_prob = 0.0;
        self.pause_id = None;
        self.pause_rejected = false;
        self.prob.reset();
    }

    /// The utterance so far, for live guesses. Empty between utterances.
    pub fn current_audio(&self) -> Vec<f32> {
        self.frames.as_ref().map(|f| f.concat()).unwrap_or_default()
    }

    /// Ends the current utterance now (e.g. the source ran out).
    /// None when there is no utterance. Too few speech frames or too little volume give a discard.
    pub fn flush(&mut self) -> Option<Segment> {
        let frames = self.frames.take()?;
        self.pause_id = None;
        self.pause_rejected = false;
        let peak = frames.iter().flatten().fold(0.0f32, |m, s| m.max(s.abs()));
        if self.confident < self.cfg.min_speech_frames
            || (self.cfg.min_peak > 0.0 && peak < self.cfg.min_peak)
        {
            let audio_s = frames.len() as f32 * FRAME_MS as f32 / 1000.0;
            return Some(Segment::Discard { audio_s, confident_frames: self.confident });
        }
        Some(Segment::End(frames.concat()))
    }

    /// Takes the next frame and says what it led to, if anything. An utterance also ends when it
    /// gets longer than `max_utterance_s`.
    pub fn push(&mut self, frame: Vec<f32>) -> Option<Segment> {
        let p = self.prob.prob(&frame);
        self.last_prob = p;
        match &mut self.frames {
            None => {
                if self.preroll.len() == self.preroll_frames {
                    self.preroll.pop_front();
                }
                self.preroll.push_back(frame);
                let (start_prob, start_frames) = if self.nova_speaking.load(Ordering::Relaxed) {
                    (self.cfg.speaking_start_prob, self.cfg.speaking_start_frames)
                } else {
                    (self.cfg.start_prob, self.cfg.start_frames)
                };
                self.speech_run = if p >= start_prob { self.speech_run + 1 } else { 0 };
                if self.speech_run >= start_frames {
                    self.frames = Some(self.preroll.drain(..).collect());
                    self.confident = self.speech_run;
                    self.silence_run = 0;
                    return Some(Segment::Start);
                }
                None
            }
            Some(frames) => {
                frames.push(frame);
                if p >= self.cfg.start_prob {
                    self.confident += 1;
                }
                self.silence_run = if p < self.cfg.end_prob { self.silence_run + 1 } else { 0 };
                if self.silence_run == 0 {
                    self.pause_id = None;
                    self.pause_rejected = false;
                }
                // A model rejection may extend this pause by at most 1.5s. This
                // cap also guarantees progress if a model worker hangs.
                let forced = frames.len() >= self.max_frames
                    || self.silence_run >= self.end_frames + (1500 / FRAME_MS) as usize;
                if self.smart_turn && !forced && self.silence_run >= self.end_frames {
                    if self.pause_id.is_none() && !self.pause_rejected {
                        self.pause_sequence = self.pause_sequence.wrapping_add(1);
                        self.pause_id = Some(self.pause_sequence);
                        let audio = frames.iter().rev().take((8000 / FRAME_MS) as usize)
                            .rev().flat_map(|f| f.iter().copied()).collect();
                        return Some(Segment::Pause { id: self.pause_sequence, audio });
                    }
                    return None;
                }
                if forced || (!self.smart_turn && self.silence_run >= self.end_frames) {
                    // Drop most of the trailing silence: Whisper guesses worse with a long quiet tail.
                    let keep = (self.cfg.tail_keep_ms / FRAME_MS) as usize;
                    let drop = self.silence_run.saturating_sub(keep).min(frames.len().saturating_sub(1));
                    frames.truncate(frames.len() - drop);
                    self.speech_run = 0;
                    return self.flush();
                }
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(probs: &[f32], cfg: VadConfig) -> Vec<(usize, &'static str)> {
        let script = probs.to_vec();
        let mut i = 0;
        let mut seg = Segmenter::new(cfg, Box::new(move |_: &[f32]| { i += 1; script[i - 1] }));
        let mut out = vec![];
        for n in 0..probs.len() {
            match seg.push(vec![0.0; 512]) {
                Some(Segment::Start) => out.push((n, "start")),
                Some(Segment::End(_)) => out.push((n, "end")),
                Some(Segment::Discard { .. }) => out.push((n, "discard")),
                Some(Segment::Pause { .. }) | None => {}
            }
        }
        out
    }

    fn rep(p: f32, n: usize) -> Vec<f32> {
        vec![p; n]
    }

    #[test]
    fn start_needs_consecutive_speech_frames() {
        assert!(run(&[0.9, 0.1, 0.9, 0.9, 0.1, 0.1], VadConfig::default()).is_empty());
        assert_eq!(run(&[0.9, 0.9, 0.9], VadConfig::default()), vec![(2, "start")]);
    }

    #[test]
    fn end_after_silence_window() {
        // end_ms=700 → 21 frames of 32 ms; silence starts at frame 5
        let probs = [rep(0.9, 5), rep(0.1, 30)].concat();
        assert_eq!(run(&probs, VadConfig::default()), vec![(2, "start"), (5 + 21 - 1, "end")]);
    }

    #[test]
    fn short_dip_does_not_end() {
        let probs = [rep(0.9, 5), rep(0.1, 10), rep(0.9, 5), rep(0.1, 30)].concat();
        let kinds: Vec<_> = run(&probs, VadConfig::default()).into_iter().map(|x| x.1).collect();
        assert_eq!(kinds, vec!["start", "end"]);
    }

    #[test]
    fn end_audio_includes_preroll() {
        let cfg = VadConfig { preroll_ms: 320, ..Default::default() }; // 10 frames
        let probs = [rep(0.0, 20), rep(0.9, 6), rep(0.0, 30)].concat();
        let mut i = 0;
        let mut seg = Segmenter::new(cfg, Box::new(move |_: &[f32]| { i += 1; probs[i - 1] }));
        let mut first = None;
        for n in 0..56 {
            if let Some(Segment::End(a)) = seg.push(vec![n as f32; 512]) {
                first = Some(a[0] as usize);
            }
        }
        assert_eq!(first, Some(23 - 10));
    }

    #[test]
    fn trailing_silence_is_trimmed() {
        let cfg = VadConfig { tail_keep_ms: 256, preroll_ms: 32, ..Default::default() }; // keep 8 frames
        let probs = [rep(0.9, 10), rep(0.1, 30)].concat();
        let mut i = 0;
        let mut seg = Segmenter::new(cfg, Box::new(move |_: &[f32]| { i += 1; probs[i - 1] }));
        let mut len = 0;
        for _ in 0..40 {
            if let Some(Segment::End(a)) = seg.push(vec![0.0; 512]) {
                len = a.len() / 512;
            }
        }
        // 1 pre-roll frame + 7 more speech frames after start + 8 kept silence frames
        assert_eq!(len, 1 + 7 + 8);
    }

    #[test]
    fn noise_burst_is_discarded() {
        // 3 confident frames start it, then silence: below min_speech_frames (4).
        let probs = [rep(0.9, 3), rep(0.1, 30)].concat();
        assert_eq!(run(&probs, VadConfig::default()), vec![(2, "start"), (2 + 21, "discard")]);
    }

    #[test]
    fn short_real_word_is_kept() {
        let probs = [rep(0.9, 5), rep(0.1, 30)].concat();
        let kinds: Vec<_> = run(&probs, VadConfig::default()).into_iter().map(|x| x.1).collect();
        assert_eq!(kinds, vec!["start", "end"]);
    }

    #[test]
    fn max_length_forces_end() {
        let cfg = VadConfig { max_utterance_s: 1.0, ..Default::default() };
        let kinds: Vec<_> = run(&rep(0.9, 60), cfg).into_iter().map(|x| x.1).collect();
        assert_eq!(&kinds[..2], &["start", "end"]);
    }

    #[test]
    fn speaking_bar_blocks_bleed_but_allows_loud_barge_in() {
        let flag = Arc::new(AtomicBool::new(true));
        let cfg = VadConfig {
            start_prob: 0.5,
            start_frames: 3,
            speaking_start_prob: 0.75,
            speaking_start_frames: 6,
            ..Default::default()
        };
        let mut probs = vec![0.6; 8];
        probs.extend(vec![0.85; 6]);
        let mut i = 0;
        let mut seg = Segmenter::new(cfg, Box::new(move |_: &[f32]| {
            let p = probs[i];
            i += 1;
            p
        }))
        .with_speaking_flag(flag);

        // 8 frames at 0.6 (above normal 0.5, below speaking 0.75) must not trigger Start.
        for _ in 0..8 {
            assert_eq!(seg.push(vec![0.0; 512]), None);
        }
        // 5 frames at 0.85 still waiting; 6th frame triggers Start.
        for _ in 0..5 {
            assert_eq!(seg.push(vec![0.0; 512]), None);
        }
        assert_eq!(seg.push(vec![0.0; 512]), Some(Segment::Start));
    }

    #[test]
    fn low_peak_click_below_min_peak_is_discarded() {
        let cfg = VadConfig {
            min_peak: 0.014,
            end_ms: 64,
            min_speech_frames: 3,
            ..Default::default()
        };
        let mut i = 0;
        let probs = [0.9, 0.9, 0.9, 0.9, 0.1, 0.1];
        let mut seg = Segmenter::new(cfg.clone(), Box::new(move |_: &[f32]| {
            let p = probs[i];
            i += 1;
            p
        }));
        let mut last = None;
        for _ in 0..probs.len() {
            if let Some(s) = seg.push(vec![0.008; 512]) {
                last = Some(s);
            }
        }
        assert!(matches!(last, Some(Segment::Discard { .. })), "got {last:?}");

        let mut j = 0;
        let mut seg2 = Segmenter::new(cfg, Box::new(move |_: &[f32]| {
            let p = probs[j];
            j += 1;
            p
        }));
        let mut last2 = None;
        for _ in 0..probs.len() {
            if let Some(s) = seg2.push(vec![0.04; 512]) {
                last2 = Some(s);
            }
        }
        assert!(matches!(last2, Some(Segment::End(_))), "got {last2:?}");
    }
    fn smart_test_segmenter(min_peak: f32) -> Segmenter {
        let cfg = VadConfig { start_frames: 1, end_ms: 64, preroll_ms: 32,
            min_speech_frames: 1, min_peak, tail_keep_ms: 32, ..Default::default() };
        Segmenter::new(cfg, Box::new(|frame: &[f32]| frame[0])).with_smart_turn()
    }
    fn smart_frame(prob: f32) -> Vec<f32> { vec![prob; 512] }
    fn smart_pause(seg: &mut Segmenter) -> u64 {
        assert!(seg.push(smart_frame(0.0)).is_none());
        match seg.push(smart_frame(0.0)) {
            Some(Segment::Pause { id, audio }) => { assert!(!audio.is_empty()); id }
            got => panic!("expected candidate pause, got {got:?}"),
        }
    }
    #[test]
    fn smart_turn_incomplete_resume_preserves_utterance_and_rejects_stale_result() {
        let mut seg = smart_test_segmenter(0.0);
        assert_eq!(seg.push(smart_frame(0.9)), Some(Segment::Start));
        let first = smart_pause(&mut seg);
        assert!(seg.resolve_pause(first, false).is_none());
        assert!(seg.push(smart_frame(0.9)).is_none());
        assert!(!seg.pause_is_current(first));
        let second = smart_pause(&mut seg);
        assert_ne!(first, second);
        assert!(seg.resolve_pause(first, true).is_none());
        let audio = match seg.resolve_pause(second, true) { Some(Segment::End(a)) => a, x => panic!("{x:?}") };
        assert!(audio.iter().filter(|&&s| s > 0.8).count() >= 1024);
        assert!(!seg.speaking());
    }
    #[test]
    fn smart_turn_incomplete_or_hung_inference_has_bounded_silence_and_eof_flush() {
        for reject in [false, true] {
            let mut seg = smart_test_segmenter(0.0);
            seg.push(smart_frame(0.9));
            let id = smart_pause(&mut seg);
            if reject { seg.resolve_pause(id, false); }
            let mut ended = None;
            for _ in 0..50 {
                if let Some(value) = seg.push(smart_frame(0.0)) { ended = Some(value); break; }
            }
            assert!(matches!(ended, Some(Segment::End(_))));
        }
        let mut seg = smart_test_segmenter(0.0);
        seg.push(smart_frame(0.9));
        let id = smart_pause(&mut seg);
        seg.resolve_pause(id, false);
        assert!(matches!(seg.flush(), Some(Segment::End(_))));
    }
    #[test]
    fn smart_turn_fallback_discards_noise_and_reset_invalidates_pending_judgment() {
        let mut noise = smart_test_segmenter(1.0);
        noise.push(smart_frame(0.9));
        let id = smart_pause(&mut noise);
        assert!(matches!(noise.resolve_pause(id, true), Some(Segment::Discard { .. })));
        let mut seg = smart_test_segmenter(0.0);
        seg.push(smart_frame(0.9));
        let old = smart_pause(&mut seg);
        seg.reset();
        assert!(seg.resolve_pause(old, true).is_none());
        assert!(!seg.speaking());
    }

}
