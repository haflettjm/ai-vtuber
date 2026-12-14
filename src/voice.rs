//! Streaming TTS output: `TtsEngine` trait, ElevenLabs `eleven_v4_turbo` HTTP timestamped
//! streaming into `pw-play`, std-only base64 decoder, and `FakeTts` for tests.

use crate::harness::CancelToken;
use crate::safety::{SafetyGate, SafetyVerdict};
use crate::script::{plain_text_str, to_elevenlabs_text, Line};
use anyhow::{anyhow, bail, Context, Result};
use futures::future::BoxFuture;
use serde::Deserialize;
use serde_json::json;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VoiceConfig {
    pub enabled: bool,
    pub backend: String,
    pub api_key_env: String,
    pub voice_id: String,
    pub model_id: String,
    pub sample_rate: u32,
    pub sink: String,
    pub filler_after_ms: u64,
    pub filler_cooldown_s: f64,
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
            sample_rate: 24_000,
            sink: String::new(),
            filler_after_ms: 1800,
            filler_cooldown_s: 25.0,
            speaker_timeout_s: 10,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpeechOutcome {
    pub spoken_text: String,
    pub interrupted: bool,
    pub ttfa_ms: Option<f64>,
    pub playback_s: f64,
}

pub trait TtsEngine: Send + Sync {
    fn speak<'a>(
        &'a self,
        lines: &'a [Line],
        mood_hint: &'a str,
        cancel: CancelToken,
    ) -> BoxFuture<'a, Result<SpeechOutcome>>;

    fn set_duck_flag(&self, _flag: Arc<AtomicBool>) {}
}

/// Scales little-endian signed 16-bit PCM samples in place.
pub fn scale_s16le_pcm(pcm: &mut [u8], scale: f32) {
    for pair in pcm.chunks_exact_mut(2) {
        let s = i16::from_le_bytes([pair[0], pair[1]]) as f32;
        let scaled = (s * scale).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16;
        pair.copy_from_slice(&scaled.to_le_bytes());
    }
}

