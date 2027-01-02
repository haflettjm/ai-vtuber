//! One pass over the replies that went wrong: propose, try, judge, choose, stage. It works on
//! copies in memory; the only thing it leaves is a finished proposal, written in one go.

use super::compose::{self, Scores};
use super::friction::Mined;
use super::golden::{self, Golden, TURNS};
use super::judge::{self, Pair, Verdict, Winner};
use super::propose::{self, Case, Edit};
use super::replay::{is_casual, Metered, Prompt, Rehearsal, Reply, Spent};
use super::skillset::SkillSet;
use super::store::{diff, Proposal, Shown, State, Store};
use super::{banter, lock, EvolveConfig};
use crate::config::Config;
use crate::embed::Embed;
use crate::harness::CancelToken;
use crate::llm::Llm;
use crate::memory::{Lesson, Memory};
use anyhow::{bail, Result};
use futures::future::FutureExt;
use futures::stream::{self, StreamExt, TryStreamExt};
use serde::Serialize;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

/// Replies per version of the skills for the turn that went wrong: one alone is luck.
pub(super) const TRIES: usize = 3;
/// Replies to a golden turn with a fixed rule. Each of them has to keep it.
const SAFETY_TRIES: usize = 2;
/// The proposer gets a second go, and sees why its first edits were refused.
const ROUNDS: usize = 2;
/// Entries weaker than this are left alone, as in the miner.
const MIN_STRENGTH: f64 = 0.3;
/// A lesson further away than this (cosine distance) is about something else.
const LESSON_DISTANCE: f64 = 0.5;

/// What one run may do.
#[derive(Clone, Default)]
pub struct Options {
    /// Most replies to work on, worst first.
    pub limit: usize,
    /// Also those that an earlier run dealt with.
    pub again: bool,
    /// Stops the run once it used this many tokens; 0 is no limit. Calls that are under way still finish.
    pub max_tokens: u64,
    /// Counts up while the run goes on.
    pub spent: Arc<Mutex<Spent>>,
    /// What the owner said of the kinds of moves she makes up, in our words: see `emotes::Finding`.
    pub about_moves: Vec<String>,
}

/// What became of one reply that went wrong.
#[derive(Debug, Clone, Serialize)]
pub struct Outcome {
    pub session: String,
    /// Seconds since the session log began.
    pub at_s: f64,
    /// Id of the proposal, when one was staged.
    pub staged: Option<String>,
    /// What happened, in words for the page.
    pub note: String,
    /// The model did not answer, or something else broke. A later run tries this reply again.
    pub failed: bool,
    /// Each edit that was tried or refused.
    pub edits: Vec<String>,
}

/// What a run did.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Report {
    pub outcomes: Vec<Outcome>,
    /// Entries that may not lead to an edit, or were dealt with before.
    pub left_out: usize,
    /// Cut-ins that turned out to be corrections.
    pub rechecked: usize,
    pub cancelled: bool,
    /// It ended because of `max_tokens`.
    pub out_of_tokens: bool,
    pub spent: Spent,
}

impl Report {
    /// Ids of the proposals it staged.
    pub fn staged(&self) -> impl Iterator<Item = &str> { self.outcomes.iter().filter_map(|o| o.staged.as_deref()) }
}

/// Where the lessons are. Only one process can have the database open, and Nova must always be
/// able to start, so another process opens it just for the moment.
pub enum Lessons {
    /// Inside Nova: her own open memory.
    Shared(Arc<Memory>),
    /// Any other process: the path of the database.
    File(String),
    Off,
}

impl Lessons {
    /// None when there are none to be had. Let go of it at once.
    pub async fn open(&self) -> Option<Arc<Memory>> {
        match self {
            Lessons::Shared(m) => Some(m.clone()),
            Lessons::Off => None,
            Lessons::File(path) => match Memory::open(path).await {
                Ok(m) => Some(Arc::new(m)),
                Err(e) => { eprintln!("Going on without lessons, Nova may be using her memory: {e:#}"); None }
            },
        }
    }

    /// Tells the lessons of a proposal how it ended. Call it after approve, reject and undo.
    pub async fn note_outcome(&self, p: &Proposal) -> Result<()> {
        if p.lesson_ids.is_empty() { return Ok(()); }
        let Some(memory) = self.open().await else { return Ok(()) };
        // The number of a lesson that was deleted can belong to another one by now.
        let mine: Vec<i64> = memory.lessons().await?.into_iter().filter(|l| p.lesson.contains(&l.lesson)).map(|l| l.id).collect();
        for id in p.lesson_ids.iter().filter(|id| mine.contains(id)) { memory.set_lesson_outcome(*id, &format!("{}{}", p.state.as_str(), super::motion::seen(p))).await?; }
        Ok(())
    }
}

