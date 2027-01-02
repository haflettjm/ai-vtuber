//! Tests for the learner that runs in the background.

use super::*;
use crate::embed::FakeEmbed;
use crate::events::Bus;
use crate::evolve::run::tests::{good, helper, rule, speaker, LONG, RULE};
use crate::llm::{ChatReply, Llm, Msg};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

#[derive(Clone, Default)]
struct Flags { busy: Arc<AtomicBool>, call: Arc<AtomicBool>, young: Arc<AtomicBool> }

struct Room { tmp: tempfile::TempDir, cfg: Config, flags: Flags, bus: Bus, learner: Arc<Learner>, made: Arc<AtomicUsize>, moves: Arc<Mutex<(Vec<crate::moves::Judged>, bool)>> }

fn invented_log(start: f64, corrected: &str) -> String {
    let owner = json!({"id": "owner", "name": "Host", "role": "owner", "channel": "typed", "trusted": true});
    let line = |kind: &str, at: f64, data: Value| json!({"type": kind, "t": at, "wall": start + at, "data": data}).to_string();
    let ask = |at: f64, text: &str| [line("typed_text", at, json!({"text": text})), line("user_turn", at, json!({"text": text, "parts": 1, "speaker": owner}))].join("\n");
    [
        ask(1.0, "we lost that one by a mile"),
        line("speech_start", 2.0, json!({"filler": false})),
        line("reply", 2.0, json!({"text": LONG, "proactive": false, "skills": ["conversation"]})),
        line("speech_end", 9.0, json!({"filler": false, "turn_id": 2, "playback_s": 7.0, "spoken_text": LONG})),
        ask(11.0, corrected),
    ].join("\n")
}

/// A model that never answers.
struct Never;
impl Llm for Never {
    fn chat(&self, _: Vec<Msg>, _: bool) -> BoxFuture<'_, Result<ChatReply>> { Box::pin(std::future::pending()) }
}

fn quick() -> Pace { Pace { settle: Duration::from_millis(300), idle_after: Duration::from_millis(600), after_session: Duration::from_millis(400), every: 6.0 * 3600.0 } }

fn room(settings: Settings, speaker: Arc<dyn Llm>, helper: Arc<dyn Llm>) -> Room {
    let tmp = tempfile::tempdir().unwrap();
    for d in ["skills", "persona"] {
        std::fs::create_dir(tmp.path().join(d)).unwrap();
        for f in std::fs::read_dir(d).unwrap().flatten() { std::fs::copy(f.path(), tmp.path().join(d).join(f.file_name())).unwrap(); }
    }
    std::fs::create_dir(tmp.path().join("runs")).unwrap();
    std::fs::write(tmp.path().join("runs/invented.jsonl"), invented_log(1000.0, "that was way too long")).unwrap();
    let at = |p: &str| tmp.path().join(p).to_str().unwrap().to_string();
    let mut cfg = Config::default();
    (cfg.evolve.dir, cfg.brain.skills_dir, cfg.brain.own_skills_dir, cfg.brain.persona_path) = (at("data/evolve"), at("skills"), at("data/skills"), at("persona/actor.md"));
    // Only the command line may do this.
    cfg.evolve.auto_apply = true;
    settings.save(&cfg).unwrap();
    let (flags, made) = (Flags::default(), Arc::new(AtomicUsize::new(0)));
    let mut r = Room { learner: Learner::with(&cfg, tmp.path().join("runs"), around(&flags), quick(), Box::new(|_| Box::pin(async { bail!("unused") })), Box::new(|| (vec![], false))), tmp, cfg, flags, bus: Bus::new(), made, moves: Default::default() };
    r.restart(speaker, helper);
    r
}

fn around(f: &Flags) -> Around {
    let ask = |b: &Arc<AtomicBool>| -> Ask { let b = b.clone(); Box::new(move || b.load(Ordering::SeqCst)) };
    Around { busy: ask(&f.busy), in_call: ask(&f.call), someone_young: ask(&f.young) }
}

