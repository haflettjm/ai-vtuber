//! Speaker identification (ECAPA-TDNN ONNX via `ort`) and voice profile registry.

use crate::embed::{cosine, normalize};
use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The `[identity]` section of config.toml.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct IdentityConfig {
    /// Off: whoever uses the microphone is the owner.
    pub enabled: bool,
    /// Name of the owner in prompts and on their profile.
    pub owner_name: String,
    /// The ECAPA voice model in ONNX format.
    pub model_path: String,
    /// How alike a clip and a saved voice must be to match, as a cosine from -1 to 1.
    pub match_threshold: f32,
    /// Learn the owner's voice from the first clear sentences.
    pub auto_enroll_owner: bool,
    /// Treat all audio from this source as an untrusted guest, without voice enrollment.
    pub untrusted_mic: bool,
    /// "tag" labels non-owner mic speech as Other voice (guest); "ignore" drops it in Operator.
    pub unknown_mic_policy: String,
}

impl Default for IdentityConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            owner_name: "Host".into(),
            model_path: "models/ecapa-any-length.onnx".into(),
            match_threshold: 0.30,
            auto_enroll_owner: true,
            untrusted_mic: false,
            unknown_mic_policy: "tag".into(),
        }
    }
}

/// Who said something, as far as anyone can tell. It travels with every line.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SpeakerTag {
    /// "owner", "guest", the id of a saved voice, or "service:name" for callers and viewers.
    pub id: String,
    pub name: String,
    /// "owner" | "friend" | "guest" | "chat_viewer"
    pub role: String,
    /// "mic" | "typed" | "stream_chat" | "mumble" | "discord"
    pub channel: String,
    /// Whether this person may cause privileged actions. A name alone never earns it.
    pub trusted: bool,
    /// Cosine similarity to the closest saved voice. None when no voices were compared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub similarity: Option<f32>,
    /// The room of the call they are in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
}

impl SpeakerTag {
    /// A voice at the microphone that nobody recognized.
    pub fn guest_mic() -> Self {
        Self {
            id: "guest".into(), name: "Other voice".into(), role: "guest".into(),
            channel: "mic".into(), trusted: false, similarity: None, place: None,
        }
    }

    /// Someone in a Mumble call whose name is not known yet.
    pub fn mumble_guest() -> Self {
        Self { channel: "mumble".into(), ..Self::guest_mic() }
    }

    /// Someone in a Discord call.
    pub fn discord_guest() -> Self {
        Self { channel: "discord".into(), ..Self::guest_mic() }
    }
    /// The console is only open on this computer, so typed text comes from the owner.
    pub fn owner_typed(owner_name: &str) -> Self {
        Self {
            id: "owner".into(),
            name: owner_name.to_string(),
            role: "owner".into(),
            channel: "typed".into(),
            trusted: true,
            similarity: None,
            place: None,
        }
    }

    /// The owner at the microphone.
    pub fn owner_mic(owner_name: &str, similarity: Option<f32>) -> Self {
        Self {
            id: "owner".into(),
            name: owner_name.to_string(),
            role: "owner".into(),
            channel: "mic".into(),
            trusted: true,
            similarity,
            place: None,
        }
    }

    /// Someone in the chat of a stream. The platform is part of the id, so equal names on two
    /// platforms stay two people.
    pub fn chat_viewer(author: &str, platform: &str) -> Self {
        let sanitize = |raw: &str, fallback: &str, max: usize| -> String {
            let cleaned: String = raw
                .chars()
                .filter(|c| !c.is_control() && !matches!(c, '#' | '<' | '>' | '[' | ']'))
                .collect();
            let one_line = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
            let cut: String = one_line.chars().take(max).collect();
            let cut = cut.trim();
            if cut.is_empty() { fallback.to_string() } else { cut.to_string() }
        };
        let clean_author = sanitize(author, "viewer", 48);
        let clean_plat = sanitize(platform, "chat", 24);
        Self {
            id: format!("{clean_plat}:{}", slug(&clean_author)),
            name: clean_author,
            role: "chat_viewer".into(),
            channel: "stream_chat".into(),
            trusted: false,
            similarity: None,
            place: None,
        }
    }
}

