//! One listening session: audio frames → VAD → Whisper, all reported on the bus.
//!
//! Also measures itself: VAD time per frame, audio backlog, and (via asr) Whisper speed.

use crate::asr::{round3, Engine, Transcriber};
use crate::audio::{Frame, Source};
use crate::config::Config;
use crate::eventlog;
use crate::events::{self, Bus, Event, ERROR, MIC, PERF, SESSION_END, SESSION_START, SPEECH_END, SPEECH_START, TURN_CANCEL, VOICE_DISCARD, VOICE_END, VOICE_START};
use crate::state::ConversationState;
use crate::vad::{Segment, Segmenter, SpeechProb};
use anyhow::Result;
use serde::Serialize;
use serde_json::json;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Live numbers for the window (not logged; sent ~10×/s).
#[derive(Debug, Default, Clone, Serialize)]
pub struct Meter {
    pub level: f32,
    pub prob: f32,
    pub speaking: bool,
    pub muted: bool,
}

pub struct Session {
    pub bus: Bus,
    pub meter: Arc<Mutex<Meter>>,
    /// When set, mic audio is replaced with silence before anything processes or saves it.
    pub muted: Arc<AtomicBool>,
    speaker_registry: Mutex<Option<Arc<crate::speaker_id::SpeakerRegistry>>>,
}

impl Default for Session {
    fn default() -> Self {
        Self::new()
    }
}

/// Running VAD/backlog stats, published as a PERF event once per second.
#[derive(Default)]
struct Perf {
    frames: u32,
    vad_us_sum: f64,
    vad_us_max: f64,
    backlog_ms_max: f64,
    window_start: f64,
}

impl Perf {
    fn add(&mut self, vad_us: f64, backlog_ms: f64) {
        self.frames += 1;
        self.vad_us_sum += vad_us;
        self.vad_us_max = self.vad_us_max.max(vad_us);
        self.backlog_ms_max = self.backlog_ms_max.max(backlog_ms);
    }

    fn flush(&mut self, bus: &Bus, force: bool) {
        let now = events::now();
        if self.frames == 0 || (!force && now - self.window_start < 1.0) {
            return;
        }
        bus.publish(Event::new(PERF, json!({
            "frames": self.frames,
            "vad_us_avg": round3(self.vad_us_sum / self.frames as f64),
            "vad_us_max": round3(self.vad_us_max),
            "backlog_ms_max": round3(self.backlog_ms_max),
        })));
        *self = Perf { window_start: now, ..Default::default() };
    }
}

impl Session {
    pub fn new() -> Self {
        Self {
            bus: Bus::new(),
            meter: Arc::new(Mutex::new(Meter::default())),
            muted: Arc::new(AtomicBool::new(false)),
            speaker_registry: Mutex::new(None),
        }
    }

    pub fn set_speaker_registry(&self, reg: Arc<crate::speaker_id::SpeakerRegistry>) {
        *self.speaker_registry.lock().unwrap() = Some(reg);
    }

