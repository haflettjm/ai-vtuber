//! Speech to text with whisper.cpp (via whisper-rs).
//!
//! While you talk, the utterance so far is re-transcribed every `partial_interval_s` and
//! published as PARTIAL_TEXT when it changes. When you stop, the whole utterance is
//! transcribed and published as FINAL_TEXT with timing numbers. Whisper runs on one
//! dedicated worker thread, so the async loop never blocks and runs never compete for CPU.

use crate::config::AsrConfig;
use crate::events::{self, Bus, Event, ERROR, FINAL_TEXT, PARTIAL_TEXT, VOICE_DISCARD};
use anyhow::{anyhow, Result};
use serde_json::json;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

const RATE: f64 = 16_000.0;
// Whisper makes up words for anything shorter.
const MIN_AUDIO_S: f64 = 0.3;

/// What Whisper heard, plus its own confidence numbers.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Transcript {
    pub text: String,
    /// Whisper's estimate that the clip has no speech at all (0..1).
    pub no_speech_prob: f32,
    /// Mean probability of the text tokens it produced (0..1).
    pub avg_token_prob: f32,
}

impl Transcript {
    /// A transcript that is sure of itself, for tests.
    pub fn text(t: &str) -> Self {
        Self { text: t.to_string(), no_speech_prob: 0.0, avg_token_prob: 1.0 }
    }
}

/// Anything that turns 16 kHz mono audio into text. Faked in tests.
pub trait Engine: Send + 'static {
    /// `beam` = 1 takes the fastest guess; larger compares that many candidates.
    fn transcribe(&mut self, audio: &[f32], beam: i32) -> Result<Transcript>;
}

/// Whisper on the GPU or CPU, as it was built. English only.
pub struct WhisperEngine {
    state: whisper_rs::WhisperState,
    threads: i32,
    initial_prompt: String,
    // See `normalize_speech`.
    normalize_audio: bool,
    model_path: String,
}

/// Scales quiet speech clips up to a clean peak before Whisper while leaving silence and loud speech untouched.
/// Peaks under 0.012 are noise and over 0.45 are loud enough. The gain is 12 at most.
pub fn normalize_speech(audio: &[f32]) -> Vec<f32> {
    let peak = audio.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    if !(0.012..0.45).contains(&peak) {
        return audio.to_vec();
    }
    let gain = (0.55 / peak).min(12.0);
    audio.iter().map(|&s| (s * gain).clamp(-1.0, 1.0)).collect()
}

impl WhisperEngine {
    /// Loads the model, which takes seconds. Fails when the file is missing.
    pub fn load(cfg: &AsrConfig) -> Result<Self> {
        whisper_rs::install_logging_hooks(); // keep whisper.cpp quiet
        let ctx = whisper_rs::WhisperContext::new_with_params(
            &cfg.model_path,
            whisper_rs::WhisperContextParameters::default(),
        )
        .map_err(|e| anyhow!("loading {}: {e} (run scripts/fetch-models.sh)", cfg.model_path))?;
        let state = ctx.create_state().map_err(|e| anyhow!("whisper state: {e}"))?;
        Ok(Self {
            state,
            threads: cfg.threads,
            initial_prompt: cfg.initial_prompt.clone(),
            normalize_audio: cfg.normalize_audio,
            model_path: cfg.model_path.clone(),
        })
    }
}