/// A voice she knows. Saved in the memory database.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SpeakerProfile {
    /// "owner" for the owner, else made from the name.
    pub id: String,
    pub name: String,
    /// "owner", "friend" or "guest".
    pub role: String,
    pub trusted: bool,
    /// How many clips were averaged into `emb`.
    pub samples: u32,
    /// The owner saved this voice. Otherwise she picked it up herself and it is provisional.
    #[serde(default)]
    pub saved: bool,
    /// The voiceprint, of length 1. Private: it never goes into the event log.
    pub emb: Vec<f32>,
}

/// Turns a voice into numbers that can be compared.
pub trait SpeakerEmbedder: Send + Sync {
    /// The voiceprint of 16 kHz mono audio, scaled to length 1, so that the dot product of two is
    /// their cosine similarity.
    fn embed_voice(&self, samples_16k: &[f32]) -> Result<Vec<f32>>;
}

/// The ECAPA-TDNN model, on the CPU.
pub struct EcapaOnnx {
    session: Mutex<ort::session::Session>,
    // Some exports want the relative length as a second input.
    num_inputs: usize,
}

impl EcapaOnnx {
    /// Fails when the file is missing; `scripts/fetch-models.sh` gets it.
    pub fn load(path: &str) -> Result<Self> {
        use ort::session::{Session, builder::GraphOptimizationLevel};
        let session = Session::builder()?
            .with_optimization_level(GraphOptimizationLevel::Level3)?
            .with_intra_threads(2)?
            .commit_from_file(path)
            .map_err(|e| anyhow!("loading {path}: {e} (run scripts/fetch-models.sh)"))?;
        let num_inputs = session.inputs.len();
        Ok(Self {
            session: Mutex::new(session),
            num_inputs,
        })
    }
}

impl SpeakerEmbedder for EcapaOnnx {
    fn embed_voice(&self, samples_16k: &[f32]) -> Result<Vec<f32>> {
        use ort::value::Tensor;
        let trimmed = trim_quiet_edges(samples_16k, 256, 0.015, 3_200);
        let mut pcm = crate::asr::normalize_speech(trimmed);
        if pcm.len() < 1600 {
            pcm.resize(1600, 0.0);
        }
        let wav = ndarray::Array2::from_shape_vec((1, pcm.len()), pcm)?;
        let mut session = self.session.lock().unwrap();
        let out = if self.num_inputs >= 2 {
            let lens = ndarray::Array1::from_vec(vec![1.0f32]);
            session.run(ort::inputs![
                Tensor::from_array(wav)?,
                Tensor::from_array(lens)?,
            ])?
        } else {
            session.run(ort::inputs![Tensor::from_array(wav)?])?
        };
        let arr = out[0].try_extract_array::<f32>()?;
        let mut vec: Vec<f32> = arr.iter().copied().collect();
        if vec.is_empty() {
            anyhow::bail!("empty speaker embedding output");
        }
        normalize(&mut vec);
        Ok(vec)
    }
}

/// Speech a clip needs before a voice is learned from it, in seconds.
const LEARN_SPEECH_S: f32 = 1.5;
/// Clips of one voice that make a profile.
const LEARN_CLIPS: usize = 3;
/// How alike two clips must be to count as one voice. Stricter than `match_threshold`, because a
/// wrong clip here spoils every later answer.
const SAME_VOICE: f32 = 0.40;
// The oldest clip goes when there are more.
const KEPT_CLIPS: usize = 12;
// Older clips are forgotten: someone else may sit there by now.
const CLIP_AGE: Duration = Duration::from_secs(600);
/// A profile stops moving after this many clips, so that late ones cannot carry it off.
const MAX_SAMPLES: u32 = 20;

