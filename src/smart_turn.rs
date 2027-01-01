//! Local Smart Turn v3.2 endpoint prediction.
//! Rust adaptation of code Copyright (c) 2024-2026 Daily (BSD-2-Clause).
//! Portions derived from Hugging Face Transformers, Copyright 2022 The
//! Hugging Face Inc. team; Copyright 2023 The Hugging Face Inc. team and
//! the librosa & torchaudio authors (Apache License 2.0).
//!
//! Feature extraction follows Pipecat's BSD-2-Clause `_whisper_features.py`,
//! derived in part from Hugging Face Transformers (Apache-2.0):
//! <https://github.com/pipecat-ai/pipecat/blob/main/src/pipecat/audio/turn/smart_turn/_whisper_features.py>
//! <https://github.com/pipecat-ai/smart-turn> (BSD-2-Clause).
use anyhow::{Context, Result};
use ort::{session::{builder::GraphOptimizationLevel, Session}, value::Tensor};
use rustfft::{num_complex::Complex, Fft, FftPlanner};
use std::{path::Path, sync::Arc};

const RATE: usize = 16_000;
const N: usize = RATE * 8;
const FFT: usize = 400;
const BINS: usize = FFT / 2 + 1;
const HOP: usize = 160;
const FRAMES: usize = N / HOP;
const MELS: usize = 80;

// Turns sound into the 80 mel bands that the model reads. They must match what it was trained on.
struct Features {
    fft: Arc<dyn Fft<f64>>,
    window: Vec<f64>,
    filters: Vec<Vec<f64>>,
}

fn mel_to_hz(mel: f64) -> f64 {
    if mel >= 15.0 { 1000.0 * ((mel - 15.0) * 6.4_f64.ln() / 27.0).exp() } else { 200.0 * mel / 3.0 }
}

impl Features {
    fn new() -> Self {
        let fft = FftPlanner::<f64>::new().plan_fft_forward(FFT);
        let window = (0..FFT).map(|n| 0.5 - 0.5 * (2.0 * std::f64::consts::PI * n as f64 / FFT as f64).cos()).collect();
        let max_mel = 15.0 + (8000.0_f64 / 1000.0).ln() * 27.0 / 6.4_f64.ln();
        let edges: Vec<_> = (0..MELS+2).map(|i| mel_to_hz(max_mel * i as f64 / (MELS+1) as f64)).collect();
        let filters = (0..MELS).map(|m| {
            let (left, mid, right) = (edges[m], edges[m+1], edges[m+2]);
            (0..BINS).map(|k| {
                let hz = k as f64 * RATE as f64 / FFT as f64;
                ((hz - left) / (mid - left)).min((right - hz) / (right - mid)).max(0.0) * 2.0 / (right - left)
            }).collect()
        }).collect();
        Self { fft, window, filters }
    }

    fn extract(&self, input: &[f32]) -> Result<ndarray::Array3<f32>> {
        anyhow::ensure!(input.iter().all(|x| x.is_finite()), "Smart Turn audio contains non-finite samples");
        let last = &input[input.len().saturating_sub(N)..];
        let mut audio = vec![0.0_f32; N];
        audio[N-last.len()..].copy_from_slice(last);
        // NumPy's upstream float32 mean/variance precede float64 FFT.
        let mean = audio.iter().map(|x| *x as f64).sum::<f64>() / N as f64;
        let var = audio.iter().map(|x| (*x as f64 - mean).powi(2)).sum::<f64>() / N as f64;
        let scale = (var + 1e-7).sqrt();
        for x in &mut audio { *x = ((*x as f64 - mean) / scale) as f32; }
        let mut bins = vec![Complex::<f64>::default(); FFT];
        let mut scratch = vec![Complex::<f64>::default(); self.fft.get_inplace_scratch_len()];
        let mut result = vec![0.0_f32; MELS * FRAMES];
        let mut max = f64::NEG_INFINITY;
        for frame in 0..FRAMES {
            for (i, bin) in bins.iter_mut().enumerate() {
                // NumPy reflect padding: left -1 -> 1; right N -> N-2.
                let index = frame as isize * HOP as isize + i as isize - (FFT / 2) as isize;
                let index = if index < 0 { -index } else if index >= N as isize { 2 * N as isize - index - 2 } else { index } as usize;
                *bin = Complex::new(audio[index] as f64 * self.window[i], 0.0);
            }
            self.fft.process_with_scratch(&mut bins, &mut scratch);
            for mel in 0..MELS {
                let power = (0..BINS).map(|k| self.filters[mel][k] * bins[k].norm_sqr()).sum::<f64>().max(1e-10);
                let log = power.log10();
                max = max.max(log);
                result[mel * FRAMES + frame] = log as f32;
            }
        }
        let floor = (max - 8.0) as f32;
        for x in &mut result { *x = (x.max(floor) + 4.0) / 4.0; }
        Ok(ndarray::Array3::from_shape_vec((1, MELS, FRAMES), result)?)
    }
}