impl Engine for WhisperEngine {
    fn transcribe(&mut self, audio: &[f32], beam: i32) -> Result<Transcript> {
        use whisper_rs::{FullParams, SamplingStrategy};
        let strategy = if beam > 1 {
            SamplingStrategy::BeamSearch { beam_size: beam, patience: -1.0 }
        } else {
            SamplingStrategy::Greedy { best_of: 1 }
        };
        let mut p = FullParams::new(strategy);
        p.set_language(Some("en"));
        p.set_n_threads(self.threads);
        p.set_no_context(true);
        p.set_no_timestamps(true);
        p.set_single_segment(true);
        p.set_print_progress(false);
        p.set_print_realtime(false);
        p.set_print_special(false);
        p.set_print_timestamps(false);
        p.set_suppress_blank(true);
        p.set_suppress_nst(true);
        p.set_temperature_inc(0.0); // no slow retry passes
        if !self.initial_prompt.is_empty() {
            p.set_initial_prompt(&self.initial_prompt);
        }
        let norm;
        let pcm: &[f32] = if self.normalize_audio {
            norm = normalize_speech(audio);
            &norm
        } else {
            audio
        };
        // Cap output length by audio length: stops repetition loops ("Dawwwwwwk…").
        let secs = pcm.len() as f64 / RATE;
        p.set_max_tokens((secs * 6.0 + 10.0) as i32);
        let ran = self.state.full(p, pcm);
        crate::usage::Call::heard(&self.model_path, secs, ran.is_ok());
        ran.map_err(|e| anyhow!("whisper: {e}"))?;
        let (mut text, mut no_speech, mut psum, mut pn) = (String::new(), 0f32, 0f32, 0u32);
        for seg in self.state.as_iter() {
            text.push_str(&seg.to_str_lossy().map_err(|e| anyhow!("{e}"))?);
            // Always ~0 for multilingual models (e.g. large-v3-turbo) and with `no_timestamps`:
            // `whisper_full_with_state` (whisper.cpp) reads `state->logits` at offset 0 instead of
            // `(prompt.size() - 1) * n_vocab`. Silero VAD's `min_speech_frames` handles noise discard.
            no_speech = no_speech.max(seg.no_speech_probability());
            for i in 0..seg.n_tokens() {
                if let Some(tok) = seg.get_token(i) {
                    let s = tok.to_str_lossy().unwrap_or_default();
                    if !s.starts_with("[_") && !s.starts_with("<|") {
                        psum += tok.token_probability();
                        pn += 1;
                    }
                }
            }
        }
        let avg = if pn > 0 { psum / pn as f32 } else { 0.0 };
        Ok(Transcript { text: clean(&text), no_speech_prob: no_speech, avg_token_prob: avg })
    }
}

impl WhisperEngine {
    /// Transcribes long audio (over 30 s) in one go, as a reference for tuning. Slower than
    /// the live path: beam search and whisper.cpp's own long-form windowing.
    pub fn transcribe_long(&mut self, audio: &[f32]) -> Result<String> {
        use whisper_rs::{FullParams, SamplingStrategy};
        let mut p = FullParams::new(SamplingStrategy::BeamSearch { beam_size: 5, patience: -1.0 });
        p.set_language(Some("en"));
        p.set_n_threads(self.threads);
        p.set_print_progress(false);
        p.set_print_realtime(false);
        p.set_print_special(false);
        p.set_print_timestamps(false);
        p.set_suppress_blank(true);
        p.set_suppress_nst(true);
        let ran = self.state.full(p, audio);
        crate::usage::Call::heard(&self.model_path, audio.len() as f64 / RATE, ran.is_ok());
        ran.map_err(|e| anyhow!("whisper: {e}"))?;
        let mut text = String::new();
        for seg in self.state.as_iter() {
            text.push_str(&seg.to_str_lossy().map_err(|e| anyhow!("{e}"))?);
            text.push(' ');
        }
        Ok(clean(&text))
    }
}

