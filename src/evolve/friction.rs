//! Friction miner: reads finished sessions (`runs/*.jsonl`) and lists the replies that went wrong.
//! Read only, no model calls. Each [`Entry`] is one reply of hers, with every [`Signal`] against it.
//!
//! Only the owner may steer later skill edits, so every signal says who caused it. An owner is
//! someone who typed in the window or whose voice matched the owner's profile; a mic voice that
//! was merely assumed to be the owner counts as unknown.

use crate::audit::{AuditStore, TurnRecord};
use crate::events::{
    Event, CHAT_MESSAGE, FINAL_TEXT, LLM_ERROR, OPERATOR_DECISION, PARTIAL_TEXT, REPLY, SELF_WRONG, SPEECH_END, SPEECH_FILLER, SPEECH_START, THOUGHT, TURN_CANCEL, TYPED_TEXT, USER_TURN,
};
use crate::operator::{is_backchannel, is_explicit_stop};
use crate::persona::{Mood, MoodConfig};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;

/// A correction this long after her last line is about something else.
const CORRECTION_WINDOW_S: f64 = 120.0;
/// Words that cut her off are logged this close to the cancel.
const CUT_WINDOW_S: f64 = 2.0;
/// Measured: real skill matches score 0.75 and up, small talk up to 0.69, with the cutoff at 0.72.
const NEAR_MISS: f64 = 0.03;
/// Unexplained loss of happiness that is more than drift and rounding.
const MOOD_DROP: f32 = 0.08;

/// What went wrong with a reply.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// The owner told her to talk differently.
    #[default]
    Correction,
    /// Someone cut her off while she was speaking.
    Interrupted,
    /// She needed a filler because the reply was late.
    Late,
    /// Her mood fell further than it drifts by itself.
    MoodDrop,
    /// She was wrong about her own state; the program knew better.
    WrongState,
    /// The best skill scored just under the cutoff, so none was used.
    SkillNearMiss,
}

/// Who a line came from. `Unknown` also stands for a voice that nobody confirmed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Who {
    Owner,
    Caller,
    Chat,
    #[default]
    Unknown,
}

/// One sign that a reply went wrong.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Signal {
    pub kind: Kind,
    /// 0 to 1.
    pub strength: f64,
    pub who: Who,
    /// Unix time.
    pub wall: f64,
    /// The words that make up the signal (the correction, the interruption); may be empty.
    pub said: String,
    /// What the log showed, in words.
    pub evidence: String,
}

impl Signal {
    /// Cut off by talk on the same topic, after which she went on (see `interruption`).
    pub fn is_banter(&self) -> bool {
        self.kind == Kind::Interrupted && self.evidence.contains("(interject_resume)")
    }
}

/// One reply that went wrong.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub session: String,
    /// Row of her line in the memory database, when the log has it.
    pub turn_id: Option<i64>,
    /// Unix time.
    pub wall: f64,
    /// Seconds since the session log began.
    pub at_s: f64,
    /// Kind of the strongest signal.
    pub kind: Kind,
    /// All signals together, 0 to 1.
    pub strength: f64,
    /// Who caused the signals: the owner when they corrected her, unknown when several people did.
    pub who: Who,
    /// What she was answering; empty when she spoke on her own.
    pub person_said: String,
    /// Who said it.
    pub person: Who,
    /// Her whole reply, also when she was cut off before the end.
    pub nova_said: String,
    /// She spoke on her own, without being asked.
    pub proactive: bool,
    /// Skills in her prompt for this reply.
    pub skills: Vec<String>,
    /// Strongest first.
    pub signals: Vec<Signal>,
}

impl Entry {
    /// Whether this entry may lead to a skill edit.
    pub fn may_steer(&self) -> bool {
        self.who == Who::Owner
    }
}

/// What was seen and left out on purpose.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Skipped {
    pub unreadable_lines: usize,
    /// Correction-like lines from anyone but a confirmed owner.
    pub corrections_not_from_owner: usize,
    /// She was cut off by a laugh or a "yeah".
    pub reactions: usize,
    /// Fillers while the model was loading or failing.
    pub model_trouble: usize,
    /// Replies in sessions with someone who said they are under 18, and in those soon after.
    #[serde(default)]
    pub someone_under_18: usize,
}

/// What [`mine`] found.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Mined {
    pub sessions: usize,
    /// Strongest first.
    pub entries: Vec<Entry>,
    pub skipped: Skipped,
}

