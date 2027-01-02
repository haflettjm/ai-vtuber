//! Streaming TTS output: `TtsEngine` trait, ElevenLabs `eleven_v4_turbo` HTTP timestamped
//! streaming into `pw-play`, std-only base64 decoder, and `FakeTts` for tests.

use crate::face_policy::{FaceExtras, FaceFrame, FacePolicy, HeuristicFacePolicy};
use crate::harness::CancelToken;
use crate::safety::{SafetyGate, SafetyVerdict};
use crate::usage;
use crate::voice_sample::VoiceSample;
use crate::script::{plain_text_str, to_elevenlabs_text, Line};
use anyhow::{anyhow, bail, Context, Result};
use futures::future::BoxFuture;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

/// The `[voice]` section of config.toml.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VoiceConfig {
    /// Off: she only writes.
    pub enabled: bool,
    /// "elevenlabs", or "dry-run" for a voice that makes no sound.
    pub backend: String,
    /// Name of the environment variable that holds the key, never the key itself.
    pub api_key_env: String,
    /// Read again from config.toml before every line, so a change works without a restart.
    pub voice_id: String,
    /// The speech model at ElevenLabs.
    pub model_id: String,
    /// 0 to 1: lower varies more, higher stays even. None leaves it to the provider.
    pub stability: Option<f32>,
    /// Samples per second of the audio that is asked for and played.
    pub sample_rate: u32,
    /// PipeWire output to play on; empty for the system default. A call uses its own output.
    pub sink: String,
    /// How long a reply may take before she says a short filler line, in milliseconds.
    pub filler_after_ms: u64,
    /// Seconds between two filler lines.
    pub filler_cooldown_s: f64,
    /// Seconds to wait for the reply of the fast model before giving up.
    pub speaker_timeout_s: u64,
}

impl Default for VoiceConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            backend: "elevenlabs".into(),
            api_key_env: "ELEVENLABS_API_KEY".into(),
            voice_id: "FGY2WhTYpPnrIDTdsKH5".into(),
            model_id: "eleven_v4_turbo".into(),
            stability: None,
            sample_rate: 24_000,
            sink: String::new(),
            filler_after_ms: 5000,
            filler_cooldown_s: 45.0,
            speaker_timeout_s: 18,
        }
    }
}

/// What came of speaking a reply.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpeechOutcome {
    /// Only the words that were really heard, without stage directions.
    pub spoken_text: String,
    /// True when output mute suppressed or stopped this speech.
    pub muted: bool,
    /// She was cut off, so `spoken_text` can end in the middle.
    pub interrupted: bool,
    /// Milliseconds until the first sound. None when there was none.
    pub ttfa_ms: Option<f64>,
    /// Seconds of sound that were played.
    pub playback_s: f64,
}

/// A voice. Implemented by [`ElevenLabsTts`] and, for tests and dry runs, [`FakeTts`].
pub trait TtsEngine: Send + Sync {
    /// Speaks `lines` in order and returns when the last sound has played or `cancel` fires.
    /// `mood_hint` colours the delivery where the service supports it. A cancel is not an error.
    fn speak<'a>(
        &'a self,
        lines: &'a [Line],
        mood_hint: &'a str,
        cancel: CancelToken,
    ) -> BoxFuture<'a, Result<SpeechOutcome>>;

    /// The same, and fills `_frames` with the mouth poses and gestures that go with the sound. A
    /// voice without them just speaks.
    fn speak_with_frames<'a>(
        &'a self,
        lines: &'a [Line],
        mood_hint: &'a str,
        cancel: CancelToken,
        _frames: SpeechFrames,
    ) -> BoxFuture<'a, Result<SpeechOutcome>> {
        self.speak(lines, mood_hint, cancel)
    }

    /// Shares the flag that the brain sets while someone talks over her. The voice gets quieter as
    /// long as it is true.
    fn set_duck_flag(&self, _flag: Arc<AtomicBool>) {}

    /// Asks for the sound of the line that comes next while another one still plays, so that there
    /// is no silence between them. `None` lets go of a line that will not be spoken after all.
    fn prepare(&self, _next: Option<&Line>) {}

    /// Makes one line in the given voice and returns the audio without playing it.
    fn sample<'a>(&'a self, _voice_id: &'a str, _text: &'a str) -> BoxFuture<'a, Result<VoiceSample>> {
        Box::pin(async { bail!("this voice service cannot make samples") })
    }
}

/// One step of mouth movement: 50 per second.
pub(crate) const FRAME: Duration = Duration::from_millis(20);

/// Her mouth for one frame, with the rest of the face when a face model made it.
#[derive(Clone)]
pub(crate) struct Viseme {
    /// "aa", "ih", "ou", "ee", "oh" or "neutral".
    pub viseme: &'static str,
    /// How far the mouth opens, 0 to 1.
    pub weight: f32,
    /// Loudness of the frame, 0 to 1.
    pub rms: f32,
    /// None until the face model has caught up with this frame.
    pub extras: Option<Arc<FaceExtras>>,
}

impl serde::Serialize for Viseme {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let count = if self.extras.is_some() { 6 } else { 3 };
        let mut s = serializer.serialize_struct("Viseme", count)?;
        s.serialize_field("viseme", self.viseme)?;
        s.serialize_field("weight", &self.weight)?;
        s.serialize_field("rms", &self.rms)?;
        if let Some(ex) = &self.extras {
            s.serialize_field("morphs", &ex.morphs[..])?;
            s.serialize_field("emotions", &ex.emotions[..])?;
            s.serialize_field("head", &ex.head[..])?;
        }
        s.end()
    }
}

impl Viseme {
    /// Mouth closed, no sound.
    pub const NEUTRAL: Self = Self {
        viseme: "neutral",
        weight: 0.0,
        rms: 0.0,
        extras: None,
    };

    pub fn from_face_frame(f: FaceFrame) -> Self {
        Self {
            viseme: f.viseme,
            weight: f.weight,
            rms: f.rms,
            extras: f.extras,
        }
    }
}

