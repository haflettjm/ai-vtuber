//! Cognitive, computer, and avatar harness CLI: offline demo, DB status, and OSC test.
//!
//!     cargo run --release --locked --bin harness -- --demo
//!     cargo run --release --locked --bin harness -- status
//!     cargo run --release --locked --bin harness -- avatar-test

use anyhow::{bail, Result};
use clap::{Parser, Subcommand};
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use vtuber::audit::{self, RouteConfig, RouteDecision};
use vtuber::avatar::{AvatarCmd, AvatarRig, DryRunAvatar, OscAvatar, AvatarBackend};
use vtuber::brain::{Brain, BrainConfig};
use vtuber::computer::{ComputerAction, ComputerConfig, DryRunComputer, KillSwitch, Policy};
use vtuber::config;
use vtuber::embed::{Bge, Embed, FakeEmbed, MODEL_DIR};
use vtuber::events::{Bus, Event, AVATAR_STATE, REPLY, THOUGHT, TURN_CANCEL, TYPED_TEXT};
use vtuber::harness::{ActionRunner, CancelToken, Priority, Stimulus, StimulusQueue};
use vtuber::llm::{FakeLlm, Msg};
use vtuber::memory::Memory;
use vtuber::persona::{MoodConfig, Skills};
use vtuber::script::Line;
use vtuber::voice;