/// What [`mine`] looks for.
#[derive(Debug, Clone)]
pub struct Options {
    /// Entries weaker than this are left out.
    pub min_strength: f64,
    pub mood: MoodConfig,
    /// Voice similarity that counts as the same person.
    pub voice_match: f32,
}

impl Default for Options {
    fn default() -> Self {
        Self { min_strength: 0.3, mood: MoodConfig::default(), voice_match: crate::speaker_id::IdentityConfig::default().match_threshold }
    }
}

/// Mines every `*.jsonl` in `runs`. `audit_db` is the audit database (`[audit] db_path`), for logs
/// from before the skill scores were in them. Fails when the folder or the database cannot be read;
/// a broken line in a log is only counted.
pub async fn mine(runs: &Path, audit_db: Option<&Path>, opts: &Options) -> Result<Mined> {
    let audited = match audit_db {
        Some(p) => {
            let store = AuditStore::open_read_only(&p.to_string_lossy()).await?;
            store.list_turns(None, None, usize::MAX >> 1).await.context("reading audited turns")?
        }
        None => vec![],
    };
    let mut paths: Vec<_> = std::fs::read_dir(runs)
        .with_context(|| format!("reading {}", runs.display()))?
        .filter_map(|f| f.ok().map(|f| f.path()))
        .filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "jsonl"))
        .collect();
    paths.sort();
    let mut out = Mined::default();
    let mut young = None;
    for p in paths {
        let bytes = std::fs::read(&p).with_context(|| format!("reading {}", p.display()))?;
        let session = p.file_stem().unwrap_or_default().to_string_lossy();
        let (events, bad) = parse_log(&String::from_utf8_lossy(&bytes));
        out.skipped.unreadable_lines += bad;
        out.sessions += 1;
        mine_session(&session, &events, &audited, opts, &mut young, &mut out);
    }
    out.entries.sort_by(|a, b| b.strength.total_cmp(&a.strength).then(a.wall.total_cmp(&b.wall)));
    Ok(out)
}

/// The events of one log, and how many lines could not be read. A missing time takes the one before
/// it.
pub fn parse_log(text: &str) -> (Vec<Event>, usize) {
    let (mut out, mut bad, mut wall) = (vec![], 0, 0.0);
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let Ok(mut v) = serde_json::from_str::<Value>(line) else { bad += 1; continue };
        let Some(kind) = v["type"].as_str().map(str::to_string) else { bad += 1; continue };
        wall = v["wall"].as_f64().unwrap_or(wall);
        out.push(Event { kind, t: v["t"].as_f64().unwrap_or(0.0), wall, data: v["data"].take() });
    }
    (out, bad)
}

/// A finished line from a person.
struct Heard {
    /// The number of the utterance. None for typed lines and in old logs.
    uid: Option<u64>,
    text: String,
    who: Who,
    wall: f64,
    /// It became part of a turn she answered.
    to_her: bool,
}

/// One turn of a person.
struct Turn {
    text: String,
    who: Who,
    wall: f64,
    /// When a filler was said because the reply was late.
    filler: Option<f64>,
    /// The model was loading, failed or timed out, so the wait says nothing about her skills.
    model_trouble: bool,
    /// When she started to answer, or the turn was dropped.
    settled: Option<f64>,
    answered: bool,
}

/// One thing she said (or was about to).
#[derive(Default)]
struct Spoken {
    /// The place in the list of turns. None when she spoke on her own.
    turn: Option<usize>,
    text: String,
    replied: bool,
    proactive: bool,
    skills: Vec<String>,
    wall: f64,
    started: Option<f64>,
    ended: Option<f64>,
    turn_id: Option<i64>,
    /// Reason, time, and the utterance (or its words) that did it.
    cut: Option<(String, f64, Option<Cutter>)>,
    /// Who did it, when the log says so by itself.
    cut_by: Option<Who>,
    /// The log has the skill scores, so the audit database is not needed.
    scored: bool,
    near_miss: Option<Signal>,
    /// Seconds of speech that were played.
    played_s: f64,
    signals: Vec<Signal>,
}

#[derive(Clone)]
// What cut her off. `Line` is a place in the list of finished lines.
enum Cutter {
    Line(usize),
    /// Heard so far; the finished line comes later.
    Partial(Option<u64>, String),
}

