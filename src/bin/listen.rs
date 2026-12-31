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
    /// PipeWire output sink for Nova's voice
    #[arg(long)]
    voice_sink: Option<String>,
    /// Treat the audio input as an untrusted remote voice call
    #[arg(long)]
    remote_audio: bool,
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
    let startup_mumble = std::env::var_os("NOVA_MUMBLE_AUTOCONNECT").is_some();
    let startup_password = std::env::var("NOVA_MUMBLE_PASSWORD").ok();
    let startup_discord = std::env::var_os("NOVA_DISCORD_AUTOCONNECT").is_some();
    let discord_token = std::env::var("NOVA_DISCORD_TOKEN").ok();
    let reuse_browser = std::env::var_os("NOVA_REUSE_CONSOLE").is_some();
    // No worker threads or async runtime exist yet. Remove the one-shot secret before
    // starting any children; the Mumble helper receives it explicitly when needed.
    unsafe {
        std::env::remove_var("NOVA_MUMBLE_AUTOCONNECT");
        std::env::remove_var("NOVA_MUMBLE_PASSWORD");
        std::env::remove_var("NOVA_DISCORD_AUTOCONNECT");
        std::env::remove_var("NOVA_DISCORD_TOKEN");
        std::env::remove_var("NOVA_REUSE_CONSOLE");
    }
    let mute_path = std::env::var_os("NOVA_MUTE_SETTINGS")
        .map(PathBuf::from).unwrap_or_else(|| PathBuf::from("data/mutes.json"));
    let mutes = vtuber::mute::MuteStore::open(mute_path)?;
    let session = Session::new().with_mutes(mutes);
    let status = Arc::new(Mutex::new(serde_json::json!({"ok": false, "brain": "brain: off"})));
    let (restart, quit_rx) = vtuber::mumble_control::RestartCoordinator::new();
    let mumble_slot: Arc<Mutex<Option<Arc<vtuber::mumble_control::MumbleController>>>> = Arc::new(Mutex::new(None));
    #[cfg(feature = "desktop")]
    if args.native {
        let result = run_native(args, session, status, restart.clone(), quit_rx, startup_mumble, startup_password, startup_discord, discord_token, mumble_slot.clone());
        shutdown_mumble(mumble_slot)?;
        result?;
        return restart_process(restart.take_target());
    }
    let runtime = tokio::runtime::Runtime::new()?;
    let result = runtime.block_on(listen(args, session, status, None, restart.clone(), quit_rx, startup_mumble, startup_password, startup_discord, discord_token, mumble_slot.clone(), reuse_browser));
    drop(runtime);
    shutdown_mumble(mumble_slot)?;
    result?;
    restart_process(restart.take_target())
}

fn shutdown_mumble(slot: Arc<Mutex<Option<Arc<vtuber::mumble_control::MumbleController>>>>) -> Result<()> {
    let controller = slot.lock().unwrap().take();
    if let Some(controller) = controller {
        tokio::runtime::Runtime::new()?.block_on(controller.shutdown());
    }
    Ok(())
}

fn restart_process(target: Option<vtuber::mumble_control::RestartTarget>) -> Result<()> {
    use vtuber::mumble_control::RestartTarget;
    let Some(target) = target else { return Ok(()) };
    let mut command = std::process::Command::new(std::env::current_exe()?);
    command.args(std::env::args_os().skip(1));
    command.env("NOVA_REUSE_CONSOLE", "1");
    command.env_remove("NOVA_MUMBLE_AUTOCONNECT").env_remove("NOVA_MUMBLE_PASSWORD")
        .env_remove("NOVA_DISCORD_AUTOCONNECT").env_remove("NOVA_DISCORD_TOKEN");
    match target {
        RestartTarget::Mumble(password) => {
            command.env("NOVA_MUMBLE_AUTOCONNECT", "1");
            if let Some(password) = password { command.env("NOVA_MUMBLE_PASSWORD", password); }
            else { command.env_remove("NOVA_MUMBLE_PASSWORD"); }
        }
        RestartTarget::Discord(token) => {
            command.env("NOVA_DISCORD_AUTOCONNECT", "1").env("NOVA_DISCORD_TOKEN", token);
        }
        RestartTarget::Local => { command.env_remove("NOVA_MUMBLE_AUTOCONNECT").env_remove("NOVA_MUMBLE_PASSWORD"); }
    }
    #[cfg(unix)]
    {
        // Replace this process after the old runtime and helper have stopped. This
        // also keeps a container's supervised process alive across reconnections.
        use std::os::unix::process::CommandExt;
        Err(command.exec().into())
    }
    #[cfg(not(unix))]
    {
        command.spawn()?;
        Ok(())
    }
}

