//! Audio sources: 16 kHz mono f32 frames of `frame_samples`.
//!
//! The mic is read through PipeWire's `pw-record` and files through `ffmpeg`, so no audio
//! libraries or root access are needed. Frames arrive on a channel; each carries the
//! time it was read so the pipeline can measure its own backlog.

use anyhow::{bail, Context, Result};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};
use tokio::sync::mpsc;

/// Samples per second of everything Nova hears.
pub const RATE: u32 = 16_000;

/// A piece of sound, mono.
pub struct Frame {
    /// From -1 to 1. Always as many as were asked for; the end of a file is filled with silence.
    pub samples: Vec<f32>,
    /// When the frame was read (events::now()).
    pub read_at: f64,
}

/// Where sound comes from. The program behind it is stopped when its `Child` is dropped.
#[derive(Clone)]
pub enum Source {
    Mic { device: String },
    File { path: String, realtime: bool },
    #[cfg(test)]
    TestProcess { script: std::path::PathBuf, counter: std::path::PathBuf },
}

impl Source {
    fn command_at(&self, offset_s: f64) -> (Command, bool) {
        match self {
            Source::Mic { device } => {
                let mut c = Command::new("pw-record");
                c.args(["--raw", "--rate", "16000", "--channels", "1", "--format", "s16", "--latency", "20ms"]);
                if !device.is_empty() {
                    c.args(["--target", device]);
                }
                c.arg("-");
                (c, false)
            }
            Source::File { path, realtime } => {
                let mut c = Command::new("ffmpeg");
                c.args(["-loglevel", "error"]);
                if offset_s > 0.0 { c.args(["-ss", &format!("{offset_s:.3}")]); }
                c.args(["-i", path, "-f", "s16le", "-ac", "1", "-ar", "16000", "-"]);
                (c, *realtime)
            }
            #[cfg(test)]
            Source::TestProcess { script, counter } => {
                let mut c = Command::new("python3");
                c.arg("-u").arg(script).arg(counter);
                (c, false)
            }
        }
    }

    /// Starts the source. Frames stop when the source ends or the receiver is dropped.
    pub fn start(&self, frame_samples: usize) -> Result<(mpsc::Receiver<Frame>, Child)> {
        self.start_at(frame_samples, 0.0)
    }

    /// Start at an elapsed file position after a capture reset. Live sources ignore the offset.
    pub fn start_at(&self, frame_samples: usize, offset_s: f64) -> Result<(mpsc::Receiver<Frame>, Child)> {
        let (mut cmd, realtime) = self.command_at(offset_s.max(0.0));
        let mut child = cmd
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .context("starting audio process (is pw-record / ffmpeg installed?)")?;
        let mut stdout = child.stdout.take().context("no stdout")?;
        let (tx, rx) = mpsc::channel(256);
        let frame_dur = Duration::from_secs_f64(frame_samples as f64 / RATE as f64);
        tokio::spawn(async move {
            let mut buf = vec![0u8; frame_samples * 2];
            let mut next = tokio::time::Instant::now();
            loop {
                let mut filled = 0;
                while filled < buf.len() {
                    match stdout.read(&mut buf[filled..]).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => filled += n,
                    }
                }
                if filled == 0 {
                    break;
                }
                buf[filled..].fill(0); // pad the last frame with silence
                let samples = buf.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).collect();
                if tx.send(Frame { samples, read_at: crate::events::now() }).await.is_err() {
                    break;
                }
                if realtime {
                    next += frame_dur;
                    tokio::time::sleep_until(next).await;
                }
                if filled < buf.len() {
                    break;
                }
            }
        });
        Ok((rx, child))
    }
}

/// PipeWire input devices (excluding monitors of outputs).
pub fn list_mics() -> Result<Vec<String>> {
    let out = std::process::Command::new("pactl").args(["list", "short", "sources"]).output()?;
    if !out.status.success() {
        bail!("pactl failed");
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.split('\t').nth(1))
        .filter(|n| !n.ends_with(".monitor"))
        .map(String::from)
        .collect())
}

/// Decodes a whole file to samples (tests and benchmarks).
pub async fn read_file(path: &str) -> Result<Vec<f32>> {
    let src = Source::File { path: path.into(), realtime: false };
    let (mut rx, _child) = src.start(512)?;
    let mut all = Vec::new();
    while let Some(f) = rx.recv().await {
        all.extend_from_slice(&f.samples);
    }
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn file_capture_can_resume_without_replaying_muted_portion() {
        if std::process::Command::new("ffmpeg").arg("-version").output().is_err() { return; }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("replay.wav");
        let spec = hound::WavSpec { channels: 1, sample_rate: RATE, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut wav = hound::WavWriter::create(&path, spec).unwrap();
        for _ in 0..RATE { wav.write_sample(20_000i16).unwrap(); }
        for _ in 0..RATE { wav.write_sample(2_000i16).unwrap(); }
        wav.finalize().unwrap();
        let source = Source::File { path: path.to_string_lossy().into(), realtime: true };
        let (mut frames, _child) = source.start_at(512, 1.1).unwrap();
        let frame = tokio::time::timeout(Duration::from_secs(5), frames.recv()).await.unwrap().unwrap();
        assert!((frame.samples[0] - 2_000.0 / 32_768.0).abs() < 0.01);
    }
}
