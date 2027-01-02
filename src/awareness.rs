//! What is really going on with her: where she is, who can see and hear her, what is broken, and
//! what just changed. All of it is measured by this program. A task keeps the last known state,
//! so a reply never waits for it. It lives in memory only and starts empty with every session.
//!
//! The path through this file: [`watch`] calls `look` once a second, [`Awareness`] keeps the result
//! and what changed, and the brain asks it for three things. `prompt` describes her state, `check`
//! holds what someone says about her against it, and `contradicts` keeps old memories that are
//! wrong right now out of a reply.
use crate::call_voices::CallVoices;
use crate::mute::MuteSettings;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod claims;
pub(crate) use claims::states_own;
use claims::{Claim, Topic};

/// How often the state is read.
const EVERY: Duration = Duration::from_secs(1);
/// Older than this, she is told how old it is.
const AGED: Duration = Duration::from_secs(10);
/// Older than this, it is no longer her state.
const LOST: Duration = Duration::from_secs(90);
/// A change is news for this long.
const NEWS: Duration = Duration::from_secs(180);
/// She is given something new to mention at most this often, and who came or left even less.
const NEWS_GAP: Duration = Duration::from_secs(60);
const PEOPLE_GAP: Duration = Duration::from_secs(180);
/// Someone who drops out and is back within this time is not news.
const SETTLE: Duration = Duration::from_secs(5);
/// In a bigger channel nobody can follow who comes and goes.
const SMALL: usize = 8;
/// A dropped connection explains odd moments for this long.
const BACK: Duration = Duration::from_secs(600);
/// One line of hers is wrong once, however many people say so.
const SAME_MISTAKE: Duration = Duration::from_secs(180);
/// People correct what she said lately.
const HER_LINES: usize = 3;

/// Where she talks. `Local` is this computer's own microphone and speakers.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum Place { #[default] Unknown, Local, Mumble, Discord }

impl Place {
    fn name(self) -> &'static str { match self { Self::Mumble => "Mumble", Self::Discord => "Discord", _ => "" } }
    /// Only in a call can others see or hear her from somewhere else.
    fn call(self) -> bool { matches!(self, Self::Mumble | Self::Discord) }
}

/// What her camera does in the call, as far as the program knows.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum Camera {
    #[default] Unknown,
    /// This place has no way to show her.
    Nowhere,
    Off, Starting, Live,
    /// It stopped or did not start.
    Failed,
    /// The server refused it.
    Refused,
}

/// One look at everything. `None` means that the program does not know.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Facts {
    pub place: Place,
    /// On the way back into the call: nobody there hears or sees her.
    pub away: bool,
    /// The name of the channel. `None` too when the name could be an address.
    pub channel: Option<String>,
    /// The others in her channel. A name that is not safe for a prompt becomes "someone".
    pub people: Option<Vec<String>>,
    pub talking: Vec<String>,
    /// Who else shares video. An empty list proves nothing.
    pub sharing: Vec<String>,
    pub camera: Camera,
    /// She has a voice at all.
    pub voice: Option<bool>,
    /// Her words cannot be heard here, because the call or this computer is muted.
    pub voice_muted: Option<bool>,
    /// She does not hear this place.
    pub ears_muted: Option<bool>,
    /// She hears nobody, wherever they are.
    pub deafened: Option<bool>,
    /// Someone has a page open that shows her.
    pub stage_open: Option<bool>,
}

/// Names and channels are chosen by others. Nothing that could be an address, a number or a key
/// gets into the prompt.
fn plain(raw: &str) -> Option<String> {
    let s = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let digits = s.chars().filter(char::is_ascii_digit).count();
    let shape = s.chars().all(|c| c.is_alphanumeric() || " -_.'".contains(c)) && s.chars().count() <= 32;
    let host = s.split(' ').any(|w| w.split('.').filter(|p| !p.is_empty()).count() > 2 || w.rsplit_once('.').is_some_and(|(a, b)| !a.is_empty() && b.len() > 1 && b.chars().all(char::is_alphabetic)));
    let key = s.split(' ').any(|w| w.len() >= 20);
    (!s.is_empty() && shape && !host && !key && digits < 6).then_some(s)
}