/// Drops Whisper's sound annotations like `[BLANK_AUDIO]` or `(music)`.
pub fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut depth = 0i32;
    for c in text.chars() {
        match c {
            '[' | '(' => depth += 1,
            ']' | ')' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Average word probability above which a clip is good enough to learn a voice from.
const CLEAR_WORDS: f32 = 0.7;

// One clip for the worker. A dropped `reply` means that nobody wants the answer any more.
struct Job {
    audio: Vec<f32>,
    beam: i32,
    queued_at: f64,
    reply: oneshot::Sender<(Result<Transcript>, Timing)>,
}

// Seconds in the queue and seconds of work.
#[derive(Clone, Copy, Debug)]
struct Timing {
    wait_s: f64,
    asr_s: f64,
}

/// The tag for someone in a call. With `voices` and the time the utterance began it gets the name
/// of whoever was loudest. Any service but "discord" counts as Mumble.
pub(crate) fn remote_speaker(service: &str, voices: Option<&crate::call_voices::CallVoices>, since: Option<std::time::Instant>) -> crate::speaker_id::SpeakerTag {
    let tag = match service {
        "discord" => crate::speaker_id::SpeakerTag::discord_guest(),
        _ => crate::speaker_id::SpeakerTag::mumble_guest(),
    };
    match (voices, since) {
        (Some(voices), Some(since)) => voices.name_speaker(tag, since),
        _ => tag,
    }
}

/// A way for a page to have one recorded sentence written down by the same Whisper that hears
/// the microphone. Empty until a session runs.
#[derive(Clone, Default)]
pub struct Ear(Arc<Mutex<Option<(std::sync::mpsc::Sender<Job>, i32)>>>);

/// Whisper reads 30 seconds at a time.
/// The longest recording for [`Ear::write_down`], in seconds.
pub const EAR_MAX_S: f64 = 30.0;

impl Ear {
    /// Whether a session is running that can listen.
    pub fn ready(&self) -> bool { self.0.lock().unwrap().is_some() }

    /// Text of 16 kHz mono audio, empty when nobody spoke in it.
    /// Fails when the recording is too long or no session is running.
    pub async fn write_down(&self, audio: Vec<f32>) -> Result<String> {
        let secs = audio.len() as f64 / RATE;
        if secs > EAR_MAX_S { return Err(anyhow!("the recording is longer than {EAR_MAX_S} seconds")); }
        // Whisper invents words for silence, so silence never reaches it.
        let level = audio.chunks(1600).map(|c| (c.iter().map(|x| x * x).sum::<f32>() / c.len() as f32).sqrt()).fold(0.0f32, f32::max);
        if secs < MIN_AUDIO_S || level < 0.004 { return Ok(String::new()); }
        let Some((jobs, beam)) = self.0.lock().unwrap().clone() else { return Err(anyhow!("speech recognition is not running")) };
        let (result, _) = Transcriber::submit(&jobs, audio, beam).await.map_err(|_| anyhow!("speech recognition stopped"))?;
        Ok(result?.text)
    }
}

/// Owns the Whisper worker thread and the partial/final logic.
pub struct Transcriber {
    jobs: std::sync::mpsc::Sender<Job>,
    // The worker is at it, so a live guess would only wait.
    busy: Arc<AtomicBool>,
    // The newest utterance that is over. Late guesses for it are dropped.
    finished_uid: Arc<AtomicU64>,
    partial: Option<JoinHandle<()>>,
    interval: Duration,
    final_beam: i32,
    bus: Bus,
    speaker_registry: Option<Arc<crate::speaker_id::SpeakerRegistry>>,
    call_voices: Option<Arc<crate::call_voices::CallVoices>>,
    /// When the current utterance began, to find who was talking during it.
    voice_started: Option<std::time::Instant>,
    input_gate: Option<crate::mute::MuteGate>,
}

impl Transcriber {
    /// Starts the worker thread, which ends with the last sender. `cfg` gives the interval and the
    /// beam width; the model is already in `engine`.
    pub fn new(mut engine: impl Engine, cfg: &AsrConfig, bus: Bus) -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<Job>();
        let busy = Arc::new(AtomicBool::new(false));
        let b = busy.clone();
        std::thread::Builder::new()
            .name("whisper".into())
            .spawn(move || {
                for job in rx {
                    if job.reply.is_closed() {
                        continue;
                    }
                    b.store(true, Ordering::SeqCst);
                    let start = events::now();
                    let result = engine.transcribe(&job.audio, job.beam);
                    let timing = Timing { wait_s: start - job.queued_at, asr_s: events::now() - start };
                    b.store(false, Ordering::SeqCst);
                    let _ = job.reply.send((result, timing));
                }
            })
            .expect("spawn whisper thread");
        Self {
            jobs: tx,
            busy,
            finished_uid: Arc::new(AtomicU64::new(0)),
            partial: None,
            interval: Duration::from_secs_f32(cfg.partial_interval_s),
            final_beam: cfg.final_beam_size,
            bus,
            speaker_registry: None,
            call_voices: None,
            voice_started: None,
            input_gate: None,
        }
    }

    /// Turns on recognizing voices at the microphone.
    pub fn set_speaker_registry(&mut self, reg: Arc<crate::speaker_id::SpeakerRegistry>) {
        self.speaker_registry = Some(reg);
    }

    /// Lets call audio be named after whoever was talking.
    pub fn set_call_voices(&mut self, voices: Arc<crate::call_voices::CallVoices>) {
        self.call_voices = Some(voices);
    }

    /// Lets a page use the same Whisper through `ear`.
    pub fn lend(&self, ear: &Ear) { *ear.0.lock().unwrap() = Some((self.jobs.clone(), self.final_beam)); }

    /// Results that were begun before a mute are dropped from now on.
    pub fn set_input_gate(&mut self, gate: crate::mute::MuteGate) { self.input_gate = Some(gate); }

    fn generation(&self) -> Option<u64> { self.input_gate.as_ref().map(|g| g.snapshot().generation) }

    // A stopped worker shows as an error on the returned receiver.
    fn submit(jobs: &std::sync::mpsc::Sender<Job>, audio: Vec<f32>, beam: i32) -> oneshot::Receiver<(Result<Transcript>, Timing)> {
        let (reply, rx) = oneshot::channel();
        let _ = jobs.send(Job { audio, beam, queued_at: events::now(), reply });
        rx
    }

    /// Starts publishing partial text for utterance `uid`. `audio` is the growing utterance.
    pub fn voice_start(&mut self, uid: u64, audio: Arc<Mutex<Vec<f32>>>) {
        self.voice_start_remote(uid, audio, false)
    }

    /// The same for a caller when `remote` is true. Assumes Mumble.
    pub fn voice_start_remote(&mut self, uid: u64, audio: Arc<Mutex<Vec<f32>>>, remote: bool) {
        self.voice_start_service(uid, audio, remote.then(|| "mumble".to_string()))
    }

    /// The same for a caller on `service`, "mumble" or "discord". None is the microphone.
    pub fn voice_start_service(&mut self, uid: u64, audio: Arc<Mutex<Vec<f32>>>, service: Option<String>) {
        self.voice_start_guarded(uid, audio, service, self.generation());
    }

    /// The same with the mute generation of the moment the sound came in. Nothing is published once
    /// that is outdated.
    pub fn voice_start_guarded(&mut self, uid: u64, audio: Arc<Mutex<Vec<f32>>>, service: Option<String>, generation: Option<u64>) {
        self.stop_partials();
        // Speech is noticed a little after it starts.
        let started = std::time::Instant::now().checked_sub(Duration::from_millis(500));
        self.voice_started = started;
        let voices = self.call_voices.clone();
        let gate = self.input_gate.clone();
        let (jobs, busy, finished, bus, interval) =
            (self.jobs.clone(), self.busy.clone(), self.finished_uid.clone(), self.bus.clone(), self.interval);
        self.partial = Some(tokio::spawn(async move {
            let mut last = String::new();
            let mut tick = tokio::time::interval(interval);
            tick.tick().await;
            loop {
                tick.tick().await;
                if !gate_permits(gate.as_ref(), generation) { return; }
                if busy.load(Ordering::SeqCst) {
                    continue; // skip a tick rather than queue up stale work
                }
                let snapshot = audio.lock().unwrap().clone();
                if (snapshot.len() as f64) < MIN_AUDIO_S * RATE {
                    continue;
                }
                let audio_s = snapshot.len() as f64 / RATE;
                let Ok((result, t)) = Self::submit(&jobs, snapshot, 1).await else { return };
                if !gate_permits(gate.as_ref(), generation) { return; }
                match result.map(|t| t.text) {
                    Ok(text) if !text.is_empty() && text != last && finished.load(Ordering::SeqCst) < uid => {
                        last = text.clone();
                        let mut payload = json!({
                            "utterance_id": uid, "text": text,
                            "audio_s": round3(audio_s), "asr_s": round3(t.asr_s),
                        });
                        if let Some(service) = service.as_deref() {
                            payload["speaker"] = json!(remote_speaker(service, voices.as_deref(), started));
                        }
                        if let Some(generation) = generation { payload["mute_generation"] = json!(generation); }
                        publish_guarded(&bus, gate.as_ref(), generation, Event::new(PARTIAL_TEXT, payload));
                    }
                    Ok(_) => {}
                    Err(e) => publish_guarded(&bus, gate.as_ref(), generation, Event::new(ERROR, json!({"where": "asr.partial", "message": e.to_string()}))),
                }
            }
        }));
    }

        /// Lightweight acoustic prosody cue from raw 16 kHz utterance PCM. Returns `Some` only for clearly non-neutral delivery.
    pub fn vocal_delivery_hint(audio: &[f32], _text: &str) -> Option<String> {
        if audio.len() < 4800 {
            return None;
        }
        let mut sum_sq = 0.0f64;
        let mut peak = 0.0f32;
        for &s in audio {
            let a = s.abs();
            if a > peak { peak = a; }
            sum_sq += (s as f64) * (s as f64);
        }
        let rms = (sum_sq / audio.len() as f64).sqrt();
        let dbfs = if rms > 1e-6 { 20.0 * rms.log10() } else { -120.0 };
        if peak >= 0.42 || dbfs >= -15.0 {
            return Some("loud, energized".into());
        }
        if dbfs <= -37.0 {
            return Some("quiet, low-energy".into());
        }
        None
    }

    /// Speaking-rate cue derived from finalized word count and utterance duration.
    pub fn vocal_rate_hint(text: &str, audio_s: f64) -> Option<String> {
        if audio_s < 0.8 {
            return None;
        }
        let words = text.split_whitespace().count();
        let wps = words as f64 / audio_s;
        if words >= 6 && wps >= 4.0 {
            return Some("fast, animated".into());
        }
        if words >= 3 && wps <= 1.35 {
            return Some("slow, drawn-out".into());
        }
        None
    }

    /// Stops partials and transcribes the full utterance. Returns when FINAL_TEXT is published.
    /// A clip without words gives VOICE_DISCARD instead, and a failure gives ERROR.
    pub fn voice_end(&mut self, uid: u64, audio: Vec<f32>) -> JoinHandle<()> {
        self.voice_end_remote(uid, audio, false)
    }

    /// The same for a caller when `remote` is true. Assumes Mumble.
    pub fn voice_end_remote(&mut self, uid: u64, audio: Vec<f32>, remote: bool) -> JoinHandle<()> {
        self.voice_end_service(uid, audio, remote.then(|| "mumble".to_string()))
    }

    /// The same for a caller on `service`. None is the microphone.
    pub fn voice_end_service(&mut self, uid: u64, audio: Vec<f32>, service: Option<String>) -> JoinHandle<()> {
        self.voice_end_guarded(uid, audio, service, self.generation())
    }

    /// The same with the mute generation of the moment the sound came in. Voices at the microphone
    /// are recognized at the same time.
    pub fn voice_end_guarded(&mut self, uid: u64, audio: Vec<f32>, service: Option<String>, generation: Option<u64>) -> JoinHandle<()> {
        self.stop_partials();
        self.finished_uid.fetch_max(uid, Ordering::SeqCst);
        let (jobs, bus, beam, reg) = (
            self.jobs.clone(),
            self.bus.clone(),
            self.final_beam,
            self.speaker_registry.clone(),
        );
        let gate = self.input_gate.clone();
        // Look now: by the time the text is ready someone else may be talking.
        let started = self.voice_started.take();
        let caller = service.as_deref().map(|s| remote_speaker(s, self.call_voices.as_deref(), started));
        tokio::spawn(async move {
            if !gate_permits(gate.as_ref(), generation) { return; }
            let audio_s = audio.len() as f64 / RATE;
            if audio_s < MIN_AUDIO_S {
                let mut payload = json!({"utterance_id": uid, "reason": "short"});
                if let Some(generation) = generation { payload["mute_generation"] = json!(generation); }
                publish_guarded(&bus, gate.as_ref(), generation, Event::new(VOICE_DISCARD, payload));
                return;
            }
            let pcm_for_id = reg.as_ref().map(|_| audio.clone());
            let learner = reg.clone();
            let id_fut = async move {
                if let Some(caller) = caller {
                    return Some((caller, None));
                }
                if let (Some(r), Some(pcm)) = (reg, pcm_for_id) {
                    tokio::task::spawn_blocking(move || r.identify_mic(&pcm))
                        .await
                        .ok()
                } else {
                    None
                }
            };
            let vocal_tone = Self::vocal_delivery_hint(&audio, "");
            let (asr_res, spk_res) = tokio::join!(Self::submit(&jobs, audio, beam), id_fut);
            if !gate_permits(gate.as_ref(), generation) { return; }
            let Ok((result, t)) = asr_res else { return };
            match result {
                Ok(tr) if !tr.text.is_empty() => {
                    let vocal_tone = vocal_tone.as_deref();
                    let mut payload = json!({
                        "utterance_id": uid, "text": tr.text,
                        "no_speech_prob": round3(tr.no_speech_prob as f64),
                        "avg_token_prob": round3(tr.avg_token_prob as f64),
                        "audio_s": round3(audio_s),
                        "asr_s": round3(t.asr_s),
                        "wait_s": round3(t.wait_s),
                        "rtf": round3(t.asr_s / audio_s),
                        "beam": beam,
                    });
                    if let Some(tone) = vocal_tone.map(str::to_string).or_else(|| Self::vocal_rate_hint(&tr.text, audio_s)) {
                        payload["vocal_tone"] = json!(tone);
                    }
                    if let Some((tag, heard)) = spk_res {
                        payload["speaker"] = json!(tag);
                        let learned = heard.zip(learner).and_then(|(h, r)| r.learn(h, tr.avg_token_prob >= CLEAR_WORDS));
                        if let Some(prof) = learned {
                            // The voiceprint itself stays out of the event log.
                            payload["auto_enrolled"] = json!({"id": prof.id, "samples": prof.samples});
                        }
                    }
                    if let Some(generation) = generation { payload["mute_generation"] = json!(generation); }
                    publish_guarded(&bus, gate.as_ref(), generation, Event::new(FINAL_TEXT, payload));
                }
                Ok(_) => {
                    let mut payload = json!({"utterance_id": uid, "reason": "empty"});
                    if let Some(generation) = generation { payload["mute_generation"] = json!(generation); }
                    publish_guarded(&bus, gate.as_ref(), generation, Event::new(VOICE_DISCARD, payload));
                },
                Err(e) => publish_guarded(&bus, gate.as_ref(), generation, Event::new(ERROR, json!({"where": "asr.final", "message": e.to_string()}))),
            }
        })
    }

    /// Drops utterance `uid` without transcribing it (it was noise).
    pub fn discard(&mut self, uid: u64) {
        self.stop_partials();
        self.finished_uid.fetch_max(uid, Ordering::SeqCst);
    }

    /// Stops the live guesses without ending the utterance.
    pub fn stop_partials(&mut self) {
        if let Some(h) = self.partial.take() {
            h.abort();
        }
    }
}

// A gate without a generation, or the other way round, is a mistake and stays closed.
fn gate_permits(gate: Option<&crate::mute::MuteGate>, generation: Option<u64>) -> bool {
    match (gate, generation) {
        (Some(gate), Some(generation)) => gate.permits(generation),
        (None, None) => true,
        _ => false,
    }
}

fn publish_guarded(bus: &Bus, gate: Option<&crate::mute::MuteGate>, generation: Option<u64>, event: Event) {
    match (gate, generation) {
        (Some(gate), Some(generation)) => { gate.if_permitted(generation, || bus.publish(event)); }
        (None, None) => bus.publish(event),
        _ => {}
    }
}

/// Rounds to three places, for numbers in events.
pub fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One word per 0.25 s of audio, so partials grow while you "talk".
    struct Fake;
    impl Engine for Fake {
        fn transcribe(&mut self, audio: &[f32], _beam: i32) -> Result<Transcript> {
            let n = (audio.len() as f64 / RATE / 0.25) as usize;
            Ok(Transcript::text(&vec!["word"; n].join(" ")))
        }
    }

    struct Broken;
    impl Engine for Broken {
        fn transcribe(&mut self, _: &[f32], _: i32) -> Result<Transcript> {
            Err(anyhow!("boom"))
        }
    }

    fn drain(rx: &mut tokio::sync::broadcast::Receiver<Event>) -> Vec<Event> {
        let mut v = vec![];
        while let Ok(e) = rx.try_recv() {
            v.push(e);
        }
        v
    }

    fn cfg() -> AsrConfig {
        AsrConfig { partial_interval_s: 0.05, ..Default::default() }
    }

    #[tokio::test]
    async fn delayed_final_is_invalidated_by_rapid_mute_unmute() {
        struct Delayed {
            started: Option<std::sync::mpsc::Sender<()>>,
            resume: std::sync::mpsc::Receiver<()>,
        }
        impl Engine for Delayed {
            fn transcribe(&mut self, _: &[f32], _: i32) -> Result<Transcript> {
                if let Some(started) = self.started.take() {
                    started.send(()).unwrap();
                    self.resume.recv().unwrap();
                }
                Ok(Transcript::text("speech"))
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let store = crate::mute::MuteStore::open(dir.path().join("mutes.json")).unwrap();
        let gate = store.input_gate(crate::mute::MuteRoute::MumbleInput).unwrap();
        let bus = Bus::new();
        let mut rx = bus.subscribe();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (resume_tx, resume_rx) = std::sync::mpsc::channel();
        let mut transcriber = Transcriber::new(Delayed { started: Some(started_tx), resume: resume_rx }, &cfg(), bus);
        transcriber.set_input_gate(gate.clone());
        let stale = transcriber.voice_end_guarded(1, vec![0.1; 16_000], Some("mumble".into()), Some(0));
        tokio::time::timeout(Duration::from_secs(2), tokio::task::spawn_blocking(move || started_rx.recv())).await.unwrap().unwrap().unwrap();
        store.set(crate::mute::MuteRoute::MumbleInput, true).unwrap();
        store.set(crate::mute::MuteRoute::MumbleInput, false).unwrap();
        resume_tx.send(()).unwrap();
        stale.await.unwrap();
        assert!(drain(&mut rx).iter().all(|e| e.kind != FINAL_TEXT));
        transcriber.voice_end_guarded(2, vec![0.1; 16_000], Some("mumble".into()), Some(2)).await.unwrap();
        let events = drain(&mut rx);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, FINAL_TEXT);
        assert_eq!(events[0].data["mute_generation"], 2);
        assert_eq!(events[0].data["speaker"]["channel"], "mumble");
    }

    #[tokio::test]
    async fn partials_then_one_final() {
        let bus = Bus::new();
        let mut rx = bus.subscribe();
        let mut t = Transcriber::new(Fake, &cfg(), bus.clone());
        let audio = Arc::new(Mutex::new(vec![]));
        t.voice_start(1, audio.clone());
        for n in 1..=5 {
            *audio.lock().unwrap() = vec![0.0; (16_000.0 * 0.4 * n as f64) as usize];
            tokio::time::sleep(Duration::from_millis(70)).await;
        }
        let full = audio.lock().unwrap().clone();
        t.voice_end(1, full).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        let ev = drain(&mut rx);
        let kinds: Vec<_> = ev.iter().map(|e| e.kind.as_str()).collect();
        assert!(kinds.contains(&PARTIAL_TEXT));
        assert_eq!(kinds.iter().filter(|k| **k == FINAL_TEXT).count(), 1);
        assert_eq!(*kinds.last().unwrap(), FINAL_TEXT);
        let fin = ev.last().unwrap();
        assert_eq!(fin.data["audio_s"], 2.0);
        assert!(fin.data["rtf"].as_f64().is_some());
    }

    #[tokio::test]
    async fn a_page_can_have_a_sentence_written_down() {
        let ear = Ear::default();
        assert!(ear.write_down(vec![0.2; 16000]).await.is_err());
        let t = Transcriber::new(Fake, &cfg(), Bus::new());
        t.lend(&ear);
        assert!(ear.ready());
        assert!(!ear.write_down(vec![0.2; 16000]).await.unwrap().is_empty());
        assert_eq!(ear.write_down(vec![0.0; 16000]).await.unwrap(), "", "silence is not sent to Whisper");
        assert!(ear.write_down(vec![0.2; 16000 * 31]).await.is_err());
    }

    #[tokio::test]
    async fn short_audio_publishes_nothing() {
        let bus = Bus::new();
        let mut rx = bus.subscribe();
        let mut t = Transcriber::new(Fake, &cfg(), bus.clone());
        t.voice_end(1, vec![0.0; 100]).await.unwrap();
        let ev = drain(&mut rx);
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].kind, VOICE_DISCARD);
        assert_eq!(ev[0].data["reason"], "short");
    }

    #[tokio::test]
    async fn engine_error_becomes_error_event() {
        let bus = Bus::new();
        let mut rx = bus.subscribe();
        let mut t = Transcriber::new(Broken, &cfg(), bus.clone());
        t.voice_end(1, vec![0.0; 16_000]).await.unwrap();
        let ev = drain(&mut rx);
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].kind, ERROR);
        assert!(ev[0].data["message"].as_str().unwrap().contains("boom"));
    }

    #[test]
    fn clean_drops_annotations() {
        assert_eq!(clean(" [BLANK_AUDIO] hello (laughs) there "), "hello there");
    }

    #[test]
    fn normalize_speech_boosts_quiet_voice_and_leaves_silence_alone() {
        let quiet = vec![0.05f32, -0.025];
        let boosted = normalize_speech(&quiet);
        assert!((boosted[0] - 0.55).abs() < 1e-4, "got {}", boosted[0]);

        let silence = vec![0.005f32, -0.005];
        assert_eq!(normalize_speech(&silence), silence);

        let loud = vec![0.6f32, -0.4];
        assert_eq!(normalize_speech(&loud), loud);
    }
}
