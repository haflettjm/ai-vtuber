//! One listening session: audio frames → VAD → Whisper, all reported on the bus.
//!
//! Also measures itself: VAD time per frame, audio backlog, and (via asr) Whisper speed.
//!
//! [`Session::run`] is one loop that takes a frame of sound at a time. It waits for four things at
//! once: a mute, the end of the session, a call that is connected, and the next frame. Everything
//! that takes long (Whisper, Smart Turn, writing files) runs elsewhere, so the loop keeps up.
//!
//! Every capture has a mute generation. A mute or unmute starts a new one, and whatever belongs to
//! an older generation is thrown away, so nothing said while muted can come out later.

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
    /// Loudness of the last frame (root mean square), 0 to 1.
    pub level: f32,
    /// How likely the last frame is speech, 0 to 1.
    pub prob: f32,
    /// Somebody is in the middle of an utterance.
    pub speaking: bool,
    pub muted: bool,
}

/// What a session is made of, and the handles others use to steer it while it runs.
pub struct Session {
    /// Everything that happens in the session is published here.
    pub bus: Bus,
    /// The newest numbers, overwritten with every frame.
    pub meter: Arc<Mutex<Meter>>,
    /// When set, mic audio is replaced with silence before anything processes or saves it. Only
    /// used without `mutes`.
    pub muted: Arc<AtomicBool>,
    /// A temporary remote source; None returns to the configured local input. An empty name
    /// means a call she is still on her way to: she hears nothing until it is filled in.
    pub remote_source: tokio::sync::watch::Sender<Option<String>>,
    /// A temporary remote speech sink; None uses the configured output. An empty name means
    /// a call she is still on her way to: she stays silent instead of using the speakers.
    pub remote_sink: Arc<Mutex<Option<String>>>,
    /// The service of the remote source: `mumble` or `discord`. Empty means `mumble`.
    pub remote_service: Mutex<Option<String>>,
    /// The saved mutes of every route. `None` in tools and tests, which use `muted`.
    pub mutes: Option<crate::mute::MuteStore>,
    /// Lent to the window, so a page can have a sentence written down.
    pub ear: crate::asr::Ear,
    /// Who is talking in the call, to put names to what is heard.
    pub call_voices: Arc<crate::call_voices::CallVoices>,
    speaker_registry: Mutex<Option<Arc<crate::speaker_id::SpeakerRegistry>>>,
    local_mic_device: Mutex<Option<String>>,
    smart_turn_path: Option<PathBuf>,
    reactions: Option<crate::reactions::ReactionConfig>,
}

impl Default for Session {
    fn default() -> Self {
        Self::new()
    }
}

/// One bounded worker owns the ONNX session; capture never waits on inference.
struct SmartTurnWorker {
    requests: std::sync::mpsc::SyncSender<(Vec<f32>, tokio::sync::oneshot::Sender<Result<f32, String>>)>,
}

impl SmartTurnWorker {
    /// Loads the model in its own thread. When that fails, the thread ends and every later request
    /// falls back on silence.
    fn start(path: PathBuf, bus: Bus) -> Self {
        let (requests, rx) = std::sync::mpsc::sync_channel::<(Vec<f32>, tokio::sync::oneshot::Sender<Result<f32, String>>)>(1);
        std::thread::spawn(move || {
            let mut model = match crate::smart_turn::SmartTurn::load(&path) {
                Ok(model) => { eprintln!("Smart Turn active: {}", path.display()); model }
                Err(error) => {
                    let message = format!("Smart Turn unavailable: {error:#}; using silence detection");
                    eprintln!("{message}");
                    bus.publish(Event::new(ERROR, json!({"where":"smart_turn", "message":message})));
                    return;
                }
            };
            while let Ok((audio, reply)) = rx.recv() {
                if reply.is_closed() { continue; }
                let result = model.predict(&audio).map_err(|e| format!("{e:#}"));
                let _ = reply.send(result);
            }
        });
        Self { requests }
    }

    /// Hands in the audio of a pause. `None` when the worker is busy or gone.
    fn submit(&self, audio: Vec<f32>) -> Option<tokio::sync::oneshot::Receiver<Result<f32, String>>> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.requests.try_send((audio, tx)).ok().map(|_| rx)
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
    /// A session with its own bus and nothing running yet.
    pub fn new() -> Self {
        let (remote_source, _) = tokio::sync::watch::channel(None);
        Self {
            bus: Bus::new(),
            meter: Arc::new(Mutex::new(Meter::default())),
            muted: Arc::new(AtomicBool::new(false)),
            remote_source,
            remote_sink: Arc::new(Mutex::new(None)),
            remote_service: Mutex::new(None),
            mutes: None,
            ear: Default::default(),
            call_voices: Default::default(),
            speaker_registry: Mutex::new(None),
            local_mic_device: Mutex::new(None),
            smart_turn_path: None,
            reactions: None,
        }
    }

    /// Uses the saved mutes, for this and every later start.
    pub fn with_mutes(mut self, store: crate::mute::MuteStore) -> Self {
        self.muted.store(store.get(crate::mute::MuteRoute::LocalInput), Ordering::Relaxed);
        self.mutes = Some(store);
        self
    }

    /// Enable local semantic endpoint detection using the supplied ONNX model.
    pub fn with_smart_turn(mut self, path: impl Into<PathBuf>) -> Self {
        self.smart_turn_path = Some(path.into());
        self
    }