/// Reads who spoke from the speaker tag of an event. In doubt it is not the owner.
pub(crate) fn who(tag: &Value, voice_match: f32) -> Who {
    let owner = tag["role"] == "owner" && tag["trusted"] == true;
    match tag["channel"].as_str().unwrap_or_default() {
        "stream_chat" => Who::Chat,
        "mumble" | "discord" => Who::Caller,
        "typed" if owner => Who::Owner,
        // No similarity: assumed. Exactly 1, in old logs: the first voice heard, enrolled as owner unchecked.
        "mic" if owner && tag["similarity"].as_f64().is_some_and(|s| s as f32 >= voice_match && s < 0.999) => Who::Owner,
        "mic" if tag["role"] == "friend" => Who::Caller,
        _ => Who::Unknown,
    }
}

/// Where `x` lies between `from` and `to`, 0 to 1.
fn share(x: f64, from: f64, to: f64) -> f64 {
    ((x - from) / (to - from)).clamp(0.0, 1.0)
}

/// `young` is when someone last said they are under 18, in this session or one before it.
fn mine_session(session: &str, events: &[Event], audited: &[TurnRecord], opts: &Options, young: &mut Option<f64>, out: &mut Mined) {
    let start = events.iter().map(|e| e.wall).find(|w| *w > 0.0).unwrap_or(0.0);
    let mut heard: Vec<Heard> = vec![];
    let mut fresh = 0; // lines from here on have not been matched to a turn
    let mut turns: Vec<Turn> = vec![];
    let mut said: Vec<Spoken> = vec![];
    let mut open: Option<usize> = None; // what she is saying now
    let mut mood: Option<Mood> = None;
    let mut last_voice: Option<(f64, Cutter)> = None;
    let mut pending_op: Option<(f64, String, f64, f64)> = None;
    // They may still be here after a restart, which begins a new log.
    let mut with_minor = young.is_some_and(|at| start - at < crate::age::LASTS);

    // First pass: put the events together into turns and her replies, with the signals that are
    // plain at once.
    for e in events {
        let d = &e.data;
        if matches!(e.kind.as_str(), FINAL_TEXT | TYPED_TEXT | USER_TURN | CHAT_MESSAGE) && crate::age::says_minor(e.text()) {
            *young = Some(e.wall);
            with_minor = true;
        }
        match e.kind.as_str() {
            PARTIAL_TEXT => last_voice = Some((e.wall, Cutter::Partial(e.uid(), e.text().to_string()))),
            FINAL_TEXT | TYPED_TEXT => {
                let who = if e.kind == TYPED_TEXT { Who::Owner } else { who(&d["speaker"], opts.voice_match) };
                last_voice = Some((e.wall, Cutter::Line(heard.len())));
                heard.push(Heard { uid: e.uid(), text: e.text().to_string(), who, wall: e.wall, to_her: false });
            }
            USER_TURN => {
                let mut by = who(&d["speaker"], opts.voice_match);
                let whole = format!(" {} ", words(e.text()).join(" "));
                let ids: Vec<u64> = d["utterance_ids"].as_array().into_iter().flatten().filter_map(|x| x.as_u64()).collect();
                let mut parts = 0;
                for h in &mut heard[fresh..] {
                    let line = words(&h.text).join(" ");
                    // Typed lines and old logs have no id, so there the words decide.
                    let in_turn = match h.uid {
                        Some(u) if !ids.is_empty() => ids.contains(&u),
                        _ => !line.is_empty() && whole.contains(&format!(" {line} ")),
                    };
                    if !in_turn { continue; }
                    h.to_her = true;
                    parts += 1;
                    // The turn carries only its last speaker: both must agree on the owner.
                    if h.who == Who::Owner && by != Who::Owner { h.who = Who::Unknown; }
                    if h.who != by { by = if by == Who::Owner { Who::Unknown } else { by }; }
                }
                if parts < d["parts"].as_u64().unwrap_or(1) && by == Who::Owner { by = Who::Unknown; }
                if parts == 0 {
                    // The line itself is missing from the log.
                    if d["parts"].as_u64() == Some(1) { by = who(&d["speaker"], opts.voice_match); }
                    heard.push(Heard { uid: None, text: e.text().to_string(), who: by, wall: e.wall, to_her: true });
                }
                let mut added_correction = false;
                for h in &heard[fresh..] {
                    if !h.to_her { continue; }
                    let Some(strength) = correction(&h.text) else { continue };
                    if h.who != Who::Owner || by != Who::Owner { out.skipped.corrections_not_from_owner += 1; continue; }
                    let about = said.iter_mut().rev().find(|s| s.started.is_some() || s.replied);
                    let Some(s) = about.filter(|s| !s.text.is_empty() && h.wall - s.ended.unwrap_or(s.wall) < CORRECTION_WINDOW_S) else { continue };
                    s.signals.push(Signal {
                        kind: Kind::Correction, strength, who: Who::Owner, wall: h.wall, said: h.text.clone(),
                        evidence: "the owner told her to talk differently, right after this reply".into(),
                    });
                    added_correction = true;
                }
                if !added_correction && by == Who::Owner {
                    if let Some((op_wall, outcome, conf, wants_shorter)) = pending_op.take() {
                        if e.wall - op_wall < 8.0 {
                            let about = said.iter_mut().rev().find(|s| s.started.is_some() || s.replied);
                            if let Some(s) = about.filter(|s| !s.text.is_empty() && e.wall - s.ended.unwrap_or(s.wall) < CORRECTION_WINDOW_S) {
                                let nova_words = s.text.split_whitespace().count();
                                let signal = if outcome == "tuned_out_too_long" && (conf >= 0.68 || wants_shorter >= 0.65) {
                                    Some((
                                        "keep it shorter and get to the point".to_string(),
                                        format!("Jev judged owner tuned_out_too_long ({conf:.2}) right after this reply"),
                                    ))
                                } else if outcome == "pushback_friction" && conf >= 0.78 && (wants_shorter >= 0.55 || nova_words >= 28 || crate::evolve::golden::talks_about_herself(&s.text)) {
                                    Some((
                                        "drop the excuse or lecture and answer straight in fewer words".to_string(),
                                        format!("Jev judged owner pushback_friction ({conf:.2}) right after this reply"),
                                    ))
                                } else {
                                    None
                                };
                                if let Some((said_note, evidence)) = signal {
                                    s.signals.push(Signal { kind: Kind::Correction, strength: 0.65, who: Who::Owner, wall: e.wall, said: said_note, evidence });
                                }
                            }
                        }
                    }
                }
                fresh = heard.len();
                if open.is_some_and(|i| said[i].started.is_none()) { open = None; }
                turns.push(Turn { text: e.text().to_string(), who: by, wall: e.wall, filler: None, model_trouble: false, settled: None, answered: false });
            }
            SPEECH_FILLER => if let Some(t) = turns.last_mut().filter(|t| t.settled.is_none()) {
                t.filler = Some(e.wall);
                t.model_trouble |= crate::warm::HOLDING.contains(&e.text());
            },
            LLM_ERROR if d["stage"] == "speaker" => if let Some(t) = turns.last_mut().filter(|t| t.settled.is_none()) {
                t.model_trouble = true;
            },
            SPEECH_START if d["filler"] != true => {
                let i = match open.filter(|i| said[*i].started.is_none()) {
                    Some(i) => i,
                    None => begin(&mut said, &mut turns, e.wall),
                };
                said[i].started = Some(e.wall);
                open = Some(i);
            }
            REPLY => {
                let i = match open.filter(|i| !said[*i].replied) {
                    Some(i) => i,
                    None => begin(&mut said, &mut turns, e.wall),
                };
                let s = &mut said[i];
                s.replied = true;
                s.text = e.text().to_string();
                s.proactive = d["proactive"] == true;
                s.skills = d["skills"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(str::to_string)).collect();
                s.turn_id = d["turn_id"].as_i64().or(s.turn_id);
                if s.proactive && let Some(t) = s.turn.take() {
                    turns[t].answered = false;
                    turns[t].settled = None;
                }
                if let Some(all) = d["skill_candidates"].as_array() {
                    let s = &mut said[i];
                    s.scored = true;
                    s.near_miss = s.turn.and_then(|t| near_miss_in(all, &turns[t]));
                }
                open = Some(i);
                mood_drop(&mut mood, d, opts, &mut said[i], &turns, e.wall);
            }
            SPEECH_END if d["filler"] != true => if let Some(i) = open.filter(|i| said[*i].started.is_some()) {
                let s = &mut said[i];
                s.ended = Some(e.wall);
                s.turn_id = d["turn_id"].as_i64().or(s.turn_id);
                s.played_s = d["playback_s"].as_f64().unwrap_or(e.wall - s.started.unwrap_or(e.wall));
                let spoken = d["spoken_text"].as_str().unwrap_or("");
                if spoken == crate::brain::TIMEOUT_RECOVERY && let Some(t) = s.turn { turns[t].model_trouble = true; }
                // The reply is better than this: a cut line loses letters here.
                if s.text.is_empty() { s.text = spoken.to_string(); }
                open = None;
            },
            TURN_CANCEL => {
                let speaking = open.filter(|i| said[*i].started.is_some() && said[*i].ended.is_none());
                if let Some(i) = speaking {
                    let recent = last_voice.clone().filter(|(at, _)| e.wall - at < CUT_WINDOW_S).map(|(_, c)| c);
                    let by = match d["utterance_id"].as_u64() {
                        // The log names the utterance; its words so far may be known already.
                        Some(uid) => match recent {
                            Some(Cutter::Partial(Some(u), t)) if u == uid => Some(Cutter::Partial(Some(u), t)),
                            _ => Some(Cutter::Partial(Some(uid), String::new())),
                        },
                        None => recent,
                    };
                    said[i].cut_by = d["by"].is_object().then(|| who(&d["by"], opts.voice_match));
                    said[i].cut = Some((d["reason"].as_str().unwrap_or("").to_string(), e.wall, by));
                } else if let Some(t) = turns.last_mut().filter(|t| t.settled.is_none()) {
                    t.settled = Some(e.wall);
                }
            }
            // Who said it decides whether it may steer; that she was wrong was measured.
            SELF_WRONG => {
                let by = turns.last().map_or(Who::Unknown, |t| if t.who == who(&d["speaker"], opts.voice_match) { t.who } else { Who::Unknown });
                let id = d["turn_id"].as_i64();
                if let Some(s) = said.iter_mut().rev().find(|s| id.is_some() && s.turn_id == id) {
                    s.signals.push(Signal {
                        kind: Kind::WrongState, strength: 0.6, who: by, wall: e.wall, said: String::new(),
                        evidence: format!("she was wrong about her own state: she thought {}, but {}", d["thought"].as_str().unwrap_or("?"), d["was"].as_str().unwrap_or("?")),
                    });
                }
            }
            OPERATOR_DECISION => {
                let addressed = d["scores"]["addressed_to_nova"].as_f64().unwrap_or(0.0);
                let act = d["action"].as_str().unwrap_or("");
                if addressed >= 0.65 && matches!(act, "ReplyNow" | "DefaultGap") {
                    let outcome = d["last_turn_outcome"].as_str().unwrap_or("").to_string();
                    let conf = d["last_turn_confidence"].as_f64().unwrap_or(0.0);
                    let wants_shorter = d["scores"]["user_wants_shorter"].as_f64().unwrap_or(0.0);
                    if matches!(outcome.as_str(), "tuned_out_too_long" | "pushback_friction") {
                        pending_op = Some((e.wall, outcome, conf, wants_shorter));
                    }
                }
            }
            THOUGHT => if let Some(i) = said.iter().rposition(|s| s.ended.is_some()) {
                mood_drop(&mut mood, d, opts, &mut said[i], &turns, e.wall);
            },
            _ => {}
        }
    }

    // Second pass: signals that need the whole session, such as an interruption whose words came
    // later.
    for s in &mut said {
        interruption(s, &heard, out);
    }
    // A turn can end without any reply; its filler still counts.
    for (i, t) in turns.iter().enumerate() {
        if t.filler.is_none() { continue; }
        if t.model_trouble { out.skipped.model_trouble += 1; continue; }
        let end = t.settled.or(events.last().map(|e| e.wall)).unwrap_or(t.wall);
        let wait = (end - t.wall).max(0.0);
        let signal = Signal {
            kind: Kind::Late, strength: 0.1 + 0.35 * share(wait, 3.0, 10.0), who: t.who, wall: t.wall, said: String::new(),
            evidence: if t.answered { format!("filler, then the reply after {wait:.1} s") } else { format!("filler, then no reply for {wait:.1} s") },
        };
        attach(&mut said, i, t, signal);
    }
    for s in &mut said {
        if let Some(signal) = s.near_miss.take() { s.signals.push(signal); }
    }
    for (i, t) in turns.iter().enumerate() {
        if said.iter().any(|s| s.turn == Some(i) && s.scored) { continue; }
        if let Some(signal) = near_miss(session, t, audited) {
            attach(&mut said, i, t, signal);
        }
    }

    // Keep the replies with signals that are strong enough together.
    for mut s in said {
        if s.signals.is_empty() { continue; }
        // She has another persona then, and nobody tunes her skills on those talks.
        // The lines before they said it count too: they were already here.
        if with_minor { out.skipped.someone_under_18 += 1; continue; }
        s.signals.sort_by(|a, b| b.strength.total_cmp(&a.strength));
        let strength = 1.0 - s.signals.iter().map(|x| 1.0 - x.strength).product::<f64>();
        if strength < opts.min_strength { continue; }
        let first = s.signals[0].who;
        let who = if s.signals.iter().any(|x| x.kind == Kind::Correction) {
            Who::Owner
        } else if s.signals.iter().all(|x| x.who == first) {
            first
        } else {
            Who::Unknown
        };
        let turn = s.turn.map(|i| &turns[i]);
        out.entries.push(Entry {
            session: session.to_string(),
            turn_id: s.turn_id,
            wall: s.wall,
            at_s: ((s.wall - start).max(0.0) * 10.0).round() / 10.0,
            kind: s.signals[0].kind,
            strength: (strength * 100.0).round() / 100.0,
            who,
            person_said: turn.map(|t| t.text.clone()).unwrap_or_default(),
            person: turn.map_or(Who::Unknown, |t| t.who),
            nova_said: s.text,
            proactive: s.proactive,
            skills: s.skills,
            signals: s.signals,
        });
    }
}

