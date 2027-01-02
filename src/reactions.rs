//! Hears laughter and cheering in the live audio with CED-tiny, a small AudioSet tagger
//! (<https://huggingface.co/mispeech/ced-tiny>, Apache-2.0). Sighs are scored too, but not
//! reported. It runs on its own thread behind a short queue, so speech to text never waits for it.
//! It listens to the whole input, not to utterances: laughter often has no words and never becomes
//! one.
use crate::events::{Bus, Event, REACTION};
use crate::mute::MuteGate;
use crate::speaker_id::SpeakerTag;
use anyhow::{Context, Result};
use ort::{session::{builder::GraphOptimizationLevel, Session}, value::Tensor};
use serde::Deserialize;
use serde_json::json;
use std::path::Path;
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const RATE: usize = 16_000;
/// Long clips are judged piece by piece, so a laugh after a long sentence still stands out.
const WINDOW: usize = RATE * 2;
/// Live windows overlap every 0.5 s so short coughs and laughs are caught promptly.
const HOP: usize = RATE / 2;
/// 250 ms sub-chunk width for burst loudness detection.
const BURST_CHUNK: usize = RATE / 4;
/// Below this loudness nobody is making a sound.
const QUIET: f32 = 0.0016;
/// Laughter that goes on is one reaction, not many.
const SAME_REACTION: Duration = Duration::from_secs(5);
/// A laugh this soon after her line is about her line.
const HER_LINE: Duration = Duration::from_secs(5);
/// Older reactions are no longer worth a mention.
const FRESH: Duration = Duration::from_secs(30);

/// The `[reactions]` section of config.toml.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ReactionConfig {
    /// Off: nothing is loaded.
    pub enabled: bool,
    /// The CED-tiny model in ONNX format. Without the file reactions are off.
    pub model_path: String,
    /// How sure the model must be (0..1) before a sound counts.
    pub min_score: f32,
}

impl Default for ReactionConfig {
    fn default() -> Self {
        Self { enabled: true, model_path: "models/ced-tiny-audio-tagging.onnx".into(), min_score: 0.26 }
    }
}
/// AudioSet classes: laughter, giggle/high laugh, snicker, belly laugh, chuckle, snort.
const LAUGH: [usize; 7] = [16, 17, 18, 19, 20, 21, 46];
/// Whoop, cheering, applause.
const CHEER: [usize; 3] = [10, 66, 67];
/// Cough.
const COUGH: [usize; 1] = [47];
/// Throat clearing.
const THROAT_CLEAR: [usize; 1] = [48];
/// Sneeze.
const SNEEZE: [usize; 1] = [49];
/// Gasp.
const GASP: [usize; 1] = [44];
/// Sigh and groan.
const SIGH: [usize; 2] = [26, 38];

/// Thread-safe handle so live window tagging and utterance rescue share one ONNX session.
pub type SharedTagger = Arc<Mutex<Tagger>>;

/// How strongly one clip shows each reaction (0..1).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Scores {
    pub laugh: f32,
    pub cheer: f32,
    pub cough: f32,
    pub throat_clear: f32,
    pub sneeze: f32,
    pub gasp: f32,
    pub sigh: f32,
}

impl Scores {
    /// Returns the strongest human vocalization `(kind, transcript_tag, score)` above `min_score`.
    pub fn dominant_vocal(&self, min_score: f32) -> Option<(&'static str, &'static str, f32)> {
        let cough_combined = if self.cough >= self.throat_clear {
            (self.cough + 0.5 * self.throat_clear).min(1.0)
        } else {
            self.cough
        };
        let gasp_min = (min_score + 0.06).min(0.42);
        let sigh_min = (min_score + 0.08).min(0.45);
        let candidates = [
            ("laugh", "(laughs)", self.laugh, min_score),
            ("cough", "(coughs)", cough_combined, min_score),
            ("throat_clear", "(clears throat)", self.throat_clear, min_score),
            ("sneeze", "(sneezes)", self.sneeze, min_score),
            ("gasp", "(gasps)", self.gasp, gasp_min),
            ("sigh", "(sighs)", self.sigh, sigh_min),
        ];
        candidates
            .into_iter()
            .filter(|(_, _, s, cutoff)| *s >= *cutoff)
            .max_by(|a, b| a.2.total_cmp(&b.2))
            .map(|(k, tag, s, _)| (k, tag, s))
    }
}