    /// Listen for laughter and cheering next to the words.
    pub fn with_reactions(mut self, cfg: crate::reactions::ReactionConfig) -> Self {
        self.reactions = Some(cfg);
        self
    }

    /// Turns on telling voices apart. Call it before [`Self::run`].
    pub fn set_speaker_registry(&self, reg: Arc<crate::speaker_id::SpeakerRegistry>) {
        *self.speaker_registry.lock().unwrap() = Some(reg);
    }

    /// Saves the physical desktop mic device so it can stay independently captureable during calls.
    /// An empty string selects the system default PipeWire microphone.
    pub fn set_local_mic_device(&self, device: impl Into<String>) {
        *self.local_mic_device.lock().unwrap() = Some(device.into());
    }

    /// The physical desktop microphone's mute gate.
    pub fn local_input_gate(&self) -> Option<crate::mute::MuteGate> {
        self.mutes.as_ref()?.input_gate(crate::mute::MuteRoute::LocalInput)
    }

    /// The startup-pinned route's gate; changing another route cannot interrupt it.
    pub fn active_input_gate(&self) -> Option<crate::mute::MuteGate> {
        let store = self.mutes.as_ref()?;
        let route = if self.remote_source.borrow().is_some() {
            match self.remote_service.lock().unwrap().as_deref() {
                Some("discord") => crate::mute::MuteRoute::DiscordInput,
                _ => crate::mute::MuteRoute::MumbleInput,
            }
        } else { crate::mute::MuteRoute::LocalInput };
        store.input_gate(route)
    }

