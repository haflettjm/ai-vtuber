//! What her owner thinks of a move: a thumb on the avatar page, or a word right after she showed it.
//!
//! A word counts only when the owner said it, when it is clear which move they mean, and when every
//! word of the sentence belongs to a comment on a move. "That was too fast" counts, "this game is
//! too fast" does not. No words are kept, only good or bad and the reason.

use super::*;

/// A comment this long after the end of a move is about something else.
const LATE: f64 = 20.0;
/// Nobody has an opinion about a move that began just now.
const EARLY: f64 = 0.5;
/// How long it takes to say a word. The text arrives when the sentence is over.
const WORD: f64 = 0.35;
/// Reactions kept for one move. The oldest goes first.
const MAX_REACTIONS: usize = 12;
/// Moves that are gone but had a reaction. Not a name a move can have.
const GONE: &str = "judged-moves.json";
/// Judged moves that are remembered after they are gone.
const MAX_GONE: usize = 200;

/// What was wrong with a move.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Reason { TooFast, TooSlow, Stiff, Jerky, WrongMove, OffBalance, TooMuch, TooSmall, Repeats }

impl Reason {
    /// The reason as it is told to a model and on the page.
    pub fn words(self) -> &'static str {
        match self {
            Self::TooFast => "too fast", Self::TooSlow => "too slow", Self::Stiff => "stiff", Self::Jerky => "jerky", Self::WrongMove => "not the move that was asked for",
            Self::OffBalance => "off balance", Self::TooMuch => "too much", Self::TooSmall => "too small", Self::Repeats => "the same as before",
        }
    }
}

/// Where a reaction came from: the thumb on the page, a remark, a wish to see it again, vision QA,
/// a new name, or the owner deleting the move.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum From { Page, Talk, Again, Vision, Renamed, Deleted }

/// One sign of what the owner thinks of a move.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Reaction {
    /// In milliseconds, like `made`.
    pub at: u64,
    pub good: bool,
    pub from: From,
    /// Only for a bad one, and only when they said why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<Reason>,
}

impl Reaction {
    fn new(good: bool, from: From, reason: Option<Reason>) -> Self { Self { at: now(), good, from, reason } }

    /// From -1 to 1, below 0 is dislike. A click is sure. The rest may be about something else.
    fn weight(&self) -> f64 {
        let w = match self.from { From::Page => 1.0, From::Talk => 0.8, From::Again => 0.7, From::Vision => 0.55, From::Renamed | From::Deleted => 0.5 };
        if self.good { w } else { -w }
    }
}

/// A move with what her owner thought of it, for learning from it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Judged {
    /// The description it was made from.
    pub about: String,
    pub seconds: f64,
    /// How it was made. Moves without a record are never judged.
    pub record: Record,
    pub reactions: Vec<Reaction>,
}

impl Judged {
    /// Above 0: they liked it. What they said later about the same move adds up.
    pub fn liking(&self) -> f64 { self.reactions.iter().map(Reaction::weight).sum() }
    /// When the last reaction came, in milliseconds. 0 without any.
    pub fn newest(&self) -> u64 { self.reactions.iter().map(|r| r.at).max().unwrap_or(0) }
    /// Every reason that was given, each once.
    pub fn reasons(&self) -> Vec<Reason> {
        let mut out = vec![];
        for r in self.reactions.iter().filter_map(|r| r.reason) { if !out.contains(&r) { out.push(r); } }
        out
    }
    /// Only text-to-pose moves can be tried again, never raw video captures or talks with someone under 18.
    fn usable(&self) -> bool {
        self.record.poses.is_some()
            && self.record.prompt != "rtmw3d_imitate"
            && !self.about.starts_with("Imitated from screen")
            && !self.about.starts_with("Copied from screen:")
            && !self.record.declined
            && !self.record.private
            && !too_far(&self.about)
            && self.liking().abs() >= 0.3 - 1e-6
    }
}

/// One time that a move was on stage.
#[derive(Clone)]
pub(super) struct Show {
    /// None for a big built-in move: a comment may be about that one.
    name: Option<String>,
    began: Instant,
    seconds: f64,
    /// What they had asked for. One word of `MOVES`, and only in memory.
    asked: Option<&'static str>,
    /// A remark was already counted for this show, so the next one is about something else.
    judged: bool,
}

impl Show {
    pub(super) fn renamed(&mut self, old: &str, new: &str) { if self.name.as_deref() == Some(old) { self.name = Some(new.into()); } }
}

fn now() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64 }

impl Library {
    /// Notes that a move went on stage. The last 8 shows are kept.
    pub(super) fn began(&mut self, name: &str, asked: Option<&'static str>, at: Instant) {
        let own = self.moves.iter().find(|m| m.name == name);
        // Nods and other small gestures come with nearly every line.
        if own.is_none() && !matches!(name, "wave" | "bow" | "stretch" | "victory" | "cheer" | "slump" | "dance") { return; }
        let show = Show { name: own.map(|m| m.name.clone()), began: at, seconds: own.map_or(3.0, |m| m.seconds), asked, judged: false };
        self.shows.push(show);
        if self.shows.len() > 8 { self.shows.remove(0); }
    }