/// The sound model, on the CPU.
pub struct Tagger {
    session: Session,
}

impl Tagger {
    /// Fails when the file is missing or is not an ONNX model.
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let session = Session::builder()?
            .with_optimization_level(GraphOptimizationLevel::Level3)?
            .with_intra_threads(1)?
            .with_inter_threads(1)?
            .commit_from_file(path)
            .with_context(|| format!("loading reaction model {}", path.display()))?;
        Ok(Self { session })
    }

    /// Loads the configured tagger once for sharing across Ears and Transcriber.
    pub fn shared(cfg: &ReactionConfig) -> Option<SharedTagger> {
        if !cfg.enabled { return None; }
        if !Path::new(&cfg.model_path).is_file() {
            eprintln!("Reactions off: {} is missing (run scripts/fetch-models.sh)", cfg.model_path);
            return None;
        }
        match Self::load(&cfg.model_path) {
            Ok(tagger) => {
                eprintln!("Reactions active: {}", cfg.model_path);
                Some(Arc::new(Mutex::new(tagger)))
            }
            Err(e) => {
                eprintln!("Reactions off: {e:#}");
                None
            }
        }
    }

    /// The strongest window of 16 kHz mono `audio` for each reaction.
    pub fn score(&mut self, audio: &[f32]) -> Result<Scores> {
        anyhow::ensure!(audio.iter().all(|x| x.is_finite()), "reaction audio contains non-finite samples");
        let mut best = Scores::default();
        for piece in pieces(audio) {
            let one = self.score_piece(piece)?;
            best.laugh = best.laugh.max(one.laugh);
            best.cheer = best.cheer.max(one.cheer);
            best.cough = best.cough.max(one.cough);
            best.throat_clear = best.throat_clear.max(one.throat_clear);
            best.sneeze = best.sneeze.max(one.sneeze);
            best.gasp = best.gasp.max(one.gasp);
            best.sigh = best.sigh.max(one.sigh);
        }
        Ok(best)
    }

    fn score_piece(&mut self, piece: &[f32]) -> Result<Scores> {
        let mut best = self.score_window(normalize_piece(piece))?;
        if piece.len() < WINDOW {
            let trimmed = trim_active_burst(piece);
            if (1600..=20_800).contains(&trimmed.len()) {
                let norm = normalize_piece(trimmed);
                let mut tiled = Vec::with_capacity(WINDOW);
                while tiled.len() < WINDOW {
                    let take = (WINDOW - tiled.len()).min(norm.len());
                    tiled.extend_from_slice(&norm[..take]);
                    if tiled.len() < WINDOW {
                        let gap = (WINDOW - tiled.len()).min(1920);
                        tiled.resize(tiled.len() + gap, 0.0);
                    }
                }
                let t = self.score_window(tiled)?;
                best.laugh = best.laugh.max(t.laugh);
                best.cheer = best.cheer.max(t.cheer);
                best.cough = best.cough.max(t.cough);
                best.throat_clear = best.throat_clear.max(t.throat_clear);
                best.sneeze = best.sneeze.max(t.sneeze);
                best.gasp = best.gasp.max(t.gasp);
                best.sigh = best.sigh.max(t.sigh);
            }
        }
        Ok(best)
    }

    fn score_window(&mut self, mut input: Vec<f32>) -> Result<Scores> {
        input.resize(WINDOW, 0.0);
        let input = ndarray::Array2::from_shape_vec((1, input.len()), input)?;
        let outputs = self.session.run(ort::inputs![Tensor::from_array(input)?])?;
        let (_, p) = outputs[0].try_extract_tensor::<f32>()?;
        anyhow::ensure!(p.len() == 527, "reaction model gave {} classes, wanted 527", p.len());
        let sum = |ids: &[usize]| ids.iter().map(|&i| p[i]).sum::<f32>().min(1.0);
        Ok(Scores {
            laugh: sum(&LAUGH),
            cheer: sum(&CHEER),
            cough: sum(&COUGH),
            throat_clear: sum(&THROAT_CLEAR),
            sneeze: sum(&SNEEZE),
            gasp: sum(&GASP),
            sigh: sum(&SIGH),
        })
    }
}

