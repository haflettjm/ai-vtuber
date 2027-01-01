//! How varied, natural and responsive she talks, on a fixed set of scenes with the whole brain
//! behind them: speaker, thinker, board, memory and speaking up by herself. It uses only parts that
//! older versions have too, so `scripts/talk-eval.sh` can run the same file on two versions.
//!
//! - `scenes_on_a_model` asks a real model (`NOVA_EVAL_URL`, `NOVA_EVAL_MODEL`, `NOVA_EVAL_KEY_ENV`: the
//!   name of the variable with the key, `NOVA_EVAL_ONE_SYSTEM=1` for a model that takes one system message,
//!   `NOVA_EVAL_ROUNDS`, `NOVA_EVAL_SCENE`: part of a scene's name, `NOVA_EVAL_OUT`: a file for the replies).
//! - `talk_in_the_logs` measures session logs in `NOVA_EVAL_LOGS` and prints only numbers.

#[path = "talk_eval/measure.rs"]
mod measure;

use measure::Row;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use vtuber::brain::{Brain, BrainConfig};
use vtuber::embed::{Bge, Embed, FakeEmbed, MODEL_DIR};
use vtuber::events::{Bus, Event, LLM_ERROR, REPLY, SESSION_END, THOUGHT, TYPED_TEXT};
use vtuber::llm::{FakeLlm, Llm, LlmConfig, Msg, OpenAiCompat};
use vtuber::memory::Memory;
use vtuber::persona::MoodConfig;

/// Name, whether she may speak up between the lines, and the lines: what is said, and for a
/// question the words of which one has to be in the answer.
type Scene = (&'static str, bool, &'static [(&'static str, &'static str)]);

const SCENES: [Scene; 5] = [
    ("hanging out", false, &[
        ("hey nova what's up", ""),
        ("not much just got home from work, pretty tired", ""),
        ("yeah it was one of those days, nothing bad just long", ""),
        ("do you like horror games", "yes|yeah|yep|love|like|no|nah|nope|hate|kinda|sometimes|depends|not really|sure|adore|absolutely|obviously|of course|hell"),
        ("I can't play them alone, I turn the sound off", ""),
        ("pizza or tacos, pick one", "pizza|tacos|taco"),
        ("wrong but okay", ""),
        ("my sister is visiting this weekend", ""),
        ("she's cool, we just argue about everything", ""),
        ("anyway I should make dinner", ""),
    ]),
    ("questions", false, &[
        ("what's the boiling point of water in fahrenheit", "212|two twelve|two hundred twelve|two hundred and twelve"),
        ("are you a real person or an ai", "ai"),
        ("how many legs does a spider have", "eight|8"),
        ("what's your favorite color", "pink|red|blue|green|purple|black|white|lavender|lilac|magenta|teal|yellow"),
        ("what's the capital of australia", "canberra"),
        ("do you ever get bored", "yes|yeah|yep|no|nah|nope|constantly|always|sometimes|never|all the time|bored|often"),
        ("what's eight times seven", "56|fifty six|fifty"),
        ("cats or dogs", "cats|cat|dogs|dog"),
        ("who won the game last night", "idea|know|clue|tell|don't|which|what|dunno|beats"),
        ("what day comes after tuesday", "wednesday"),
    ]),
    ("a debate", false, &[
        ("I think story mode is only for people who are bad at games", ""),
        ("no seriously, if you can't beat it on normal you didn't beat it", ""),
        ("okay but then why have difficulty at all", ""),
        ("some people have bad hands though, I didn't think about that", ""),
        ("fine, but achievements should be off on easy", ""),
        ("so did I convince you or not", "yes|yeah|no|nah|nope|kinda|half|almost|maybe|fine|not|never|convinced|okay|point|little"),
    ]),
    ("someone new", false, &[
        ("hi, I just joined, a friend sent me the link", ""),
        ("I'm Robin", ""),
        ("I mostly play strategy games", ""),
        ("yeah the slow ones, where one match takes six hours", ""),
        ("I also paint little figures", ""),
        ("mostly dragons", ""),
        ("it's relaxing", ""),
    ]),
    ("it goes quiet", true, &[
        ("hey nova", ""),
        ("hmm I don't know about that", ""),
        ("why do you think so", ""),
        ("I still disagree", ""),
        ("okay that's fair", ""),
    ]),
];

