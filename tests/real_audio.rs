//! End-to-end tests on generated speech (espeak-ng) with the real Silero VAD and Whisper.
//! Skipped when espeak-ng, ffmpeg or the Whisper model is missing.

use std::path::{Path, PathBuf};
use std::process::Command;
use vtuber::asr::{Engine, WhisperEngine};
use vtuber::audio::{read_file, Source};
use vtuber::config::{AsrConfig, Config};
use vtuber::eventlog;
use vtuber::events::{FINAL_TEXT, PERF, SESSION_END, SESSION_START, VOICE_END, VOICE_START};
use vtuber::session::Session;
use vtuber::vad::{Segment, Segmenter, SileroVad};

/// Whisper GPU tests take turns: two Vulkan contexts created and torn down on parallel
/// threads crashed inside the AMD driver (segfault in libdrm_amdgpu, 2026-12-13).
static GPU: std::sync::Mutex<()> = std::sync::Mutex::new(());

const SENTENCE: &str = "the quick brown fox jumps over the lazy dog";

fn have(cmd: &str) -> bool {
    Command::new("which").arg(cmd).output().map(|o| o.status.success()).unwrap_or(false)
}

/// Speech at 16 kHz mono with 1 s of silence on both sides, or None if tools are missing.
fn speech_wav(dir: &Path) -> Option<PathBuf> {
    if !have("espeak-ng") || !have("ffmpeg") || !Path::new(&AsrConfig::default().model_path).exists() {
        eprintln!("skipping: needs espeak-ng, ffmpeg and scripts/fetch-models.sh");
        return None;
    }
    let raw = dir.join("raw.wav");
    let out = dir.join("speech.wav");
    assert!(Command::new("espeak-ng").args(["-s", "150", "-w"]).arg(&raw).arg(SENTENCE).status().unwrap().success());
    assert!(Command::new("ffmpeg")
        .args(["-loglevel", "error", "-y", "-i"]).arg(&raw)
        .args(["-ar", "16000", "-ac", "1", "-af", "adelay=1000,apad=pad_dur=1"]).arg(&out)
        .status().unwrap().success());
    Some(out)
}

#[tokio::test]
async fn silero_finds_exactly_one_utterance() {
    let dir = tempfile::tempdir().unwrap();
    let Some(wav) = speech_wav(dir.path()) else { return };
    let audio = read_file(wav.to_str().unwrap()).await.unwrap();
    let mut seg = Segmenter::new(Default::default(), Box::new(SileroVad::new().unwrap()));
    let mut kinds = vec![];
    for chunk in audio.chunks(512).chain(std::iter::repeat_n(&[0.0f32; 512][..], 40)) {
        let mut f = chunk.to_vec();
        f.resize(512, 0.0);
        match seg.push(f) {
            Some(Segment::Start) => kinds.push("start"),
            Some(Segment::End(_)) => kinds.push("end"),
            Some(Segment::Discard { .. }) => kinds.push("discard"),
            // Only asks whether the turn is over; the end comes on its own.
            Some(Segment::Pause { .. }) => {}
            None => {}
        }
    }
    assert_eq!(kinds, vec!["start", "end"]);
}

#[tokio::test]
async fn whisper_transcribes_speech() {
    let dir = tempfile::tempdir().unwrap();
    let Some(wav) = speech_wav(dir.path()) else { return };
    let audio = read_file(wav.to_str().unwrap()).await.unwrap();
    let _gpu = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let mut engine = WhisperEngine::load(&AsrConfig::default()).unwrap();
    let text = engine.transcribe(&audio, 5).unwrap().text.to_lowercase();
    assert!(text.contains("quick brown fox"), "got: {text}");
}

#[tokio::test]
async fn session_logs_full_lifecycle_with_numbers() {
    let dir = tempfile::tempdir().unwrap();
    let Some(wav) = speech_wav(dir.path()) else { return };
    let log = dir.path().join("run.jsonl");
    let _gpu = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let cfg = Config::default();
    let session = Session::new();
    let state = session
        .run(
            &cfg,
            Source::File { path: wav.to_str().unwrap().into(), realtime: false },
            log.clone(),
            WhisperEngine::load(&cfg.asr).unwrap(),
            Box::new(SileroVad::new().unwrap()),
            std::future::pending(),
        )
        .await
        .unwrap();
    assert_eq!(state.finals.len(), 1);
    assert!(state.finals[0].to_lowercase().contains("quick brown fox"));

    let events = eventlog::read(&log).unwrap();
    let kinds: Vec<_> = events.iter().map(|e| e.kind.as_str()).collect();
    assert_eq!(kinds[0], SESSION_START);
    assert_eq!(*kinds.last().unwrap(), SESSION_END);
    let pos = |k| kinds.iter().position(|x| *x == k).unwrap();
    assert!(pos(VOICE_START) < pos(VOICE_END) && pos(VOICE_END) < pos(FINAL_TEXT));
    assert!(kinds.contains(&PERF));
    let fin = &events[pos(FINAL_TEXT)];
    for k in ["asr_s", "rtf", "audio_s", "wait_s"] {
        assert!(fin.data[k].as_f64().is_some(), "missing {k}");
    }
}

/// Silero must be confident during speech and quiet during silence. This failed with the
/// first VAD library, which skipped Silero's 64-sample context.
#[tokio::test]
async fn silero_probabilities_match_speech_and_silence() {
    use vtuber::vad::SpeechProb;
    let dir = tempfile::tempdir().unwrap();
    let Some(wav) = speech_wav(dir.path()) else { return };
    let audio = read_file(wav.to_str().unwrap()).await.unwrap();
    let mut vad = SileroVad::new().unwrap();
    let probs: Vec<f32> = audio.chunks_exact(512).map(|c| vad.prob(c)).collect();
    let frames_per_s = 16_000 / 512;
    let silence = &probs[..frames_per_s * 9 / 10]; // first ~0.9 s is padding
    let speech = &probs[frames_per_s * 13 / 10..probs.len() - frames_per_s * 3 / 2];
    let mean = |v: &[f32]| v.iter().sum::<f32>() / v.len() as f32;
    eprintln!("silence mean {:.3}, speech mean {:.3}", mean(silence), mean(speech));
    assert!(mean(silence) < 0.1, "silence mean {}", mean(silence));
    assert!(mean(speech) > 0.7, "speech mean {}", mean(speech));
}
