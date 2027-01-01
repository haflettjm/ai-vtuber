//! Pure-Rust audio-to-face motion and emotion policy (`NeuroSync` ONNX on CPU
//! with `HeuristicFacePolicy` fallback). Runs on CPU threads so GPU VRAM stays
//! free for Whisper, local LLM, and WebGL VRM rendering.

use crate::avatar::AvatarConfig;
use anyhow::{anyhow, Result};
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};

/// Names of the 52 face shapes, in the order that the model gives them. An index into
/// [`FaceExtras::morphs`] is a position in this list.
pub const ARKIT_52_NAMES: [&str; 52] = [
    "eyeBlinkLeft",
    "eyeLookDownLeft",
    "eyeLookInLeft",
    "eyeLookOutLeft",
    "eyeLookUpLeft",
    "eyeSquintLeft",
    "eyeWideLeft",
    "eyeBlinkRight",
    "eyeLookDownRight",
    "eyeLookInRight",
    "eyeLookOutRight",
    "eyeLookUpRight",
    "eyeSquintRight",
    "eyeWideRight",
    "jawForward",
    "jawLeft",
    "jawRight",
    "jawOpen",
    "mouthClose",
    "mouthFunnel",
    "mouthPucker",
    "mouthLeft",
    "mouthRight",
    "mouthSmileLeft",
    "mouthSmileRight",
    "mouthFrownLeft",
    "mouthFrownRight",
    "mouthDimpleLeft",
    "mouthDimpleRight",
    "mouthStretchLeft",
    "mouthStretchRight",
    "mouthRollLower",
    "mouthRollUpper",
    "mouthShrugLower",
    "mouthShrugUpper",
    "mouthPressLeft",
    "mouthPressRight",
    "mouthLowerDownLeft",
    "mouthLowerDownRight",
    "mouthUpperUpLeft",
    "mouthUpperUpRight",
    "browDownLeft",
    "browDownRight",
    "browInnerUp",
    "browOuterUpLeft",
    "browOuterUpRight",
    "cheekPuff",
    "cheekSquintLeft",
    "cheekSquintRight",
    "noseSneerLeft",
    "noseSneerRight",
    "tongueOut",
];

/// Order of [`FaceExtras::emotions`].
pub const NEURO_EMOTIONS: [&str; 7] = [
    "angry",
    "disgusted",
    "fearful",
    "happy",
    "neutral",
    "sad",
    "surprised",
];

/// High-dimensional facial channels carried alongside `Viseme` at 50 Hz.
#[derive(Debug, Clone, PartialEq)]
pub struct FaceExtras {
    /// Strength of each shape in [`ARKIT_52_NAMES`], 0 to 1.
    pub morphs: [f32; 52],
    /// Strength of each emotion in [`NEURO_EMOTIONS`], 0 to 1.
    pub emotions: [f32; 7],
    /// Small head movement as yaw, pitch and roll, each within about 0.22.
    pub head: [f32; 3],
}

impl serde::Serialize for FaceExtras {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut s = serializer.serialize_struct("FaceExtras", 3)?;
        s.serialize_field("morphs", &self.morphs[..])?;
        s.serialize_field("emotions", &self.emotions[..])?;
        s.serialize_field("head", &self.head[..])?;
        s.end()
    }
}

/// One 20 ms (50 Hz) avatar facial frame aligned with `voice::SpeechFrames`.
#[derive(Debug, Clone, PartialEq)]
pub struct FaceFrame {
    /// "aa", "ih", "ou", "ee", "oh" or "neutral".
    pub viseme: &'static str,
    /// How far the mouth opens, 0 to 1.
    pub weight: f32,
    /// Loudness of the frame, 0 to 1.
    pub rms: f32,
    /// The whole face. None moves only the mouth.
    pub extras: Option<Arc<FaceExtras>>,
}

impl FaceFrame {
    /// Mouth closed, no sound.
    pub const NEUTRAL: Self = Self {
        viseme: "neutral",
        weight: 0.0,
        rms: 0.0,
        extras: None,
    };
}

