//! How people take her emotes, and what she makes of it.
//!
//! `watch` sees who responds after an emote and what that is worth. The rows it finds are kept
//! (`memory/emotes.rs`) and fade with time. From them comes a soft preference: a short hint in her
//! prompt, and another gesture in place of one that falls flat. The learning run gets only what the
//! owner said plainly, see `Emotes::findings`.
//!
//! Everything in here is a word from a closed list or a number. What people say is read in
//! `words.rs` and goes no further.

mod watch;
mod words;

use crate::evolve::friction::Who as Speaker;
use crate::memory::Memory;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use watch::{From, Watch};
pub(crate) use words::{kind_of, label};

/// The `[emotes]` part of the config.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EmoteConfig {
    /// Notice how people take her emotes, remember it, and lean towards what lands.
    pub enabled: bool,
}

impl Default for EmoteConfig {
    fn default() -> Self { Self { enabled: true } }
}

/// A closed list of words that are also written to the database.
macro_rules! words {
    ($(#[$m:meta])* $name:ident { $($(#[$v:meta])* $x:ident = $key:literal),+ $(,)? }) => {
        $(#[$m])* #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
        #[serde(rename_all = "snake_case")]
        pub(crate) enum $name { $($(#[$v])* $x),+ }
        impl $name {
            pub fn key(self) -> &'static str { match self { $(Self::$x => $key),+ } }
            fn read(s: &str) -> Option<Self> { match s { $($key => Some(Self::$x),)+ _ => None } }
        }
    };
}

words!(/** The kind of moment, as far as code can tell it. */ #[derive(Default)] Moment {
    Greeting = "greeting", Joke = "joke", Comforting = "comforting", Teasing = "teasing", Hype = "hype", #[default] Calm = "calm",
});
// Who responded. `Nobody` stands in the rows about showing an emote and about silence.
words!(Who { Owner = "owner", Others = "others", Nobody = "nobody" });
// `Shown` is no response: it counts how often the emote was there to see.
words!(What {
    Shown = "shown", Liked = "liked", Again = "again", Disliked = "disliked", Stop = "stop", Laugh = "laugh", Cheer = "cheer", TalkedOver = "talked_over", Silence = "silence",
});
words!(/** Whether the response was plainly about the emote, or may have been about her words. */ About { Emote = "emote", Words = "maybe_words" });

impl Moment {
    /// "In moments like this (...)".
    fn words(self) -> &'static str {
        match self { Self::Greeting => "saying hello", Self::Joke => "joking", Self::Comforting => "comforting someone", Self::Teasing => "teasing", Self::Hype => "being hyped", Self::Calm => "talking calmly" }
    }

    /// How a rule about such moments begins, and lines that would lead to one. All of it is invented.
    pub fn rule(self) -> (&'static str, [&'static str; 3]) {
        match self {
            Self::Greeting => ("Saying hello", ["hey nova", "hi nova, I'm back", "good morning nova"]),
            Self::Joke => ("Joking around", ["say something funny about ducks", "that joke about the duck was funny", "roast my playlist"]),
            Self::Comforting => ("", ["", "", ""]),
            Self::Teasing => ("Teasing", ["I bet I'm better at this than you", "that was pure luck and you know it", "I forgot to save the game again"]),
            Self::Hype => ("When it gets hyped", ["we won the whole thing", "that was an insane clutch", "first place, let's go"]),
            Self::Calm => ("In calm talk", ["I had pasta for dinner", "it rains here since this morning", "I cleaned my desk today"]),
        }
    }

    /// What is known before she answers: what they said, the skills it called for, and her mood.
    /// The same guess files the responses and looks them up, so both speak of the same moments.
    pub fn of(said: &str, skills: &[&str], mood: &str, energy: f32) -> Self {
        let low = said.to_lowercase();
        let w: Vec<&str> = low.split(|c: char| !c.is_alphanumeric() && c != '\'').filter(|w| !w.is_empty()).collect();
        let any = |list: &[&str]| w.iter().any(|x| list.contains(x));
        if skills.contains(&crate::evolve::lock::CARE) || any(&["crying", "died", "lonely", "depressed", "heartbroken", "funeral"]) { return Self::Comforting; }
        if w.len() <= 6 && (w.iter().take(2).any(|x| ["hi", "hello", "hey", "heya", "hiya", "yo", "welcome", "goodnight", "bye", "goodbye"].contains(x)) || w.windows(2).any(|p| p[0] == "good" && ["morning", "evening", "night"].contains(&p[1]))) && !any(&["can", "could", "do", "why", "how", "tell", "show"]) { return Self::Greeting; }
        if any(&["joke", "jokes", "joking", "funny", "hilarious", "roast", "pun", "lol", "lmao", "haha", "hahaha", "lmfao"]) { return Self::Joke; }
        if any(&["won", "win", "clutch", "gg", "hype", "hyped", "insane", "pog", "epic", "letsgo"]) || w.windows(2).any(|p| matches!(p[0], "let's" | "lets") && p[1].starts_with("go")) { return Self::Hype; }
        match mood.trim().to_lowercase().as_str() {
            "hyped" | "excited" | "pumped" | "thrilled" | "energetic" => Self::Hype,
            "flirty" | "teasing" | "smug" | "playful" | "cheeky" | "sassy" | "mischievous" | "bratty" | "sarcastic" | "amused" if energy >= 0.4 => Self::Teasing,
            _ => Self::Calm,
        }
    }
}

/// One response to one emote, or that it was shown.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Row {
    pub wall: f64,
    /// "gesture:wave", "face:happy", "kind:twirl" for a move she made up, "move:name" for one the owner named.
    pub emote: String,
    pub moment: Moment,
    pub who: Who,
    pub what: What,
    pub about: About,
    /// 1, or the part of it when several emotes share a response.
    pub n: f64,
}

impl Row {
    /// Reads a row of the database. `None` when a word in it is not known to this version, or a
    /// number makes no sense.
    pub fn read(wall: f64, emote: &str, moment: &str, who: &str, what: &str, about: &str, n: f64) -> Option<Self> {
        if !words::known(emote) || !wall.is_finite() || !(0.0..=1.0).contains(&n) { return None; }
        Some(Self { wall, emote: emote.into(), moment: Moment::read(moment)?, who: Who::read(who)?, what: What::read(what)?, about: About::read(about)?, n })
    }

    /// What it says about the emote, before it fades.
    fn worth(&self) -> f64 {
        let clear = self.about == About::Emote;
        let w = match self.what {
            What::Shown => 0.0,
            What::Liked | What::Again => if clear { 1.0 } else { 0.3 },
            What::Disliked => if clear { -1.0 } else { -0.3 },
            What::Stop => if clear { -1.0 } else { -0.15 },
            What::Laugh => if clear { 0.75 } else { 0.22 },
            What::Cheer => if clear { 0.8 } else { 0.25 },
            What::TalkedOver => -0.1,
            What::Silence => -0.03,
        };
        self.n * w * if self.who == Who::Others { 0.6 } else { 1.0 }
    }
}

/// A response counts half after this many seconds.
const HALF_LIFE: f64 = 30.0 * DAY;
const DAY: f64 = 24.0 * 3600.0;
/// Older rows are down to a sixteenth and get deleted.
const KEEP: f64 = 4.0 * HALF_LIFE;
/// The most rows kept in memory. The oldest go first.
const MAX_ROWS: usize = 20_000;
/// With fewer responses, or weaker ones, nothing changes.
const LEAST_RESPONSES: f64 = 2.8;
const LEAST_EVIDENCE: f64 = 0.65;
/// From this score on, or below the negative of it, an emote has a verdict.
const CLEAR_SCORE: f64 = 0.25;
/// Every so often a resting gesture gets another chance, or nobody could change their mind.
const RETRY: usize = 4;
/// How many emotes the hint names at most.
const MOST_LIKED: usize = 3;
const MOST_RESTING: usize = 2;

/// What people make of an emote: it lands, it should rest, or it is too early to tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Verdict { Lands, Rests, Open }

/// What all responses to one emote come to. Every number has faded with time.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Tally {
    /// How often it was shown.
    pub shown: f64,
    /// Responses other than silence.
    pub responses: f64,
    good: f64,
    bad: f64,
    silent: f64,
    /// How many responses were plainly about the emote.
    clear: f64,
}