/// Trims leading and trailing quiet gate silence around a short burst using 50 ms chunks.
fn trim_active_burst(piece: &[f32]) -> &[f32] {
    let chunk = 800;
    if piece.len() <= chunk {
        return piece;
    }
    let rms_of = |c: &[f32]| (c.iter().map(|x| x * x).sum::<f32>() / c.len() as f32).sqrt();
    let max_rms = piece.chunks(chunk).map(rms_of).fold(0.0f32, f32::max);
    if max_rms < 0.0025 {
        return &[];
    }
    let floor = (max_rms * 0.12).max(0.0025);
    let mut start = 0;
    let mut end = piece.len();
    for (i, c) in piece.chunks(chunk).enumerate() {
        if rms_of(c) >= floor {
            start = i * chunk;
            break;
        }
    }
    for (i, c) in piece.chunks(chunk).enumerate().rev() {
        if rms_of(c) >= floor {
            end = ((i + 1) * chunk).min(piece.len());
            break;
        }
    }
    if start >= end { &[] } else { &piece[start..end] }
}

/// Peak RMS over 250 ms chunks so short coughs or chuckles inside a 2 s window are not diluted.
fn max_subchunk_rms(piece: &[f32]) -> f32 {
    if piece.is_empty() { return 0.0; }
    piece
        .chunks(BURST_CHUNK)
        .map(|c| (c.iter().map(|x| x * x).sum::<f32>() / c.len() as f32).sqrt())
        .fold(0.0f32, f32::max)
}

/// Peak-normalizes quiet mic clips toward 0.65 (capped at 24x gain) so CED-tiny hears soft laughs and coughs.
fn normalize_piece(piece: &[f32]) -> Vec<f32> {
    if piece.is_empty() {
        return Vec::new();
    }
    let peak = piece.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
    if max_subchunk_rms(piece) >= 0.0012 && (0.003..0.65).contains(&peak) {
        let gain = (0.65 / peak).min(24.0);
        return piece.iter().map(|&x| (x * gain).clamp(-1.0, 1.0)).collect();
    }
    piece.to_vec()
}

/// The windows live input would be judged in; the last one reaches back so it is never a sliver.
fn pieces(audio: &[f32]) -> impl Iterator<Item = &[f32]> {
    let n = audio.len().saturating_sub(WINDOW).div_ceil(HOP) + 1;
    (0..n).map(move |i| {
        let end = (i * HOP + WINDOW).min(audio.len());
        &audio[end.saturating_sub(WINDOW)..end]
    })
}

struct Clip {
    audio: Vec<f32>,
    nova_speaking: bool,
    speaker: Option<SpeakerTag>,
    /// The input gate and the generation this was heard under.
    gate: Option<(MuteGate, u64)>,
    mute_route: Option<&'static str>,
}

/// Cuts the live input into windows and hands the loud ones to the worker.
pub struct Ears {
    heard: Vec<f32>,
    clips: SyncSender<Clip>,
    mute_route: Option<&'static str>,
}

impl Ears {
    /// None when it is switched off or the model is not there.
    pub fn start(cfg: &ReactionConfig, bus: Bus) -> Option<Self> {
        let tagger = Tagger::shared(cfg)?;
        Self::start_with_tagger(cfg, tagger, bus)
    }

