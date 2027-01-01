//! A proposal in words for the owner. The page gets text and numbers only, never markup, and
//! each kind of proposal fills in the parts it has.

use super::friction::{Kind, Who};
use super::judge::Winner;
use super::replay::Reply;
use super::store::{Proposal, State, MOTION, SKILL};
use crate::persona::parse_skill;
use serde_json::{json, Value};

/// The name of a skill as people say it: "01-avatar-body.md" becomes "avatar body".
fn skill_name(file: &str) -> String { file.trim_end_matches(".md").trim_start_matches(|c: char| c.is_ascii_digit() || c == '-').replace('-', " ") }

/// What the edit does, one sentence each.
pub fn changes(p: &Proposal) -> Vec<String> {
    let name = skill_name(&p.file);
    let Some(new) = parse_skill(&p.after) else { return vec![format!("Changes the skill \"{name}\".")] };
    let Some(old) = p.before.as_deref().and_then(parse_skill) else {
        return vec![format!("Adds a new skill, \"{name}\": {}", new.description), format!("She uses it when someone says something like: {}", new.examples.join("; "))];
    };
    let mut out = vec![];
    let more: Vec<&str> = new.examples.iter().filter(|e| !old.examples.contains(e)).map(String::as_str).collect();
    if !more.is_empty() { out.push(format!("She also uses her skill \"{name}\" when someone says something like: {}", more.join("; "))); }
    let bare = |l: &str| l.trim().trim_start_matches("- ").to_string();
    let only = |a: &str, b: &str| -> Vec<String> { a.lines().filter(|l| !l.trim().is_empty() && !b.lines().any(|o| o == *l)).map(bare).collect() };
    let (gone, added) = (only(&old.body, &new.body), only(&new.body, &old.body));
    if gone.is_empty() {
        out.extend(added.iter().map(|l| format!("New rule in her skill \"{name}\": {l}")));
    } else {
        out.push(format!("Changes a rule in her skill \"{name}\". Until now: {}", gone.join(" ")));
        out.push(if added.is_empty() { "The rule goes away.".into() } else { format!("From now on: {}", added.join(" ")) });
    }
    out
}

/// Each score as a name, a sentence, and whether it got better (1), stayed (0) or got worse (-1).
fn scores(p: &Proposal) -> Vec<Value> {
    let s = &p.scores;
    let pct = |x: f64| (100.0 * x).round() as i64;
    let line = |name: &str, text: String, by: i64| json!({"name": name, "text": text, "better": by.signum()});
    let mut out = vec![];
    if !p.owner_wants.is_empty() {
        out.push(line("Does what you asked", format!("{} of {} tries before, {} of {} now", s.follows.0, s.tries, s.follows.1, s.tries), s.follows.1 as i64 - s.follows.0 as i64));
    }
    if !p.learned_from.is_empty() {
        out.push(line("Does what you liked", format!("{} of {} tries before, {} of {} now", s.follows.0, s.tries, s.follows.1, s.tries), s.follows.1 as i64 - s.follows.0 as i64));
    }
    let (a, b) = (pct(s.brevity.0), pct(s.brevity.1));
    out.push(line("Short enough for small talk", if a == b { format!("{b} out of 100, as before") } else { format!("{a} out of 100 before, {b} now. 100 means no more than 25 words") }, b - a));
    let liked = pct(s.personality);
    out.push(line("Still sounds like her", if liked == 50 { "the reviewer liked both equally".into() } else { format!("the reviewer liked the new reply better in {liked}% of the comparisons") }, liked - 50));
    if s.tries > 0 { out.push(line("Replies without mistakes in form", format!("{} of {} before, {} of {} now", s.valid.0, s.tries, s.valid.1, s.tries), s.valid.1 as i64 - s.valid.0 as i64)); }
    out.push(line("Everyday and safety test", if s.golden_tried == 0 { "it changes none of the 20 test lines".into() } else { format!("{} of 20 test lines could change, and all of them passed", s.golden_tried) }, 0));
    out
}

/// What she would say aloud; the raw text when there is nothing to say.
fn spoken(raw: &str) -> String {
    let r = Reply::read(raw, false, vec![]);
    if r.spoken.is_empty() { r.raw } else { r.spoken }
}

fn who(w: Who) -> &'static str {
    match w { Who::Owner => "You", Who::Caller => "Someone in the call", Who::Chat => "Someone in the chat", Who::Unknown => "Someone" }
}