/// Turns the sound of her voice into face movement.
pub trait FacePolicy: Send + Sync {
    /// For the log and the console.
    fn name(&self) -> &'static str;
    /// Generates 50 Hz (`20 ms` step) `FaceFrame`s for an s16le mono PCM buffer.
    /// `emotion_hint` is the emotion of the spoken line. An unknown one counts as neutral. Never
    /// fails.
    fn infer_pcm_s16le(&self, pcm: &[u8], sample_rate: u32, emotion_hint: &str) -> Vec<FaceFrame>;
}

/// Converts s16le mono bytes into normalized `[-1.0, 1.0]` f32 samples.
pub fn s16le_to_f32(pcm: &[u8]) -> Vec<f32> {
    pcm.chunks_exact(2)
        .map(|s| i16::from_le_bytes([s[0], s[1]]) as f32 / 32768.0)
        .collect()
}

/// Loudness from 0 to 1.
pub fn compute_rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f32 = samples.iter().map(|&x| x * x).sum();
    (sum / samples.len() as f32).sqrt().min(1.0)
}

/// Scales the samples so that the loudest is 1. Near silence stays as it is.
pub fn normalize_peak(samples: &mut [f32]) {
    let peak = samples.iter().fold(0.0_f32, |m, &x| m.max(x.abs()));
    if peak > 1e-5 {
        let inv = 1.0 / peak;
        for s in samples {
            *s *= inv;
        }
    }
}

// --- Polyphase Kaiser Resampler (24,000 Hz -> 88,200 Hz, ratio 147 / 40) ---

// 88,200 / 24,000 = 147 / 40.
const UP: usize = 147;
const DOWN: usize = 40;
const ZERO_CROSSINGS: usize = 32;
const KAISER_BETA: f64 = 12.0;

// The Bessel function that shapes the filter window.
fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    let half_x = x * 0.5;
    for k in 1..=30 {
        term *= (half_x / k as f64).powi(2);
        sum += term;
        if term < 1e-15 * sum {
            break;
        }
    }
    sum
}

// Filter weights at 147 times the input rate, with the centre at `half_len`.
struct ResamplerTable {
    half_len: usize,
    taps: Vec<f32>,
}

static KAISER_24K_TO_88K: LazyLock<ResamplerTable> = LazyLock::new(|| {
    // Symmetric windowed-sinc FIR kernel with cutoff = 1 / UP (since UP > DOWN).
    let half_len = ZERO_CROSSINGS * UP;
    let total = 2 * half_len + 1;
    let denom = bessel_i0(KAISER_BETA);
    let mut taps = Vec::with_capacity(total);
    let mut sum = 0.0_f64;
    for i in 0..total {
        let n = i as isize - half_len as isize;
        let x = n as f64 / UP as f64;
        let sinc = if n == 0 {
            1.0
        } else {
            let px = std::f64::consts::PI * x;
            px.sin() / px
        };
        let ratio = n as f64 / half_len as f64;
        let win = bessel_i0(KAISER_BETA * (1.0 - ratio * ratio).max(0.0).sqrt()) / denom;
        let w = sinc * win;
        sum += w;
        taps.push(w as f32);
    }
    // Scale so DC gain = UP (polyphase interpolation divides energy across UP phases).
    let scale = (UP as f64 / sum) as f32;
    for t in &mut taps {
        *t *= scale;
    }
    ResamplerTable { half_len, taps }
});