/// Starts a line of hers; it answers the latest turn unless that one already has its answer.
fn begin(said: &mut Vec<Spoken>, turns: &mut [Turn], wall: f64) -> usize {
    let turn = turns.len().checked_sub(1).filter(|i| !turns[*i].answered);
    if let Some(i) = turn {
        turns[i].answered = true;
        turns[i].settled.get_or_insert(wall);
    }
    said.push(Spoken { turn, wall, ..Default::default() });
    said.len() - 1
}

/// Gives a signal to her reply to this turn, or to an empty one when there was none.
fn attach(said: &mut Vec<Spoken>, turn: usize, t: &Turn, signal: Signal) {
    match said.iter_mut().find(|s| s.turn == Some(turn)) {
        Some(s) => s.signals.push(signal),
        None => said.push(Spoken { turn: Some(turn), wall: t.wall, signals: vec![signal], ..Default::default() }),
    }
}

/// Compares her mood with where the last one would have drifted by itself.
fn mood_drop(last: &mut Option<Mood>, data: &Value, opts: &Options, s: &mut Spoken, turns: &[Turn], wall: f64) {
    if !data["mood"]["valence"].is_number() || !data["mood"]["updated"].is_number() { return; }
    let Ok(now) = serde_json::from_value::<Mood>(data["mood"].clone()) else { return };
    let Some(before) = last.as_ref() else { *last = Some(now); return };
    if now.updated < before.updated { return; }
    let fell = before.decayed(&opts.mood, now.updated).valence - now.valence;
    // Calming down from a high is no friction, and with the comfort skill on she is meant to feel along.
    if fell >= MOOD_DROP && now.valence < opts.mood.baseline_valence && !s.skills.iter().any(|k| k == "comfort") {
        s.signals.push(Signal {
            kind: Kind::MoodDrop,
            strength: 0.1 + 0.25 * share(fell as f64, MOOD_DROP as f64, (opts.mood.max_step as f64).max(MOOD_DROP as f64 + 0.01)),
            who: s.turn.map_or(Who::Unknown, |t| turns[t].who),
            wall,
            said: String::new(),
            evidence: format!("happiness fell {fell:.2} to {:.2} ({})", now.valence, now.label),
        });
    }
    *last = Some(now);
}

