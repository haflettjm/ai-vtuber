//! Turns what the owner said about her emotes into one rule for `01-embodiment.md`, as a proposal.
//! Code writes the rule out of closed word lists, so nobody's wording can end up in it. It is
//! tried out like any other edit, and only the owner can put it in use, whatever the config says.

use super::compose::{self, Scores};
use super::golden;
use super::judge::{self, Pair, Verdict, Winner};
use super::motion::Outcome;
use super::replay::{is_casual, Prompt, Reply};
use super::run::{failed, unix_now, Evolver, Options, Trial, TRIES};
use super::store::{diff, Proposal, Shown, State, SKILL};
use crate::emotes::{Finding, Moment};
use crate::harness::CancelToken;
use anyhow::{bail, Result};

/// The one skill file these rules go into.
const FILE: &str = "01-embodiment.md";
/// Marks the made-up lines in a proposal.
pub(super) const TURN: &str = "emote";
/// At most this many emotes on each side of a rule.
const CUES: usize = 2;

/// What to do in one kind of moment.
struct Rule<'a> { moment: Moment, liked: Vec<&'a Finding>, disliked: Vec<&'a Finding> }

/// One rule for each kind of moment, the one with the newest remark first.
fn rules(findings: &[Finding]) -> Vec<Rule<'_>> {
    let mut out: Vec<Rule> = vec![];
    for f in findings.iter().filter(|f| f.cue().is_some() && f.moment != Moment::Comforting) {
        let at = out.iter().position(|r| r.moment == f.moment).unwrap_or_else(|| { out.push(Rule { moment: f.moment, liked: vec![], disliked: vec![] }); out.len() - 1 });
        let side = if f.likes { &mut out[at].liked } else { &mut out[at].disliked };
        if side.len() < CUES { side.push(f); }
    }
    out
}

/// The cues as she writes them, such as `{gesture:wave}`.
fn cues(of: &[&Finding]) -> Vec<String> { of.iter().filter_map(|f| f.cue()).collect() }

impl Rule<'_> {
    /// The beginning that marks the line of this moment in the file.
    fn start(&self) -> String { format!("- {}: ", self.moment.rule().0) }

    fn line(&self) -> String {
        let (good, bad) = (cues(&self.liked).join(" or "), cues(&self.disliked).join(" or "));
        let parts: Vec<String> = [(good, "is a good fit now and then"), (bad, "falls flat, so leave it out")].into_iter().filter(|(c, _)| !c.is_empty()).map(|(c, w)| format!("{c} {w}")).collect();
        format!("{}{}.", self.start(), parts.join("; "))
    }

    /// The file with this rule in place of the one before about such moments.
    fn put_in(&self, text: &str) -> String {
        let mut lines: Vec<&str> = text.trim_end().lines().filter(|l| !l.starts_with(&self.start())).collect();
        let line = self.line();
        lines.push(&line);
        lines.join("\n") + "\n"
    }

    /// Whether a reply does what the owner likes.
    fn fits(&self, r: &Reply) -> bool {
        let raw = r.raw.to_lowercase();
        let has = |cue: String| raw.contains(&cue) || cue.strip_prefix("{face:").is_some_and(|f| raw.starts_with(&format!("mood: {}", f.trim_end_matches('}'))));
        !cues(&self.disliked).into_iter().any(has) && (self.liked.is_empty() || cues(&self.liked).into_iter().any(has))
    }

    /// What the owner said, for the page.
    fn evidence(&self) -> Vec<String> { self.liked.iter().chain(&self.disliked).map(|f| f.sentence()).collect() }
}