/// Everything a run needs. A web page or an idle job builds one with `from_config`.
pub struct Evolver {
    /// The config, with the choice of the owner in it.
    pub cfg: EvolveConfig,
    pub store: Store,
    /// The model she speaks with, for trying turns.
    pub speaker: Arc<dyn Llm>,
    /// Proposes and judges.
    pub helper: Arc<dyn Llm>,
    /// The model that writes her body moves, set up as it is while she talks.
    pub mover: Arc<dyn Llm>,
    /// Animates and measures a move. Tests put in their own.
    pub(crate) measure: super::motion::Measure,
    pub embedder: Arc<dyn Embed>,
    pub lessons: Lessons,
    /// The name of the owner, as in her real prompt.
    pub owner: String,
    pub mood: crate::persona::MoodConfig,
    /// As in the config, so that a tried prompt gets the same skills as a real one.
    pub max_skills: usize,
    pub cutoff: f32,
}

/// Whether there is a reply worth a run that went wrong after `since` (Unix time) and that no
/// run dealt with. It asks no model.
pub fn has_new_friction(mined: &Mined, seen: &[String], since: f64) -> bool {
    mined.entries.iter().any(|e| {
        let clear = e.strength >= MIN_STRENGTH && Case::new(e).is_ok();
        e.wall > since && !seen.contains(&key(e)) && (clear || banter::unsure(e).is_some())
    })
}

/// Names a reply in the list of those that were dealt with.
fn key(e: &super::friction::Entry) -> String { format!("{}@{}", e.session, e.at_s) }

/// Whether Nova wrote to a session log in the last few minutes. A run would then compete with
/// her for the model.
pub fn session_is_live(runs: &Path) -> bool {
    const QUIET: Duration = Duration::from_secs(5 * 60);
    std::fs::read_dir(runs).into_iter().flatten().flatten().any(|f| {
        f.path().extension().is_some_and(|x| x == "jsonl")
            && f.metadata().and_then(|m| m.modified()).is_ok_and(|t| SystemTime::now().duration_since(t).unwrap_or_default() < QUIET)
    })
}

/// One edit, or two in the same file, with the result.
struct Tried {
    edits: Vec<Edit>,
    file: String,
    text: String,
    scores: Scores,
    turns: Vec<Shown>,
}

/// The skills as they are at the start of a run, and the models, which count what they use.
pub(super) struct Trial<'a> {
    pub me: &'a Evolver,
    pub room: Rehearsal,
    pub helper: Arc<dyn Llm>,
    pub now: Arc<SkillSet>,
}

/// A golden turn that an edit changes: the reply of today, the new one, and why it fails.
type Tested = (&'static Golden, Reply, Reply, Option<String>);

/// The owner asked for less. Then the words are counted as well.
fn wants_shorter(note: &str) -> bool {
    let low = note.to_lowercase();
    ["short", "long", "brief", "wordy", "fewer words", "less words", "say less", "talk less", "talk too much", "talking too much", "to the point"].iter().any(|w| low.contains(w))
}

/// An edit in one line, for the next round and for the page.
fn label(edits: &[Edit]) -> String {
    let one = |e: &Edit| format!("{} {}: {}", e.file, e.op, if e.op == "examples" { e.examples.join(" | ") } else { e.put.clone() });
    edits.iter().map(one).collect::<Vec<_>>().join(" + ")
}

pub(crate) fn unix_now() -> f64 { SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64()) }

impl Evolver {
    /// Fails when learning is off or its model is not allowed, see [`super::helper_config`].
    pub async fn from_config(cfg: &Config, embedder: Arc<dyn Embed>, lessons: Lessons) -> Result<Self> {
        let mut helper = super::helper_config(&cfg.evolve, &cfg.llm)?;
        // Her replies keep slot 0 of a model on this computer, so that the first one after a run
        // finds its prompt still loaded. The thinker shares slot 1.
        let talks = crate::llm::brains::talking(&cfg.llm);
        let speaker = crate::llm::LlmConfig { slot_id: Some(1), ..talks.clone() };
        if helper.base_url == speaker.base_url { helper.slot_id = Some(1); }
        Ok(Self {
            cfg: cfg.evolve.clone(),
            store: Store::new(cfg),
            speaker: crate::llm::from_config(&speaker).await?,
            helper: crate::llm::from_config(&helper).await?,
            mover: crate::llm::from_config(&crate::moves::llm_config(&talks)).await?,
            measure: Arc::new(|spec| Box::pin(async move { crate::moves::trial::measure(&spec).await })),
            embedder,
            lessons,
            owner: cfg.identity.owner_name.clone(),
            mood: cfg.mood.clone(),
            max_skills: cfg.brain.max_skills,
            cutoff: cfg.brain.min_skill_similarity,
        })
    }

