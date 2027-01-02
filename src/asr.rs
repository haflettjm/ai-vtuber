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

/// Acoustic summary for adaptive per-speaker baseline tracking.
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct VocalStats {
    pub active_dbfs: f64,
    pub mean_pitch_st: Option<f64>,
    pub spread_st: f64,
    pub active_wps: f64,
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
        p.set_suppress_nst(false);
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
        p.set_suppress_nst(false);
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

/// Maps Whisper non-speech vocalization annotations to clean canonical tags; returns None for junk like `[BLANK_AUDIO]` or `(music)`.
fn classify_vocal_annotation(inner: &str) -> Option<&'static str> {
    let low = inner.trim().to_ascii_lowercase();
    if low.is_empty() { return None; }
    if ["laugh", "chuckl", "giggl", "snicker", "cackl"].iter().any(|k| low.contains(k)) {
        Some("(laughs)")
    } else if low.contains("throat") || low.contains("ahem") {
        Some("(clears throat)")
    } else if low.contains("cough") {
        Some("(coughs)")
    } else if low.contains("sneez") || low.contains("achoo") {
        Some("(sneezes)")
    } else if low.contains("sigh") || low.contains("exhal") {
        Some("(sighs)")
    } else if low.contains("gasp") {
        Some("(gasps)")
    } else if low.contains("groan") || low.contains("grunt") {
        Some("(groans)")
    } else if low.contains("snort") || low.contains("sniff") {
        Some("(snorts)")
    } else if low.contains("yawn") {
        Some("(yawns)")
    } else {
        None
    }
}