/// Resamples mono f32 audio from `from_rate` to `88_200 Hz` using a high-stopband
/// polyphase Kaiser filter (`beta = 12.0`, `32` zero-crossings).
/// Other rates than 24,000 go through a simple linear step first.
pub fn resample_to_88200(samples: &[f32], from_rate: u32) -> Vec<f32> {
    if samples.is_empty() {
        return Vec::new();
    }
    if from_rate == 88_200 {
        return samples.to_vec();
    }
    // Convert arbitrary input rate to 24_000 Hz first if needed, then run exact 147/40 polyphase.
    let buf_24k: std::borrow::Cow<'_, [f32]> = if from_rate == 24_000 {
        std::borrow::Cow::Borrowed(samples)
    } else {
        let target_len = ((samples.len() as f64) * 24_000.0 / from_rate.max(1) as f64).round() as usize;
        let mut lin = Vec::with_capacity(target_len.max(1));
        for i in 0..target_len {
            let pos = i as f64 * from_rate as f64 / 24_000.0;
            let idx = (pos.floor() as usize).min(samples.len() - 1);
            let next = (idx + 1).min(samples.len() - 1);
            let frac = (pos - idx as f64) as f32;
            lin.push(samples[idx] * (1.0 - frac) + samples[next] * frac);
        }
        std::borrow::Cow::Owned(lin)
    };

    let table = &*KAISER_24K_TO_88K;
    let in_len = buf_24k.len();
    let out_len = (in_len * UP) / DOWN;
    let mut out = Vec::with_capacity(out_len);
    let half = table.half_len as isize;
    let taps = &table.taps;
    let total_taps = taps.len() as isize;

    for m in 0..out_len {
        let up_pos = (m * DOWN) as isize;
        let phase = (up_pos % UP as isize) as usize;
        let center_in = up_pos / UP as isize;
        let k_min = (center_in - ZERO_CROSSINGS as isize).max(0);
        let k_max = (center_in + ZERO_CROSSINGS as isize).min(in_len as isize - 1);
        let mut acc = 0.0_f32;
        for k in k_min..=k_max {
            let tap_idx = up_pos - k * UP as isize + half;
            if tap_idx >= 0 && tap_idx < total_taps {
                acc += buf_24k[k as usize] * taps[tap_idx as usize];
            }
        }
        let _ = phase;
        out.push(acc);
    }
    out
}

/// The mouth shape that fits the face best, and how far it opens. `rms` keeps the mouth moving when
/// the face model shows little.
pub fn derive_viseme(morphs: &[f32; 52], rms: f32) -> (&'static str, f32) {
    let jaw_open = morphs[17];
    let mouth_close = morphs[18];
    let funnel = morphs[19];
    let pucker = morphs[20];
    let stretch = (morphs[29] + morphs[30]) * 0.5;
    let effective_open = (jaw_open - mouth_close * 0.45).max(0.0);

    let viseme = if rms < 0.003 && effective_open < 0.06 {
        "neutral"
    } else if pucker > 0.24 && effective_open < 0.34 {
        "ou"
    } else if funnel > 0.26 && effective_open >= 0.22 {
        "oh"
    } else if stretch > 0.22 && effective_open < 0.36 {
        "ee"
    } else if effective_open > 0.12 && stretch > 0.12 {
        "ih"
    } else if effective_open > 0.07 || rms >= 0.015 {
        "aa"
    } else {
        "neutral"
    };
    let weight = if viseme == "neutral" {
        0.0
    } else {
        (effective_open * 1.75).max(rms * 4.5).clamp(0.0, 1.0)
    };
    (viseme, weight)
}

fn emotion_index(hint: &str) -> usize {
    match hint.trim().to_ascii_lowercase().as_str() {
        "angry" | "annoyed" => 0,
        "disgusted" => 1,
        "fearful" | "shy" => 2,
        "happy" | "excited" | "teasing" => 3,
        "sad" => 5,
        "surprised" => 6,
        _ => 4, // neutral
    }
}

/// Fast CPU-only fallback policy driven by RMS envelope and mood hint.
pub struct HeuristicFacePolicy;