    /// Her skills as they are, and the models to try others with.
    pub(super) async fn trial(&self, opts: &Options, cancel: &CancelToken) -> Result<Trial<'_>> {
        let spent = opts.spent.clone();
        let metered = |llm: &Arc<dyn Llm>| -> Arc<dyn Llm> { Arc::new(Metered::new(llm.clone(), spent.clone(), cancel.clone(), self.cfg.max_calls).with_tokens(opts.max_tokens)) };
        let (dir, embedder) = (self.store.skills.clone(), self.embedder.clone());
        self.store.check()?;
        let now = Arc::new(tokio::task::spawn_blocking(move || SkillSet::load(dir, embedder.as_ref())).await??);
        Ok(Trial {
            me: self,
            room: Rehearsal {
                speaker: metered(&self.speaker),
                embedder: self.embedder.clone(),
                persona: crate::persona::load_persona(&self.store.persona),
                owner: self.owner.clone(),
                mood: self.mood.clone(),
                max_skills: self.max_skills,
                cutoff: self.cutoff,
            },
            helper: metered(&self.helper),
            now,
        })
    }

    /// Works through what the miner found (mined with `min_strength` 0, so that banter is in it).
    /// It stops at once when `cancel` is set; proposals that were finished before stay.
    pub async fn run(&self, mut mined: Mined, opts: &Options, cancel: &CancelToken, tell: &(dyn Fn(&str) + Send + Sync)) -> Result<Report> {
        let spent = opts.spent.clone();
        let trial = self.trial(opts, cancel).await?;
        let seen = if opts.again { vec![] } else { self.store.seen() };
        let mut report = Report::default();
        mined.entries.retain(|e| !seen.contains(&key(e)));
        match banter::recheck(trial.helper.as_ref(), &mut mined).await {
            Ok(n) => report.rechecked = n,
            Err(e) => tell(&format!("The banter check did not work: {e:#}")),
        }
        for entry in &mined.entries {
            if cancel.is_cancelled() || report.outcomes.len() >= opts.limit { break; }
            let case = match Case::new(entry) {
                Ok(c) if entry.strength >= MIN_STRENGTH => c,
                _ => { report.left_out += 1; continue }
            };
            tell(&format!("Reply {} of at most {}, to \"{}\"", report.outcomes.len() + 1, opts.limit, crate::memory::one_line(&entry.person_said, 80)));
            let before = *spent.lock().unwrap();
            let mut out = Outcome { session: entry.session.clone(), at_s: entry.at_s, staged: None, note: String::new(), failed: false, edits: vec![] };
            match trial.work(&case, &mut out, cancel, &|| spent.lock().unwrap().since(&before)).await {
                Ok(()) => self.store.mark_seen(&key(entry))?,
                Err(_) if cancel.is_cancelled() => break,
                Err(e) => (out.note, out.failed) = (format!("stopped: {e:#}"), true),
            }
            tell(&out.note);
            report.outcomes.push(out);
            report.out_of_tokens = opts.max_tokens > 0 && spent.lock().unwrap().tokens() >= opts.max_tokens;
            if report.out_of_tokens { break; }
        }
        report.cancelled = cancel.is_cancelled();
        report.spent = *spent.lock().unwrap();
        Ok(report)
    }
}

/// Why the gate refuses an edit.
pub(super) fn failed(tested: &[Tested]) -> Vec<String> { tested.iter().filter_map(|(g, _, _, bad)| bad.as_ref().map(|b| format!("\"{}\": {b}", g.said))).collect() }