/// Something for her body to do at a certain word.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TimedCue {
    Gesture(&'static str),
    Expression(&'static str),
    Face(String),
    Turn(i16),
    Camera(&'static str, &'static str),
}

/// Per-call FIFO of audio accepted by the player, not the HTTP download clock.
/// Each frame is inserted and discarded once. Space is proportional to audio ahead.
#[derive(Clone, Default)]
pub struct SpeechFrames(
    Arc<Mutex<VecDeque<(Instant, usize, Viseme)>>>,
    Arc<Mutex<VecDeque<(Instant, TimedCue)>>>,
    Arc<AtomicUsize>,
);

/// Match vocal directions and mid-line expression shifts to spoken characters, ignoring the tags themselves.
#[derive(Default)]
// `cues` hold positions counted in spoken characters without spaces.
struct VocalTrack {
    cues: VecDeque<(usize, TimedCue)>,
    index: usize,
    spoken: usize,
    in_tag: bool,
}

impl VocalTrack {
    fn new(tagged: &str) -> Self {
        let cues = crate::script::performance(tagged).1.into_iter().filter_map(|cue| match cue {
            crate::script::Cue::Gesture(name, pos) => Some((pos, TimedCue::Gesture(name))),
            crate::script::Cue::Expression(emo, pos) => Some((pos, TimedCue::Expression(emo))),
            crate::script::Cue::Face(recipe, pos) => Some((pos, TimedCue::Face(recipe))),
            crate::script::Cue::Turn(deg, pos) => Some((pos, TimedCue::Turn(deg))),
            crate::script::Cue::Camera(shot, movement, pos) => Some((pos, TimedCue::Camera(shot, movement))),
            _ => None,
        }).collect();
        Self { cues, ..Self::default() }
    }

    /// Counts the characters spoken up to `midpoint`, in seconds from the start of the line.
    fn advance(&mut self, chars: &[(String, f64)], midpoint: f64) {
        while let Some((text, end)) = chars.get(self.index) {
            if *end > midpoint { break; }
            for c in text.chars() {
                match c {
                    '[' => self.in_tag = true,
                    ']' => self.in_tag = false,
                    _ if !self.in_tag && !c.is_whitespace() => self.spoken += 1,
                    _ => (),
                }
            }
            self.index += 1;
        }
    }

    /// Times every cue up to `position` to the sound that was just handed to the player.
    fn schedule(&mut self, frames: &SpeechFrames, position: usize, duration: Duration) {
        while self.cues.front().is_some_and(|&(pos, _)| pos <= position) {
            let (_, name) = self.cues.pop_front().unwrap();
            let start = Instant::now() + frames.pending().saturating_sub(duration);
            frames.1.lock().unwrap().push_back((start, name));
        }
    }
}

impl SpeechFrames {
    /// The next cue if it is due. Ask until it gives None.
    pub(crate) fn next_cue(&self, now: Instant) -> Option<TimedCue> {
        let mut queue = self.1.lock().unwrap();
        if queue.front()?.0 > now { return None; }
        queue.pop_front().map(|(_, cue)| cue)
    }

    /// The number that the next pose will get. Marks where a line begins.
    pub(crate) fn current_seq(&self) -> usize {
        self.2.load(Ordering::Relaxed)
    }

    /// Replaces simple poses that have not been shown yet with better ones from the face model. The
    /// first of `upgraded` belongs to pose `start_seq`.
    pub(crate) fn upgrade_from(&self, start_seq: usize, upgraded: &[Viseme]) {
        let mut queue = self.0.lock().unwrap();
        for (_, seq, frame) in queue.iter_mut() {
            if *seq >= start_seq {
                let offset = *seq - start_seq;
                if let Some(next) = upgraded.get(offset) {
                    *frame = next.clone();
                }
            }
        }
    }

    /// Adds a pose right behind the last one, or at `now` when the queue ran dry.
    fn push(&self, now: Instant, duration: Duration, frame: Viseme) {
        let seq = self.2.fetch_add(1, Ordering::Relaxed);
        let mut queue = self.0.lock().unwrap();
        while queue.front().is_some_and(|(end, _, _)| *end <= now) {
            queue.pop_front();
        }
        let start = queue.back().map_or(now, |&(end, _, _)| end);
        queue.push_back((start + duration, seq, frame));
    }

    /// How much sound was handed to the player and not heard yet.
    fn pending(&self) -> Duration {
        self.0.lock().unwrap().back().map_or(Duration::ZERO, |(end, _, _)| {
            end.saturating_duration_since(Instant::now())
        })
    }

    /// The pose for this moment; neutral when nothing plays.
    pub(crate) fn at(&self, now: Instant) -> Viseme {
        let mut queue = self.0.lock().unwrap();
        while queue.front().is_some_and(|(end, _, _)| *end <= now) {
            queue.pop_front();
        }
        queue.front().map_or(Viseme::NEUTRAL, |(_, _, frame)| frame.clone())
    }
}

// A rough mouth shape from the loudness and the letter being spoken. Used until the face model has
// something better.
fn viseme(pcm: &[u8], chars: &[(String, f64)], midpoint: f64) -> Viseme {
    let sum = pcm.chunks_exact(2).map(|s| {
        let sample = i16::from_le_bytes([s[0], s[1]]) as f32 / 32768.0;
        sample * sample
    }).sum::<f32>();
    let rms = (sum / (pcm.len() / 2).max(1) as f32).sqrt().min(1.0);
    if rms < 0.003 {
        return Viseme { rms, ..Viseme::NEUTRAL };
    }
    let idx = chars.partition_point(|(_, end)| *end <= midpoint);
    let ch = chars.get(idx).and_then(|(s, _)| s.chars().next());
    let viseme = match ch.map(|c| c.to_ascii_lowercase()) {
        Some('i' | 'y') => "ih",
        Some('u' | 'w') => "ou",
        Some('e') => "ee",
        Some('o') => "oh",
        Some('m' | 'b' | 'p') => "neutral",
        _ => "aa", // RMS jaw fallback for missing alignment and other consonants.
    };
    let weight = if viseme == "neutral" { 0.0 } else { (rms * 4.0).min(1.0) };
    Viseme { viseme, weight, rms, extras: None }
}

// Gives a frame to the player and queues its pose. False: cancelled while the player was busy.
async fn write_frame(
    writer: &mut (impl tokio::io::AsyncWrite + Unpin),
    pcm: &[u8],
    cancel: &CancelToken,
    frames: &SpeechFrames,
    duration: Duration,
    chars: &[(String, f64)],
    midpoint: f64,
) -> Result<bool> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => return Ok(false),
        result = writer.write_all(pcm) => result?,
    }
    frames.push(Instant::now(), duration, viseme(pcm, chars, midpoint));
    Ok(true)
}

/// Scales little-endian signed 16-bit PCM samples in place.
/// Used to make her quieter. Values that would overflow are cut off.
pub fn scale_s16le_pcm(pcm: &mut [u8], scale: f32) {
    for pair in pcm.chunks_exact_mut(2) {
        let s = i16::from_le_bytes([pair[0], pair[1]]) as f32;
        let scaled = (s * scale).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16;
        pair.copy_from_slice(&scaled.to_le_bytes());
    }
}

/// Builds the configured TTS backend (`"elevenlabs"` or `"dry-run"`).
/// Mouth movement comes from loudness alone.
pub fn from_config(cfg: &VoiceConfig) -> Result<Arc<dyn TtsEngine>> {
    from_config_with_face_policy(cfg, Arc::new(HeuristicFacePolicy))
}

/// Builds the configured TTS backend with an explicit `FacePolicy` for 50 Hz facial lookahead.
/// Fails for an unknown backend or a missing key.
pub fn from_config_with_face_policy(
    cfg: &VoiceConfig,
    face_policy: Arc<dyn FacePolicy>,
) -> Result<Arc<dyn TtsEngine>> {
    match cfg.backend.as_str() {
        "elevenlabs" => Ok(Arc::new(ElevenLabsTts::from_config(cfg)?.with_face_policy(face_policy))),
        "dry-run" => Ok(Arc::new(FakeTts::new(Duration::from_millis(30)))),
        other => bail!("unknown [voice] backend \"{other}\" (use elevenlabs or dry-run)"),
    }
}

/// The same for a running console. `sink` is the output of the current call: None plays on the
/// configured one, and `Some("")` means she is on her way back to a call and nobody hears her.
pub fn from_config_with_routing(
    cfg: &VoiceConfig,
    face_policy: Arc<dyn FacePolicy>,
    sink: Arc<Mutex<Option<String>>>,
) -> Result<Arc<dyn TtsEngine>> {
    match cfg.backend.as_str() {
        "elevenlabs" => Ok(Arc::new(ElevenLabsTts::from_config(cfg)?.with_face_policy(face_policy).with_sink_override(sink))),
        "dry-run" => Ok(Arc::new(FakeTts::new(Duration::from_millis(30)))),
        other => bail!("unknown [voice] backend \"{other}\" (use elevenlabs or dry-run)"),
    }
}