impl Tally {
    /// Adds a row, faded to what it is worth at `now`.
    fn add(&mut self, r: &Row, now: f64) {
        let left = 0.5f64.powf((now - r.wall).max(0.0) / HALF_LIFE);
        match r.what {
            What::Shown => self.shown += left,
            What::Silence => self.silent -= r.worth() * left,
            _ => {
                self.responses += r.n * left;
                if r.about == About::Emote { self.clear += r.n * left; }
                let w = r.worth() * left;
                if w >= 0.0 { self.good += w } else { self.bad -= w }
            }
        }
    }

    /// -1 to 1. The 1 below the line pulls it to the middle while there is little to go by.
    fn score(&self) -> f64 { (self.good - self.bad - self.silent.min(0.1)) / (self.good + self.bad + 1.0) }

    /// 0 to 1.
    pub fn sure(&self) -> f64 { let e = self.good + self.bad; e / (e + 2.0) }

    pub fn verdict(&self) -> Verdict {
        if self.responses < LEAST_RESPONSES || self.good + self.bad < LEAST_EVIDENCE { return Verdict::Open; }
        let s = self.score();
        // Silence never tips it: without it the bad has to outweigh the good, too.
        if s >= CLEAR_SCORE { Verdict::Lands } else if s <= -CLEAR_SCORE && self.bad > self.good { Verdict::Rests } else { Verdict::Open }
    }
}

