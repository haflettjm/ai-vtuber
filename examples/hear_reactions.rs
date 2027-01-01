//! Prints how strongly each WAV shows laughter, cheering and sighs, and the CPU time spent.
//!
//!     cargo run --release --example hear_reactions -- models/ced-tiny-audio-tagging.onnx clip.wav ...
use anyhow::Result;

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let model = args.next().unwrap_or_else(|| "models/ced-tiny-audio-tagging.onnx".into());
    let mut tagger = vtuber::reactions::Tagger::load(&model)?;
    let (mut audio_s, mut spent) = (0.0, std::time::Duration::ZERO);
    for file in args {
        let pcm = vtuber::audio::read_file(&file).await?;
        let started = std::time::Instant::now();
        let s = tagger.score(&pcm)?;
        spent += started.elapsed();
        audio_s += pcm.len() as f64 / 16_000.0;
        println!("{:.3}\t{:.3}\t{:.3}\t{file}", s.laugh, s.cheer, s.sigh);
    }
    eprintln!("{audio_s:.1} s of audio, {:.1} ms of work per second of audio", spent.as_secs_f64() * 1000.0 / audio_s.max(0.001));
    Ok(())
}