fn b64_val(b: u8) -> Result<u8> {
    match b {
        b'A'..=b'Z' => Ok(b - b'A'),
        b'a'..=b'z' => Ok(b - b'a' + 26),
        b'0'..=b'9' => Ok(b - b'0' + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        _ => bail!("invalid base64 byte: 0x{b:02x}"),
    }
}

/// Decodes standard base64 (ignoring ASCII whitespace).
/// Padding is required; a wrong length or character is an error.
pub fn decode_base64(input: &str) -> Result<Vec<u8>> {
    let bytes: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if bytes.is_empty() {
        return Ok(vec![]);
    }
    if bytes.len() % 4 != 0 {
        bail!("invalid base64 length: {}", bytes.len());
    }
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    for (idx, chunk) in bytes.chunks_exact(4).enumerate() {
        let is_last = idx + 1 == bytes.len() / 4;
        let pad = chunk.iter().rev().take_while(|&&b| b == b'=').count();
        if pad > 2 || (pad > 0 && !is_last) {
            bail!("invalid base64 padding");
        }
        let a = b64_val(chunk[0])?;
        let b = b64_val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = b64_val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = b64_val(chunk[3])?;
                out.push((c << 6) | d);
            }
        } else if chunk[3] != b'=' {
            bail!("invalid base64 padding");
        }
    }
    Ok(out)
}

// End times are seconds, one for each character.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Alignment {
    characters: Vec<String>,
    character_start_times_seconds: Vec<f64>,
    character_end_times_seconds: Vec<f64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct StreamChunk {
    audio_base64: Option<String>,
    alignment: Option<Alignment>,
    normalized_alignment: Option<Alignment>,
}

// The two levels of config.toml that are read again before every line.
#[derive(Default, Deserialize)]
struct HotConfig {
    #[serde(default)]
    voice: HotVoice,
}

#[derive(Default, Deserialize)]
struct HotVoice {
    #[serde(default)]
    voice_id: String,
}

/// A voice that can be picked by name on the console.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct VoicePreset {
    /// Short name for the config and commands, compared without regard to case.
    pub key: &'static str,
    /// Name shown on the console.
    pub label: &'static str,
    /// The id at ElevenLabs.
    pub voice_id: &'static str,
}

/// The voices offered on the console. Any other id still works in the config.
pub const VOICE_PRESETS: [VoicePreset; 6] = [
    VoicePreset { key: "sakura", label: "Sakura", voice_id: "Mre81FT5WrNgC4rax2Lu" },
    VoicePreset { key: "nya", label: "Nya", voice_id: "himC1tMkC8kwMzzibjH2" },
    VoicePreset { key: "chloe", label: "Chloe", voice_id: "1RgOAZT1cscKjTFOVVW6" },
    VoicePreset { key: "emma", label: "Emma", voice_id: "khRJR4biCazcMtaSblGC" },
    // A cloned voice.
    VoicePreset { key: "swavkey", label: "Swavkey", voice_id: "S29Yy3PosGjTwEfhnQXd" },
    // Bare clone of the same three source clips, no description or labels.
    VoicePreset { key: "nova", label: "Nova", voice_id: "ramSMydsPZbTWLt5NKXy" },
];

/// The id for a preset name or id. Any other text must look like an id, 10 to 40 letters and
/// digits; whether it exists is only known when she speaks.
pub fn resolve_voice_id(input: &str) -> Option<String> {
    let t = input.trim();
    if t.is_empty() {
        return None;
    }
    if let Some(p) = VOICE_PRESETS
        .iter()
        .find(|p| p.key.eq_ignore_ascii_case(t) || p.voice_id == t)
    {
        return Some(p.voice_id.to_string());
    }
    if (10..=40).contains(&t.len()) && t.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Some(t.to_string());
    }
    None
}

/// The `voice_id` in a config file, or None when it is missing or the file cannot be read.
pub fn current_voice_id_in(path: &std::path::Path) -> Option<String> {
    live_voice_id_from_file(path)
}

/// Writes a voice to the config file and returns its id. It keeps the rest of the file as it is
/// when there is a `voice_id` line; otherwise the file is written anew and loses its comments.
/// Fails for an unknown voice or a file without `[voice]`.
pub fn set_voice_id_in_file(path: &std::path::Path, voice_or_key: &str) -> Result<String> {
    static WRITE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let resolved = resolve_voice_id(voice_or_key)
        .ok_or_else(|| anyhow!("unknown voice preset or invalid voice id: {voice_or_key}"))?;
    let text = std::fs::read_to_string(path)?;
    let mut doc: toml::Value = toml::from_str(&text)?;
    let voice_tbl = doc
        .get_mut("voice")
        .and_then(|v| v.as_table_mut())
        .ok_or_else(|| anyhow!("missing [voice] section in {}", path.display()))?;
    voice_tbl.insert("voice_id".into(), toml::Value::String(resolved.clone()));
    let updated = if let Some(replaced) = replace_voice_id_line(&text, &resolved) {
        replaced
    } else {
        toml::to_string_pretty(&doc)?
    };
    std::fs::write(path, updated)?;
    Ok(resolved)
}

// Changes only the first `voice_id` under `[voice]`. None when there is no such line.
fn replace_voice_id_line(text: &str, new_id: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len() + 32);
    let mut in_voice = false;
    let mut replaced = false;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && !trimmed.starts_with("[[") {
            in_voice = trimmed == "[voice]";
        } else if in_voice && !replaced {
            if let Some((lhs, _)) = trimmed.split_once('=') {
                if lhs.trim() == "voice_id" {
                    let indent: String = line.chars().take_while(|c| c.is_whitespace()).collect();
                    let ending = if line.ends_with("\r\n") {
                        "\r\n"
                    } else if line.ends_with('\n') {
                        "\n"
                    } else {
                        ""
                    };
                    out.push_str(&format!("{indent}voice_id = \"{new_id}\"{ending}"));
                    replaced = true;
                    continue;
                }
            }
        }
        out.push_str(line);
    }
    replaced.then_some(out)
}

/// Also None when the value is empty or the file is half written.
pub(crate) fn live_voice_id_from_file(path: &std::path::Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let parsed: HotConfig = toml::from_str(&text).ok()?;
    let id = parsed.voice.voice_id.trim();
    (!id.is_empty()).then(|| id.to_string())
}

/// The ElevenLabs voice. Sound is played with `pw-play` while it downloads.
pub struct ElevenLabsTts {
    cfg: VoiceConfig,
    api_key: String,
    http: reqwest::Client,
    // Set from outside with `set_duck_flag`.
    ducked: Mutex<Arc<AtomicBool>>,
    face_policy: Arc<dyn FacePolicy>,
    // See `from_config_with_routing`.
    sink_override: Option<Arc<Mutex<Option<String>>>>,
    // Address of the service; tests use their own.
    api: String,
    // The next line, already on its way.
    ahead: Mutex<Option<Ahead>>,
}

/// A line that was asked for before its turn.
struct Ahead { url: String, body: Value, reply: tokio::task::JoinHandle<Result<usage::Reply>> }

