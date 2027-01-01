//! Re-runs saved utterance WAVs through Silero and Whisper at several input gains.
//! Shows what more input gain would do for a quiet recording. It can also enroll the owner's voice
//! from files and time the speaker and face models.
//!
//!     cargo run --release --bin probe -- runs/<session>/*.wav --gains 1,2,4,8

use anyhow::Result;
use clap::Parser;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;
use vtuber::asr::{Engine, WhisperEngine};
use vtuber::audio::read_file;
use vtuber::config::{self, AsrConfig};
use vtuber::memory::Memory;
use vtuber::speaker_id::{EcapaOnnx, SpeakerEmbedder, SpeakerRegistry};
use vtuber::vad::{SileroVad, SpeechProb};

#[derive(Parser)]
struct Args {
    files: Vec<String>,
    #[arg(long, default_value = "1,2,4,8", value_delimiter = ',')]
    gains: Vec<f32>,
    #[arg(long)]
    enroll_wav: Vec<String>,
    #[arg(long)]
    bench_avatar: bool,
    #[arg(long, default_value = "config.toml")]
    config: PathBuf,
}

#[tokio::main]
async fn main() -> Result<()> {
    let a = Args::parse();
    if !a.enroll_wav.is_empty() {
        let cfg = config::load(&a.config)?;
        let ecapa = Arc::new(EcapaOnnx::load(&cfg.identity.model_path)?);
        let mem = Memory::open(&cfg.brain.memory_db).await?;
        let profiles = mem.load_speakers().await.unwrap_or_default();
        let reg = SpeakerRegistry::new(cfg.identity.clone(), Some(ecapa.clone()), profiles);
        for w in &a.enroll_wav {
            let pcm = read_file(w).await?;
            let t0 = Instant::now();
            let emb = ecapa.embed_voice(&pcm)?;
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            let (tag, _) = reg.identify_mic(&pcm);
            let prof = reg.enroll_embedding(&cfg.identity.owner_name, "owner", &emb, 1);
            mem.upsert_speaker(&prof).await?;
            println!(
                "enrolled {} from {w} ({:.2}s, ecapa {:.1} ms, pre_match={} sim={:?}, samples={})",
                prof.name,
                pcm.len() as f32 / 16000.0,
                ms,
                tag.name,
                tag.similarity,
                prof.samples
            );
        }
        return Ok(());
    }
    if a.bench_avatar {
        let cfg = config::load(&a.config)?;
        let policy = vtuber::face_policy::from_config(&cfg.avatar);
        println!("Avatar face policy: {}", policy.name());
        for f in &a.files {
            let audio = read_file(f).await?;
            let dur_s = audio.len() as f64 / 16_000.0;
            let mut s16 = Vec::with_capacity(audio.len() * 2);
            for s in &audio {
                let v = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
                s16.extend_from_slice(&v.to_le_bytes());
            }
            let t0 = Instant::now();
            let frames = policy.infer_pcm_s16le(&s16, 16_000, "neutral");
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            let rtf = (dur_s * 1000.0) / ms.max(0.001);
            let peak_jaw = frames
                .iter()
                .filter_map(|fr| fr.extras.as_ref().map(|e| e.morphs[17]))
                .fold(0.0_f32, f32::max);
            let mut em_sum = [0.0_f32; 7];
            for fr in &frames {
                if let Some(ex) = &fr.extras {
                    for k in 0..7 {
                        em_sum[k] += ex.emotions[k];
                    }
                }
            }
            let top_em = em_sum
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.total_cmp(b.1))
                .map(|(i, _)| vtuber::face_policy::NEURO_EMOTIONS[i])
                .unwrap_or("neutral");
            println!(
                "  {f}: dur={dur_s:.2}s, frames={}, infer={ms:.1} ms ({rtf:.2}x realtime), peak_jaw={peak_jaw:.3}, top_emotion={top_em}",
                frames.len()
            );
        }
        return Ok(());
    }
    let mut whisper = WhisperEngine::load(&AsrConfig::default())?;
    for f in &a.files {
        let audio = read_file(f).await?;
        let peak = audio.iter().fold(0f32, |m, x| m.max(x.abs()));
        println!("\n{f}  ({:.2}s, peak {peak:.3})", audio.len() as f32 / 16000.0);
        for &g in &a.gains {
            let boosted: Vec<f32> = audio.iter().map(|x| (x * g).clamp(-1.0, 1.0)).collect();
            let mut vad = SileroVad::new()?;
            let probs: Vec<f32> = boosted.chunks_exact(512).map(|c| vad.prob(c)).collect();
            let avg = probs.iter().sum::<f32>() / probs.len().max(1) as f32;
            let speech = probs.iter().filter(|p| **p >= 0.5).count() as f32 / probs.len().max(1) as f32;
            let n_conf = probs.iter().filter(|p| **p >= 0.5).count();
            let t = whisper.transcribe(&boosted, 5)?;
            println!("  gain {g:>4}: prob avg {avg:.2}, frames ≥0.5 {:>3.0}% ({n_conf} frames), no_speech {:.2}, token_p {:.2}  → {}",
                     speech * 100.0, t.no_speech_prob, t.avg_token_prob, t.text);
        }
    }
    Ok(())
}