/// Turns what cut her off into a signal. A laugh or a "yeah" is none.
fn interruption(s: &mut Spoken, heard: &[Heard], out: &mut Mined) {
    let Some((reason, wall, by)) = s.cut.take() else { return };
    // The rest are mutes, lost audio and the person simply adding more.
    if !matches!(reason.as_str(), "barge_in" | "interject_resume" | "ui_interrupt") { return; }
    let line = match (&by, reason.as_str()) {
        (_, "ui_interrupt") | (None, _) => None,
        (Some(Cutter::Line(i)), _) => Some(&heard[*i]),
        (Some(Cutter::Partial(uid, _)), _) => uid.and_then(|u| heard.iter().find(|h| h.uid == Some(u) && h.wall >= wall - CUT_WINDOW_S)),
    };
    let text = match (&line, &by) {
        (Some(h), _) => h.text.clone(),
        (None, Some(Cutter::Partial(_, t))) if reason != "ui_interrupt" => t.clone(),
        _ => String::new(),
    };
    let stop = asks_to_stop(&text);
    let refuses = words(&text).iter().any(|w| w == "no" || w == "nope");
    if !text.is_empty() && !stop && !refuses && (is_backchannel(&text) || crate::addressing::is_reaction(&text)) {
        out.skipped.reactions += 1;
        return;
    }
    // Two sources must agree on the owner.
    let who = match (s.cut_by, line.map(|h| h.who)) {
        (Some(a), Some(b)) if a != b => if a == Who::Owner || b == Who::Owner { Who::Unknown } else { a },
        (Some(a), _) => a,
        (None, b) => b.unwrap_or(Who::Unknown),
    };
    let long = share(s.played_s, 4.0, 12.0);
    let mut evidence = format!("cut off after {:.1} s of speech ({reason})", s.played_s);
    let strength = if stop {
        evidence.push_str(", told to stop");
        0.5 + 0.2 * long
    } else if reason == "interject_resume" {
        // Banter on the same topic: she reacts and finishes her line.
        0.05 + 0.1 * long
    } else if line.is_some_and(|h| !h.to_her) {
        evidence.push_str(", by talk not meant for her");
        0.1
    } else {
        0.15 + 0.3 * long
    };
    s.signals.push(Signal { kind: Kind::Interrupted, strength, who, wall, said: text, evidence });
}