/// Drops non-vocal Whisper annotations like `[BLANK_AUDIO]` or `(music)` while preserving human vocal tags.
pub fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    let mut last_tag: Option<&'static str> = None;
    while i < chars.len() {
        let ch = chars[i];
        let close = match ch {
            '[' => Some(']'),
            '(' => Some(')'),
            '*' => Some('*'),
            _ => None,
        };
        if let Some(end_ch) = close {
            let max_span = if ch == '*' { 40 } else { chars.len() - i };
            if let Some(rel) = chars[i + 1..chars.len().min(i + 1 + max_span)].iter().position(|&c| c == end_ch) {
                let inner: String = chars[i + 1..i + 1 + rel].iter().collect();
                if let Some(tag) = classify_vocal_annotation(&inner) {
                    if last_tag != Some(tag) {
                        if !out.is_empty() && !out.ends_with(' ') { out.push(' '); }
                        out.push_str(tag);
                        out.push(' ');
                        last_tag = Some(tag);
                    }
                    i += rel + 2;
                    continue;
                }
                if ch != '*' || inner.trim().len() <= 24 {
                    i += rel + 2;
                    continue;
                }
            }
        }
        if !ch.is_whitespace() {
            last_tag = None;
        }
        out.push(ch);
        i += 1;
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// True when `text` is only canonical human vocal tags like `(laughs)` or `(coughs)`.
pub fn is_only_vocal_tag(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() { return false; }
    let mut rest = trimmed;
    let mut saw_tag = false;
    while !rest.is_empty() {
        let r = rest.trim_start();
        if r.is_empty() { break; }
        let matched = ["(laughs)", "(coughs)", "(clears throat)", "(sneezes)", "(sighs)", "(gasps)", "(groans)", "(snorts)", "(yawns)"]
            .into_iter()
            .find(|tag| r.starts_with(tag));
        let Some(tag) = matched else { return false };
        saw_tag = true;
        rest = &r[tag.len()..];
    }
    saw_tag
}

/// Measures seconds of active non-silent audio using 50 ms RMS chunks.
pub fn active_speech_s(audio: &[f32]) -> f64 {
    let chunk = 800;
    if audio.is_empty() {
        return 0.0;
    }
    let rms_of = |c: &[f32]| (c.iter().map(|x| x * x).sum::<f32>() / c.len() as f32).sqrt();
    let max_rms = audio.chunks(chunk).map(rms_of).fold(0.0f32, f32::max);
    if max_rms < 0.003 {
        return 0.0;
    }
    let floor = (max_rms * 0.12).max(0.003);
    let active = audio.chunks(chunk).filter(|c| rms_of(c) >= floor).count();
    active as f64 * (chunk as f64 / RATE)
}

/// True when short Whisper output looks like a stock hallucination on a cough, laugh, or room noise.
pub fn is_whisper_noise_hallucination(text: &str, avg_token_prob: f32, no_speech_prob: f32, audio_s: f64, has_vocal_tag: bool) -> bool {
    is_whisper_hallucination_with_vad(text, avg_token_prob, no_speech_prob, audio_s, audio_s, None, has_vocal_tag)
}

/// Same as [`is_whisper_noise_hallucination`], also using active burst duration and Silero VAD mean probability.
pub fn is_whisper_hallucination_with_vad(
    text: &str,
    avg_token_prob: f32,
    no_speech_prob: f32,
    audio_s: f64,
    active_s: f64,
    vad_prob_avg: Option<f32>,
    has_vocal_tag: bool,
) -> bool {
    if audio_s >= 2.6 {
        return false;
    }
    let norm: String = text
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || c.is_whitespace())
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    let stock = matches!(
        norm.as_str(),
        "thank you" | "thanks" | "thanks for watching" | "thank you for watching"
            | "you" | "bye" | "the" | "oh" | "hmm" | "uh" | "um" | "subtitles by" | "amara org"
    );
    if !stock {
        return false;
    }
    let two_word_stock = matches!(
        norm.as_str(),
        "thank you" | "thanks" | "thanks for watching" | "thank you for watching" | "subtitles by" | "amara org"
    );
    has_vocal_tag
        || (avg_token_prob > 0.0 && avg_token_prob < 0.36)
        || (no_speech_prob > 0.75 && avg_token_prob < 0.50)
        || (two_word_stock && active_s < 0.36)
        || (active_s < 0.22 && avg_token_prob < 0.88)
        || (vad_prob_avg.is_some_and(|p| p < 0.34) && audio_s < 1.15 && avg_token_prob < 0.88)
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
    mute_route: Option<&'static str>,
    reaction_tagger: Option<(crate::reactions::SharedTagger, f32)>,
    last_vocal_emit: Arc<Mutex<Option<(&'static str, std::time::Instant)>>>,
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
            mute_route: None,
            reaction_tagger: None,
            last_vocal_emit: Arc::new(Mutex::new(None)),
        }
    }

    /// Creates a lightweight handle for auxiliary local desktop mic capture during a call.
    /// Shares the single Whisper worker queue so only one inference ever runs at a time.
    pub fn fork_for_local_mic(&self, gate: crate::mute::MuteGate) -> Self {
        Self {
            jobs: self.jobs.clone(),
            busy: self.busy.clone(),
            finished_uid: Arc::new(AtomicU64::new(0)),
            partial: None,
            interval: self.interval,
            final_beam: self.final_beam,
            bus: self.bus.clone(),
            speaker_registry: self.speaker_registry.clone(),
            call_voices: None,
            voice_started: None,
            input_gate: Some(gate),
            mute_route: Some("local"),
            reaction_tagger: self.reaction_tagger.clone(),
            last_vocal_emit: self.last_vocal_emit.clone(),
        }
    }

    /// Shares the CED-tiny audio tagger so Whisper hallucinations and VAD-discarded coughs/laughs are rescued.
    pub fn set_reaction_tagger(&mut self, tagger: crate::reactions::SharedTagger, min_score: f32) {
        self.reaction_tagger = Some((tagger, min_score));
    }

    /// True when a CED-tiny tagger is attached for vocal burst rescue.
    pub fn has_reaction_tagger(&self) -> bool {
        self.reaction_tagger.is_some()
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
        let mute_route = self.mute_route;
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
                        if let Some(route) = mute_route { payload["mute_route"] = json!(route); }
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

        /// Classifies vocal delivery from active 40 ms speech frames, pitch contour, rate, and vocal tags.
    /// Calibrates loudness separately for AGC-normalized remote calls versus local microphones.
    pub fn analyze_vocal_tone(audio: &[f32], text: &str, is_remote_call: bool, vocal_kind: Option<&str>) -> String {
        if is_only_vocal_tag(text) {
            if text.contains("(laughs)") { return "laughing".into(); }
            if text.contains("(coughs)") { return "coughing".into(); }
            if text.contains("(clears throat)") { return "clearing throat".into(); }
            if text.contains("(sneezes)") { return "sneezing".into(); }
            if text.contains("(sighs)") || text.contains("(groans)") { return "sighing".into(); }
            if text.contains("(gasps)") { return "gasping".into(); }
            if text.contains("(snorts)") { return "snorting".into(); }
            if text.contains("(yawns)") { return "yawning".into(); }
        }
        if text.contains("(laughs)") || vocal_kind == Some("laugh") {
            return "amused, laughing".into();
        }
        if text.contains("(sighs)") || vocal_kind == Some("sigh") {
            return "sighing, weary".into();
        }
        if text.contains("(gasps)") || vocal_kind == Some("gasp") {
            return "surprised".into();
        }
        let frame_len = 640usize;
        if audio.len() < frame_len {
            return "casual".into();
        }
        let peak = audio.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
        let frame_rms: Vec<f32> = audio
            .chunks_exact(frame_len)
            .map(|c| (c.iter().map(|&x| x * x).sum::<f32>() / c.len() as f32).sqrt())
            .collect();
        let max_rms = frame_rms.iter().copied().fold(0.0f32, f32::max);
        if max_rms < 0.003 {
            return "quiet, low-key".into();
        }
        let active_floor = (max_rms * 0.15).max(0.003);
        let mut active_rms_vals = Vec::new();
        let mut active_sq_sum = 0.0f64;
        let mut pitches_st = Vec::new();
        for (idx, chunk) in audio.chunks_exact(frame_len).enumerate() {
            let r = frame_rms[idx];
            if r < active_floor {
                continue;
            }
            active_rms_vals.push(r);
            active_sq_sum += (r as f64) * (r as f64);
            if let Some(f0) = estimate_pitch_hz(chunk) {
                pitches_st.push(12.0 * (f0 / 100.0).log2());
            }
        }
        let active_n = active_rms_vals.len();
        if active_n == 0 {
            return "casual".into();
        }
        let active_rms = (active_sq_sum / active_n as f64).sqrt();
        let active_dbfs = if active_rms > 1e-6 { 20.0 * active_rms.log10() } else { -120.0 };
        let crest_db = if active_n >= 3 {
            let mut sorted = active_rms_vals.clone();
            sorted.sort_by(f32::total_cmp);
            let p25 = sorted[sorted.len() / 4].max(1e-5);
            let p90 = sorted[(sorted.len() * 9) / 10].max(p25);
            20.0 * (p90 / p25).log10() as f64
        } else {
            0.0
        };
        let words = text.split_whitespace().count();
        let active_dur = (active_n as f64 * 0.04).max(0.25);
        let active_wps = words as f64 / active_dur;
        let voiced_n = pitches_st.len();
        let (spread_st, rise_st) = if voiced_n >= 2 {
            let mut sorted_p = pitches_st.clone();
            sorted_p.sort_by(f32::total_cmp);
            let low = sorted_p[sorted_p.len() / 6];
            let high = sorted_p[(sorted_p.len() * 5) / 6];
            let spread = (high - low) as f64;
            let third = (voiced_n / 3).max(1);
            let head_avg = pitches_st[..third].iter().sum::<f32>() / third as f32;
            let tail_avg = pitches_st[voiced_n - third..].iter().sum::<f32>() / third as f32;
            (spread, (tail_avg - head_avg) as f64)
        } else {
            (0.0, 0.0)
        };
        let is_loud = if is_remote_call {
            active_dbfs >= -10.5 || (peak >= 0.92 && active_dbfs >= -13.0)
        } else {
            active_dbfs >= -13.5 || peak >= 0.56
        };
        let is_quiet = if is_remote_call {
            active_dbfs <= -28.5
        } else {
            active_dbfs <= -34.0
        };
        if is_loud && (active_wps >= 3.8 || spread_st >= 3.5) {
            return "loud, hyped".into();
        }
        if is_loud {
            return "loud, emphatic".into();
        }
        if is_quiet {
            return "quiet, low-key".into();
        }
        if words >= 5 && active_wps >= 4.2 {
            return "fast, animated".into();
        }
        if spread_st >= 3.6 || crest_db >= 8.8 {
            return if rise_st >= 1.8 || text.trim_end().ends_with('?') {
                "upbeat, curious".into()
            } else {
                "animated, expressive".into()
            };
        }
        if rise_st >= 2.2 || (text.trim_end().ends_with('?') && rise_st >= 0.6) {
            return "questioning".into();
        }
        if voiced_n >= 3 && spread_st <= 1.45 && crest_db <= 5.2 {
            return "dry, deadpan".into();
        }
        if words >= 3 && active_wps <= 1.6 {
            return "slow, measured".into();
        }
        if active_dbfs <= -22.5 {
            return "calm".into();
        }
        "casual".into()
    }

    /// Computes numeric vocal metrics for adaptive per-person baselines. Returns `None` on pure
    /// non-verbal vocal tags or utterances with fewer than 3 active 40 ms speech frames.
    pub fn measure_vocal_stats(audio: &[f32], text: &str) -> Option<VocalStats> {
        if is_only_vocal_tag(text) {
            return None;
        }
        let frame_len = 640usize;
        if audio.len() < frame_len * 3 {
            return None;
        }
        let frame_rms: Vec<f32> = audio
            .chunks_exact(frame_len)
            .map(|c| (c.iter().map(|&x| x * x).sum::<f32>() / c.len() as f32).sqrt())
            .collect();
        let max_rms = frame_rms.iter().copied().fold(0.0f32, f32::max);
        if max_rms < 0.003 {
            return None;
        }
        let active_floor = (max_rms * 0.15).max(0.003);
        let mut active_n = 0usize;
        let mut active_sq_sum = 0.0f64;
        let mut pitches_st = Vec::new();
        for (idx, chunk) in audio.chunks_exact(frame_len).enumerate() {
            let r = frame_rms[idx];
            if r < active_floor {
                continue;
            }
            active_n += 1;
            active_sq_sum += (r as f64) * (r as f64);
            if let Some(f0) = estimate_pitch_hz(chunk) {
                pitches_st.push(12.0 * (f0 / 100.0).log2());
            }
        }
        if active_n < 3 {
            return None;
        }
        let active_rms = (active_sq_sum / active_n as f64).sqrt();
        let active_dbfs = if active_rms > 1e-6 { 20.0 * active_rms.log10() } else { -120.0 };
        let words = text.split_whitespace().count();
        let active_dur = (active_n as f64 * 0.04).max(0.25);
        let active_wps = words as f64 / active_dur;
        let (mean_pitch_st, spread_st) = if pitches_st.len() >= 2 {
            let mean = pitches_st.iter().map(|&p| p as f64).sum::<f64>() / pitches_st.len() as f64;
            let mut sorted_p = pitches_st;
            sorted_p.sort_by(f32::total_cmp);
            let low = sorted_p[sorted_p.len() / 6];
            let high = sorted_p[(sorted_p.len() * 5) / 6];
            (Some((mean * 100.0).round() / 100.0), ((high - low) as f64 * 100.0).round() / 100.0)
        } else {
            (None, 0.0)
        };
        Some(VocalStats {
            active_dbfs: (active_dbfs * 100.0).round() / 100.0,
            mean_pitch_st,
            spread_st,
            active_wps: (active_wps * 100.0).round() / 100.0,
        })
    }

    /// The same with the mute generation of the moment the sound came in. Voices at the microphone
    /// are recognized at the same time.
    pub fn voice_end_guarded(&mut self, uid: u64, audio: Vec<f32>, service: Option<String>, generation: Option<u64>) -> JoinHandle<()> {
        self.voice_end_guarded_with_vad(uid, audio, service, generation, None)
    }

    /// Same as [`Self::voice_end_guarded`], passing the utterance's mean Silero VAD speech probability.
    pub fn voice_end_guarded_with_vad(
        &mut self,
        uid: u64,
        audio: Vec<f32>,
        service: Option<String>,
        generation: Option<u64>,
        vad_prob_avg: Option<f32>,
    ) -> JoinHandle<()> {
        self.stop_partials();
        self.finished_uid.fetch_max(uid, Ordering::SeqCst);
        let (jobs, bus, beam, reg) = (
            self.jobs.clone(),
            self.bus.clone(),
            self.final_beam,
            self.speaker_registry.clone(),
        );
        let gate = self.input_gate.clone();
        let mute_route = self.mute_route;
        let tagger_cfg = self.reaction_tagger.clone();
        let last_vocal = self.last_vocal_emit.clone();
        // Look now: by the time the text is ready someone else may be talking.
        let started = self.voice_started.take();
        let is_remote = service.is_some();
        let caller = service.as_deref().map(|s| remote_speaker(s, self.call_voices.as_deref(), started));
        tokio::spawn(async move {
            if !gate_permits(gate.as_ref(), generation) { return; }
            let audio_s = audio.len() as f64 / RATE;
            if audio_s < MIN_AUDIO_S {
                let mut payload = json!({"utterance_id": uid, "reason": "short"});
                if let Some(generation) = generation { payload["mute_generation"] = json!(generation); }
                if let Some(route) = mute_route { payload["mute_route"] = json!(route); }
                publish_guarded(&bus, gate.as_ref(), generation, Event::new(VOICE_DISCARD, payload));
                return;
            }
            let active_s = active_speech_s(&audio);
            let peak = audio.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
            let pcm_for_id = reg.as_ref().map(|_| audio.clone());
            let pcm_for_tag = tagger_cfg.as_ref().map(|_| audio.clone());
            let pcm_for_tone = audio.clone();
            let learner = reg.clone();
            let id_fut = async move {
                if let Some(caller) = caller {
                    return Some((caller, None));
                }
                if let (Some(r), Some(pcm)) = (reg, pcm_for_id) {
                    tokio::task::spawn_blocking(move || {
                        if mute_route == Some("local") {
                            r.identify_local_mic(&pcm)
                        } else {
                            r.identify_mic(&pcm)
                        }
                    })
                    .await
                    .ok()
                } else {
                    None
                }
            };
            let tag_fut = async move {
                if let (Some((tagger, min_score)), Some(pcm)) = (tagger_cfg, pcm_for_tag) {
                    tokio::task::spawn_blocking(move || tagger.lock().unwrap().score(&pcm).ok().map(|s| (s, min_score)))
                        .await
                        .ok()
                        .flatten()
                } else {
                    None
                }
            };
            let (asr_res, spk_res, tag_scores) = tokio::join!(Self::submit(&jobs, audio, beam), id_fut, tag_fut);
            if !gate_permits(gate.as_ref(), generation) { return; }
            let Ok((result, t)) = asr_res else { return };
            match result {
                Ok(mut tr) => {
                    let strict_hit = tag_scores.and_then(|(s, ms)| s.dominant_vocal(ms));
                    let hallucinated = is_whisper_hallucination_with_vad(
                        &tr.text,
                        tr.avg_token_prob,
                        tr.no_speech_prob,
                        audio_s,
                        active_s,
                        vad_prob_avg,
                        strict_hit.is_some(),
                    );
                    let vocal_hit = strict_hit.or_else(|| {
                        if tr.text.is_empty() || hallucinated {
                            tag_scores
                                .and_then(|(s, ms)| s.dominant_vocal((ms * 0.38).max(0.09)))
                                .or_else(|| {
                                    if hallucinated
                                        && (0.10..=0.35).contains(&active_s)
                                        && peak >= 0.04
                                        && vad_prob_avg.is_some_and(|p| p < 0.24)
                                        && tag_scores.is_some_and(|(s, _)| s.cough + s.throat_clear >= 0.03)
                                    {
                                        Some(("cough", "(coughs)", 0.26))
                                    } else {
                                        None
                                    }
                                })
                        } else {
                            None
                        }
                    });
                    let mut speaker_tag = spk_res.as_ref().map(|(tag, _)| tag.clone());
                    let vocal_kind = vocal_hit.map(|(k, _, _)| k);
                    if let Some((kind, vocal_tag, strength)) = vocal_hit {
                        let emit = {
                            let mut prev = last_vocal.lock().unwrap();
                            let fresh = prev.is_none_or(|(k, at)| k != kind || at.elapsed() >= Duration::from_secs_f32(2.5));
                            if fresh { *prev = Some((kind, std::time::Instant::now())); }
                            fresh
                        };
                        if emit {
                            crate::telemetry::inc(&format!("reactions.{kind}"), 1);
                            let mut rx_payload = json!({"kind": kind, "strength": round3(strength as f64), "speaker": speaker_tag});
                            if let Some(generation) = generation { rx_payload["mute_generation"] = json!(generation); }
                            if let Some(route) = mute_route { rx_payload["mute_route"] = json!(route); }
                            publish_guarded(&bus, gate.as_ref(), generation, Event::new(crate::events::REACTION, rx_payload));
                        }
                        if tr.text.is_empty() || hallucinated {
                            tr.text = vocal_tag.to_string();
                            crate::telemetry::inc("asr.vocal_rescued", 1);
                        } else if strength >= 0.38 && !tr.text.contains('(') {
                            tr.text = format!("{vocal_tag} {}", tr.text);
                        }
                    } else if hallucinated {
                        crate::telemetry::inc("asr.hallucination_discard", 1);
                        let mut payload = json!({"utterance_id": uid, "reason": "hallucination"});
                        if let Some(generation) = generation { payload["mute_generation"] = json!(generation); }
                        if let Some(route) = mute_route { payload["mute_route"] = json!(route); }
                        publish_guarded(&bus, gate.as_ref(), generation, Event::new(VOICE_DISCARD, payload));
                        return;
                    }
                    if tr.text.is_empty() {
                        let mut payload = json!({"utterance_id": uid, "reason": "empty"});
                        if let Some(generation) = generation { payload["mute_generation"] = json!(generation); }
                        if let Some(route) = mute_route { payload["mute_route"] = json!(route); }
                        publish_guarded(&bus, gate.as_ref(), generation, Event::new(VOICE_DISCARD, payload));
                        return;
                    }
                    // ECAPA voiceprints struggle on pure laughs/coughs; keep 1:1 local mic bursts attributed to owner.
                    if is_only_vocal_tag(&tr.text) {
                        if let (Some(r), Some(tag)) = (learner.as_ref(), speaker_tag.as_mut()) {
                            if tag.channel == "mic" && tag.role == "guest" && (!r.config().untrusted_mic || mute_route == Some("local")) {
                                *tag = crate::speaker_id::SpeakerTag::owner_mic(&r.config().owner_name, tag.similarity);
                            }
                        }
                    }
                    let vocal_tone = Self::analyze_vocal_tone(&pcm_for_tone, &tr.text, is_remote, vocal_kind);
                    let vocal_stats = Self::measure_vocal_stats(&pcm_for_tone, &tr.text);
                    let mut payload = json!({
                        "utterance_id": uid, "text": tr.text,
                        "no_speech_prob": round3(tr.no_speech_prob as f64),
                        "avg_token_prob": round3(tr.avg_token_prob as f64),
                        "audio_s": round3(audio_s),
                        "asr_s": round3(t.asr_s),
                        "wait_s": round3(t.wait_s),
                        "rtf": round3(t.asr_s / audio_s),
                        "beam": beam,
                        "vocal_tone": vocal_tone,
                    });
                    if let Some(vs) = vocal_stats {
                        payload["vocal_stats"] = json!(vs);
                    }
                    if let Some((_, heard)) = spk_res {
                        if let Some(tag) = speaker_tag { payload["speaker"] = json!(tag); }
                        let learned = heard.zip(learner).and_then(|(h, r)| r.learn(h, tr.avg_token_prob >= CLEAR_WORDS && !is_only_vocal_tag(&tr.text)));
                        if let Some(prof) = learned {
                            // The voiceprint itself stays out of the event log.
                            payload["auto_enrolled"] = json!({"id": prof.id, "samples": prof.samples});
                        }
                    } else if let Some(tag) = speaker_tag {
                        payload["speaker"] = json!(tag);
                    }
                    if let Some(generation) = generation { payload["mute_generation"] = json!(generation); }
                    if let Some(route) = mute_route { payload["mute_route"] = json!(route); }
                    publish_guarded(&bus, gate.as_ref(), generation, Event::new(FINAL_TEXT, payload));
                }
                Err(e) => publish_guarded(&bus, gate.as_ref(), generation, Event::new(ERROR, json!({"where": "asr.final", "message": e.to_string()}))),
            }
        })
    }

    /// Inspects a short VAD-discarded burst (such as a cough or sneeze) with CED-tiny instead of dropping it blind.
    pub fn inspect_discarded_burst(&mut self, uid: u64, audio: Vec<f32>, audio_s: f32, confident_frames: usize, service: Option<String>, generation: Option<u64>) {
        self.stop_partials();
        self.finished_uid.fetch_max(uid, Ordering::SeqCst);
        let mute_route = self.mute_route;
        let (Some((tagger, min_score)), bus, gate, last_vocal, reg, voices) = (
            self.reaction_tagger.clone(),
            self.bus.clone(),
            self.input_gate.clone(),
            self.last_vocal_emit.clone(),
            self.speaker_registry.clone(),
            self.call_voices.clone(),
        ) else {
            let mut payload = json!({"utterance_id": uid, "audio_s": round3(audio_s as f64), "confident_frames": confident_frames});
            if let Some(generation) = generation { payload["mute_generation"] = json!(generation); }
            if let Some(route) = mute_route { payload["mute_route"] = json!(route); }
            publish_guarded(&self.bus, self.input_gate.as_ref(), generation, Event::new(VOICE_DISCARD, payload));
            return;
        };
        let started = self.voice_started.take();
        tokio::spawn(async move {
            let hit = tokio::task::spawn_blocking(move || tagger.lock().unwrap().score(&audio).ok().and_then(|s| s.dominant_vocal(min_score)))
                .await
                .ok()
                .flatten();
            if !gate_permits(gate.as_ref(), generation) { return; }
            if let Some((kind, vocal_tag, strength)) = hit {
                let emit = {
                    let mut prev = last_vocal.lock().unwrap();
                    let fresh = prev.is_none_or(|(k, at)| k != kind || at.elapsed() >= Duration::from_secs_f32(2.5));
                    if fresh { *prev = Some((kind, std::time::Instant::now())); }
                    fresh
                };
                if emit {
                    let speaker = service
                        .as_deref()
                        .map(|s| remote_speaker(s, voices.as_deref(), started))
                        .or_else(|| reg.as_ref().filter(|r| !r.config().untrusted_mic || mute_route == Some("local")).map(|r| crate::speaker_id::SpeakerTag::owner_mic(&r.config().owner_name, None)));
                    crate::telemetry::inc(&format!("reactions.{kind}"), 1);
                    crate::telemetry::inc("asr.vad_burst_rescued", 1);
                    let mut rx_payload = json!({"kind": kind, "strength": round3(strength as f64), "speaker": speaker});
                    if let Some(generation) = generation { rx_payload["mute_generation"] = json!(generation); }
                    if let Some(route) = mute_route { rx_payload["mute_route"] = json!(route); }
                    publish_guarded(&bus, gate.as_ref(), generation, Event::new(crate::events::REACTION, rx_payload));
                    let mut fin = json!({
                        "utterance_id": uid, "text": vocal_tag, "audio_s": round3(audio_s as f64),
                        "avg_token_prob": round3(strength as f64), "no_speech_prob": 0.0,
                        "vocal_tone": Self::analyze_vocal_tone(&[], vocal_tag, service.is_some(), Some(kind)),
                        "rescued_from_vad_discard": true, "speaker": speaker,
                    });
                    if let Some(generation) = generation { fin["mute_generation"] = json!(generation); }
                    if let Some(route) = mute_route { fin["mute_route"] = json!(route); }
                    publish_guarded(&bus, gate.as_ref(), generation, Event::new(FINAL_TEXT, fin));
                    return;
                }
            }
            let mut payload = json!({"utterance_id": uid, "audio_s": round3(audio_s as f64), "confident_frames": confident_frames});
            if let Some(generation) = generation { payload["mute_generation"] = json!(generation); }
            if let Some(route) = mute_route { payload["mute_route"] = json!(route); }
            publish_guarded(&bus, gate.as_ref(), generation, Event::new(VOICE_DISCARD, payload));
        });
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

/// Estimates fundamental frequency (Hz) from a 40 ms 16 kHz frame via normalized autocorrelation.
fn estimate_pitch_hz(frame: &[f32]) -> Option<f32> {
    if frame.len() < 400 {
        return None;
    }
    let energy: f32 = frame.iter().map(|&x| x * x).sum();
    if energy < 1e-4 {
        return None;
    }
    let mut best_corr = 0.0f32;
    let mut best_lag = 0usize;
    for lag in 44..=188 {
        if lag >= frame.len() {
            break;
        }
        let n = frame.len() - lag;
        let (mut num, mut e1, mut e2) = (0.0f32, 0.0f32, 0.0f32);
        for i in 0..n {
            let a = frame[i];
            let b = frame[i + lag];
            num += a * b;
            e1 += a * a;
            e2 += b * b;
        }
        let denom = (e1 * e2).sqrt();
        if denom > 1e-6 {
            let c = num / denom;
            if c > best_corr {
                best_corr = c;
                best_lag = lag;
            }
        }
    }
    (best_corr >= 0.52 && best_lag > 0).then(|| RATE as f32 / best_lag as f32)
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
        assert_eq!(clean(" [BLANK_AUDIO] hello (laughs) there "), "hello (laughs) there");
        assert_eq!(clean("*cough* (music) *clears throat* hey"), "(coughs) (clears throat) hey");
        assert_eq!(clean("(laughing) [laughter]"), "(laughs)");
        assert!(is_only_vocal_tag("(laughs)"));
        assert!(is_only_vocal_tag("(clears throat) (coughs)"));
        assert!(!is_only_vocal_tag("(laughs) nice"));
    }

    #[test]
    fn whisper_noise_hallucinations_are_detected() {
        assert!(is_whisper_noise_hallucination("Thank you.", 0.75, 0.0, 1.2, true));
        assert!(is_whisper_noise_hallucination("Thank you.", 0.25, 0.0, 1.2, false));
        assert!(!is_whisper_noise_hallucination("Thank you.", 0.85, 0.0, 1.2, false));
        assert!(!is_whisper_noise_hallucination("Thank you for fixing the stage.", 0.25, 0.0, 2.0, true));
    }

    #[test]
    fn recorded_session_laugh_clip_scores_above_threshold() {
        let wav = std::path::Path::new("container-runs/20270101-140644/utt-038.wav");
        let model = ["models/ced-tiny-audio-tagging.onnx"].into_iter().find(|p| std::path::Path::new(p).exists());
        let (true, Some(model)) = (wav.exists(), model) else { return };
        let mut reader = hound::WavReader::open(wav).unwrap();
        let pcm: Vec<f32> = reader.samples::<i16>().map(|s| s.unwrap() as f32 / 32768.0).collect();
        let mut tagger = crate::reactions::Tagger::load(model).unwrap();
        let scores = tagger.score(&pcm).unwrap();
        assert!(scores.dominant_vocal(0.26).is_some(), "expected vocal hit on utt-038.wav, got {scores:?}");
    }

    #[test]
    fn recorded_mumble_cough_utt_012_is_not_thank_you() {
        let cough_wav = std::path::Path::new("container-runs/20270102-015806/utt-012.wav");
        let speech_wav = std::path::Path::new("container-runs/20270102-015806/utt-013.wav");
        if cough_wav.exists() {
            let mut reader = hound::WavReader::open(cough_wav).unwrap();
            let pcm: Vec<f32> = reader.samples::<i16>().map(|s| s.unwrap() as f32 / 32768.0).collect();
            let active_s = active_speech_s(&pcm);
            assert!(active_s < 0.36, "expected short cough burst, got {active_s}");
            assert!(is_whisper_hallucination_with_vad("Thank you.", 0.717, 0.0, 0.576, active_s, Some(0.145), false));
        }
        if speech_wav.exists() {
            let mut reader = hound::WavReader::open(speech_wav).unwrap();
            let pcm: Vec<f32> = reader.samples::<i16>().map(|s| s.unwrap() as f32 / 32768.0).collect();
            let active_s = active_speech_s(&pcm);
            assert!(!is_whisper_hallucination_with_vad("Good one.", 0.982, 0.0, 1.248, active_s, Some(0.539), false));
            let tone = Transcriber::analyze_vocal_tone(&pcm, "Good one.", true, None);
            assert_ne!(tone, "loud, energized", "normal Mumble speech should not hit the old fixed peak rule");
            assert!(!tone.is_empty());
        }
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

    #[test]
    fn measure_vocal_stats_skips_pure_tags_and_separates_loud_from_quiet() {
        let loud: Vec<f32> = (0..16000).map(|i| 0.35 * ((i as f32 * 0.08).sin())).collect();
        let quiet: Vec<f32> = (0..16000).map(|i| 0.03 * ((i as f32 * 0.08).sin())).collect();
        assert!(Transcriber::measure_vocal_stats(&loud, "(laughs)").is_none());
        let l = Transcriber::measure_vocal_stats(&loud, "we won that whole fight easy let us go right now").unwrap();
        let q = Transcriber::measure_vocal_stats(&quiet, "okay fine").unwrap();
        assert!(l.active_dbfs > q.active_dbfs + 15.0, "l={} q={}", l.active_dbfs, q.active_dbfs);
        assert!(l.active_wps > q.active_wps, "l={} q={}", l.active_wps, q.active_wps);
    }
}