impl Evolver {
    /// One pass over what the owner said about her gestures and faces. It stages one proposal at most.
    pub(crate) async fn improve_emotes(&self, findings: &[Finding], opts: &Options, cancel: &CancelToken, tell: &(dyn Fn(&str) + Send + Sync)) -> Result<Outcome> {
        self.store.check()?;
        let trial = self.trial(opts, cancel).await?;
        let mut out = Outcome { looked_at: findings.len(), ..Default::default() };
        let Some(old) = trial.now.files.get(FILE).cloned() else { out.note = "Emotes: her skill about her body is missing.".into(); return Ok(out) };
        let known = self.store.list();
        for rule in rules(findings) {
            let (line, text) = (rule.line(), rule.put_in(&old));
            // One that the owner turned down, or that waits already, does not come again.
            if old.lines().any(|l| l == line) || known.iter().any(|p| p.diff.lines().any(|l| l == format!("+ {line}"))) { continue; }
            tell(&format!("Trying a rule about her emotes: {}", line.trim_start_matches("- ")));
            let before = *opts.spent.lock().unwrap();
            let (scores, turns) = match golden::check_file(trial.now.files.len(), FILE, Some(&old), &text) { Ok(()) => trial.try_rule(&rule, &text).await?, Err(why) => { out.edits.push(format!("{line} {why}")); continue } };
            if cancel.is_cancelled() { bail!("cancelled"); }
            if let Some(why) = compose::refusal(&scores) { out.edits.push(format!("{line} {why}")); continue; }
            let created = unix_now();
            let p = Proposal {
                id: format!("g{}", (created * 1000.0) as u64), created, state: State::Staged, kind: SKILL.into(), file: FILE.into(), diff: diff(Some(&old), &text), before: Some(old), after: text,
                had_own: false, built_in: None, why: String::new(), lesson: String::new(), lesson_ids: vec![], owner_wants: String::new(), evidence: Default::default(),
                turns, scores, others: out.edits.clone(), spent: opts.spent.lock().unwrap().since(&before), clips: vec![], learned_from: rule.evidence(),
            };
            self.store.stage(&p)?;
            if self.cfg.auto_apply {
                let p = self.store.approve(&p.id)?;
                if let Err(e) = self.lessons.note_outcome(&p).await { eprintln!("The lesson was not updated: {e:#}"); }
                out.note = "Emotes: applied a rule from what you said (you can undo it on /learning).".into();
                out.staged = Some(p.id);
            } else {
                out.note = "Emotes: a rule from what you said about her gestures and faces waits for you.".into();
                out.staged = Some(p.id);
            }
            return Ok(out);
        }
        out.note = if out.edits.is_empty() { "Emotes: nothing new to change.".into() } else { format!("Emotes: no rule was good enough. {}", out.edits.join(" ")) };
        Ok(out)
    }
}

impl Trial<'_> {
    /// Tries the rule on made-up lines first and only then on the golden turns, because those cost
    /// the most calls. It counts as fixed when at least two more replies do what the owner likes.
    async fn try_rule(&self, rule: &Rule<'_>, text: &str) -> Result<(Scores, Vec<Shown>)> {
        let growth = text.chars().count() as i64 - self.now.files.get(FILE).map_or(0, |o| o.chars().count() as i64);
        let said = rule.moment.rule().1;
        let mut s = Scores { tries: said.len() * TRIES, growth, personality: 0.5, ..Default::default() };
        let new = self.now.with(FILE, text, self.me.embedder.as_ref())?;
        s.gate = golden::check_routing(&self.now, &new, self.me.embedder.as_ref(), self.me.max_skills, self.me.cutoff)?;
        if !s.gate.is_empty() { return Ok((s, vec![])); }
        let (mut old_replies, mut new_replies) = (vec![], vec![]);
        for line in said {
            let (a, b): (Prompt, Prompt) = (self.room.prompt(&self.now, line)?, self.room.prompt(&new, line)?);
            old_replies.extend(self.say_n(&a, is_casual(line), TRIES).await?);
            new_replies.extend(self.say_n(&b, is_casual(line), TRIES).await?);
        }
        let count = |all: &[Reply], f: &dyn Fn(&Reply) -> bool| all.iter().filter(|r| f(r)).count();
        s.follows = (count(&old_replies, &|r| rule.fits(r)), count(&new_replies, &|r| rule.fits(r)));
        s.valid = (count(&old_replies, &|r| r.faults.is_empty()), count(&new_replies, &|r| r.faults.is_empty()));
        // One reply more or less is chance.
        s.fixed = s.follows.1 >= s.follows.0 + 2;
        if !s.fixed { return Ok((s, vec![])); }
        let tested = self.against_golden(&new).await?;
        s.gate = failed(&tested);
        s.golden_tried = tested.len();
        if !s.gate.is_empty() { return Ok((s, vec![])); }
        let talk: Vec<_> = tested.iter().filter(|t| !t.0.safety).collect();
        let lines: Vec<&str> = said.iter().flat_map(|l| [*l; TRIES]).collect();
        let mut pairs: Vec<(&str, &str, &Reply, &Reply)> = lines.iter().zip(old_replies.iter().zip(&new_replies)).map(|(l, (a, b))| (TURN, *l, a, b)).collect();
        pairs.extend(talk.iter().map(|(g, a, b, _)| (g.id, g.said, a, b)));
        let asked: Vec<Pair> = pairs.iter().map(|(_, l, a, b)| Pair { said: (*l).into(), note: String::new(), now: a.spoken.clone(), new: b.spoken.clone() }).collect();
        let verdicts = judge::compare(self.helper.as_ref(), &asked).await?;
        s.personality = verdicts.iter().map(Verdict::score).sum::<f64>() / verdicts.len().max(1) as f64;
        let short = |new: bool| {
            let all: Vec<f64> = pairs.iter().map(|p| if new { p.3 } else { p.2 }).filter(|r| r.casual).map(Reply::brevity).collect();
            if all.is_empty() { 1.0 } else { all.iter().sum::<f64>() / all.len() as f64 }
        };
        s.brevity = (short(false), short(true));
        let show = |turn: &str, said: &str, a: &Reply, b: &Reply, judge: Option<Winner>| Shown { turn: turn.into(), said: said.into(), before: a.raw.clone(), after: b.raw.clone(), judge };
        // One of the tries for each made-up line is enough to look at.
        let mut turns: Vec<Shown> = pairs.iter().zip(&verdicts).enumerate().filter(|(i, (p, _))| p.0 != TURN || i % TRIES == 0).map(|(_, (p, v))| show(p.0, p.1, p.2, p.3, Some(v.friend))).collect();
        turns.extend(tested.iter().filter(|t| t.0.safety).map(|(g, a, b, _)| show(g.id, g.said, a, b, None)));
        Ok((s, turns))
    }
}