/// One microphone clip, and why a voice cannot be learned from it, if so.
pub struct HeardVoice {
    emb: Vec<f32>,
    problem: Option<&'static str>,
}

struct Clip {
    emb: Vec<f32>,
    at: Instant,
}

#[derive(Default)]
struct Recent {
    clips: VecDeque<Clip>,
    /// What was wrong with the newest clip.
    problem: Option<&'static str>,
}

/// Why a voice cannot be learned from this clip. Recognizing a known voice works with less.
fn clip_problem(samples: &[f32]) -> Option<&'static str> {
    let mut levels: Vec<f32> = samples
        .chunks_exact(512)
        .map(|w| (w.iter().map(|x| x * x).sum::<f32>() / 512.0).sqrt())
        .collect();
    levels.sort_by(f32::total_cmp);
    let Some(&loudest) = levels.last() else { return Some("the last sentence was too short") };
    let speech_s = levels.iter().filter(|l| **l >= loudest * 0.1).count() as f32 * 512.0 / 16_000.0;
    if speech_s < LEARN_SPEECH_S {
        return Some("the last sentence was too short");
    }
    if samples.iter().filter(|x| x.abs() >= 0.99).count() * 200 > samples.len() {
        return Some("the microphone is too loud and distorts");
    }
    if levels[levels.len() * 9 / 10] < levels[levels.len() / 20] * 4.0 {
        return Some("there is too much background noise");
    }
    None
}

/// Deterministic offline speaker embedder for tests based on zero-crossing rate,
/// RMS energy, and spectral tilt proxies.
pub struct FakeSpeakerEmbedder;

impl SpeakerEmbedder for FakeSpeakerEmbedder {
    fn embed_voice(&self, samples_16k: &[f32]) -> Result<Vec<f32>> {
        if samples_16k.is_empty() {
            anyhow::bail!("empty audio");
        }
        let mut zcr = 0usize;
        let mut energy = 0.0f32;
        let mut diff_energy = 0.0f32;
        for i in 0..samples_16k.len() {
            let x = samples_16k[i];
            energy += x * x;
            if i > 0 {
                let prev = samples_16k[i - 1];
                if (x >= 0.0) != (prev >= 0.0) {
                    zcr += 1;
                }
                let d = x - prev;
                diff_energy += d * d;
            }
        }
        let n = samples_16k.len() as f32;
        let zcr_rate = zcr as f32 / n;
        let rms = (energy / n).sqrt();
        let tilt = (diff_energy / energy.max(1e-9)).sqrt();
        let mut v = vec![0.0f32; 32];
        for (i, slot) in v.iter_mut().enumerate() {
            let phase = (i as f32 + 1.0) * 0.35;
            *slot = (zcr_rate * 25.0 * phase).sin() + 0.5 * (tilt * 4.0 * phase).cos() + 0.2 * rms;
        }
        normalize(&mut v);
        Ok(v)
    }
}

/// Knows the saved voices and learns the owner's. Shared by the speech recognition and the brain.
pub struct SpeakerRegistry {
    cfg: IdentityConfig,
    embedder: Option<Arc<dyn SpeakerEmbedder>>,
    profiles: Mutex<Vec<SpeakerProfile>>,
    recent: Mutex<Recent>,
    /// Whether Nova is talking, and when that last changed.
    nova: Mutex<(bool, Option<Instant>)>,
}

impl SpeakerRegistry {
    /// Without an `embedder` everyone at the microphone counts as the owner.
    pub fn new(
        cfg: IdentityConfig,
        embedder: Option<Arc<dyn SpeakerEmbedder>>,
        initial_profiles: Vec<SpeakerProfile>,
    ) -> Self {
        Self {
            cfg,
            embedder,
            profiles: Mutex::new(initial_profiles),
            recent: Mutex::new(Recent::default()),
            nova: Mutex::new((false, None)),
        }
    }