/// What the owner plainly said about one emote in one kind of moment, often enough to act on.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Finding {
    pub emote: String,
    pub moment: Moment,
    pub likes: bool,
    /// How many remarks were on that side, out of how many.
    pub times: (usize, usize),
    /// Unix time of the last one.
    pub newest: f64,
}

impl Finding {
    /// The cue that shows it, when it is one that she can always write.
    pub fn cue(&self) -> Option<String> {
        let (kind, name) = self.emote.split_once(':')?;
        matches!(kind, "gesture" | "face").then(|| format!("{{{kind}:{name}}}"))
    }

    /// Made of our own words only.
    pub fn sentence(&self) -> String {
        format!("{} the {} while {}, {} of {} times that you said something about it.", if self.likes { "You liked" } else { "You did not like" }, label(&self.emote), self.moment.words(), self.times.0, self.times.1)
    }
}

/// Who could see her when she did it. Someone who only hears her cannot react to an emote.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Eyes { pub stage: bool, pub camera: bool, pub vr: bool }

impl Eyes {
    fn now(vr: bool) -> Self { Self { stage: crate::stage::watched(), camera: crate::video::live(), vr } }
    fn any(self) -> bool { self.stage || self.camera || self.vr }
    fn of(self, channel: &str) -> bool {
        match channel { "mumble" => self.camera || self.vr, "discord" => self.vr, _ => self.any() }
    }
}

pub(crate) struct Emotes {
    on: bool,
    /// The avatar is also shown in VR, where everyone near her sees it.
    vr: bool,
    /// Someone under 18 is there: nothing is noticed, kept or used.
    young: AtomicBool,
    watch: Mutex<Watch>,
    rows: Mutex<Vec<Row>>,
    turn: AtomicUsize,
    /// One writer at a time, so that a reset cannot be overtaken by rows from before it.
    saving: tokio::sync::Mutex<()>,
}

/// When the control page last made her do something: that is a test, not part of the talk.
static PAGE: Mutex<Option<f64>> = Mutex::new(None);
pub(crate) fn page_played() { *PAGE.lock().unwrap() = Some(crate::events::now()); }