/// The skill that almost fitted, from the audit database. For logs without scores.
fn near_miss(session: &str, t: &Turn, audited: &[TurnRecord]) -> Option<Signal> {
    let said = words(&t.text);
    let rec = audited
        .iter()
        .filter(|r| r.session == session && (r.created - t.wall).abs() < 120.0 && words(&r.assembled_text) == said)
        .min_by(|a, b| (a.created - t.wall).abs().total_cmp(&(b.created - t.wall).abs()))?;
    let top = rec.top_candidate().filter(|c| !c.selected)?;
    missed(&top.name, top.similarity, top.cutoff, t)
}

/// The same from the scores in the log, best first and without the skills that are always on.
fn near_miss_in(candidates: &[Value], t: &Turn) -> Option<Signal> {
    let score = |c: &Value| Some((c["similarity"].as_f64()?, c["cutoff"].as_f64()?));
    let top = candidates.iter().filter(|c| score(c).is_some()).max_by(|a, b| score(a).unwrap().0.total_cmp(&score(b).unwrap().0))?;
    let (similarity, cutoff) = score(top)?;
    if top["selected"] == true { return None; }
    missed(top["name"].as_str()?, similarity, cutoff, t)
}

/// A signal when the score is at most [`NEAR_MISS`] under the cutoff.
fn missed(name: &str, similarity: f64, cutoff: f64, t: &Turn) -> Option<Signal> {
    let margin = cutoff - similarity;
    (margin > 0.0 && margin <= NEAR_MISS).then(|| Signal {
        kind: Kind::SkillNearMiss,
        strength: 0.15 + 0.2 * (1.0 - margin / NEAR_MISS),
        who: t.who,
        wall: t.wall,
        said: String::new(),
        evidence: format!("skill {name} scored {similarity:.3}, cutoff {cutoff:.2}"),
    })
}

