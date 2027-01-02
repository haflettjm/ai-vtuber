//! Runs `run` inside Nova: when the owner clicks Learn now, or by itself while nobody talks with
//! her. One run at a time. It gives way at once when someone speaks, and it only stages.

use super::friction::{self, Mined};
use super::motion;
use super::run::{self, Evolver, Lessons, Report};
use super::settings::{Reviewer, Settings};
use super::store::{read, write_whole, Store};
use super::replay::Spent;
use crate::config::Config;
use crate::embed::Embed;
use crate::events::{Event, CHAT_MESSAGE, FINAL_TEXT, PARTIAL_TEXT, SPEECH_START, TYPED_TEXT, USER_TURN, VOICE_DISCARD, VOICE_START};
use crate::harness::CancelToken;
use crate::memory::Memory;
use anyhow::{bail, Result};
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::broadcast::{error::RecvError, Receiver};

/// The most replies in one run, worst first.
const LIMIT: usize = 3;
/// How often it looks whether someone speaks. So a run stops within about this time.
const TICK: Duration = Duration::from_millis(100);
/// A run that was told to stop is dropped after this long, whatever it is doing.
const LAST_WORD: Duration = Duration::from_millis(500);
/// The use of tokens is saved this often, so that a crash does not hide it.
const SAVE_EVERY: Duration = Duration::from_secs(5);
/// In seconds.
const DAY: f64 = 24.0 * 3600.0;
/// The notes about past runs, next to the proposals.
const FILE: &str = "learning-runs.json";

/// A question about the present moment, answered anew each time.
type Ask = Box<dyn Fn() -> bool + Send + Sync>;
/// What the owner thinks of her moves, and whether a stage is open to try others on.
type Moves = Box<dyn Fn() -> (Vec<crate::moves::Judged>, bool) + Send + Sync>;
/// Makes the evolver for one run, with the models chosen at that time. Tests put in their own.
type Make = Box<dyn Fn(Config) -> BoxFuture<'static, Result<Evolver>> + Send + Sync>;

/// What is going on around her right now.
pub struct Around {
    /// Someone speaks, or she makes or speaks a reply.
    pub busy: Ask,
    /// She is in a voice call. No run of her own starts then, but one that the owner started goes
    /// on.
    pub in_call: Ask,
    /// Someone here said they are under 18.
    pub someone_young: Ask,
}

/// How long it has to be quiet, and how often she learns by herself.
#[derive(Debug, Clone, Copy)]
struct Pace {
    // `settle` is the quiet before any run; the others only count for runs of her own.
    /// Before any run starts or goes on.
    settle: Duration,
    idle_after: Duration,
    /// Instead of `idle_after` when nobody spoke since Nova started: the last session is over.
    after_session: Duration,
    /// Least seconds from the start of one such run to the start of the next.
    every: f64,
}

impl Pace {
    fn from_config(cfg: &Config) -> Self {
        // A silly number in the config must not stop her from starting.
        let least = |x: f64, or: f64| if x.is_finite() && (0.0..1e6).contains(&x) { x } else { or };
        let settle = Duration::from_secs(60);
        let idle_after = Duration::from_secs_f64(60.0 * least(cfg.evolve.idle_after_min, 20.0)).max(settle);
        Self { settle, idle_after, after_session: idle_after.min(Duration::from_secs(180)), every: 3600.0 * least(cfg.evolve.idle_every_h, 6.0) }
    }
}

/// How a run ended.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum End {
    Done,
    /// By the owner.
    Stopped,
    /// Someone began to talk, so a run of her own ended.
    Talk,
    /// The tokens for today are used up.
    Limit,
    Failed,
    /// Written at the start: Nova closed before the run ended.
    #[default]
    CutOff,
}

/// The last run, as the page shows it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LastRun {
    /// Unix time.
    pub started: f64,
    pub ended: f64,
    /// She started it herself.
    pub idle: bool,
    pub how: End,
    pub error: String,
    pub looked_at: usize,
    /// Body moves that were tried again.
    pub moves: usize,
    /// Proposals that wait for the owner now.
    pub staged: usize,
    /// What became of each reply, in words for the page.
    pub notes: Vec<String>,
    pub spent: Spent,
}

