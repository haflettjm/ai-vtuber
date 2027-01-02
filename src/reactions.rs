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
use std::sync::Mutex;
use std::time::{Duration, Instant};

const RATE: usize = 16_000;
/// Long clips are judged piece by piece, so a laugh after a long sentence still stands out.
const WINDOW: usize = RATE * 2;
/// Live windows overlap, so a short laugh is whole in one of them.
const HOP: usize = RATE;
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
/// AudioSet classes: laughter, giggle/high laugh, snicker, belly laugh, chuckle.
const LAUGH: [usize; 6] = [16, 17, 18, 19, 20, 21];
/// Whoop, cheering, applause.
const CHEER: [usize; 3] = [10, 66, 67];
const SIGH: [usize; 1] = [26];

/// How strongly one clip shows each reaction (0..1).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Scores {
    pub laugh: f32,
    pub cheer: f32,
    pub sigh: f32,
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

    /// The strongest window of 16 kHz mono `audio` for each reaction.
    pub fn score(&mut self, audio: &[f32]) -> Result<Scores> {
        anyhow::ensure!(audio.iter().all(|x| x.is_finite()), "reaction audio contains non-finite samples");
        let mut best = Scores::default();
        for piece in pieces(audio) {
            let one = self.score_piece(piece)?;
            best.laugh = best.laugh.max(one.laugh);
            best.cheer = best.cheer.max(one.cheer);
            best.sigh = best.sigh.max(one.sigh);
        }
        Ok(best)
    }

    fn score_piece(&mut self, piece: &[f32]) -> Result<Scores> {
        let mut input = normalize_piece(piece);
        input.resize(WINDOW, 0.0);
        let input = ndarray::Array2::from_shape_vec((1, input.len()), input)?;
        let outputs = self.session.run(ort::inputs![Tensor::from_array(input)?])?;
        let (_, p) = outputs[0].try_extract_tensor::<f32>()?;
        anyhow::ensure!(p.len() == 527, "reaction model gave {} classes, wanted 527", p.len());
        let sum = |ids: &[usize]| ids.iter().map(|&i| p[i]).sum::<f32>().min(1.0);
        Ok(Scores { laugh: sum(&LAUGH), cheer: sum(&CHEER), sigh: sum(&SIGH) })
    }
}

/// Peak-normalizes quiet mic clips toward 0.65 (capped at 24x gain) so CED-tiny hears soft laughs.
fn normalize_piece(piece: &[f32]) -> Vec<f32> {
    if piece.is_empty() {
        return Vec::new();
    }
    let mut sum_sq = 0.0f32;
    let mut peak = 0.0f32;
    for &x in piece {
        sum_sq += x * x;
        let a = x.abs();
        if a > peak { peak = a; }
    }
    let rms = (sum_sq / piece.len() as f32).sqrt();
    if rms >= 0.0012 && (0.003..0.65).contains(&peak) {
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
    speaker: Option<SpeakerTag>,
    /// The input gate and the generation this was heard under.
    gate: Option<(MuteGate, u64)>,
}

/// Cuts the live input into windows and hands the loud ones to the worker.
pub struct Ears {
    heard: Vec<f32>,
    clips: SyncSender<Clip>,
}

impl Ears {
    /// None when it is switched off or the model is not there.
    pub fn start(cfg: &ReactionConfig, bus: Bus) -> Option<Self> {
        if !cfg.enabled { return None; }
        if !Path::new(&cfg.model_path).is_file() {
            eprintln!("Reactions off: {} is missing (run scripts/fetch-models.sh)", cfg.model_path);
            return None;
        }
        let (clips, rx) = sync_channel::<Clip>(2);
        let cfg = cfg.clone();
        std::thread::Builder::new().name("reactions".into()).spawn(move || {
            let mut tagger = match Tagger::load(&cfg.model_path) {
                Ok(tagger) => { eprintln!("Reactions active: {}", cfg.model_path); tagger }
                Err(e) => { eprintln!("Reactions off: {e:#}"); return; }
            };
            let mut last: Vec<(&str, String, Instant)> = vec![];
            for clip in rx {
                let open = |gate: &Option<(MuteGate, u64)>| gate.as_ref().is_none_or(|(g, n)| g.permits(*n));
                if !open(&clip.gate) { continue; }
                let scores = match tagger.score(&clip.audio) {
                    Ok(scores) => scores,
                    Err(e) => { eprintln!("Reactions off: {e:#}"); return; }
                };
                let who = clip.speaker.as_ref().map(|s| s.id.clone()).unwrap_or_default();
                last.retain(|(_, _, at)| at.elapsed() < SAME_REACTION);
                let sigh_min = (cfg.min_score + 0.08).min(0.45);
                for (kind, strength, cutoff) in [("laugh", scores.laugh, cfg.min_score), ("cheer", scores.cheer, cfg.min_score), ("sigh", scores.sigh, sigh_min)] {
                    if strength < cutoff { continue; }
                    if let Some(old) = last.iter_mut().find(|(k, w, _)| *k == kind && *w == who) {
                        old.2 = Instant::now();
                        continue;
                    }
                    let mut data = json!({"kind": kind, "strength": crate::asr::round3(strength as f64), "speaker": clip.speaker});
                    if let Some((_, generation)) = &clip.gate { data["mute_generation"] = json!(generation); }
                    let event = Event::new(REACTION, data);
                    match &clip.gate {
                        Some((gate, generation)) => { gate.if_permitted(*generation, || bus.publish(event)); }
                        None => bus.publish(event),
                    }
                    last.push((kind, who.clone(), Instant::now()));
                }
            }
        }).ok()?;
        Some(Self { heard: Vec::with_capacity(WINDOW * 2), clips })
    }

    /// Forgets the sound so far: the input was muted, or it was her own voice.
    pub fn clear(&mut self) {
        self.heard.clear();
    }

    /// Adds input. `speaker` names whoever was heard since the given time.
    pub fn push(&mut self, samples: &[f32], gate: Option<(MuteGate, u64)>, speaker: impl FnOnce(Instant) -> Option<SpeakerTag>) {
        self.heard.extend_from_slice(samples);
        if self.heard.len() < WINDOW { return; }
        let audio = self.heard[..WINDOW].to_vec();
        self.heard.drain(..HOP);
        if (audio.iter().map(|x| x * x).sum::<f32>() / WINDOW as f32).sqrt() < QUIET { return; }
        let from = Instant::now().checked_sub(Duration::from_secs(2)).unwrap_or_else(Instant::now);
        // A full queue means the machine is busy: skip this window rather than wait.
        let _ = self.clips.try_send(Clip { audio, speaker: speaker(from), gate });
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

    /// Notes a reaction. True the first time a line of hers lands.
    pub fn reacted(&self, kind: &str, who: &str, now: Instant) -> bool {
        let did = match kind {
            "laugh" => "laughed",
            "cheer" => "cheered",
            "sigh" => "sighed",
            _ => return false,
        };
        // Two people at once: one may have laughed while the other talked.
        let who = if who.is_empty() || who == "Other voice" { "Someone".to_string() } else { who.replace(" and ", " or ") };
        let mut room = self.0.lock().unwrap();
        let hers = room.speaking || (!room.talked_over && room.stopped.is_some_and(|at| now.duration_since(at) < HER_LINE));
        let fact = if hers { format!("{who} {did} at your last line") } else { format!("{who} {did} just now") };
        room.heard.retain(|(old, _)| *old != fact);
        if room.heard.len() == 4 { room.heard.remove(0); }
        room.heard.push((fact, now));
        let first = hers && !room.nudged;
        room.nudged |= hers;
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