#[cfg(feature = "desktop")]
fn run_native(args: Args, session: Session, status: Arc<Mutex<serde_json::Value>>,
    restart: Arc<vtuber::mumble_control::RestartCoordinator>, quit_rx: tokio::sync::watch::Receiver<bool>,
    startup_mumble: bool, startup_password: Option<String>, startup_discord: bool, discord_token: Option<String>,
    mumble_slot: Arc<Mutex<Option<Arc<vtuber::mumble_control::MumbleController>>>>) -> Result<()> {
    // Subscribe before starting the worker so the window cannot miss session_start.
    let events = session.bus.subscribe();
    let quit = restart.quit.clone();
    let done = Arc::new(AtomicBool::new(false));
    let worker_done = done.clone();
    let worker_status = status.clone();
    let (commands, requests) = tokio::sync::mpsc::channel(32);
    let meter = session.meter.clone();
    let muted = session.muted.clone();
    let worker_mumble = mumble_slot.clone();
    let worker = std::thread::spawn(move || {
        // Set done even if the worker unwinds, so the window can close.
        struct MarkDone(Arc<AtomicBool>);
        impl Drop for MarkDone {
            fn drop(&mut self) { self.0.store(true, Ordering::Release); }
        }
        let _done = MarkDone(worker_done.clone());
        let runtime = tokio::runtime::Runtime::new()?;
        runtime.block_on(async move {
            listen(args, session, worker_status, Some(requests), restart, quit_rx, startup_mumble, startup_password, startup_discord, discord_token, worker_mumble, false).await
        })
    });
    let window_result = native::run(commands, meter, muted, status, done, events, mumble_slot);
    let _ = quit.send(true);
    let worker_result = worker.join().map_err(|_| anyhow::anyhow!("listener thread panicked"))?;
    window_result?;
    worker_result
}

#[cfg(feature = "desktop")]
type Desktop = tokio::sync::mpsc::Receiver<native::Command>;
#[cfg(not(feature = "desktop"))]
type Desktop = ();