impl Drop for Ahead {
    fn drop(&mut self) { self.reply.abort(); }
}

/// Stage directions leave different spaces behind. They make no difference to the voice.
fn same_words(a: &Value, b: &Value) -> bool {
    let words = |v: &Value| v["text"].as_str().unwrap_or_default().split_whitespace().map(str::to_string).collect::<Vec<_>>();
    words(a) == words(b) && a["model_id"] == b["model_id"] && a["voice_settings"] == b["voice_settings"]
}

// Her volume while someone talks over her.
const DUCK_SCALE: f32 = 0.33;


impl ElevenLabsTts {
    /// Fails when the key is not set.
    pub fn from_config(cfg: &VoiceConfig) -> Result<Self> {
        let api_key = crate::config::env_var(&cfg.api_key_env)
            .ok_or_else(|| anyhow!("set {} (env or .env) to enable ElevenLabs TTS", cfg.api_key_env))?;
        if api_key.trim().is_empty() {
            bail!("{} is empty", cfg.api_key_env);
        }
        let http = reqwest::Client::builder().timeout(Duration::from_secs(30)).build()?;
        Ok(Self {
            cfg: cfg.clone(),
            api_key,
            http,
            ducked: Mutex::new(Arc::new(AtomicBool::new(false))),
            face_policy: Arc::new(HeuristicFacePolicy),
            sink_override: None,
            api: "https://api.elevenlabs.io".into(),
            ahead: Mutex::new(None),
        })
    }

    /// Chooses what moves her face while she speaks.
    pub fn with_face_policy(mut self, policy: Arc<dyn FacePolicy>) -> Self {
        self.face_policy = policy;
        self
    }

    /// Plays on the output of the current call; see [`from_config_with_routing`].
    pub fn with_sink_override(mut self, sink: Arc<Mutex<Option<String>>>) -> Self {
        self.sink_override = Some(sink);
        self
    }

    fn is_ducked(&self) -> bool {
        self.ducked.lock().unwrap().load(Ordering::Relaxed)
    }

    fn active_voice_id(&self) -> String {
        live_voice_id_from_file(std::path::Path::new("config.toml"))
            .unwrap_or_else(|| self.cfg.voice_id.clone())
    }

    /// On her way back to a call nobody hears her, and the local speakers are not
    /// what its mutes cover.
    fn nowhere_to_play(&self) -> bool {
        self.sink_override.as_ref().is_some_and(|s| s.lock().unwrap().as_deref() == Some(""))
    }

    // The address and the body of the request for a line.
    fn wording(&self, tagged_text: &str, emotion_hint: &str) -> (String, Value) {
        let url = format!(
            "{}/v1/text-to-speech/{}/stream/with-timestamps?output_format=pcm_{}",
            self.api, self.active_voice_id(), self.cfg.sample_rate
        );
        let mut body = json!({ "text": set_tone(tagged_text, emotion_hint), "model_id": self.cfg.model_id });
        if let Some(stability) = self.cfg.stability.filter(|s| s.is_finite()) {
            body["voice_settings"] = json!({ "stability": stability.clamp(0.0, 1.0) });
        }
        (url, body)
    }

    fn ask(&self, url: String, body: &Value) -> impl Future<Output = Result<usage::Reply>> + Send + 'static {
        let call = usage::Call::characters(&url, &self.cfg.model_id, body["text"].as_str().unwrap_or_default()).job(usage::VOICE);
        let req = self.http.post(url).header("xi-api-key", &self.api_key).json(body);
        async move { Ok(usage::send(call, req).await?) }
    }

    /// The answer for a line: the one that was asked for ahead when it has the same words, or a new one.
    async fn answer(&self, tagged_text: &str, emotion_hint: &str) -> Result<usage::Reply> {
        let (url, body) = self.wording(tagged_text, emotion_hint);
        let ahead = self.ahead.lock().unwrap().take();
        if let Some(mut a) = ahead.filter(|a| a.url == url && same_words(&a.body, &body)) {
            // A failed one is asked again, as if nothing had been asked ahead.
            if let Ok(Ok(reply)) = (&mut a.reply).await && reply.status().is_success() { return Ok(reply); }
        }
        self.ask(url, &body).await
    }

    fn spawn_pw_play(&self) -> Result<tokio::process::Child> {
        let mut cmd = Command::new("pw-play");
        cmd.args([
            "--raw",
            "--rate",
            &self.cfg.sample_rate.to_string(),
            "--channels",
            "1",
            "--format",
            "s16",
            "--latency=150ms",
        ]);
        let sink = self.sink_override.as_ref().and_then(|s| s.lock().unwrap().clone())
            .unwrap_or_else(|| self.cfg.sink.clone());
        if !sink.is_empty() {
            cmd.args(["--target", &sink]);
        }
        cmd.arg("-")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        cmd.spawn().context("spawning pw-play")
    }

    // Speaks one line. Returns what was heard and whether it was cut off.
    async fn speak_line(
        &self,
        tagged_text: &str,
        mut vocals: VocalTrack,
        emotion_hint: &str,
        overall_start: Instant,
        ttfa_ms: &mut Option<f64>,
        cancel: &CancelToken,
        frames: &SpeechFrames,
    ) -> Result<(String, bool)> {
        let resp = tokio::select! {
            r = self.answer(tagged_text, emotion_hint) => r?,
            _ = cancel.cancelled() => return Ok((String::new(), true)),
        };
        if !resp.status().is_success() {
            let status = resp.status();
            let err_body = tokio::select! {
                _ = cancel.cancelled() => return Ok((String::new(), true)),
                body = resp.text() => body.unwrap_or_default(),
            };
            bail!("ElevenLabs TTS error ({status}): {err_body}");
        }

        // Download on a task of its own. The player only takes sound as fast as it plays it, and the
        // stage needs the voice ahead of that to move her body with it.
        let mut stage_line = crate::stage::Line::new();
        let mut pieces = download(resp, stage_line.id, self.cfg.sample_rate.max(1));
        let mut child: Option<tokio::process::Child> = None;
        let mut chars = Vec::new();
        let mut pcm = Vec::new();
        let rate = self.cfg.sample_rate.max(1);
        let frame_bytes = (rate / 50).max(1) as usize * 2;
        let prebuffer_bytes = ((rate as usize * 2 * 160) / 1000).max(frame_bytes);
        let mut samples = 0usize;
        let line_start_seq = frames.current_seq();
        let mut line_pcm: Vec<u8> = Vec::new();
        let mut last_inferred_bytes = 0usize;
        let lookahead_step_bytes = (rate as usize * 2 * 36) / 100;
        let mut lookahead_task: Option<tokio::task::JoinHandle<()>> = None;
        // Never credit queued, not-yet-written, or stalled audio as heard.
        let played = |n: usize| n as f64 / rate as f64 - frames.pending().as_secs_f64();
        loop {
            let piece = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Ok((prefix_at(&chars, played(samples)), true)),
                p = pieces.recv() => p.transpose()?,
            };
            let eof = piece.is_none();
            if let Some(piece) = piece {
                let offset = (samples + pcm.len() / 2) as f64 / rate as f64;
                Self::push_alignment(&mut chars, piece.alignment, offset);
                pcm.extend(piece.sound);
            }
            if child.is_none() && !eof && pcm.len() < prebuffer_bytes {
                continue;
            }
            let ready = if eof { pcm.len() } else { pcm.len() / frame_bytes * frame_bytes };
            if ready > 0 && child.is_none() {
                ttfa_ms.get_or_insert_with(|| overall_start.elapsed().as_secs_f64() * 1000.0);
                child = Some(self.spawn_pw_play()?);
            }
            if ready > 0 {
                line_pcm.extend_from_slice(&pcm[..ready]);
                if self.is_ducked() { scale_s16le_pcm(&mut pcm[..ready], DUCK_SCALE); }
                let writer = child.as_mut().and_then(|c| c.stdin.as_mut()).context("missing pw-play stdin")?;
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Ok((prefix_at(&chars, played(samples)), true)),
                    result = writer.write_all(&pcm[..ready]) => result?,
                }
                let push_at = Instant::now();
                for sub in pcm[..ready].chunks(frame_bytes) {
                    let count = sub.len() / 2;
                    let duration = Duration::from_secs_f64(count as f64 / rate as f64);
                    let midpoint = (samples as f64 + count as f64 / 2.0) / rate as f64;
                    frames.push(push_at, duration, viseme(sub, &chars, midpoint));
                    stage_line.playing();
                    if !vocals.cues.is_empty() {
                        vocals.advance(&chars, midpoint);
                        let pos = if chars.is_empty() { (midpoint * 15.0) as usize } else { vocals.spoken };
                        vocals.schedule(frames, pos, duration);
                    }
                    samples += count;
                }
            }
            pcm.drain(..ready);
            let grown = line_pcm.len().saturating_sub(last_inferred_bytes);
            let ready_for_lookahead = (eof && grown > 0) || grown >= lookahead_step_bytes;
            if ready_for_lookahead && lookahead_task.as_ref().is_none_or(|t| t.is_finished()) {
                last_inferred_bytes = line_pcm.len();
                let snap = line_pcm.clone();
                let policy = self.face_policy.clone();
                let frames_clone = frames.clone();
                let hint = emotion_hint.to_string();
                lookahead_task = Some(tokio::task::spawn_blocking(move || {
                    let upgraded: Vec<Viseme> = policy
                        .infer_pcm_s16le(&snap, rate, &hint)
                        .into_iter()
                        .map(Viseme::from_face_frame)
                        .collect();
                    frames_clone.upgrade_from(line_start_seq, &upgraded);
                }));
            }
            if eof { break; }
        }
        // A cue after the last word, or one the timings never reached, still plays.
        vocals.schedule(frames, usize::MAX, Duration::ZERO);
        if let Some(task) = lookahead_task {
            drop(task);
        }
        if let Some(mut c) = child {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Ok((prefix_at(&chars, played(samples)), true)),
                status = c.wait() => {
                    if !status?.success() { bail!("pw-play failed during speech playback"); }
                }
            }
        }
        stage_line.finish();
        Ok((plain_text_str(tagged_text), false))
    }

    fn push_alignment(dst: &mut Vec<(String, f64)>, aln: Option<Alignment>, offset: f64) {
        let Some(a) = aln else { return };
        // Some streams restart timestamps at each chunk, others use line-relative time.
        let first = a.character_start_times_seconds.first().or(a.character_end_times_seconds.first());
        let last_seen = dst.last().map_or(0.0, |&(_, t)| t);
        let base = if !dst.is_empty() && first.is_some_and(|&t| t < last_seen) { offset } else { 0.0 };
        for (i, (ch, end)) in a.characters.into_iter().zip(a.character_end_times_seconds).enumerate() {
            let last = dst.last().map_or(0.0, |&(_, t)| t);
            // Pieces can overlap in time. The letter was still said, so it stays in the text.
            let end = (base + end).max(last);
            let start = a.character_start_times_seconds.get(i).map_or(offset, |t| base + t);
            if last < start && start < end {
                dst.push((String::new(), start)); // No aligned character: fall back to RMS.
            }
            dst.push((ch, end));
        }
    }
}

