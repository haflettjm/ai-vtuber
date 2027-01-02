//! Watches how people respond in the seconds after an emote, and decides what a response says about
//! it. The order of events is all it needs, so the tests replay whole scenes without a clock.
//!
//! The rules, from sure to weak:
//! - Words that name the emote, or a remark on a move while she hardly spoke, are about the emote.
//! - A laugh or a "that was cute" while she also said something may be about the words. It is kept
//!   as such and weighs little.
//! - Being talked over is mostly about her talking. Silence is hardly a sign at all.
//! - What began before the emote, what came after another topic, and what her own voice could have
//!   caused counts for nothing.

use super::words::{self, Read};
use super::{About, Moment, Row, What, Who};
use std::collections::HashMap;

/// People respond within this long after her line.
const WINDOW: f64 = 8.0;
/// While someone is still speaking, their words are waited for.
const PATIENCE: f64 = 14.0;
/// A line that never reports its end is over after this.
const LOST: f64 = 60.0;
/// Nobody reacts faster than this.
const REACT: f64 = 0.3;
/// How long it takes to say a word: the text arrives when the sentence is over.
const WORD: f64 = 0.22;
/// The sound tagger hears two seconds at a time, so her own voice can ring on in it.
const OWN_VOICE: f64 = 2.5;
/// With more spoken words than this, a laugh may be about the words.
const FEW_WORDS: usize = 3;
/// Silence only means something when somebody was there a moment ago.
const PRESENT: f64 = 120.0;
/// A cue this long after a line does not belong to it.
const STRAY: f64 = 2.0;
/// The emotes of this many lines are not suggested again right away.
const FRESH: usize = 3;

/// Someone who responded. `person` stays in memory, to count nobody twice.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct From {
    pub who: Who,
    pub person: String,
    /// Heard with the microphone in her room, which hears her too.
    pub mic: bool,
}

/// An emote that people could see, and when it began.
struct Shown { key: String, at: f64 }

/// One response to the line that is going on.
struct Response {
    from: From,
    what: What,
    /// Which of the shown emotes it was about. `None`: they did not say.
    target: Option<usize>,
    began: f64,
    /// Someone had changed the subject before.
    late: bool,
}

/// One reply of hers, with what she showed during it and what came back. Times are in seconds, as
/// [`crate::events::now`] gives them.
#[derive(Default)]
struct Act {
    moment: Moment,
    begun: f64,
    shows: Vec<Shown>,
    speaking: Option<f64>,
    ended: Option<f64>,
    /// The most words of hers in it, without cues.
    words: usize,
    /// People could hear or read the line.
    heard: bool,
    /// She laughed herself, so a laugh in the sound may be hers.
    laughed: bool,
    responses: Vec<Response>,
    /// Somebody said something, so there was no silence.
    talked: bool,
    /// They changed the subject.
    moved_on: bool,
}

/// The scene so far. It lives in memory only.
#[derive(Default)]
pub(crate) struct Watch {
    /// A reply is being made, for this kind of moment.
    next: Option<(Moment, f64)>,
    act: Option<Act>,
    /// Replies that are over and still have to be counted.
    done: Vec<Act>,
    /// When someone last said anything.
    present: Option<f64>,
    /// How often each person already passed judgement on an emote in this session.
    said: HashMap<(String, String), i32>,
    /// What was shown with the last few lines, the newest last.
    recent: Vec<Vec<String>>,
    /// The control page played something, so a remark may be about that.
    disturbed: Option<f64>,
}

impl Watch {
    /// She begins to make a reply. What she shows next belongs to it.
    pub fn begin(&mut self, moment: Moment, t: f64) { self.next = Some((moment, t)); }

    /// The kind of moment of the reply she is making, or else of the last one.
    pub fn moment(&self) -> Option<Moment> { self.next.map(|n| n.0).or(self.act.as_ref().map(|a| a.moment)) }

