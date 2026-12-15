//! Listen harness: mic → VAD → Whisper, shown live in a window, logged to runs/*.jsonl.
//!
//!     cargo run --release --bin listen -- --native      # native operator window
//!     cargo run --release --bin listen                  # legacy local browser
//!     cargo run --release --bin listen -- --list-mics
//!     cargo run --release --bin listen -- --device NAME
//!     cargo run --release --bin listen -- --file x.wav  # a file instead of the mic

use anyhow::Result;
use clap::Parser;
use std::path::PathBuf;
use vtuber::asr::WhisperEngine;
use vtuber::audio::{list_mics, Source};
use vtuber::audit::{AuditStore, ReviewQueue};
use vtuber::avatar::{backend_from_config, AvatarRig, DryRunAvatar};
use vtuber::computer::{DryRunComputer, KillSwitch};
use vtuber::session::Session;
use vtuber::vad::SileroVad;
use std::sync::{Arc, Mutex};
#[cfg(feature = "desktop")]
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(feature = "desktop")]
#[path = "listen/native.rs"]
mod native;
use vtuber::brain::Brain;
use vtuber::embed::{Bge, MODEL_DIR};
use vtuber::llm::{Llm, OpenAiCompat};
use vtuber::memory::Memory;
use vtuber::voice;
use vtuber::{config, ui};

#[derive(Parser)]
struct Args {
    #[arg(long, default_value = "config.toml")]
    config: PathBuf,
    /// PipeWire mic name (see --list-mics)
    #[arg(long)]
    device: Option<String>,
    /// Transcribe an audio file (played in real time) instead of the mic
    #[arg(long)]
    file: Option<String>,
    #[arg(long)]
    list_mics: bool,
    /// Don't open the window (the page is still served)
    #[arg(long)]
    no_window: bool,
    /// Show the native desktop window instead of the browser UI
    #[cfg(feature = "desktop")]
    #[arg(long, conflicts_with = "no_window")]
    native: bool,
}

fn main() -> Result<()> {
    let args = Args::parse();
    if args.list_mics {
        for m in list_mics()? {
            println!("{m}");
        }
        return Ok(());
    }
    let session = Session::new();
    let status = Arc::new(Mutex::new(serde_json::json!({"ok": false, "brain": "brain: off"})));
    #[cfg(feature = "desktop")]
    if args.native {
        return run_native(args, session, status);
    }
    tokio::runtime::Runtime::new()?.block_on(listen(args, session, status, None))
}

#[cfg(feature = "desktop")]
fn run_native(args: Args, session: Session, status: Arc<Mutex<serde_json::Value>>) -> Result<()> {
    // Subscribe before starting the worker so the window cannot miss session_start.
    let events = session.bus.subscribe();
    let (quit, quit_rx) = tokio::sync::watch::channel(false);
    let done = Arc::new(AtomicBool::new(false));
    let worker_done = done.clone();
    let worker_status = status.clone();
    let (commands, requests) = tokio::sync::mpsc::channel(32);
    let meter = session.meter.clone();
    let muted = session.muted.clone();
    let worker_quit = quit.clone();
    let worker = std::thread::spawn(move || {
        // Set done even if the worker unwinds, so the window can close.
        struct MarkDone(Arc<AtomicBool>);
        impl Drop for MarkDone {
            fn drop(&mut self) { self.0.store(true, Ordering::Release); }
        }
        let _done = MarkDone(worker_done.clone());
        let runtime = tokio::runtime::Runtime::new()?;
        runtime.block_on(async move {
            let signal_done = worker_done.clone();
            let signal_task = tokio::spawn(async move {
                wait_for_signal().await;
                let _ = worker_quit.send(true);
                signal_done.store(true, Ordering::Release);
            });
            let result = listen(args, session, worker_status, Some((quit_rx, requests))).await;
            signal_task.abort();
            result
        })
    });
    let window_result = native::run(commands, meter, muted, status, done, events);
    let _ = quit.send(true);
    let worker_result = worker.join().map_err(|_| anyhow::anyhow!("listener thread panicked"))?;
    window_result?;
    worker_result
}

#[cfg(feature = "desktop")]
type Desktop = (tokio::sync::watch::Receiver<bool>, tokio::sync::mpsc::Receiver<native::Command>);
#[cfg(not(feature = "desktop"))]
type Desktop = (tokio::sync::watch::Receiver<bool>, ());