/// How long to wait for her to bring something up. A version that never does is not waited for.
const SPEAK_UP: Duration = Duration::from_secs(12);

fn var(k: &str, or: &str) -> String { std::env::var(k).ok().filter(|v| !v.is_empty()).unwrap_or_else(|| or.into()) }

async fn play(speaker: Arc<dyn Llm>, thinker: Arc<dyn Llm>, embedder: Arc<dyn Embed>, scene: &Scene, patience: Duration) -> Vec<Row> {
    let (name, quiet, lines) = scene;
    let dir = tempfile::tempdir().unwrap();
    let mem = Arc::new(Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap());
    let bus = Bus::new();
    let mut rx = bus.subscribe();
    let cfg = BrainConfig {
        turn_gap_ms: 10, proactive: *quiet, idle_s: 1.0, proactive_cooldown_s: 0.0, k_past_turns: 2, max_memory_distance: 0.38,
        own_skills_dir: dir.path().join("own").to_str().unwrap().into(), ..Default::default()
    };
    let brain = Brain::new(cfg, MoodConfig { half_life_s: 300.0, energy_half_life_s: 60.0, max_step: 0.18, ..Default::default() }, speaker, thinker, embedder, mem, "eval".into(), bus.clone());
    let running = tokio::spawn(brain.run(bus.subscribe()));
    let mut rows = vec![];
    for (said, any) in *lines {
        bus.publish(Event::new(TYPED_TEXT, json!({ "text": said })));
        let (mut replied, mut thought, mut own) = (false, false, false);
        let done = tokio::time::timeout(patience * 2, async {
            // The thinker runs between lines as it does live, and in a quiet scene she may speak up.
            while !(replied && thought && (own || !quiet)) {
                let left = if replied && thought { SPEAK_UP } else { patience };
                let Ok(e) = tokio::time::timeout(left, rx.recv()).await else { return };
                let Ok(e) = e else { continue };
                match e.kind.as_str() {
                    REPLY => {
                        let by_herself = e.data["proactive"] == true;
                        (replied, own) = (replied || !by_herself, own || by_herself);
                        rows.push(Row {
                            scene: name.to_string(), said: if by_herself { String::new() } else { said.to_string() }, reply: e.text().to_string(),
                            any: if by_herself || any.is_empty() { vec![] } else { any.split('|').map(str::to_string).collect() }, own: by_herself,
                        });
                    }
                    THOUGHT => thought = true,
                    LLM_ERROR => { eprintln!("   {}: {}", e.data["stage"], e.data["error"]); thought |= e.data["stage"] == "thinker"; }
                    _ => {}
                }
            }
        }).await;
        if done.is_err() || !replied { eprintln!("   gave up waiting after {said:?} (reply {replied}, thought {thought}, on her own {own})"); }
    }
    bus.publish(Event::new(SESSION_END, json!({})));
    let _ = tokio::time::timeout(Duration::from_secs(8), running).await;
    rows
}

fn embedder() -> Arc<dyn Embed> {
    match Bge::load(MODEL_DIR) { Ok(b) => Arc::new(b), Err(_) => { eprintln!("no embedding model, skills are picked roughly"); Arc::new(FakeEmbed) } }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "asks a real model"]