/// Lowercase words without punctuation; "don't" becomes "dont".
fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .replace(['\'', '\u{2019}'], "")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

fn asks_to_stop(text: &str) -> bool {
    let w = words(text).join(" ");
    is_explicit_stop(text) || ["shut up", "be quiet", "stop talking", "nova stop", "stop stop"].iter().any(|p| w.starts_with(p))
}

/// Said before the point: "hey Nova, can you please ...".
const LEAD: [&str; 28] = [
    "nova", "hey", "ok", "okay", "please", "can", "could", "you", "just", "no", "yo", "bro", "dude", "but", "and", "cool", "well", "also",
    "so", "alright", "um", "uh", "oh", "yeah", "wait", "girl", "seriously", "then",
];
// Ways to begin a wish, which are taken off before the comparison.
const ASK: [&str; 5] = ["i want you to ", "i need you to ", "need to ", "should ", "try to "];
// Said after the point.
const TAIL: [&str; 9] = ["please", "nova", "okay", "ok", "thanks", "bro", "dude", "next", "time"];
/// The whole sentence, once the words around it are gone.
const WHOLE: [&str; 33] = [
    "shorter", "be shorter", "make it shorter", "a bit shorter", "too long", "that was too long", "thats too long", "way too long",
    "that was way too long", "keep it short", "keep it shorter", "keep it brief", "be brief", "be more brief", "too wordy", "less wordy",
    "too formal", "less formal", "be less formal", "less robotic", "fewer words", "less words", "shorter answers", "shorter replies",
    "talk normally", "talk normal", "speak normally", "talk like a normal person", "answer the question", "answer my question",
    "be more natural", "talk less", "get to the point",
];
// The sentence begins with this, once the words around it are gone.
const STARTS: [&str; 27] = [
    "stop talking like", "dont talk like", "stop sounding like", "dont sound like", "stop acting like", "dont act like", "stop saying",
    "dont say", "quit saying", "never say", "stop repeating", "dont repeat", "quit repeating", "stop calling me", "dont call me",
    "stop being so", "dont be so", "stop apologizing", "dont apologize", "stop asking", "stop narrating",
    "dont have to call me", "have a real conversation", "have a normal conversation", "be more",
    "stop doing", "stop moving",
];
// Enough anywhere in the sentence.
const ANYWHERE: [&str; 23] = [
    "you talk too much", "youre talking too much", "you keep saying", "you keep repeating", "you keep asking", "you already said",
    "you said that already", "you didnt answer", "youre not listening", "you arent listening", "not what i asked", "not what i meant",
    "not what i said", "youre repeating yourself", "you repeated yourself", "your answers are too long", "your replies are too long",
    "you didnt do it right", "youre not doing it right", "youre doing it wrong",
    "wasnt what i asked", "thats not what i asked", "saying it out loud",
];
// Said after "you sound" and the like.
const MACHINE: [&str; 9] = ["assistant", "robot", "bot", "ai", "chatbot", "chatgpt", "machine", "robotic", "support"];