async fn listen(
    args: Args,
    session: Session,
    status: Arc<Mutex<serde_json::Value>>,
    desktop: Option<Desktop>,
) -> Result<()> {
    let (mut quit, _requests) = desktop.unzip();
    let mut cfg = config::load(&args.config)?;
    if let Some(d) = args.device {
        cfg.audio.device = d;
    }
    let source = match &args.file {
        Some(path) => Source::File { path: path.clone(), realtime: true },
        None => Source::Mic { device: cfg.audio.device.clone() },
    };
    if quit.as_ref().is_some_and(|q| *q.borrow()) { return Ok(()); }
    eprintln!("Loading Whisper ({})…", cfg.asr.model_path);
    let t = std::time::Instant::now();
    let engine = WhisperEngine::load(&cfg.asr)?;
    if quit.as_ref().is_some_and(|q| *q.borrow()) { return Ok(()); }
    let vad = SileroVad::new()?;
    eprintln!("Models loaded in {:.2}s", t.elapsed().as_secs_f64());
    if quit.as_ref().is_some_and(|q| *q.borrow()) { return Ok(()); }

    let stamp = timestamp();
    let brain_rx = session.bus.subscribe();
    let brain = if cfg.brain.enabled { start_brain(&cfg, &stamp, &session, status.clone()).await } else { None };
    if quit.as_ref().is_some_and(|q| *q.borrow()) { return Ok(()); }
    let prune_task = brain.as_ref().and_then(|b| spawn_audit_pruner(b));
    #[cfg(feature = "desktop")]
    if let Some(rx) = _requests {
        tokio::spawn(native::commands::serve(rx, session.bus.clone(), session.muted.clone(), brain.clone()));
    }
    match ui::serve_with_brain(
        session.bus.clone(), session.meter.clone(), session.muted.clone(), status.clone(),
        cfg.ui.port, brain.clone(), cfg.audit.freshness_ttl_s, cfg.audit.label_retention_days,
        cfg.avatar.vrm_path.clone().into(),
    ).await {
        Ok(url) => {
            eprintln!("Console URL: {url}");
            if quit.is_none() && !args.no_window {
                ui::open_window(&url);
            }
        }
        Err(e) if quit.is_some() => eprintln!("HTTP console skipped: {e}"),
        Err(e) => return Err(e),
    }
    let mic = match &args.file {
        Some(f) => f.clone(),
        None if cfg.audio.device.is_empty() => "default mic".into(),
        None => cfg.audio.device.clone(),
    };
    eprintln!("Listening on {mic}. Ctrl+C to stop.");

    let brain_task = brain.map(|b| tokio::spawn(b.run(brain_rx)));
    let log_path = PathBuf::from("runs").join(format!("{stamp}.jsonl"));
    let shutdown = async {
        if let Some(ref mut quit) = quit {
            if !*quit.borrow() {
                let _ = quit.changed().await;
            }
        } else {
            wait_for_signal().await;
        }
    };
    let state = session.run(&cfg, source, log_path.clone(), engine, Box::new(vad), shutdown).await?;
    eprintln!("\n{} transcripts. Log: {}", state.finals.len(), log_path.display());
    if let Some(t) = prune_task {
        t.abort();
    }
    if let Some(t) = brain_task {
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), t).await;
    }
    // Give the window a moment to receive session_end.
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    Ok(())
}

async fn wait_for_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

/// Loads the LLM client, embedder, memory DB. Any failure leaves the brain off with a
/// reason in the window, so transcription still works.
async fn start_brain(cfg: &config::Config, session_id: &str, session: &Session, status: Arc<Mutex<serde_json::Value>>) -> Option<Arc<Brain>> {
    let off = |why: String| {
        eprintln!("Brain off: {why}");
        *status.lock().unwrap() = serde_json::json!({"ok": false, "brain": format!("brain off: {why}")});
        None
    };
    if cfg.llm.backend != "api" {
        return match vtuber::llm::from_config(&cfg.llm).await {
            Ok(llm) => match vtuber::llm::from_config(&thinker_cfg(cfg)).await {
                Ok(thinker) => finish_brain(cfg, session_id, session, status, llm, thinker, &cfg.llm.backend).await,
                Err(e) => off(format!("{e:#}")),
            },
            Err(e) => off(format!("{e:#}")),
        };
    }
    let mut speaker_cfg = cfg.llm.clone();
    if speaker_cfg.slot_id.is_none() {
        speaker_cfg.slot_id = Some(0);
    }
    let llm = match OpenAiCompat::from_env(&speaker_cfg) {
        Ok(l) => l,
        Err(e) => return off(e.to_string()),
    };
    let thinker = match OpenAiCompat::from_env(&thinker_cfg(cfg)) {
        Ok(l) => Arc::new(l),
        Err(e) => return off(e.to_string()),
    };
    let llm = Arc::new(llm);
    // Check the model name without delaying startup.
    let model = cfg.llm.model.clone();
    let st = status.clone();
    let check = llm.clone();
    let brain = finish_brain(cfg, session_id, session, status, llm, thinker, &cfg.llm.base_url).await;
    if brain.is_some() {
        tokio::spawn(async move {
            match check.models().await {
                Ok(list) if list.contains(&model) => {}
                Ok(list) => {
                    let msg = format!("model \"{model}\" not offered; set [llm] model to one of: {}", list.join(", "));
                    eprintln!("Warning: {msg}");
                    *st.lock().unwrap() = serde_json::json!({"ok": false, "brain": format!("brain: {msg}")});
                }
                Err(e) => eprintln!("Warning: couldn't list models: {e:#}"),
            }
        });
    }
    brain
}

