//! Replays a recorded session with different VAD settings and scores each one against a
//! reference transcript of the whole recording: which words get lost, and how often
//! sentences get split.
//!
//!     cargo run --release --bin replay -- runs/<session>/session.wav
//!     cargo run --release --bin replay -- runs/<s>/session.wav --end-ms 500,700,1000 --end-prob 0.2,0.35

use anyhow::Result;
use clap::Parser;
use vtuber::asr::{Engine, WhisperEngine};
use vtuber::audio::read_file;
use vtuber::config;
use vtuber::vad::{Segment, Segmenter, SileroVad};

#[derive(Parser)]
struct Args {
    file: String,
    #[arg(long, default_value = "config.toml")]
    config: std::path::PathBuf,
    #[arg(long, value_delimiter = ',')]
    end_ms: Vec<u32>,
    #[arg(long, value_delimiter = ',')]
    end_prob: Vec<f32>,
    #[arg(long, value_delimiter = ',')]
    start_prob: Vec<f32>,
    #[arg(long, value_delimiter = ',')]
    tail_keep_ms: Vec<u32>,
    #[arg(long, value_delimiter = ',')]
    min_speech_frames: Vec<usize>,
    /// Print each utterance for every setting
    #[arg(long)]
    verbose: bool,
}

// Lower case words without punctuation, so that only the words are compared.
fn words(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|w| w.chars().filter(|c| c.is_alphanumeric() || *c == '\'').collect::<String>().to_lowercase())
        .filter(|w| !w.is_empty())
        .collect()
}

/// Words of `reference` that `hyp` is missing, and words `hyp` added, by longest common subsequence.
fn diff(reference: &[String], hyp: &[String]) -> (Vec<String>, usize) {
    let (n, m) = (reference.len(), hyp.len());
    let mut dp = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if reference[i] == hyp[j] { dp[i + 1][j + 1] + 1 } else { dp[i + 1][j].max(dp[i][j + 1]) };
        }
    }
    let (mut i, mut j, mut missing, mut matched) = (0, 0, vec![], 0);
    while i < n && j < m {
        if reference[i] == hyp[j] {
            matched += 1;
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            missing.push(reference[i].clone());
            i += 1;
        } else {
            j += 1;
        }
    }
    missing.extend(reference[i..].iter().cloned());
    (missing, m - matched)
}

fn or<T: Clone>(v: &[T], d: T) -> Vec<T> {
    if v.is_empty() { vec![d] } else { v.to_vec() }
}

#[tokio::main]
async fn main() -> Result<()> {
    let a = Args::parse();
    let cfg = config::load(&a.config)?;
    let audio = read_file(&a.file).await?;
    let mut whisper = WhisperEngine::load(&cfg.asr)?;
    let t = std::time::Instant::now();
    let reference_text = whisper.transcribe_long(&audio)?;
    let reference = words(&reference_text);
    println!("{:.1}s of audio. Reference ({} words, {:.1}s):\n{reference_text}\n",
             audio.len() as f32 / 16000.0, reference.len(), t.elapsed().as_secs_f32());
    println!("{:>6} {:>8} {:>10} {:>9} {:>5} {:>6} {:>8} {:>9} {:>7}  missing words",
             "end_ms", "end_prob", "start_prob", "tail_keep", "min_f", "utts", "discards", "missing", "extra");

    for &end_ms in &or(&a.end_ms, cfg.vad.end_ms) {
        for &end_prob in &or(&a.end_prob, cfg.vad.end_prob) {
            for &start_prob in &or(&a.start_prob, cfg.vad.start_prob) {
                for &tail_keep_ms in &or(&a.tail_keep_ms, cfg.vad.tail_keep_ms) {
                    for &min_speech_frames in &or(&a.min_speech_frames, cfg.vad.min_speech_frames) {
                        let vad_cfg = config::VadConfig {
                            end_ms,
                            end_prob,
                            start_prob,
                            tail_keep_ms,
                            min_speech_frames,
                            ..cfg.vad.clone()
                        };
                        let mut seg = Segmenter::new(vad_cfg, Box::new(SileroVad::new()?));
                        let mut utts = vec![];
                        let mut discards = 0usize;
                        for chunk in audio.chunks(512) {
                            let mut f = chunk.to_vec();
                            f.resize(512, 0.0);
                            match seg.push(f) {
                                Some(Segment::End(u)) => utts.push(u),
                                Some(Segment::Discard { .. }) => discards += 1,
                                _ => {}
                            }
                        }
                        match seg.flush() {
                            Some(Segment::End(u)) => utts.push(u),
                            Some(Segment::Discard { .. }) => discards += 1,
                            _ => {}
                        }
                        let mut hyp_text = String::new();
                        for u in &utts {
                            let t = whisper.transcribe(u, cfg.asr.final_beam_size)?.text;
                            if a.verbose {
                                println!("    | {t}");
                            }
                            hyp_text.push_str(&t);
                            hyp_text.push(' ');
                        }
                        let (missing, extra) = diff(&reference, &words(&hyp_text));
                        let pct = 100.0 * missing.len() as f32 / reference.len().max(1) as f32;
                        let shown: Vec<_> = missing.iter().take(12).map(String::as_str).collect();
                        println!("{end_ms:>6} {end_prob:>8} {start_prob:>10} {tail_keep_ms:>9} {min_speech_frames:>5} {:>6} {discards:>8} {:>4} {pct:>3.0}% {extra:>7}  {}",
                                 utts.len(), missing.len(), shown.join(" "));
                    }
                }
            }
        }
    }
    println!("\n'missing' = reference words not in the live-style transcript. The reference itself");
    println!("can be wrong too, so read the missing words, not just the count.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_normalizes_and_keeps_apostrophes() {
        assert_eq!(
            words("Hello, world! It's 2026... test."),
            vec!["hello", "world", "it's", "2026", "test"]
        );
    }

    #[test]
    fn diff_counts_missing_and_extra() {
        let r = words("the quick brown fox");
        assert_eq!(diff(&r, &r), (vec![], 0));

        let h = words("the fast fox jumps");
        assert_eq!(diff(&r, &h), (vec!["quick".into(), "brown".into()], 2));
        assert_eq!(diff(&r, &[]), (r, 0));
    }
}
