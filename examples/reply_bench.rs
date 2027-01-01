//! Times one reply from the typed or spoken text to the first sound, with a stand-in model and
//! voice, so it costs nothing and makes no sound. The memory is a new temporary file with
//! invented content.
//!
//!     cargo run --release --example reply_bench -- [past turns] [replies]
use anyhow::Result;
use futures::future::BoxFuture;
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use vtuber::brain::{Brain, BrainConfig};
use vtuber::embed::{normalize, Bge, Embed, DIM, MODEL_DIR};
use vtuber::events::{Bus, Event, SPEECH_END, TYPED_TEXT};
use vtuber::harness::CancelToken;
use vtuber::llm::{ChatReply, Llm, Msg};
use vtuber::memory::Memory;
use vtuber::persona::MoodConfig;
use vtuber::script::Line;
use vtuber::voice::{SpeechOutcome, TtsEngine, VoiceConfig};

/// The first word after this long, then a word every 12 ms.
const FIRST_WORD: Duration = Duration::from_millis(300);
/// The voice service's answer, and how long each word takes to say.
const FIRST_SOUND: Duration = Duration::from_millis(300);
const WORD: Duration = Duration::from_millis(120);
const REPLY: &str = "MOOD: teasing | 0.05 | 0.05 | smug\nOkay, that is a bold plan for a weekday evening. \
    I would have started with the soup, honestly, and then blamed the oven when it all went wrong. \
    Tell me you at least kept the receipt for that thing.";

#[derive(Default)]
struct Marks { asked: Option<Instant>, sounds: Vec<(Instant, Instant)> }
type Shared = Arc<Mutex<Marks>>;

struct Model(Shared);
impl Llm for Model {
    fn chat(&self, _: Vec<Msg>, _: bool) -> BoxFuture<'_, Result<ChatReply>> {
        Box::pin(async { Ok(ChatReply { text: "{}".into(), ..Default::default() }) })
    }
    fn chat_stream(&self, _: Vec<Msg>, _: bool, mut say: Box<dyn FnMut(&str) + Send>) -> BoxFuture<'_, Result<ChatReply>> {
        self.0.lock().unwrap().asked = Some(Instant::now());
        Box::pin(async move {
            tokio::time::sleep(FIRST_WORD).await;
            for word in REPLY.split_inclusive(' ') {
                say(word);
                tokio::time::sleep(Duration::from_millis(12)).await;
            }
            Ok(ChatReply { text: REPLY.into(), ..Default::default() })
        })
    }
}

/// The second field is when the next line was asked for ahead of its turn.
struct Voice(Shared, Mutex<Option<Instant>>);
impl TtsEngine for Voice {
    fn speak<'a>(&'a self, lines: &'a [Line], _: &'a str, _: CancelToken) -> BoxFuture<'a, Result<SpeechOutcome>> {
        Box::pin(async move {
            let text = lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join(" ");
            let asked = self.1.lock().unwrap().take().unwrap_or_else(Instant::now);
            tokio::time::sleep_until((asked + FIRST_SOUND).into()).await;
            let from = Instant::now();
            tokio::time::sleep(WORD * text.split_whitespace().count() as u32).await;
            self.0.lock().unwrap().sounds.push((from, Instant::now()));
            Ok(SpeechOutcome { spoken_text: text, ..Default::default() })
        })
    }

    fn prepare(&self, next: Option<&Line>) { *self.1.lock().unwrap() = next.map(|_| Instant::now()); }
}

/// A repeatable direction for the meaning of an invented line.
fn invented(seed: u64) -> Vec<f32> {
    let mut x = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    let mut v: Vec<f32> = (0..DIM).map(|_| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; (x % 2001) as f32 / 1000.0 - 1.0 }).collect();
    normalize(&mut v);
    v
}

