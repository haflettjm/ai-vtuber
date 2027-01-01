//! Works on Nova's past sessions, after they end.
//!
//!     evolve friction runs [--db data/audit.db] [--json]   what went wrong; no model, changes nothing
//!     evolve run runs                                      tries small skill edits and stages the good ones
//!     evolve list | show ID | approve ID | reject ID | undo ID
//!
//! `run` uses the model chosen on the page /learning, else the one under [evolve] in the config.
//! Only `approve` changes a skill file (or `run`, with `auto_apply = true`), and only in her own
//! folder; the skills that ship with Nova stay as they are.

use anyhow::{bail, Result};
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::sync::Arc;
use vtuber::config::Config;
use vtuber::evolve::friction::{self, Mined, Options};
use vtuber::evolve::run::{self, Evolver, Lessons};
use vtuber::evolve::store::{Proposal, State, Store};

#[derive(Parser)]
#[command(name = "evolve", about = "Learns from Nova's past sessions")]
struct Cli {
    /// Supplies the mood and voice settings; the built-in ones are used when it is missing.
    #[arg(long, default_value = "config.toml", global = true)]
    config: PathBuf,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// List the replies that went wrong, worst first. The output quotes private talk.
    Friction {
        /// Folder with the session logs (*.jsonl).
        #[arg(default_value = "runs")]
        runs: PathBuf,
        /// Audit database, for skills that just missed the cutoff. Opened read only.
        #[arg(long)]
        db: Option<PathBuf>,
        /// Leave out entries weaker than this (0 to 1).
        #[arg(long, default_value_t = Options::default().min_strength)]
        min: f64,
        /// Print JSON instead of a list.
        #[arg(long)]
        json: bool,
    },
    /// Look for small skill edits that would have made those replies better, try them, and stage
    /// the good ones. Ctrl-C stops it at any moment.
    Run {
        /// Folder with the session logs (*.jsonl).
        #[arg(default_value = "runs")]
        runs: PathBuf,
        /// Audit database, for skills that just missed the cutoff. Opened read only.
        #[arg(long)]
        db: Option<PathBuf>,
        /// Most replies to work on, worst first.
        #[arg(long, default_value_t = 3)]
        limit: usize,
        /// Also replies that an earlier run dealt with.
        #[arg(long)]
        again: bool,
        /// Run even if Nova was active in the last five minutes.
        #[arg(long)]
        now: bool,
        /// Do not read or keep lessons. Without this the memory database is opened now and then, briefly.
        #[arg(long)]
        no_lessons: bool,
    },
    /// List the proposals, newest first.
    List,
    /// Show one proposal: the change, the reasons, and her replies before and after.
    Show { id: String },
    /// Write the change to the skill file. She uses it from her next reply on.
    Approve { id: String },
    /// Turn a proposal down.
    Reject { id: String },
    /// Put the old skill file back exactly as it was.
    Undo { id: String },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let mut cfg = vtuber::config::load(&cli.config)?;
    let store = Store::new(&cfg);
    match cli.cmd {
        Cmd::Friction { runs, db, min, json } => {
            let mined = friction::mine(&runs, db.as_deref(), &options(&cfg, min)).await?;
            if json { println!("{}", serde_json::to_string_pretty(&mined)?); } else { print(&mined); }
        }
        Cmd::Run { runs, db, limit, again, now, no_lessons } => {
            if !now && run::session_is_live(&runs) { bail!("Nova was active in the last five minutes. Try later, or add --now"); }
            let (chosen, warning) = vtuber::evolve::settings::Settings::load(&cfg);
            if let Some(w) = warning { eprintln!("{w}"); }
            cfg.evolve = vtuber::evolve::EvolveConfig { auto_apply: cfg.evolve.auto_apply, ..chosen.apply(&cfg) };
            let lessons = if no_lessons { Lessons::Off } else { Lessons::File(cfg.brain.memory_db.clone()) };
            let embedder = Arc::new(vtuber::embed::Bge::load(vtuber::embed::MODEL_DIR)?);
            let evolver = Evolver::from_config(&cfg, embedder, lessons).await?;
            // Banter is weak friction, and the judge reads it again.
            let mined = friction::mine(&runs, db.as_deref(), &options(&cfg, 0.0)).await?;
            let cancel = vtuber::harness::CancelToken::new();
            let stop = cancel.clone();
            tokio::spawn(async move { if tokio::signal::ctrl_c().await.is_ok() { eprintln!("Stopping"); stop.cancel(); } });
            let started = std::time::Instant::now();
            let r = evolver.run(mined, &run::Options { limit, again, ..Default::default() }, &cancel, &|line| eprintln!("{line}")).await?;
            for o in &r.outcomes {
                println!("\n{} at {:.0} s: {}", o.session, o.at_s, o.note);
                for e in &o.edits { println!("  - {e}"); }
            }
            println!(
                "\n{}{} staged, {} left out, {} cut-ins were corrections. {} calls, {} + {} tokens, {:.0} s",
                if r.cancelled { "Stopped early. " } else { "" }, r.staged().count(), r.left_out, r.rechecked,
                r.spent.calls, r.spent.prompt_tokens, r.spent.completion_tokens, started.elapsed().as_secs_f64()
            );
        }
        Cmd::List => {
            let all = store.list();
            if all.is_empty() { println!("No proposals yet."); }
            for p in all { println!("{}  {:<9} {:<22} {}", p.id, p.state.as_str(), p.file, p.why); }
        }
        Cmd::Show { id } => show(&store.load(&id)?),
        Cmd::Approve { id } => decided(&cfg, store.approve(&id)?).await,
        Cmd::Reject { id } => decided(&cfg, store.reject(&id)?).await,
        Cmd::Undo { id } => decided(&cfg, store.undo(&id)?).await,
    }
    Ok(())
}