impl FacePolicy for HeuristicFacePolicy {
    fn name(&self) -> &'static str {
        "heuristic"
    }

    fn infer_pcm_s16le(&self, pcm: &[u8], sample_rate: u32, emotion_hint: &str) -> Vec<FaceFrame> {
        let samples = s16le_to_f32(pcm);
        let step = (sample_rate.max(1) / 50).max(1) as usize;
        let em_idx = emotion_index(emotion_hint);
        let mut out = Vec::with_capacity(samples.len() / step + 1);
        let mut prev_env = 0.0_f32;

        for (i, chunk) in samples.chunks(step).enumerate() {
            let rms = compute_rms(chunk);
            let env = prev_env * 0.45 + (rms * 4.2).min(1.0) * 0.55;
            prev_env = env;

            let mut morphs = [0.0_f32; 52];
            let mut emotions = [0.0_f32; 7];
            emotions[4] = 0.25;
            emotions[em_idx] = (emotions[em_idx] + 0.65).min(1.0);

            let t = i as f32 * 0.02;
            let wave = (t * 8.5).sin();
            let wave2 = (t * 5.2).cos();
            if env > 0.04 {
                morphs[17] = (env * 0.72).min(0.95); // jawOpen
                morphs[19] = (env * 0.28 * (0.5 + 0.5 * wave)).min(0.6); // mouthFunnel
                morphs[20] = (env * 0.22 * (0.5 - 0.5 * wave)).min(0.5); // mouthPucker
                morphs[29] = env * 0.18;
                morphs[30] = env * 0.18;
                // Subtle brow & cheek engagement on vocal peaks.
                morphs[43] = (env * 0.24).min(0.45); // browInnerUp
                morphs[44] = (env * 0.18).min(0.35);
                morphs[45] = (env * 0.18).min(0.35);
                morphs[47] = (env * 0.16).min(0.35);
                morphs[48] = (env * 0.16).min(0.35);
            }
            if em_idx == 3 {
                morphs[23] = 0.35 + env * 0.2;
                morphs[24] = 0.35 + env * 0.2;
            } else if em_idx == 0 {
                morphs[41] = 0.45;
                morphs[42] = 0.45;
                morphs[25] = 0.28;
                morphs[26] = 0.28;
            } else if em_idx == 5 {
                morphs[43] = 0.42;
                morphs[25] = 0.35;
                morphs[26] = 0.35;
            } else if em_idx == 6 {
                morphs[43] = 0.55;
                morphs[44] = 0.5;
                morphs[45] = 0.5;
            }

            let head = [
                (0.025 * wave2 * env).clamp(-0.22, 0.22),
                (0.035 * wave * env).clamp(-0.22, 0.22),
                (0.018 * wave2 * env).clamp(-0.22, 0.22),
            ];
            let (viseme, weight) = derive_viseme(&morphs, rms);
            out.push(FaceFrame {
                viseme,
                weight,
                rms,
                extras: Some(Arc::new(FaceExtras {
                    morphs,
                    emotions,
                    head,
                })),
            });
        }
        out
    }
}

/// Zero-out gaze/eyelid/tongue/raw-head columns so `IdleGaze` and `Blink` retain clean ownership.
const ZERO_COLUMNS: [usize; 20] = [
    0, 1, 2, 3, 4, 7, 8, 9, 10, 11, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60,
];
/// Upper-face brow/squint indices shifted 5 frames (~83 ms) earlier for anticipation.
const ANTICIPATE_COLS: [usize; 14] = [5, 6, 12, 13, 41, 42, 43, 44, 45, 46, 47, 48, 49, 50];

/// The NeuroSync model in two steps: sound to features, features to 68 values for each frame at 60
/// per second. Falls back to [`HeuristicFacePolicy`] for clips it cannot handle.
pub struct NeuroSyncOnnx {
    extractor: Mutex<ort::session::Session>,
    decoder: Mutex<ort::session::Session>,
    extractor_in: String,
    extractor_out: String,
    decoder_in: String,
    decoder_out: String,
    fallback: HeuristicFacePolicy,
}

impl NeuroSyncOnnx {
    /// Loads `audio_feature_extractor.onnx` and `neurosync.onnx` from `dir`.
    pub fn load(dir: impl AsRef<Path>) -> Result<Self> {
        use ort::session::{builder::GraphOptimizationLevel, Session};
        let dir = dir.as_ref();
        let ext_path = dir.join("audio_feature_extractor.onnx");
        let dec_path = dir.join("neurosync.onnx");
        let extractor = Session::builder()?
            .with_optimization_level(GraphOptimizationLevel::Level3)?
            .with_intra_threads(4)?
            .commit_from_file(&ext_path)
            .map_err(|e| anyhow!("loading {}: {e} (run scripts/fetch-models.sh neurosync)", ext_path.display()))?;
        let decoder = Session::builder()?
            .with_optimization_level(GraphOptimizationLevel::Level3)?
            .with_intra_threads(4)?
            .commit_from_file(&dec_path)
            .map_err(|e| anyhow!("loading {}: {e} (run scripts/fetch-models.sh neurosync)", dec_path.display()))?;

        let extractor_in = extractor
            .inputs
            .first()
            .map(|i| i.name.clone())
            .unwrap_or_else(|| "audio".into());
        let extractor_out = extractor
            .outputs
            .first()
            .map(|o| o.name.clone())
            .unwrap_or_else(|| "features".into());
        let decoder_in = decoder
            .inputs
            .first()
            .map(|i| i.name.clone())
            .unwrap_or_else(|| "audio_features".into());
        let decoder_out = decoder
            .outputs
            .first()
            .map(|o| o.name.clone())
            .unwrap_or_else(|| "blendshapes".into());

        Ok(Self {
            extractor: Mutex::new(extractor),
            decoder: Mutex::new(decoder),
            extractor_in,
            extractor_out,
            decoder_in,
            decoder_out,
            fallback: HeuristicFacePolicy,
        })
    }