    /// Starts the live rolling-window listener using an already loaded shared tagger.
    pub fn start_with_tagger(cfg: &ReactionConfig, tagger: SharedTagger, bus: Bus) -> Option<Self> {
        if !cfg.enabled { return None; }
        let (clips, rx) = sync_channel::<Clip>(2);
        let cfg = cfg.clone();
        std::thread::Builder::new().name("reactions".into()).spawn(move || {
            let mut last: Vec<(&str, String, Instant)> = vec![];
            for clip in rx {
                let open = |gate: &Option<(MuteGate, u64)>| gate.as_ref().is_none_or(|(g, n)| g.permits(*n));
                if !open(&clip.gate) { continue; }
                let scores = match tagger.lock().unwrap().score(&clip.audio) {
                    Ok(scores) => scores,
                    Err(e) => { eprintln!("Reactions off: {e:#}"); return; }
                };
                let who = clip.speaker.as_ref().map(|s| s.id.clone()).unwrap_or_default();
                last.retain(|(_, _, at)| at.elapsed() < SAME_REACTION);
                let sigh_min = (cfg.min_score + 0.08).min(0.45);
                let gasp_min = (cfg.min_score + 0.06).min(0.42);
                let speak_floor = if clip.nova_speaking { 0.55 } else { 0.0 };
                let burst_floor = if clip.nova_speaking { 0.38 } else { 0.0 };
                for (kind, strength, cutoff) in [
                    ("laugh", scores.laugh, cfg.min_score.max(speak_floor)),
                    ("cheer", scores.cheer, cfg.min_score.max(speak_floor)),
                    ("cough", scores.cough, cfg.min_score.max(burst_floor)),
                    ("throat_clear", scores.throat_clear, cfg.min_score.max(burst_floor)),
                    ("sneeze", scores.sneeze, cfg.min_score.max(burst_floor)),
                    ("gasp", scores.gasp, gasp_min.max(speak_floor)),
                    ("sigh", scores.sigh, sigh_min.max(speak_floor)),
                ] {
                    if strength < cutoff { continue; }
                    if let Some(old) = last.iter_mut().find(|(k, w, _)| *k == kind && *w == who) {
                        old.2 = Instant::now();
                        continue;
                    }
                    crate::telemetry::inc(&format!("reactions.{kind}"), 1);
                    let mut data = json!({"kind": kind, "strength": crate::asr::round3(strength as f64), "speaker": clip.speaker});
                    if let Some((_, generation)) = &clip.gate { data["mute_generation"] = json!(generation); }
                    if let Some(route) = clip.mute_route { data["mute_route"] = json!(route); }
                    let event = Event::new(REACTION, data);
                    match &clip.gate {
                        Some((gate, generation)) => { gate.if_permitted(*generation, || bus.publish(event)); }
                        None => bus.publish(event),
                    }
                    last.push((kind, who.clone(), Instant::now()));
                }
            }
        }).ok()?;
        Some(Self { heard: Vec::with_capacity(WINDOW * 2), clips, mute_route: None })
    }

    /// Tags emitted reaction events with a mute route (for example, `"local"` during a call).
    pub fn with_mute_route(mut self, route: &'static str) -> Self {
        self.mute_route = Some(route);
        self
    }

    /// Forgets the sound so far: the input was muted.
    pub fn clear(&mut self) {
        self.heard.clear();
    }

    /// Adds input. `speaker` names whoever was heard since the given time.
    pub fn push(&mut self, samples: &[f32], gate: Option<(MuteGate, u64)>, speaker: impl FnOnce(Instant) -> Option<SpeakerTag>) {
        self.push_with_speaking(samples, false, gate, speaker);
    }

    /// Adds input while keeping the rolling buffer warm even when Nova speaks (stricter cutoffs apply).
    pub fn push_with_speaking(&mut self, samples: &[f32], nova_speaking: bool, gate: Option<(MuteGate, u64)>, speaker: impl FnOnce(Instant) -> Option<SpeakerTag>) {
        self.heard.extend_from_slice(samples);
        if self.heard.len() < WINDOW { return; }
        let audio = self.heard[..WINDOW].to_vec();
        self.heard.drain(..HOP);
        if max_subchunk_rms(&audio) < QUIET { return; }
        let from = Instant::now().checked_sub(Duration::from_secs(2)).unwrap_or_else(Instant::now);
        // A full queue means the machine is busy: skip this window rather than wait.
        let _ = self.clips.try_send(Clip { audio, nova_speaking, speaker: speaker(from), gate, mute_route: self.mute_route });
    }
}

#[derive(Default)]
struct Room {
    speaking: bool,
    stopped: Option<Instant>,
    /// Someone has talked since her line, so a laugh may be about that.
    talked_over: bool,
    nudged: bool,
    heard: Vec<(String, Instant)>,
}