    /// The show that something said now, over `spoken` seconds, can only be about.
    fn meant(&self, spoken: f64, now: Instant) -> Option<usize> {
        let ago = |s: &Show| now.saturating_duration_since(s.began).as_secs_f64();
        // One that began while they spoke is not what they talk about.
        let at = self.shows.iter().rposition(|s| ago(s) >= spoken)?;
        let s = &self.shows[at];
        (ago(s) >= spoken + EARLY && ago(s) - spoken <= s.seconds + LATE && !s.judged && s.name.as_ref().is_some_and(|n| self.has(n))).then_some(at)
    }

    /// Something the owner said. Gives back the move it was about, if any.
    pub(super) fn comment(&mut self, text: &str, now: Instant) -> Option<String> {
        let spoken = text.split_whitespace().count() as f64 * WORD;
        let at = self.meant(spoken, now)?;
        let show = &self.shows[at];
        let name = show.name.clone()?;
        let about = self.moves.iter().find(|m| m.name == name)?.about.to_lowercase();
        let (good, from, reason) = match judge(text, show.asked.is_some()) {
            Some((good, reason)) => (good, if good && said_again(text) { From::Again } else { From::Talk }, reason),
            None => { let good = asked_again(text, show.asked, &about)?; (good, if good { From::Again } else { From::Talk }, (!good).then_some(Reason::WrongMove)) }
        };
        self.shows[at].judged = true;
        self.react(&name, Reaction::new(good, from, reason)).ok()?;
        Some(name)
    }

    /// Adds a reaction and saves the move.
    fn react(&mut self, name: &str, r: Reaction) -> Result<(), String> {
        let at = self.moves.iter().position(|m| m.name == name).ok_or("There is no such move.")?;
        let mut made = self.moves[at].clone();
        // The newest click on a thumb takes the place of the one before.
        if r.from == From::Page { made.reactions.retain(|o| o.from != From::Page); }
        if r.from == From::Vision { made.reactions.retain(|o| o.from != From::Vision); }
        made.reactions.push(r);
        if made.reactions.len() > MAX_REACTIONS { made.reactions.remove(0); }
        self.write(&made, None)?;
        self.moves[at] = made;
        Ok(())
    }

    /// Records the latest automated Vision QA verdict on a custom move.
    pub(super) fn vision_grade(&mut self, name: &str, good: bool, reason: Option<Reason>) -> Result<(), String> {
        self.react(name, Reaction::new(good, From::Vision, reason.filter(|_| !good)))
    }

    /// The thumb on the page. None takes it away.
    pub(super) fn thumb(&mut self, name: &str, good: Option<bool>, reason: Option<Reason>) -> Result<(), String> {
        if let Some(good) = good { return self.react(name, Reaction::new(good, From::Page, reason.filter(|_| !good))); }
        let at = self.moves.iter().position(|m| m.name == name).ok_or("There is no such move.")?;
        let mut made = self.moves[at].clone();
        made.reactions.retain(|o| o.from != From::Page);
        self.write(&made, None)?;
        self.moves[at] = made;
        Ok(())
    }

    /// Whoever gives a move a name wants to see it again.
    pub(super) fn named(made: &mut Move) {
        if !made.reactions.iter().any(|r| r.from == From::Renamed) { made.reactions.push(Reaction::new(true, From::Renamed, None)); }
    }

    /// Before a move goes: what they thought of it stays. `by_owner` is false when it only makes room.
    pub(super) fn remember(&self, at: usize, by_owner: bool) {
        let m = &self.moves[at];
        let Some(record) = m.record.clone() else { return };
        let mut gone = Judged { about: m.about.clone(), seconds: m.seconds, record, reactions: m.reactions.clone() };
        // Throwing out one they liked is tidying up.
        if by_owner && gone.liking() <= 0.0 { gone.reactions.push(Reaction::new(false, From::Deleted, None)); }
        if gone.reactions.is_empty() { return; }
        let mut all = self.gone();
        all.push(gone);
        let extra = all.len().saturating_sub(MAX_GONE);
        let saved = serde_json::to_vec(&all[extra..]).map_err(anyhow::Error::from).and_then(|b| crate::mumble::write_private(&self.dir.join(GONE), &b));
        if let Err(e) = saved { eprintln!("Could not note a reaction to a move: {e:#}"); }
    }