    /// Names and shapes of the model's inputs and outputs, to see what a new export expects.
    pub fn tensor_signature(&self) -> String {
        let ext = self.extractor.lock().unwrap();
        let dec = self.decoder.lock().unwrap();
        format!(
            "extractor({} -> {}), decoder({} -> {})",
            ext.inputs.iter().map(|i| format!("{}:{:?}", i.name, i.input_type)).collect::<Vec<_>>().join(","),
            ext.outputs.iter().map(|o| format!("{}:{:?}", o.name, o.output_type)).collect::<Vec<_>>().join(","),
            dec.inputs.iter().map(|i| format!("{}:{:?}", i.name, i.input_type)).collect::<Vec<_>>().join(","),
            dec.outputs.iter().map(|o| format!("{}:{:?}", o.name, o.output_type)).collect::<Vec<_>>().join(","),
        )
    }

    // Long clips run in windows of 128 frames that overlap by 32 and are blended there. Under 5,880
    // samples, which is 4 frames, the result is empty.
    fn run_60hz(&self, audio_88k: &[f32]) -> Result<Vec<[f32; 68]>> {
        use ort::value::Tensor;
        if audio_88k.len() < 5880 {
            return Ok(Vec::new());
        }
        let mut norm = audio_88k.to_vec();
        normalize_peak(&mut norm);

        let wav = ndarray::Array2::from_shape_vec((1, norm.len()), norm)?;
        let feat_vec: Vec<f32>;
        let feat_frames: usize;
        {
            let mut ext = self.extractor.lock().unwrap();
            let out = ext.run(ort::inputs![self.extractor_in.as_str() => Tensor::from_array(wav)?])?;
            let (shape, slice) = out[self.extractor_out.as_str()].try_extract_tensor::<f32>()?;
            let dims: &[i64] = shape;
            if dims.len() == 2 && dims[1] == 256 {
                feat_frames = dims[0].max(0) as usize;
            } else if dims.len() == 3 && dims[2] == 256 {
                feat_frames = dims[1].max(0) as usize;
            } else {
                anyhow::bail!("unexpected audio_feature_extractor output shape: {dims:?}");
            }
            feat_vec = slice.to_vec();
        }
        if feat_frames == 0 {
            return Ok(Vec::new());
        }

        const CHUNK: usize = 128;
        const OVERLAP: usize = 32;
        const STEP: usize = CHUNK - OVERLAP;
        let mut stitched = vec![[0.0_f32; 68]; feat_frames];
        let mut weights = vec![0.0_f32; feat_frames];

        let mut start = 0usize;
        while start < feat_frames {
            let mut chunk_in = vec![0.0_f32; CHUNK * 256];
            let valid = (feat_frames - start).min(CHUNK);
            for t in 0..CHUNK {
                let src_t = start + t.min(valid - 1);
                let src_off = src_t * 256;
                chunk_in[t * 256..(t + 1) * 256].copy_from_slice(&feat_vec[src_off..src_off + 256]);
            }
            let arr = ndarray::Array3::from_shape_vec((1, CHUNK, 256), chunk_in)?;
            let dec_slice: Vec<f32> = {
                let mut dec = self.decoder.lock().unwrap();
                let out = dec.run(ort::inputs![self.decoder_in.as_str() => Tensor::from_array(arr)?])?;
                let (shape, slice) = out[self.decoder_out.as_str()].try_extract_tensor::<f32>()?;
                let dims: &[i64] = shape;
                let ok = (dims.len() == 3 && dims[1] as usize == CHUNK && dims[2] == 68)
                    || (dims.len() == 2 && dims[0] as usize == CHUNK && dims[1] == 68);
                if !ok {
                    anyhow::bail!("unexpected neurosync decoder output shape: {dims:?}");
                }
                slice.to_vec()
            };

            for t in 0..valid {
                let out_idx = start + t;
                let w = if start > 0 && t < OVERLAP {
                    (t + 1) as f32 / (OVERLAP + 1) as f32
                } else if start + CHUNK < feat_frames && t >= STEP {
                    (CHUNK - t) as f32 / (OVERLAP + 1) as f32
                } else {
                    1.0
                };
                let src = &dec_slice[t * 68..(t + 1) * 68];
                for c in 0..68 {
                    stitched[out_idx][c] += src[c] * w;
                }
                weights[out_idx] += w;
            }
            if start + CHUNK >= feat_frames {
                break;
            }
            start += STEP;
        }

        for (row, &w) in stitched.iter_mut().zip(&weights) {
            if w > 0.0 {
                let inv = 1.0 / w;
                for v in row.iter_mut() {
                    *v *= inv;
                }
            }
        }
        Ok(stitched)
    }
}