/// Builds the configured TTS backend (`"elevenlabs"` or `"dry-run"`).
pub fn from_config(cfg: &VoiceConfig) -> Result<Arc<dyn TtsEngine>> {
    match cfg.backend.as_str() {
        "elevenlabs" => Ok(Arc::new(ElevenLabsTts::from_config(cfg)?)),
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

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Alignment {
    characters: Vec<String>,
    character_end_times_seconds: Vec<f64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct StreamChunk {
    audio_base64: Option<String>,
    alignment: Option<Alignment>,
    normalized_alignment: Option<Alignment>,
}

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct VoicePreset {
    pub key: &'static str,
    pub label: &'static str,
    pub voice_id: &'static str,
}

pub const VOICE_PRESETS: [VoicePreset; 4] = [
    VoicePreset { key: "sakura", label: "Sakura", voice_id: "Mre81FT5WrNgC4rax2Lu" },
    VoicePreset { key: "nya", label: "Nya", voice_id: "himC1tMkC8kwMzzibjH2" },
    VoicePreset { key: "chloe", label: "Chloe", voice_id: "1RgOAZT1cscKjTFOVVW6" },
    VoicePreset { key: "emma", label: "Emma", voice_id: "khRJR4biCazcMtaSblGC" },
];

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

pub fn current_voice_id_in(path: &std::path::Path) -> Option<String> {
    live_voice_id_from_file(path)
}

pub fn set_voice_id_in_file(path: &std::path::Path, voice_or_key: &str) -> Result<String> {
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

pub(crate) fn live_voice_id_from_file(path: &std::path::Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let parsed: HotConfig = toml::from_str(&text).ok()?;
    let id = parsed.voice.voice_id.trim();
    (!id.is_empty()).then(|| id.to_string())
}

pub struct ElevenLabsTts {
    cfg: VoiceConfig,
    api_key: String,
    http: reqwest::Client,
    ducked: Mutex<Arc<AtomicBool>>,
}

const DUCK_SCALE: f32 = 0.33;
// 1920 bytes = 40 ms at 24 kHz mono s16le, capping ducking lag on outgoing PCM.
const DUCK_CHUNK_BYTES: usize = 1920;

impl ElevenLabsTts {
    pub fn from_config(cfg: &VoiceConfig) -> Result<Self> {
        let api_key = crate::config::env_var(&cfg.api_key_env)
            .ok_or_else(|| anyhow!("set {} (env or .env) to enable ElevenLabs TTS", cfg.api_key_env))?;
        if api_key.trim().is_empty() {
            bail!("{} is empty", cfg.api_key_env);
        }
        let http = reqwest::Client::builder().timeout(Duration::from_secs(30)).build()?;
        Ok(Self { cfg: cfg.clone(), api_key, http, ducked: Mutex::new(Arc::new(AtomicBool::new(false))) })
    }

    fn is_ducked(&self) -> bool {
        self.ducked.lock().unwrap().load(Ordering::Relaxed)
    }

    fn active_voice_id(&self) -> String {
        live_voice_id_from_file(std::path::Path::new("config.toml"))
            .unwrap_or_else(|| self.cfg.voice_id.clone())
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
        ]);
        if !self.cfg.sink.is_empty() {
            cmd.args(["--target", &self.cfg.sink]);
        }
        cmd.arg("-")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        cmd.spawn().context("spawning pw-play")
    }

    async fn write_pcm_chunk(
        &self,
        pcm: &[u8],
        overall_start: Instant,
        ttfa_ms: &mut Option<f64>,
        child: &mut Option<tokio::process::Child>,
        stdin: &mut Option<tokio::process::ChildStdin>,
        playback_start: &mut Option<Instant>,
    ) -> Result<()> {
        if pcm.is_empty() {
            return Ok(());
        }
        if ttfa_ms.is_none() {
            *ttfa_ms = Some(overall_start.elapsed().as_secs_f64() * 1000.0);
        }
        if child.is_none() {
            let mut c = self.spawn_pw_play()?;
            *stdin = c.stdin.take();
            *child = Some(c);
            *playback_start = Some(Instant::now());
        }
        if let Some(w) = stdin.as_mut() {
            for sub in pcm.chunks(DUCK_CHUNK_BYTES) {
                if self.is_ducked() {
                    let mut scaled = sub.to_vec();
                    scale_s16le_pcm(&mut scaled, DUCK_SCALE);
                    w.write_all(&scaled).await?;
                } else {
                    w.write_all(sub).await?;
                }
            }
        }
        Ok(())
    }

    async fn speak_line(
        &self,
        tagged_text: &str,
        overall_start: Instant,
        ttfa_ms: &mut Option<f64>,
        cancel: &CancelToken,
    ) -> Result<(String, bool)> {
        let url = format!(
            "https://api.elevenlabs.io/v1/text-to-speech/{}/stream/with-timestamps?output_format=pcm_{}",
            self.active_voice_id(), self.cfg.sample_rate
        );
        let body = json!({ "text": tagged_text, "model_id": self.cfg.model_id });
        let req = self
            .http
            .post(url)
            .header("xi-api-key", &self.api_key)
            .json(&body)
            .send();
        let mut resp = tokio::select! {
            r = req => r?,
            _ = cancel.cancelled() => return Ok((String::new(), true)),
        };
        if !resp.status().is_success() {
            let status = resp.status();
            let err_body = resp.text().await.unwrap_or_default();
            bail!("ElevenLabs TTS error ({status}): {err_body}");
        }

        let mut buf = String::new();
        let mut child: Option<tokio::process::Child> = None;
        let mut stdin: Option<tokio::process::ChildStdin> = None;
        let mut playback_start: Option<Instant> = None;
        let mut chars: Vec<(String, f64)> = Vec::new();

        loop {
            let chunk = tokio::select! {
                c = resp.chunk() => c?,
                _ = cancel.cancelled() => {
                    if let Some(mut c) = child.take() {
                        let _ = c.kill().await;
                    }
                    return Ok((prefix_at(&chars, playback_start), true));
                }
            };
            let Some(bytes) = chunk else { break };
            buf.push_str(&String::from_utf8_lossy(&bytes));
            while let Some(nl) = buf.find('\n') {
                let line = buf[..nl].trim().to_string();
                buf.drain(..=nl);
                if line.is_empty() {
                    continue;
                }
                let parsed: StreamChunk = serde_json::from_str(&line).context("parsing ElevenLabs chunk")?;
                Self::push_alignment(&mut chars, parsed.normalized_alignment.or(parsed.alignment));
                if let Some(b64) = parsed.audio_base64 {
                    if !b64.is_empty() {
                        let pcm = decode_base64(&b64)?;
                        self.write_pcm_chunk(&pcm, overall_start, ttfa_ms, &mut child, &mut stdin, &mut playback_start).await?;
                    }
                }
            }
        }
        let tail = buf.trim();
        if !tail.is_empty() {
            if let Ok(parsed) = serde_json::from_str::<StreamChunk>(tail) {
                Self::push_alignment(&mut chars, parsed.normalized_alignment.or(parsed.alignment));
                if let Some(b64) = parsed.audio_base64 {
                    if !b64.is_empty() {
                        let pcm = decode_base64(&b64)?;
                        self.write_pcm_chunk(&pcm, overall_start, ttfa_ms, &mut child, &mut stdin, &mut playback_start).await?;
                    }
                }
            }
        }
        drop(stdin);
        if let Some(mut c) = child {
            tokio::select! {
                _ = c.wait() => {}
                _ = cancel.cancelled() => {
                    let _ = c.kill().await;
                    return Ok((prefix_at(&chars, playback_start), true));
                }
            }
        }
        Ok((plain_text_str(tagged_text), false))
    }

    fn push_alignment(dst: &mut Vec<(String, f64)>, aln: Option<Alignment>) {
        let Some(a) = aln else { return };
        for (ch, end) in a.characters.into_iter().zip(a.character_end_times_seconds.into_iter()) {
            dst.push((ch, end));
        }
    }
}

fn prefix_at(chars: &[(String, f64)], start: Option<Instant>) -> String {
    let elapsed = start.map(|t| t.elapsed().as_secs_f64()).unwrap_or(0.0);
    let raw: String = chars
        .iter()
        .take_while(|(_, end)| *end <= elapsed)
        .map(|(ch, _)| ch.as_str())
        .collect();
    plain_text_str(&raw)
}

/// Passes outbound line text through the default fail-closed safety gate before TTS formatting.
fn sanitize_outbound(text: &str) -> String {
    match SafetyGate::default().check(text) {
        SafetyVerdict::Pass(s) | SafetyVerdict::Filtered { replacement: s, .. } => s,
    }
}

impl TtsEngine for ElevenLabsTts {
    fn speak<'a>(
        &'a self,
        lines: &'a [Line],
        _mood_hint: &'a str,
        cancel: CancelToken,
    ) -> BoxFuture<'a, Result<SpeechOutcome>> {
        Box::pin(async move {
            let overall = Instant::now();
            let mut ttfa_ms = None;
            let mut spoken_parts = Vec::new();
            let mut interrupted = false;
            for line in lines {
                if cancel.is_cancelled() {
                    interrupted = true;
                    break;
                }
                let safe = sanitize_outbound(&line.text);
                let tagged = to_elevenlabs_text(&safe);
                if plain_text_str(&tagged).is_empty() {
                    continue;
                }
                let (part, cut) = self.speak_line(&tagged, overall, &mut ttfa_ms, &cancel).await?;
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
                interrupted,
                ttfa_ms,
                playback_s: overall.elapsed().as_secs_f64(),
            })
        })
    }

    fn set_duck_flag(&self, flag: Arc<AtomicBool>) {
        *self.ducked.lock().unwrap() = flag;
    }
}

