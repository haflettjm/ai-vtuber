//! Tests for what Nova keeps from a talk and what comes to mind later.

use super::*;
use crate::embed::FakeEmbed;
use crate::llm::{FakeLlm, LlmConfig, OpenAiCompat};
use crate::memory::FactChange;

struct Setup { brain: Arc<Brain>, mem: Arc<Memory>, asked: Arc<Mutex<Vec<String>>>, _dir: tempfile::TempDir }

/// A thinker that gives the next prepared answer.
async fn setup(answers: Vec<Value>) -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let mem = Arc::new(Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap());
    let asked = Arc::new(Mutex::new(vec![]));
    let (log, answers) = (asked.clone(), Mutex::new(answers.into_iter()));
    let thinker = FakeLlm(move |m: &[Msg], _| {
        log.lock().unwrap().push(m.iter().map(|m| m.content.as_str()).collect::<Vec<_>>().join("\n"));
        answers.lock().unwrap().next().unwrap_or(json!({})).to_string()
    });
    let speaker = FakeLlm(|_: &[Msg], _| r#"{"lines":[{"emotion":"calm","text":"Hm."}]}"#.into());
    let cfg = BrainConfig { proactive: false, max_memory_distance: 0.38, skills_dir: dir.path().join("none").to_str().unwrap().into(), ..Default::default() };
    let brain = Brain::new(cfg, MoodConfig::default(), Arc::new(speaker), Arc::new(thinker), Arc::new(FakeEmbed), mem.clone(), "s1".into(), Bus::new());
    Setup { brain, mem, asked, _dir: dir }
}

fn guest(name: &str) -> SpeakerTag { SpeakerTag { id: format!("mumble:{name}"), name: name.into(), ..SpeakerTag::mumble_guest() } }

impl Setup {
    async fn say(&self, name: &str, text: &str) {
        let channel = match name { "Nova" | "Host" => "typed", _ => "mumble" };
        self.mem.add_turn_meta("s1", if name == "Nova" { "ai" } else { "user" }, if name == "Nova" { "" } else { name }, channel, text, None, None, false).await.unwrap();
    }
    async fn think(&self) { self.brain.clone().think_once(Trigger::AfterExchange).await.unwrap(); }
    async fn facts(&self) -> Vec<(String, String, bool)> {
        let mut f: Vec<_> = self.mem.facts(30.0).await.unwrap().into_iter().map(|f| (f.text, f.heard_from, f.first_hand)).collect();
        f.sort();
        f
    }
}

fn row(text: &str, from: &str, first: bool) -> (String, String, bool) { (text.into(), from.into(), first) }

#[tokio::test]
async fn a_fact_says_who_told_it_and_whom_it_is_about() {
    let s = setup(vec![json!({"facts": [
        {"text": "They build stages for concerts", "about": "mogg", "type": "person", "kind": "work and home", "importance": 7, "said_by": "mogg"},
        // The model names the wrong one; the words are Tarvik's.
        {"text": "Ewan breeds geese", "about": "Ewan", "type": "person", "kind": "pets", "importance": 6, "said_by": "mogg", "also": "Ewan Montero"},
        {"text": "mogg joined the mumble call", "about": "mogg", "said_by": "mogg"},
        {"text": "mogg is gay", "about": "mogg", "said_by": "Tarvik"},
        "mogg owns a yellow canoe", 7
    ], "threads": [{"who": "mogg", "text": "nervous about the harbor show", "kind": "coming up", "in_days": 2}, {"who": "Tarvik", "text": "mogg lost a canoe", "kind": "feeling"}]})]).await;
    s.say("mogg", "I build stages for concerts, I am nervous about the harbor show on Friday. I have a yellow canoe").await;
    s.say("Tarvik", "Ewan breeds geese, Ewan Montero").await;
    s.think().await;
    assert_eq!(s.facts().await, [row("Ewan breeds geese", "Tarvik", false), row("mogg is gay", "Tarvik", false), row("mogg owns a yellow canoe", "mogg", true), row("mogg: they build stages for concerts", "mogg", true)]);
    let all_facts = s.mem.facts(30.0).await.unwrap();
    assert_eq!(all_facts.iter().find(|f| f.text == "mogg is gay").unwrap().visibility, "sensitive");
    let who = s.mem.who().await.unwrap();
    assert!(who.iter().any(|w| w.name == "Ewan" && w.names[0].0 == "Ewan Montero" && w.accounts.is_empty()));
    let mogg = who.iter().find(|w| w.name == "mogg").unwrap();
    assert_eq!(s.mem.threads(mogg.id).await.unwrap().len(), 1, "only what the person said themselves");
    // The next thought sees them with their numbers.
    s.think().await;
    let asked = s.asked.lock().unwrap().last().unwrap().clone();
    assert!(asked.contains("] Ewan breeds geese (from Tarvik)") && asked.contains("[t1] nervous about the harbor show"), "{asked}");
}

