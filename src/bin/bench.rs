//! Whisper benchmark: compares models and thread counts on the same audio.
//!
//!     cargo run --release --bin bench -- --file speech.wav
//!     cargo run --release --bin bench -- --file speech.wav --models tiny.en,base.en,small.en --threads 4,8,16
//!     cargo run --release --features gpu --bin bench -- --file speech.wav   # Vulkan GPU build
//!
//! Prints load time and min / median / p95 transcription time and speed (Whisper ÷ audio).

use anyhow::Result;
use clap::Parser;
use vtuber::asr::{Engine, WhisperEngine};
use vtuber::audio::read_file;
use vtuber::config::AsrConfig;

#[derive(Parser)]
struct Args {
    #[arg(long)]
    file: String,
    #[arg(long, default_value = "small.en", value_delimiter = ',')]
    models: Vec<String>,
    #[arg(long, default_value = "8", value_delimiter = ',')]
    threads: Vec<i32>,
    #[arg(long, default_value_t = 5)]
    runs: usize,
    /// Beam width (1 = fastest guess, as used for live partials)
    #[arg(long, default_value_t = 1)]
    beam: i32,
}

#[tokio::main]
async fn main() -> Result<()> {
    let a = Args::parse();
    let audio = read_file(&a.file).await?;
    let audio_s = audio.len() as f64 / 16_000.0;
    let backend = if cfg!(feature = "gpu") { "GPU (Vulkan)" } else { "CPU" };
    println!("{backend} · {audio_s:.2}s of audio · {} runs each (after 1 warm-up)\n", a.runs);
    println!("{:<12} {:>7} {:>8} {:>8} {:>8} {:>8} {:>7}  text", "model", "threads", "load s", "min s", "med s", "p95 s", "speed");
    for model in &a.models {
        for &threads in &a.threads {
            let cfg = AsrConfig { model_path: format!("models/ggml-{model}.bin"), threads, ..Default::default() };
            let t = std::time::Instant::now();
            let mut engine = match WhisperEngine::load(&cfg) {
                Ok(e) => e,
                Err(e) => {
                    println!("{model:<12} skipped: {e}");
                    break;
                }
            };
            let load = t.elapsed().as_secs_f64();
            let mut text = engine.transcribe(&audio, a.beam)?.text; // warm-up
            let mut times = Vec::with_capacity(a.runs);
            for _ in 0..a.runs {
                let t = std::time::Instant::now();
                text = engine.transcribe(&audio, a.beam)?.text;
                times.push(t.elapsed().as_secs_f64());
            }
            times.sort_by(|x, y| x.partial_cmp(y).unwrap());
            let med = times[times.len() / 2];
            let p95 = times[((times.len() as f64 * 0.95).ceil() as usize).saturating_sub(1)];
            let short: String = text.chars().take(50).collect();
            println!(
                "{model:<12} {threads:>7} {load:>8.2} {:>8.3} {med:>8.3} {p95:>8.3} {:>6.2}×  {short}",
                times[0],
                med / audio_s
            );
        }
    }
    Ok(())
}