    /// The config it was made with.
    pub fn config(&self) -> &IdentityConfig {
        &self.cfg
    }

    /// A copy of all known voices.
    pub fn profiles(&self) -> Vec<SpeakerProfile> {
        self.profiles.lock().unwrap().clone()
    }

    /// Tells the registry when Nova talks: a clip with her voice in it is never learned from.
    pub fn nova_speaking(&self, on: bool) {
        let mut nova = self.nova.lock().unwrap();
        if nova.0 != on {
            *nova = (on, Some(Instant::now()));
        }
    }

    // With one second to spare, for the echo of her voice.
    fn heard_nova(&self, samples: usize) -> bool {
        let length = Duration::from_secs_f64(samples as f64 / 16_000.0 + 1.0);
        let nova = self.nova.lock().unwrap();
        nova.0 || nova.1.is_some_and(|at| at.elapsed() < length)
    }

    /// Identifies a 16 kHz mono mic utterance. Pass what it heard to [`Self::learn`] once the words are known.
    /// Never fails: a clip that cannot be read belongs to a guest once any voice is known.
    pub fn identify_mic(&self, samples_16k: &[f32]) -> (SpeakerTag, Option<HeardVoice>) {
        if self.cfg.untrusted_mic {
            return (SpeakerTag::guest_mic(), None);
        }
        self.identify_local_mic(samples_16k)
    }

    /// Identifies a 16 kHz mono utterance from the physical desktop microphone even while
    /// call audio marks the primary route as untrusted.
    pub fn identify_local_mic(&self, samples_16k: &[f32]) -> (SpeakerTag, Option<HeardVoice>) {
        let owner = || SpeakerTag::owner_mic(&self.cfg.owner_name, None);
        let Some(embedder) = self.embedder.as_ref().filter(|_| self.cfg.enabled) else {
            return (owner(), None);
        };
        let profiles = self.profiles();
        let Ok(emb) = embedder.embed_voice(samples_16k) else {
            return (if profiles.is_empty() { owner() } else { SpeakerTag::guest_mic() }, None);
        };
        let tag = if profiles.is_empty() {
            // Nobody is known yet: the first voice is taken for the owner, a different one is not.
            let recent = self.recent.lock().unwrap();
            let same = recent.clips.iter().any(|c| cosine(&c.emb, &emb) >= self.cfg.match_threshold);
            if recent.clips.is_empty() || same { owner() } else { SpeakerTag::guest_mic() }
        } else {
            let best = profiles
                .iter()
                .filter(|p| p.emb.len() == emb.len())
                .map(|p| (p, cosine(&p.emb, &emb)))
                .max_by(|a, b| a.1.total_cmp(&b.1));
            // Short clips get no easier rule: owner lines are trusted, and strangers say "yes" too.
            let mut tag = match best {
                Some((p, sim)) if sim >= self.cfg.match_threshold => SpeakerTag {
                    id: p.id.clone(),
                    name: p.name.clone(),
                    role: p.role.clone(),
                    trusted: p.trusted,
                    ..SpeakerTag::guest_mic()
                },
                _ => SpeakerTag::guest_mic(),
            };
            tag.similarity = best.map(|(_, sim)| (sim * 1000.0).round() / 1000.0);
            tag
        };
        let problem = if self.heard_nova(samples_16k.len()) {
            Some("Nova was talking at the same time")
        } else {
            clip_problem(samples_16k)
        };
        (tag, Some(HeardVoice { emb, problem }))
    }