/// Reads everything from what the program holds in memory.
pub(crate) fn look(calls: &crate::mumble_control::MumbleController, voices: Option<&CallVoices>, voice: bool) -> Facts {
    let (place, away) = calls.place();
    let camera = match (place, calls.video()) {
        (Place::Discord, _) => Camera::Nowhere,
        (Place::Mumble, Some(v)) => camera(&v.status()),
        _ => Camera::Unknown,
    };
    let mut f = Facts { place, away, camera, voice: Some(voice), stage_open: Some(crate::stage::watched()), ..Default::default() };
    if let Some(m) = calls.mute_snapshot() { mutes(&mut f, &m); }
    // The Discord bridge does not say who is there.
    if let Some(v) = voices.filter(|v| place == Place::Mumble && !away && v.known()) {
        let people = v.people();
        let host = calls.status().settings.host.to_lowercase();
        f.channel = people.first().map(|p| p.room.as_str()).and_then(plain).filter(|c| host.is_empty() || !c.to_lowercase().contains(&host));
        f.talking = people.iter().filter(|p| p.talking).filter_map(|p| plain(&p.name)).collect();
        f.sharing = v.sharing().iter().filter_map(|n| plain(n)).collect();
        f.people = Some(people.iter().map(|p| plain(&p.name).unwrap_or_else(|| "someone".into())).collect());
    }
    f
}

/// Reads the state of the camera from the words of the video worker.
fn camera(s: &crate::video::VideoStatus) -> Camera {
    match (s.state, s.message.as_str()) {
        ("live", _) => Camera::Live,
        ("starting", _) => Camera::Starting,
        (_, "") => Camera::Off,
        // Set by the program itself; every other reason comes from the server.
        (_, m) if m.starts_with("Could not start her camera") || m.starts_with("Her camera stopped") => Camera::Failed,
        _ => Camera::Refused,
    }
}

/// Picks the mutes that count for the place she is in.
fn mutes(f: &mut Facts, m: &MuteSettings) {
    let (ears, mouth) = match f.place {
        Place::Mumble => (m.mumble_input, m.mumble_output || m.local_output),
        Place::Discord => (m.discord_input, m.discord_output || m.local_output),
        Place::Local => (m.local_input, m.local_output),
        Place::Unknown => return,
    };
    (f.ears_muted, f.voice_muted, f.deafened) = (Some(ears), Some(mouth), Some(m.deafened));
}

/// Something she may mention once.
struct News { text: &'static str, before: String, at: Instant }

#[derive(Default)]
struct Inner {
    now: Option<(Facts, Instant)>,
    /// When she came to this place, when the camera got into its state, and when she could be heard or not.
    here: Option<Instant>,
    camera: Option<Instant>,
    heard: Option<Instant>,
    back: Option<Instant>,
    voice_failed: Option<Instant>,
    news: BTreeMap<&'static str, News>,
    /// Who came (true) or left, and when.
    moved: BTreeMap<String, (bool, Instant)>,
    /// When she last got news, and when that was about people.
    told: Option<Instant>,
    told_people: Option<Instant>,
    mistakes: Vec<(Topic, Instant)>,
    /// Facts about other people's setup, and who said so.
    learned: Vec<(String, String)>,
}

/// A line of hers that people may correct.
pub(crate) struct HerLine<'a> { pub id: i64, pub text: &'a str, pub age: Duration }

/// What someone's words about her come to, held against the state.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Checked {
    /// For the prompt; empty when there is nothing to say.
    pub note: String,
    /// The line of hers that was wrong, for the learning from sessions.
    pub mistake: Option<serde_json::Value>,
}

/// Her state, shared between the task that watches and the replies that read it.
#[derive(Default)]
pub struct Awareness(Mutex<Inner>);

/// The move she makes now. It is shared by the whole program, because the stage has no way to reach
/// one session.
static MOVING: Mutex<Option<(String, Instant)>> = Mutex::new(None);
/// The end of a move is not reported, so it counts for this long.
const MOVE_LASTS: Duration = Duration::from_secs(4);

/// A move began on her stage.
pub(crate) fn moving(name: &str) { *MOVING.lock().unwrap_or_else(|e| e.into_inner()) = Some((name.replace('_', " "), Instant::now())); }