/// Deterministic test double: simulates word-by-word playback with exact cancel prefix.
pub struct FakeTts {
    pub per_word: Duration,
    pub ttfa_ms: f64,
    pub spoken_log: Mutex<Vec<String>>,
    pub ducked: Mutex<Arc<AtomicBool>>,
    pub duck_seen: AtomicBool,
}

impl FakeTts {
    pub fn new(per_word: Duration) -> Self {
        Self {
            per_word,
            ttfa_ms: 12.0,
            spoken_log: Mutex::new(Vec::new()),
            ducked: Mutex::new(Arc::new(AtomicBool::new(false))),
            duck_seen: AtomicBool::new(false),
        }
    }

    pub fn logged(&self) -> Vec<String> {
        self.spoken_log.lock().unwrap().clone()
    }
}

impl TtsEngine for FakeTts {
    fn speak<'a>(
        &'a self,
        lines: &'a [Line],
        _mood_hint: &'a str,
        cancel: CancelToken,
    ) -> BoxFuture<'a, Result<SpeechOutcome>> {
        Box::pin(async move {
            let start = Instant::now();
            let mut spoken = Vec::new();
            let mut interrupted = false;
            for line in lines {
                let safe = sanitize_outbound(&line.text);
                let tagged = to_elevenlabs_text(&safe);
                self.spoken_log.lock().unwrap().push(tagged.clone());
                let plain = plain_text_str(&tagged);
                for word in plain.split_whitespace() {
                    if self.ducked.lock().unwrap().load(Ordering::Relaxed) {
                        self.duck_seen.store(true, Ordering::Relaxed);
                        let mut sample = 10_000i16.to_le_bytes().to_vec();
                        scale_s16le_pcm(&mut sample, DUCK_SCALE);
                        let _ = sample;
                    }
                    if cancel.is_cancelled() {
                        interrupted = true;
                        break;
                    }
                    tokio::select! {
                        _ = tokio::time::sleep(self.per_word) => {
                            if self.ducked.lock().unwrap().load(Ordering::Relaxed) {
                                self.duck_seen.store(true, Ordering::Relaxed);
                            }
                            spoken.push(word.to_string());
                        }
                        _ = cancel.cancelled() => {
                            interrupted = true;
                            break;
                        }
                    }
                }
                if interrupted {
                    break;
                }
            }
            Ok(SpeechOutcome {
                spoken_text: spoken.join(" "),
                interrupted,
                ttfa_ms: Some(self.ttfa_ms),
                playback_s: start.elapsed().as_secs_f64(),
            })
        })
    }

    fn set_duck_flag(&self, flag: Arc<AtomicBool>) {
        *self.ducked.lock().unwrap() = flag;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