/// What has to outlive a restart.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Book {
    last: Option<LastRun>,
    /// Start and tokens of the runs of her own in the last day.
    idle_runs: Vec<(f64, u64)>,
    /// The newest friction that a finished run knew of.
    upto: f64,
    /// The newest opinion on a move that a finished run knew of, in milliseconds.
    moves_upto: u64,
    /// When the newest remark on an emote was made that a finished run knew of (Unix time).
    emotes_upto: f64,
}

#[derive(Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
// `Waiting`: for the people around her to be quiet.
enum Phase { Resting, Waiting, Running }

/// The run that is on, or an empty one with `Resting`.
struct Now {
    phase: Phase,
    idle: bool,
    /// What it is doing, in words for the page.
    line: String,
    started: f64,
    staged: usize,
    /// Shared with the run, which counts up in it.
    spent: Arc<Mutex<Spent>>,
    /// Ends the run for good.
    stop: CancelToken,
    /// Interrupts what it does at the moment.
    pause: CancelToken,
}

#[derive(Default)]
// What one go left behind. An `upto` of 0 means that this part did not get to its end.
struct Passed { report: Report, newest: f64, moves: Option<motion::Outcome>, moves_upto: u64, emotes: Option<motion::Outcome>, emotes_upto: f64 }

/// When something was last heard.
struct Quiet {
    /// Any sound or reply.
    sound: Instant,
    /// Sound time before the latest raw `VOICE_START`, restored on `VOICE_DISCARD`.
    before_voice: Instant,
    /// Someone said or typed something.
    talk: Option<Instant>,
    began: Instant,
    /// Whether the logs were searched since the last talk.
    searched: bool,
}

/// Decides when a run may go on and keeps what the page shows. One for each running Nova.
pub struct Learner {
    cfg: Config,
    /// The folder with the session logs.
    runs: PathBuf,
    around: Around,
    pace: Pace,
    make: Make,
    moves: Moves,
    /// How people take her emotes. Without a brain there is none.
    emotes: std::sync::OnceLock<Arc<crate::emotes::Emotes>>,
    /// The choice of the owner, and why it could not be read.
    settings: Mutex<(Settings, Option<String>)>,
    now: Mutex<Now>,
    quiet: Mutex<Quiet>,
    book: Mutex<Book>,
}

fn unix_now() -> f64 { SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64()) }

/// The parts of Nova that a run works with. Without them the page still shows what is there.
pub type Parts = Option<(Arc<dyn Embed>, Arc<Memory>)>;

impl Learner {
    /// `runs` is the folder with the session logs. Reads the choice of the owner and the notes
    /// about earlier runs. Nothing starts before [`Self::watch`] or [`Self::start`].
    pub fn new(cfg: &Config, runs: impl Into<PathBuf>, around: Around, parts: Parts) -> Arc<Self> {
        let make: Make = Box::new(move |cfg| {
            let parts = parts.clone();
            Box::pin(async move {
                let Some((embedder, memory)) = parts else { bail!("Nova's brain is off, so she cannot learn.") };
                Evolver::from_config(&cfg, embedder, Lessons::Shared(memory)).await
            })
        });
        Self::with(cfg, runs.into(), around, Pace::from_config(cfg), make, Box::new(|| (crate::moves::judged(), crate::stage::watched())))
    }

    /// As `new`, with the parts that tests replace.
    fn with(cfg: &Config, runs: PathBuf, around: Around, pace: Pace, make: Make, moves: Moves) -> Arc<Self> {
        let cfg = cfg.clone();
        let settings = Settings::load(&cfg);
        if let Some(why) = &settings.1 { eprintln!("{why}"); }
        let book = read(&Path::new(&cfg.evolve.dir).join(FILE)).ok().flatten().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let at = Instant::now();
        Arc::new(Self {
            cfg, runs, around, pace, make, moves,
            emotes: Default::default(),
            settings: Mutex::new(settings),
            now: Mutex::new(Now { phase: Phase::Resting, idle: false, line: String::new(), started: 0.0, staged: 0, spent: Arc::default(), stop: CancelToken::new(), pause: CancelToken::new() }),
            quiet: Mutex::new(Quiet { sound: at, before_voice: at, talk: None, began: at, searched: false }),
            book: Mutex::new(book),
        })
    }

    /// Lets her learn from how people take her emotes, too.
    pub fn hear(&self, brain: &crate::brain::Brain) { let _ = self.emotes.set(brain.emotes()); }

    /// The proposals.
    pub fn store(&self) -> Store { Store::new(&self.cfg) }