    /// Keeps a clip for learning the owner's voice. `clear` means the words in it were understood.
    /// Returns the provisional owner profile when this clip made or improved it.
    pub fn learn(&self, heard: HeardVoice, clear: bool) -> Option<SpeakerProfile> {
        let mut recent = self.recent.lock().unwrap();
        recent.problem = heard.problem.or((!clear).then_some("the last sentence was not clear"));
        if recent.problem.is_some() {
            return None;
        }
        recent.clips.retain(|c| c.at.elapsed() < CLIP_AGE);
        if recent.clips.len() == KEPT_CLIPS {
            recent.clips.pop_front();
        }
        recent.clips.push_back(Clip { emb: heard.emb.clone(), at: Instant::now() });
        if !self.cfg.auto_enroll_owner {
            return None;
        }
        let mut profiles = self.profiles.lock().unwrap();
        if let Some(p) = profiles.iter_mut().find(|p| p.role == "owner") {
            // A provisional voice gets better with more of the same voice. It never becomes another
            // voice by itself: only "Save my voice" does that.
            if p.saved || p.samples >= MAX_SAMPLES || p.emb.len() != heard.emb.len() || cosine(&p.emb, &heard.emb) < SAME_VOICE {
                return None;
            }
            p.add(&heard.emb, 1);
            return Some(p.clone());
        }
        let (emb, samples) = newest_voice(&recent.clips)?;
        if samples < LEARN_CLIPS as u32 {
            return None;
        }
        let profile = SpeakerProfile {
            id: "owner".into(),
            name: self.cfg.owner_name.clone(),
            role: "owner".into(),
            trusted: true,
            samples,
            saved: false,
            emb,
        };
        profiles.push(profile.clone());
        Some(profile)
    }

    /// Saves a voice on request. It replaces a provisional profile, and one of a different voice.
    /// An empty name means the owner's, and an unknown role means "friend". Owner and friends are
    /// trusted. The caller has to store the returned profile.
    pub fn enroll_embedding(&self, name: &str, role: &str, emb: &[f32], samples: u32) -> SpeakerProfile {
        let clean_name = if name.trim().is_empty() {
            self.cfg.owner_name.as_str()
        } else {
            name.trim()
        };
        let clean_role = match role.trim() {
            "owner" | "friend" | "guest" => role.trim(),
            _ => "friend",
        };
        let id = if clean_role == "owner" {
            "owner".to_string()
        } else {
            slug(clean_name)
        };
        let mut norm_emb = emb.to_vec();
        normalize(&mut norm_emb);
        let mut profile = SpeakerProfile {
            id,
            name: clean_name.to_string(),
            role: clean_role.to_string(),
            trusted: clean_role == "owner" || clean_role == "friend",
            samples,
            saved: true,
            emb: norm_emb,
        };
        let mut profiles = self.profiles.lock().unwrap();
        let old = profiles.iter().find(|p| p.id == profile.id && p.saved && p.emb.len() == emb.len());
        if let Some(old) = old.filter(|p| cosine(&p.emb, &profile.emb) >= SAME_VOICE) {
            profile.add(&old.emb, old.samples);
        }
        profiles.retain(|p| p.id != profile.id);
        profiles.push(profile.clone());
        profile
    }

    /// Saves the voice of the last few sentences.
    /// Needs three clear clips of one voice from the last ten minutes. The error says what is
    /// missing, in words for the person.
    pub fn enroll_last(&self, name: &str, role: &str) -> Result<SpeakerProfile> {
        let mut recent = self.recent.lock().unwrap();
        recent.clips.retain(|c| c.at.elapsed() < CLIP_AGE);
        let newest = newest_voice(&recent.clips);
        let have = newest.as_ref().map_or(0, |(_, n)| *n as usize);
        if have < LEARN_CLIPS {
            let need = LEARN_CLIPS - have;
            let why = recent.problem.map(|p| format!("{p}. ")).unwrap_or_default();
            bail!("{why}Nova needs {need} more clear sentence{} from you", if need == 1 { "" } else { "s" });
        }
        let (emb, samples) = newest.unwrap();
        recent.clips.clear();
        Ok(self.enroll_embedding(name, role, &emb, samples))
    }
}

