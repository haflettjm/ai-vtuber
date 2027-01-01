//! Tries the motion skills with the real model: one move for each of them.
//!
//!     cargo run --no-default-features --bin try-moves [-- FAMILY] [--config config.toml] [--out FILE]
//!
//! FAMILY is a name like `dance`; without it all are tried. It uses the model under [llm] in the
//! config, prints the poses, and measures them when Node and theater/node_modules are there. Nothing
//! is saved in her library, and Nova does not have to run.

use anyhow::Result;
use clap::Parser;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Parser)]
#[command(name = "try-moves", about = "Makes one move for each motion skill with the real model")]
struct Cli {
    /// Only this family, such as dance or spin.
    family: Option<String>,
    #[arg(long, default_value = "config.toml")]
    config: PathBuf,
    /// Where the poses go. Without it, a file in the temporary folder.
    #[arg(long)]
    out: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let cfg = vtuber::config::load(&cli.config)?;
    let embedder = Arc::new(vtuber::embed::Bge::load(vtuber::embed::MODEL_DIR)?);
    let llm = vtuber::llm::from_config(&vtuber::moves::llm_config(&vtuber::llm::brains::talking(&cfg.llm))).await?;
    let out = std::path::absolute(cli.out.unwrap_or_else(|| std::env::temp_dir().join("nova-try-moves.json")))?;
    vtuber::moves::try_out(llm, cfg.brain.skill_folders(), embedder, cli.family.as_deref(), &out).await?;
    let score = tokio::process::Command::new("node").arg("scripts/score-moves.mjs").arg(&out).arg("--table").current_dir("theater").status().await;
    if !score.is_ok_and(|s| s.success()) { eprintln!("Not measured: that needs Node and the packages of the stage (theater/node_modules)."); }
    println!("Usual moves stay below: off balance 6 cm, hands 2.9 m/s (1.05 most of the time), head and hips 2.1 m/s, jolt 21, sliding feet 15 cm.");
    Ok(())
}