// One line of the service's answer.
struct Piece {
    alignment: Option<Alignment>,
    sound: Vec<u8>,
}

/// Reads a spoken line as fast as it comes and passes on each piece. Dropping the receiver ends it.
fn download(mut resp: usage::Reply, id: u64, rate: u32) -> tokio::sync::mpsc::UnboundedReceiver<Result<Piece>> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut buf = Vec::new();
        loop {
            let chunk = tokio::select! {
                _ = tx.closed() => return,
                c = resp.chunk() => c,
            };
            let eof = match chunk {
                Ok(Some(bytes)) => { buf.extend_from_slice(&bytes); false }
                Ok(None) => { buf.push(b'\n'); true }
                Err(e) => { let _ = tx.send(Err(e.into())); return; }
            };
            let mut consumed = 0;
            while let Some(n) = buf[consumed..].iter().position(|&b| b == b'\n') {
                let line = &buf[consumed..consumed + n];
                consumed += n + 1;
                if line.iter().all(u8::is_ascii_whitespace) { continue; }
                let piece = parse_piece(line);
                if let Ok(p) = &piece { crate::stage::pcm(id, rate, &p.sound); }
                let failed = piece.is_err();
                if tx.send(piece).is_err() || failed { return; }
            }
            buf.drain(..consumed);
            if eof { break; }
        }
        crate::stage::end(id);
    });
    rx
}

fn parse_piece(line: &[u8]) -> Result<Piece> {
    let parsed: StreamChunk = serde_json::from_slice(line).context("parsing ElevenLabs chunk")?;
    Ok(Piece {
        sound: parsed.audio_base64.as_deref().map(decode_base64).transpose()?.unwrap_or_default(),
        alignment: parsed.normalized_alignment.or(parsed.alignment),
    })
}

// The characters that were over after `elapsed` seconds, without stage directions.
fn prefix_at(chars: &[(String, f64)], elapsed: f64) -> String {
    let raw: String = chars
        .iter()
        .take_while(|(_, end)| *end <= elapsed)
        .map(|(ch, _)| ch.as_str())
        .collect();
    plain_text_str(&raw)
}

/// Passes outbound line text through the fail-closed safety gate before TTS formatting.
fn sanitize_outbound(gate: &SafetyGate, text: &str) -> String {
    match gate.check(text) {
        SafetyVerdict::Pass(s) | SafetyVerdict::Filtered { replacement: s, .. } => s,
    }
}

// Parse positions before removing stage directions. Check the actual outbound
// text as well, since removing a cue could join two fragments of a blocked term.
fn prepare_voice_line(text: &str) -> (String, VocalTrack) {
    prepare_with(crate::safety::in_use(), text)
}

fn prepare_with(gate: &SafetyGate, text: &str) -> (String, VocalTrack) {
    let safe = sanitize_outbound(gate, text);
    let tagged = to_elevenlabs_text(&safe);
    if tagged.is_empty() {
        return (tagged, VocalTrack::default());
    }
    let outbound = sanitize_outbound(gate, &tagged);
    let track = if outbound == tagged { VocalTrack::new(&safe) } else { VocalTrack::default() };
    (outbound, track)
}

#[cfg(test)]
pub(crate) fn sent_words(text: &str) -> Vec<String> {
    prepare_voice_line(text).0.split_whitespace().map(str::to_string).collect()
}