    /// Listens until `shutdown` is ready, the source ends or the call drops. Returns the
    /// conversation as it was at the end. The events go to `log_path`, and the sound files to a
    /// folder of the same name.
    ///
    /// The source is chosen at the start and never changes while it runs. Fails when the input
    /// cannot be opened or the log cannot be written.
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
        // Two readers of the bus: the log, and the state of the conversation. The second also keeps
        // the flag that says whether Nova is talking.
        let nova_speaking = Arc::new(AtomicBool::new(false));
        let nova_flag = nova_speaking.clone();
        let gate = self.active_input_gate();
        let state_gate = gate.clone();
        let state_local_gate = self.local_input_gate();
        let mut state_rx = bus.subscribe();
        let voices = self.speaker_registry.lock().unwrap().clone();
        let state_task = tokio::spawn(async move {
            let mut s = ConversationState::default();
            loop {
                match state_rx.recv().await {
                    Ok(e) => {
                        let is_local = e.data.get("mute_route").and_then(|v| v.as_str()) == Some("local");
                        let check_gate = if is_local { state_local_gate.as_ref().or(state_gate.as_ref()) } else { state_gate.as_ref() };
                        if let Some(gate) = check_gate {
                            if matches!(e.kind.as_str(), VOICE_START | VOICE_END | VOICE_DISCARD | crate::events::PARTIAL_TEXT | crate::events::FINAL_TEXT) {
                                let state = gate.snapshot();
                                let generation = e.data.get("mute_generation").and_then(|v| v.as_u64());
                                if generation != Some(state.generation)
                                    || (state.muted && e.kind != VOICE_DISCARD) { continue; }
                            }
                        }
                        match e.kind.as_str() {
                            SPEECH_START => nova_flag.store(true, Ordering::Relaxed),
                            SPEECH_END | TURN_CANCEL => nova_flag.store(false, Ordering::Relaxed),
                            _ => {}
                        }
                        if let Some(voices) = &voices { voices.nova_speaking(nova_flag.load(Ordering::Relaxed)); }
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

        // The parts that do the work: Whisper, the segmenter, laughter, and Smart Turn.
        let mut transcriber = Transcriber::new(engine, &cfg.asr, bus.clone());
        transcriber.lend(&self.ear);
        if let Some(reg) = self.speaker_registry.lock().unwrap().clone() {
            transcriber.set_speaker_registry(reg);
        }
        transcriber.set_call_voices(self.call_voices.clone());
        if let Some(gate) = &gate { transcriber.set_input_gate(gate.clone()); }
        let mut gate_rx = gate.as_ref().map(|g| g.subscribe());
        let mut seg = Segmenter::new(cfg.vad.clone(), vad).with_speaking_flag(nova_speaking.clone());
        let shared_tagger = self.reactions.as_ref().and_then(crate::reactions::Tagger::shared);
        let mut ears = if let (Some(rcfg), Some(tagger)) = (self.reactions.as_ref(), shared_tagger.clone()) {
            transcriber.set_reaction_tagger(tagger.clone(), rcfg.min_score);
            crate::reactions::Ears::start_with_tagger(rcfg, tagger, bus.clone())
        } else { None };
        let smart_worker = if let Some(path) = self.smart_turn_path.as_ref() {
            seg = seg.with_smart_turn();
            Some(SmartTurnWorker::start(path.clone(), bus.clone()))
        } else { None };
        let mut smart_pending: Option<(u64, Instant, tokio::sync::oneshot::Receiver<Result<f32, String>>)> = None;
        let utter = Arc::new(Mutex::new(Vec::<f32>::new()));
        // Pin the source for this entire session. Route changes require a fresh runtime.
        let mut route_rx = self.remote_source.subscribe();
        let remote_device = route_rx.borrow_and_update().clone();
        let remote = remote_device.is_some();
        let mut waiting_for_call = remote_device.as_deref() == Some("");
        let service = remote.then(|| self.remote_service.lock().unwrap().clone().unwrap_or_else(|| "mumble".into()));
        let mut initial = remote_device.map(|device| Source::Mic { device }).unwrap_or_else(|| source.clone());
        #[cfg(test)]
        if matches!(source, Source::TestProcess { .. }) { initial = source.clone(); }
        let initial_gate = gate.as_ref().map(|g| g.snapshot());
        let mut capture_generation = initial_gate.map(|s| s.generation);
        let replay_start = Instant::now();
        let (mut frames, mut child) = if waiting_for_call || initial_gate.is_some_and(|s| s.muted) {
            (None, None)
        } else {
            let (frames, child) = initial.start(cfg.audio.frame_samples)?;
            (Some(frames), Some(child))
        };
        let audio_dir = log_path.with_extension("");
        let recorder = cfg.audio.record_session.then(|| Recorder::start(audio_dir.join("session.wav")));
        let mut finals: Vec<tokio::task::JoinHandle<()>> = Vec::new();
        let uid_seq = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let mut uid = 0u64;
        let mut perf = Perf { window_start: events::now(), ..Default::default() };
        let silence_wait_s = cfg.vad.end_ms as f64 / 1000.0;
        let mut stats = UttStats::default();
        let mut was_muted = initial_gate.is_some_and(|s| s.muted);

        let aux_cancel = crate::harness::CancelToken::new();
        let aux_local_task = if remote {
            let local_gate = self.local_input_gate();
            let local_dev = self.local_mic_device.lock().unwrap().clone();
            if let (Some(local_gate), Some(local_dev)) = (local_gate, local_dev) {
                match crate::vad::SileroVad::new() {
                    Ok(local_vad) => {
                        let local_transcriber = transcriber.fork_for_local_mic(local_gate.clone());
                        let local_ears = self.reactions.as_ref().zip(shared_tagger.clone()).and_then(|(rcfg, tagger)| {
                            crate::reactions::Ears::start_with_tagger(rcfg, tagger, bus.clone()).map(|e| e.with_mute_route("local"))
                        });
                        Some(tokio::spawn(run_aux_local_mic(
                            cfg.clone(),
                            local_dev,
                            local_gate,
                            local_transcriber,
                            Box::new(local_vad),
                            local_ears,
                            nova_speaking.clone(),
                            uid_seq.clone(),
                            bus.clone(),
                            audio_dir.clone(),
                            aux_cancel.clone(),
                        )))
                    }
                    Err(e) => {
                        bus.publish(Event::new(ERROR, json!({"where":"local_mic", "message": format!("Auxiliary local mic VAD unavailable: {e:#}")})));
                        None
                    }
                }
            } else {
                None
            }
        } else {
            None
        };

        bus.publish(Event::new(SESSION_START, json!({
            "asr_model": cfg.asr.model_path, "asr_threads": cfg.asr.threads,
            "device": cfg.audio.device, "vad": format!("{:?}", cfg.vad),
        })));
        if let Some(state) = initial_gate {
            bus.publish(Event::new(MIC, json!({"muted":state.muted, "mute_generation":state.generation})));
            self.meter.lock().unwrap().muted = state.muted;
        }

        tokio::pin!(shutdown);
        loop {
            let frame: Frame = tokio::select! {
                biased;
                changed = async {
                    match gate_rx.as_mut() {
                        Some(rx) => rx.changed().await,
                        None => std::future::pending().await,
                    }
                } => {
                    if changed.is_err() { break; }
                    let state = *gate_rx.as_mut().unwrap().borrow_and_update();
                    // Even if a rapid mute/unmute collapses to the original value,
                    // close the old capture pipe and discard its entire backlog.
                    frames = None;
                    child = None;
                    for final_task in finals.drain(..) { final_task.abort(); }
                    if seg.speaking() && uid != 0 {
                        bus.publish(Event::new(VOICE_DISCARD, json!({
                            "utterance_id": uid, "reason": "input_mute_changed", "mute_generation": state.generation,
                        })));
                    }
                    transcriber.discard(uid);
                    seg.reset();
                    if let Some(ears) = &mut ears { ears.clear(); }
                    smart_pending = None;
                    utter.lock().unwrap().clear();
                    stats = UttStats::default();
                    capture_generation = Some(state.generation);
                    was_muted = state.muted;
                    bus.publish(Event::new(MIC, json!({"muted":state.muted, "mute_generation":state.generation})));
                    *self.meter.lock().unwrap() = Meter { muted: state.muted, ..Meter::default() };
                    if matches!(initial, Source::File { realtime: false, .. }) {
                        // A non-realtime decode can run arbitrarily far ahead of wall
                        // time. There is no safe seek point after an invalidation.
                        bus.publish(Event::new(ERROR, json!({"where":"audio.mute", "message":"Non-realtime file replay stopped after input mute changed"})));
                        break;
                    }
                    if !state.muted && !waiting_for_call {
                        // For file replay, continue at elapsed playback time instead of
                        // replaying audio that was already heard or muted.
                        let (new_frames, new_child) = initial.start_at(cfg.audio.frame_samples, replay_start.elapsed().as_secs_f64())?;
                        frames = Some(new_frames);
                        child = Some(new_child);
                    }
                    continue;
                },
                _ = &mut shutdown => break,
                changed = route_rx.changed(), if waiting_for_call => {
                    if changed.is_err() { break; }
                    let Some(device) = route_rx.borrow_and_update().clone().filter(|d| !d.is_empty()) else { continue };
                    #[cfg(test)]
                    let test_source = matches!(initial, Source::TestProcess { .. });
                    #[cfg(not(test))]
                    let test_source = false;
                    if !test_source { initial = Source::Mic { device }; }
                    waiting_for_call = false;
                    // A mute that is still on its way through gate_rx starts or stops the capture there.
                    if capture_generation.is_none_or(|n| gate.as_ref().is_some_and(|g| g.permits(n))) {
                        let (new_frames, new_child) = initial.start(cfg.audio.frame_samples)?;
                        frames = Some(new_frames);
                        child = Some(new_child);
                    }
                    continue;
                },
                f = async {
                    match frames.as_mut() {
                        Some(frames) => frames.recv().await,
                        None => std::future::pending().await,
                    }
                } => match f {
                    Some(f) => f,
                    None if remote => {
                        bus.publish(Event::new(TURN_CANCEL, json!({"reason":"remote_audio_disconnected"})));
                        // Never change output devices while old ASR or speech may be in flight.
                        break;
                    },
                    None if matches!(initial, Source::Mic { .. }) => {
                        frames = None;
                        child = None;
                        bus.publish(Event::new(ERROR, json!({"where":"audio.mic", "message":"Microphone stream ended; retrying capture"})));
                        tokio::select! {
                            _ = &mut shutdown => break,
                            _ = tokio::time::sleep(std::time::Duration::from_millis(500)) => {}
                        }
                        let muted_now = gate.as_ref().map(|g| g.snapshot().muted).unwrap_or_else(|| self.muted.load(Ordering::Relaxed));
                        if !muted_now && !waiting_for_call {
                            match initial.start(cfg.audio.frame_samples) {
                                Ok((new_frames, new_child)) => {
                                    frames = Some(new_frames);
                                    child = Some(new_child);
                                }
                                Err(e) => bus.publish(Event::new(ERROR, json!({"where":"audio.mic", "message": format!("Could not reopen mic: {e:#}")}))),
                            }
                        }
                        continue;
                    },
                    None => break,
                },
            };
            if let (Some(gate), Some(generation)) = (&gate, capture_generation) {
                if !gate.permits(generation) { continue; }
            }
            let backlog_ms = (events::now() - frame.read_at) * 1000.0;
            let mut frame = frame;
            let muted = gate.as_ref().map(|g| g.snapshot().muted).unwrap_or_else(|| self.muted.load(Ordering::Relaxed));
            if muted != was_muted {
                was_muted = muted;
                bus.publish(Event::new(MIC, json!({"muted": muted})));
                if muted {
                    // Close any sentence in progress with what was heard before muting.
                    match seg.flush() {
                        Some(Segment::End(audio)) => finals.push(end_utterance(&bus, &mut transcriber, uid, audio, 0.0, &stats, &audio_dir, service.as_deref(), capture_generation, None)),
                        Some(Segment::Discard { audio_s, confident_frames }) => {
                            let burst = std::mem::take(&mut *utter.lock().unwrap());
                            if transcriber.has_reaction_tagger() && burst.len() >= 2880 {
                                transcriber.inspect_discarded_burst(uid, burst, audio_s, confident_frames, service.clone(), capture_generation);
                            } else {
                                discard(&bus, &mut transcriber, uid, audio_s, confident_frames, capture_generation, None);
                            }
                        }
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
            if let Some(ears) = &mut ears {
                // Keep the rolling buffer warm while Nova speaks; stricter cutoffs prevent self-triggering on open speakers.
                if muted {
                    ears.clear();
                } else {
                    ears.push_with_speaking(&frame.samples, !remote && nova_speaking.load(Ordering::Relaxed), gate.clone().zip(capture_generation), |from| {
                        service.as_deref().map(|s| crate::asr::remote_speaker(s, Some(&self.call_voices), Some(from)))
                    });
                }
            }
            let level = rms(&frame.samples);
            let speaking_before = seg.speaking();
            if speaking_before {
                utter.lock().unwrap().extend_from_slice(&frame.samples);
            }
            let t0 = Instant::now();
            // The segmenter says when an utterance starts, pauses or ends. At a pause, Smart Turn
            // decides whether the sentence is finished. Without an answer in 750 ms, silence
            // decides.
            let mut out = seg.push(frame.samples);
            if let Some((id, started, rx)) = smart_pending.as_mut() {
                if !seg.pause_is_current(*id) {
                    smart_pending = None;
                } else {
                    let result = match rx.try_recv() {
                        Ok(result) => Some(result),
                        Err(tokio::sync::oneshot::error::TryRecvError::Closed) => Some(Err("Smart Turn worker stopped".into())),
                        Err(tokio::sync::oneshot::error::TryRecvError::Empty) if started.elapsed().as_millis() >= 750 => Some(Err("Smart Turn timed out".into())),
                        Err(tokio::sync::oneshot::error::TryRecvError::Empty) => None,
                    };
                    if let Some(result) = result {
                        let complete = match result {
                            Ok(probability) if probability.is_finite() => {
                                bus.publish(Event::new("smart_turn", json!({
                                    "utterance_id": uid, "probability": probability,
                                    "complete": probability > 0.5, "inference_ms": started.elapsed().as_millis(),
                                    "mute_generation": capture_generation,
                                })));
                                probability > 0.5
                            }
                            Ok(_) => { bus.publish(Event::new(ERROR, json!({"where":"smart_turn", "message":"Smart Turn returned a non-finite probability; using silence detection"}))); true }
                            Err(message) => { bus.publish(Event::new(ERROR, json!({"where":"smart_turn", "message":message}))); true }
                        };
                        let id = *id;
                        if let Some(ended) = seg.resolve_pause(id, complete) { out = Some(ended); }
                        smart_pending = None;
                    }
                }
            }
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
                    uid = uid_seq.fetch_add(1, Ordering::Relaxed) + 1;
                    stats = UttStats::default();
                    stats.add(seg.last_prob, level);
                    *utter.lock().unwrap() = seg.current_audio();
                    let mut payload = json!({"utterance_id": uid});
                    if let Some(generation) = capture_generation { payload["mute_generation"] = json!(generation); }
                    let event = Event::new(VOICE_START, payload);
                    match (&gate, capture_generation) {
                        (Some(gate), Some(generation)) => { gate.if_permitted(generation, || bus.publish(event)); }
                        (None, None) => bus.publish(event),
                        _ => {}
                    }
                    transcriber.voice_start_guarded(uid, utter.clone(), service.clone(), capture_generation);
                }
                Some(Segment::Pause { id, audio }) => {
                    if let Some(rx) = smart_worker.as_ref().and_then(|w| w.submit(audio)) {
                        smart_pending = Some((id, Instant::now(), rx));
                    } else {
                        bus.publish(Event::new(ERROR, json!({"where":"smart_turn", "message":"Smart Turn worker unavailable or busy; using silence detection"})));
                        match seg.resolve_pause(id, true) {
                            Some(Segment::End(audio)) => finals.push(end_utterance(&bus, &mut transcriber, uid, audio, silence_wait_s, &stats, &audio_dir, service.as_deref(), capture_generation, None)),
                            Some(Segment::Discard { audio_s, confident_frames }) => {
                                let burst = std::mem::take(&mut *utter.lock().unwrap());
                                if transcriber.has_reaction_tagger() && burst.len() >= 2880 {
                                    transcriber.inspect_discarded_burst(uid, burst, audio_s, confident_frames, service.clone(), capture_generation);
                                } else {
                                    discard(&bus, &mut transcriber, uid, audio_s, confident_frames, capture_generation, None);
                                }
                            }
                            _ => {}
                        }
                        utter.lock().unwrap().clear();
                    }
                }
                Some(Segment::End(audio)) => {
                    finals.push(end_utterance(&bus, &mut transcriber, uid, audio, silence_wait_s, &stats, &audio_dir, service.as_deref(), capture_generation, None));
                    utter.lock().unwrap().clear();
                }
                Some(Segment::Discard { audio_s, confident_frames }) => {
                    let burst = std::mem::take(&mut *utter.lock().unwrap());
                    if transcriber.has_reaction_tagger() && burst.len() >= 2880 {
                        transcriber.inspect_discarded_burst(uid, burst, audio_s, confident_frames, service.clone(), capture_generation);
                    } else {
                        discard(&bus, &mut transcriber, uid, audio_s, confident_frames, capture_generation, None);
                    }
                }
                None => {}
            }
            perf.flush(&bus, false);
            finals.retain(|f| !f.is_finished());
        }
        // The end: close the input first, then finish the sentence in progress and wait for
        // Whisper.
        aux_cancel.cancel();
        if let Some(h) = aux_local_task {
            let _ = h.await;
        }
        drop(frames);
        drop(child);
        if let Some(r) = recorder {
            r.finish();
        }
        match seg.flush() {
            Some(Segment::End(audio)) => finals.push(end_utterance(&bus, &mut transcriber, uid, audio, 0.0, &stats, &audio_dir, service.as_deref(), capture_generation, None)),
            Some(Segment::Discard { audio_s, confident_frames }) => discard(&bus, &mut transcriber, uid, audio_s, confident_frames, capture_generation, None),
            _ => {}
        }
        transcriber.stop_partials();
        for f in finals {
            let _ = f.await;
        }
        perf.flush(&bus, true);
        bus.publish(Event::new(SESSION_END, json!({"utterances": uid_seq.load(Ordering::Relaxed)})));
        log.await??;
        Ok(state_task.await?)
    }
}

/// Captures the physical desktop microphone in parallel while Nova is connected to a call.
/// Closes `pw-record` immediately whenever `local_input` (or `deafened`) is muted.
#[allow(clippy::too_many_arguments)]
async fn run_aux_local_mic(
    cfg: Config,
    device: String,
    gate: crate::mute::MuteGate,
    mut transcriber: Transcriber,
    vad: Box<dyn SpeechProb>,
    mut ears: Option<crate::reactions::Ears>,
    nova_speaking: Arc<AtomicBool>,
    uid_seq: Arc<std::sync::atomic::AtomicU64>,
    bus: Bus,
    audio_dir: PathBuf,
    cancel: crate::harness::CancelToken,
) {
    let source = Source::Mic { device: device.clone() };
    let label = if device.is_empty() { "default" } else { device.as_str() };
    let mut gate_rx = gate.subscribe();
    let initial = gate.snapshot();
    let mut generation = initial.generation;
    let mut seg = Segmenter::new(cfg.vad.clone(), vad).with_speaking_flag(nova_speaking.clone());
    let utter = Arc::new(Mutex::new(Vec::<f32>::new()));
    let mut stats = UttStats::default();
    let mut finals: Vec<tokio::task::JoinHandle<()>> = Vec::new();
    let mut local_uid = 0u64;
    let silence_wait_s = cfg.vad.end_ms as f64 / 1000.0;
    let (mut frames, mut child) = if initial.muted {
        (None, None)
    } else {
        match source.start(cfg.audio.frame_samples) {
            Ok((f, c)) => (Some(f), Some(c)),
            Err(e) => {
                bus.publish(Event::new(ERROR, json!({"where":"local_mic", "message": format!("Could not open local mic ({label}): {e:#}")})));
                (None, None)
            }
        }
    };
    bus.publish(Event::new(MIC, json!({"muted": initial.muted, "mute_generation": generation, "mute_route": "local"})));

    loop {
        let frame: Frame = tokio::select! {
            biased;
            _ = cancel.cancelled() => break,
            changed = gate_rx.changed() => {
                if changed.is_err() { break; }
                let state = *gate_rx.borrow_and_update();
                frames = None;
                child = None;
                for h in finals.drain(..) { h.abort(); }
                if seg.speaking() && local_uid != 0 {
                    bus.publish(Event::new(VOICE_DISCARD, json!({
                        "utterance_id": local_uid, "reason": "input_mute_changed",
                        "mute_generation": state.generation, "mute_route": "local",
                    })));
                }
                transcriber.discard(local_uid);
                seg.reset();
                if let Some(e) = &mut ears { e.clear(); }
                utter.lock().unwrap().clear();
                stats = UttStats::default();
                generation = state.generation;
                bus.publish(Event::new(MIC, json!({"muted": state.muted, "mute_generation": generation, "mute_route": "local"})));
                if !state.muted {
                    match source.start(cfg.audio.frame_samples) {
                        Ok((f, c)) => { frames = Some(f); child = Some(c); }
                        Err(e) => bus.publish(Event::new(ERROR, json!({"where":"local_mic", "message": format!("Could not reopen local mic ({label}): {e:#}")}))),
                    }
                }
                continue;
            }
            f = async {
                match frames.as_mut() {
                    Some(frames) => frames.recv().await,
                    None => std::future::pending().await,
                }
            } => match f {
                Some(f) => f,
                None => {
                    frames = None;
                    child = None;
                    continue;
                }
            },
        };
        if !gate.permits(generation) { continue; }
        if let Some(e) = &mut ears {
            e.push_with_speaking(&frame.samples, nova_speaking.load(Ordering::Relaxed), Some((gate.clone(), generation)), |_| None);
        }
        let level = rms(&frame.samples);
        if seg.speaking() {
            utter.lock().unwrap().extend_from_slice(&frame.samples);
        }
        let out = seg.push(frame.samples);
        if seg.speaking() || matches!(out, Some(Segment::End(_) | Segment::Discard { .. })) {
            stats.add(seg.last_prob, level);
        }
        match out {
            Some(Segment::Start) => {
                local_uid = uid_seq.fetch_add(1, Ordering::Relaxed) + 1;
                stats = UttStats::default();
                stats.add(seg.last_prob, level);
                *utter.lock().unwrap() = seg.current_audio();
                let event = Event::new(VOICE_START, json!({
                    "utterance_id": local_uid, "mute_generation": generation, "mute_route": "local",
                }));
                gate.if_permitted(generation, || bus.publish(event));
                transcriber.voice_start_guarded(local_uid, utter.clone(), None, Some(generation));
            }
            Some(Segment::Pause { id, .. }) => {
                match seg.resolve_pause(id, true) {
                    Some(Segment::End(audio)) => finals.push(end_utterance(&bus, &mut transcriber, local_uid, audio, silence_wait_s, &stats, &audio_dir, None, Some(generation), Some("local"))),
                    Some(Segment::Discard { audio_s, confident_frames }) => {
                        let burst = std::mem::take(&mut *utter.lock().unwrap());
                        if transcriber.has_reaction_tagger() && burst.len() >= 2880 {
                            transcriber.inspect_discarded_burst(local_uid, burst, audio_s, confident_frames, None, Some(generation));
                        } else {
                            discard(&bus, &mut transcriber, local_uid, audio_s, confident_frames, Some(generation), Some("local"));
                        }
                    }
                    _ => {}
                }
                utter.lock().unwrap().clear();
            }
            Some(Segment::End(audio)) => {
                finals.push(end_utterance(&bus, &mut transcriber, local_uid, audio, silence_wait_s, &stats, &audio_dir, None, Some(generation), Some("local")));
                utter.lock().unwrap().clear();
            }
            Some(Segment::Discard { audio_s, confident_frames }) => {
                let burst = std::mem::take(&mut *utter.lock().unwrap());
                if transcriber.has_reaction_tagger() && burst.len() >= 2880 {
                    transcriber.inspect_discarded_burst(local_uid, burst, audio_s, confident_frames, None, Some(generation));
                } else {
                    discard(&bus, &mut transcriber, local_uid, audio_s, confident_frames, Some(generation), Some("local"));
                }
            }
            None => {}
        }
        finals.retain(|f| !f.is_finished());
    }
    drop(frames);
    drop(child);
    transcriber.stop_partials();
    for h in finals { h.abort(); }
}

/// A clip that started like speech but was noise: logged, never transcribed.
fn discard(bus: &Bus, t: &mut Transcriber, uid: u64, audio_s: f32, confident_frames: usize, generation: Option<u64>, mute_route: Option<&str>) {
    t.discard(uid);
    let mut payload = json!({
        "utterance_id": uid, "audio_s": round3(audio_s as f64), "confident_frames": confident_frames,
    });
    if let Some(generation) = generation { payload["mute_generation"] = json!(generation); }
    if let Some(route) = mute_route { payload["mute_route"] = json!(route); }
    bus.publish(Event::new(VOICE_DISCARD, payload));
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

/// Reports the end of an utterance, saves its sound and starts the final transcription. The result
/// is the running transcription. `silence_wait_s` is how long it was quiet before the cut.
fn end_utterance(
    bus: &Bus,
    t: &mut Transcriber,
    uid: u64,
    audio: Vec<f32>,
    silence_wait_s: f64,
    stats: &UttStats,
    audio_dir: &Path,
    service: Option<&str>,
    generation: Option<u64>,
    mute_route: Option<&str>,
) -> tokio::task::JoinHandle<()> {
    let file = audio_dir.join(format!("utt-{uid:03}.wav"));
    let mut payload = json!({
        "utterance_id": uid,
        "duration_s": round3(audio.len() as f64 / 16_000.0),
        "silence_wait_s": silence_wait_s,
        "prob_avg": round3((stats.prob_sum / stats.n.max(1) as f32) as f64),
        "prob_min": round3(stats.prob_min as f64),
        "level_max": round3(stats.level_max as f64),
        "audio_file": file.display().to_string(),
    });
    if let Some(generation) = generation { payload["mute_generation"] = json!(generation); }
    if let Some(route) = mute_route { payload["mute_route"] = json!(route); }
    bus.publish(Event::new(VOICE_END, payload));
    let copy = audio.clone();
    let err_bus = bus.clone();
    tokio::task::spawn_blocking(move || {
        if let Err(e) = write_wav(&file, &copy) {
            err_bus.publish(Event::new(ERROR, json!({"where": "session.wav", "message": e.to_string()})));
        }
    });
    let prob_avg = stats.prob_sum / stats.n.max(1) as f32;
    t.voice_end_guarded_with_vad(uid, audio, service.map(str::to_owned), generation, Some(prob_avg))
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

/// Loudness of a piece of sound.
fn rms(s: &[f32]) -> f32 {
    (s.iter().map(|x| x * x).sum::<f32>() / s.len().max(1) as f32).sqrt()
}

/// Records the whole session to one WAV on a background thread (for replay and tuning).
struct Recorder {
    tx: std::sync::mpsc::Sender<Vec<f32>>,
    handle: std::thread::JoinHandle<()>,
}

impl Recorder {
    /// Starts the thread. A file that cannot be made ends it quietly: the session goes on without.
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

    /// Hands over sound without waiting for the disk.
    fn push(&self, samples: &[f32]) {
        let _ = self.tx.send(samples.to_vec());
    }

    /// Writes what is left and closes the file.
    fn finish(self) {
        drop(self.tx);
        let _ = self.handle.join();
    }
}

#[cfg(test)]
mod mute_tests {
    use super::*;
    use crate::asr::Transcript;
    use crate::mute::{MuteRoute, MuteStore};
    use std::time::Duration;

    struct FakeAsr;
    impl Engine for FakeAsr {
        fn transcribe(&mut self, _: &[f32], _: i32) -> anyhow::Result<Transcript> {
            Ok(Transcript::text("stale captured speech"))
        }
    }

    struct BlockingVad {
        started: Option<std::sync::mpsc::Sender<()>>,
        resume: std::sync::mpsc::Receiver<()>,
    }
    impl SpeechProb for BlockingVad {
        fn prob(&mut self, frame: &[f32]) -> f32 {
            if let Some(started) = self.started.take() {
                started.send(()).unwrap();
                self.resume.recv().unwrap();
            }
            if frame[0] > 0.5 { 1.0 } else { 0.0 }
        }
    }

    async fn exercise_capture_restart(service: Option<&str>, route: MuteRoute) {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("capture.py");
        let counter = dir.path().join("starts");
        std::fs::write(&script, r#"import pathlib, sys, time
p=pathlib.Path(sys.argv[1]); n=int(p.read_text())+1 if p.exists() else 1; p.write_text(str(n))
frame=(b'\xff\x7f' if n==1 else b'\x00\x00')*512
try:
    for _ in range(600): sys.stdout.buffer.write(frame)
    sys.stdout.buffer.flush()
    time.sleep(2)
except BrokenPipeError: pass
"#).unwrap();
        let store = MuteStore::open(dir.path().join("mutes.json")).unwrap();
        let session = Session::new().with_mutes(store.clone());
        if let Some(service) = service {
            session.remote_source.send_replace(Some("test-source".into()));
            *session.remote_service.lock().unwrap() = Some(service.into());
        }
        let source = Source::TestProcess { script, counter: counter.clone() };
        let mut cfg = Config::default();
        cfg.audio.record_session = false;
        cfg.vad.start_frames = 1;
        cfg.vad.end_ms = 32;
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (resume_tx, resume_rx) = std::sync::mpsc::channel();
        let vad = BlockingVad { started: Some(started_tx), resume: resume_rx };
        let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);
        let log = dir.path().join("session.jsonl");
        let toggler = std::thread::spawn(move || {
            started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            std::thread::sleep(Duration::from_millis(150));
            store.set(route, true).unwrap();
            store.set(route, false).unwrap();
            resume_tx.send(()).unwrap();
        });
        let task = tokio::spawn(async move {
            session.run(&cfg, source, log, FakeAsr, Box::new(vad), async move {
                let _ = shutdown_rx.changed().await;
            }).await
        });
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if std::fs::read_to_string(&counter).ok().as_deref() == Some("2") { break; }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }).await.expect("capture was not restarted after rapid mute/unmute");
        tokio::time::sleep(Duration::from_millis(150)).await;
        shutdown_tx.send_replace(true);
        let state = tokio::time::timeout(Duration::from_secs(5), task).await.unwrap().unwrap().unwrap();
        toggler.join().unwrap();
        assert!(state.finals.is_empty(), "backlogged speech escaped after unmute: {:?}", state.finals);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn rapid_mute_unmute_restarts_capture_and_discards_backlog() {
        exercise_capture_restart(None, MuteRoute::LocalInput).await;
        exercise_capture_restart(Some("mumble"), MuteRoute::MumbleInput).await;
        exercise_capture_restart(Some("discord"), MuteRoute::DiscordInput).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn waiting_for_a_call_opens_no_input_until_it_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("capture.py");
        let counter = dir.path().join("started");
        std::fs::write(&script, "import pathlib, sys, time\npathlib.Path(sys.argv[1]).write_text('yes')\ntime.sleep(2)\n").unwrap();
        let store = MuteStore::open(dir.path().join("mutes.json")).unwrap();
        store.set(MuteRoute::Deafened, true).unwrap();
        let session = Arc::new(Session::new().with_mutes(store.clone()));
        session.remote_source.send_replace(Some(String::new()));
        *session.remote_service.lock().unwrap() = Some("mumble".into());
        let mut cfg = Config::default();
        cfg.audio.record_session = false;
        let (stop, mut stopped) = tokio::sync::watch::channel(false);
        let (running, source, log) = (session.clone(), Source::TestProcess { script, counter: counter.clone() }, dir.path().join("s.jsonl"));
        let task = tokio::spawn(async move {
            running.run(&cfg, source, log, FakeAsr, Box::new(|_: &[f32]| 0.0), async move { let _ = stopped.changed().await; }).await
        });
        let pause = || tokio::time::sleep(Duration::from_millis(200));
        pause().await;
        store.set(MuteRoute::Deafened, false).unwrap();
        pause().await;
        assert!(!counter.exists(), "unmuting while waiting must not open an input");
        store.set(MuteRoute::Deafened, true).unwrap();
        pause().await;
        session.remote_source.send_replace(Some("call".into()));
        pause().await;
        assert!(!counter.exists(), "the saved mute holds when the call arrives");
        store.set(MuteRoute::Deafened, false).unwrap();
        for _ in 0..100 {
            if counter.exists() { break; }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(counter.exists());
        stop.send_replace(true);
        tokio::time::timeout(Duration::from_secs(5), task).await.unwrap().unwrap().unwrap();
    }

    #[test]
    fn default_empty_local_mic_device_is_kept_for_aux_call_capture() {
        let session = Session::new();
        session.set_local_mic_device("");
        assert_eq!(session.local_mic_device.lock().unwrap().as_deref(), Some(""));
    }

    #[test]
    fn active_gate_follows_only_the_pinned_service() {
        let dir = tempfile::tempdir().unwrap();
        let store = MuteStore::open(dir.path().join("mutes.json")).unwrap();
        let session = Session::new().with_mutes(store.clone());
        let local = session.active_input_gate().unwrap();
        session.remote_source.send_replace(Some("mumble-source".into()));
        *session.remote_service.lock().unwrap() = Some("mumble".into());
        let remote = session.active_input_gate().unwrap();
        store.set(MuteRoute::MumbleInput, true).unwrap();
        assert!(!local.snapshot().muted);
        assert!(remote.snapshot().muted);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn nonrealtime_file_stops_instead_of_replaying_old_audio_after_mute() {
        if std::process::Command::new("ffmpeg").arg("-version").output().is_err() { return; }
        let dir = tempfile::tempdir().unwrap();
        let wav_path = dir.path().join("input.wav");
        let spec = hound::WavSpec { channels: 1, sample_rate: 16_000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut wav = hound::WavWriter::create(&wav_path, spec).unwrap();
        for _ in 0..(16_000 * 5) { wav.write_sample(30_000i16).unwrap(); }
        wav.finalize().unwrap();
        let store = MuteStore::open(dir.path().join("mutes.json")).unwrap();
        let session = Session::new().with_mutes(store.clone());
        let source = Source::File { path: wav_path.to_string_lossy().into(), realtime: false };
        let mut cfg = Config::default();
        cfg.audio.record_session = false;
        cfg.vad.start_frames = 1;
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (resume_tx, resume_rx) = std::sync::mpsc::channel();
        let toggler = std::thread::spawn(move || {
            started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            store.set(MuteRoute::LocalInput, true).unwrap();
            store.set(MuteRoute::LocalInput, false).unwrap();
            resume_tx.send(()).unwrap();
        });
        let log = dir.path().join("nonrealtime.jsonl");
        let task_log = log.clone();
        let task = tokio::spawn(async move {
            session.run(&cfg, source, task_log, FakeAsr,
                Box::new(BlockingVad { started: Some(started_tx), resume: resume_rx }),
                std::future::pending()).await
        });
        let state = tokio::time::timeout(Duration::from_secs(8), task).await.unwrap().unwrap().unwrap();
        toggler.join().unwrap();
        assert!(state.finals.is_empty());
        assert!(crate::eventlog::read(&log).unwrap().iter().any(|e| e.kind == ERROR && e.data["where"] == "audio.mute"));
    }
}
