//! Speaker identification (ECAPA-TDNN ONNX via `ort`) and voice profile registry.

use crate::embed::{cosine, normalize};
use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct IdentityConfig {
    pub enabled: bool,
    pub owner_name: String,
    pub model_path: String,
    pub match_threshold: f32,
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SpeakerTag {
    pub id: String,
    pub name: String,
    /// "owner" | "friend" | "guest" | "chat_viewer"
    pub role: String,
    /// "mic" | "typed" | "stream_chat"
    pub channel: String,
    pub trusted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub similarity: Option<f32>,
}

impl SpeakerTag {
    pub fn guest_mic() -> Self {
        Self {
            id: "guest".into(), name: "Other voice".into(), role: "guest".into(),
            channel: "mic".into(), trusted: false, similarity: None,
        }
    }

    pub fn mumble_guest() -> Self {
        Self { channel: "mumble".into(), ..Self::guest_mic() }
    }

    pub fn discord_guest() -> Self {
        Self { channel: "discord".into(), ..Self::guest_mic() }
    }
    pub fn owner_typed(owner_name: &str) -> Self {
        Self {
            id: "owner".into(),
            name: owner_name.to_string(),
            role: "owner".into(),
            channel: "typed".into(),
            trusted: true,
            similarity: None,
        }
    }

    pub fn owner_mic(owner_name: &str, similarity: Option<f32>) -> Self {
        Self {
            id: "owner".into(),
            name: owner_name.to_string(),
            role: "owner".into(),
            channel: "mic".into(),
            trusted: true,
            similarity,
        }
    }

    pub fn chat_viewer(author: &str, platform: &str) -> Self {
        let clean_author = if author.trim().is_empty() { "viewer" } else { author.trim() };
        let clean_plat = if platform.trim().is_empty() { "chat" } else { platform.trim() };
        Self {
            id: format!("{clean_plat}:{}", slug(clean_author)),
            name: clean_author.to_string(),
            role: "chat_viewer".into(),
            channel: "stream_chat".into(),
            trusted: false,
            similarity: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SpeakerProfile {
    pub id: String,
    pub name: String,
    pub role: String,
    pub trusted: bool,
    pub samples: u32,
    pub emb: Vec<f32>,
}

pub trait SpeakerEmbedder: Send + Sync {
    fn embed_voice(&self, samples_16k: &[f32]) -> Result<Vec<f32>>;
}

pub struct EcapaOnnx {
    session: Mutex<ort::session::Session>,
    num_inputs: usize,
}

impl EcapaOnnx {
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

pub struct SpeakerRegistry {
    cfg: IdentityConfig,
    embedder: Option<Arc<dyn SpeakerEmbedder>>,
    profiles: Mutex<Vec<SpeakerProfile>>,
    last_emb: Mutex<Option<Vec<f32>>>,
    recent_tag: Mutex<Option<(SpeakerTag, Instant)>>,
}

impl SpeakerRegistry {
    pub fn new(
        cfg: IdentityConfig,
        embedder: Option<Arc<dyn SpeakerEmbedder>>,
        initial_profiles: Vec<SpeakerProfile>,
    ) -> Self {
        Self {
            cfg,
            embedder,
            profiles: Mutex::new(initial_profiles),
            last_emb: Mutex::new(None),
            recent_tag: Mutex::new(None),
        }
    }

    pub fn config(&self) -> &IdentityConfig {
        &self.cfg
    }

    pub fn profiles(&self) -> Vec<SpeakerProfile> {
        self.profiles.lock().unwrap().clone()
    }

    /// Identifies a 16 kHz mono mic utterance. Returns `(tag, optional_newly_auto_enrolled_profile)`.
    pub fn identify_mic(&self, samples_16k: &[f32]) -> (SpeakerTag, Option<SpeakerProfile>) {
        if self.cfg.untrusted_mic {
            return (SpeakerTag::guest_mic(), None);
        }
        if !self.cfg.enabled {
            return (SpeakerTag::owner_mic(&self.cfg.owner_name, None), None);
        }
        let Some(embedder) = &self.embedder else {
            return (SpeakerTag::owner_mic(&self.cfg.owner_name, None), None);
        };
        if samples_16k.len() < 16_000 {
            if let Some((tag, at)) = self.recent_tag.lock().unwrap().as_ref() {
                if at.elapsed() < Duration::from_secs(45) {
                    return (tag.clone(), None);
                }
            }
            return (SpeakerTag::owner_mic(&self.cfg.owner_name, None), None);
        }
        let Ok(emb) = embedder.embed_voice(samples_16k) else {
            return (SpeakerTag::owner_mic(&self.cfg.owner_name, None), None);
        };
        *self.last_emb.lock().unwrap() = Some(emb.clone());

        let mut profiles = self.profiles.lock().unwrap();
        let has_owner = profiles.iter().any(|p| p.role == "owner");
        if !has_owner && self.cfg.auto_enroll_owner && samples_16k.len() >= 16_000 {
            let profile = SpeakerProfile {
                id: "owner".into(),
                name: self.cfg.owner_name.clone(),
                role: "owner".into(),
                trusted: true,
                samples: 1,
                emb,
            };
            profiles.push(profile.clone());
            let tag = SpeakerTag::owner_mic(&self.cfg.owner_name, Some(1.0));
            *self.recent_tag.lock().unwrap() = Some((tag.clone(), Instant::now()));
            return (tag, Some(profile));
        }

        if profiles.is_empty() {
            return (SpeakerTag::owner_mic(&self.cfg.owner_name, None), None);
        }

        let mut best: Option<(&SpeakerProfile, f32)> = None;
        for p in profiles.iter() {
            if p.emb.len() != emb.len() {
                continue;
            }
            let sim = cosine(&p.emb, &emb);
            if best.is_none_or(|(_, s)| sim > s) {
                best = Some((p, sim));
            }
        }

        let recent_owner = self
            .recent_tag
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|(t, at)| t.role == "owner" && at.elapsed() < Duration::from_secs(45));
        let single_owner_only = profiles.len() == 1 && profiles[0].role == "owner";
        let eff_threshold = if samples_16k.len() < 25_600 && single_owner_only && recent_owner {
            self.cfg.match_threshold * 0.55
        } else {
            self.cfg.match_threshold
        };

        let tag = match best {
            Some((p, sim)) if sim >= eff_threshold => {
                let t = SpeakerTag {
                    id: p.id.clone(),
                    name: p.name.clone(),
                    role: p.role.clone(),
                    channel: "mic".into(),
                    trusted: p.trusted,
                    similarity: Some((sim * 1000.0).round() / 1000.0),
                };
                *self.recent_tag.lock().unwrap() = Some((t.clone(), Instant::now()));
                t
            }
            Some((p, sim)) if single_owner_only && recent_owner && samples_16k.len() < 19_200 => {
                // Very short barge-in clips (< 1.2s) can have speaker bleed; preserve recent owner attribution.
                SpeakerTag {
                    id: p.id.clone(),
                    name: p.name.clone(),
                    role: p.role.clone(),
                    channel: "mic".into(),
                    trusted: p.trusted,
                    similarity: Some((sim * 1000.0).round() / 1000.0),
                }
            }
            Some((_, sim)) => SpeakerTag {
                id: "guest".into(),
                name: "Other voice".into(),
                role: "guest".into(),
                channel: "mic".into(),
                trusted: false,
                similarity: Some((sim * 1000.0).round() / 1000.0),
            },
            None => SpeakerTag::owner_mic(&self.cfg.owner_name, None),
        };
        (tag, None)
    }

    pub fn enroll_embedding(&self, name: &str, role: &str, emb: &[f32]) -> SpeakerProfile {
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
        let trusted = clean_role == "owner" || clean_role == "friend";
        let mut profiles = self.profiles.lock().unwrap();
        if let Some(existing) = profiles.iter_mut().find(|p| p.id == id && p.emb.len() == emb.len()) {
            let w = existing.samples.max(1) as f32;
            for (a, b) in existing.emb.iter_mut().zip(emb.iter()) {
                *a = *a * w + *b;
            }
            normalize(&mut existing.emb);
            existing.samples = existing.samples.saturating_add(1);
            existing.name = clean_name.to_string();
            existing.role = clean_role.to_string();
            existing.trusted = trusted;
            return existing.clone();
        }
        let mut norm_emb = emb.to_vec();
        normalize(&mut norm_emb);
        let profile = SpeakerProfile {
            id,
            name: clean_name.to_string(),
            role: clean_role.to_string(),
            trusted,
            samples: 1,
            emb: norm_emb,
        };
        profiles.retain(|p| p.id != profile.id);
        profiles.push(profile.clone());
        profile
    }

    pub fn enroll_last(&self, name: &str, role: &str) -> Result<SpeakerProfile> {
        let emb = self
            .last_emb
            .lock()
            .unwrap()
            .clone()
            .context("no recent mic utterance embedding available to enroll")?;
        Ok(self.enroll_embedding(name, role, &emb))
    }

    pub fn enroll_audio(&self, name: &str, role: &str, samples_16k: &[f32]) -> Result<SpeakerProfile> {
        let embedder = self
            .embedder
            .as_ref()
            .context("speaker embedder not loaded")?;
        let emb = embedder.embed_voice(samples_16k)?;
        Ok(self.enroll_embedding(name, role, &emb))
    }
}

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

    #[test]
    fn fake_embedder_enrolls_owner_and_flags_distinct_voice_as_guest() {
        let reg = SpeakerRegistry::new(
            IdentityConfig {
                match_threshold: 0.75,
                ..Default::default()
            },
            Some(Arc::new(FakeSpeakerEmbedder)),
            vec![],
        );

        let owner_clip_1 = sine(120.0, 1.2);
        let (t1, enrolled) = reg.identify_mic(&owner_clip_1);
        assert_eq!(t1.name, "Host");
        assert_eq!(t1.role, "owner");
        assert!(enrolled.is_some());

        let owner_clip_2 = sine(122.0, 1.0);
        let (t2, enrolled2) = reg.identify_mic(&owner_clip_2);
        assert_eq!(t2.role, "owner");
        assert!(enrolled2.is_none());

        let other_clip = sine(420.0, 1.2);
        let (t3, _) = reg.identify_mic(&other_clip);
        assert_eq!(t3.role, "guest");
        assert_eq!(t3.name, "Other voice");
        assert!(!t3.trusted);
    }

    #[test]
    fn untrusted_source_never_matches_or_enrolls_owner() {
        for (enabled, embedder) in [
            (false, None),
            (true, None),
            (true, Some(Arc::new(FakeSpeakerEmbedder) as Arc<dyn SpeakerEmbedder>)),
        ] {
            let existing = SpeakerProfile {
                id: "owner".into(), name: "Host".into(), role: "owner".into(),
                trusted: true, samples: 1,
                emb: FakeSpeakerEmbedder.embed_voice(&sine(120.0, 1.2)).unwrap(),
            };
            let reg = SpeakerRegistry::new(
                IdentityConfig { enabled, untrusted_mic: true, auto_enroll_owner: true, ..Default::default() },
                embedder,
                vec![existing.clone()],
            );
            for audio in [sine(120.0, 0.2), sine(120.0, 1.2)] {
                let (tag, enrolled) = reg.identify_mic(&audio);
                assert_eq!(tag.role, "guest");
                assert!(!tag.trusted);
                assert!(enrolled.is_none());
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