async fn listen(
    args: Args,
    session: Session,
    status: Arc<Mutex<serde_json::Value>>,
    desktop: Option<Desktop>,
    restart: Arc<vtuber::mumble_control::RestartCoordinator>,
    mut quit: tokio::sync::watch::Receiver<bool>,
    startup_mumble: bool,
    startup_password: Option<String>,
    startup_discord: bool,
    discord_token: Option<String>,
    mumble_slot: Arc<Mutex<Option<Arc<vtuber::mumble_control::MumbleController>>>>,
    reuse_browser: bool,
) -> Result<()> {
    let native_window = desktop.is_some();
    let _requests = desktop;
    let signal_quit = restart.quit.clone();
    let signal_task = tokio::spawn(async move { wait_for_signal().await; signal_quit.send_replace(true); });
    let mut cfg = config::load(&args.config)?;
    let session = if cfg.smart_turn.enabled {
        session.with_smart_turn(&cfg.smart_turn.model_path)
    } else {
        session
    };
    if let Some(d) = args.device {
        cfg.audio.device = d;
    }
    if let Some(sink) = args.voice_sink {
        cfg.voice.sink = sink;
    }
    let mut startup_error = None;
    use vtuber::mumble_control::VoiceConnection;
    let mut connection = if startup_mumble && startup_discord {
        startup_error = Some("Only one voice service can be connected at a time".into());
        None
    } else if startup_discord && args.file.is_none() {
        match (vtuber::discord::DiscordSettings::load(), discord_token.as_deref()) {
            (Ok(settings), Some(token)) => match vtuber::discord::DiscordConnection::connect(&settings, token).await {
                Ok(connection) => Some(VoiceConnection::Discord(connection)),
                Err(e) => { startup_error = Some(format!("Connection failed: {e:#}")); None },
            },
            (Err(e), _) => { startup_error = Some(format!("Could not load Discord settings: {e:#}")); None },
            (_, None) => { startup_error = Some("Discord bot token is required".into()); None },
        }
    } else if startup_mumble && args.file.is_none() {
        match vtuber::mumble::MumbleSettings::load() {
            Ok(settings) => match vtuber::mumble::MumbleConnection::connect(&settings, startup_password.as_deref()).await {
                Ok(connection) => Some(VoiceConnection::Mumble(connection)),
                Err(e) => { startup_error = Some(format!("Connection failed: {e:#}")); None },
            },
            Err(e) => { startup_error = Some(format!("Could not load Mumble settings: {e:#}")); None },
        }
    } else { None };
    if let Some(c) = connection.as_mut() {
        if !c.is_running() { connection = None; startup_error = Some("Voice service disconnected during startup".into()); }
    }
    if let Some(c) = &connection {
        let (source, sink, service) = match c {
            VoiceConnection::Mumble(c) => (&c.source, &c.sink, "mumble"),
            VoiceConnection::Discord(c) => (&c.source, &c.sink, "discord"),
        };
        cfg.audio.device = source.clone();
        cfg.voice.sink = sink.clone();
        session.remote_source.send_replace(Some(source.clone()));
        *session.remote_sink.lock().unwrap() = Some(sink.clone());
        *session.remote_service.lock().unwrap() = Some(service.into());
    }
    if args.remote_audio || connection.is_some() {
        cfg.situation.mode = "voice_call".into();
        cfg.identity.untrusted_mic = true;
        cfg.identity.enabled = false;
        cfg.identity.auto_enroll_owner = false;
        cfg.identity.unknown_mic_policy = "tag".into();
        cfg.operator.ignore_unknown_speakers = false;
    }
    let source = match &args.file {
        Some(path) => Source::File { path: path.clone(), realtime: true },
        None => Source::Mic { device: cfg.audio.device.clone() },
    };
    if *quit.borrow() { return Ok(()); }
    eprintln!("Loading Whisper ({})…", cfg.asr.model_path);
    let t = std::time::Instant::now();
    let engine = WhisperEngine::load(&cfg.asr)?;
    if *quit.borrow() { return Ok(()); }
    let vad = SileroVad::new()?;
    eprintln!("Models loaded in {:.2}s", t.elapsed().as_secs_f64());
    if *quit.borrow() { return Ok(()); }

    let stamp = timestamp();
    let brain_rx = session.bus.subscribe();
    let brain = if cfg.brain.enabled { start_brain(&cfg, &stamp, &session, status.clone()).await } else { None };
    let mumble = vtuber::mumble_control::MumbleController::new(connection, restart.clone(), args.file.is_none(), startup_error, startup_discord);
    if let Some(store) = session.mutes.clone() { mumble.attach_mutes(store, session.muted.clone()); }
    *mumble_slot.lock().unwrap() = Some(mumble.clone());
    if *quit.borrow() { return Ok(()); }
    let prune_task = brain.as_ref().and_then(|b| spawn_audit_pruner(b));
    #[cfg(feature = "desktop")]
    if let Some(rx) = _requests {
        tokio::spawn(native::commands::serve(rx, session.bus.clone(), session.muted.clone(), brain.clone(), Some(mumble.clone())));
    }
    match ui::serve_with_avatar_and_mumble(
        session.bus.clone(), session.meter.clone(), session.muted.clone(), status.clone(),
        cfg.ui.port, brain.clone(), cfg.audit.freshness_ttl_s, cfg.audit.label_retention_days,
        cfg.avatar.clone(), Some(mumble.clone()),
    ).await {
        Ok(url) => {
            eprintln!("Console URL: {url}");
            if !native_window && !args.no_window && !reuse_browser {
                ui::open_window(&url);
            }
        }
        Err(e) if native_window => eprintln!("HTTP console skipped: {e}"),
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
    let shutdown = async { if !*quit.borrow() { let _ = quit.changed().await; } };
    let using_mumble = session.remote_source.borrow().is_some();
    let state = session.run(&cfg, source, log_path.clone(), engine, Box::new(vad), shutdown).await?;
    if using_mumble && !*quit.borrow() { mumble.connection_lost().await; }
    eprintln!("\n{} transcripts. Log: {}", state.finals.len(), log_path.display());
    if let Some(t) = prune_task {
        t.abort();
    }
    if let Some(t) = brain_task {
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), t).await;
    }
    signal_task.abort();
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
    if let Some(gate) = session.active_input_gate() { brain = brain.with_input_gate(gate); }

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
        match voice::from_config_with_routing(&cfg.voice, face_policy, session.remote_sink.clone()) {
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
        max_tokens: 900,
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