/// How clearly a line tells her to talk differently. Plain phrases on purpose: a missed
/// correction costs less than an invented one.
fn correction(text: &str) -> Option<f64> {
    text.split(['.', '!', '?', ';', '\n']).filter_map(sentence_correction).reduce(f64::max)
}

/// From 0.6 to 0.8, how clearly this one sentence is a correction.
fn sentence_correction(sentence: &str) -> Option<f64> {
    let all = words(sentence);
    if all.is_empty() || all.len() > 25 { return None; }
    // Talk about someone else, or a question whether she does it.
    let about_others = all.iter().any(|w| matches!(w.as_str(), "he" | "she" | "they" | "him" | "her" | "them" | "hes" | "shes" | "theyre" | "told"));
    if about_others { return None; }
    let from = all.iter().take_while(|w| LEAD.contains(&w.as_str())).count();
    let to = all.len() - all[from..].iter().rev().take_while(|w| TAIL.contains(&w.as_str())).count();
    let core = all[from..to].join(" ");
    let core = ASK.iter().find_map(|p| core.strip_prefix(p)).unwrap_or(&core);
    if matches!(core, "dont say that" | "dont say it" | "stop saying that" | "stop it") {
        // Often a joke; "stop saying that" still means something.
        return (core == "stop saying that").then_some(0.6);
    }
    let at_word = |p: &str, s: &str| s == p || s.strip_prefix(p).is_some_and(|r| r.starts_with(' '));
    if STARTS.iter().any(|p| at_word(p, core)) { return Some(0.8); }
    if WHOLE.contains(&core) { return Some(0.7); }
    if matches!(all[0].as_str(), "do" | "does" | "did" | "would" | "if" | "when") { return None; }
    let padded = format!(" {} ", all.join(" "));
    if ANYWHERE.iter().any(|p| padded.contains(&format!(" {p} "))) { return Some(0.75); }
    let normal = padded.contains(" like a normal person ") && all.iter().any(|w| matches!(w.as_str(), "say" | "talk" | "speak" | "act" | "answer" | "reply"));
    if normal { return Some(0.75); }
    let machine = [" you sound ", " youre sounding ", " you talk like ", " youre talking like ", " youre being "].iter().any(|p| {
        padded.split_once(p).is_some_and(|(_, rest)| rest.split(' ').take(6).any(|w| MACHINE.contains(&w)))
    });
    machine.then_some(0.75)
}

#[cfg(test)]
mod tests;