/// The key of one of her own moves. A made-up one counts under its kind, falling back to `custom`
/// when its description passes safety checks.
pub(crate) fn move_key(name: &str, about: &str, made_up: bool) -> Option<String> {
    let key = if made_up {
        if !words::is_clean(about) { return None; }
        format!("kind:{}", kind_of(about).unwrap_or("custom"))
    } else {
        format!("move:{name}")
    };
    words::known(&key).then_some(key)
}

/// The key of a cue that the avatar acted out.
pub(crate) fn cue_key(cmd: &Value) -> Option<String> {
    let (kind, name) = match cmd["op"].as_str()? { "gesture" => ("gesture", cmd["name"].as_str()?), "expression" => ("face", cmd["emotion"].as_str()?), _ => return None };
    let key = format!("{kind}:{name}");
    if words::known(&key) { return Some(key); }
    let named = format!("move:{name}");
    (kind == "gesture" && words::known(&named)).then_some(named)
}

impl Emotes {
    pub fn new(cfg: &EmoteConfig, vr: bool) -> Self {
        Self { on: cfg.enabled, vr, young: false.into(), watch: Default::default(), rows: Default::default(), turn: Default::default(), saving: Default::default() }
    }

    fn watching(&self) -> bool { self.on && !self.young.load(Ordering::Relaxed) }

    /// Reads what is known from before.
    pub async fn load(&self, mem: &Memory, wall: f64) -> Result<()> {
        let mut rows = mem.emote_rows(wall - KEEP).await?;
        rows.drain(..rows.len().saturating_sub(MAX_ROWS));
        *self.rows.lock().unwrap() = rows;
        Ok(())
    }

    /// Someone under 18 is there, or no longer. True when that is new.
    pub fn set_young(&self, young: bool) -> bool {
        let new = self.young.swap(young, Ordering::Relaxed) != young;
        if young { self.watch.lock().unwrap().clear(); }
        young && new
    }

    /// Takes back the time before someone said they are under 18: they were there already.
    pub async fn forget_since(&self, mem: &Memory, since: f64) -> Result<()> {
        let _one = self.saving.lock().await;
        self.rows.lock().unwrap().retain(|r| r.wall < since);
        mem.forget_emote_rows(since).await
    }

    /// The owner starts over.
    pub async fn reset(&self, mem: &Memory) -> Result<()> {
        let _one = self.saving.lock().await;
        mem.forget_emote_rows(0.0).await?;
        self.rows.lock().unwrap().clear();
        self.watch.lock().unwrap().clear();
        Ok(())
    }

    // ---------- noticing ----------

    /// She begins a reply.
    pub fn begin(&self, moment: Moment, t: f64) { if self.watching() { self.watch.lock().unwrap().begin(moment, t); } }

    pub fn showed(&self, key: &str, t: f64, since: f64) { self.showed_to(key, t, since, Eyes::now(self.vr)); }

    fn showed_to(&self, key: &str, t: f64, since: f64, eyes: Eyes) {
        if self.watching() && eyes.any() && words::known(key) { self.watch.lock().unwrap().showed(key, t, since); }
    }

    /// The avatar did something.
    pub fn avatar(&self, state: &Value, t: f64) {
        if state["allowed"] == true && let Some(key) = cue_key(&state["cmd"]) { self.showed(&key, t, t); }
    }

    pub fn speech_started(&self, t: f64) { if self.watching() { self.watch.lock().unwrap().speech_started(t); } }

    /// `line` is what was said, `written` the same with her voice cues when it is known.
    pub fn speech_ended(&self, t: f64, line: &str, heard: bool, written: &str) {
        let low = format!("{line} {written}").to_lowercase();
        let laughed = ["[laugh", "[chuckle", "[giggle", "[snort", "<laugh", "<chuckle", "haha", "hehe"].iter().any(|s| low.contains(s));
        if self.watching() { self.watch.lock().unwrap().speech_ended(t, line, heard, laughed); }
    }