    /// The config as it was at the start. The choice of the owner is in [`Self::settings`].
    pub fn config(&self) -> &Config { &self.cfg }

    /// The config with the live runtime Speaker model when `Brains::shared()` is active.
    pub fn live_config(&self) -> Config {
        let mut cfg = self.cfg.clone();
        cfg.llm = crate::llm::brains::talking(&cfg.llm);
        cfg
    }

    /// What the owner chose on the page.
    pub fn settings(&self) -> Settings { self.settings.lock().unwrap().0.clone() }

    /// Keeps the choice of the owner. A run with a reviewer that is no longer chosen ends.
    pub fn choose(&self, s: Settings) -> Result<Settings> {
        let s = s.save(&self.live_config())?;
        let was = std::mem::replace(&mut *self.settings.lock().unwrap(), (s.clone(), None)).0;
        let same = (was.reviewer, &was.address, &was.model) == (s.reviewer, &s.address, &s.model);
        let idle = self.now.lock().unwrap().idle;
        if !same || (idle && !s.idle) { self.stop(); }
        self.quiet.lock().unwrap().searched = false;
        Ok(s)
    }

    /// The state for the page.
    pub fn status(&self) -> Value {
        let (settings, warning) = self.settings.lock().unwrap().clone();
        let (last, today) = {
            let b = self.book.lock().unwrap();
            (b.last.clone(), used_today(&b))
        };
        let in_call = (self.around.in_call)();
        let n = self.now.lock().unwrap();
        let spent = *n.spent.lock().unwrap();
        let idle_note = (settings.idle && settings.reviewer != Reviewer::Off && n.phase == Phase::Resting && in_call)
            .then_some("Paused while in a call; idle learning resumes after the call ends.");
        json!({
            "on": settings.reviewer != Reviewer::Off, "warning": warning, "phase": n.phase, "idle_run": n.idle, "line": n.line,
            "started": n.started, "staged": n.staged, "tokens": spent.tokens(), "calls": spent.calls,
            "last": last.filter(|_| n.phase == Phase::Resting),
            "idle_tokens_today": today, "idle_tokens_most": self.cfg.evolve.idle_daily_tokens,
            "in_call": in_call, "idle_note": idle_note,
        })
    }

    /// Learn now. Fails when no model is chosen to review. A second click while a run is on does
    /// nothing.
    pub fn start(self: &Arc<Self>) -> Result<()> { self.begin(false, None) }

    /// Ends the run that is on, if any.
    pub fn stop(&self) {
        let n = self.now.lock().unwrap();
        n.stop.cancel();
        n.pause.cancel();
    }

    /// Starts a run in the background. `mined` is what the search found, when there was one.
    fn begin(self: &Arc<Self>, idle: bool, mined: Option<Mined>) -> Result<()> {
        if self.settings().reviewer == Reviewer::Off { bail!("Choose first which model reviews her past replies. You find that under Settings."); }
        let stop = CancelToken::new();
        {
            let mut n = self.now.lock().unwrap();
            if n.phase != Phase::Resting { return Ok(()); }
            *n = Now {
                phase: Phase::Waiting, idle, line: "Waiting for current talk to settle...".into(), started: unix_now(), staged: 0, spent: Arc::default(),
                stop: stop.clone(), pause: CancelToken::new(),
            };
        }
        tokio::spawn(self.clone().work(idle, mined, stop));
        Ok(())
    }

    /// Nobody speaks and nothing is said, for `settle`. Manual runs via a cloud service only
    /// wait a short pause so mic blips do not deadlock Learn now.
    fn is_quiet_for(&self, idle: bool) -> bool {
        let settle = if !idle && self.settings().reviewer == Reviewer::Service {
            self.pace.settle.min(Duration::from_secs(2))
        } else {
            self.pace.settle
        };
        !(self.around.busy)() && self.quiet.lock().unwrap().sound.elapsed() >= settle
    }

    /// Whether a run of her own may go on right now.
    fn may_idle(&self) -> bool { self.is_quiet_for(true) && !(self.around.in_call)() && !(self.around.someone_young)() }