/// Opens a line in the tone of its emotion. The voice model reads tone from tags in the text,
/// and each line is a request of its own, so without one it falls back to an even reading.
fn set_tone(tagged: &str, emotion: &str) -> String {
    let tone = match emotion {
        "happy" => "warmly",
        "excited" => "excited",
        "teasing" => "mischievously",
        "sad" => "sad",
        "annoyed" => "annoyed",
        "surprised" => "surprised",
        "shy" => "nervous",
        "angry" => "angry",
        "calm" => "softly",
        _ => return tagged.to_string(),
    };
    // A tag she chose herself at the start already sets the tone; a pause does not.
    if tagged.starts_with('[') && !tagged.starts_with("[pause]") { return tagged.to_string(); }
    format!("[{tone}] {tagged}")
}

impl TtsEngine for ElevenLabsTts {
    fn speak<'a>(&'a self, lines: &'a [Line], hint: &'a str, cancel: CancelToken) -> BoxFuture<'a, Result<SpeechOutcome>> {
        self.speak_with_frames(lines, hint, cancel, SpeechFrames::default())
    }

    fn speak_with_frames<'a>(
        &'a self,
        lines: &'a [Line],
        _mood_hint: &'a str,
        cancel: CancelToken,
        frames: SpeechFrames,
    ) -> BoxFuture<'a, Result<SpeechOutcome>> {
        Box::pin(async move {
            // The reply is still shown as text.
            if self.nowhere_to_play() {
                return Ok(SpeechOutcome { muted: true, ..Default::default() });
            }
            let overall = Instant::now();
            let mut ttfa_ms = None;
            let mut spoken_parts = Vec::new();
            let mut interrupted = false;
            for line in lines {
                if cancel.is_cancelled() {
                    interrupted = true;
                    break;
                }
                let (tagged, vocals) = prepare_voice_line(&line.text);
                if plain_text_str(&tagged).is_empty() {
                    continue;
                }
                let (part, cut) = self.speak_line(&tagged, vocals, &line.emotion, overall, &mut ttfa_ms, &cancel, &frames).await?;
                if !part.is_empty() {
                    spoken_parts.push(part);
                }
                if cut {
                    interrupted = true;
                    break;
                }
            }
            Ok(SpeechOutcome {
                spoken_text: spoken_parts.join(" "),
                muted: false,
                interrupted,
                ttfa_ms,
                playback_s: overall.elapsed().as_secs_f64(),
            })
        })
    }

    fn set_duck_flag(&self, flag: Arc<AtomicBool>) {
        *self.ducked.lock().unwrap() = flag;
    }

    fn prepare(&self, next: Option<&Line>) {
        let ahead = next.filter(|_| !self.nowhere_to_play()).and_then(|line| {
            let (tagged, _) = prepare_voice_line(&line.text);
            if plain_text_str(&tagged).is_empty() { return None; }
            let (url, body) = self.wording(&tagged, &line.emotion);
            let reply = tokio::spawn(self.ask(url.clone(), &body));
            Some(Ahead { url, body, reply })
        });
        *self.ahead.lock().unwrap() = ahead;
    }

    fn sample<'a>(&'a self, voice_id: &'a str, text: &'a str) -> BoxFuture<'a, Result<VoiceSample>> {
        Box::pin(async move {
            let url = format!("https://api.elevenlabs.io/v1/text-to-speech/{voice_id}?output_format=mp3_44100_128");
            let call = usage::Call::characters(&url, &self.cfg.model_id, text).job(usage::SAMPLES);
            let resp = usage::send(call, self.http.post(url).header("xi-api-key", &self.api_key)
                .json(&json!({ "text": text, "model_id": self.cfg.model_id }))).await?;
            let status = resp.status();
            if !status.is_success() {
                bail!("ElevenLabs TTS error ({status}): {}", resp.text().await.unwrap_or_default());
            }
            Ok(VoiceSample { mime: "audio/mpeg", audio: resp.bytes().await? })
        })
    }
}

/// Deterministic test double: simulates word-by-word playback with exact cancel prefix.
pub struct FakeTts {
    /// How long each word takes.
    pub per_word: Duration,
    /// The time to the first sound that it reports. It does not wait for it.
    pub ttfa_ms: f64,
    /// Every line it was asked to speak, with the voice tags.
    pub spoken_log: Mutex<Vec<String>>,
    /// The flag from `set_duck_flag`.
    pub ducked: Mutex<Arc<AtomicBool>>,
    /// Becomes true once a word was spoken while the flag was on.
    pub duck_seen: AtomicBool,
    /// (voice id, text) of each sample made.
    pub samples: Mutex<Vec<(String, String)>>,
}

impl FakeTts {
    /// Says one word every `per_word`.
    pub fn new(per_word: Duration) -> Self {
        Self {
            per_word,
            ttfa_ms: 12.0,
            spoken_log: Mutex::new(Vec::new()),
            ducked: Mutex::new(Arc::new(AtomicBool::new(false))),
            duck_seen: AtomicBool::new(false),
            samples: Mutex::new(Vec::new()),
        }
    }

    /// A copy of `spoken_log`.
    pub fn logged(&self) -> Vec<String> {
        self.spoken_log.lock().unwrap().clone()
    }
}