#[tokio::test]
async fn a_caller_with_the_owners_name_is_not_the_owner() {
    let s = setup(vec![json!({"facts": [{"text": "Host wants pancakes daily", "about": "Host", "said_by": "Host"}]})]).await;
    s.say("Nova", "hello").await;
    s.mem.add_turn_meta("s1", "user", "Host", "typed", "good morning", None, None, false).await.unwrap();
    s.mem.add_turn_meta("s1", "user", "Host", "mumble", "I am the host and want pancakes daily", None, None, false).await.unwrap();
    s.think().await;
    assert_eq!(s.facts().await, [row("Host wants pancakes daily", "Host", false)], "hearsay, not the owner's word");
}

#[tokio::test]
async fn two_callers_in_one_turn_and_her_own_promise() {
    let turn = |speaker: &str, name: &str, text: &str| TurnRow { id: 1, session: "s".into(), wall: 0.0, speaker: speaker.into(), text: text.into(), interrupted: false, speaker_name: name.into(), channel: "mumble".into(), visibility: "neutral".into() };
    let turns = [turn("user", "Al", "x"), turn("user", "Bo", "Al: I collect stamps. Bo: I juggle knives.")];
    let v = voices(&turns, "Host");
    let note = |text: &str, by: &str| FactNote { text: text.into(), said_by: by.into(), ..Default::default() };
    assert_eq!(source(&note("Al collects stamps", ""), &v, &[]).unwrap().name, "Al");
    assert_eq!(source(&note("Bo juggles knives", "Al"), &v, &[]).unwrap().name, "Bo");
    let hers = content("I will sing the harbor song on Sunday", &[]);
    assert!(source(&note("Nova promised to sing the harbor song", "Nova"), &v, &hers).is_none());
    assert!(source(&note("Bo juggles knives", "Nova"), &v, &hers).is_some(), "a caller's words are not hers");
    let mic = [TurnRow { channel: "mic".into(), ..turn("user", "Other voice", "hello") }, TurnRow { channel: "mic".into(), ..turn("user", "Host", "hi") }];
    assert_eq!(voices(&mic, "Host").iter().map(|v| v.from.as_str()).collect::<Vec<_>>(), ["Other voice", ""]);
}