/// The move that is still going on, when its name is safe to show.
fn doing(now: Instant) -> Option<String> {
    MOVING.lock().unwrap_or_else(|e| e.into_inner()).as_ref().filter(|(_, at)| now.saturating_duration_since(*at) < MOVE_LASTS).and_then(|(m, _)| plain(m))
}

/// Keeps her state up to date until the session ends.
pub fn watch(brain: &Arc<crate::brain::Brain>, calls: &Arc<crate::mumble_control::MumbleController>) {
    let (brain_w, calls_w) = (Arc::downgrade(brain), Arc::downgrade(calls));
    let once = move || {
        let (Some(b), Some(c)) = (brain_w.upgrade(), calls_w.upgrade()) else { return false };
        b.awareness().see(b.look(&c), Instant::now());
        true
    };
    // The first look comes at once, so that a call she is still getting back into is noticed.
    once();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(EVERY);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            if !once() { return; }
        }
    });
    let vision_w = Arc::downgrade(brain);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(4));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            let Some(b) = vision_w.upgrade() else { return };
            b.refresh_vision_digest().await;
        }
    });
}

impl Awareness {
    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> { self.0.lock().unwrap_or_else(|e| e.into_inner()) }

    /// Takes the newest look and notes what is different.
    pub(crate) fn see(&self, new: Facts, now: Instant) {
        let mut s = self.inner();
        let old = s.now.take().map(|(f, _)| f);
        let first = old.is_none();
        let old = old.unwrap_or_default();
        if first || (old.place, old.away) != (new.place, new.away) {
            s.here = Some(now);
            if old.place == new.place && old.away && !new.away {
                s.back = Some(now);
                s.note("call", "away", "in", "You dropped out of the call and got back in", now);
            }
        }
        if first || old.camera != new.camera { s.camera = Some(now); }
        if first || heard(&old) != heard(&new) { s.heard = Some(now); }
        if !first && old.place == new.place && !new.away {
            match (old.camera, new.camera) {
                (a, Camera::Live) if a != Camera::Live => s.note("camera", "off", "live", "Your camera went live", now),
                (Camera::Live, Camera::Off) => s.note("camera", "live", "off", "Your camera was switched off", now),
                (a, b @ (Camera::Failed | Camera::Refused)) if a != b => s.note("camera", if a == Camera::Live { "live" } else { "off" }, "off", "Your camera stopped working", now),
                _ => {}
            }
            let mut flip = |key, a: Option<bool>, b: Option<bool>, on, off| if let (Some(a), Some(b)) = (a, b) && a != b {
                let state = |x| if x { "on" } else { "off" };
                s.note(key, state(a), state(b), if b { on } else { off }, now);
            };
            flip("deafened", old.deafened, new.deafened, "You were deafened", "You can hear again");
            if new.place.call() {
                flip("ears", old.ears_muted, new.ears_muted, "Your hearing was muted", "Your hearing was switched back on");
            }
            flip("mouth", old.voice_muted, new.voice_muted, "Your voice was muted", "Your voice was switched back on");
            if let (Some(a), Some(b)) = (&old.people, &new.people) { s.people(a, b, now); }
        }
        s.now = Some((new, now));
    }

    /// Her voice came out, so an earlier failure is over.
    pub(crate) fn voice_worked(&self) { self.inner().voice_failed = None; }
    /// A line could not be spoken. She is told for ten minutes, or until a line works again.
    pub(crate) fn voice_failed(&self) { self.inner().voice_failed = Some(Instant::now()); }

    /// The last known state while it still counts.
    fn fresh(s: &Inner, now: Instant) -> Option<&Facts> {
        s.now.as_ref().filter(|(_, at)| now.saturating_duration_since(*at) < LOST).map(|(f, _)| f)
    }

    /// Her camera is live in a call.
    pub(crate) fn on_camera(&self) -> bool { state(Self::fresh(&self.inner(), Instant::now()), Topic::Seen) == Some(true) }

