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

pub const RATE: u32 = 16_000;

pub struct Frame {
    pub samples: Vec<f32>,
    /// When the frame was read (events::now()).
    pub read_at: f64,
}

pub enum Source {
    Mic { device: String },
    File { path: String, realtime: bool },
}

impl Source {
    fn command(&self) -> (Command, bool) {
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
                c.args(["-loglevel", "error", "-i", path, "-f", "s16le", "-ac", "1", "-ar", "16000", "-"]);
                (c, *realtime)
            }
        }
    }

    /// Starts the source. Frames stop when the source ends or the receiver is dropped.
    pub fn start(&self, frame_samples: usize) -> Result<(mpsc::Receiver<Frame>, Child)> {
        let (mut cmd, realtime) = self.command();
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