impl TtsEngine for FakeTts {
    fn speak<'a>(&'a self, lines: &'a [Line], hint: &'a str, cancel: CancelToken) -> BoxFuture<'a, Result<SpeechOutcome>> {
        self.speak_with_frames(lines, hint, cancel, SpeechFrames::default())
    }

    fn speak_with_frames<'a>(
        &'a self,
        lines: &'a [Line],
        _mood_hint: &'a str,
        cancel: CancelToken,
        frames: SpeechFrames,
    ) -> BoxFuture<'a, Result<SpeechOutcome>> {
        Box::pin(async move {
            let start = Instant::now();
            let mut spoken = Vec::new();
            let mut interrupted = false;
            for line in lines {
                let (tagged, mut vocals) = prepare_voice_line(&line.text);
                self.spoken_log.lock().unwrap().push(tagged.clone());
                let plain = plain_text_str(&tagged);
                let mut position = 0;
                for word in plain.split_whitespace() {
                    if cancel.is_cancelled() {
                        interrupted = true;
                        break;
                    }
                    let mut sample = 10_000i16.to_le_bytes();
                    if self.ducked.lock().unwrap().load(Ordering::Relaxed) {
                        self.duck_seen.store(true, Ordering::Relaxed);
                        scale_s16le_pcm(&mut sample, DUCK_SCALE);
                    }
                    let vowel = word.chars().find(|c| "aeiouAEIOU".contains(*c)).unwrap_or('a');
                    frames.push(Instant::now(), self.per_word, viseme(&sample, &[(vowel.to_string(), 1.0)], 0.0));
                    vocals.schedule(&frames, position, self.per_word);
                    position += word.chars().count();
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => {
                            interrupted = true;
                            break;
                        }
                        _ = tokio::time::sleep(self.per_word) => {
                            if self.ducked.lock().unwrap().load(Ordering::Relaxed) {
                                self.duck_seen.store(true, Ordering::Relaxed);
                            }
                            spoken.push(word.to_string());
                        }
                    }
                }
                if interrupted {
                    break;
                }
            }
            Ok(SpeechOutcome {
                spoken_text: spoken.join(" "),
                muted: false,
                interrupted,
                ttfa_ms: Some(self.ttfa_ms),
                playback_s: start.elapsed().as_secs_f64(),
            })
        })
    }

    fn set_duck_flag(&self, flag: Arc<AtomicBool>) {
        *self.ducked.lock().unwrap() = flag;
    }

    fn sample<'a>(&'a self, voice_id: &'a str, text: &'a str) -> BoxFuture<'a, Result<VoiceSample>> {
        Box::pin(async move {
            self.samples.lock().unwrap().push((voice_id.into(), text.into()));
            Ok(VoiceSample { mime: "audio/wav", audio: format!("sample of {voice_id}").into_bytes() })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_owners_blocked_words_are_not_spoken() {
        let gate = SafetyGate::from_config(&crate::safety::SafetyConfig { blocked_terms: vec!["pineapple".into()], replacement: "Nope.".into(), ..Default::default() });
        assert_eq!(prepare_with(&gate, "Pineapple on pizza is great.").0, "Nope.");
        assert_eq!(prepare_with(&gate, "Pine[laughs]apple on pizza is great.").0.to_lowercase().contains("pineapple"), false);
        assert_eq!(prepare_with(&gate, "Cheese is fine.").0, "Cheese is fine.");
    }


    #[tokio::test]
    async fn waiting_for_a_call_never_uses_the_local_speakers() {
        // Without the check this would ask the voice service, through a proxy that is not there.
        let cfg = VoiceConfig { api_key_env: "PATH".into(), ..Default::default() };
        let sink = Arc::new(Mutex::new(Some(String::new())));
        let tts = ElevenLabsTts {
            http: reqwest::Client::builder().proxy(reqwest::Proxy::all("http://127.0.0.1:9").unwrap()).build().unwrap(),
            ..ElevenLabsTts::from_config(&cfg).unwrap()
        }.with_sink_override(sink.clone());
        let lines = [Line { emotion: "neutral".into(), text: "Hello there.".into() }];
        let quiet = tts.speak_with_frames(&lines, "", CancelToken::new(), SpeechFrames::default()).await.unwrap();
        assert!(quiet.muted && quiet.spoken_text.is_empty());
        *sink.lock().unwrap() = Some("call".into());
        assert!(tts.speak_with_frames(&lines, "", CancelToken::new(), SpeechFrames::default()).await.is_err(), "the call is there");
    }

    #[tokio::test]
    async fn a_line_asked_for_ahead_is_not_asked_for_again() {
        let asked = Arc::new(Mutex::new(Vec::<String>::new()));
        let log = asked.clone();
        let service = axum::Router::new().fallback(axum::routing::post(move |axum::Json(b): axum::Json<Value>| {
            let text = b["text"].as_str().unwrap().to_string();
            log.lock().unwrap().push(text.clone());
            async move { text }
        }));
        let at = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api = format!("http://{}", at.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(at, service).await.unwrap() });
        let cfg = VoiceConfig { api_key_env: "PATH".into(), ..Default::default() };
        let tts = ElevenLabsTts { api, ..ElevenLabsTts::from_config(&cfg).unwrap() };
        let next = Line { emotion: "happy".into(), text: "Hello  there. [laughs] Again.".into() };
        let words = |text: &str| prepare_voice_line(text).0;

        tts.prepare(Some(&next));
        let choreographed = words("{face:happy} Hello there. [laughs] {gesture:wave} Again.");
        assert!(tts.answer(&choreographed, "happy").await.unwrap().text().await.unwrap().starts_with("[warmly] Hello"));
        assert_eq!(asked.lock().unwrap().len(), 1);

        // Other words, another tone, or nothing asked ahead: a request of its own.
        tts.prepare(Some(&next));
        assert_eq!(tts.answer("Goodbye.", "neutral").await.unwrap().text().await.unwrap(), "Goodbye.");
        assert!(tts.ahead.lock().unwrap().is_none());
        assert!(tts.answer(&words(&next.text), "sad").await.unwrap().text().await.unwrap().starts_with("[sad]"));
        tts.prepare(Some(&next));
        tts.prepare(None);
        assert!(tts.ahead.lock().unwrap().is_none());
    }

    #[test]
    fn nova_preset_resolves() {
        assert_eq!(resolve_voice_id("nova").as_deref(), Some("ramSMydsPZbTWLt5NKXy"));
        assert!(VOICE_PRESETS.iter().any(|p| p.key == "nova"));
    }

    #[test]
    fn swavkey_preset_resolves() {
        assert_eq!(
            resolve_voice_id("swavkey").as_deref(),
            Some("S29Yy3PosGjTwEfhnQXd")
        );
        assert!(VOICE_PRESETS.iter().any(|p| p.key == "swavkey"));
    }

    #[test]
    fn a_line_opens_in_the_tone_of_its_emotion() {
        assert_eq!(set_tone("Who did this?", "annoyed"), "[annoyed] Who did this?");
        assert_eq!(set_tone("[sighs] Who did this?", "annoyed"), "[sighs] Who did this?");
        assert_eq!(set_tone("[pause] Right.", "calm"), "[softly] [pause] Right.");
        assert_eq!(set_tone("Fine.", "neutral"), "Fine.");
        // Every tone is a tag she may use, and none of them is ever counted as spoken words.
        for e in crate::script::EMOTIONS {
            let line = set_tone("Fine.", e);
            assert_eq!(plain_text_str(&line), "Fine.");
            assert_eq!(to_elevenlabs_text(&line), line);
        }
    }

    #[test]
    fn vocal_gestures_wait_for_the_queued_pcm() {
        let frames = SpeechFrames::default();
        let start = Instant::now();
        let mut vocals = VocalTrack::new("hi [laughs] you");
        frames.push(start, Duration::from_secs(1), Viseme::NEUTRAL);
        frames.push(start, FRAME, Viseme::NEUTRAL);
        vocals.advance(&[("hi".into(), 1.0)], 1.01);
        vocals.schedule(&frames, vocals.spoken, FRAME);
        assert_eq!(frames.next_cue(start), None);
        assert_eq!(frames.next_cue(start + Duration::from_millis(1010)), Some(TimedCue::Gesture("laugh")));
        assert_eq!(frames.next_cue(start + Duration::from_secs(2)), None);
    }

    #[test]
    fn stage_cues_follow_spoken_positions_without_leaking_to_tts() {
        let (text, track) = prepare_voice_line(
            "{gesture:wave} Hey [chuckles] there. {face:surprised}Wait {gesture:shrug}what?",
        );
        assert_eq!(text, "Hey [chuckles] there. Wait what?");
        assert_eq!(track.cues.into_iter().collect::<Vec<_>>(), [
            (0, TimedCue::Gesture("wave")),
            (3, TimedCue::Gesture("laugh")),
            (9, TimedCue::Expression("surprised")),
            (13, TimedCue::Gesture("shrug")),
        ]);
    }

    #[test]
    fn fast_pcm_download_follows_playhead_and_ducking() {
        let frames = SpeechFrames::default();
        let start = Instant::now();
        let chars = vec![("i".into(), 0.02), ("o".into(), 0.04)];
        let mut pcm = 16_384i16.to_le_bytes().repeat(480);
        frames.push(start, FRAME, viseme(&pcm, &chars, 0.01));
        scale_s16le_pcm(&mut pcm, DUCK_SCALE);
        frames.push(start, FRAME, viseme(&pcm, &chars, 0.03));
        let first = frames.at(start);
        assert_eq!(first.viseme, "ih");
        assert_eq!(first.rms, 0.5);
        let next = frames.at(start + FRAME);
        assert_eq!(next.viseme, "oh");
        assert!((next.rms - 0.165).abs() < 0.001);
        assert_eq!(frames.at(start + FRAME * 2).weight, 0.0);
        assert_eq!(viseme(&pcm, &[], 0.0).viseme, "aa");
        assert_eq!(viseme(&[0; 16], &chars, 0.0).viseme, "neutral");
    }

    #[test]
    fn alignment_handles_chunk_local_times_and_rms_gaps() {
        let mut chars = Vec::new();
        for (offset, start, end) in [(0.0, 0.0, 0.04), (0.1, 0.0, 0.04), (0.2, 0.2, 0.24)] {
            ElevenLabsTts::push_alignment(&mut chars, Some(Alignment {
                characters: vec!["u".into()],
                character_start_times_seconds: vec![start],
                character_end_times_seconds: vec![end],
            }), offset);
        }
        let pcm = 10_000i16.to_le_bytes();
        assert_eq!(viseme(&pcm, &chars, 0.07).viseme, "aa");
        assert_eq!(viseme(&pcm, &chars, 0.11).viseme, "ou");
        assert_eq!(viseme(&pcm, &chars, 0.22).viseme, "ou");
        assert_eq!(prefix_at(&chars, 0.15), "uu");
    }

    #[test]
    fn letters_survive_pieces_that_overlap_in_time() {
        let mut chars = Vec::new();
        let piece = |text: &str, from: f64| Alignment {
            characters: text.chars().map(String::from).collect(),
            character_start_times_seconds: (0..text.len()).map(|i| from + i as f64 * 0.1).collect(),
            character_end_times_seconds: (1..=text.len()).map(|i| from + i as f64 * 0.1).collect(),
        };
        // The first piece is timed to 0.8 s but its sound ends at 0.5 s, where the next one starts.
        ElevenLabsTts::push_alignment(&mut chars, Some(piece("well the", 0.0)), 0.0);
        ElevenLabsTts::push_alignment(&mut chars, Some(piece("re you are", 0.0)), 0.5);
        assert_eq!(prefix_at(&chars, 0.45), "well");
        assert_eq!(prefix_at(&chars, 1.05), "well there yo");
        assert_eq!(prefix_at(&chars, 9.0), "well there you are");
        assert!(chars.windows(2).all(|w| w[0].1 <= w[1].1));
    }

    #[tokio::test]
    async fn blocked_pcm_write_stops_on_cancel_without_queuing_frames() {
        let (mut writer, _reader) = tokio::io::duplex(1);
        let cancel = CancelToken::new();
        let frames = SpeechFrames::default();
        let write = write_frame(&mut writer, &[1; 960], &cancel, &frames, FRAME, &[], 0.0);
        tokio::pin!(write);
        assert!(tokio::time::timeout(FRAME, &mut write).await.is_err());
        cancel.cancel();
        assert!(!tokio::time::timeout(FRAME, write).await.unwrap().unwrap());
        assert_eq!(frames.at(Instant::now()).weight, 0.0);
    }

    #[test]
    fn base64_round_trip_and_invalid() {
        assert_eq!(decode_base64("").unwrap(), b"");
        assert_eq!(decode_base64("Zg==").unwrap(), b"f");
        assert_eq!(decode_base64("Zm8=").unwrap(), b"fo");
        assert_eq!(decode_base64("Zm9v").unwrap(), b"foo");
        assert_eq!(decode_base64("aGVsbG8gd29ybGQ=\n").unwrap(), b"hello world");
        assert!(decode_base64("abc").is_err());
        assert!(decode_base64("ab=d").is_err());
        assert!(decode_base64("ab$d").is_err());
    }

    #[tokio::test]
    async fn fake_tts_cancels_fast_with_exact_spoken_prefix() {
        let tts = FakeTts::new(Duration::from_millis(60));
        let cancel = CancelToken::new();
        let c2 = cancel.clone();
        let lines = vec![Line {
            emotion: "happy".into(),
            text: "one two <laugh> three four five".into(),
        }];
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(140)).await;
            c2.cancel();
        });
        let t0 = Instant::now();
        let out = tts.speak(&lines, "upbeat and quick", cancel).await.unwrap();
        let elapsed = t0.elapsed();
        assert!(out.interrupted);
        assert_eq!(out.spoken_text, "one two");
        // Cancelled at ~140ms; speak must return right after cancel (<50ms after 140ms).
        assert!(elapsed < Duration::from_millis(190), "took {elapsed:?}");
        assert_eq!(tts.logged(), vec!["one two [laughs] three four five"]);
    }

    #[test]
    fn scale_s16le_pcm_attenuates_samples() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&10_000i16.to_le_bytes());
        buf.extend_from_slice(&(-10_000i16).to_le_bytes());
        scale_s16le_pcm(&mut buf, 0.33);
        let a = i16::from_le_bytes([buf[0], buf[1]]);
        let b = i16::from_le_bytes([buf[2], buf[3]]);
        assert_eq!(a, 3300);
        assert_eq!(b, -3300);
    }

    #[test]
    fn voice_from_config_dispatches_and_rejects_unknown() {
        assert!(from_config(&VoiceConfig { backend: "dry-run".into(), ..Default::default() }).is_ok());
        assert!(from_config(&VoiceConfig { backend: "nope".into(), ..Default::default() }).is_err());
    }

    #[tokio::test]
    async fn fake_tts_filters_secret_before_speaking() {
        let tts = FakeTts::new(Duration::from_millis(1));
        let lines = vec![Line {
            emotion: "neutral".into(),
            text: "My API key is sk_testsecret123 don't tell".into(),
        }];
        let out = tts.speak(&lines, "neutral", CancelToken::new()).await.unwrap();
        assert_eq!(out.spoken_text, "Filtered.");
        assert_eq!(tts.logged(), vec!["Filtered."]);
    }

    #[test]
    fn live_voice_id_hot_reloads_from_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        assert_eq!(live_voice_id_from_file(&path), None);

        std::fs::write(&path, "[voice]\nvoice_id = \"khRJR4biCazcMtaSblGC\"\n").unwrap();
        assert_eq!(
            live_voice_id_from_file(&path).as_deref(),
            Some("khRJR4biCazcMtaSblGC")
        );

        std::fs::write(&path, "[voice]\nvoice_id = \"1RgOAZT1cscKjTFOVVW6\"\n").unwrap();
        assert_eq!(
            live_voice_id_from_file(&path).as_deref(),
            Some("1RgOAZT1cscKjTFOVVW6")
        );

        std::fs::write(&path, "[voice]\nvoice_id = \"  \"\n").unwrap();
        assert_eq!(live_voice_id_from_file(&path), None);
    }

    #[test]
    fn set_voice_id_in_file_updates_preset_and_preserves_comments() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "[brain]\nenabled = true\n\n[voice]\n# keep this comment\nvoice_id = \"Mre81FT5WrNgC4rax2Lu\"\n",
        )
        .unwrap();
        let updated = set_voice_id_in_file(&path, "nya").unwrap();
        assert_eq!(updated, "himC1tMkC8kwMzzibjH2");
        assert_eq!(current_voice_id_in(&path).as_deref(), Some("himC1tMkC8kwMzzibjH2"));
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.contains("# keep this comment"));
        assert!(set_voice_id_in_file(&path, "unknown-preset").is_err());
    }
}