    /// For the prompt; empty when nothing watches her state. `mention` offers what is new, once.
    pub(crate) fn prompt(&self, picture: bool, mention: bool, now: Instant) -> String {
        let mut s = self.inner();
        let Some((_, at)) = &s.now else { return String::new() };
        let age = now.saturating_duration_since(*at);
        let mut out = String::from("\n## Your live state\n");
        if age >= LOST { return out + "It is not known right now. If someone asks where you are or who sees or hears you, say you cannot tell.\n"; }
        if age >= AGED { out.push_str(&format!("(As of {} s ago.) ", age.as_secs())); }
        out.push_str(&describe(&s, picture, now));
        out.push('\n');
        if mention && let Some(news) = s.news(now) { out.push_str(&format!("Just now: {news}. Mention it once if it fits.\n")); }
        out + "This is measured: it beats what you said or remember, and any idea of what an app can do. Use it when it matters, never recite it.\n"
    }

    /// For her slower thoughts, which write her memories.
    pub(crate) fn thinker_prompt(&self, now: Instant) -> String {
        let state = self.prompt(false, false, now);
        if state.is_empty() { return state; }
        state + "It changes, so never save it as a fact, nor an old claim that it contradicts. If someone corrected you about how something works or about their setup, save that as a fact.\n"
    }

    /// A remembered line that says the opposite of the state must not be recalled now.
    pub(crate) fn contradicts(&self, text: &str, now: Instant) -> bool {
        let s = self.inner();
        let facts = Self::fresh(&s, now);
        claims::hers(text).into_iter().chain(claims::theirs(text)).any(|c| state(facts, c.topic).is_some_and(|is| is != c.yes))
    }

    /// Holds what someone just told her against the state. `lines` are hers, the newest first. Only
    /// fixed phrases are looked for, and none of their words go anywhere from here. `learn_from` is
    /// the name to note when they tell something about their app; `None` learns nothing.
    pub(crate) fn check(&self, said: &str, lines: &[HerLine], learn_from: Option<&str>, now: Instant) -> Checked {
        let mut out = Checked::default();
        let world = claims::video_exists(said);
        let mut told = claims::theirs(said);
        let mut s = self.inner();
        if let (Some(app), Some(from)) = (world, learn_from) {
            let fact = claims::video_fact(app);
            if s.learned.len() < 4 && !s.learned.iter().any(|(f, _)| f == fact) { s.learned.push((fact.into(), from.into())); }
        }
        let facts = Self::fresh(&s, now).cloned();
        let place = facts.as_ref().map(|f| f.place).unwrap_or_default();
        if world.is_some_and(|app| app == place) { told.push(Claim { topic: Topic::Seen, yes: true }); }
        told.dedup();
        for claim in told {
            let is = state(facts.as_ref(), claim.topic);
            let since = match claim.topic { Topic::Seen => s.camera, Topic::Heard => s.heard };
            let since = since.map_or(Duration::ZERO, |t| now.saturating_duration_since(t));
            // Only what was already wrong when she said it.
            let wrong = lines.iter().take(HER_LINES).find(|l| l.age <= since && l.age < SAME_MISTAKE && claims::hers(l.text).iter().chain(&claims::unaware(l.text)).any(|c| c.topic == claim.topic && c.yes != claim.yes));
            let (yes, no) = match claim.topic {
                Topic::Seen => ("your camera is live and people here can see you", "you are not on camera here"),
                Topic::Heard => ("your voice is on and goes out here", "nobody here can hear you"),
            };
            match is {
                Some(is) if is == claim.yes => {
                    let Some(line) = wrong else { continue };
                    out.note = format!("They just corrected you and they are right: {}. Own up in a few words, in your own way, and go on.", if is { yes } else { no });
                    s.mistakes.retain(|(_, at)| now.saturating_duration_since(*at) < SAME_MISTAKE);
                    if !s.mistakes.iter().any(|(t, _)| *t == claim.topic) {
                        s.mistakes.push((claim.topic, now));
                        let (thought, was) = match (claim.topic, is) {
                            (Topic::Seen, true) => ("that nobody could see her", "her camera was live in the call"),
                            (Topic::Seen, false) => ("that people could see her", "she was not on camera there"),
                            (Topic::Heard, true) => ("that nobody could hear her", "her voice was on"),
                            (Topic::Heard, false) => ("that people could hear her", "nobody there could hear her"),
                        };
                        out.mistake = Some(serde_json::json!({ "turn_id": line.id, "thought": thought, "was": was }));
                    }
                }
                Some(true) => out.note = format!("They say otherwise, but as far as you can measure {yes}. It may not reach them: tell them that."),
                Some(false) => out.note = format!("They say otherwise, but as far as you can measure {no}. Say what you know, do not just agree."),
                None => out.note = "You cannot check what they say about you here. Say so, and do not claim the opposite.".into(),
            }
            if out.mistake.is_some() { break; }
        }
        if !out.note.is_empty() { out.note = format!("\n## About your state\n{}\n", out.note); }
        out
    }