    /// `since` is when she thought of it: a made-up move can take longer than the line it is for.
    pub fn showed(&mut self, key: &str, t: f64, since: f64) {
        self.open(since);
        let Some(a) = self.act.as_mut().filter(|a| since >= a.begun) else { return };
        let stray = a.ended.is_some_and(|e| t - e > STRAY && since > e);
        if stray || a.shows.iter().any(|s| s.key == key) { return; }
        a.shows.push(Shown { key: key.into(), at: t });
        // A move that comes late still gets its seconds.
        if let Some(e) = &mut a.ended { *e = e.max(t); }
    }

    /// The reply she was making begins. The one before is over, also when this one shows nothing.
    /// An event from before it, that was still waiting to be read, belongs to the one before.
    fn open(&mut self, t: f64) {
        let Some((moment, begun)) = self.next.take_if(|n| t >= n.1) else { return };
        self.done.extend(self.act.replace(Act { moment, begun, ..Default::default() }));
    }

    pub fn speech_started(&mut self, t: f64) {
        self.open(t);
        if let Some(a) = &mut self.act { a.speaking.get_or_insert(t); a.ended = None; }
    }

    /// Her line is over, spoken or only written.
    pub fn speech_ended(&mut self, t: f64, line: &str, heard: bool, laughed: bool) {
        self.open(t);
        let Some(a) = &mut self.act else { return };
        a.words = a.words.max(crate::script::plain_text_str(line).split_whitespace().count());
        a.heard |= heard;
        a.laughed |= laughed;
        a.ended = Some(t);
    }

    /// Something from the control page was played at `t`.
    pub fn disturb(&mut self, t: f64) { self.disturbed = Some(t); }

    /// Laughter or cheering in the sound.
    pub fn sound(&mut self, what: What, from: From, t: f64) {
        self.present = Some(t);
        if let Some(a) = &mut self.act { a.add(from, what, None, t); }
    }

    /// Someone was there and said something that she took no notice of here.
    pub fn someone(&mut self, t: f64) {
        self.present = Some(t);
        if let Some(a) = &mut self.act { a.talked = true; }
    }

    /// Someone said something that may be about what she showed. What began before the emote, going
    /// by the length of the sentence, is not about it.
    pub fn said(&mut self, text: &str, from: From, typed: bool, t: f64) {
        self.present = Some(t);
        let Some(a) = &mut self.act else { return };
        a.talked = true;
        let raw_began = if typed { t } else { t - (text.split_whitespace().count() as f64 * WORD).min(6.0) };
        let began = match a.ended {
            Some(e) if !typed && t >= e + 0.5 => raw_began.max(e - 0.1),
            _ => raw_began,
        };
        let seen: Vec<usize> = (0..a.shows.len()).filter(|i| a.shows[*i].at + REACT <= began).collect();
        // They began before there was anything to see.
        if seen.is_empty() { return; }
        let keys: Vec<&str> = seen.iter().map(|i| a.shows[*i].key.as_str()).collect();
        match words::read(text, &keys) {
            Read::Comment { what, at } => a.add(from, what, at.map(|i| seen[i]), began),
            Read::Laugh => a.add(from, What::Laugh, None, began),
            Read::Stop => a.add(from, What::Stop, None, began),
            Read::Nothing => (),
            Read::Other => a.moved_on = true,
        }
    }

    /// Someone cut her off.
    pub fn cut_off(&mut self, from: From, t: f64) { if let Some(a) = &mut self.act { a.add(from, What::TalkedOver, None, t); } }

    /// Forgets the scene, without counting anything.
    pub fn clear(&mut self) { *self = Self::default(); }

    /// The emotes of her last lines.
    pub fn recent(&self) -> impl Iterator<Item = &String> { self.recent.iter().flatten().chain(self.act.iter().flat_map(|a| a.shows.iter().map(|s| &s.key))) }

    /// What is certain by now, as rows to keep. `listening`: someone is still speaking, so it waits
    /// longer. `hears` is false while she is muted or deafened: silence means nothing then.
    pub fn settle(&mut self, t: f64, wall: f64, listening: bool, hears: bool) -> Vec<Row> {
        let over = self.act.as_ref().is_some_and(|a| match a.ended {
            Some(e) => t - e >= if listening { PATIENCE } else { WINDOW },
            None => a.shows.last().is_some_and(|s| t - s.at > LOST),
        });
        let mut rows = vec![];
        for a in std::mem::take(&mut self.done) { rows.extend(self.count(a, wall, false)); }
        if over && let Some(a) = self.act.take() {
            let silent = hears && a.ended.is_some() && self.present.is_some_and(|p| t - p < PRESENT);
            rows.extend(self.count(a, wall, silent));
        }
        rows
    }