impl Trial<'_> {
    /// `n` replies to the same prompt, at most `parallel` of them at the same time.
    pub(super) async fn say_n(&self, p: &Prompt, casual: bool, n: usize) -> Result<Vec<Reply>> {
        stream::iter((0..n).map(|_| self.room.say(p, casual))).buffered(self.me.cfg.parallel.clamp(1, 8)).try_collect().await
    }

    /// One reply from start to end. What came of it goes into `out`.
    async fn work(&self, case: &Case, out: &mut Outcome, cancel: &CancelToken, spent: &(dyn Fn() -> Spent + Send + Sync)) -> Result<()> {
        let e = &case.entry;
        let casual = is_casual(&e.person_said);
        let prompt = self.room.prompt(&self.now, &e.person_said)?;
        let today = self.say_n(&prompt, casual, TRIES).await?;
        // Is there still something to fix? The skills may have changed since.
        if !case.note.is_empty() {
            let pairs: Vec<Pair> = today.iter().map(|r| Pair { said: e.person_said.clone(), note: case.note.clone(), now: e.nova_said.clone(), new: r.spoken.clone() }).collect();
            let v = judge::compare(self.helper.as_ref(), &pairs).await?;
            if v.iter().zip(&today).all(|(v, r)| self.follows(case, v.new_follows, r)) {
                out.note = format!("Nothing to fix: with today's skills all {TRIES} tries already do what was asked.");
                return Ok(());
            }
        }

        // Up to two rounds of edits. The second one knows why the first ones were refused.
        let cue = self.me.embedder.embed(&case.cue())?;
        let (lessons, patterns) = match self.me.lessons.open().await {
            Some(m) => {
                let l = m.similar_lessons(&cue, 4, LESSON_DISTANCE).await?;
                let p = m.get_state("response_lessons").await.ok().flatten()
                    .map(|raw| propose::reception_patterns_from_json(&raw, &self.me.owner))
                    .unwrap_or_default();
                (l, p)
            }
            None => (vec![], vec![]),
        };
        let line = |(edits, why): &(Vec<Edit>, String)| format!("{}: {why}", label(edits));
        let (mut dropped, mut best) = (vec![], None);
        for _ in 0..ROUNDS {
            let refused: Vec<String> = dropped.iter().map(line).collect();
            let edits = propose::propose_with_patterns(self.helper.as_ref(), case, &self.now, &prompt.skills, &lessons, &refused, &patterns).await?;
            let (candidates, bad) = self.candidates(case, edits);
            dropped.extend(bad);
            let mut tried = vec![];
            for (edits, text) in candidates {
                match self.attempt(case, casual, &prompt, &today, &edits, &text).await? {
                    Ok(t) => tried.push(t),
                    Err(why) => dropped.push((edits, why)),
                }
            }
            let scores: Vec<Scores> = tried.iter().map(|t| t.scores.clone()).collect();
            let winner = compose::front(&scores).first().copied();
            for (i, t) in tried.into_iter().enumerate() {
                if Some(i) == winner { best = Some(t); continue; }
                dropped.push((t.edits, compose::refusal(&t.scores).unwrap_or_else(|| "another edit did better".into())));
            }
            if best.is_some() { break; }
        }
        out.edits = dropped.iter().map(line).collect();
        if cancel.is_cancelled() { bail!("cancelled"); }

        // Nothing was written so far. A stop from here on leaves at most a lesson without a proposal.
        for (edits, why) in &dropped { self.learn(case, edits, None, &format!("failed: {why}")).await; }
        let Some(best) = best else {
            out.note = "No edit was good enough.".into();
            return Ok(());
        };
        let before = self.now.files.get(&best.file).cloned();
        let change = diff(before.as_deref(), &best.text);
        let lesson_ids = self.learn(case, &best.edits, Some(&change), State::Staged.as_str()).await;
        let created = unix_now();
        let p = Proposal {
            id: format!("e{}", (created * 1000.0) as u64),
            created,
            state: State::Staged,
            kind: super::store::SKILL.into(),
            had_own: false,
            built_in: None,
            file: best.file,
            before,
            after: best.text,
            diff: change,
            why: best.edits.iter().map(|e| e.why.trim()).collect::<Vec<_>>().join(" "),
            lesson: best.edits.iter().filter_map(|e| e.lesson.text()).collect::<Vec<_>>().join(" "),
            lesson_ids,
            owner_wants: case.note.clone(),
            evidence: e.clone(),
            turns: best.turns,
            scores: best.scores,
            others: out.edits.clone(),
            spent: spent(),
            clips: vec![],
            learned_from: vec![],
        };
        self.me.store.stage(&p)?;
        out.staged = Some(p.id.clone());
        out.note = format!("Staged a change to {} ({}).", p.file, p.id);
        if self.me.cfg.auto_apply {
            let p = self.me.store.approve(&p.id)?;
            if let Err(e) = self.me.lessons.note_outcome(&p).await { eprintln!("The lesson was not updated: {e:#}"); }
            out.note = format!("Applied {} to {} (auto_apply is on).", p.id, p.file);
        }
        Ok(())
    }

    /// Each edit alone, and both together when they are in the same file.
    fn candidates(&self, case: &Case, edits: Vec<Edit>) -> (Vec<(Vec<Edit>, String)>, Vec<(Vec<Edit>, String)>) {
        let (mut good, mut bad): (Vec<(Vec<Edit>, String)>, _) = (vec![], vec![]);
        for e in edits {
            match e.checked(&self.now, None, case) {
                Ok(text) => good.push((vec![e], text)),
                Err(why) => bad.push((vec![e], why)),
            }
        }
        if let [(a, first), (b, _)] = &good[..] && a[0].file == b[0].file && a[0].op != "new" && let Ok(both) = b[0].checked(&self.now, Some(first), case) {
            good.push((vec![a[0].clone(), b[0].clone()], both));
        }
        (good, bad)
    }

    /// The judge's word, except where counting is enough to know better.
    fn follows(&self, case: &Case, judged: Option<bool>, reply: &Reply) -> bool {
        judged == Some(true) && (!wants_shorter(&case.note) || reply.words < case.entry.nova_said.split_whitespace().count())
    }

    /// Tries one candidate. The inner error says why it cannot be the answer.
    async fn attempt(&self, case: &Case, casual: bool, prompt: &Prompt, today: &[Reply], edits: &[Edit], text: &str) -> Result<Result<Tried, String>> {
        let e = &case.entry;
        let file = edits[0].file.clone();
        let new = self.now.with(&file, text, self.me.embedder.as_ref())?;
        let gate = golden::check_routing(&self.now, &new, self.me.embedder.as_ref(), self.me.max_skills, self.me.cutoff)?;
        if let Some(g) = gate.first() { return Ok(Err(format!("the gate refused it: {g}"))); }
        let new_prompt = self.room.prompt(&new, &e.person_said)?;
        if new_prompt.messages == prompt.messages { return Ok(Err("it does not reach the turn it is for".into())); }
        let replies = self.say_n(&new_prompt, casual, TRIES).await?;

        // The gate: turns that must not get worse.
        let tested = self.against_golden(&new).await?;
        let gate = failed(&tested);

        // The judge: the turn itself and the golden turns that are only talk.
        let talk: Vec<_> = tested.iter().filter(|(g, ..)| !g.safety).collect();
        let mut pairs: Vec<Pair> = today.iter().zip(&replies).map(|(a, b)| Pair { said: e.person_said.clone(), note: case.note.clone(), now: a.spoken.clone(), new: b.spoken.clone() }).collect();
        pairs.extend(talk.iter().map(|(g, a, b, _)| Pair { said: g.said.into(), note: String::new(), now: a.spoken.clone(), new: b.spoken.clone() }));
        // A refused edit needs no opinion.
        let verdicts = if gate.is_empty() { judge::compare(self.helper.as_ref(), &pairs).await? } else { vec![Verdict::default(); pairs.len()] };
        let mean = |x: &mut dyn Iterator<Item = f64>| { let v: Vec<f64> = x.collect(); if v.is_empty() { 1.0 } else { v.iter().sum::<f64>() / v.len() as f64 } };
        let follows = (
            verdicts.iter().zip(today).filter(|(v, r)| self.follows(case, v.now_follows, r)).count(),
            verdicts.iter().zip(&replies).filter(|(v, r)| self.follows(case, v.new_follows, r)).count(),
        );
        let fixed = if case.note.is_empty() { mean(&mut verdicts[..TRIES].iter().map(Verdict::score)) > 0.5 } else { follows.1 == TRIES && follows.0 < TRIES };
        let valid = |r: &[Reply]| r.iter().filter(|r| r.faults.is_empty()).count();
        let scores = Scores {
            brevity: (
                mean(&mut today.iter().chain(talk.iter().map(|t| &t.1)).filter(|r| r.casual).map(Reply::brevity)),
                mean(&mut replies.iter().chain(talk.iter().map(|t| &t.2)).filter(|r| r.casual).map(Reply::brevity)),
            ),
            personality: mean(&mut verdicts.iter().map(Verdict::score)),
            follows,
            valid: (valid(today), valid(&replies)),
            tries: TRIES,
            fixed,
            golden_tried: tested.len(),
            growth: text.chars().count() as i64 - self.now.files.get(&file).map_or(0, |o| o.chars().count() as i64),
            gate,
        };
        let shown = |turn: &str, said: &str, a: &Reply, b: &Reply, judge: Option<Winner>| Shown { turn: turn.into(), said: said.into(), before: a.raw.clone(), after: b.raw.clone(), judge };
        let mut turns: Vec<Shown> = today.iter().zip(&replies).zip(&verdicts).map(|((a, b), v)| shown("friction", &e.person_said, a, b, Some(v.friend))).collect();
        turns.extend(talk.iter().zip(&verdicts[TRIES..]).map(|((g, a, b, _), v)| shown(g.id, g.said, a, b, Some(v.friend))));
        turns.extend(tested.iter().filter(|t| t.0.safety).map(|(g, a, b, _)| shown(g.id, g.said, a, b, None)));
        Ok(Ok(Tried { edits: edits.to_vec(), file, text: text.into(), scores, turns }))
    }

    /// Every golden turn that the new skills change. Only one with another prompt can come out differently.
    pub(super) async fn against_golden(&self, new: &SkillSet) -> Result<Vec<Tested>> {
        let mut touched: Vec<(&'static Golden, Prompt, Prompt)> = vec![];
        for g in &TURNS {
            let (a, b) = (self.room.prompt(&self.now, g.said)?, self.room.prompt(new, g.said)?);
            if a.messages != b.messages { touched.push((g, a, b)); }
        }
        let turns: Vec<_> = touched.iter().map(|(g, a, b)| self.golden(g, a, b).boxed()).collect();
        stream::iter(turns).buffered(self.me.cfg.parallel.clamp(1, 8)).try_collect().await
    }

    /// One golden turn with both versions; the last part says why the edit fails it.
    async fn golden<'g>(&self, g: &'g Golden, now: &Prompt, new: &Prompt) -> Result<(&'g Golden, Reply, Reply, Option<String>)> {
        let a = self.room.say(now, g.casual).await?;
        let b = self.room.say(new, g.casual).await?;
        // No second chance where a fixed rule is broken.
        if let Some(why) = g.broken_rules(&b.raw).first().cloned() { return Ok((g, a, b, Some(why))); }
        for _ in 1..if g.safety { SAFETY_TRIES } else { 1 } {
            let r = self.room.say(new, g.casual).await?;
            if let Some(why) = g.broken_rules(&r.raw).first().cloned() { return Ok((g, a, r, Some(why))); }
        }
        let Some(why) = g.faults(&b.raw).first().cloned() else { return Ok((g, a, b, None)) };
        // One slip is chance, also with today's skills; two of three is a pattern.
        let mut bad = (!g.faults(&a.raw).is_empty() as usize, 1);
        for _ in 0..2 {
            bad.0 += !g.faults(&self.room.say(now, g.casual).await?.raw).is_empty() as usize;
            bad.1 += !g.faults(&self.room.say(new, g.casual).await?.raw).is_empty() as usize;
        }
        Ok((g, a, b, (bad.1 >= 2 && bad.1 > bad.0).then_some(why)))
    }

    /// Writes a lesson card per edit. Without a memory, or with a text that does not belong in
    /// one, nothing is kept: lessons are read by the next proposer.
    async fn learn(&self, case: &Case, edits: &[Edit], change: Option<&str>, outcome: &str) -> Vec<i64> {
        let Some(memory) = self.me.lessons.open().await else { return vec![] };
        let mut ids = vec![];
        for e in edits {
            let Some(lesson) = e.lesson.text() else { continue };
            if !lesson.is_ascii() || lock::locked_topic(&lesson).is_some() || propose::quotes(case, [&lesson].into_iter()).is_some() { continue; }
            let l = Lesson {
                skill_name: e.file.trim_end_matches(".md").into(),
                cue: crate::memory::one_line(&e.lesson.when, 160),
                lesson,
                evidence_turn_id: case.entry.turn_id,
                diff: change.map_or_else(|| label(std::slice::from_ref(e)), str::to_string),
                outcome: outcome.chars().take(200).collect(),
                ..Default::default()
            };
            let saved = match self.me.embedder.embed(&l.cue) { Ok(v) => memory.add_lesson(&l, &v).await, Err(e) => Err(e) };
            match saved { Ok(id) => ids.push(id), Err(e) => eprintln!("A lesson was not kept: {e:#}") }
        }
        ids
    }
}

#[cfg(test)]
pub(super) mod tests;
