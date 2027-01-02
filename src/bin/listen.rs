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
use vtuber::computer::KillSwitch;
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
use vtuber::llm::{brains::Brains, Llm, LlmConfig, OpenAiCompat};
use vtuber::memory::Memory;
use vtuber::rejoin::{self, LastCall, Rejoin};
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
    let rejoin = std::env::var("NOVA_MUMBLE_REJOIN").ok().map(|r| serde_json::from_str::<Rejoin>(&r).unwrap_or_default());
    let earlier_usage = std::env::var("NOVA_USAGE").ok();
    // No worker threads or async runtime exist yet. Remove the one-shot secret before
    // starting any children; the Mumble helper receives it explicitly when needed.
    unsafe {
        std::env::remove_var("NOVA_MUMBLE_AUTOCONNECT");
        std::env::remove_var("NOVA_MUMBLE_PASSWORD");
        std::env::remove_var("NOVA_DISCORD_AUTOCONNECT");
        std::env::remove_var("NOVA_DISCORD_TOKEN");
        std::env::remove_var("NOVA_REUSE_CONSOLE");
        std::env::remove_var("NOVA_MUMBLE_REJOIN");
        std::env::remove_var("NOVA_USAGE");
    }
    let _usage = vtuber::usage::open(vtuber::usage::PATH, earlier_usage);
    let mute_path = std::env::var_os("NOVA_MUTE_SETTINGS")
        .map(PathBuf::from).unwrap_or_else(|| PathBuf::from("data/mutes.json"));
    let mutes = vtuber::mute::MuteStore::open(mute_path)?;
    let session = Session::new().with_mutes(mutes);
    let status = Arc::new(Mutex::new(serde_json::json!({"ok": false, "brain": "brain: off"})));
    let (restart, quit_rx) = vtuber::mumble_control::RestartCoordinator::new();
    let mumble_slot: Arc<Mutex<Option<Arc<vtuber::mumble_control::MumbleController>>>> = Arc::new(Mutex::new(None));
    #[cfg(feature = "desktop")]
    if args.native {
        let result = run_native(args, session, status, restart.clone(), quit_rx, startup_mumble, startup_password, rejoin, startup_discord, discord_token, mumble_slot.clone(), reuse_browser);
        shutdown_mumble(mumble_slot)?;
        result?;
        return restart_process(restart.take_target());
    }
    let runtime = tokio::runtime::Runtime::new()?;
    let result = runtime.block_on(listen(args, session, status, None, restart.clone(), quit_rx, startup_mumble, startup_password, rejoin, startup_discord, discord_token, mumble_slot.clone(), reuse_browser));
    drop(runtime);
    shutdown_mumble(mumble_slot)?;
    result?;
    restart_process(restart.take_target())
}

// Leaves the call, so that the bridge can remove its audio devices.
fn shutdown_mumble(slot: Arc<Mutex<Option<Arc<vtuber::mumble_control::MumbleController>>>>) -> Result<()> {
    let controller = slot.lock().unwrap().take();
    if let Some(controller) = controller {
        tokio::runtime::Runtime::new()?.block_on(controller.shutdown());
    }
    Ok(())
}

