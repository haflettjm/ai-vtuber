//! Text chat with the brain in the terminal (no mic, no window). Same memory, persona,
//! skills, mood and thinker as the voice app.
//!
//!     cargo run --release --bin chat                         # interactive
//!     cargo run --release --bin chat -- "hi" "what's up?"    # each argument is one turn
//!     cargo run --release --bin chat -- --idle "hi"          # then wait to see if it speaks up

use anyhow::{bail, Result};
use std::io::Write;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast::Receiver;
use vtuber::brain::Brain;
use vtuber::config;
use vtuber::embed::{Bge, MODEL_DIR};
use vtuber::events::{Bus, Event, LLM_ERROR, REPLY, THOUGHT, TYPED_TEXT};
use vtuber::llm::{from_config, LlmConfig};
use vtuber::memory::Memory;

#[tokio::main]
async fn main() -> Result<()> {
    let cfg = config::load(std::path::Path::new("config.toml"))?;
    let _usage = vtuber::usage::open(vtuber::usage::PATH, None);
    let speaker = from_config(&cfg.llm).await?;
    let thinker = from_config(&LlmConfig {
        reasoning_effort: cfg.brain.thinker_effort.clone(),
        max_tokens: cfg.llm.max_tokens.max(1500),
        ..cfg.llm.clone()
    })
    .await?;
    let mem = Arc::new(Memory::open(&cfg.brain.memory_db).await?);
    let bus = Bus::new();
    let session = format!("chat-{}", std::process::id());
    let brain = Brain::new(
        cfg.brain.clone(), cfg.mood.clone(), speaker, thinker, Arc::new(Bge::load(MODEL_DIR)?), mem.clone(), session, bus.clone(),
    );
    let mut rx = bus.subscribe();
    tokio::spawn(brain.run(bus.subscribe()));
    eprintln!(
        "{} via {} (speaker {}, thinker {}) · {} remembered facts",
        cfg.llm.model, cfg.llm.backend, cfg.llm.reasoning_effort, cfg.brain.thinker_effort, mem.fact_count().await?
    );

    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let idle = args.iter().any(|a| a == "--idle");
    args.retain(|a| a != "--idle");
    let wait = Duration::from_secs(cfg.llm.timeout_s * 3);

    if args.is_empty() {
        eprintln!("Type a message; empty line quits.");
        loop {
            print!("\nyou> ");
            std::io::stdout().flush().ok();
            let mut s = String::new();
            if std::io::stdin().read_line(&mut s)? == 0 || s.trim().is_empty() {
                break;
            }
            say(&bus, &mut rx, s.trim(), wait).await?;
        }
        return Ok(());
    }
    for text in &args {
        println!("\nyou> {text}");
        say(&bus, &mut rx, text, wait).await?;
    }
    if idle {
        let secs = cfg.brain.idle_s + 90.0;
        println!("\n(waiting up to {secs:.0}s in silence…)");
        let _ = tokio::time::timeout(Duration::from_secs_f64(secs), async {
            loop {
                if let Ok(e) = rx.recv().await {
                    if show(&e) && e.data["proactive"] == true {
                        // Let the follow-up thought land.
                        return;
                    }
                }
            }
        })
        .await;
    }
    Ok(())
}

/// Sends one message, prints the reply, then the thinker's update.
async fn say(bus: &Bus, rx: &mut Receiver<Event>, text: &str, wait: Duration) -> Result<()> {
    bus.publish(Event::new(TYPED_TEXT, serde_json::json!({"text": text})));
    let (mut got_reply, mut got_thought) = (false, false);
    while !(got_reply && got_thought) {
        let e = match tokio::time::timeout(wait, rx.recv()).await {
            Ok(Ok(e)) => e,
            _ => bail!("timed out waiting for the brain"),
        };
        match e.kind.as_str() {
            REPLY => got_reply = true,
            THOUGHT if got_reply => got_thought = true,
            LLM_ERROR => bail!("{}: {}", e.data["stage"], e.data["error"]),
            _ => {}
        }
        show(&e);
    }
    Ok(())
}

fn show(e: &Event) -> bool {
    let d = &e.data;
    let s = |v: &serde_json::Value| v.as_str().unwrap_or("").to_string();
    match e.kind.as_str() {
        REPLY => {
            let who = if d["proactive"] == true { "ai (on its own)" } else { "ai" };
            for l in d["lines"].as_array().into_iter().flatten() {
                println!("{who}> [{}] {}", s(&l["emotion"]), s(&l["text"]));
            }
            let t = &d["timings"];
            println!(
                "    {}s (speaker {}s) · skills {} · memories used {}",
                t["total_s"], t["speaker_s"], d["skills"], d["memories"].as_array().map(|a| a.len()).unwrap_or(0)
            );
            true
        }
        THOUGHT => {
            let m = &d["mood"];
            println!(
                "    ~ thought ({}, {}s): goal{}: {}",
                s(&d["trigger"]), d["secs"], if d["goal_changed"] == true { " (new)" } else { "" }, s(&d["goal"])
            );
            let list = |k: &str| d[k].as_array().into_iter().flatten().map(|x| s(x)).collect::<Vec<_>>().join(" | ");
            println!("      plan: {}", list("plan"));
            println!("      notes: {}", list("notes"));
            println!(
                "      mood: {} ({:+.2}, energy {:.2}) because {}",
                s(&m["label"]), m["valence"].as_f64().unwrap_or(0.0), m["energy"].as_f64().unwrap_or(0.0), s(&m["reason"])
            );
            for f in d["facts"].as_array().into_iter().flatten() {
                println!("      learned: {}", s(&f["text"]));
            }
            if !s(&d["say_now"]).is_empty() {
                println!("      wants to say: {}", s(&d["say_now"]));
            }
            true
        }
        _ => false,
    }
}