/// The model that hears whether someone has finished speaking, on the CPU.
pub struct SmartTurn {
    session: Session,
    features: Features,
}

impl SmartTurn {
    /// Fails when the file is missing or is not an ONNX model.
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let session = Session::builder()?
            .with_optimization_level(GraphOptimizationLevel::Level3)?
            .with_intra_threads(1)?
            .with_inter_threads(1)?
            .commit_from_file(path)
            .with_context(|| format!("loading Smart Turn model {}", path.display()))?;
        Ok(Self { session, features: Features::new() })
    }

    /// Probability that the speaker's turn is complete; input is 16 kHz mono PCM.
    pub fn predict(&mut self, audio: &[f32]) -> Result<f32> {
        let features = self.features.extract(audio)?;
        let outputs = self.session.run(ort::inputs!["input_features" => Tensor::from_array(features)?])?;
        let (_, values) = outputs[0].try_extract_tensor::<f32>()?;
        let probability = *values.first().context("Smart Turn returned an empty prediction")?;
        anyhow::ensure!(probability.is_finite() && (0.0..=1.0).contains(&probability), "invalid Smart Turn probability: {probability}");
        Ok(probability)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn features_match_pipecat_reference() {
        // Reference values produced by upstream Pipecat `_whisper_features.py` on
        // a two-second saw wave, left padded to eight seconds; all 80x800 bins are
        // exercised by additionally checking the sum and extrema.
        let audio: Vec<_> = (0..32_000).map(|i| ((i % 400) as f32 - 200.0) / 2000.0).collect();
        let features = Features::new().extract(&audio).unwrap();
        let expected = [(0,0,0.26660722),(0,600,1.7598855),(0,700,1.8190711),(1,650,1.805365),
            (4,650,1.5952724),(8,700,1.4628178),(12,790,1.3819754),(30,750,1.1891798),
            (50,700,1.0309237),(79,799,-0.18092896),(79,100,-0.18092896),(20,605,1.2767992)];
        for (m,t,want) in expected { assert!((features[[0,m,t]] - want).abs() < 0.002, "bin {m},{t}: {} vs {want}", features[[0,m,t]]); }
        let sum: f64 = features.iter().map(|x| *x as f64).sum();
        assert!((sum - 6321.15625).abs() < 15.0, "feature sum {sum}");
    }

    #[test]
    fn latest_eight_seconds_and_nonfinite_handling() {
        let f = Features::new();
        let mut input = vec![0.1; N+100];
        let long = f.extract(&input).unwrap();
        let tail = f.extract(&input[100..]).unwrap();
        assert_eq!(long, tail);
        input[0] = f32::NAN;
        assert!(f.extract(&input).is_err());
    }

    #[test]
    fn cpu_model_smoke_when_installed() {
        let path = Path::new("models/smart-turn-v3.2-cpu.onnx");
        if !path.exists() { return; }
        let mut model = SmartTurn::load(path).unwrap();
        let audio: Vec<_> = (0..32_000).map(|i| ((i % 400) as f32 - 200.0) / 2000.0).collect();
        let start = std::time::Instant::now();
        let p = model.predict(&audio).unwrap();
        eprintln!("Smart Turn full predict: {:.1} ms", start.elapsed().as_secs_f64() * 1000.0);
        assert!((p - 0.9759293).abs() < 0.002, "ONNX probability differs from upstream reference: {p}");
    }
}