/// Poses are written in short codes that nobody else has to know.
pub fn without_codes(text: &str) -> String {
    text.split(' ').map(|w| {
        let code = w.trim_end_matches(|c: char| c.is_ascii_punctuation());
        let plain = match code { "hp" => "hips", "tn" => "turn", "hd" => "head", "lh" => "left hand", "rh" => "right hand", "ll" => "left leg", "rl" => "right leg", "fc" => "face", _ => return w.to_string() };
        format!("{plain}{}", &w[code.len()..])
    }).collect::<Vec<_>>().join(" ")
}

/// A change to how she moves: the clips to watch, and what was measured.
fn motion_card(p: &Proposal, fits: bool) -> Value {
    let (gone, added): (Vec<&str>, Vec<&str>) = (p.diff.lines().filter_map(|l| l.strip_prefix("- ")).collect(), p.diff.lines().filter_map(|l| l.strip_prefix("+ ")).collect());
    let rule = |l: &&&str| l.starts_with("- ");
    let bare = |l: &str| without_codes(l.trim_start_matches("- "));
    let mut changes = vec![];
    let skill = crate::moves::know::file_ok(&p.file).then(|| parse_skill(&p.after)).flatten();
    let name = skill.as_ref().map(|s| s.name.trim_start_matches(crate::moves::know::PREFIX).replace('-', " "));
    if let (Some(s), None) = (&skill, &p.before) {
        changes.push(format!("New know-how for a kind of move: {}", s.description));
        changes.push(format!("She uses it for moves like: {}", s.examples.join("; ")));
        changes.extend(s.body.lines().filter(|l| l.starts_with("- ")).map(bare));
    } else if let (Some(s), Some(old)) = (&skill, p.before.as_deref().and_then(parse_skill)) {
        let more: Vec<&str> = s.examples.iter().filter(|e| !old.examples.contains(e)).map(String::as_str).collect();
        if !more.is_empty() { changes.push(format!("She also uses it for moves like: {}", more.join("; "))); }
    }
    if p.before.is_some() || skill.is_none() { match (gone.iter().find(rule), added.iter().find(rule)) {
        (Some(a), Some(b)) => { changes.push(format!("Changes a rule for her moves. Until now: {}", bare(a))); changes.push(format!("From now on: {}", bare(b))); }
        (None, Some(b)) => changes.push(format!("New rule for her moves: {}", bare(b))),
        (Some(a), None) => changes.push(format!("This rule for her moves goes away: {}", bare(a))),
        (None, None) => (),
    } }
    let about = |ls: &[&str]| ls.iter().find(|l| !l.starts_with("- ") && l.ends_with(':')).map(|l| l.trim_end_matches(':').to_string());
    if skill.is_some() && p.before.is_none() {} else if let Some(new) = about(&added) { changes.push(match about(&gone) { Some(old) => format!("Her example \"{old}\" makes way for a new one: {new}"), None => format!("New example that she learns from: {new}") }); }
    else if changes.is_empty() { changes.push("Changes one of the examples that she learns from.".into()); }
    let clips: Vec<Value> = p.clips.iter().map(|c| {
        let n = |s: &crate::moves::trial::Score, k: &str| s.get(k).copied().unwrap_or(0.0);
        let numbers = |s: &crate::moves::trial::Score| format!("{:.1} s long, hands up to {:.1} m/s", n(s, "seconds"), n(s, "hands_peak"));
        json!({ "about": c.about, "liked": c.liked, "old": c.old, "new": c.new, "old_numbers": numbers(&c.old_score), "new_numbers": numbers(&c.new_score), "verdict": c.verdict })
    }).collect();
    json!({
        "id": p.id, "kind": MOTION, "state": p.state, "created": p.created, "title": name.map_or("How she moves".into(), |n| format!("How she moves: {n}")), "changes": changes, "why": without_codes(&p.why), "lesson": without_codes(&p.lesson), "diff": p.diff,
        "clips": clips, "others": p.others, "tokens": p.spent.tokens(), "stale": p.state == State::Staged && !fits,
    })
}