async fn finish_brain(
    cfg: &config::Config,
    session_id: &str,
    session: &Session,
    status: Arc<Mutex<serde_json::Value>>,
    llm: Arc<dyn Llm>,
    thinker: Arc<dyn Llm>,
    via: &str,
) -> Option<Arc<Brain>> {
    let off = |why: String| {
        eprintln!("Brain off: {why}");
        *status.lock().unwrap() = serde_json::json!({"ok": false, "brain": format!("brain off: {why}")});
        None
    };
    let t = std::time::Instant::now();
    let embedder = match Bge::load(MODEL_DIR) {
        Ok(e) => e,
        Err(e) => return off(e.to_string()),
    };
    let mem = match Memory::open(&cfg.brain.memory_db).await {
        Ok(m) => m,
        Err(e) => return off(e.to_string()),
    };
    let facts = mem.fact_count().await.unwrap_or(0);
    eprintln!("Brain ready in {:.2}s: {} via {via}, {facts} remembered facts", t.elapsed().as_secs_f64(), cfg.llm.model);

    let profiles = mem.load_speakers().await.unwrap_or_default();
    let embedder_voice: Option<Arc<dyn vtuber::speaker_id::SpeakerEmbedder>> = if cfg.identity.enabled {
        match vtuber::speaker_id::EcapaOnnx::load(&cfg.identity.model_path) {
            Ok(e) => Some(Arc::new(e)),
            Err(e) => {
                eprintln!("Speaker ID off ({e})");
                None
            }
        }
    } else {
        None
    };
    let speaker_reg = Arc::new(vtuber::speaker_id::SpeakerRegistry::new(
        cfg.identity.clone(),
        embedder_voice,
        profiles,
    ));
    session.set_speaker_registry(speaker_reg.clone());

    let mut op_cfg = cfg.operator.clone();
    if cfg.identity.unknown_mic_policy == "ignore" {
        op_cfg.ignore_unknown_speakers = true;
    }

    let kill = KillSwitch::new();
    let av_backend = backend_from_config(&cfg.avatar).unwrap_or_else(|e| {
        eprintln!("Avatar fallback to dry-run: {e}");
        Arc::new(DryRunAvatar::new())
    });
    let rig = AvatarRig::new(av_backend, kill.clone(), session.bus.clone()).with_enabled(cfg.avatar.enabled);
    let mut brain = Brain::new(
        cfg.brain.clone(),
        cfg.mood.clone(),
        llm,
        thinker,
        Arc::new(embedder),
        Arc::new(mem),
        session_id.to_string(),
        session.bus.clone(),
    )
    .with_computer(cfg.computer.clone(), kill, Arc::new(DryRunComputer::new()))
    .with_avatar(rig)
    .with_operator(op_cfg)
    .with_speaker_registry(speaker_reg)
    .with_situation(cfg.situation.clone());

    if cfg.audit.enabled {
        match AuditStore::open(&cfg.audit.db_path).await {
            Ok(store) => {
                let _ = store.prune_expired_labels(now_wall()).await;
                let queue = Arc::new(ReviewQueue::new(store));
                brain = brain.with_audit(queue);
            }
            Err(e) => eprintln!("Audit off: {e}"),
        }
    }

    let face_policy = vtuber::face_policy::from_config(&cfg.avatar);
    let avatar_policy_name = face_policy.name();
    eprintln!("Avatar face policy: {avatar_policy_name}");

    let voice_note = if cfg.voice.enabled {
        match voice::from_config_with_face_policy(&cfg.voice, face_policy) {
            Ok(tts) => {
                brain = brain.with_voice(tts, cfg.voice.clone());
                format!("voice: {} ({})", cfg.voice.backend, cfg.voice.model_id)
            }
            Err(e) => {
                eprintln!("Voice off: {e}");
                format!("voice off: {e}")
            }
        }
    } else {
        "voice off (disabled)".to_string()
    };

    *status.lock().unwrap() = serde_json::json!({
        "ok": true,
        "brain": format!("brain: {} · {facts} facts · {voice_note}", cfg.llm.model),
        "voice": voice_note,
        "avatar_policy": avatar_policy_name,
    });

    Some(brain)
}

/// The thinker uses the same backend and model at its own reasoning effort and generous max_tokens.
fn thinker_cfg(cfg: &config::Config) -> vtuber::llm::LlmConfig {
    vtuber::llm::LlmConfig {
        reasoning_effort: cfg.brain.thinker_effort.clone(),
        max_tokens: 450,
        slot_id: Some(1),
        ..cfg.llm.clone()
    }
}

fn now_wall() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn spawn_audit_pruner(brain: &Brain) -> Option<tokio::task::JoinHandle<()>> {
    let queue = brain.audit_queue()?;
    Some(tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(3600));
        tick.tick().await;
        loop {
            tick.tick().await;
            let _ = queue.store().prune_expired_labels(now_wall()).await;
        }
    }))
}

fn timestamp() -> String {
    let out = std::process::Command::new("date").arg("+%Y%m%d-%H%M%S").output();
    out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_else(|_| "run".into())
}
