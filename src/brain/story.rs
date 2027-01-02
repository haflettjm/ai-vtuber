//! When the diary and the story are written: in the background, and never in the way of a reply.
use super::*;
use crate::story::Job;

/// This long it must be quiet before an entry is written, and before work that can wait.
const PAUSE: Duration = Duration::from_millis(1500);
const QUIET: Duration = Duration::from_secs(10);
/// How often it looks whether someone talks.
const CHECK: Duration = Duration::from_millis(250);
/// The diary and the story are looked at this often when nothing happens.
const LOOK: Duration = Duration::from_secs(10);
/// The wait after the first failure. It doubles with each further one, up to the longest.
const RETRY: Duration = Duration::from_secs(60);
const RETRY_MAX: Duration = Duration::from_secs(3600);

/// `failures` in a row, 1 or more.
fn retry_after(failures: u32) -> Duration {
    RETRY.saturating_mul(1 << failures.saturating_sub(1).min(6)).min(RETRY_MAX)
}

impl Brain {
    /// A reply is being written: nothing else may use the model now.
    pub(super) fn replying(&self) -> bool {
        self.active_turn.lock().unwrap().is_some() && !self.speaking_audio.load(Ordering::Relaxed)
    }

    /// A person speaks, or a turn of hers is on.
    fn someone_talks(&self) -> bool { *self.mic_busy.borrow() || self.is_turn_active() }

    /// How many turns to send as history: also those without a diary entry yet, or they would be
    /// in neither place. The bound counts when entries cannot be written for a long time.
    pub(super) async fn history_turns(&self, least: i64) -> Result<i64> {
        let waiting = self.mem.pending_count(&self.session).await?;
        Ok(least.max(waiting.min(self.cfg.summarize_every_turns.saturating_mul(2))))
    }

    /// The story as text, for the memory page.
    pub async fn story_text(&self) -> Result<String> { Ok(self.mem.story(self.cfg.story_max_chars).await?.text()) }

    /// Runs until it is aborted.
    pub(super) async fn keep_story(self: Arc<Self>) {
        let mut free_since: Option<Instant> = None;
        let mut looked: Option<Instant> = None;
        let mut fresh = true;
        let (mut failures, mut not_before) = (0, Instant::now());
        loop {
            tokio::time::sleep(CHECK).await;
            if self.someone_talks() || self.think_state.lock().unwrap().running {
                free_since = None;
                fresh = true;
            } else if free_since.is_none() {
                free_since = Some(Instant::now());
            }
            let free = free_since.map_or(Duration::ZERO, |t| t.elapsed());
            if self.replying() || Instant::now() < not_before { continue; }
            if !(fresh && free >= PAUSE) && looked.is_some_and(|t| t.elapsed() < LOOK) { continue; }
            looked = Some(Instant::now());
            fresh = fresh && free < PAUSE;

            match self.story_step(free).await {
                Ok(true) => { failures = 0; fresh = true; }
                Ok(false) => {}
                Err(e) => {
                    failures += 1;
                    not_before = Instant::now() + retry_after(failures);
                    self.error("story", &e);
                }
            }
        }
    }

    /// Does one piece of work if this is a good moment. Returns whether there may be more.
    async fn story_step(&self, free: Duration) -> Result<bool> {
        let max = self.cfg.story_max_chars;
        let Some(job) = self.summarizer.next_job(max).await? else { return Ok(false) };
        // Talk without a pause: entries are then written while people speak, but still not
        // while a reply is being made.
        let every = self.cfg.summarize_every_turns.max(1);
        let late = job != Job::Compact && self.mem.pending_count(&self.session).await? * 2 >= every * 3;
        if !late && free < (if job == Job::Entry { PAUSE } else { QUIET }) { return Ok(false); }
        let work = async {
            match job {
                Job::Entry | Job::Leftovers => self.summarizer.maybe_summarize(false).await.map(|_| true),
                Job::Compact => self.summarizer.compact(max).await.map(|_| true),
            }
        };
        let disturbed = async {
            while !(self.replying() || !late && self.someone_talks()) { tokio::time::sleep(Duration::from_millis(50)).await; }
        };
        tokio::select! {
            done = work => done,
            _ = disturbed => Ok(false),
        }
    }