/// How the call takes what she says, kept until her next line.
#[derive(Default)]
pub struct Audience(Mutex<Room>);

impl Audience {
    /// Her voice began to play. Forgets the reactions to the line before.
    pub fn nova_started(&self) {
        *self.0.lock().unwrap() = Room { speaking: true, ..Default::default() };
    }

    /// `heard` is false when no sound of the line came out, for instance while her voice is muted.
    pub fn nova_stopped(&self, heard: bool, now: Instant) {
        let mut room = self.0.lock().unwrap();
        room.speaking = false;
        room.stopped = heard.then_some(now);
    }

    /// Someone spoke words. A laugh shortly after that is no longer about her line, unless a laugh
    /// at her line was already heard moments ago (for instance Whisper transcribing "haha").
    pub fn someone_talked(&self) {
        let now = Instant::now();
        let mut room = self.0.lock().unwrap();
        let just_laughed = room
            .heard
            .iter()
            .any(|(f, at)| f.contains("laughed at your last line") && now >= *at && now.duration_since(*at) < Duration::from_secs_f32(2.5));
        if !just_laughed {
            room.talked_over |= !room.speaking;
        }
    }

    /// Notes a reaction. True the first time a line of hers lands with a laugh or cheer.
    pub fn reacted(&self, kind: &str, who: &str, now: Instant) -> bool {
        let did = match kind {
            "laugh" => "laughed",
            "cheer" => "cheered",
            "sigh" => "sighed",
            "cough" => "coughed",
            "throat_clear" => "cleared their throat",
            "sneeze" => "sneezed",
            "gasp" => "gasped",
            _ => return false,
        };
        // Two people at once: one may have laughed while the other talked.
        let who = if who.is_empty() || who == "Other voice" { "Someone".to_string() } else { who.replace(" and ", " or ") };
        let is_bodily = matches!(kind, "cough" | "throat_clear" | "sneeze");
        let mut room = self.0.lock().unwrap();
        let hers = !is_bodily && (room.speaking || (!room.talked_over && room.stopped.is_some_and(|at| now.duration_since(at) < HER_LINE)));
        let fact = if hers { format!("{who} {did} at your last line") } else { format!("{who} {did} just now") };
        room.heard.retain(|(old, _)| *old != fact);
        if room.heard.len() == 4 { room.heard.remove(0); }
        room.heard.push((fact, now));
        let lifts = matches!(kind, "laugh" | "cheer");
        let first = lifts && hers && !room.nudged;
        if lifts { room.nudged |= hers; }
        first
    }