    /// Turns a finished reply into rows: who responded, to which emote, and for how much.
    fn count(&mut self, a: Act, wall: f64, silence_counts: bool) -> Vec<Row> {
        if a.shows.is_empty() { return vec![]; }
        self.recent.push(a.shows.iter().map(|s| s.key.clone()).collect());
        if self.recent.len() > FRESH { self.recent.remove(0); }
        let spoiled = self.disturbed.take().is_some_and(|d| d >= a.shows[0].at);
        let row = |key: &str, who: Who, what: What, about: About, n: f64| Row { wall, emote: key.into(), moment: a.moment, who, what, about, n };
        let mut out: Vec<Row> = a.shows.iter().map(|s| row(&s.key, Who::Nobody, What::Shown, About::Emote, 1.0)).collect();
        if spoiled { return out; }
        let judged = |r: &Response| matches!(r.what, What::Liked | What::Disliked | What::Again | What::Stop);
        let mut any = false;
        for r in &a.responses {
            let sound = matches!(r.what, What::Laugh | What::Cheer);
            if sound {
                any = true;
                let hers = a.laughed || (r.from.mic && a.speaking.is_some_and(|s| r.began >= s && a.ended.is_none_or(|e| r.began <= e + OWN_VOICE)));
                // Laughing at someone who comforts is no praise for her face.
                if hers || r.late || (a.moment == Moment::Comforting && r.what == What::Laugh) { continue; }
            }
            // Who said what they think has said it: cutting in with those words is not a second sign.
            if r.what == What::TalkedOver && a.responses.iter().any(|o| !std::ptr::eq(o, r) && (o.from.person == r.from.person || judged(o))) { continue; }
            if r.late && r.target.is_none() { continue; }
            any = true;
            let clear = match r.what {
                What::TalkedOver => false,
                What::Stop => r.target.is_some(),
                _ => r.target.is_some() || a.words <= FEW_WORDS,
            };
            let about = if clear { About::Emote } else { About::Words };
            let shares: Vec<(usize, f64)> = match r.target {
                Some(i) => vec![(i, 1.0)],
                None => {
                    let seen: Vec<(usize, f64)> = a.shows.iter().enumerate().filter(|(_, s)| s.at + REACT <= r.began)
                        .map(|(i, s)| (i, words::presence(&s.key) * 0.5f64.powf((r.began - s.at) / 4.0))).collect();
                    let all: f64 = seen.iter().map(|s| s.1).sum();
                    seen.into_iter().map(|(i, s)| (i, s / all)).collect()
                }
            };
            for (i, share) in shares {
                let key = &a.shows[i].key;
                let mut n = share;
                // One loud guest cannot decide for everybody: their word halves each time. The owner's does not.
                if judged(r) && r.from.who == Who::Others {
                    let times = self.said.entry((r.from.person.clone(), key.clone())).or_default();
                    n *= 0.5f64.powi(*times);
                    *times += 1;
                }
                if n >= 0.02 { out.push(row(key, r.from.who, r.what, about, n)); }
            }
        }
        if silence_counts && !any && !a.talked && a.heard {
            let all: f64 = a.shows.iter().map(|s| words::presence(&s.key)).sum();
            out.extend(a.shows.iter().map(|s| row(&s.key, Who::Nobody, What::Silence, About::Words, words::presence(&s.key) / all)));
        }
        out
    }
}

impl Act {
    /// Notes a response, if it is the first of its kind from this person.
    fn add(&mut self, from: From, what: What, target: Option<usize>, began: f64) {
        let kind = |w: What| match w { What::Laugh | What::Cheer => 0, What::TalkedOver => 1, _ => 2 };
        // One sound and one opinion for each person; the first one counts.
        if self.responses.iter().any(|r| r.from.person == from.person && kind(r.what) == kind(what)) { return; }
        self.responses.push(Response { from, what, target, began, late: self.moved_on });
    }
}