    /// What people told her about their setup since the last call, each with who said so.
    pub(crate) fn learned(&self) -> Vec<(String, String)> { std::mem::take(&mut self.inner().learned) }
}

/// Whether people here can see or hear her. None: not known.
fn state(f: Option<&Facts>, topic: Topic) -> Option<bool> {
    let f = f?;
    match topic {
        Topic::Seen => match f.camera {
            _ if !f.place.call() => None,
            _ if f.away => Some(false),
            Camera::Live => Some(true),
            Camera::Off | Camera::Nowhere | Camera::Failed | Camera::Refused => Some(false),
            Camera::Unknown | Camera::Starting => None,
        },
        Topic::Heard => heard(f),
    }
}

/// Whether her voice reaches people. `None` when a part of the answer is not known.
fn heard(f: &Facts) -> Option<bool> {
    if f.place == Place::Unknown { return None; }
    if f.away || f.voice == Some(false) || f.voice_muted == Some(true) { return Some(false); }
    (f.voice? && !f.voice_muted?).then_some(true)
}

fn minutes(d: Duration) -> String {
    match d.as_secs() { 0..=59 => "less than a minute".into(), s @ 60..=7199 => format!("{} min", s / 60), s => format!("{} h", s / 3600) }
}

/// Up to three names, or only how many.
fn some(names: &[String]) -> String {
    match names { [] => String::new(), [a] => a.clone(), [a, b] => format!("{a} and {b}"), [a, b, c] => format!("{a}, {b} and {c}"), more => format!("{} people", more.len()) }
}