fn options(cfg: &Config, min_strength: f64) -> Options {
    Options { min_strength, mood: cfg.mood.clone(), voice_match: cfg.identity.match_threshold }
}

async fn decided(cfg: &Config, p: Proposal) {
    println!("{} is {}. {}", p.id, p.state.as_str(), match p.state {
        State::Approved => format!("{} is changed; take it back with: evolve undo {}", p.file, p.id),
        State::Undone => format!("{} is as it was", p.file),
        _ => "No file was changed".into(),
    });
    if let Err(e) = Lessons::File(cfg.brain.memory_db.clone()).note_outcome(&p).await { eprintln!("The lesson was not updated: {e:#}"); }
}

fn show(p: &Proposal) {
    let (e, s) = (&p.evidence, &p.scores);
    println!("{} ({}), {}\n{}\n\nWhy: {}\nLesson: {}", p.id, p.state.as_str(), p.file, p.diff, p.why, p.lesson);
    println!("\nWhat went wrong ({} at {:.0} s)\n  {}: {}\n  nova: {}", e.session, e.at_s, name(e.person), e.person_said, e.nova_said);
    for x in &e.signals { println!("  - {}{}", x.evidence, if x.said.is_empty() { String::new() } else { format!(": \"{}\"", x.said) }); }
    println!("\nScores, today and with the edit");
    println!("  brevity      {:.2} -> {:.2}   (1 is 1 to 25 words)", s.brevity.0, s.brevity.1);
    println!("  personality  0.50 -> {:.2}   (how often the judge preferred the new reply)", s.personality);
    if !p.owner_wants.is_empty() { println!("  did as asked {} -> {} of {}", s.follows.0, s.follows.1, s.tries); }
    println!("  valid form   {} -> {} of {}", s.valid.0, s.valid.1, s.tries);
    println!("  golden gate  passed, {} turns tried", s.golden_tried);
    for t in &p.turns {
        let judge = t.judge.map_or(String::new(), |j| format!(" [judge: {}]", name(j)));
        println!("\n{}: {}{judge}\n  before: {}\n  after:  {}", t.turn, t.said, t.before.replace('\n', " / "), t.after.replace('\n', " / "));
    }
    if !p.others.is_empty() { println!("\nNot staged:"); }
    for o in &p.others { println!("  - {o}"); }
    println!("\n{} calls, {} + {} tokens, {:.0} s of model time", p.spent.calls, p.spent.prompt_tokens, p.spent.completion_tokens, p.spent.model_s);
}

fn name(x: impl serde::Serialize) -> String {
    serde_json::to_value(x).ok().and_then(|v| v.as_str().map(|s| s.replace('_', " "))).unwrap_or_default()
}

fn print(m: &Mined) {
    println!("{} entries from {} sessions", m.entries.len(), m.sessions);
    for e in &m.entries {
        let turn = e.turn_id.map_or(String::new(), |t| format!(" turn {t}"));
        println!("\n{:.2} {} by {}  {}{turn} at {:.0} s", e.strength, name(e.kind), name(e.who), e.session, e.at_s);
        if e.proactive { println!("  (she spoke on her own)"); } else { println!("  {}: {}", name(e.person), e.person_said); }
        println!("  nova: {}", if e.nova_said.is_empty() { "(nothing)" } else { &e.nova_said });
        for s in &e.signals {
            let quote = if s.said.is_empty() { String::new() } else { format!(": \"{}\"", s.said) };
            println!("  - {:.2} {} by {}, {}{quote}", s.strength, name(s.kind), name(s.who), s.evidence);
        }
    }
    let k = &m.skipped;
    println!(
        "\nLeft out: {} corrections not from the owner, {} laughs or short replies over her, {} fillers from model trouble, {} with someone who said they are under 18, {} unreadable lines",
        k.corrections_not_from_owner, k.reactions, k.model_trouble, k.someone_under_18, k.unreadable_lines
    );
}