    /// One run from start to end. Talk interrupts it: a run of the owner then waits and goes on, a
    /// run of her own ends.
    async fn work(self: Arc<Self>, idle: bool, mut mined: Option<Mined>, stop: CancelToken) {
        let started = self.now.lock().unwrap().started;
        let spent = self.now.lock().unwrap().spent.clone();
        let mut last = LastRun { started, idle, ..Default::default() };
        if idle { self.book.lock().unwrap().idle_runs.push((started, 0)); }
        self.save(&last);
        let quiet = || if idle { self.may_idle() } else { self.is_quiet_for(false) };
        let (how, error) = loop {
            while !quiet() && !stop.is_cancelled() {
                if idle { break; }
                {
                    let mut n = self.now.lock().unwrap();
                    n.phase = Phase::Waiting;
                    n.line = "Waiting for current talk to settle...".into();
                }
                tokio::select! { _ = tokio::time::sleep(TICK) => {} _ = stop.cancelled() => {} }
            }
            if stop.is_cancelled() { break (End::Stopped, String::new()); }
            let pause = CancelToken::new();
            {
                let mut n = self.now.lock().unwrap();
                n.pause = pause.clone();
                n.phase = Phase::Running;
                n.line = "Looking for replies that went wrong".into();
            }
            // Someone may have spoken, or clicked Stop, before `pause` was in place.
            if !quiet() || stop.is_cancelled() { pause.cancel(); }
            let result = {
                let pass = self.pass(idle, LIMIT.saturating_sub(last.looked_at), mined.take(), &spent, &pause);
                tokio::pin!(pass);
                let late = async { pause.cancelled().await; tokio::time::sleep(LAST_WORD).await };
                tokio::pin!(late);
                loop {
                    tokio::select! {
                        r = &mut pass => break Some(r),
                        _ = &mut late => break None,
                        _ = tokio::time::sleep(SAVE_EVERY) => { last.spent = *spent.lock().unwrap(); self.save(&last); }
                    }
                }
            };
            last.staged = self.now.lock().unwrap().staged;
            let Passed { report, newest, moves, moves_upto, emotes, emotes_upto } = match result {
                Some(Ok(r)) => r,
                Some(Err(e)) if !pause.is_cancelled() => break (End::Failed, format!("{e:#}")),
                _ => Passed { report: Report { cancelled: true, ..Default::default() }, ..Default::default() },
            };
            last.looked_at += report.outcomes.len();
            last.staged += report.staged().count();
            last.notes.extend(report.outcomes.iter().map(|o| o.note.clone()));
            if let Some(m) = moves {
                last.moves += m.looked_at;
                last.staged += m.staged.is_some() as usize;
                last.notes.push(m.note);
            }
            if let Some(m) = emotes {
                last.staged += m.staged.is_some() as usize;
                last.notes.push(m.note);
            }
            if emotes_upto > 0.0 {
                let mut b = self.book.lock().unwrap();
                b.emotes_upto = b.emotes_upto.max(emotes_upto);
            }
            if moves_upto > 0 {
                let mut b = self.book.lock().unwrap();
                b.moves_upto = b.moves_upto.max(moves_upto);
            }
            self.now.lock().unwrap().staged = last.staged;
            if stop.is_cancelled() { break (End::Stopped, String::new()); }
            if let Some(o) = report.outcomes.last().filter(|_| !report.cancelled && !report.out_of_tokens && report.outcomes.iter().all(|o| o.failed)) {
                break (End::Failed, o.note.clone());
            }
            // Asked to stop just as it finished: it is finished.
            if report.cancelled {
                if idle { break (End::Talk, String::new()); }
                if last.looked_at < LIMIT || self.new_moves().is_some() || self.new_emotes().is_some() { continue; }
            }
            let mut b = self.book.lock().unwrap();
            b.upto = b.upto.max(newest);
            break (if report.out_of_tokens { End::Limit } else { End::Done }, String::new());
        };
        (last.how, last.error, last.ended, last.spent) = (how, error, unix_now(), *spent.lock().unwrap());
        self.save(&last);
        let mut n = self.now.lock().unwrap();
        n.phase = Phase::Resting;
        n.line.clear();
    }