    pub async fn run(
        &self,
        cfg: &Config,
        source: Source,
        log_path: PathBuf,
        engine: impl Engine,
        vad: Box<dyn SpeechProb>,
        shutdown: impl Future<Output = ()>,
    ) -> Result<ConversationState> {
        anyhow::ensure!(cfg.audio.frame_samples == 512, "audio.frame_samples must be 512 for Silero VAD, got {}", cfg.audio.frame_samples);
        let bus = self.bus.clone();
        let log = tokio::spawn({
            let (rx, path) = (bus.subscribe(), log_path.clone());
            async move { eventlog::run(&path, rx).await }
        });
        let nova_speaking = Arc::new(AtomicBool::new(false));
        let nova_flag = nova_speaking.clone();
        let mut state_rx = bus.subscribe();
        let state_task = tokio::spawn(async move {
            let mut s = ConversationState::default();
            loop {
                match state_rx.recv().await {
                    Ok(e) => {
                        match e.kind.as_str() {
                            SPEECH_START => nova_flag.store(true, Ordering::Relaxed),
                            SPEECH_END | TURN_CANCEL => nova_flag.store(false, Ordering::Relaxed),
                            _ => {}
                        }
                        s.apply(&e);
                        if e.kind == SESSION_END {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        nova_flag.store(false, Ordering::Relaxed);
                    }
                    Err(_) => break,
                }
            }
            s
        });

        let mut transcriber = Transcriber::new(engine, &cfg.asr, bus.clone());
        if let Some(reg) = self.speaker_registry.lock().unwrap().clone() {
            transcriber.set_speaker_registry(reg);
        }
        let mut seg = Segmenter::new(cfg.vad.clone(), vad).with_speaking_flag(nova_speaking);
        let utter = Arc::new(Mutex::new(Vec::<f32>::new()));
        let (mut frames, _child) = source.start(cfg.audio.frame_samples)?;
        let audio_dir = log_path.with_extension("");
        let recorder = cfg.audio.record_session.then(|| Recorder::start(audio_dir.join("session.wav")));
        let mut finals = Vec::new();
        let mut uid = 0u64;
        let mut perf = Perf { window_start: events::now(), ..Default::default() };
        let silence_wait_s = cfg.vad.end_ms as f64 / 1000.0;
        let mut stats = UttStats::default();
        let mut was_muted = false;

        bus.publish(Event::new(SESSION_START, json!({
            "asr_model": cfg.asr.model_path, "asr_threads": cfg.asr.threads,
            "device": cfg.audio.device, "vad": format!("{:?}", cfg.vad),
        })));

        tokio::pin!(shutdown);
        loop {
            let frame: Frame = tokio::select! {
                f = frames.recv() => match f { Some(f) => f, None => break },
                _ = &mut shutdown => break,
            };
            let backlog_ms = (events::now() - frame.read_at) * 1000.0;
            let mut frame = frame;
            let muted = self.muted.load(Ordering::Relaxed);
            if muted != was_muted {
                was_muted = muted;
                bus.publish(Event::new(MIC, json!({"muted": muted})));
                if muted {
                    // Close any sentence in progress with what was heard before muting.
                    match seg.flush() {
                        Some(Segment::End(audio)) => finals.push(end_utterance(&bus, &mut transcriber, uid, audio, 0.0, &stats, &audio_dir)),
                        Some(Segment::Discard { audio_s, confident_frames }) => discard(&bus, &mut transcriber, uid, audio_s, confident_frames),
                        _ => {}
                    }
                    seg.reset();
                    utter.lock().unwrap().clear();
                }
            }
            if muted {
                frame.samples.fill(0.0);
            }
            if let Some(r) = &recorder {
                r.push(&frame.samples);
            }
            let level = rms(&frame.samples);
            let speaking_before = seg.speaking();
            if speaking_before {
                utter.lock().unwrap().extend_from_slice(&frame.samples);
            }
            let t0 = Instant::now();
            let out = seg.push(frame.samples);
            perf.add(t0.elapsed().as_secs_f64() * 1e6, backlog_ms);
            {
                let mut m = self.meter.lock().unwrap();
                *m = Meter { level, prob: seg.last_prob, speaking: seg.speaking(), muted };
            }
            if seg.speaking() || matches!(out, Some(Segment::End(_) | Segment::Discard { .. })) {
                stats.add(seg.last_prob, level);
            }
            match out {
                Some(Segment::Start) => {
                    uid += 1;
                    stats = UttStats::default();
                    stats.add(seg.last_prob, level);
                    *utter.lock().unwrap() = seg.current_audio();
                    bus.publish(Event::new(VOICE_START, json!({"utterance_id": uid})));
                    transcriber.voice_start(uid, utter.clone());
                }
                Some(Segment::End(audio)) => {
                    finals.push(end_utterance(&bus, &mut transcriber, uid, audio, silence_wait_s, &stats, &audio_dir));
                    utter.lock().unwrap().clear();
                }
                Some(Segment::Discard { audio_s, confident_frames }) => {
                    discard(&bus, &mut transcriber, uid, audio_s, confident_frames);
                    utter.lock().unwrap().clear();
                }
                None => {}
            }
            perf.flush(&bus, false);
            finals.retain(|f| !f.is_finished());
        }
        drop(frames);
        if let Some(r) = recorder {
            r.finish();
        }
        match seg.flush() {
            Some(Segment::End(audio)) => finals.push(end_utterance(&bus, &mut transcriber, uid, audio, 0.0, &stats, &audio_dir)),
            Some(Segment::Discard { audio_s, confident_frames }) => discard(&bus, &mut transcriber, uid, audio_s, confident_frames),
            _ => {}
        }
        transcriber.stop_partials();
        for f in finals {
            let _ = f.await;
        }
        perf.flush(&bus, true);
        bus.publish(Event::new(SESSION_END, json!({"utterances": uid})));
        log.await??;
        Ok(state_task.await?)
    }
}

/// A clip that started like speech but was noise: logged, never transcribed.
fn discard(bus: &Bus, t: &mut Transcriber, uid: u64, audio_s: f32, confident_frames: usize) {
    t.discard(uid);
    bus.publish(Event::new(VOICE_DISCARD, json!({
        "utterance_id": uid, "audio_s": round3(audio_s as f64), "confident_frames": confident_frames,
    })));
}

/// Speech probability and loudness over one utterance, to diagnose cut-offs.
struct UttStats {
    n: u32,
    prob_sum: f32,
    prob_min: f32,
    level_max: f32,
}

impl Default for UttStats {
    fn default() -> Self {
        Self { n: 0, prob_sum: 0.0, prob_min: 1.0, level_max: 0.0 }
    }
}

impl UttStats {
    fn add(&mut self, prob: f32, level: f32) {
        self.n += 1;
        self.prob_sum += prob;
        self.prob_min = self.prob_min.min(prob);
        self.level_max = self.level_max.max(level);
    }
}

fn end_utterance(
    bus: &Bus,
    t: &mut Transcriber,
    uid: u64,
    audio: Vec<f32>,
    silence_wait_s: f64,
    stats: &UttStats,
    audio_dir: &Path,
) -> tokio::task::JoinHandle<()> {
    let file = audio_dir.join(format!("utt-{uid:03}.wav"));
    bus.publish(Event::new(VOICE_END, json!({
        "utterance_id": uid,
        "duration_s": round3(audio.len() as f64 / 16_000.0),
        "silence_wait_s": silence_wait_s,
        "prob_avg": round3((stats.prob_sum / stats.n.max(1) as f32) as f64),
        "prob_min": round3(stats.prob_min as f64),
        "level_max": round3(stats.level_max as f64),
        "audio_file": file.display().to_string(),
    })));
    let copy = audio.clone();
    let err_bus = bus.clone();
    tokio::task::spawn_blocking(move || {
        if let Err(e) = write_wav(&file, &copy) {
            err_bus.publish(Event::new(ERROR, json!({"where": "session.wav", "message": e.to_string()})));
        }
    });
    t.voice_end(uid, audio)
}

/// Saves an utterance as 16 kHz mono 16-bit WAV (for replay, debugging and eval sets).
pub fn write_wav(path: &Path, audio: &[f32]) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let spec = hound::WavSpec { channels: 1, sample_rate: 16_000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
    let mut w = hound::WavWriter::create(path, spec)?;
    for &x in audio {
        w.write_sample((x.clamp(-1.0, 1.0) * 32767.0) as i16)?;
    }
    w.finalize()?;
    Ok(())
}

fn rms(s: &[f32]) -> f32 {
    (s.iter().map(|x| x * x).sum::<f32>() / s.len().max(1) as f32).sqrt()
}

/// Records the whole session to one WAV on a background thread (for replay and tuning).
struct Recorder {
    tx: std::sync::mpsc::Sender<Vec<f32>>,
    handle: std::thread::JoinHandle<()>,
}

impl Recorder {
    fn start(path: PathBuf) -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<Vec<f32>>();
        let handle = std::thread::spawn(move || {
            let _ = std::fs::create_dir_all(path.parent().unwrap_or(Path::new(".")));
            let spec = hound::WavSpec { channels: 1, sample_rate: 16_000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
            let Ok(mut w) = hound::WavWriter::create(&path, spec) else { return };
            for chunk in rx {
                for x in chunk {
                    let _ = w.write_sample((x.clamp(-1.0, 1.0) * 32767.0) as i16);
                }
            }
            let _ = w.finalize();
        });
        Self { tx, handle }
    }

    fn push(&self, samples: &[f32]) {
        let _ = self.tx.send(samples.to_vec());
    }

    fn finish(self) {
        drop(self.tx);
        let _ = self.handle.join();
    }
}