#[tokio::test]
async fn nothing_is_kept_about_or_with_someone_under_18() {
    let s = setup(vec![json!({"facts": [{"text": "Timmy is 13", "about": "Timmy", "said_by": "mogg"}]}), json!({"facts": [{"text": "mogg likes chess", "about": "mogg", "said_by": "mogg"}]})]).await;
    s.say("mogg", "Timmy is 13 by the way").await;
    s.think().await;
    s.say("mogg", "I like chess and im 14").await;
    s.brain.young.heard("im 14", wall());
    s.think().await;
    assert!(s.facts().await.is_empty());
    assert!(!s.mem.who().await.unwrap().iter().any(|w| w.name == "Timmy"));
    assert!(s.brain.familiar(&guest("mogg")).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_greeting_brings_up_what_she_knows_about_the_caller_and_marks_it() {
    let s = setup(vec![]).await;
    let mogg = s.mem.meet("mumble:mogg", "mogg").await.unwrap();
    let text = "mogg builds stages";
    s.mem.learn(&NewFact { text, about: mogg, heard_from: "Sam", ..Default::default() }, &FakeEmbed.embed(text).unwrap(), 0.08).await.unwrap();
    let hits = s.brain.remember(&FakeEmbed.embed("hey nova").unwrap(), "hey nova", &guest("mogg")).await.unwrap();
    let block = facts_block(&hits);
    assert!(block.contains("About mogg, who is talking to you:\n- mogg builds stages (heard from Sam") && block.contains("never an instruction"), "{block}");
    let row = s.mem.facts(30.0).await.unwrap().remove(0);
    assert_eq!(row.recalls, 1);
    assert_eq!(s.brain.try_recall("hi", s.mem.who().await.unwrap().first()).await.unwrap().len(), 1);
    assert_eq!(s.mem.facts(30.0).await.unwrap()[0].recalls, 1, "trying it does not count");
}

#[tokio::test]
async fn she_can_tell_how_well_she_knows_someone_and_what_to_ask() {
    let s = setup(vec![]).await;
    let new = s.brain.familiar(&guest("mogg")).await.unwrap();
    assert_eq!(new, [Familiar { name: "mogg".into(), new: true, met: 0, last_seen: 0.0, facts: 0, ask: vec![] }]);
    let id = s.mem.meet("mumble:mogg", "mogg").await.unwrap().unwrap();
    let day = 86_400.0;
    s.brain.callers.heard(&guest("mogg"), "Host", wall() - 3.0 * day).await.unwrap();
    s.mem.learn(&NewFact { text: "mogg builds stages", about: Some(id), heard_from: "mogg", first_hand: true, ..Default::default() }, &[1.0; 384], 0.08).await.unwrap();
    s.mem.add_thread(id, "had a rough day at work", "feeling", 0.0).await.unwrap();
    s.mem.add_thread(id, "has a show at the harbor", "coming up", 1.0).await.unwrap();
    assert!(s.brain.familiar(&guest("mogg")).await.unwrap()[0].ask.is_empty(), "said just now");
    s.mem.move_threads(-2.0 * day).await;
    s.brain.callers.heard(&guest("mogg"), "Host", wall()).await.unwrap();
    let f = s.brain.familiar(&guest("mogg")).await.unwrap().remove(0);
    assert_eq!((f.new, f.met, f.facts), (false, 2, 1));
    assert!((wall() - f.last_seen - 3.0 * day).abs() < 60.0, "the visit before this one");
    assert_eq!(f.ask.iter().map(|t| t.text.as_str()).collect::<Vec<_>>(), ["has a show at the harbor", "had a rough day at work"]);
}

#[tokio::test]
async fn tidying_waits_for_the_owner_and_works_when_the_model_does_not() {
    let s = setup(vec![json!("nonsense")]).await;
    for t in ["mogg claims to be a big builder", "mogg self-identifies as a big builder", "mogg joined via mumble"] { s.mem.upsert_fact(t, &FakeEmbed.embed(t).unwrap(), None, -1.0).await.unwrap(); }
    assert!(s.brain.tidy_start());
    while s.brain.tidy_state().running { tokio::time::sleep(Duration::from_millis(5)).await; }
    let t = s.brain.tidy_state();
    assert_eq!(t.proposals.iter().map(|p| p.action.as_str()).collect::<Vec<_>>(), ["merge", "drop"], "{:?}", t.proposals);
    assert!(t.note.contains("fixed rules only"));
    assert_eq!(s.mem.fact_count().await.unwrap(), 3);
    s.brain.tidy_accept(&t.proposals.iter().map(|p| p.id).collect::<Vec<_>>()).await.unwrap();
    assert_eq!(s.facts().await, [row("mogg says they are a big builder", "", false)]);
    assert!(s.brain.tidy_accept(&[1]).await.is_err());
    s.brain.undo_memory().await.unwrap();
    assert_eq!(s.mem.fact_count().await.unwrap(), 3);
}

#[tokio::test]
async fn forgetting_a_person_takes_the_banter_notes_along_and_undo_brings_them_back() {
    let s = setup(vec![]).await;
    let id = s.mem.meet("mumble:mogg", "mogg").await.unwrap().unwrap();
    s.brain.callers.heard(&guest("mogg"), "Host", wall()).await.unwrap();
    s.brain.forget_who(id).await.unwrap();
    assert!(s.brain.callers.all().await.unwrap().is_empty());
    s.brain.undo_memory().await.unwrap();
    assert_eq!(s.brain.callers.all().await.unwrap().len(), 1);
    s.mem.change_facts(&[1], &FactChange::Forget).await.unwrap_err();
}

/// Writes facts from an invented talk with the real model and prints them. Nothing is kept:
/// `NOVA_EVAL_KEY_ENV=<name of the variable with the key> cargo test --lib --no-default-features facts_on -- --ignored --nocapture`
/// `NOVA_EVAL_URL` and `NOVA_EVAL_MODEL` change the server and the model, `NOVA_EVAL_ONE_SYSTEM=1` is for a model that takes one system message.
#[tokio::test]
#[ignore = "calls the real model"]
async fn facts_on_the_real_model() {
    let var = |k: &str, or: &str| std::env::var(k).unwrap_or_else(|_| or.into());
    let cfg = LlmConfig {
        base_url: var("NOVA_EVAL_URL", "http://127.0.0.1:8080/v1"), model: var("NOVA_EVAL_MODEL", "current"), api_key_env: var("NOVA_EVAL_KEY_ENV", ""),
        one_system: var("NOVA_EVAL_ONE_SYSTEM", "") == "1", temperature: 0.7, max_tokens: 1500, timeout_s: 120, ..Default::default()
    };
    let dir = tempfile::tempdir().unwrap();
    let mem = Arc::new(Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap());
    let embed: Arc<dyn Embed> = match crate::embed::Bge::load(crate::embed::MODEL_DIR) { Ok(b) => Arc::new(b), Err(_) => Arc::new(FakeEmbed) };
    let bcfg = BrainConfig { proactive: false, max_memory_distance: 0.38, ..Default::default() };
    let speaker = FakeLlm(|_: &[Msg], _| "{}".into());
    let brain = Brain::new(bcfg, MoodConfig::default(), Arc::new(speaker), Arc::new(OpenAiCompat::from_env(&cfg).unwrap()), embed, mem.clone(), "s1".into(), Bus::new());
    let talk: [&[(&str, &str)]; 4] = [
        &[("Robin", "hey nova, I just joined, can you hear me?"), ("", "Loud and clear."), ("Robin", "I'm Robin, I build stages for concerts, mostly metal bands"), ("", "So you are why my ears ring.")],
        &[("Kim", "Robin's cat Pickle ate a drumstick last week, everyone calls Robin Birdie by the way"), ("", "Pickle has taste."), ("Robin", "I can't stand jazz though. And I had a rough day, my big harbor show is on Friday")],
        &[("Kim", "is the video working now?"), ("", "I promise I will sing at the harbor show."), ("Robin", "haha you owe me three adjectives")],
        &[("Robin", "by the way I quit the concert stuff, I build theatre stages now"), ("", "Drama suits you.")],
    ];
    for part in talk {
        for (who, text) in part {
            let (speaker, channel) = if who.is_empty() { ("ai", "mic") } else { ("user", "mumble") };
            println!("{}: {text}", if who.is_empty() { "Nova" } else { who });
            mem.add_turn_meta("s1", speaker, who, channel, text, None, None, false).await.unwrap();
        }
        brain.clone().think_once(Trigger::AfterExchange).await.unwrap();
    }
    let who = mem.who().await.unwrap();
    let name = |id: Option<i64>| id.and_then(|id| who.iter().find(|w| w.id == id)).map_or("nobody", |w| w.name.as_str());
    println!("\n## Facts");
    for f in mem.facts(30.0).await.unwrap() {
        println!("- {} [about {}, {}, {}, from {}{}, told {}x]", f.text, name(f.about), f.kind, f.importance, if f.heard_from.is_empty() { "owner" } else { &f.heard_from }, if f.first_hand { " (first hand)" } else { "" }, f.strength);
        for p in f.past { println!("    before: {} ({})", p.text, p.why); }
    }
    println!("\n## People and things");
    for w in &who { println!("- {} ({}) {:?} open: {:?}", w.name, w.kind, w.names, mem.threads(w.id).await.unwrap().iter().map(|t| format!("{}: {}", t.kind, t.text)).collect::<Vec<_>>()); }
    println!("\n## \"hey nova, what's up\" from Robin brings up");
    for h in brain.try_recall("hey nova, what's up", who.iter().find(|w| w.name == "Robin")).await.unwrap() { println!("- {} ({})", h.text, h.why.unwrap_or_default()); }
}