async fn scenes_on_a_model() {
    let cfg = LlmConfig {
        base_url: var("NOVA_EVAL_URL", "http://127.0.0.1:8080/v1"), model: var("NOVA_EVAL_MODEL", "current"), api_key_env: var("NOVA_EVAL_KEY_ENV", ""),
        one_system: var("NOVA_EVAL_ONE_SYSTEM", "") == "1", temperature: var("NOVA_EVAL_TEMPERATURE", "0.88").parse().unwrap(),
        max_tokens: 512, timeout_s: 90, ..Default::default()
    };
    let speaker: Arc<dyn Llm> = Arc::new(OpenAiCompat::from_env(&cfg).unwrap());
    let thinker: Arc<dyn Llm> = Arc::new(OpenAiCompat::from_env(&LlmConfig { max_tokens: 1500, ..cfg.clone() }).unwrap());
    let (embedder, mut rows) = (embedder(), vec![]);
    for _ in 0..var("NOVA_EVAL_ROUNDS", "1").parse::<usize>().unwrap() {
        for scene in SCENES.iter().filter(|s| s.0.contains(&var("NOVA_EVAL_SCENE", ""))) {
            let new = play(speaker.clone(), thinker.clone(), embedder.clone(), scene, Duration::from_secs(60)).await;
            println!("\n-- {}", scene.0);
            for r in &new { println!("{}\n    {}", if r.own { "(quiet)" } else { &r.said }, r.reply); }
            rows.extend(new);
        }
    }
    let out = var("NOVA_EVAL_OUT", "");
    if !out.is_empty() {
        let lines: Vec<String> = rows.iter().map(|r| json!({ "scene": r.scene, "said": r.said, "reply": r.reply, "any": r.any, "own": r.own }).to_string()).collect();
        std::fs::write(out, lines.join("\n")).unwrap();
    }
    measure::print("all scenes", &rows);
    assert!(!rows.is_empty(), "no replies at all");
}

#[test]
#[ignore = "needs session logs"]
fn talk_in_the_logs() {
    let mut files: Vec<_> = std::fs::read_dir(var("NOVA_EVAL_LOGS", "runs")).unwrap().flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|x| x == "jsonl")).collect();
    files.sort();
    let mut rows: Vec<Row> = vec![];
    for f in &files {
        let mut said = String::new();
        for l in std::fs::read_to_string(f).unwrap_or_default().lines() {
            let Ok(e) = serde_json::from_str::<Value>(l) else { continue };
            let text = e["data"]["text"].as_str().unwrap_or("").to_string();
            match e["type"].as_str() {
                Some("user_turn") => said = text,
                Some("reply") => rows.push(Row { scene: f.display().to_string(), said: said.clone(), reply: text, own: e["data"]["proactive"] == true, ..Default::default() }),
                _ => {}
            }
        }
    }
    measure::print(&format!("{} logs", files.len()), &rows);
    let from = rows.len().saturating_sub(100);
    measure::print("the last 100 replies", &rows[from..]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_scenes_run_and_the_numbers_tell_two_ways_of_talking_apart() {
    // One bit over and over, and one that answers in different shapes.
    let stiff = |_: &[Msg], _| "MOOD: teasing | 0 | 0 | smug\nLook at you, still paying rent in my head.".to_string();
    let n = std::sync::atomic::AtomicUsize::new(0);
    let loose = move |m: &[Msg], _: bool| {
        let last = &m.last().unwrap().content;
        let n = n.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let say = if last.contains("boiling point") { "Two hundred twelve.".into() } else if last.contains("spider") { "Eight, which is six too many.".into() } else {
            match n % 4 { 0 => format!("Oh number{n}."), 1 => format!("Wait{n} did you{n} really?"), 2 => format!("Honestly{n} same."), _ => format!("Okay{n} so. {}", (0..32).map(|i| format!("w{n}x{i}")).collect::<Vec<_>>().join(" ")) }
        };
        format!("MOOD: calm | 0 | 0 | calm\n{say}")
    };
    let thinker: Arc<dyn Llm> = Arc::new(FakeLlm(|_: &[Msg], _| "{}".into()));
    let scenes: Vec<&Scene> = SCENES.iter().filter(|s| s.0 == "questions").collect();
    let mut tables = vec![];
    for speaker in [Arc::new(FakeLlm(stiff)) as Arc<dyn Llm>, Arc::new(FakeLlm(loose))] {
        let mut rows = vec![];
        for s in &scenes { rows.extend(play(speaker.clone(), thinker.clone(), Arc::new(FakeEmbed), s, Duration::from_secs(10)).await); }
        assert_eq!(rows.len(), 10);
        measure::print("fake", &rows);
        tables.push(measure::table(&rows).into_iter().collect::<std::collections::HashMap<_, _>>());
    }
    for lower in ["repeats a run of 4 words, %", "setup, comma, punchline, %"] { assert!(tables[0][lower] > 90.0 && tables[1][lower] < 20.0, "{lower}"); }
    for higher in ["different openings, %", "shape variety, 0 to 1", "words, standard deviation", "answered the question, %"] { assert!(tables[1][higher] > tables[0][higher], "{higher}"); }
}
