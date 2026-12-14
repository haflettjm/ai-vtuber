//! Re-runs saved utterance WAVs through Silero and Whisper at several input gains.
//! Used to tune `audio.gain` from real recordings.
//!
//!     cargo run --release --bin probe -- runs/<session>/*.wav --gains 1,2,4,8

use anyhow::Result;
use clap::Parser;
use vtuber::asr::{Engine, WhisperEngine};
use vtuber::audio::read_file;
use vtuber::config::AsrConfig;
use vtuber::vad::{SileroVad, SpeechProb};

#[derive(Parser)]
struct Args {
    files: Vec<String>,
    #[arg(long, default_value = "1,2,4,8", value_delimiter = ',')]
    gains: Vec<f32>,
}

#[tokio::main]
async fn main() -> Result<()> {
    let a = Args::parse();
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