    fn from(tag: &Value, voice_match: f32) -> From {
        let channel = tag["channel"].as_str().unwrap_or("mic");
        let who = if crate::evolve::friction::who(tag, voice_match) == Speaker::Owner { Who::Owner } else { Who::Others };
        // Names in a chat cost nothing, so the whole chat is one voice.
        let person = if channel == "stream_chat" { "chat".into() } else { tag["id"].as_str().unwrap_or(channel).to_string() };
        From { who, person, mic: !matches!(channel, "mumble" | "discord" | "typed" | "stream_chat") }
    }

    /// Someone said or typed something. `hers` is her own line while it can still echo.
    pub fn said(&self, text: &str, tag: &Value, voice_match: f32, hers: Option<&str>, t: f64) { self.said_by(text, tag, voice_match, hers, t, Eyes::now(self.vr)); }

    fn said_by(&self, text: &str, tag: &Value, voice_match: f32, hers: Option<&str>, t: f64, eyes: Eyes) {
        if !self.watching() { return; }
        let channel = tag["channel"].as_str().unwrap_or("mic");
        // The echo check for replies lets one or two words through. Here they could be praise.
        let spoken = !matches!(channel, "typed" | "stream_chat");
        if spoken && let Some(hers) = hers {
            let bare = |s: &str| s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect::<Vec<_>>();
            let (heard, own) = (bare(text), bare(hers));
            if !heard.is_empty() && heard.len() < 3 && heard.iter().all(|w| own.contains(w)) { return; }
        }
        let from = Self::from(tag, voice_match);
        let saw = eyes.of(channel) || (from.who == Who::Owner && eyes.stage);
        let mut w = self.watch.lock().unwrap();
        if saw { w.said(text, from, !spoken, t); } else { w.someone(t); }
    }

    /// Laughter or cheering was heard.
    pub fn sound(&self, kind: &str, tag: &Value, voice_match: f32, t: f64) { self.sound_by(kind, tag, voice_match, t, Eyes::now(self.vr)); }

    fn sound_by(&self, kind: &str, tag: &Value, voice_match: f32, t: f64, eyes: Eyes) {
        let what = match kind { "laugh" => What::Laugh, "cheer" => What::Cheer, _ => return };
        let from = Self::from(tag, voice_match);
        let channel = tag["channel"].as_str().unwrap_or("mic");
        let saw = eyes.of(channel) || (from.who == Who::Owner && eyes.stage);
        if self.watching() && saw { self.watch.lock().unwrap().sound(what, from, t); }
    }

    /// Her line was stopped. Only a person cutting in is a response.
    pub fn cancelled(&self, event: &Value, voice_match: f32, t: f64) { self.cancelled_by(event, voice_match, t, Eyes::now(self.vr)); }

    fn cancelled_by(&self, event: &Value, voice_match: f32, t: f64, eyes: Eyes) {
        let by = &event["by"];
        if self.watching() && matches!(event["reason"].as_str(), Some("barge_in" | "interject_resume")) && by.is_object() {
            let from = Self::from(by, voice_match);
            let channel = by["channel"].as_str().unwrap_or("mic");
            let saw = eyes.of(channel) || (from.who == Who::Owner && eyes.stage);
            if saw { self.watch.lock().unwrap().cut_off(from, t); }
        }
    }

    /// Call it often. Writes down what became clear since the last time.
    pub async fn settle(&self, mem: &Memory, t: f64, wall: f64, listening: bool, hears: bool) -> Result<()> {
        if !self.watching() { return Ok(()); }
        let rows = {
            let mut w = self.watch.lock().unwrap();
            if let Some(at) = PAGE.lock().unwrap().filter(|at| t - at < 30.0) { w.disturb(at); }
            w.settle(t, wall, listening, hears)
        };
        self.keep(mem, rows).await
    }