    /// The moves that are gone. An unreadable file counts as empty.
    fn gone(&self) -> Vec<Judged> { std::fs::read(self.dir.join(GONE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default() }

    /// Every move with a usable opinion on it, also those that are gone, the last judged one last.
    pub(super) fn judged(&self) -> Vec<Judged> {
        let here = self.moves.iter().filter(|m| !m.looped).filter_map(|m| Some(Judged { about: m.about.clone(), seconds: m.seconds, record: m.record.clone()?, reactions: m.reactions.clone() }));
        let mut all: Vec<Judged> = self.gone().into_iter().chain(here).filter(Judged::usable).collect();
        all.sort_by_key(Judged::newest);
        all
    }

    /// Someone turns out to be under 18: what she did in the last hours was in front of them too.
    pub(super) fn keep_private(&mut self) {
        let since = now().saturating_sub(6 * 3600 * 1000);
        for at in 0..self.moves.len() {
            if self.moves[at].made < since || self.moves[at].record.is_none() { continue; }
            if let Some(r) = self.moves[at].record.as_mut() { r.private = true; }
            if let Err(e) = self.write(&self.moves[at], None) { eprintln!("{e}"); }
        }
    }

    /// The thumbs the owner set, and the move that was on stage last.
    pub(super) fn thumbs(&self) -> (Value, Value) {
        let thumbs: Map<String, Value> = self.moves.iter()
            .filter_map(|m| m.reactions.iter().rfind(|r| r.from == From::Page).map(|r| (m.name.clone(), json!({ "good": r.good, "reason": r.reason })))).collect();
        let last = self.shows.iter().rev().filter_map(|s| s.name.as_deref()).find(|n| self.has(n));
        (thumbs.into(), json!(last))
    }
}

/// Words of a comment on a move. A sentence with any other word is about something else.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Word {
    Filler,
    /// "that", "it": points at what just happened.
    That,
    This,
    You,
    /// "move", "twirl", "arms": it can only be about her body.
    Body,
    /// "too", "a bit", "so".
    Degree,
    Less,
    Not,
    /// "again", "one more".
    Again,
    /// "like", "love", "nice": praise that fits anything.
    Praise,
    /// "cute", "smooth": praise for how something looks.
    Looks,
    Bad(Option<Reason>),
    /// Bad only with a degree or a word for the move: "fast" alone may be praise for a quick answer.
    Pace(Reason),
    /// "slower": an order, which may be about how she talks.
    Change(Reason),
    Wish,
    Question,
}

/// The sort of a word, or `None` when it has no place in a comment on a move.
fn word(w: &str) -> Option<Word> {
    use Reason::*;
    use Word::*;
    if MOVES.contains(&w) || w.strip_suffix('s').is_some_and(|s| MOVES.contains(&s)) { return Some(if matches!(w, "tease" | "shocked" | "bored" | "peace" | "heart") { return None } else { Body }); }
    Some(match w {
        "move" | "moves" | "moved" | "moving" | "movement" | "movements" | "motion" | "motions" | "animation" | "animations" | "gesture" | "arm" | "arms" | "hand" | "hands" | "leg" | "legs" | "foot" | "feet" | "hips" | "hip"
            | "body" | "knee" | "knees" | "hair" | "flip" | "head" | "tilt" | "kick" | "shoulders" | "shoulder" | "dancing" | "spinning" | "spun" | "twirled" | "twirling" | "danced" | "waved" | "waving" | "jumped" | "posing" | "bowed" | "swaying" | "turned" | "hopping" | "balance" => Body,
        "that" | "that's" | "thats" | "it" | "it's" | "its" | "those" => That,
        "this" | "these" => This,
        "you" | "you're" | "youre" | "u" => You,
        "too" | "so" | "way" | "bit" | "little" | "lil" | "super" | "kinda" | "kind" | "sort" | "sorta" | "much" | "slightly" | "tad" | "really" | "very" | "pretty" | "extremely" | "quite" | "rather" | "somewhat" => Degree,
        "less" => Less,
        "not" | "isn't" | "wasn't" | "don't" | "didn't" | "doesn't" | "dont" | "didnt" | "wasnt" | "never" | "weren't" | "aren't" | "can't" | "nope" | "no" | "nah" => Not,
        "again" | "another" | "more" | "once" | "encore" | "repeat" => Again,
        "nice" | "good" | "great" | "like" | "liked" | "love" | "loved" | "perfect" | "awesome" | "amazing" | "cool" | "best" | "better" | "sweet" | "lovely" | "fire" | "incredible" | "favorite" | "favourite" | "impressive" | "enjoyed" | "fun" | "natural" | "fantastic" | "excellent" => Praise,
        "cute" | "cutest" | "cutie" | "adorable" | "hot" | "sexy" | "naughty" | "beautiful" | "gorgeous" | "elegant" | "graceful" | "smooth" | "smoother" | "charming" | "funny" | "hilarious" | "sassy" | "fluid" | "precious" => Looks,
        "stiff" | "stiffer" | "stiffly" | "robotic" | "robot" | "wooden" | "loosen" | "rigid" | "mechanical" | "frozen" | "statue" | "mannequin" | "puppet" => Bad(Some(Stiff)),
        "jerky" | "janky" | "choppy" | "twitchy" | "glitchy" | "jittery" | "shaky" | "snappy" | "jolting" | "abrupt" => Bad(Some(Jerky)),
        "wobbly" | "unbalanced" | "floating" | "floaty" | "tipping" | "toppling" | "sliding" | "falling" | "fell" => Bad(Some(OffBalance)),
        "clipping" => Bad(None),
        "bad" | "awful" | "ugly" | "terrible" | "horrible" | "weird" | "creepy" | "cringe" | "cringy" | "cringey" | "hate" | "hated" | "worse" | "worst" | "gross" | "meh" | "awkward" | "clunky" | "unnatural" | "sucked" | "sucks" | "off" | "broken" | "boring" | "ew" | "eww" | "yikes" | "lame" | "clumsy" | "mid" | "ugh" => Bad(None),
        "wrong" => Bad(Some(WrongMove)),
        "rushed" | "hectic" | "frantic" | "hasty" => Bad(Some(TooFast)),
        "sluggish" => Bad(Some(TooSlow)),
        "fast" | "quick" | "quickly" | "speedy" => Pace(TooFast),
        "slow" | "slowly" => Pace(TooSlow),
        "big" | "exaggerated" | "wild" | "over" => Pace(TooMuch),
        "small" | "tiny" | "subtle" => Pace(TooSmall),
        "slower" | "calmer" => Change(TooFast),
        "faster" | "quicker" => Change(TooSlow),
        "smaller" | "subtler" => Change(TooMuch),
        "bigger" => Change(TooSmall),
        "please" | "should" | "could" | "make" | "try" | "need" | "needs" | "can" | "wanna" | "want" | "would" | "stop" => Wish,
        "what" | "why" | "how" | "when" | "where" | "who" | "which" => Question,
        "was" | "is" | "were" | "are" | "be" | "looked" | "looks" | "look" | "looking" | "felt" | "feels" | "feel" | "seemed" | "seems" | "a" | "an" | "the" | "of" | "just" | "still" | "actually" | "honestly" | "omg" | "oh" | "ok" | "okay" | "haha"
            | "hahaha" | "lol" | "lmao" | "wow" | "aww" | "aw" | "awww" | "hey" | "nova" | "girl" | "i" | "me" | "my" | "your" | "and" | "but" | "for" | "at" | "in" | "to" | "got" | "hmm" | "um" | "uh" | "now" | "tho" | "though" | "one" | "all" | "do" | "did" | "doing" | "does" | "done"
            | "damn" | "yes" | "yeah" | "yep" | "yo" | "time" | "there" | "well" | "bro" | "dude" | "god" | "there's" | "with" | "have" | "ever" | "seen" | "i've" | "something" | "else" | "different" | "other" | "asked" | "meant" | "said" | "i'm" | "same" | "always" | "ha" | "than" | "last" | "before" | "ooh" | "enough"
            | "enjoy" | "that'll" | "part" | "end" | "beginning" | "ngl" | "silly" | "up" | "down" | "went" | "through" | "next" | "whoa" | "woah" => Filler,
        _ => return None,
    })
}

/// "No, I said twirl" and "do another twirl": the same request once more, with a sign of which of the two it is.
fn asked_again(text: &str, asked: Option<&'static str>, about: &str) -> Option<bool> {
    let new = wanted_move(text.rsplit_once(" said ").map_or(text, |(_, order)| order))?;
    let kin = |a: &str, b: &str| { let turn = |w: &str| matches!(w, "twirl" | "spin" | "turn"); a == b || (turn(a) && turn(b)) };
    let same = match asked {
        Some(old) => kin(new, old),
        None => about.split(|c: char| !c.is_alphabetic()).any(|w| kin(new, w) || w.strip_suffix('s').is_some_and(|w| kin(new, w))),
    };
    if !same { return None; }
    let words = words(text);
    let any = |list: &[&str]| words.iter().any(|w| list.contains(&w.as_str()));
    if any(&["no", "nope", "nah", "said", "properly", "actual", "actually", "real", "proper", "asked", "right"]) { return Some(false); }
    // The bare same words may mean "I liked it" or "you did not do it", so they do not count.
    any(&["again", "another", "more", "encore"]).then_some(true)
}

/// They ask for it once more.
fn said_again(text: &str) -> bool { words(text).iter().any(|w| matches!(w.as_str(), "again" | "more" | "encore" | "another" | "repeat")) }

/// Lower case words. An apostrophe inside a word stays.
fn words(text: &str) -> Vec<String> {
    text.to_lowercase().replace('\u{2019}', "'").split(|c: char| !c.is_alphanumeric() && c != '\'').map(|w| w.trim_matches('\'').to_string()).filter(|w| !w.is_empty()).collect()
}

/// Whether the text judges the move that was just shown: good or bad, and why. `asked` is whether they had asked for it.
pub(super) fn judge(text: &str, asked: bool) -> Option<(bool, Option<Reason>)> {
    let mut found: Option<(bool, Option<Reason>)> = None;
    let mut rest = text;
    while !rest.trim().is_empty() {
        let end = rest.find(['.', '!', '?', ';', '\n']).unwrap_or(rest.len());
        let (part, mark) = (&rest[..end], rest[end..].chars().next());
        rest = rest.get(end + 1..).unwrap_or("");
        match sentence(&words(part), mark == Some('?'), asked) {
            Heard::Nothing => (),
            // What follows may point at that other thing.
            Heard::Other => break,
            Heard::Judged(good, reason) => found = Some(match found {
                Some((false, why)) => (false, why.or(reason.filter(|_| !good))),
                Some((true, _)) | None => (good, reason),
            }),
        }
    }
    found
}

/// The sentence has a question mark or a question word.
fn is_question(mark: bool, said: &[String]) -> bool { mark || said.iter().any(|w| word(w) == Some(Word::Question)) }

/// What one sentence says about a move. `Other`: it is about something else.
#[derive(Debug, PartialEq)]
enum Heard { Nothing, Other, Judged(bool, Option<Reason>) }

/// Reads one sentence. Fixed sayings come first, then the sort of every word decides. One unknown
/// word is enough to make it about something else: a missed remark costs less than a wrong one.
fn sentence(said: &[String], question: bool, asked: bool) -> Heard {
    use Word::*;
    let text = format!(" {} ", said.join(" "));
    let has = |s: &str| text.contains(&format!(" {s} "));
    let any = |list: &[&str]| list.iter().any(|s| has(s));
    if said.is_empty() { return Heard::Nothing; }
    if said.len() > 14 { return Heard::Other; }
    let wrong = |r| Heard::Judged(false, Some(r));
    // Whole sayings first: their words mean something else one by one.
    if any(&["not that one", "not that move", "not this one", "not that", "wrong move", "wrong one", "not what i asked", "not what i asked for", "not what i meant", "not what i wanted", "isn't what i asked for", "wasn't what i asked for", "different move", "something else", "don't do that"])
        && said.iter().all(|w| word(w).is_some() || matches!(w.as_str(), "wanted" | "pick" | "please")) && !any(&["not that bad", "not that good", "not that fast", "not that slow", "not that stiff"]) { return wrong(Reason::WrongMove); }
    if any(&["off balance", "fell over", "fall over", "falling over", "lost balance", "lost your balance", "losing your balance", "tipped over", "tip over"]) && !any(&["didn't", "not", "never"])
        && said.iter().all(|w| word(w).is_some() || matches!(w.as_str(), "almost" | "nearly" | "lost" | "losing" | "fall" | "gonna" | "about" | "tipped" | "tip")) { return wrong(Reason::OffBalance); }
    if any(&["too much", "over the top"]) && !any(&["not", "never"]) && said.iter().all(|w| word(w).is_some() || w == "top") { return wrong(Reason::TooMuch); }
    if any(&["same move again", "same move", "that move again", "always the same", "the same again", "not again", "not that again", "same thing again"]) && (has("always") || !any(&["do", "please", "show", "that move again"])) && said.iter().all(|w| word(w).is_some() || w == "thing") { return wrong(Reason::Repeats); }
    let repeat = any(&["do that again", "do it again", "do that one again", "do that move again", "do that one more time", "do it one more time", "do that once more", "show me that again", "one more time", "once more", "see that again", "that again", "that move again", "more of that", "do another one", "do another"])
        // "Do that spin again".
        || has("again") && any(&["do that", "do the"]) && !any(&["don't", "not", "never"]) && said.iter().any(|w| word(w) == Some(Body));
    let body = said.iter().any(|w| word(w) == Some(Body));
    if body && any(&["slow down", "calm down"]) && said.iter().all(|w| word(w).is_some() || w == "calm") { return wrong(if has("calm down") { Reason::TooMuch } else { Reason::TooFast }); }
    // "That wasn't a twirl".
    if said.len() <= 7 && said.windows(3).any(|w| word(&w[0]) == Some(Not) && matches!(w[1].as_str(), "a" | "an" | "the") && MOVES.contains(&w[2].as_str())) && said.iter().all(|w| word(w).is_some()) && !is_question(question, said) { return wrong(Reason::WrongMove); }
    let mut kinds = vec![];
    for w in said {
        match word(w) {
            Some(k) => kinds.push(k),
            None if repeat && matches!(w.as_str(), "show" | "see" | "let" | "let's") => kinds.push(Filler),
            None => return Heard::Other,
        }
    }
    let is = |k: Word| kinds.contains(&k);
    let clear = is(That) || is(Body);
    let judges = |k: &Word| matches!(k, Praise | Looks | Bad(_) | Pace(_) | Change(_));
    // "You are so cute" is about her, "you look cute" about her clothes. "You looked stiff" is about how she moved.
    if is(You) && !clear && !has("looked") && !repeat && kinds.iter().any(judges) { return Heard::Other; }
    // "This is too fast" is what people say about what they are doing themselves.
    if is(This) && !is(Body) { return Heard::Other; }
    // "I moved too fast" is about themselves.
    let mine = said.windows(2).any(|w| w[0] == "i" && !matches!(w[1].as_str(), "like" | "love" | "liked" | "loved" | "hate" | "hated" | "enjoyed" | "don't" | "dont" | "didn't" | "didnt" | "do" | "did" | "really" | "just" | "actually" | "honestly" | "still" | "want" | "wanna" | "need" | "would" | "asked" | "meant" | "said" | "see"));
    if mine || has("i'm") || has("my") && !has("oh my god") && !has("oh my") { return Heard::Other; }
    // "Why are your arms so stiff" is no real question.
    let grumble = said[0] == "why" && is(Body) && kinds.iter().any(|k| matches!(k, Bad(_)));
    if is(Question) && !grumble || (question && !grumble && !repeat) { return Heard::Other; }
    let ordered = kinds.iter().any(|k| *k == Wish);
    let (mut good, mut bad): (bool, Option<Option<Reason>>) = (false, None);
    let mut fault = |r: Option<Reason>| bad = Some(bad.flatten().or(r));
    for (i, k) in kinds.iter().enumerate() {
        let before = &kinds[i.saturating_sub(4)..i];
        let from = before.iter().rposition(judges).map_or(0, |n| n + 1);
        let before = &before[from..];
        let not = before.contains(&Not);
        let strong = before.contains(&Degree) || before.contains(&Less);
        match *k {
            // "could be better", "needs to be smoother", "more natural please"
            Praise | Looks if ordered && (has("better") || has("smoother") || has("more")) && !repeat => fault(None),
            Praise | Looks if not => if has("not only") { good = true } else { fault(None) },
            // "Better" and "cool" are said about anything, so they need a sign that a move is meant.
            Praise if is(Body) || asked || repeat => good = true,
            // "like a robot" is no praise.
            Praise if said[i] == "like" => (),
            Praise => return if clear || kinds.len() <= 3 { Heard::Other } else { Heard::Nothing },
            Looks => good = true,
            Bad(_) if not => good = true,
            // "Less stiff" is an order, "that was less stiff" is praise.
            Bad(_) if before.contains(&Less) && any(&["was", "looked", "is", "that's"]) => good = true,
            Bad(r) => fault(r),
            // "Not so fast" and "that wasn't too slow" can mean either.
            Pace(_) if not => return Heard::Other,
            Pace(r) if strong && (clear || kinds.iter().all(|k| matches!(k, Degree | Pace(_) | Filler | Looks | Praise))) => fault(Some(r)),
            Pace(_) if repeat || is(Body) && strong => (),
            Pace(_) => return Heard::Other,
            Change(r) if repeat || is(Body) || any(&["do it", "do that"]) || (asked && !is(You)) => fault(Some(r)),
            Change(_) => return Heard::Other,
            _ => (),
        }
    }
    // "No no no" or "stop" alone says nothing about which thing was wrong.
    match (bad, good || repeat) {
        (Some(r), _) => Heard::Judged(false, r),
        (None, true) if repeat && is(Not) => wrong(Reason::WrongMove),
        (None, true) => Heard::Judged(true, None),
        (None, false) => Heard::Nothing,
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{building, vrma, with_job};
    use super::*;
    use Reason::*;

    #[test]
    fn comments_on_a_move_are_understood() {
        let bad = |r| Some((false, Some(r)));
        const GOOD: Option<(bool, Option<Reason>)> = Some((true, None));
        for (text, want) in [
            ("cute", GOOD), ("aww that was so cute!", GOOD), ("omg that was adorable", GOOD), ("ok that was really smooth", GOOD), ("haha that was hilarious", GOOD),
            ("do that again", GOOD), ("Can you do that again?", GOOD), ("one more time please", GOOD), ("nice twirl", GOOD), ("I love that move", GOOD), ("that wasn't bad at all", GOOD),
            ("oh my god Nova. That was so cute. What are we playing today?", GOOD), ("that was a really good spin", GOOD), ("that looked way less stiff", GOOD),
            ("too fast", bad(TooFast)), ("that was way too fast", bad(TooFast)), ("a bit too quick, nova", bad(TooFast)), ("cute, but too fast", bad(TooFast)), ("it looked kinda rushed", bad(TooFast)), ("do that again but slower", bad(TooFast)),
            ("that spin was too slow", bad(TooSlow)), ("that was a little slow", bad(TooSlow)), ("slow down with the moves", bad(TooFast)), ("could you do it a bit slower", bad(TooFast)), ("calm down with the arms", bad(TooMuch)), ("why are your arms so stiff", bad(Stiff)), ("that wasn't a twirl", bad(WrongMove)), ("you always do the same move", bad(Repeats)), ("show me that move again", GOOD), ("ngl that hair flip was hot", GOOD), ("do that spin again", GOOD), ("the head tilt was cute", GOOD), ("way too stiff in the shoulders", bad(Stiff)), ("move slower", bad(TooFast)), ("don't move like that", Some((false, None))),
            ("that was stiff", bad(Stiff)), ("you looked like a robot", bad(Stiff)), ("your arms are so stiff", bad(Stiff)), ("less stiff please", bad(Stiff)), ("it's kind of robotic", bad(Stiff)), ("hmm, that looked pretty wooden", bad(Stiff)),
            ("that was so jerky", bad(Jerky)), ("the movement is choppy", bad(Jerky)),
            ("not that one", bad(WrongMove)), ("no, not that one!", bad(WrongMove)), ("wrong move", bad(WrongMove)), ("that's not what I asked for", bad(WrongMove)), ("don't do that again", bad(WrongMove)), ("no do a different move", bad(WrongMove)),
            ("you almost fell over", bad(OffBalance)), ("that looked off balance", bad(OffBalance)), ("your feet are sliding", bad(OffBalance)),
            ("that was too much", bad(TooMuch)), ("that move was too small", bad(TooSmall)), ("the same move again", bad(Repeats)),
            ("that looked weird", Some((false, None))), ("I don't like that move", Some((false, None))), ("that was not cute", Some((false, None))), ("eww that was cringe", Some((false, None))), ("that twirl could be better", Some((false, None))),
        ] { assert_eq!(judge(text, false), want, "{text:?}"); }
        // Plain praise fits anything, so it counts only right after a move they asked for.
        for text in ["nice", "that was perfect", "I like that", "good girl", "better"] { assert_eq!((judge(text, false), judge(text, true)), (None, GOOD), "{text:?}"); }
        assert_eq!((judge("slower please", false), judge("slower please", true)), (None, bad(TooFast)));
    }

    #[test]
    fn what_only_looks_like_a_comment_is_left_alone() {
        for text in ["this game is too fast", "this is way too fast", "that boss was too fast", "you talk too fast", "my internet is so slow today", "the enemy looks cute", "you are so cute", "you look cute in that dress", "that song is stiff competition",
            "was that too fast?", "why is it so jerky", "how fast was that", "that was fast", "I moved too fast there", "say that again", "what was that again", "do you like that", "I hate mondays", "my wrist is stiff", "that joke was bad", "nice shot", "slow down", "slower please",
            "that's not too bad for a beginner boss", "okay", "haha yeah", "no", "stop", "I love that game", "that cat was adorable", "not so fast", "I want to dance better than that guy", "we lost the balance patch", "the driver was too slow and too stiff", "that round was too fast", "the mouse feels jerky", "that movie was boring", "it's too fast for me, I can't aim", "jump again, I missed the platform", "that was a bad call", "your voice is cute", "that answer was too slow", "too slow, I died", "he moves too fast", "my arms are so stiff", "that dance in fortnite is cute", "that jump was too fast in the game", "that's a good question", "try again", "oh no not again with the lag",
            "The lag is back. That was so jerky", "she said that was cute", "again", ""] {
            assert_eq!(judge(text, false), None, "{text:?}");
        }
        for text in ["this game is too fast", "that boss was awful", "you talk too fast", "was that good?", "I love that game"] { assert_eq!(judge(text, true), None, "{text:?}"); }
    }

    /// A library with one move that was on stage `ago` seconds ago, and the time now.
    fn shown(dir: &std::path::Path, about: &str, asked: Option<&'static str>, ago: f64) -> (Library, Instant) {
        let mut lib = building(dir, about);
        lib.job.as_mut().unwrap().spec = read_poses("3 happy easy\n1 lh waist\n2 tn 180", None).unwrap();
        let name = lib.keep(1, &vrma()).unwrap().name;
        let began = Instant::now();
        lib.began(&name, asked, began);
        (lib, began + Duration::from_secs_f64(ago))
    }

    #[test]
    fn a_comment_goes_to_the_one_move_it_can_be_about() {
        let dir = || tempfile::tempdir().unwrap();
        let tmp = dir();
        let (mut lib, now) = shown(tmp.path(), "slow turn", None, 5.0);
        assert_eq!(lib.comment("that was too fast", now).as_deref(), Some("slow_turn"));
        assert_eq!(lib.comment("that was cute", now), None, "one comment for each show");
        let saved = Library::open(tmp.path().into()).moves[0].reactions.clone();
        assert_eq!(saved.iter().map(|r| (r.good, r.from, r.reason)).collect::<Vec<_>>(), [(false, From::Talk, Some(TooFast))]);
        assert!(!std::fs::read_to_string(lib.path("slow_turn", "json")).unwrap().contains("that was"), "no words are kept");
        // Too late, before it can have been seen, and with something else in between.
        for (ago, counts) in [(1.0, false), (2.5, true), (22.0, true), (30.0, false)] {
            let tmp = dir();
            let (mut lib, now) = shown(tmp.path(), "slow turn", None, ago);
            assert_eq!(lib.comment("that was cute", now).is_some(), counts, "{ago}");
        }
        let tmp = dir();
        let (mut lib, now) = shown(tmp.path(), "slow turn", None, 9.0);
        lib.began("nod", None, now - Duration::from_secs(3));
        lib.began("dance", None, now - Duration::from_secs(3));
        assert_eq!(lib.comment("that was cute", now), None, "it may be about the built-in dance");
        let tmp = dir();
        let (mut lib, now) = shown(tmp.path(), "slow turn", None, 9.0);
        with_job(&mut lib, "hop");
        let other = lib.keep(1, &vrma()).unwrap().name;
        lib.began(&other, None, now - Duration::from_millis(300));
        assert_eq!(lib.comment("that was cute", now).as_deref(), Some("slow_turn"), "the new one began while they spoke");
    }

    #[test]
    fn only_the_confirmed_owner_can_comment() {
        use crate::evolve::friction::{who, Who};
        use crate::speaker_id::SpeakerTag;
        let voice = |similarity| SpeakerTag::owner_mic("Host", similarity);
        let call = SpeakerTag { channel: "discord".into(), ..SpeakerTag::owner_typed("Host") };
        for (tag, owner) in [(SpeakerTag::owner_typed("Host"), true), (voice(Some(0.6)), true), (voice(None), false), (voice(Some(0.1)), false), (SpeakerTag::guest_mic(), false), (call, false)] {
            assert_eq!(who(&json!(tag), 0.3) == Who::Owner, owner, "{tag:?}");
        }
    }

    #[test]
    fn asking_once_more_counts_only_with_a_sign_of_what_is_meant() {
        for (text, asked, want) in [("do another twirl for the chat", Some("twirl"), Some(true)), ("no, I said do a twirl", Some("twirl"), Some(false)), ("do a twirl", Some("twirl"), None), ("do a wave again", Some("twirl"), None), ("spin again for the camera", None, Some(true))] {
            let tmp = tempfile::tempdir().unwrap();
            let (mut lib, now) = shown(tmp.path(), "turns once on her toes", asked, 7.0);
            lib.comment(text, now);
            assert_eq!(lib.moves[0].reactions.first().map(|r| r.good), want, "{text:?}");
        }
    }

    #[test]
    fn thumbs_names_and_deleted_moves_are_remembered() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut lib, now) = shown(tmp.path(), "slow turn", None, 5.0);
        assert!(lib.thumb("nothing", Some(true), None).is_err());
        lib.thumb("slow_turn", Some(false), Some(Stiff)).unwrap();
        assert_eq!(lib.thumbs(), (json!({ "slow_turn": { "good": false, "reason": "stiff" } }), json!("slow_turn")));
        assert_eq!((lib.judged()[0].liking(), lib.judged()[0].reasons()), (-1.0, vec![Stiff]));
        lib.thumb("slow_turn", Some(true), Some(Stiff)).unwrap();
        assert_eq!((lib.judged()[0].liking(), lib.judged()[0].reasons()), (1.0, vec![]), "a new click takes the place of the old one");
        lib.thumb("slow_turn", None, None).unwrap();
        assert_eq!((lib.judged(), lib.thumbs().0), (vec![], json!({})));
        lib.rename("slow_turn", "best turn").unwrap();
        lib.rename("best_turn", "my turn").unwrap();
        assert_eq!(lib.judged()[0].liking(), 0.5);
        assert_eq!(lib.thumbs().1, "my_turn");
        lib.comment("that was so stiff", now).unwrap();
        lib.delete("my_turn", true).unwrap();
        // It is gone from her moves, not from what she learned.
        let lib = Library::open(tmp.path().into());
        assert!(lib.moves.is_empty());
        assert_eq!(lib.judged()[0].reactions.iter().map(|r| r.from).collect::<Vec<_>>(), [From::Renamed, From::Talk, From::Deleted]);
        // Making room says nothing about a move.
        let tmp = tempfile::tempdir().unwrap();
        let (mut lib, _) = shown(tmp.path(), "hop", None, 1.0);
        let name = lib.moves[0].name.clone();
        lib.delete(&name, false).unwrap();
        assert!(lib.judged().is_empty());
    }

    #[test]
    fn nothing_is_learned_from_private_refused_or_repeating_moves() {
        let change: [fn(&mut Move); 3] = [|m| m.record.as_mut().unwrap().private = true, |m| m.record.as_mut().unwrap().declined = true, |m| m.looped = true];
        for change in change {
            let tmp = tempfile::tempdir().unwrap();
            let (mut lib, _) = shown(tmp.path(), "slow turn", None, 5.0);
            lib.thumb("slow_turn", Some(true), None).unwrap();
            assert_eq!(lib.judged().len(), 1);
            change(&mut lib.moves[0]);
            assert!(lib.judged().is_empty());
        }
    }
}