fn middle(mut v: Vec<f64>) -> (f64, f64) {
    v.sort_by(f64::total_cmp);
    (v[v.len() / 2], v[(v.len() * 9 / 10).min(v.len() - 1)])
}

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args().skip(1).filter_map(|a| a.parse::<u64>().ok());
    let (past, replies) = (args.next().unwrap_or(2000), args.next().unwrap_or(12));
    // Next to the program and not in /tmp, which is often in memory and hides the cost of a write.
    let dir = std::env::current_dir()?.join(format!("target-bench-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let db = dir.join("memory.db");
    let mem = Arc::new(Memory::open(db.to_str().unwrap()).await?);
    let bge = Arc::new(Bge::load(MODEL_DIR)?);
    for i in 0..past {
        let (who, text) = (if i % 2 == 0 { "user" } else { "ai" }, format!("Invented line number {i} about soup, trains and a very slow cat."));
        mem.add_turn(&format!("old-{}", i / 60), who, &text, (i % 2 == 1).then_some("{\"lines\":[]}"), Some(&invented(i))).await?;
    }
    let topics = ["cooking dinner", "the oven", "soup recipes", "slow trains", "a lazy cat", "weekend plans", "board games", "rainy walks"];
    for i in 0..240u64 {
        let text = format!("The user mentioned {} for the {i}th time.", topics[i as usize % topics.len()]);
        mem.upsert_fact(&text, &bge.embed(&text)?, None, -1.0).await?;
    }
    for i in 0..120u64 { mem.add_episode(&format!("old-{}", i / 2), 1, 16, "They talked about soup.", &[], &invented(90_000 + i)).await?; }
    for i in 0..60u64 { mem.upsert_opinion(&format!("topic {i}"), "fine", 0.1, 0.5, "because", None, &invented(80_000 + i)).await?; }

    let bus = Bus::new();
    let marks = Shared::default();
    let cfg = BrainConfig { proactive: false, k_past_turns: 2, max_memory_distance: 0.38, ..Default::default() };
    let voice = VoiceConfig { filler_after_ms: 60_000, ..Default::default() };
    let brain = Brain::new(cfg, MoodConfig::default(), Arc::new(Model(marks.clone())), Arc::new(Model(Shared::default())), bge, mem, "now".into(), bus.clone())
        .with_voice(Arc::new(Voice(marks.clone(), Mutex::default())), voice);
    let mut heard = bus.subscribe();
    tokio::spawn(brain.run(bus.subscribe()));
    let (mut to_model, mut to_sound, mut gaps, mut embed, mut look_up) = (vec![], vec![], vec![], vec![], vec![]);
    for i in 0..replies + 2 {
        *marks.lock().unwrap() = Marks::default();
        let said = Instant::now();
        bus.publish(Event::new(TYPED_TEXT, json!({ "text": format!("I am cooking dinner again and the oven is acting up, attempt {i}") })));
        let mut timing = json!(null);
        loop {
            let e = heard.recv().await?;
            if e.kind == vtuber::events::REPLY { timing = e.data["timings"].clone(); }
            if e.kind == SPEECH_END { break; }
        }
        let m = marks.lock().unwrap();
        if i < 2 { continue; } // the first ones load things
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        to_model.push(ms(m.asked.unwrap() - said));
        to_sound.push(ms(m.sounds[0].0 - said));
        if let [a, b, ..] = m.sounds[..] { gaps.push(ms(b.0 - a.1)); }
        embed.push(timing["embed_ms"].as_f64().unwrap_or(0.0));
        look_up.push(timing["retrieve_ms"].as_f64().unwrap_or(0.0));
    }
    println!("{past} past turns, {replies} replies, milliseconds (median, 90th percentile)");
    for (name, v) in [("words to model call", to_model), ("  of that: embedding", embed), ("  of that: memory", look_up), ("words to first sound", to_sound), ("silence inside a reply", gaps)] {
        let (mid, high) = middle(v);
        println!("{name:<24}{mid:>9.1}{high:>9.1}");
    }
    let _ = std::fs::remove_dir_all(dir);
    Ok(())
}