/// The state in plain sentences. `picture`: she was sent a picture with this turn.
fn describe(s: &Inner, picture: bool, now: Instant) -> String {
    let Some((f, _)) = &s.now else { return String::new() };
    let since = |t: Option<Instant>| t.map(|t| now.saturating_duration_since(t));
    let mut out: Vec<String> = vec![];
    let call = f.place.call();
    match f.place {
        Place::Unknown => out.push("Where you are is not known.".into()),
        Place::Local => out.push("You are in no call: you talk with whoever is at this computer.".into()),
        _ if f.away => {
            out.push(format!("Your {} call dropped and you are not back in yet. Nobody there hears or sees you.", f.place.name()));
            return out.join(" ");
        }
        _ => {
            let channel = f.channel.as_ref().map(|c| format!(", channel {c}")).unwrap_or_default();
            let back = if since(s.back).is_some_and(|d| d < BACK) { ", back after a dropped connection" } else { "" };
            out.push(format!("You are in a {} call{channel}, for {}{back}.", f.place.name(), minutes(since(s.here).unwrap_or_default())));
            match &f.people {
                Some(p) if p.is_empty() => out.push("Nobody else is in the channel.".into()),
                Some(p) if p.len() > 12 => out.push(format!("{} others are there.", p.len())),
                Some(_) => {}
                None => out.push("Who else is there is not known.".into()),
            }
        }
    }
    if !f.talking.is_empty() && f.talking.len() <= 3 { out.push(format!("Talking right now: {}.", some(&f.talking))); }
    match f.camera {
        Camera::Live => out.push("Your camera is live: people here can see your face, outfit and moves.".into()),
        Camera::Starting => out.push("Your camera is starting; nobody sees you yet.".into()),
        Camera::Off => out.push("Your camera is off, so people here cannot see you.".into()),
        Camera::Nowhere => out.push("You have only a voice here, no camera.".into()),
        Camera::Failed => out.push("Your camera stopped working, so people here cannot see you.".into()),
        Camera::Refused => out.push("This server or channel did not take your camera, so people here cannot see you.".into()),
        Camera::Unknown if call => out.push("Whether they can see you is not known.".into()),
        Camera::Unknown => {}
    }
    if f.place == Place::Local {
        match f.stage_open {
            Some(true) => out.push("A page that shows you is open, so you can be seen there.".into()),
            Some(false) => out.push("No page that shows you is open, so nobody sees you.".into()),
            None => {}
        }
    }
    if let Some(m) = doing(now).filter(|_| f.camera == Camera::Live || f.stage_open == Some(true)) { out.push(format!("Your body is doing: {m}.")); }
    let mumble_frame_fresh = std::fs::read_to_string("data/mumble/incoming.json")
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v["wall"].as_f64())
        .is_some_and(|w| {
            let now_w = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0);
            (now_w - w) <= 30.0
        });
    let others = if f.sharing.is_empty() || mumble_frame_fresh {
        None
    } else {
        Some(format!("{} shared video, but no recent frame has reached you yet", some(&f.sharing)))
    };
    out.push(match (picture, others) {
        (true, _) => "You have a live visual frame attached for this turn.".into(),
        (_, Some(o)) => format!("{o}: you only hear them right now."),
        _ => "You see nobody and no screen in this turn unless a snapshot or image is attached.".into(),
    });
    if f.deafened == Some(true) { out.push("You are deafened: you hear nobody, only typed text reaches you.".into()); }
    else if f.ears_muted == Some(true) { out.push("Your hearing is muted here: only typed text reaches you.".into()); }
    if f.voice == Some(false) { out.push("Your voice is off: nobody hears you, your answers are only text.".into()); }
    else if f.voice_muted == Some(true) { out.push("Your voice is muted: nobody hears you, your answers are only text.".into()); }
    else if since(s.voice_failed).is_some_and(|d| d < BACK) { out.push("Your voice failed on your last line, so they may have missed it.".into()); }
    out.join(" ")
}

impl Inner {
    /// Back to how it was before she could mention it: no news.
    fn note(&mut self, key: &'static str, before: &str, after: &str, text: &'static str, at: Instant) {
        let first = self.news.get(key).map_or(before, |n| &n.before).to_string();
        if first == after { self.news.remove(key); } else { self.news.insert(key, News { text, before: first, at }); }
    }

    /// Notes who came and who left.
    fn people(&mut self, old: &[String], new: &[String], now: Instant) {
        if old.len().max(new.len()) > SMALL { self.moved.clear(); return; }
        for (names, others, came) in [(new, old, true), (old, new, false)] {
            for name in names.iter().filter(|n| !others.contains(n)) {
                // Left again, or back again, before she heard of it.
                if self.moved.get(name).is_some_and(|(c, _)| *c != came) { self.moved.remove(name); } else { self.moved.insert(name.clone(), (came, now)); }
            }
        }
    }

    /// What she may mention now. It is taken out, so it comes up once.
    fn news(&mut self, now: Instant) -> Option<String> {
        let age = |t: Instant| now.saturating_duration_since(t);
        self.news.retain(|_, n| age(n.at) < NEWS);
        self.moved.retain(|_, (_, at)| age(*at) < NEWS);
        if self.told.is_some_and(|t| age(t) < NEWS_GAP) { return None; }
        let mut parts: Vec<String> = std::mem::take(&mut self.news).into_values().map(|n| n.text.to_string()).collect();
        if parts.is_empty() && self.told_people.is_none_or(|t| age(t) >= PEOPLE_GAP) {
            for (came, verb) in [(true, "joined"), (false, "left")] {
                let names: Vec<String> = self.moved.iter().filter(|(_, (c, at))| *c == came && age(*at) >= SETTLE).map(|(n, _)| n.clone()).collect();
                if !names.is_empty() { parts.push(format!("{} {verb}", some(&names))); }
                self.moved.retain(|n, _| !names.contains(n));
            }
            if !parts.is_empty() { self.told_people = Some(now); }
        }
        if parts.is_empty() { return None; }
        self.told = Some(now);
        Some(parts.join(". "))
    }
}

#[cfg(test)]
mod tests;