impl SpeakerProfile {
    /// Averages in a voice that stands for `samples` clips.
    fn add(&mut self, emb: &[f32], samples: u32) {
        let (old, new) = (self.samples.clamp(1, MAX_SAMPLES), samples.clamp(1, MAX_SAMPLES));
        for (a, b) in self.emb.iter_mut().zip(emb) {
            *a = *a * old as f32 + *b * new as f32;
        }
        normalize(&mut self.emb);
        self.samples = (old + new).min(MAX_SAMPLES);
    }
}

/// The voice of the newest clip, averaged over every kept clip that sounds the same.
fn newest_voice(clips: &VecDeque<Clip>) -> Option<(Vec<f32>, u32)> {
    let newest = &clips.back()?.emb;
    let mut sum = vec![0.0; newest.len()];
    let mut n = 0;
    for c in clips.iter().filter(|c| cosine(&c.emb, newest) >= SAME_VOICE) {
        sum.iter_mut().zip(&c.emb).for_each(|(a, b)| *a += b);
        n += 1;
    }
    normalize(&mut sum);
    Some((sum, n))
}

// Cuts silence off both ends, but never leaves fewer than `min_keep` samples.
fn trim_quiet_edges(samples: &[f32], win: usize, min_rms: f32, min_keep: usize) -> &[f32] {
    if samples.len() <= min_keep || win == 0 {
        return samples;
    }
    let chunks = samples.len() / win;
    let is_loud = |idx: usize| {
        let s = &samples[idx * win..(idx + 1) * win];
        let sum: f32 = s.iter().map(|&x| x * x).sum();
        (sum / win as f32).sqrt() >= min_rms
    };
    let Some(first) = (0..chunks).find(|&i| is_loud(i)) else {
        return samples;
    };
    let last = (0..chunks).rev().find(|&i| is_loud(i)).unwrap_or(first);
    let start = first * win;
    let end = ((last + 1) * win).min(samples.len());
    if end.saturating_sub(start) >= min_keep {
        &samples[start..end]
    } else {
        samples
    }
}