    /// One go at it: first what she said, then how she moved.
    async fn pass(&self, idle: bool, limit: usize, mined: Option<Mined>, spent: &Arc<Mutex<Spent>>, pause: &CancelToken) -> Result<Passed> {
        let mined = match mined { Some(m) => m, None => self.mine().await? };
        let newest = mined.entries.iter().map(|e| e.wall).fold(0.0, f64::max);
        let mut cfg = self.live_config();
        cfg.evolve = self.settings().apply(&cfg);
        let evolver = (self.make)(cfg).await?;
        let left = self.cfg.evolve.idle_daily_tokens.saturating_sub(used_today(&self.book.lock().unwrap())).max(1);
        let opts = run::Options { limit, max_tokens: if idle { left } else { 0 }, spent: spent.clone(), again: false, about_moves: self.about_moves() };
        let tell = |line: &str| self.now.lock().unwrap().line = line.into();
        let report = if limit > 0 { evolver.run(mined, &opts, pause, &tell).await? } else { Report::default() };
        let mut done = Passed { report, newest, ..Default::default() };
        if let Some(findings) = self.new_emotes().filter(|_| !done.report.cancelled && !done.report.out_of_tokens) {
            match evolver.improve_emotes(&findings, &opts, pause, &tell).await {
                Ok(m) => (done.emotes, done.emotes_upto) = (Some(m), findings.iter().map(|f| f.newest).fold(0.0, f64::max)),
                Err(_) if pause.is_cancelled() => done.report.cancelled = true,
                Err(e) => {
                    let tokens = spent.lock().unwrap().tokens();
                    done.report.out_of_tokens = opts.max_tokens > 0 && tokens >= opts.max_tokens;
                    done.emotes = Some(motion::Outcome { note: format!("Emotes: it did not work: {e:#}"), failed: true, ..Default::default() });
                }
            }
        }
        let Some((judged, stage)) = self.new_moves().filter(|_| !done.report.cancelled && !done.report.out_of_tokens) else { return Ok(done) };
        if !stage {
            // Without a stage nothing can be animated, so they wait for the next run.
            if !idle { done.moves = Some(motion::Outcome { note: "Moves: there are moves you liked or did not like, but she can only try out others while her stage is open. Open it, then let her learn again.".into(), ..Default::default() }); }
            return Ok(done);
        }
        match evolver.improve_motion(&judged, &opts, pause, &tell).await {
            Ok(m) => (done.moves, done.moves_upto) = (Some(m), judged.iter().map(|j| j.newest()).max().unwrap_or(0)),
            Err(_) if pause.is_cancelled() => done.report.cancelled = true,
            Err(e) => {
                let tokens = spent.lock().unwrap().tokens();
                done.report.out_of_tokens = opts.max_tokens > 0 && tokens >= opts.max_tokens;
                done.moves = Some(motion::Outcome { note: format!("Moves: it did not work: {e:#}"), failed: true, ..Default::default() });
            }
        }
        Ok(done)
    }

    /// Opinions on her moves that no run knew of, with all older ones, and whether a stage is open.
    fn new_moves(&self) -> Option<(Vec<crate::moves::Judged>, bool)> {
        let (judged, stage) = (self.moves)();
        motion::has_new(&judged, self.book.lock().unwrap().moves_upto).then_some((judged, stage))
    }

    /// What the owner said about her gestures and faces, when some of it is new.
    fn new_emotes(&self) -> Option<Vec<crate::emotes::Finding>> {
        let all: Vec<_> = self.emotes.get()?.findings().into_iter().filter(|f| f.cue().is_some()).collect();
        let upto = self.book.lock().unwrap().emotes_upto;
        all.iter().any(|f| f.newest > upto).then_some(all)
    }

    /// What the owner said of kinds of moves rather than of one gesture or face.
    fn about_moves(&self) -> Vec<String> {
        self.emotes.get().map_or(vec![], |e| e.findings().iter().filter(|f| f.cue().is_none()).take(4).map(|f| f.sentence()).collect())
    }