#[derive(Parser)]
#[command(name = "harness", about = "Cognitive, computer, and avatar harness CLI")]
struct Cli {
    #[arg(long)]
    demo: bool,
    #[arg(long, default_value = "config.toml")]
    config: PathBuf,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Inspect goals, opinions, latest episodes, and recent actions from memory_db.
    Status,
    /// Send a real expression and head tracker pose over OSC (requires [avatar] backend = "osc").
    AvatarTest,
    /// Speak a test line using ElevenLabs TTS (reads ELEVENLABS_API_KEY from env).
    VoiceTest {
        /// Text to speak (optional).
        text: Option<String>,
    },
    /// Offline skill-routing replay over audit::default_seed_cases() with zero DB writes or speech.
    AuditReplay {
        #[arg(long)]
        old_cutoff: Option<f32>,
        #[arg(long)]
        new_cutoff: Option<f32>,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    if cli.demo {
        return run_demo().await;
    }
    match cli.cmd {
        Some(Cmd::Status) => run_status(&cli.config).await,
        Some(Cmd::AvatarTest) => run_avatar_test(&cli.config).await,
        Some(Cmd::VoiceTest { text }) => run_voice_test(&cli.config, text).await,
        Some(Cmd::AuditReplay { old_cutoff, new_cutoff }) => run_audit_replay(&cli.config, old_cutoff, new_cutoff),
        None => {
            println!("Use --demo, `status`, `avatar-test`, `voice-test`, or `audit-replay` (try --help).");
            Ok(())
        }
    }
}

async fn run_status(cfg_path: &PathBuf) -> Result<()> {
    let cfg = config::load(cfg_path)?;
    let mem = Memory::open(&cfg.brain.memory_db).await?;

    println!("== Active Goals ==");
    for g in mem.active_goals(10).await? {
        println!("  [p{}] {} (next: {})", g.priority, g.title, g.next_step);
    }
    println!("== Opinions ==");
    for o in mem.recent_opinions(10).await? {
        println!("  {} ({:+.2}, conf {:.2}): {}", o.topic, o.valence, o.confidence, o.stance);
    }
    println!("== Latest Episodes ==");
    for ep in mem.recent_episodes("", 5).await? {
        println!("  [{} turns {}..{}] {} (open: {})", ep.session, ep.start_turn, ep.end_turn, ep.summary, ep.open_threads.join("; "));
    }
    println!("== Recent Actions ==");
    for a in mem.recent_actions("", 15).await? {
        println!("  [t{} {}] {} target={} allowed={} ({})", a.tier, a.session, a.kind, a.target, a.allowed, a.reason);
    }
    Ok(())
}

async fn run_avatar_test(cfg_path: &PathBuf) -> Result<()> {
    let cfg = config::load(cfg_path)?;
    if cfg.avatar.backend != "osc" {
        bail!("avatar-test requires [avatar] backend = \"osc\" in {}", cfg_path.display());
    }
    let osc = OscAvatar::new(&cfg.avatar.osc_addr)?;
    let expr = AvatarCmd::Expression { emotion: "happy".into() };
    let head = AvatarCmd::TrackerPose { slot: "head".into(), pos: [0.0, 1.5, 0.0], rot: [0.0, 0.0, 0.0] };
    println!("{}", osc.send(&expr).await?);
    println!("{}", osc.send(&head).await?);
    Ok(())
}

async fn run_voice_test(cfg_path: &PathBuf, text: Option<String>) -> Result<()> {
    let cfg = config::load(cfg_path)?;
    let _usage = vtuber::usage::open(vtuber::usage::PATH, None);
    vtuber::safety::use_settings(&cfg.safety);
    let tts = voice::from_config(&cfg.voice)?;
    let line = Line {
        emotion: "happy".into(),
        text: text.unwrap_or_else(|| "[chuckles] Hey! Voice check is live and sounding crisp.".into()),
    };
    let out = tts.speak(&[line], "upbeat and quick", CancelToken::new()).await?;
    println!(
        "ttfa_ms={:.1} playback_s={:.2} interrupted={} spoken={:?}",
        out.ttfa_ms.unwrap_or(0.0),
        out.playback_s,
        out.interrupted,
        out.spoken_text
    );
    Ok(())
}

fn print_metrics(label: &str, m: &audit::Metrics) {
    println!(
        "  {label}: cases={} delivered={} dropped={} false_triggers={} missed_turns={}",
        m.cases, m.delivered, m.dropped, m.false_triggers, m.missed_turns
    );
    for (cls, st) in &m.per_class {
        let p = st.precision.map_or("-".to_string(), |v| format!("{v:.2}"));
        let r = st.recall.map_or("-".to_string(), |v| format!("{v:.2}"));
        println!("    class {cls}: precision={p} recall={r}");
    }
    if !m.confusion.is_empty() {
        println!("    confusion={:?}", m.confusion);
    }
}

// Compares two routing cutoffs on labeled turns. Changes nothing.
fn run_audit_replay(cfg_path: &PathBuf, old_cutoff: Option<f32>, new_cutoff: Option<f32>) -> Result<()> {
    let cfg = config::load(cfg_path)?;
    let embedder: Arc<dyn Embed> = match Bge::load(MODEL_DIR) {
        Ok(b) => Arc::new(b),
        Err(e) => {
            eprintln!("Warning: could not load {MODEL_DIR} ({e}); falling back to FakeEmbed");
            Arc::new(FakeEmbed)
        }
    };
    let mut skills = Skills::new(cfg.brain.skill_folders());
    skills.refresh(embedder.as_ref())?;

    let old_cfg = RouteConfig {
        cutoff: old_cutoff.unwrap_or(0.65) as f64,
        max_skills: cfg.brain.max_skills,
    };
    let new_cfg = RouteConfig {
        cutoff: new_cutoff.unwrap_or(cfg.brain.min_skill_similarity) as f64,
        max_skills: cfg.brain.max_skills,
    };

    let route = |rc: &RouteConfig, text: &str| -> RouteDecision {
        let Ok(emb) = embedder.embed(text) else {
            return RouteDecision::default();
        };
        let scored = skills.score_all(&emb);
        let top = scored.first().copied();
        let sim = top.map(|(_, s)| s as f64).unwrap_or(0.0);
        let skill = top
            .filter(|(_, s)| (*s as f64) >= rc.cutoff && rc.max_skills > 0)
            .map(|(k, _)| k.name.clone());
        RouteDecision { skill, similarity: sim, action: false }
    };

    let cases = audit::default_seed_cases();
    let cmp = audit::replay_compare(&cases, &old_cfg, &new_cfg, &route);
    println!("== Audit Replay (old cutoff={:.2}, new cutoff={:.2}) ==", old_cfg.cutoff, new_cfg.cutoff);
    println!("[old]");
    print_metrics("all", &cmp.old.all);
    print_metrics("flagged", &cmp.old.flagged);
    print_metrics("sampled", &cmp.old.sampled);
    println!("[new]");
    print_metrics("all", &cmp.new.all);
    print_metrics("flagged", &cmp.new.flagged);
    print_metrics("sampled", &cmp.new.sampled);
    Ok(())
}

fn hex_bytes(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ")
}

// Runs brain, queue, policy and avatar with fake models and prints what happens.
async fn run_demo() -> Result<()> {
    let db_path = std::env::temp_dir().join(format!("vtuber-harness-demo-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&db_path);
    let mem = Arc::new(Memory::open(db_path.to_str().unwrap()).await?);
    let embed = Arc::new(FakeEmbed);
    let bus = Bus::new();
    let mut rx = bus.subscribe();

    // Seed an opinion and durable goal so the very first reply is steered by both.
    mem.upsert_opinion(
        "rust",
        "great for reliable real-time harnesses",
        0.55,
        0.9,
        "fearless concurrency",
        None,
        &embed.embed("rust cognitive harness")?,
    )
    .await?;
    mem.upsert_goal("ship cognitive harness", "milestone", "active", 1, "verify offline demo")
        .await?;

    let speaker = Arc::new(FakeLlm(|msgs: &[Msg], _| {
        let sys = &msgs[0].content;
        let has_op = sys.contains("rust: great for reliable real-time harnesses");
        let has_goal = sys.contains("ship cognitive harness");
        let text = if has_op && has_goal {
            "Rust keeps the harness crisp, and we are right on track to verify the offline demo!"
        } else {
            "Hello!"
        };
        json!({"lines":[{"emotion":"happy","text": text}]}).to_string()
    }));

    let thinker = Arc::new(FakeLlm(|msgs: &[Msg], _| {
        if msgs[0].content.contains("Summarize") {
            json!({"summary":"Discussed Rust harness verification and goals.","open_threads":["run full test suite"]}).to_string()
        } else {
            json!({
                "goal": "verify offline harness",
                "why": "demo",
                "plan": ["check actions", "check summary"],
                "notes": ["keep answers concise"],
                "facts": ["The owner is testing the cognitive harness."],
                "mood": {"valence_delta": 0.45, "energy_delta": 0.1, "label": "focused", "reason": "good progress"}
            })
            .to_string()
        }
    }));

    let dry_comp = Arc::new(DryRunComputer::new());
    let dry_av = Arc::new(DryRunAvatar::new());
    let kill = KillSwitch::new();
    let brain = Brain::new(
        BrainConfig { turn_gap_ms: 10, proactive: false, summarize_every_turns: 2, ..Default::default() },
        MoodConfig::default(),
        speaker,
        thinker.clone(),
        embed.clone(),
        mem.clone(),
        "demo".into(),
        bus.clone(),
    )
    .with_computer(ComputerConfig::default(), kill.clone(), dry_comp.clone())
    .with_avatar(AvatarRig::new(dry_av.clone(), kill.clone(), bus.clone()));

    let handle = tokio::spawn(brain.clone().run(bus.subscribe()));

    println!("1. Steered reply + small mood change + reply expression:");
    bus.publish(Event::new(TYPED_TEXT, json!({"text": "how is rust for our cognitive harness?"})));
    let (mut got_reply, mut got_thought, mut got_ep) = (false, false, false);
    let mut avatar_events = vec![];
    while !(got_reply && got_thought && got_ep) {
        let ev = tokio::time::timeout(Duration::from_secs(3), rx.recv()).await??;
        match ev.kind.as_str() {
            REPLY => {
                got_reply = true;
                println!("   reply: {}", ev.data["text"].as_str().unwrap_or(""));
            }
            THOUGHT => {
                got_thought = true;
                let v = ev.data["mood"]["valence"].as_f64().unwrap_or(0.0);
                println!("   mood valence after +0.45 request (clamped by max_step 0.1): {v:.2}");
            }
            AVATAR_STATE => avatar_events.push(ev),
            _ if ev.kind == vtuber::events::EPISODE_SUMMARY => {
                got_ep = true;
                println!("   episode stored: {}", ev.data["summary"].as_str().unwrap_or(""));
            }
            _ => {}
        }
    }
    if let Some(av) = avatar_events.first() {
        println!("   avatar expression from reply: kind={} allowed={}", av.data["kind"], av.data["allowed"]);
    }

    println!("\n2. StimulusQueue priority drain (expired idle dropped):");
    let mut queue = StimulusQueue::new();
    queue.push(Stimulus { id: 1, priority: Priority::Idle, source: "idle".into(), text: "stale idle".into(), trusted: false, created_at: Instant::now(), ttl: Some(Duration::ZERO) });
    queue.push(Stimulus { id: 2, priority: Priority::External, source: "chat".into(), text: "chat message".into(), trusted: false, created_at: Instant::now(), ttl: None });
    queue.push(Stimulus { id: 3, priority: Priority::Owner, source: "owner".into(), text: "owner prompt".into(), trusted: true, created_at: Instant::now(), ttl: None });
    queue.push(Stimulus { id: 4, priority: Priority::Critical, source: "system".into(), text: "critical alert".into(), trusted: true, created_at: Instant::now(), ttl: None });
    while let Some(s) = queue.pop() {
        println!("   popped id={} priority={:?} text={:?}", s.id, s.priority, s.text);
    }

    println!("\n3. Computer ActionRunner policy checks:");
    let runner = ActionRunner::new(mem.clone(), Policy::new(ComputerConfig::default()), kill.clone(), dry_comp, bus.clone(), "demo");
    let untrusted = runner.run(vec![ComputerAction::KeyTap { window: "term".into(), key: "rm".into() }], false).await?;
    println!("   untrusted tier 3 -> allowed={} ({})", untrusted[0].allowed, untrusted[0].reason);
    let owner_ok = runner.run(vec![ComputerAction::Emote { emotion: "happy".into() }, ComputerAction::Clock], true).await?;
    for r in &owner_ok {
        println!("   owner tier {} {} -> allowed={} result={}", r.tier, r.kind, r.allowed, r.result);
    }
    let tier4 = runner.run(vec![ComputerAction::OpenPath { path: "/etc/hosts".into() }], true).await?;
    println!("   owner tier 4 -> allowed={} ({})", tier4[0].allowed, tier4[0].reason);

    println!("\n4. Action log from Turso:");
    for row in mem.recent_actions("demo", 10).await? {
        println!("   [t{}] {} target={} allowed={} ({})", row.tier, row.kind, row.target, row.allowed, row.reason);
    }

    println!("\n5. Avatar OSC packets, untrusted Move deny, and emergency stop on cancel:");
    let move_cmd = AvatarCmd::Move { forward: 0.75, strafe: 0.0, turn: -0.25 };
    let tracker_cmd = AvatarCmd::TrackerPose { slot: "head".into(), pos: [0.0, 1.6, 0.0], rot: [0.0, 0.0, 0.0] };
    let move_pkts = move_cmd.to_osc_packets()?;
    let tracker_pkts = tracker_cmd.to_osc_packets()?;
    println!("   encoded move packet[0]: {} bytes, hex={}", move_pkts[0].len(), hex_bytes(&move_pkts[0]));
    println!("   encoded tracker packet[0]: {} bytes, hex={}", tracker_pkts[0].len(), hex_bytes(&tracker_pkts[0]));

    let rig = AvatarRig::new(dry_av.clone(), kill, bus.clone());
    let denied_move = rig.apply(&move_cmd, false).await?;
    println!("   untrusted Move -> allowed={} ({})", denied_move.allowed, denied_move.reason);

    brain.cancel_active_turn("demo-cancel");
    while let Ok(ev) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await {
        let ev = ev?;
        if ev.kind == TURN_CANCEL {
            println!("   turn_cancel published: reason={}", ev.data["reason"]);
        } else if ev.kind == AVATAR_STATE && ev.data["reason"] == "emergency_stop" {
            println!("   emergency_stop -> kind={} allowed={}", ev.data["kind"], ev.data["allowed"]);
        }
    }

    bus.publish(Event::new(vtuber::events::SESSION_END, json!({})));
    let _ = handle.await;
    let _ = std::fs::remove_file(&db_path);
    Ok(())
}