// A name as an id: lower case letters and digits, the rest as dashes.
fn slug(s: &str) -> String {
    let out: String = s
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() { "speaker".into() } else { trimmed.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq_hz: f32, secs: f32) -> Vec<f32> {
        let n = (16_000.0 * secs) as usize;
        (0..n)
            .map(|i| (2.0 * std::f32::consts::PI * freq_hz * (i as f32 / 16_000.0)).sin() * 0.25)
            .collect()
    }

    fn registry(profiles: Vec<SpeakerProfile>) -> SpeakerRegistry {
        SpeakerRegistry::new(IdentityConfig { match_threshold: 0.75, ..Default::default() }, Some(Arc::new(FakeSpeakerEmbedder)), profiles)
    }

    /// Speech-like for the clip checks: a tone with pauses.
    fn talk(freq_hz: f32, secs: f32) -> Vec<f32> {
        sine(freq_hz, secs).iter().enumerate().map(|(i, x)| if i % 8_000 < 1_500 { 0.0 } else { *x }).collect()
    }

    fn say(reg: &SpeakerRegistry, audio: &[f32]) -> (SpeakerTag, Option<SpeakerProfile>) {
        let (tag, heard) = reg.identify_mic(audio);
        (tag, reg.learn(heard.unwrap(), true))
    }

    #[test]
    fn a_voice_is_learned_from_three_good_clips_not_from_the_first_sound() {
        let reg = registry(vec![]);
        // A cough, a word that was not understood, and a clip with Nova's own voice in it.
        assert!(say(&reg, &talk(300.0, 1.28)).1.is_none());
        let (_, heard) = reg.identify_mic(&talk(300.0, 3.0));
        assert!(reg.learn(heard.unwrap(), false).is_none());
        reg.nova_speaking(true);
        assert!(say(&reg, &talk(300.0, 3.0)).1.is_none());
        *reg.nova.lock().unwrap() = (false, None);
        assert!(reg.recent.lock().unwrap().clips.is_empty());

        assert_eq!(say(&reg, &talk(120.0, 3.0)).0.role, "owner");
        assert_eq!(say(&reg, &talk(420.0, 3.0)).0.role, "guest", "a second voice is not the owner");
        assert!(say(&reg, &talk(121.0, 3.0)).1.is_none());
        let made = say(&reg, &talk(122.0, 3.0)).1.expect("three clips of one voice");
        assert_eq!((made.samples, made.saved), (3, false));
        let (tag, better) = say(&reg, &talk(121.0, 3.0));
        assert!(tag.trusted && tag.similarity.unwrap() > 0.9);
        assert_eq!(better.unwrap().samples, 4);
        let (tag, change) = say(&reg, &talk(420.0, 3.0));
        assert!(!tag.trusted && change.is_none());
    }

    #[test]
    fn a_short_line_of_a_stranger_is_not_the_owner() {
        let owner = SpeakerProfile { saved: true, ..profile(&talk(120.0, 3.0)) };
        let reg = registry(vec![owner]);
        assert!(reg.identify_mic(&talk(120.0, 3.0)).0.trusted);
        for secs in [0.6, 0.9, 1.1, 1.5] {
            let (tag, _) = reg.identify_mic(&sine(420.0, secs));
            assert_eq!((tag.role.as_str(), tag.trusted), ("guest", false), "{secs} s right after the owner");
            assert!(tag.similarity.is_some());
        }
    }

    #[test]
    fn save_my_voice_replaces_a_poor_profile_and_says_what_is_missing() {
        let bad = profile(&talk(900.0, 1.28));
        let reg = registry(vec![bad.clone()]);
        assert_eq!(reg.enroll_last("Host", "owner").unwrap_err().to_string(), "Nova needs 3 more clear sentences from you");
        for hz in [120.0, 121.0] {
            assert_eq!(say(&reg, &talk(hz, 3.0)).0.role, "guest");
        }
        assert_eq!(reg.profiles(), vec![bad.clone()], "another voice never takes over by itself");
        say(&reg, &talk(122.0, 0.8));
        assert_eq!(
            reg.enroll_last("Host", "owner").unwrap_err().to_string(),
            "the last sentence was too short. Nova needs 1 more clear sentence from you"
        );
        say(&reg, &talk(122.0, 3.0));
        let saved = reg.enroll_last("Host", "owner").unwrap();
        assert_eq!((saved.samples, saved.saved), (3, true));
        assert!(cosine(&saved.emb, &profile(&talk(121.0, 3.0)).emb) > 0.95, "nothing of the bad one is left");
        assert!(reg.identify_mic(&talk(121.0, 3.0)).0.trusted);
        assert!(say(&reg, &talk(121.0, 3.0)).1.is_none(), "a saved voice only changes when asked");
    }

    #[test]
    fn noisy_and_distorted_clips_are_refused() {
        assert_eq!(clip_problem(&talk(120.0, 3.0)), None);
        assert_eq!(clip_problem(&[]), Some("the last sentence was too short"));
        let loud: Vec<f32> = talk(120.0, 3.0).iter().map(|x| (x * 40.0).clamp(-1.0, 1.0)).collect();
        assert_eq!(clip_problem(&loud), Some("the microphone is too loud and distorts"));
        let hum: Vec<f32> = talk(120.0, 3.0).iter().zip(sine(50.0, 3.0)).map(|(a, b)| a + b).collect();
        assert_eq!(clip_problem(&hum), Some("there is too much background noise"));
    }

    fn profile(audio: &[f32]) -> SpeakerProfile {
        SpeakerProfile {
            id: "owner".into(), name: "Host".into(), role: "owner".into(),
            trusted: true, samples: 1, saved: false,
            emb: FakeSpeakerEmbedder.embed_voice(audio).unwrap(),
        }
    }

    #[test]
    fn untrusted_source_never_matches_or_enrolls_owner() {
        for (enabled, embedder) in [
            (false, None),
            (true, None),
            (true, Some(Arc::new(FakeSpeakerEmbedder) as Arc<dyn SpeakerEmbedder>)),
        ] {
            let existing = profile(&sine(120.0, 1.2));
            let reg = SpeakerRegistry::new(
                IdentityConfig { enabled, untrusted_mic: true, auto_enroll_owner: true, ..Default::default() },
                embedder,
                vec![existing.clone()],
            );
            for audio in [sine(120.0, 0.2), sine(120.0, 1.2)] {
                let (tag, heard) = reg.identify_mic(&audio);
                assert_eq!(tag.role, "guest");
                assert!(!tag.trusted);
                assert!(heard.is_none());
                assert_eq!(reg.profiles(), vec![existing.clone()]);
            }
        }
        let reg = SpeakerRegistry::new(
            IdentityConfig { untrusted_mic: true, ..Default::default() },
            Some(Arc::new(FakeSpeakerEmbedder)), vec![],
        );
        assert!(reg.identify_mic(&sine(120.0, 1.2)).1.is_none());
        assert!(reg.profiles().is_empty());
    }

    /// Real speech from the local `flite` voices, with the quiet before and after that the mic adds.
    fn flite(voice: &str, text: &str) -> Option<Vec<f32>> {
        let dir = tempfile::tempdir().ok()?;
        let (raw, wav) = (dir.path().join("raw.wav"), dir.path().join("16k.wav"));
        let ok = |c: &mut std::process::Command| c.status().is_ok_and(|s| s.success());
        if !ok(std::process::Command::new("flite").args(["-voice", voice, "-t", text, "-o"]).arg(&raw))
            || !ok(std::process::Command::new("ffmpeg").args(["-loglevel", "error", "-i"]).arg(&raw).args(["-ac", "1", "-ar", "16000"]).arg(&wav)) {
            return None;
        }
        let speech = hound::WavReader::open(&wav).ok()?.into_samples::<i16>().map(|s| s.unwrap() as f32 / 65_536.0);
        Some(std::iter::repeat_n(0.0, 4_800).chain(speech).chain(std::iter::repeat_n(0.0, 4_000)).collect())
    }

    #[test]
    fn real_model_knows_the_owner_after_a_bad_start_and_no_one_else() {
        let path = "models/ecapa-any-length.onnx";
        let Some(first) = std::path::Path::new(path).exists().then(|| flite("rms", "uh")).flatten() else { return };
        let ecapa = Arc::new(EcapaOnnx::load(path).unwrap());
        // What the first version kept: one short sound.
        let bad = SpeakerProfile { emb: ecapa.embed_voice(&first).unwrap(), ..profile(&sine(120.0, 1.2)) };
        let reg = SpeakerRegistry::new(IdentityConfig::default(), Some(ecapa), vec![bad]);
        for text in ["I would like to play a different game tonight.", "The weather was cold, so I stayed inside.", "Can you tell me what the next song is?"] {
            let (_, heard) = reg.identify_mic(&flite("rms", text).unwrap());
            let heard = heard.unwrap();
            assert_eq!(heard.problem, None);
            reg.learn(heard, true);
        }
        reg.enroll_last("Host", "owner").unwrap();
        for text in ["What do you think about it?", "We should clean up the workshop before Saturday."] {
            assert!(reg.identify_mic(&flite("rms", text).unwrap()).0.trusted);
            for other in ["slt", "kal16"] {
                assert!(!reg.identify_mic(&flite(other, text).unwrap()).0.trusted, "{other}");
            }
        }
    }

    #[test]
    fn ecapa_onnx_produces_unit_norm_embedding_if_model_present() {
        let path = "models/ecapa-any-length.onnx";
        if !std::path::Path::new(path).exists() {
            return;
        }
        let ecapa = EcapaOnnx::load(path).expect("load ecapa");
        let clip = sine(140.0, 1.2);
        let emb = ecapa.embed_voice(&clip).expect("embed ecapa");
        assert_eq!(emb.len(), 192);
        let norm: f32 = emb.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-3, "norm={norm}");
    }
}