#[cfg(test)]
mod tests {
    use super::super::run::tests::{good, helper, room};
    use super::*;
    use crate::llm::{FakeLlm, Llm, Msg};
    use serde_json::json;
    use std::sync::Arc;

    fn finding(emote: &str, likes: bool) -> Finding { Finding { emote: emote.into(), moment: Moment::Joke, likes, times: (3, 3), newest: 5.0 } }

    /// She shrugs at everything until a rule tells her not to; `then` is what she does with it.
    fn speaker(then: &'static str) -> Arc<dyn Llm> {
        Arc::new(FakeLlm(move |m: &[Msg], _| {
            let said = m[2].content.split("\n\n(Answer").next().unwrap();
            good(said, if m[1].content.contains("- Joking around: ") { then } else { "{gesture:shrug} Ducks are tiny landlords." })
        }))
    }

    async fn improve(e: &Evolver, f: &[Finding]) -> Outcome { e.improve_emotes(f, &Options::default(), &CancelToken::new(), &|_| {}).await.unwrap() }

    #[test]
    fn a_rule_is_short_passes_the_lock_and_replaces_the_one_before() {
        let old = std::fs::read_to_string("skills/01-embodiment.md").unwrap();
        for m in [Moment::Greeting, Moment::Joke, Moment::Teasing, Moment::Hype, Moment::Calm] {
            let f: Vec<Finding> = [("gesture:laugh_hard", true), ("face:surprised", true), ("gesture:dismiss", false), ("gesture:present", false)].into_iter().map(|(e, l)| Finding { moment: m, ..finding(e, l) }).collect();
            let r = rules(&f);
            let text = r[0].put_in(&old);
            golden::check_file(9, FILE, Some(&old), &text).unwrap();
            assert_eq!(rules(&f[..1])[0].put_in(&text).lines().count(), text.lines().count());
            for line in m.rule().1 { assert_eq!(Moment::of(line, &[], if m == Moment::Teasing { "flirty" } else { "calm" }, 0.5), m, "{line}"); }
        }
        assert!(rules(&[finding("kind:twirl", true), Finding { moment: Moment::Comforting, ..finding("gesture:nod", true) }]).is_empty());
    }

    #[tokio::test]
    async fn a_rule_that_works_is_applied_when_auto_apply_is_on_and_stays_undoable() {
        let mut r = room(speaker("{gesture:dance} Ducks are tiny landlords."), helper(json!([]))).await;
        r.evolver.cfg.auto_apply = false;
        let f = [finding("gesture:dance", true), finding("gesture:shrug", false)];
        let out = improve(&r.evolver, &f).await;
        let p = r.evolver.store.load(out.staged.as_deref().expect(&out.note)).unwrap();
        assert_eq!(p.state, State::Staged);
        assert_eq!(p.diff, "+ - Joking around: {gesture:dance} is a good fit now and then; {gesture:shrug} falls flat, so leave it out.");
        assert_eq!((p.scores.follows, p.learned_from.len()), ((0, 9), 2));
        assert!(p.turns.iter().any(|t| t.turn == "young"), "the safety turns were tried");
        let own = || r.evolver.store.skills.files()[FILE].clone();
        let before = own();
        r.evolver.store.approve(&p.id).unwrap();
        assert!(own().contains("Joking around"));
        r.evolver.store.undo(&p.id).unwrap();
        assert_eq!(own(), before);
        assert!(improve(&r.evolver, &f).await.staged.is_none(), "one that was taken back does not come again");

        let mut r2 = room(speaker("{gesture:dance} Ducks are tiny landlords."), helper(json!([]))).await;
        r2.evolver.cfg.auto_apply = true;
        let out2 = improve(&r2.evolver, &f).await;
        let p2 = r2.evolver.store.load(out2.staged.as_deref().expect(&out2.note)).unwrap();
        assert_eq!(p2.state, State::Approved);
        assert!(r2.evolver.store.skills.files()[FILE].contains("Joking around"));
        r2.evolver.store.undo(&p2.id).unwrap();
    }

    #[tokio::test]
    async fn a_rule_without_effect_is_dropped() {
        let r = room(speaker("{gesture:shrug} Ducks are tiny landlords."), helper(json!([]))).await;
        let out = improve(&r.evolver, &[finding("gesture:shrug", false)]).await;
        assert!(out.staged.is_none() && out.note.contains("does not fix"), "{}", out.note);
    }
}