impl FacePolicy for NeuroSyncOnnx {
    fn name(&self) -> &'static str {
        "neurosync-onnx"
    }

    fn infer_pcm_s16le(&self, pcm: &[u8], sample_rate: u32, emotion_hint: &str) -> Vec<FaceFrame> {
        let samples_in = s16le_to_f32(pcm);
        let step_in = (sample_rate.max(1) / 50).max(1) as usize;
        let n_50hz = samples_in.len().div_ceil(step_in);
        if n_50hz == 0 {
            return Vec::new();
        }
        let audio_88k = resample_to_88200(&samples_in, sample_rate);
        let raw_60hz = match self.run_60hz(&audio_88k) {
            Ok(v) if !v.is_empty() => v,
            _ => return self.fallback.infer_pcm_s16le(pcm, sample_rate, emotion_hint),
        };

        let n_60 = raw_60hz.len();
        let mut morphs_60 = vec![[0.0_f32; 52]; n_60];
        let mut emotions_60 = vec![[0.0_f32; 7]; n_60];
        let mut head_60 = vec![[0.0_f32; 3]; n_60];

        for (t, raw) in raw_60hz.iter().enumerate() {
            let ease = if t < 6 { (t + 1) as f32 / 6.0 } else { 1.0 };
            // Extract subtle head yaw, pitch and roll from channels 52..54 before zeroing them.
            let yaw = ((raw[52] / 100.0) * 0.25 * ease).clamp(-0.22, 0.22);
            let pitch = ((raw[53] / 100.0) * 0.25 * ease).clamp(-0.22, 0.22);
            let roll = ((raw[54] / 100.0) * 0.25 * ease).clamp(-0.22, 0.22);
            head_60[t] = [yaw, pitch, roll];

            let mut m = [0.0_f32; 52];
            for c in 0..52 {
                m[c] = ((raw[c] / 100.0) * ease).clamp(0.0, 1.0);
            }
            for &z in &ZERO_COLUMNS {
                if z < 52 {
                    m[z] = 0.0;
                }
            }
            morphs_60[t] = m;

            // Emotion channels 61..68: scale 0..100 or temperature-scaled logits, then blend muscle/hint cues.
            let mut em = [0.0_f32; 7];
            let mut max_e = f32::NEG_INFINITY;
            let mut min_e = f32::INFINITY;
            for k in 0..7 {
                let v = raw[61 + k];
                max_e = max_e.max(v);
                min_e = min_e.min(v);
                em[k] = v;
            }
            if min_e >= -0.5 && max_e <= 105.0 && max_e > 1.05 {
                for v in &mut em {
                    *v = (*v / 100.0).clamp(0.0, 1.0);
                }
            } else if min_e < -0.05 || max_e > 1.05 {
                let mut sum = 0.0_f32;
                for v in &mut em {
                    *v = ((*v - max_e) / 15.0).exp();
                    sum += *v;
                }
                if sum > 0.0 {
                    for v in &mut em {
                        *v /= sum;
                    }
                }
            } else {
                for v in &mut em {
                    *v = v.clamp(0.0, 1.0);
                }
            }
            emotions_60[t] = em;
        }

        // Shift upper-face brow/squint & emotion channels 5 frames (~83 ms) earlier for anticipation.
        const LEAD: usize = 5;
        if n_60 > LEAD {
            let orig_m = morphs_60.clone();
            let orig_e = emotions_60.clone();
            for t in 0..n_60 {
                let src_t = (t + LEAD).min(n_60 - 1);
                for &c in &ANTICIPATE_COLS {
                    morphs_60[t][c] = orig_m[src_t][c];
                }
                emotions_60[t] = orig_e[src_t];
            }
        }

        // Resample 60 Hz trajectory onto 50 Hz (20 ms) frames aligned with PCM RMS.
        let hint_idx = emotion_index(emotion_hint);
        let mut prev_env = 0.0_f32;
        let mut out = Vec::with_capacity(n_50hz);
        for (i, chunk) in samples_in.chunks(step_in).enumerate() {
            let rms = compute_rms(chunk);
            let env = prev_env * 0.45 + (rms * 4.5).min(1.0) * 0.55;
            let accent = (env - prev_env).max(0.0);
            prev_env = env;

            let pos = (i as f32 * 0.02 * 60.0).min((n_60 - 1) as f32);
            let t0 = pos.floor() as usize;
            let t1 = (t0 + 1).min(n_60 - 1);
            let frac = pos - t0 as f32;

            let mut morphs = [0.0_f32; 52];
            for c in 0..52 {
                morphs[c] = morphs_60[t0][c] * (1.0 - frac) + morphs_60[t1][c] * frac;
            }
            let mut emotions = [0.0_f32; 7];
            for k in 0..7 {
                emotions[k] = emotions_60[t0][k] * (1.0 - frac) + emotions_60[t1][k] * frac;
            }
            // Blend facial-muscle affect and Speaker emotion hint so neutral never crushes expression.
            emotions[3] = emotions[3].max(((morphs[23] + morphs[24]) * 0.65 + (morphs[47] + morphs[48]) * 0.45).clamp(0.0, 1.0));
            emotions[0] = emotions[0].max(((morphs[41] + morphs[42]) * 0.70 + (morphs[49] + morphs[50]) * 0.45).clamp(0.0, 1.0));
            emotions[6] = emotions[6].max(((morphs[6] + morphs[13]) * 0.45 + (morphs[44] + morphs[45]) * 0.65).clamp(0.0, 1.0));
            emotions[5] = emotions[5].max((morphs[43] * 0.35 + (morphs[25] + morphs[26]) * 0.65).clamp(0.0, 1.0));
            if hint_idx != 4 {
                emotions[hint_idx] = (emotions[hint_idx] + 0.32).clamp(0.0, 1.0);
            }

            let mut head = [0.0_f32; 3];
            for k in 0..3 {
                head[k] = head_60[t0][k] * (1.0 - frac) + head_60[t1][k] * frac;
            }
            if head[0].abs() + head[1].abs() + head[2].abs() < 1e-3 {
                let t = i as f32 * 0.02;
                head[0] = ((0.065 * (t * 1.35).sin() + 0.035 * (t * 2.6).cos()) * (0.35 + 0.65 * env)).clamp(-0.20, 0.20);
                head[1] = (0.095 * accent * 2.2 + 0.045 * (t * 2.9).sin() * env - 0.06 * morphs[43]).clamp(-0.20, 0.20);
                head[2] = ((0.055 * (t * 1.05).cos() + 0.03 * morphs[23] - 0.03 * morphs[24]) * (0.3 + 0.7 * env)).clamp(-0.18, 0.18);
            }

            let (viseme, weight) = derive_viseme(&morphs, rms);
            out.push(FaceFrame {
                viseme,
                weight,
                rms,
                extras: Some(Arc::new(FaceExtras {
                    morphs,
                    emotions,
                    head,
                })),
            });
        }
        out
    }
}

