//! Text embeddings for memory and skill search: bge-small-en-v1.5 (384 dims) on the CPU,
//! CLS pooling, L2-normalised (so cosine distance = 1 - dot product).

use anyhow::{anyhow, Result};
use std::sync::Mutex;

/// Numbers in an embedding. Stored vectors have this length, so another model needs a new index.
pub const DIM: usize = 384;
/// Where `scripts/fetch-models.sh` puts the model.
pub const MODEL_DIR: &str = "models/bge-small";
// Longer text is cut.
const MAX_TOKENS: usize = 256;

/// Turns text into a vector, so that texts with a similar meaning can be found.
pub trait Embed: Send + Sync {
    /// A vector of [`DIM`] numbers and length 1.
    fn embed(&self, text: &str) -> Result<Vec<f32>>;
}

/// The bge-small model, on the CPU.
pub struct Bge {
    session: Mutex<ort::session::Session>,
    tokenizer: tokenizers::Tokenizer,
}

impl Bge {
    /// Loads the model and its tokenizer from `dir`. Fails when a file is missing.
    pub fn load(dir: &str) -> Result<Self> {
        use ort::session::{builder::GraphOptimizationLevel, Session};
        let session = Session::builder()?
            .with_optimization_level(GraphOptimizationLevel::Level3)?
            .with_intra_threads(4)?
            .commit_from_file(format!("{dir}/model.onnx"))
            .map_err(|e| anyhow!("loading {dir}/model.onnx: {e} (run scripts/fetch-models.sh)"))?;
        let tokenizer = tokenizers::Tokenizer::from_file(format!("{dir}/tokenizer.json")).map_err(|e| anyhow!("tokenizer: {e}"))?;
        Ok(Self { session: Mutex::new(session), tokenizer })
    }
}

impl Embed for Bge {
    fn embed(&self, text: &str) -> Result<Vec<f32>> {
        use ort::value::Tensor;
        let enc = self.tokenizer.encode(text, true).map_err(|e| anyhow!("tokenize: {e}"))?;
        let n = enc.get_ids().len().min(MAX_TOKENS);
        let to_i64 = |v: &[u32]| v[..n].iter().map(|&x| x as i64).collect::<Vec<_>>();
        let ids = ndarray::Array2::from_shape_vec((1, n), to_i64(enc.get_ids()))?;
        let mask = ndarray::Array2::from_shape_vec((1, n), to_i64(enc.get_attention_mask()))?;
        let types = ndarray::Array2::from_shape_vec((1, n), to_i64(enc.get_type_ids()))?;
        let mut session = self.session.lock().unwrap();
        let out = session.run(ort::inputs![
            "input_ids" => Tensor::from_array(ids)?,
            "attention_mask" => Tensor::from_array(mask)?,
            "token_type_ids" => Tensor::from_array(types)?,
        ])?;
        let hidden = out["last_hidden_state"].try_extract_array::<f32>()?;
        let mut v: Vec<f32> = (0..DIM).map(|i| hidden[[0, 0, i]]).collect();
        normalize(&mut v);
        Ok(v)
    }
}

/// Scales `v` to length 1. A vector of zeros stays as it is.
pub fn normalize(v: &mut [f32]) {
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-12);
    v.iter_mut().for_each(|x| *x /= norm);
}

/// The cosine similarity, -1 to 1. Both vectors must already have length 1.
pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// Deterministic fake for tests: bag of words hashed into DIM buckets.
pub struct FakeEmbed;

impl Embed for FakeEmbed {
    fn embed(&self, text: &str) -> Result<Vec<f32>> {
        let mut v = vec![0f32; DIM];
        for w in text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
            let h = w.bytes().fold(5381u64, |h, b| h.wrapping_mul(33) ^ b as u64);
            v[(h % DIM as u64) as usize] += 1.0;
        }
        normalize(&mut v);
        Ok(v)
    }
}