    /// Records high-confidence Jev response outcomes for recently shown emotes and moves.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn record_jev_outcome(
        &self,
        mem: &Memory,
        is_owner: bool,
        moment: Moment,
        shown: &[String],
        outcome: &str,
        conf: f64,
        wall: f64,
    ) -> Result<()> {
        if !self.watching() || conf < 0.56 || shown.is_empty() {
            return Ok(());
        }
        let what = match outcome {
            "landed_warm" | "rant_hooked" => What::Liked,
            "fell_flat" | "pushback_friction" | "tuned_out_too_long" => What::Disliked,
            _ => return Ok(()),
        };
        let valid: Vec<&String> = shown.iter().filter(|k| words::known(k)).collect();
        if valid.is_empty() {
            return Ok(());
        }
        let n = (1.0 / valid.len() as f64).clamp(0.2, 1.0);
        let who = if is_owner { Who::Owner } else { Who::Others };
        let rows: Vec<Row> = valid
            .into_iter()
            .map(|emote| Row {
                wall,
                emote: emote.clone(),
                moment,
                who,
                what,
                about: if (emote.starts_with("move:") || emote.starts_with("kind:")) && conf >= 0.68 {
                    About::Emote
                } else {
                    About::Words
                },
                n,
            })
            .collect();
        self.keep(mem, rows).await
    }

    async fn keep(&self, mem: &Memory, rows: Vec<Row>) -> Result<()> {
        if rows.is_empty() { return Ok(()); }
        let _one = self.saving.lock().await;
        if !self.watching() { return Ok(()); }
        {
            let mut all = self.rows.lock().unwrap();
            all.extend(rows.iter().cloned());
            let extra = all.len().saturating_sub(MAX_ROWS);
            all.drain(..extra);
        }
        mem.add_emote_rows(&rows).await
    }

    // ---------- using it ----------

    fn tallies(&self, now: f64, only: Option<Moment>) -> BTreeMap<(Moment, String), Tally> {
        let mut out: BTreeMap<(Moment, String), Tally> = BTreeMap::new();
        for r in self.rows.lock().unwrap().iter().filter(|r| only.is_none_or(|m| r.moment == m)) {
            out.entry((r.moment, r.emote.clone())).or_default().add(r, now);
        }
        out
    }

    /// The hint for her next reply. Empty while there is nothing solid to say.
    pub fn prompt(&self, moment: Moment, wall: f64) -> String {
        if !self.watching() { return String::new(); }
        let recent: Vec<String> = self.watch.lock().unwrap().recent().cloned().collect();
        let mut all: Vec<(f64, Verdict, String)> = self.tallies(wall, Some(moment)).into_iter()
            .filter(|((_, key), _)| usable(key)).map(|((_, key), t)| (t.score(), t.verdict(), key)).collect();
        all.sort_by(|a, b| b.0.abs().total_cmp(&a.0.abs()));
        let cue = |key: &String| match key.split_once(':') { Some(("gesture" | "move", g)) => format!("{{gesture:{g}}}"), Some(("face", f)) => format!("{{face:{f}}}"), Some((_, k)) => format!("a {k}"), None => String::new() };
        // What she did a moment ago is left out, so that no favourite wears off.
        let lands: Vec<String> = all.iter().filter(|x| x.1 == Verdict::Lands && !recent.contains(&x.2)).take(MOST_LIKED).map(|x| cue(&x.2)).collect();
        let rests: Vec<String> = all.iter().filter(|x| x.1 == Verdict::Rests).take(MOST_RESTING).map(|x| cue(&x.2)).collect();
        if lands.is_empty() && rests.is_empty() { return String::new(); }
        let mut s = format!("\n## How your body cues land (while {})\n", moment.words());
        if !lands.is_empty() { s.push_str(&format!("People enjoyed: {}.\n", lands.join(", "))); }
        if !rests.is_empty() { s.push_str(&format!("Give these a rest: {}.\n", rests.join(", "))); }
        s + "Only a hint: use one when it fits the words, vary, and never talk about it.\n"
    }

    /// The gesture that code picked for a line, or another one when it falls flat in this kind of moment.
    pub fn choose(&self, name: &'static str, other: impl Fn(&str) -> &'static str, wall: f64) -> &'static str {
        if !self.watching() { return name; }
        let Some(moment) = self.watch.lock().unwrap().moment() else { return name };
        let all = self.tallies(wall, Some(moment));
        let rests = |g: &str| all.get(&(moment, format!("gesture:{g}"))).is_some_and(|t| t.verdict() == Verdict::Rests);
        if !rests(name) || self.turn.fetch_add(1, Ordering::Relaxed) % RETRY == RETRY - 1 { return name; }
        let mut g = name;
        for _ in 0..3 { g = other(g); if !rests(g) { return g; } }
        name
    }

    /// What the owner said plainly and more than twice, the newest first. No laughter, nothing from
    /// anyone else, and nothing about comforting: this may lead to a change of her files.
    pub fn findings(&self) -> Vec<Finding> {
        let mut by: BTreeMap<(Moment, String), (usize, usize, f64, f64, f64)> = BTreeMap::new();
        if !self.watching() { return vec![]; }
        for r in self.rows.lock().unwrap().iter().filter(|r| r.who == Who::Owner && r.about == About::Emote && r.moment != Moment::Comforting && r.n > 0.0) {
            let good = match r.what { What::Liked | What::Again => true, What::Disliked | What::Stop => false, _ => continue };
            let x = by.entry((r.moment, r.emote.clone())).or_default();
            if good {
                x.0 += 1;
                x.2 += r.n;
            } else {
                x.1 += 1;
                x.3 += r.n;
            }
            x.4 = x.4.max(r.wall);
        }
        let mut out: Vec<Finding> = by.into_iter().filter_map(|((moment, emote), (good_c, bad_c, good_w, bad_w, newest))| {
            let likes = good_w >= bad_w;
            let (most_c, most_w) = if likes { (good_c, good_w) } else { (bad_c, bad_w) };
            let total_w = good_w + bad_w;
            let total_c = good_c + bad_c;
            (most_c >= 3 && most_w >= 1.5 - 1e-6 && most_w * 4.0 >= total_w * 3.0 - 1e-6)
                .then_some(Finding { emote, moment, likes, times: (most_c, total_c), newest })
        }).collect();
        out.sort_by(|a, b| b.newest.total_cmp(&a.newest));
        out
    }

    /// The owner said `n` times that they like it.
    #[cfg(test)]
    pub fn liked(&self, emote: &str, moment: Moment, n: usize, wall: f64) {
        self.rows.lock().unwrap().extend((0..n).map(|_| Row { wall, emote: emote.into(), moment, who: Who::Owner, what: What::Liked, about: About::Emote, n: 1.0 }));
    }

    // ---------- showing it ----------

    /// For the learning page.
    pub fn page(&self, wall: f64) -> Value {
        let mut items: Vec<(f64, Value)> = self.tallies(wall, None).into_iter().filter(|(_, t)| t.shown + t.responses >= 0.5).map(|((moment, key), t)| {
            let sure = if t.verdict() == Verdict::Open { "not_yet" } else if t.sure() < 0.6 { "fairly" } else { "sure" };
            (t.responses, json!({
                "emote": label(&key), "moment": moment.words(), "verdict": t.verdict(), "sure": sure, "shown": t.shown.round() as u64,
                "responses": t.responses.round() as u64, "clear": t.clear.round() as u64,
            }))
        }).collect();
        items.sort_by(|a, b| b.0.total_cmp(&a.0));
        json!({ "on": self.on, "paused": self.young.load(Ordering::Relaxed), "half_life_days": HALF_LIFE / DAY, "items": items.into_iter().take(200).map(|x| x.1).collect::<Vec<_>>() })
    }
}

/// A move that was deleted or renamed since is no longer one she can do.
fn usable(key: &str) -> bool { key.strip_prefix("move:").is_none_or(|m| crate::moves::names().iter().any(|n| n == m)) }

#[cfg(test)]
mod tests;