    /// Reads the session logs. That can take a while, so it is done on the side.
    async fn mine(&self) -> Result<Mined> {
        let (runs, mood, voice_match) = (self.runs.clone(), self.cfg.mood.clone(), self.cfg.identity.match_threshold);
        let on = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || on.block_on(friction::mine(&runs, None, &friction::Options { min_strength: 0.0, mood, voice_match }))).await?
    }

    /// Writes down how the run stands.
    fn save(&self, last: &LastRun) {
        let mut b = self.book.lock().unwrap();
        if last.idle {
            if last.ended > 0.0 && matches!(last.how, End::Talk | End::CutOff | End::Failed) && last.spent.tokens() == 0 {
                if let Some(pos) = b.idle_runs.iter().rposition(|r| r.0 == last.started) {
                    b.idle_runs.remove(pos);
                }
            } else if let Some(r) = b.idle_runs.last_mut() {
                r.1 = last.spent.tokens();
            }
        }
        b.idle_runs.retain(|r| unix_now() - r.0 < DAY.max(self.pace.every));
        b.last = Some(last.clone());
        let dir = Path::new(&self.cfg.evolve.dir);
        let written = std::fs::create_dir_all(dir).map_err(Into::into).and_then(|_| write_whole(&dir.join(FILE), &serde_json::to_string(&*b)?, 0o600));
        if let Err(e) = written { eprintln!("Could not note down the learning run: {e:#}"); }
    }

    /// Follows what happens around her, for as long as the session lasts.
    pub async fn watch(self: Arc<Self>, mut events: Receiver<Event>) {
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let (sound, talk, abort_idle, is_voice_start) = tokio::select! {
                _ = tick.tick() => { let busy = (self.around.busy)(); (busy, false, busy, false) },
                e = events.recv() => match e {
                    Ok(e) => match e.kind.as_str() {
                        // Raw mic onset resets quiet for manual checks, but only real speech aborts an idle run.
                        VOICE_START => (true, false, false, true),
                        VOICE_DISCARD => {
                            let mut q = self.quiet.lock().unwrap();
                            q.sound = q.before_voice;
                            continue;
                        }
                        PARTIAL_TEXT | SPEECH_START => (true, false, true, false),
                        FINAL_TEXT | TYPED_TEXT | USER_TURN | CHAT_MESSAGE => (true, true, true, false),
                        _ => continue,
                    },
                    Err(RecvError::Lagged(_)) => (true, false, true, false),
                    Err(RecvError::Closed) => return self.stop(),
                }
            };
            {
                let at = Instant::now();
                let mut q = self.quiet.lock().unwrap();
                if sound {
                    q.before_voice = if is_voice_start { q.sound } else { at };
                    q.sound = at;
                }
                if talk { q.talk = Some(at); q.searched = false; }
            }
            {
                let n = self.now.lock().unwrap();
                if n.phase != Phase::Resting {
                    let should_pause = if n.idle {
                        abort_idle || (self.around.in_call)() || (self.around.someone_young)()
                    } else {
                        sound
                    };
                    if should_pause { n.pause.cancel(); }
                }
            }
            if !sound && self.is_due() { self.clone().look(); }
        }
    }

    /// Whether it is time to look for new friction. It costs no tokens to be asked.
    fn is_due(&self) -> bool {
        if !self.settings().idle || self.now.lock().unwrap().phase != Phase::Resting { return false; }
        {
            let q = self.quiet.lock().unwrap();
            let long_enough = q.talk.map_or(q.began.elapsed() >= self.pace.after_session, |t| t.elapsed() >= self.pace.idle_after);
            if q.searched || !long_enough { return false; }
        }
        let b = self.book.lock().unwrap();
        let most = self.cfg.evolve.idle_daily_tokens;
        // Ignore 0-token idle runs so aborted attempts do not lock out auto-learning for idle_every_h.
        b.idle_runs.iter().filter(|r| r.1 > 0).all(|r| unix_now() - r.0 >= self.pace.every) && most > 0 && used_today(&b) < most - most / 5 && { drop(b); self.may_idle() }
    }

    /// Searches the logs for something to learn from and starts a run when there is any. Once after
    /// each talk.
    fn look(self: Arc<Self>) {
        self.quiet.lock().unwrap().searched = true;
        tokio::spawn(async move {
            let found = self.mine().await;
            let upto = self.book.lock().unwrap().upto;
            match found {
                Ok(m) if (run::has_new_friction(&m, &self.store().seen(), upto) || self.new_moves().is_some_and(|(_, stage)| stage) || self.new_emotes().is_some()) && self.may_idle() && self.settings().idle => {
                    if let Err(e) = self.begin(true, Some(m)) { eprintln!("Could not start to learn: {e:#}"); }
                }
                // Someone came back in the meantime: look again after the talk.
                Ok(_) => if !self.may_idle() { self.quiet.lock().unwrap().searched = false; },
                Err(e) => eprintln!("Could not look for replies that went wrong: {e:#}"),
            }
        });
    }
}

/// Tokens of her own runs in the last 24 hours.
fn used_today(b: &Book) -> u64 { b.idle_runs.iter().filter(|r| unix_now() - r.0 < DAY).map(|r| r.1).sum() }

#[cfg(test)]
mod tests;