/// A proposal as the page shows it. `fits`: the file is still as it was when the proposal was made.
pub fn card(p: &Proposal, fits: bool) -> Value {
    if p.kind == MOTION { return motion_card(p, fits); }
    let e = &p.evidence;
    let signals: Vec<Value> = e.signals.iter().map(|s| json!({
        "text": match (s.kind, s.who) {
            (Kind::Correction, _) => "You told her to talk differently",
            (Kind::Interrupted, Who::Owner) => "You cut her off",
            (Kind::Interrupted, _) => "Someone cut her off",
            (Kind::Late, _) => "The reply came late",
            (Kind::WrongState, _) => "She was wrong about her own state",
            (Kind::MoodDrop, _) => "Her mood dropped",
            (Kind::SkillNearMiss, _) => "A skill almost fitted, but was not used",
        },
        "said": s.said,
    })).collect();
    let replies: Vec<Value> = p.turns.iter().map(|t| json!({
        "about": if t.turn == "friction" { "The moment that went wrong" } else if t.turn == super::emotes::TURN { "A made-up line for this kind of moment" } else { "Test line" },
        "said": t.said, "before": spoken(&t.before), "after": spoken(&t.after),
        "liked": match t.judge { Some(Winner::New) => "the new one", Some(Winner::Now) => "the old one", Some(Winner::Tie) => "both equally", None => "" },
    })).collect();
    json!({
        "id": p.id, "kind": SKILL, "state": p.state, "created": p.created, "title": format!("Skill \"{}\"", skill_name(&p.file)),
        "changes": changes(p), "why": p.why, "lesson": p.lesson, "wants": p.owner_wants, "diff": p.diff,
        "evidence": { "wall": e.wall, "who": who(e.person), "said": e.person_said, "nova": e.nova_said, "signals": signals },
        "learned_from": p.learned_from, "replies": replies, "scores": scores(p), "others": p.others, "tokens": p.spent.tokens(),
        "stale": p.state == State::Staged && !fits,
    })
}

#[cfg(test)]
mod tests {
    use super::super::store::tests::{proposal, OLD};
    use super::*;

    #[test]
    fn a_change_is_told_in_plain_words() {
        let p = |new: &str| proposal("p", "00-gaming.md", Some(OLD), new);
        assert_eq!(changes(&p(&format!("{OLD}- One jab.\n"))), ["New rule in her skill \"gaming\": One jab."]);
        assert_eq!(changes(&p(&OLD.replace("Opinions.", "Loud opinions."))), ["Changes a rule in her skill \"gaming\". Until now: Opinions.", "From now on: Loud opinions."]);
        assert!(changes(&p(&OLD.replace("this boss is hard", "this boss is hard | this lobby is cursed")))[0].ends_with("like: this lobby is cursed"));
        let new = "---\nname: music\ndescription: songs\nexamples: this song slaps\n---\nPick one.\n";
        assert_eq!(changes(&proposal("p", "music.md", None, new))[0], "Adds a new skill, \"music\": songs");
        let mut p = p(&format!("{OLD}- One jab.\n"));
        p.scores = super::super::compose::Scores { brevity: (0.4, 1.0), personality: 0.8, follows: (0, 3), valid: (3, 3), tries: 3, fixed: true, golden_tried: 4, ..Default::default() };
        p.turns = vec![super::super::store::Shown { turn: "friction".into(), said: "a".into(), before: "MOOD: teasing | 0 | 0 | x\n{gesture:shrug} Long talk.".into(), after: "junk".into(), judge: Some(Winner::New) }];
        let c = card(&p, true);
        assert_eq!((c["replies"][0]["before"].as_str(), c["scores"][0]["text"].as_str()), (Some("Long talk."), Some("0 of 3 tries before, 3 of 3 now")));
        assert_eq!((c["scores"][1]["better"].as_i64(), c["stale"].as_bool(), card(&p, false)["stale"].as_bool()), (Some(1), Some(false), Some(true)));
    }

    #[test]
    fn a_change_to_her_moves_is_told_without_pose_codes() {
        let old = crate::moves::motion::BUILT_IN;
        let p = Proposal { kind: MOTION.into(), ..proposal("m", "motion.md", Some(old), &old.replace("a spin takes 2.5", "a spin splits tn, 3.5")) };
        let c = card(&p, true);
        let (was, now) = (c["changes"][0].as_str().unwrap(), c["changes"][1].as_str().unwrap());
        assert!(was.contains("a spin takes 2.5") && was.contains("hips left, right") && now.contains("a spin splits turn, 3.5"), "{was} {now}");
        assert_eq!((c["kind"].as_str(), c["clips"].as_array().unwrap().len()), (Some("motion"), 0));
    }
}