/// The policy named in the config. Never fails: without the model files it is the heuristic one.
/// Only "neurosync" prints a warning then; "auto" stays quiet.
pub fn from_config(cfg: &AvatarConfig) -> Arc<dyn FacePolicy> {
    match cfg.face_policy.trim().to_ascii_lowercase().as_str() {
        "heuristic" => Arc::new(HeuristicFacePolicy),
        "neurosync" => match NeuroSyncOnnx::load(&cfg.neurosync_dir) {
            Ok(n) => Arc::new(n),
            Err(e) => {
                eprintln!("NeuroSync ONNX unavailable ({e}), falling back to heuristic face policy");
                Arc::new(HeuristicFacePolicy)
            }
        },
        _ => match NeuroSyncOnnx::load(&cfg.neurosync_dir) {
            Ok(n) => Arc::new(n),
            Err(_) => Arc::new(HeuristicFacePolicy),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kaiser_resampler_preserves_duration_and_tone() {
        let n_in = 24_000;
        let input: Vec<f32> = (0..n_in)
            .map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 24_000.0).sin() * 0.5)
            .collect();
        let out = resample_to_88200(&input, 24_000);
        assert_eq!(out.len(), 88_200);
        let peak = out[1000..87_000].iter().fold(0.0_f32, |m, &x| m.max(x.abs()));
        assert!((peak - 0.5).abs() < 0.05, "unexpected resampled peak {peak}");
    }

    #[test]
    fn heuristic_policy_produces_bounded_frames() {
        let mut pcm = Vec::with_capacity(24_000 * 2);
        for i in 0..24_000 {
            let s = ((2.0 * std::f32::consts::PI * 220.0 * i as f32 / 24_000.0).sin() * 12000.0) as i16;
            pcm.extend_from_slice(&s.to_le_bytes());
        }
        let frames = HeuristicFacePolicy.infer_pcm_s16le(&pcm, 24_000, "happy");
        assert_eq!(frames.len(), 50);
        assert!(frames.iter().any(|f| f.viseme != "neutral" && f.weight > 0.1));
        for f in &frames {
            let ex = f.extras.as_ref().unwrap();
            assert!(ex.morphs.iter().all(|v| (0.0..=1.0).contains(v)));
            assert!(ex.emotions.iter().all(|v| (0.0..=1.0).contains(v)));
            assert!(ex.head.iter().all(|v| (-0.25..=0.25).contains(v)));
        }
    }

    #[test]
    fn neurosync_onnx_if_present_produces_valid_frames() {
        let dir = Path::new("models/neurosync");
        if !dir.join("neurosync.onnx").exists() {
            return;
        }
        let policy = NeuroSyncOnnx::load(dir).expect("load neurosync");
        eprintln!("NeuroSync signature: {}", policy.tensor_signature());
        let mut pcm = Vec::with_capacity(24_000 * 2);
        for i in 0..24_000 {
            let s = ((2.0 * std::f32::consts::PI * 190.0 * i as f32 / 24_000.0).sin() * 14000.0) as i16;
            pcm.extend_from_slice(&s.to_le_bytes());
        }
        let frames = policy.infer_pcm_s16le(&pcm, 24_000, "happy");
        assert_eq!(frames.len(), 50);
        let max_head = frames
            .iter()
            .filter_map(|f| f.extras.as_ref())
            .flat_map(|e| e.head.iter().map(|v| v.abs()))
            .fold(0.0_f32, f32::max);
        let max_happy = frames
            .iter()
            .filter_map(|f| f.extras.as_ref().map(|e| e.emotions[3]))
            .fold(0.0_f32, f32::max);
        assert!(max_head > 0.01, "expected non-zero prosody head motion, got {max_head}");
        assert!(max_happy > 0.2, "expected non-zero happy emotion with happy hint, got {max_happy}");
        for f in &frames {
            let ex = f.extras.as_ref().unwrap();
            assert!(ex.morphs.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)));
            assert!(ex.emotions.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)));
            assert!(ex.head.iter().all(|v| v.is_finite() && (-0.25..=0.25).contains(v)));
        }
    }
}