// Starts this program again in the same process. Passwords and tokens travel in the environment,
// which the new one reads once and clears.
fn restart_process(target: Option<vtuber::mumble_control::RestartTarget>) -> Result<()> {
    use vtuber::mumble_control::RestartTarget;
    let Some(target) = target else { return Ok(()) };
    let mut command = std::process::Command::new(std::env::current_exe()?);
    command.args(std::env::args_os().skip(1));
    command.env("NOVA_REUSE_CONSOLE", "1");
    // Joining or leaving a call starts Nova again. For the user it is still the same session.
    command.env("NOVA_USAGE", vtuber::usage::handover());
    vtuber::usage::save();
    command.env_remove("NOVA_MUMBLE_AUTOCONNECT").env_remove("NOVA_MUMBLE_PASSWORD")
        .env_remove("NOVA_DISCORD_AUTOCONNECT").env_remove("NOVA_DISCORD_TOKEN").env_remove("NOVA_MUMBLE_REJOIN");
    match target {
        RestartTarget::Rejoin(password, rejoin) => {
            command.env("NOVA_MUMBLE_REJOIN", serde_json::to_string(&rejoin)?);
            if let Some(password) = password { command.env("NOVA_MUMBLE_PASSWORD", password); }
        }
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

// The window must run on the main thread, so the listener gets a thread of its own.
#[cfg(feature = "desktop")]
fn run_native(args: Args, session: Session, status: Arc<Mutex<serde_json::Value>>,
    restart: Arc<vtuber::mumble_control::RestartCoordinator>, quit_rx: tokio::sync::watch::Receiver<bool>,
    startup_mumble: bool, startup_password: Option<String>, rejoin: Option<Rejoin>, startup_discord: bool, discord_token: Option<String>,
    mumble_slot: Arc<Mutex<Option<Arc<vtuber::mumble_control::MumbleController>>>>, reuse_browser: bool) -> Result<()> {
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
            listen(args, session, worker_status, Some(requests), restart, quit_rx, startup_mumble, startup_password, rejoin, startup_discord, discord_token, worker_mumble, reuse_browser).await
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
    rejoin: Option<Rejoin>,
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
    vtuber::safety::use_settings(&cfg.safety);
    let session = if cfg.smart_turn.enabled {
        session.with_smart_turn(&cfg.smart_turn.model_path)
    } else {
        session
    }.with_reactions(cfg.reactions.clone());
    if let Some(d) = args.device {
        cfg.audio.device = d;
    }
    if let Some(sink) = args.voice_sink {
        cfg.voice.sink = sink;
    }
    // Back to the last Mumble call: after a drop, or when Nova was in it when she stopped.
    let last_call = LastCall::load(std::path::Path::new(rejoin::PATH));
    let free = !args.remote_audio && args.file.is_none() && !startup_discord;
    let mut rejoin = rejoin.or_else(|| (free && !startup_mumble && !reuse_browser && last_call.connected).then(|| {
        let hold = (last_call.needed_password && startup_password.is_none()).then(|| rejoin::NEEDS_PASSWORD.to_string());
        Rejoin { hold, ..Default::default() }
    }));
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
                Err(e) => {
                    // A Connect that never worked goes back to local audio. If she was already
                    // meant to be in a call, or was started with one, keep trying.
                    if last_call.connected || !reuse_browser {
                        let hold = e.is::<vtuber::mumble::WrongPassword>().then(|| rejoin::NEEDS_PASSWORD.to_string());
                        rejoin = Some(Rejoin { tries: 1, hold, last_error: Some(format!("{e:#}")) });
                    }
                    startup_error = Some(format!("Connection failed: {e:#}"));
                    None
                },
            },
            Err(e) => { startup_error = Some(format!("Could not load Mumble settings: {e:#}")); None },
        }
    } else { None };
    if let Some(c) = connection.as_mut() {
        if !c.is_running() { connection = None; startup_error = Some("Voice service disconnected during startup".into()); }
    }
    if let Some(VoiceConnection::Mumble(c)) = connection.as_mut() { c.report_to(session.call_voices.clone()); }
    let configured_local_mic = cfg.audio.device.clone();
    if args.file.is_none() && !args.remote_audio {
        session.set_local_mic_device(configured_local_mic);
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
        rejoin = None;
    }
    if rejoin.is_some() {
        // The call's own mutes apply from now on, and no local device is used meanwhile.
        cfg.audio.device = "Mumble call (waiting)".into();
        session.remote_source.send_replace(Some(String::new()));
        *session.remote_sink.lock().unwrap() = Some(String::new());
        *session.remote_service.lock().unwrap() = Some("mumble".into());
    }
    if args.remote_audio || connection.is_some() || rejoin.is_some() {
        cfg.situation.mode = "voice_call".into();
        cfg.identity.untrusted_mic = true;
        if args.remote_audio {
            cfg.identity.enabled = false;
        }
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
    use vtuber::mumble_control::MumbleController;
    let mumble = match (connection, rejoin) {
        (None, Some(rejoin)) => {
            let (route, sink, voices) = (session.remote_source.clone(), session.remote_sink.clone(), session.call_voices.clone());
            MumbleController::waiting(restart.clone(), startup_password, rejoin, move |c| {
                c.report_to(voices.clone());
                *sink.lock().unwrap() = Some(c.sink.clone());
                route.send_replace(Some(c.source.clone()));
            })
        }
        (Some(VoiceConnection::Mumble(c)), _) => MumbleController::in_call(c, restart.clone(), startup_password),
        (connection, _) => MumbleController::new(connection, restart.clone(), args.file.is_none(), startup_error, startup_discord),
    };
    mumble.attach_voices(session.call_voices.clone());
    if let Some(store) = session.mutes.clone() { mumble.attach_mutes(store, session.muted.clone()); }
    if let Some(b) = &brain { vtuber::awareness::watch(b, &mumble); }
    *mumble_slot.lock().unwrap() = Some(mumble.clone());
    if *quit.borrow() { return Ok(()); }
    let prune_task = brain.as_ref().and_then(|b| spawn_audit_pruner(b));
    #[cfg(feature = "desktop")]
    if let Some(rx) = _requests {
        tokio::spawn(native::commands::serve(rx, session.bus.clone(), session.muted.clone(), brain.clone(), Some(mumble.clone())));
    }
    let learner = {
        use vtuber::evolve::learner::{Around, Learner};
        let (a, b, calls) = (brain.clone(), brain.clone(), mumble.clone());
        let around = Around {
            busy: Box::new(move || a.as_ref().is_some_and(|b| b.is_turn_active() || b.hears_someone())),
            in_call: Box::new(move || calls.is_connected() && !calls.people().is_empty()),
            someone_young: Box::new(move || b.as_ref().is_some_and(|b| b.someone_young())),
        };
        Learner::new(&cfg, "runs", around, brain.as_ref().map(|b| (b.embedder(), b.memory())))
    };
    vtuber::telemetry::follow(&session.bus);
    vtuber::safety::use_settings(&cfg.safety);
    if let Some(b) = &brain { learner.hear(b); }
    let learn_task = tokio::spawn(learner.clone().watch(session.bus.subscribe()));
    match ui::serve_with_avatar_and_mumble(
        session.bus.clone(), session.meter.clone(), session.muted.clone(), status.clone(),
        cfg.ui.port, brain.clone(), cfg.audit.freshness_ttl_s, cfg.audit.label_retention_days,
        cfg.avatar.clone(), Some(mumble.clone()), Some(learner.clone()),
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

    let warm_task = brain.clone().map(|b| {
        let mumble = mumble.clone();
        tokio::spawn(vtuber::warm::run(b, session.bus.subscribe(), || vtuber::llm::brains::Brains::shared().map_or(0, |b| b.now().llm.warm_idle_s), move || mumble.is_connected()))
    });
    let brain_task = brain.map(|b| tokio::spawn(b.run(brain_rx)));
    let log_path = PathBuf::from("runs").join(format!("{stamp}.jsonl"));
    let shutdown = async { if !*quit.borrow() { let _ = quit.changed().await; } };
    let using_mumble = session.remote_source.borrow().is_some();
    let state = session.run(&cfg, source, log_path.clone(), engine, Box::new(vad), shutdown).await?;
    if using_mumble && !*quit.borrow() { mumble.connection_lost().await; }
    eprintln!("\n{} transcripts. Log: {}", state.finals.len(), log_path.display());
    learner.stop();
    for t in [prune_task, warm_task, Some(learn_task)].into_iter().flatten() {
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
            Ok(llm) => match vtuber::llm::from_config(&thinker_cfg(cfg, &cfg.llm, false, "", "")).await {
                Ok(thinker) => finish_brain(cfg, session_id, session, status, llm, thinker, None, None, &cfg.llm.model, &cfg.llm.backend).await,
                Err(e) => off(format!("{e:#}")),
            },
            Err(e) => off(format!("{e:#}")),
        };
    }
    let brains = Brains::open(cfg);
    brains.share();
    use vtuber::llm::brains::BrainRole;
    let cfg_for_thinker = cfg.clone();
    let clients = brains
        .client_for_dynamic(BrainRole::Speaker, |b, effort| {
            let thinks = effort != "off";
            let local = vtuber::llm::is_local_url(&b.llm.base_url);
            let mut extra_body = b.llm.extra_body.clone();
            if thinks && local {
                extra_body.insert(
                    "chat_template_kwargs".into(),
                    serde_json::json!({"enable_thinking": true, "reasoning_effort": effort}),
                );
            }
            let reasoning_budget_tokens = if !thinks && local {
                b.llm.reasoning_budget_tokens.or(Some(0))
            } else if thinks && b.llm.reasoning_budget_tokens == Some(0) {
                None
            } else {
                b.llm.reasoning_budget_tokens
            };
            LlmConfig {
                slot_id: b.llm.slot_id.or(Some(0)),
                reasoning_effort: effort.into(),
                reasoning_budget_tokens,
                max_tokens: if thinks { b.llm.max_tokens.max(2400) } else { b.llm.max_tokens },
                timeout_s: if thinks { b.llm.timeout_s.max(45) } else { b.llm.timeout_s },
                extra_body,
                ..b.llm.clone()
            }
        })
        .and_then(|talks| {
            let thinker = brains.client_for_dynamic(BrainRole::Thinker, move |b, effort| {
                thinker_cfg(&cfg_for_thinker, &b.llm, b.thinks || effort != "off", &b.thinker_model, effort)
            })?;
            let summarizer = brains.client_for(BrainRole::Thinker, |b| {
                LlmConfig {
                    reasoning_effort: "off".into(),
                    reasoning_budget_tokens: Some(0),
                    max_tokens: 4096,
                    timeout_s: b.llm.timeout_s.max(45),
                    slot_id: Some(1),
                    ..b.llm.clone()
                }
            })?;
            let vision = brains.client_for_dynamic(BrainRole::Vision, |b, effort| {
                let thinks = effort != "off";
                LlmConfig {
                    vision: "on".into(),
                    reasoning_effort: effort.into(),
                    reasoning_budget_tokens: if thinks { None } else { Some(0) },
                    max_tokens: if thinks { b.llm.max_tokens.max(2400) } else { 800 },
                    timeout_s: b.llm.timeout_s.max(if thinks { 45 } else { 30 }),
                    ..b.llm.clone()
                }
            })?;
            Ok((talks, thinker, summarizer, vision))
        });
    let (llm, thinker, summarizer, vision) = match clients { Ok(c) => c, Err(e) => return off(e.to_string()) };
    let now = brains.now().llm.clone();
    // Check the model name without delaying startup.
    let st = status.clone();
    if !vtuber::llm::is_local_url(&cfg.llm.base_url) && let Ok(account) = OpenAiCompat::from_env(&cfg.llm) {
        let fallback = brains
            .list()
            .iter()
            .find(|b| {
                !vtuber::llm::is_local_url(&b.llm.base_url)
                    && b.llm.base_url != cfg.llm.base_url
                    && b.llm.base_url.to_ascii_lowercase().contains("openuncensored")
            })
            .and_then(|b| OpenAiCompat::from_env(&b.llm).ok())
            .map(Arc::new);
        let account = Arc::new(account);
        vtuber::usage::watch_balance(move || {
            let account = account.clone();
            let fallback = fallback.clone();
            Box::pin(async move {
                match account.balance().await {
                    Ok(v) => Ok(v),
                    Err(e) => {
                        if let Some(fb) = fallback {
                            fb.balance().await
                        } else {
                            Err(e)
                        }
                    }
                }
            })
        });
    }
    let brain = finish_brain(cfg, session_id, session, status, llm, thinker, Some(summarizer), Some(vision), &now.model, &now.base_url).await;
    if brain.is_some() {
        tokio::spawn(async move {
            let Ok(check) = OpenAiCompat::from_env(&now) else { return };
            let model = now.model.clone();
            match check.models().await {
                Ok(list) if list.contains(&model) => {}
                Ok(_) if brains.now().llm.model != model => {} // Switched in the meantime.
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

// The part of the start that needs a working model. None leaves the brain off.
async fn finish_brain(
    cfg: &config::Config,
    session_id: &str,
    session: &Session,
    status: Arc<Mutex<serde_json::Value>>,
    llm: Arc<dyn Llm>,
    thinker: Arc<dyn Llm>,
    summarizer: Option<Arc<dyn Llm>>,
    vision: Option<Arc<dyn Llm>>,
    model: &str,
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
    let turso_url = std::env::var("TURSO_DATABASE_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| cfg.brain.turso_url.trim().to_string());
    let turso_token = std::env::var("TURSO_AUTH_TOKEN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let mem = match Memory::open_with_turso(&cfg.brain.memory_db, &turso_url, turso_token).await {
        Ok(m) => m,
        Err(e) => return off(e.to_string()),
    };
    let facts = mem.fact_count().await.unwrap_or(0);
    eprintln!("Brain ready in {:.2}s: {model} via {via}, {facts} remembered facts", t.elapsed().as_secs_f64());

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

    let thinker_moves = thinker.clone();
    let kill = KillSwitch::new();
    let av_backend = backend_from_config(&cfg.avatar).unwrap_or_else(|e| {
        eprintln!("Avatar fallback to dry-run: {e}");
        Arc::new(DryRunAvatar::new())
    });
    let rig = AvatarRig::new(av_backend, kill.clone(), session.bus.clone()).with_enabled(cfg.avatar.enabled);
    let rig = if cfg.avatar.osc_listen_addr.trim().is_empty() {
        rig
    } else {
        match rig.clone().with_osc_listener(&cfg.avatar.osc_listen_addr) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("VRChat OSC listener off ({}): {e}", cfg.avatar.osc_listen_addr);
                rig
            }
        }
    };
    let computer_backend = vtuber::computer::backend_from_config(&cfg.computer, kill.clone())
        .unwrap_or_else(|e| {
            eprintln!("Computer backend fallback to dry-run: {e}");
            Arc::new(vtuber::computer::DryRunComputer::new())
        });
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
    .with_computer(cfg.computer.clone(), kill, computer_backend)
    .with_avatar(rig)
    .with_operator(op_cfg)
    .with_speaker_registry(speaker_reg)
    .with_situation(cfg.situation.clone())
    .with_emotes(&cfg.emotes, cfg.avatar.enabled && cfg.avatar.backend != "dry-run");
    if let Some(s) = summarizer { brain = brain.with_summarizer_llm(s); }
    if let Some(v) = vision { brain = brain.with_vision(v); }
    if let Some(gate) = session.active_input_gate() { brain = brain.with_input_gate(gate); }
    if session.remote_source.borrow().is_some() {
        if let Some(local_gate) = session.local_input_gate() {
            brain = brain.with_local_input_gate(local_gate);
        }
    }
    brain = brain.with_call_voices(session.call_voices.clone()).with_ear(session.ear.clone());
    if let Some(store) = &session.mutes { brain = brain.with_output_gate(store.output_gate()).with_deafen_gate(store.deafen_gate()); }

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
        "brain": format!("brain: {model} · {facts} facts · {voice_note}"),
        "voice": voice_note,
        "avatar_policy": avatar_policy_name,
    });

    // Key-pose specs are short plain lines; route them to the fast Speaker model so moves arrive in time for the line.
    match Brains::shared().unwrap_or_else(|| Brains::open(cfg)).client_for(vtuber::llm::brains::BrainRole::Speaker, |b| vtuber::moves::llm_config(&b.llm)) {
        _ if cfg.llm.backend != "api" => vtuber::moves::start(thinker_moves, session.bus.clone()),
        Ok(llm) => vtuber::moves::start(llm, session.bus.clone()),
        Err(e) => eprintln!("New moves off: {e:#}"),
    }
    vtuber::moves::use_skills(cfg.brain.skill_folders(), brain.embedder());
    let pi = vtuber::pi_harness::PiHarness::new(cfg.pi.clone(), session.bus.clone(), cfg.ui.port);
    let brain = brain.with_pi(pi);
    brain.load_persona_mode().await;
    {
        let boot = brain.clone();
        tokio::spawn(async move {
            match boot.bootstrap_rag().await {
                Ok(n) if n > 0 => eprintln!("RAG bootstrap indexed {n} document(s) into Turso"),
                Ok(_) => {}
                Err(e) => eprintln!("RAG bootstrap failed: {e:#}"),
            }
        });
    }

    Some(brain)
}

/// The thinker uses the same backend and model at its own reasoning effort and generous max_tokens.
/// A remote model counts its reasoning against max_tokens, so it needs room for both.
/// So does a model on this computer that `reasons` first, which it does only when it is told to.
fn thinker_cfg(
    cfg: &config::Config,
    llm: &LlmConfig,
    reasons: bool,
    thinker_model: &str,
    thinker_effort_override: &str,
) -> LlmConfig {
    let effort = if thinker_effort_override.trim().is_empty() {
        cfg.brain.thinker_effort.as_str()
    } else {
        thinker_effort_override.trim()
    };
    let model = if thinker_model.trim().is_empty() {
        llm.model.clone()
    } else {
        thinker_model.trim().to_string()
    };
    let thinks = (reasons || !vtuber::llm::is_local_url(&llm.base_url)) && effort != "off";
    let mut extra_body = llm.extra_body.clone();
    if reasons && thinks && vtuber::llm::is_local_url(&llm.base_url) {
        extra_body.insert("chat_template_kwargs".into(), serde_json::json!({"enable_thinking": true, "reasoning_effort": effort}));
    }
    let reasoning_budget_tokens = if !thinks && vtuber::llm::is_local_url(&llm.base_url) {
        llm.reasoning_budget_tokens.or(Some(0))
    } else if thinks && llm.reasoning_budget_tokens == Some(0) {
        None
    } else {
        llm.reasoning_budget_tokens
    };
    LlmConfig {
        model,
        reasoning_effort: if thinks { effort.to_string() } else { "off".into() },
        reasoning_budget_tokens,
        max_tokens: if thinks { 4000 } else { 650 },
        timeout_s: llm.timeout_s.max(75),
        slot_id: Some(1),
        extra_body,
        ..llm.clone()
    }
}

fn now_wall() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

// Deletes expired labels every hour.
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