impl Room {
    fn restart(&mut self, speaker: Arc<dyn Llm>, helper: Arc<dyn Llm>) {
        let made = self.made.clone();
        let make: Make = Box::new(move |cfg: Config| {
            made.fetch_add(1, Ordering::SeqCst);
            let (speaker, helper) = (speaker.clone(), helper.clone());
            Box::pin(async move {
                Ok(Evolver {
                    store: Store::new(&cfg), cfg: cfg.evolve, mover: Arc::new(crate::llm::FakeLlm(|_, _| "no".into())), measure: Arc::new(|_| Box::pin(async { Err("no stage".into()) })), speaker, helper, embedder: Arc::new(FakeEmbed), lessons: Lessons::Off,
                    owner: "Host".into(), mood: Default::default(), max_skills: 2, cutoff: 0.72,
                })
            })
        });
        self.learner.stop();
        self.bus = Bus::new();
        self.learner = Learner::with(&self.cfg, self.tmp.path().join("runs"), around(&self.flags), quick(), make, Box::new({ let m = self.moves.clone(); move || { let m = m.lock().unwrap(); (m.0.clone(), m.1) } }));
        tokio::spawn(self.learner.clone().watch(self.bus.subscribe()));
    }
    fn phase(&self) -> String { self.learner.status()["phase"].as_str().unwrap().into() }
    async fn until(&self, phase: &str) -> Duration {
        let t = Instant::now();
        while self.phase() != phase { assert!(t.elapsed() < Duration::from_secs(20), "never {phase}: {}", self.learner.status()); tokio::time::sleep(Duration::from_millis(10)).await; }
        t.elapsed()
    }
    async fn wait_runs(&self, want: usize) {
        let t = Instant::now();
        while self.runs() < want || self.phase() != "resting" {
            assert!(t.elapsed() < Duration::from_secs(20), "never finished run {want}: {}", self.learner.status());
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    fn last(&self) -> LastRun { serde_json::from_value(self.learner.status()["last"].clone()).unwrap() }
    fn hear(&self, kind: &str) { self.bus.publish(Event::new(kind, json!({"text": "hey"}))); }
    fn runs(&self) -> usize { self.made.load(Ordering::SeqCst) }
}

fn on(idle: bool) -> Settings { Settings { reviewer: Reviewer::Service, idle, ..Default::default() } }
fn works() -> (Arc<dyn Llm>, Arc<dyn Llm>) { (speaker(|s| good(s, "You peeked with a knife.")), helper(rule("00-conversation.md"))) }
const A_WHILE: Duration = Duration::from_millis(1500);

#[tokio::test(flavor = "multi_thread")]
async fn learn_now_waits_for_quiet_stages_and_never_applies() {
    let (s, h) = works();
    let r = room(on(false), s, h);
    r.hear(TYPED_TEXT);
    tokio::time::sleep(Duration::from_millis(50)).await;
    r.learner.start().unwrap();
    r.learner.start().unwrap();
    assert_eq!((r.phase().as_str(), r.runs()), ("waiting", 0), "someone just talked");
    r.until("resting").await;
    let last = r.last();
    assert_eq!((last.how, last.staged, last.idle, r.runs()), (End::Done, 1, false, 1), "{last:?}");
    assert!(last.spent.calls > 10);
    assert_eq!(r.learner.store().list()[0].state, crate::evolve::store::State::Staged, "auto_apply does not count here");
    assert!(r.learner.store().skills.files().values().all(|t| !t.contains(RULE)));
    // It is still known after a restart.
    let again = Learner::with(&r.cfg, r.tmp.path().join("runs"), around(&r.flags), quick(), Box::new(|_| Box::pin(async { bail!("unused") })), Box::new(|| (vec![], false)));
    assert_eq!(again.status()["last"]["staged"], 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn talk_pauses_learn_now_and_stop_ends_it_within_a_second() {
    let r = room(on(false), Arc::new(Never), Arc::new(Never));
    tokio::time::sleep(Duration::from_millis(350)).await;
    r.learner.start().unwrap();
    r.until("running").await;
    r.hear(VOICE_START);
    assert!(r.until("waiting").await < Duration::from_secs(1));
    r.until("running").await;
    r.flags.busy.store(true, Ordering::SeqCst);
    assert!(r.until("waiting").await < Duration::from_secs(1), "she makes a reply");
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(r.phase(), "waiting");
    r.flags.busy.store(false, Ordering::SeqCst);
    r.until("running").await;
    r.learner.stop();
    assert!(r.until("resting").await < Duration::from_secs(1));
    assert_eq!(r.last().how, End::Stopped);
}

#[tokio::test(flavor = "multi_thread")]
async fn by_herself_once_in_a_while_and_only_for_new_friction() {
    let (s, h) = works();
    let mut r = room(on(true), s.clone(), h.clone());
    r.wait_runs(1).await;
    assert_eq!((r.last().how, r.last().idle, r.last().staged), (End::Done, true, 1));
    // New friction, but the last run was just now.
    std::fs::write(r.tmp.path().join("runs/later.jsonl"), invented_log(9000.0, "that was way too long")).unwrap();
    r.hear(TYPED_TEXT);
    tokio::time::sleep(A_WHILE).await;
    assert_eq!(r.runs(), 1);
    // Six hours later, once with new friction and once without.
    let hours_pass = |r: &Room| { let mut b = r.learner.book.lock().unwrap(); b.idle_runs.iter_mut().for_each(|x| x.0 -= 7.0 * 3600.0); };
    hours_pass(&r);
    r.wait_runs(2).await;
    assert_eq!(r.runs(), 2);
    hours_pass(&r);
    r.hear(TYPED_TEXT);
    tokio::time::sleep(A_WHILE).await;
    assert_eq!(r.runs(), 2, "nothing new went wrong");
    // The tokens of a day are kept over a restart.
    r.learner.book.lock().unwrap().idle_runs = vec![(unix_now() - 8.0 * 3600.0, r.cfg.evolve.idle_daily_tokens)];
    r.learner.save(&LastRun::default());
    std::fs::write(r.tmp.path().join("runs/today.jsonl"), invented_log(20_000.0, "that was way too long")).unwrap();
    r.restart(s, h);
    tokio::time::sleep(A_WHILE).await;
    assert_eq!((r.runs(), r.learner.status()["idle_tokens_today"].as_u64()), (2, Some(r.cfg.evolve.idle_daily_tokens)));
}

#[tokio::test(flavor = "multi_thread")]
async fn by_herself_she_never_runs_in_a_call_while_busy_or_near_someone_young() {
    for which in 0..4 {
        let r = room(on(which != 3), Arc::new(Never), Arc::new(Never));
        let flag = [&r.flags.call, &r.flags.busy, &r.flags.young, &r.flags.call][which].clone();
        flag.store(which != 3, Ordering::SeqCst);
        tokio::time::sleep(A_WHILE).await;
        assert_eq!((r.phase().as_str(), r.runs()), ("resting", 0), "{which}");
        if which == 3 { continue; }
        flag.store(false, Ordering::SeqCst);
        r.until("running").await;
        // And it ends at once when that changes, or when someone speaks.
        if which == 2 { r.hear(PARTIAL_TEXT) } else { flag.store(true, Ordering::SeqCst) }
        assert!(r.until("resting").await < Duration::from_secs(1));
        assert_eq!(r.last().how, End::Talk);
        assert!(r.learner.book.lock().unwrap().idle_runs.is_empty(), "0-call aborted idle run is not logged");
        flag.store(false, Ordering::SeqCst);
        tokio::time::sleep(A_WHILE).await;
        assert_eq!(r.runs(), 1, "it does not begin again until someone talks and it settles");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn voice_start_discard_does_not_abort_idle_and_zero_token_runs_do_not_lock_out() {
    let r = room(on(true), Arc::new(Never), Arc::new(Never));
    r.until("running").await;
    r.hear(VOICE_START);
    r.hear(VOICE_DISCARD);
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(r.phase(), "running", "raw mic pop must not abort active idle run");
    r.learner.stop();
    r.until("resting").await;
    r.learner.book.lock().unwrap().idle_runs = vec![(unix_now() - 10.0, 0)];
    r.learner.quiet.lock().unwrap().searched = false;
    assert!(r.learner.is_due(), "0-token past idle run must not lock out idle learning");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_broken_model_and_switching_off_are_told_plainly() {
    struct Down;
    impl Llm for Down { fn chat(&self, _: Vec<Msg>, _: bool) -> BoxFuture<'_, Result<ChatReply>> { Box::pin(async { bail!("the model server answered 401") }) } }
    let r = room(on(false), Arc::new(Down), Arc::new(Down));
    tokio::time::sleep(Duration::from_millis(350)).await;
    r.learner.start().unwrap();
    r.until("resting").await;
    assert!(r.last().how == End::Failed && r.last().error.contains("401"), "{:?}", r.last());
    let r = room(on(true), Arc::new(Never), Arc::new(Never));
    r.until("running").await;
    r.learner.choose(Settings { reviewer: Reviewer::Off, ..Default::default() }).unwrap();
    r.until("resting").await;
    assert!(r.learner.start().unwrap_err().to_string().contains("Settings"));
}

/// Reports many tokens with each answer.
struct Hungry(Arc<dyn Llm>);
impl Llm for Hungry {
    fn chat(&self, m: Vec<Msg>, json: bool) -> BoxFuture<'_, Result<ChatReply>> {
        Box::pin(async move { Ok(ChatReply { prompt_tokens: 300_000, ..self.0.chat(m, json).await? }) })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_daily_limit_ends_a_run_of_her_own_but_not_yours() {
    let (s, h) = works();
    let r = room(on(true), Arc::new(Hungry(s)), h);
    r.wait_runs(1).await;
    let last = r.last();
    assert!(last.how == End::Limit && last.staged == 0 && last.spent.tokens() < 2 * r.cfg.evolve.idle_daily_tokens, "{last:?}");
    r.learner.start().unwrap();
    r.until("resting").await;
    assert_eq!((r.last().how, r.last().staged), (End::Done, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn new_opinions_on_her_moves_start_a_run_only_while_a_stage_is_open() {
    let (s, h) = works();
    let mut r = room(on(true), s.clone(), h.clone());
    std::fs::remove_file(r.tmp.path().join("runs/invented.jsonl")).unwrap();
    *r.moves.lock().unwrap() = (vec![crate::evolve::motion::tests::judged("a happy twirl", "4 happy easy\n1 hp 5 0 0\n2 tn 360", false, "too_fast")], false);
    r.restart(s, h);
    tokio::time::sleep(A_WHILE).await;
    assert_eq!(r.runs(), 0, "nothing to try them on");
    // The owner asks for it, so there is an answer, and the opinion is not used up.
    r.learner.start().unwrap();
    r.until("resting").await;
    let last = r.last();
    assert!(last.how == End::Done && last.notes.iter().any(|n| n.contains("Open it, then let her learn again")), "{last:?}");
    assert!(r.learner.new_moves().is_some());
    // Trouble on the way does not use it up either.
    r.moves.lock().unwrap().1 = true;
    r.learner.start().unwrap();
    r.until("resting").await;
    assert!(r.last().notes.iter().any(|n| n.starts_with("Moves: it did not work")), "{:?}", r.last());
    assert!(r.learner.new_moves().is_some());
}

#[tokio::test]
async fn remarks_on_her_emotes_lead_to_a_proposal_once() {
    use crate::emotes::{EmoteConfig, Emotes, Moment};
    let shrugs = Arc::new(crate::llm::FakeLlm(|m: &[Msg], _| {
        let said = m[2].content.split("\n\n(Answer").next().unwrap();
        good(said, if m[1].content.contains("- Joking around: ") { "{gesture:dance} Ducks are tiny landlords." } else { "Ducks are tiny landlords." })
    }));
    let r = room(Settings { reviewer: Reviewer::Local, address: "http://127.0.0.1:9/v1".into(), model: "x".into(), idle: false, auto_apply: false }, shrugs, helper(json!([])));
    std::fs::remove_file(r.tmp.path().join("runs/invented.jsonl")).unwrap();
    let e = Arc::new(Emotes::new(&EmoteConfig::default(), false));
    e.liked("gesture:dance", Moment::Joke, 4, unix_now());
    assert!(r.learner.emotes.set(e).is_ok() && r.learner.new_emotes().is_some());
    r.learner.start().unwrap();
    let begun = Instant::now();
    while r.learner.status()["phase"] != "resting" { assert!(begun.elapsed() < Duration::from_secs(60)); tokio::time::sleep(Duration::from_millis(50)).await; }
    let all = r.learner.store().list();
    assert_eq!((all.len(), all[0].state.as_str()), (1, "staged"), "{}", r.learner.status());
    assert!(r.learner.new_emotes().is_none(), "a run knows of these");
}