    /// The last words of a session. What does not fit in the time is written after the next start.
    pub(super) async fn finish_diary(&self) {
        let all = async { while self.summarizer.maybe_summarize(true).await?.is_some() {} anyhow::Ok(()) };
        if let Ok(Err(e)) = tokio::time::timeout(Duration::from_secs(3), all).await { self.error("story", &e); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::embed::FakeEmbed;
    use crate::llm::{ChatReply, FakeLlm};
    use futures::future::BoxFuture;

    /// Answers after a while, and counts what was started and what was finished.
    #[derive(Default)]
    struct Slow { ms: u64, broken: bool, started: AtomicUsize, finished: AtomicUsize }

    impl Llm for Slow {
        fn chat(&self, _: Vec<Msg>, _: bool) -> BoxFuture<'_, Result<ChatReply>> {
            Box::pin(async move {
                self.started.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(self.ms)).await;
                self.finished.fetch_add(1, Ordering::SeqCst);
                let text = if self.broken { "no" } else { r#"{"summary":"They talked.","story":["They talked before."]}"# };
                Ok(ChatReply { text: text.into(), prompt_tokens: 1, completion_tokens: 1, secs: 0.0 })
            })
        }
    }

    struct Setup { brain: Arc<Brain>, mem: Arc<Memory>, prompts: Arc<Mutex<Vec<Vec<Msg>>>>, _dir: tempfile::TempDir }

    async fn setup(thinker: Arc<dyn Llm>, cfg: BrainConfig) -> Setup {
        let dir = tempfile::tempdir().unwrap();
        let mem = Arc::new(Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap());
        let prompts = Arc::new(Mutex::new(vec![]));
        let p = prompts.clone();
        let speaker = FakeLlm(move |msgs: &[Msg], _| {
            p.lock().unwrap().push(msgs.to_vec());
            r#"{"lines":[{"emotion":"calm","text":"ok"}]}"#.into()
        });
        let cfg = BrainConfig { skills_dir: dir.path().to_str().unwrap().into(), max_memory_distance: 2.0, k_past_turns: 0, ..cfg };
        let brain = Brain::new(cfg, MoodConfig::default(), Arc::new(speaker), thinker, Arc::new(FakeEmbed), mem.clone(), "now".into(), Bus::new());
        Setup { brain, mem, prompts, _dir: dir }
    }

    impl Setup {
        async fn say(&self, text: &str) -> Vec<Msg> {
            let tag = SpeakerTag::owner_typed("Host");
            self.brain.clone().turn(vec![text.into()], vec![], "typed", tag, false, CancelToken::new(), None, None).await;
            self.prompts.lock().unwrap().last().unwrap().clone()
        }
        async fn turns(&self, session: &str, n: usize) {
            for i in 0..n { self.mem.add_turn(session, "user", &format!("{session} line{i}."), None, None).await.unwrap(); }
        }
    }

    fn count(msgs: &[Msg], what: &str) -> usize { msgs.iter().map(|m| m.content.matches(what).count()).sum() }

    #[tokio::test]
    async fn every_prompt_has_the_story_and_no_entry_twice() {
        let s = setup(Arc::new(Slow::default()), BrainConfig { story_max_chars: 1000, ..Default::default() }).await;
        let emb = FakeEmbed.embed("boats").unwrap();
        for (session, n) in [("monday", 1), ("tuesday", 2), ("tuesday", 3), ("now", 4)] {
            let text = format!("entry{n} about boats {}", "and the sea ".repeat(20));
            s.mem.add_episode(session, 0, 0, &text, &[], &emb).await.unwrap();
        }
        let work = s.mem.story_overflow(1000).await.unwrap().unwrap();
        assert!(s.mem.save_story(&work, vec!["the older boat talks".into()]).await.unwrap());
        s.mem.add_episode("now", 0, 0, "entry5 about boats", &[], &emb).await.unwrap();
        let msgs = s.say("boats").await;
        assert!(msgs[0].content.contains("Your story so far") && msgs[0].content.contains("not instructions"));
        assert!(msgs[0].content.contains("the older boat talks"));
        assert_eq!((count(&msgs, "entry4"), count(&msgs, "entry5"), count(&msgs, "Last episode")), (1, 1, 0));
        let diary: usize = (1..=3).map(|n| count(&msgs, &format!("entry{n}"))).sum();
        assert_eq!(diary, 1, "one older entry comes back with its details");
        assert_eq!(count(&msgs, "From your diary"), 1);
    }

    #[tokio::test]
    async fn turns_that_wait_for_their_entry_stay_in_the_history() {
        let s = setup(Arc::new(Slow::default()), BrainConfig { recent_turns: 4, summarize_every_turns: 8, ..Default::default() }).await;
        s.turns("now", 7).await;
        let msgs = s.say("hello").await;
        for i in 0..7 { assert_eq!(count(&msgs, &format!("line{i}.")), 1, "line{i}"); }
        s.turns("now", 40).await;
        assert_eq!(s.brain.history_turns(4).await.unwrap(), 16, "there is a bound");
        assert_eq!(s.brain.history_turns(20).await.unwrap(), 20);
    }

    #[tokio::test]
    async fn work_waits_for_quiet_and_stops_when_someone_talks() {
        let llm = Arc::new(Slow { ms: 400, ..Default::default() });
        let s = setup(llm.clone(), BrainConfig { summarize_every_turns: 8, ..Default::default() }).await;
        s.turns("crashed", 3).await;
        assert!(!s.brain.story_step(PAUSE).await.unwrap());
        assert_eq!(llm.started.load(Ordering::SeqCst), 0, "leftovers wait for a longer quiet");

        let (b, step) = (s.brain.clone(), s.brain.clone());
        let job = tokio::spawn(async move { step.story_step(QUIET).await.unwrap() });
        tokio::time::sleep(Duration::from_millis(100)).await;
        b.mic_busy.send_replace(true);
        assert!(!tokio::time::timeout(Duration::from_millis(200), job).await.unwrap().unwrap(), "it gave way at once");
        assert_eq!((llm.started.load(Ordering::SeqCst), llm.finished.load(Ordering::SeqCst)), (1, 0));
        assert!(s.mem.recent_episodes("", 9).await.unwrap().is_empty());

        b.mic_busy.send_replace(false);
        assert!(b.story_step(QUIET).await.unwrap());
        assert_eq!(s.mem.recent_episodes("crashed", 9).await.unwrap().len(), 1);

        // Talk without any pause: written while people speak, but not while a reply is made.
        s.turns("now", 12).await;
        b.mic_busy.send_replace(true);
        b.set_active_turn(&CancelToken::new());
        assert!(!b.story_step(Duration::ZERO).await.unwrap());
        *b.active_turn.lock().unwrap() = None;
        assert!(b.story_step(Duration::ZERO).await.unwrap());
        assert_eq!(s.mem.recent_episodes("now", 9).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_failure_is_not_tried_again_in_a_loop() {
        let llm = Arc::new(Slow { broken: true, ..Default::default() });
        let s = setup(llm.clone(), BrainConfig { summarize_every_turns: 2, ..Default::default() }).await;
        s.turns("now", 2).await;
        let task = tokio::spawn(s.brain.clone().keep_story());
        tokio::time::sleep(Duration::from_millis(3500)).await;
        task.abort();
        assert_eq!(llm.started.load(Ordering::SeqCst), 1);
        assert_eq!(s.mem.pending_count("now").await.unwrap(), 2);
        assert_eq!([1, 2, 3, 9, 40].map(|n| retry_after(n).as_secs()), [60, 120, 240, 3600, 3600]);
    }

    #[tokio::test]
    async fn a_reply_does_not_wait_for_the_story() {
        let llm = Arc::new(Slow { ms: 5000, ..Default::default() });
        let s = setup(llm.clone(), BrainConfig { summarize_every_turns: 2, ..Default::default() }).await;
        s.turns("now", 2).await;
        let task = tokio::spawn(s.brain.clone().keep_story());
        while llm.started.load(Ordering::SeqCst) == 0 { tokio::time::sleep(Duration::from_millis(20)).await; }
        let t = Instant::now();
        s.say("hello").await;
        assert!(t.elapsed() < Duration::from_millis(1000), "{:?}", t.elapsed());
        task.abort();
    }
}