    /// A short note for the next reply, empty when nobody reacted lately.
    pub fn note(&self, now: Instant) -> String {
        let room = self.0.lock().unwrap();
        let facts: Vec<&str> = room.heard.iter().filter(|(_, at)| now.duration_since(*at) < FRESH).map(|(f, _)| f.as_str()).collect();
        if facts.is_empty() { String::new() } else { format!("\nWhat you heard besides words: {}.\n", facts.join("; ")) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_laugh_counts_for_her_line_only_while_it_is_the_last_thing_said() {
        let room = Audience::default();
        let t = Instant::now();
        let at = |s| t + Duration::from_secs(s);
        assert!(!room.reacted("laugh", "Al", t), "she has not said anything yet");
        assert!(room.note(t).contains("Al laughed just now"));
        room.nova_started();
        assert_eq!(room.note(t), "", "a new line starts clean");
        assert!(room.reacted("laugh", "Al", at(1)));
        room.nova_stopped(true, at(2));
        assert!(!room.reacted("laugh", "Bo", at(4)), "one lift in mood for one line");
        assert!(room.note(at(5)).contains("Al laughed at your last line; Bo laughed at your last line."));
        room.someone_talked();
        room.reacted("laugh", "Mira and Al", at(6));
        assert!(room.note(at(6)).contains("Mira or Al laughed just now"));
        assert_eq!(room.note(at(60)), "");
        room.nova_started();
        room.nova_stopped(false, at(61));
        assert!(!room.reacted("laugh", "Al", at(62)), "nobody heard a muted line");
    }

    #[test]
    fn missing_model_turns_it_off() {
        let cfg = ReactionConfig { model_path: "/nonexistent/model.onnx".into(), ..Default::default() };
        assert!(Ears::start(&cfg, Bus::new()).is_none());
    }

    #[test]
    fn quiet_mic_piece_is_peak_normalized_without_clipping() {
        let quiet: Vec<f32> = vec![0.02, -0.02, 0.01, -0.01];
        let norm = normalize_piece(&quiet);
        let peak = norm.iter().map(|x| x.abs()).fold(0.0f32, f32::max);
        assert!(peak > 0.45 && peak <= 0.66, "unexpected peak: {peak}");
        let loud: Vec<f32> = vec![0.8, -0.8, 0.4, -0.4];
        assert_eq!(normalize_piece(&loud), loud);
        let silence: Vec<f32> = vec![0.0002; 16];
        assert_eq!(normalize_piece(&silence), silence);
    }

    #[test]
    fn cough_sneeze_and_gasp_are_noted_without_false_joke_credit() {
        let room = Audience::default();
        let t = Instant::now();
        room.nova_started();
        assert!(!room.reacted("cough", "Al", t));
        assert!(!room.reacted("throat_clear", "Al", t));
        assert!(!room.reacted("sneeze", "Bo", t));
        let note = room.note(t);
        assert!(note.contains("Al coughed just now"), "{note}");
        assert!(note.contains("Al cleared their throat just now"), "{note}");
        assert!(note.contains("Bo sneezed just now"), "{note}");
        assert!(!note.contains("at your last line"), "{note}");

        let s = Scores { laugh: 0.12, cough: 0.44, throat_clear: 0.18, ..Default::default() };
        assert_eq!(s.dominant_vocal(0.26).map(|(k, tag, _)| (k, tag)), Some(("cough", "(coughs)")));
        let s2 = Scores { sneeze: 0.51, ..Default::default() };
        assert_eq!(s2.dominant_vocal(0.26).map(|(k, tag, _)| (k, tag)), Some(("sneeze", "(sneezes)")));
    }

    #[test]
    fn long_clips_are_cut_into_whole_windows() {
        let audio = vec![0.0; WINDOW + HOP + 100];
        assert_eq!(pieces(&audio).map(<[f32]>::len).collect::<Vec<_>>(), [WINDOW; 3]);
        assert_eq!(pieces(&audio[..100]).map(<[f32]>::len).collect::<Vec<_>>(), [100]);
    }

    #[tokio::test]
    async fn muted_sound_is_never_reported() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::mute::MuteStore::open(dir.path().join("mutes.json")).unwrap();
        let gate = store.input_gate(crate::mute::MuteRoute::MumbleInput).unwrap();
        let path = ["new-models", "models"].iter().map(|d| format!("{d}/ced-tiny-audio-tagging.onnx")).find(|p| Path::new(p).exists());
        let Some(model_path) = path else { return };
        let bus = Bus::new();
        let mut rx = bus.subscribe();
        // Every loud window counts, so only the gate can keep it quiet.
        let mut ears = Ears::start(&ReactionConfig { enabled: true, model_path, min_score: 0.0 }, bus.clone()).unwrap();
        let noise: Vec<f32> = (0..WINDOW).map(|i| ((i * 7919 % 1000) as f32 / 1000.0 - 0.5) * 0.4).collect();
        store.set(crate::mute::MuteRoute::Deafened, true).unwrap();
        store.set(crate::mute::MuteRoute::Deafened, false).unwrap();
        ears.push(&noise, Some((gate.clone(), 0)), |_| Some(SpeakerTag::mumble_guest()));
        ears.clear();
        ears.push(&noise, Some((gate.clone(), gate.snapshot().generation)), |_| Some(SpeakerTag::mumble_guest()));
        let heard = tokio::time::timeout(Duration::from_secs(20), rx.recv()).await.unwrap().unwrap();
        assert_eq!(heard.kind, REACTION);
        assert_eq!(heard.data["mute_generation"], gate.snapshot().generation, "the muted window was reported");
        assert_eq!(heard.data["speaker"]["channel"], "mumble");
    }
}
