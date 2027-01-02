//! Where `crate::talk` meets the conversation: what she said, what she may bring up and when,
//! whom she is getting to know, and replies that come too late.

use super::*;
use crate::talk::{self, Guest, Pace, Store, Topic};

/// The key in the database under which what she keeps of this is saved.
const STATE: &str = "talk";
/// Published when she left out something she had said before. Data: `text`, `proactive`.
pub const REPEAT_CUT: &str = "repeat_cut";
/// Published when a finished reply was not said, as people had talked on. Data: `waited_s`, `lines`.
pub const REPLY_LATE: &str = "reply_late";
/// Someone else talked this recently: no time for questions about a person.
const MID_TALK: Duration = Duration::from_secs(20);

/// The part that lives only as long as this session.
#[derive(Default)]
pub(super) struct Live {
    /// Loaded on first use.
    store: Option<Store>,
    /// How often she brought something up without an answer.
    unanswered: u32,
    /// Someone asked her to be quiet until then.
    hush_until: Option<Instant>,
    /// What was said around her, with who said it. Only for the last minutes.
    pub(super) heard: VecDeque<(Instant, String, String)>,
    pub(super) guests: HashMap<String, Guest>,
    /// The person the reply in progress is for, and what they said.
    pub(super) answering: Option<(String, String)>,
    /// The reply in progress picks up a line she was cut off in.
    resuming: bool,
    /// When the reply in progress was started, and how long it waited for silence.
    pub(super) started: Option<Instant>,
    floor_wait: Duration,
    /// What was said while a reply waited that was dropped for it.
    pub(super) late: Option<String>,
}

/// What she knows of the flow of the talk. One in each brain.
#[derive(Default)]
pub(super) struct Talk {
    pub(super) live: Mutex<Live>,
    /// Lets only one task read the saved part.
    loading: tokio::sync::Mutex<()>,
}

/// What she says on her own.
// `Resume`: what she was cut off in. `WorkRep`: an autonomous practice or work iteration.
// `Intent`: something the thinker put on the board. `Topic`: one of her own topics.
pub(super) enum OwnIdea {
    Resume(InterruptedSpeech),
    WorkRep {
        rep: u8,
        max_reps: u8,
        kind: String,
        goal: String,
        review: Option<String>,
        watch_screen: bool,
    },
    Intent(String),
    Topic(Topic),
}

impl Talk {
    /// A line of a person in the room, meant for her or not. `hush` is how long she keeps quiet
    /// when the line asks for it.
    pub(super) fn heard(&self, name: &str, text: &str, hush: Duration) {
        let mut s = self.live.lock().unwrap();
        match talk::wants_quiet(text) {
            Some(true) => s.hush_until = Some(Instant::now() + hush),
            Some(false) => s.hush_until = None,
            None => {}
        }
        if crate::addressing::is_laughter(text) || is_backchannel(text) { return; }
        s.heard.push_back((Instant::now(), name.to_string(), text.to_string()));
        while s.heard.len() > 200 || s.heard.front().is_some_and(|h| h.0.elapsed() > Duration::from_secs(900)) { s.heard.pop_front(); }
    }

    /// Who was heard in this time, by name in lower case.
    fn voices(&self, within: Duration) -> std::collections::HashSet<String> {
        self.live.lock().unwrap().heard.iter().filter(|h| h.0.elapsed() < within).map(|h| h.1.to_lowercase()).collect()
    }

    /// Someone talks with her, so what she brought up was not ignored.
    pub(super) fn answered(&self) { self.live.lock().unwrap().unanswered = 0; }

    /// A new reply starts.
    pub(super) fn begin(&self, resuming: bool) {
        let mut s = self.live.lock().unwrap();
        (s.answering, s.resuming, s.started, s.floor_wait, s.late) = (None, resuming, Some(Instant::now()), Duration::ZERO, None);
    }

    /// See [`Self::begin`].
    pub(super) fn resuming(&self) -> bool { self.live.lock().unwrap().resuming }

    /// Seconds that the reply in progress has waited for silence.
    pub(super) fn floor_wait_s(&self) -> f64 { self.live.lock().unwrap().floor_wait.as_secs_f64() }

    /// What people said while the last reply waited, when that reply was dropped for it.
    pub(super) fn take_late(&self) -> Option<String> { self.live.lock().unwrap().late.take() }

    /// She brought something up herself.
    pub(super) fn spoke_up(&self) {
        let mut s = self.live.lock().unwrap();
        if !s.resuming { s.unanswered += 1; }
    }
}

impl Brain {
    fn talk_cfg(&self) -> &talk::TalkConfig { &self.cfg.talk }

    /// Seconds until a topic may come up again.
    fn topic_rest_s(&self) -> f64 { self.cfg.talk.topic_rest_days.max(0.0) * 86_400.0 }

    /// Reads the saved part, once. After an error the next call tries again.
    async fn load_talk(&self) {
        let _one = self.talk.loading.lock().await;
        if self.talk.live.lock().unwrap().store.is_some() { return; }
        let kept = match self.mem.get_state(STATE).await {
            Ok(j) => j.and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default(),
            Err(e) => { self.error("talk", &e); return; }
        };
        self.talk.live.lock().unwrap().store = Some(kept);
    }

    /// Changes what is kept, and saves it.
    async fn change_talk(&self, change: impl FnOnce(&mut Store)) {
        self.load_talk().await;
        let json = {
            let mut s = self.talk.live.lock().unwrap();
            let Some(store) = s.store.as_mut() else { return };
            change(store);
            serde_json::to_string(store).unwrap_or_default()
        };
        if let Err(e) = self.mem.set_state(STATE, &json).await { self.error("talk", &e); }
    }

    /// How long she keeps quiet when someone asks for it.
    pub(super) fn hush(&self) -> Duration { Duration::from_secs_f64(self.talk_cfg().hush_min.max(0.0) * 60.0) }

    // ---------- a reply ----------

    /// Her lines that this reply may not say again.
    pub(super) async fn said_before(&self, asked: &str) -> Vec<String> {
        if !self.talk_cfg().avoid_repeats { return vec![]; }
        self.load_talk().await;
        self.talk.live.lock().unwrap().store.as_ref().map(|s| s.against(asked)).unwrap_or_default()
    }

    /// Bits she leaned on lately, except what is on the table right now. With someone under 18
    /// nothing from earlier talk is named.
    pub(super) async fn used_up(&self, recent: &[TurnRow], now: &str) -> Vec<String> {
        if !self.talk_cfg().avoid_repeats || self.young.here(wall()) { return vec![]; }
        self.load_talk().await;
        let mut free = format!("{now} {}", self.people().join(" "));
        for r in recent.iter().rev().filter(|r| r.speaker == "user").take(2) { free.push_str(&format!(" {} {}", r.speaker_name, r.text)); }
        self.talk.live.lock().unwrap().store.as_ref().map(|s| s.used_up(&free)).unwrap_or_default()
    }

    /// What the prompt says about her own way of talking this turn.
    pub(super) fn talk_note(&self, used: &[String], recent: &[TurnRow], gentle: bool) -> String {
        let mut out = String::new();
        if !used.is_empty() {
            let list: Vec<String> = used.iter().map(|u| format!("\"{u}\"")).collect();
            out.push_str(&format!("- Said enough lately, leave it alone: {}.\n", list.join(", ")));
        }
        let mine: Vec<&str> = recent.iter().filter(|r| r.speaker == "ai" && !r.interrupted).map(|r| r.text.as_str()).collect();
        let now = wall();
        let prefers_short = self.social.wants_shorter_now(now);
        let long_ok = !self.crowded() && !prefers_short;
        let hint = if gentle || self.young.here(now) { "" } else { talk::shape_hint(&mine, long_ok) };
        if !hint.is_empty() { out.push_str(&format!("- {hint}\n")); }
        if !gentle && !self.young.here(now) && !self.crowded() && self.social.rant_encouraged_now(now) {
            out.push_str("- They are vibing with your longer takes and rants right now: feel free to let a rant, story, or hot take run for several lively sentences.\n");
        }
        if out.is_empty() { out } else { format!("\n## Your own last lines\n{out}") }
    }

    /// Several people talked in the last minute or so.
    fn crowded(&self) -> bool {
        let c = self.talk_cfg();
        self.talk.voices(Duration::from_secs_f64(c.busy_window_s.max(0.0))).len() >= c.busy_voices.max(1)
    }

    /// Whether this speaker is new or back. Call before `Callers::heard`.
    pub(super) async fn meet(&self, who: &SpeakerTag) {
        if !self.talk_cfg().curious || self.talk.live.lock().unwrap().guests.contains_key(&who.id) { return; }
        let known = self.familiar(who).await.unwrap_or_else(|e| { self.error("facts", &e); vec![] }).into_iter().next().filter(|f| f.name == who.name);
        let written = known.as_ref().map_or(0, |f| f.facts);
        let person = match self.callers.known(who).await {
            Ok((notes, seen)) => {
                if who.trusted && seen.is_none() {
                    talk::Person::Around
                } else {
                    let facts = if who.trusted { 9 } else { notes.max(written) };
                    talk::person(facts, seen, wall())
                }
            }
            Err(e) => { self.error("callers", &e); return; }
        };
        let mut s = self.talk.live.lock().unwrap();
        if s.guests.len() >= 1000 { s.guests.clear(); } // A stream has no end of viewers.
        s.guests.insert(who.id.clone(), Guest::new(person).with_thread(known.and_then(|f| f.ask.into_iter().next()).map(|t| t.text)));
    }

    /// Remembers whom she answers, and says how curious she is about them. `ask`: this is no
    /// moment for questions when false.
    pub(super) fn curiosity(&self, who: &SpeakerTag, said: &str, ask: bool, recent: &[TurnRow]) -> String {
        let others = self.talk.voices(MID_TALK).iter().any(|v| !v.eq_ignore_ascii_case(&who.name));
        let two_questions = {
            let mine: Vec<_> = recent.iter().rev().filter(|r| r.speaker == "ai").take(3).collect();
            mine.len() == 3 && mine.iter().all(|r| r.text.trim_end().ends_with('?'))
        };
        let young = self.young.here(wall());
        let most = self.talk_cfg().max_questions;
        let mut s = self.talk.live.lock().unwrap();
        s.answering = Some((who.id.clone(), said.to_string()));
        let Some(g) = s.guests.get_mut(&who.id) else { return String::new() };
        g.heard(said);
        // Only hold curiosity back during busy 3+ person cross-talk or long questions.
        let busy = !ask || young || others || two_questions || who.name.contains(" and ") || said.contains('?') && said.split_whitespace().count() > 8;
        if busy { return String::new(); }
        let named = !matches!(who.name.as_str(), "" | "Other voice" | "Guest" | "viewer") && who.id != "guest";
        let note = g.note(named, most);
        if !note.is_empty() {
            return format!("\n## The person you talk with\n{note}\n");
        }
        String::new()
    }

    /// Leaves out what she said before. False: nothing is left, and it was not asked for.
    pub(super) fn freshen(&self, script: &mut Script, before: &[String], proactive: bool) -> bool {
        if before.is_empty() { return true; }
        let mut lines = script.lines.clone();
        let mut cut = vec![];
        for l in &mut lines {
            let (text, gone) = talk::fresh(&l.text, before, "");
            l.text = text;
            cut.extend(gone);
        }
        if cut.is_empty() { return true; }
        lines.retain(|l| !plain_text_str(&l.text).trim().is_empty());
        self.publish_cut(&cut, proactive);
        if lines.is_empty() { return !proactive; } // An old answer is better than none.
        script.lines = lines;
        true
    }

    /// Tells the log what was left out.
    pub(super) fn publish_cut(&self, cut: &[String], proactive: bool) {
        if !cut.is_empty() { self.bus.publish(Event::new(REPEAT_CUT, json!({ "text": cut.join(" "), "proactive": proactive }))); }
    }

    /// People heard this from her.
    pub(super) async fn said(&self, text: &str) {
        let keep = self.talk_cfg().remember_lines.max(1);
        let to = {
            let mut s = self.talk.live.lock().unwrap();
            let who = s.answering.take();
            if let Some(g) = who.as_ref().and_then(|w| s.guests.get_mut(&w.0)) { g.answered(text); }
            who.map(|w| w.1).unwrap_or_default()
        };
        self.change_talk(|s| s.say(text, &to, keep)).await;
    }

    /// Waits until nobody speaks. False: say nothing, because the turn was stopped, or because
    /// people talked on for so long that the finished reply no longer fits.
    pub(super) async fn floor_for_reply(&self, cancel: &CancelToken) -> bool {
        let from = Instant::now();
        if !self.wait_for_floor(cancel).await { return false; }
        let waited = from.elapsed();
        let mut s = self.talk.live.lock().unwrap();
        s.floor_wait += waited;
        if s.floor_wait.as_secs_f64() < self.talk_cfg().stale_after_s.max(0.0) { return true; }
        let Some(started) = s.started else { return true };
        let newer: Vec<String> = s.heard.iter().filter(|h| h.0 > started).map(|h| format!("{}: {}", h.1, h.2)).collect();
        if newer.is_empty() { return true; }
        self.bus.publish(Event::new(REPLY_LATE, json!({ "waited_s": round3(s.floor_wait.as_secs_f64()), "lines": newer.len() })));
        s.late = Some(newer[newer.len().saturating_sub(6)..].join("\n"));
        false
    }

    // ---------- on her own ----------

    /// Something she may say now, if this is a good moment. The caller has made sure nobody speaks.
    pub(super) async fn own_idea(&self) -> Option<OwnIdea> {
        let (unanswered, hushed) = {
            let s = self.talk.live.lock().unwrap();
            (s.unanswered, s.hush_until.is_some_and(|t| t > Instant::now()))
        };
        if hushed {
            *self.interrupted_speech.lock().unwrap() = None;
            return None;
        }
        // First what she was cut off in, once, if they laughed or paused without taking over.
        {
            let resume_wait = (self.cfg.idle_s * 0.25).clamp(0.15, 2.8);
            let mut slot = self.interrupted_speech.lock().unwrap();
            if slot.as_ref().is_some_and(|ir| (resume_wait..45.0).contains(&ir.at.elapsed().as_secs_f64())) {
                self.touch();
                return slot.take().map(OwnIdea::Resume);
            }
        }
        // Bounded autonomous practice/work reps run ahead of normal idle chat cooldowns.
        if !self.young.here(wall()) && !crate::moves::is_busy() {
            if let Some((rep, max_reps, kind, goal, review, watch_screen)) = self.social.pop_due_work_rep(wall()) {
                self.touch();
                return Some(OwnIdea::WorkRep { rep, max_reps, kind, goal, review, watch_screen });
            }
        }
        if !self.cfg.proactive { return None; }
        let scene = self.current_situation().kind;
        let live = scene == crate::situation::SceneKind::Livestream;
        // Someone has to be there. On a stream that is a given.
        if !live && self.exchanges.load(Ordering::Relaxed) == 0 { return None; }
        let voices = self.talk.voices(Duration::from_secs_f64(self.talk_cfg().busy_window_s.max(0.0))).len();
        let young = self.young.here(wall());
        let Pace { wait_s, gap_s, most } = if young {
            Pace { wait_s: self.cfg.idle_s, gap_s: self.cfg.proactive_cooldown_s, most: 1 }
        } else {
            talk::pace(self.talk_cfg(), self.cfg.idle_s, self.cfg.proactive_cooldown_s, scene, voices, unanswered)
        };
        let idle = self.last_activity.lock().unwrap().elapsed().as_secs_f64();
        // A quick exchange may shorten the wait to about half, not below.
        if unanswered >= most || idle < wait_s * 0.5 { return None; }
        if self.last_proactive.lock().unwrap().is_some_and(|t| t.elapsed().as_secs_f64() < gap_s) { return None; }
        let mood = self.mood().await.ok()?;
        let ready = |urgency: &str| idle >= dynamic_wait_s(wait_s, urgency, self.fast_cadence.load(Ordering::Relaxed), self.last_user_words.load(Ordering::Relaxed), mood.energy);

        // What this conversation left open, then a topic of her own, then the odd thought.
        let mut board = self.board().await;
        let used = self.used_up(&[], "").await;
        let (rest, now) = (self.topic_rest_s(), wall());
        self.load_talk().await;
        let rested = |what: &str| young || self.talk.live.lock().unwrap().store.as_ref().is_none_or(|s| s.rested(what, rest, now));
        let open = |urgency: &str| board.queue.iter().position(|q| q.urgency == urgency && !talk::rests_on(&q.what, &used) && rested(&q.what));
        let mut pick = open("soon").filter(|_| ready("soon"));
        if pick.is_none() {
            if !ready("lull") { return None; }
            pick = open("lull");
        }
        if pick.is_none() {
            pick = open("weave");
        }
        if pick.is_none() {
            if !live && idle < wait_s * 1.8 { return None; }
            // Topics were made in talk between adults.
            let topic = if young { None } else {
                let mut here = self.people();
                if here.is_empty() { here.push(self.owner_name()); }
                self.talk.live.lock().unwrap().store.as_ref().and_then(|s| s.next(&self.topics(), &here, rest, now))
            };
            if let Some(t) = topic {
                self.change_talk(|s| s.raise(&t.what, &t.kind, rest, now)).await;
                self.touch();
                return Some(OwnIdea::Topic(t));
            }
            return None;
        }
        let item = board.queue.remove(pick?);
        board.session = self.session.clone();
        let _ = self.mem.set_state("board", &serde_json::to_string(&board).unwrap_or_default()).await;
        self.change_talk(|s| s.raise(&item.what, "", rest, now)).await;
        self.touch();
        Some(OwnIdea::Intent(item.what))
    }

    /// `topics.md` next to the persona, read when needed as the persona is, else the built-in list.
    fn topics(&self) -> Vec<Topic> {
        let own = std::fs::read_to_string(std::path::Path::new(&self.cfg.persona_path).with_file_name("topics.md")).ok();
        talk::read_topics(own.as_deref().unwrap_or(talk::TOPICS))
    }

    /// Whether the thinker should come up with new topics. Never with someone under 18 here.
    pub(super) async fn wants_topics(&self) -> bool {
        if !self.cfg.proactive || self.young.here(wall()) { return false; }
        self.load_talk().await;
        self.talk.live.lock().unwrap().store.as_ref().is_some_and(|s| s.topics.len() < self.talk_cfg().min_topics)
    }

    /// On a stream nobody may answer for long, so she thinks of new topics after her own lines too.
    pub(super) fn thinks_alone(&self) -> bool {
        self.current_situation().kind == crate::situation::SceneKind::Livestream
            && self.talk.live.lock().unwrap().store.as_ref().is_some_and(|s| s.topics.is_empty())
    }

    /// Takes new topics from the thinker.
    pub(super) async fn stock_topics(&self, new: Vec<Topic>) {
        if new.is_empty() || self.young.here(wall()) { return; }
        let rest = self.topic_rest_s();
        self.change_talk(|s| s.stock(new, rest, wall())).await;
    }

    /// Takes used bits and stale items out of what the thinker wants next, so it cannot keep a
    /// joke going for a whole evening. `before` is the board it replaces.
    pub(super) fn prune(board: &mut Board, before: &Board, used: &[String]) {
        for q in &mut board.queue {
            q.age = before.queue.iter().filter(|o| talk::alike(&o.what, &q.what)).map(|o| o.age + 1).max().unwrap_or(0);
        }
        board.queue.retain(|q| q.age < 6 && !talk::rests_on(&q.what, used));
        for list in [&mut board.notes, &mut board.plan, &mut board.bring_up] { list.retain(|l| !talk::rests_on(l, used)); }
    }
}

/// What she is told when she speaks up. It stands where their words would.
pub(super) fn own_idea_prompt(idea: &OwnIdea, stream: bool) -> String {
    match idea {
        OwnIdea::Resume(ir) => format!(
            "(You were cut off, and now it is quiet again. They heard: \"{}\". They did not hear: \"{}\". \
             If it is still worth it, say only the part they missed, in new words, as one short sentence. Do not start over.)",
            ir.spoken, ir.remainder
        ),
        OwnIdea::WorkRep { rep, max_reps, kind, goal, review, watch_screen } => {
            if kind == "physical_practice" {
                let note = review.as_deref().unwrap_or(
                    "first autonomous follow-up rep: check your foot speed, hip swing, and arm circles",
                );
                let screen_hint = if *watch_screen {
                    " If reference frames are attached, compare your footwork and tempo to what is playing on screen."
                } else {
                    ""
                };
                format!(
                    "(Autonomous practice rep {rep} of {max_reps} for \"{goal}\". \
                     Latest self-review: {note}.{screen_hint} \
                     In one short punchy sentence, call out one specific adjustment you are making right now based on that review without using em dashes or claiming stock emotes are hand-built. \
                     Then emit one fresh {{move:...}} cue (never a stock {{emote:...}}) with fast, concrete beat-by-beat footwork, hip lead, and arm/head movement that fixes the weak spot.)"
                )
            } else {
                format!(
                    "(Autonomous work step {rep} of {max_reps} for \"{goal}\". \
                     Take the next concrete step right now using {{search:...}} if you need facts, or summarize what you just found and test the next angle in one or two tight sentences.)"
                )
            }
        }
        OwnIdea::Intent(what) => format!(
            "(Nobody has said anything for a while. Something occurs to you: {what}. \
             Say it naturally, as if it just came to mind; keep it short.)"
        ),
        OwnIdea::Topic(t) => {
            let how = match t.kind.as_str() {
                "take" | "debate" => "Say what you think and why, and leave room for someone to disagree.",
                "question" => "Really ask it, and say why you wonder.",
                "callback" => "Pick it up the way a friend would.",
                _ => "Tell it in your own way.",
            };
            let who = if t.who.is_empty() { String::new() } else { format!(" It is for {}.", t.who) };
            let long = if stream { "You have the stage, so stay on it for a few sentences." } else { "Two or three sentences at most." };
            format!(
                "(Nobody has said anything for a while. You feel like bringing something up: {}.{who} {how} {long} \
                 Use your own words, as if it just came to mind. Do not mention the silence, and do not claim you read or saw it somewhere.)",
                t.what.trim_end_matches('.')
            )
        }
    }
}

/// For a reply that came too late: what to do with the newer talk.
pub(super) fn late_prompt(since: &str) -> String {
    format!("(Your answer took a while, and the talk went on:\n{since}\nJoin in where it is now. Pick up the older question only if it still matters.)")
}

/// Added to the instructions of the thinker when she has few topics left.
pub(super) const TOPICS_ASK: &str = "\n- topics: 3 things she could bring up some other time when it is quiet, as `{\"kind\":\"take|debate|question|callback\",\"what\":\"...\",\"who\":\"\"}`. \
What she thinks and why, or what she wonders, in 8 to 30 words, not the line itself. Take them from her interests, her opinions and what people here told her; no two alike. \
who is one person's name when it is only for them. She has no internet: no news, nothing she would have read or seen. No private people as the subject, nothing private or sensitive. Put them in the JSON as \"topics\":[].";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::embed::FakeEmbed;
    use crate::llm::{ChatReply, FakeLlm};
    use crate::voice::{FakeTts, VoiceConfig};
    use futures::future::BoxFuture;

    /// Answers from a list, one after the other, and keeps the prompts. The last one stays.
    struct Canned(Mutex<VecDeque<&'static str>>, Arc<Mutex<Vec<String>>>);

    impl Llm for Canned {
        fn chat(&self, m: Vec<Msg>, _: bool) -> BoxFuture<'_, Result<ChatReply>> {
            self.1.lock().unwrap().push(m.iter().map(|m| m.content.as_str()).collect::<Vec<_>>().join("\n"));
            let mut l = self.0.lock().unwrap();
            let say = if l.len() > 1 { l.pop_front().unwrap() } else { l[0] };
            Box::pin(async move { Ok(ChatReply { text: format!("MOOD: calm | 0 | 0 | calm\n{say}"), ..Default::default() }) })
        }
    }

    struct Setup { brain: Arc<Brain>, bus: Bus, rx: broadcast::Receiver<Event>, prompts: Arc<Mutex<Vec<String>>>, mem: Arc<Memory>, _dir: tempfile::TempDir }

    async fn setup(cfg: BrainConfig, voice: bool, thought: &'static str, says: &[&'static str]) -> Setup {
        let s = still(cfg, voice, thought, says).await;
        tokio::spawn(s.brain.clone().run(s.bus.subscribe()));
        s
    }

    /// Without her main loop.
    async fn still(cfg: BrainConfig, voice: bool, thought: &'static str, says: &[&'static str]) -> Setup {
        let dir = tempfile::tempdir().unwrap();
        let mem = Arc::new(Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap());
        let prompts = Arc::new(Mutex::new(vec![]));
        let speaker = Canned(Mutex::new(says.iter().copied().collect()), prompts.clone());
        let bus = Bus::new();
        let cfg = BrainConfig { turn_gap_ms: 10, skills_dir: dir.path().join("none").to_str().unwrap().into(), ..cfg };
        let mut brain = Brain::new(cfg, MoodConfig::default(), Arc::new(speaker), Arc::new(FakeLlm(move |_: &[Msg], _| thought.into())), Arc::new(FakeEmbed), mem.clone(), "s1".into(), bus.clone())
            .with_situation(SituationConfig { mode: "direct".into(), ..Default::default() });
        if voice { brain = brain.with_voice(Arc::new(FakeTts::new(Duration::from_millis(2))), VoiceConfig { enabled: true, ..Default::default() }); }
        let rx = bus.subscribe();
        Setup { brain, bus, rx, prompts, mem, _dir: dir }
    }

    fn quiet() -> BrainConfig { BrainConfig { proactive: false, ..Default::default() } }
    fn eager(talk: talk::TalkConfig) -> BrainConfig { BrainConfig { proactive: true, idle_s: 0.2, proactive_cooldown_s: 0.0, talk, ..Default::default() } }

    impl Setup {
        async fn until(&mut self, kind: &str) -> Event {
            tokio::time::timeout(Duration::from_secs(5), async {
                loop { let e = self.rx.recv().await.unwrap(); if e.kind == kind { return e; } }
            }).await.unwrap_or_else(|_| panic!("no {kind}"))
        }

        async fn say(&mut self, text: &str) -> String {
            self.bus.publish(Event::new(TYPED_TEXT, json!({ "text": text })));
            let said = self.until(REPLY).await.text().to_string();
            self.until(THOUGHT).await;
            said
        }

        async fn stays_quiet(&mut self, ms: u64) -> bool {
            tokio::time::timeout(Duration::from_millis(ms), async {
                loop { if self.rx.recv().await.unwrap().kind == REPLY { return; } }
            }).await.is_err()
        }
    }

    #[tokio::test]
    async fn an_old_line_is_left_out_with_and_without_a_voice() {
        for voice in [true, false] {
            let mut s = setup(quiet(), voice, "{}", &[
                "Purple socks are the only honest socks out there.",
                "Purple socks are the only honest socks, sorry. Bananas are a scam though.",
                "Bread is fine. Purple socks are the only honest socks out there.",
                "Purple socks are the only honest socks out there.",
            ]).await;
            assert!(s.say("socks opinions").await.starts_with("Purple socks"));
            assert_eq!(s.say("fruit then").await, "Bananas are a scam though.", "voice {voice}");
            assert_eq!(s.say("and carbs").await, "Bread is fine.", "voice {voice}");
            // Nothing else is left: an old answer is better than silence.
            assert!(s.say("tell me about hats").await.starts_with("Purple socks"));
        }
    }

    #[tokio::test]
    async fn a_running_joke_leaves_the_board_and_the_prompt_says_so() {
        let thought = r#"{"goal":"g","notes":["Al is moving flat this week"],"queue":[{"what":"collect the seven marbles from Al","urgency":"weave"},{"what":"ask how the move went","urgency":"weave"}]}"#;
        let mut s = setup(quiet(), false, thought, &["Seven marbles and I will think about it.", "That costs seven marbles, friend.", "Okay."]).await;
        s.say("sing something").await;
        s.say("pretty please").await;
        let board: Board = serde_json::from_str(&s.mem.get_state("board").await.unwrap().unwrap()).unwrap();
        assert_eq!(board.queue.iter().map(|q| (q.what.as_str(), q.age)).collect::<Vec<_>>(), [("ask how the move went", 1)]);
        assert_eq!(board.notes.len(), 1);
        s.say("whatever").await;
        let last = s.prompts.lock().unwrap().last().unwrap().clone();
        assert!(last.contains("Said enough lately, leave it alone: \"seven marbles\""), "{last}");
        assert!(!last.contains("collect the"));
        s.say("im 13").await;
        let last = s.prompts.lock().unwrap().last().unwrap().clone();
        assert!(last.contains("Safe mode") && !last.contains("Said enough"), "{last}");
    }

    #[tokio::test]
    async fn she_brings_up_different_things_then_waits_for_an_answer() {
        let mut s = setup(eager(Default::default()), false, "{}", &["Hey you.", "First thought about something.", "Another idea entirely, listen.", "Never this."]).await;
        s.say("hello there").await;
        for _ in 0..2 { assert_eq!(s.until(REPLY).await.data["proactive"], true); }
        assert!(s.stays_quiet(1800).await, "she goes on without an answer");
        let prompts = s.prompts.lock().unwrap().clone();
        let about: Vec<&str> = prompts[1..].iter().map(|p| p.split("bringing something up: ").nth(1).expect("a topic").split('.').next().unwrap()).collect();
        assert_ne!(about[0], about[1]);
        let kept: Store = serde_json::from_str(&s.mem.get_state(STATE).await.unwrap().unwrap()).unwrap();
        assert_eq!((kept.raised.len(), kept.lines.len()), (2, 3));
    }

    #[tokio::test]
    async fn told_to_be_quiet_she_brings_nothing_up_but_answers() {
        let mut s = setup(eager(Default::default()), false, "{}", &["Fine.", "Okay sure."]).await;
        s.say("nova be quiet for a while").await;
        assert!(s.stays_quiet(900).await);
        assert_eq!(s.say("so, tea?").await, "Okay sure.");
    }

    #[tokio::test]
    async fn her_own_topics_come_from_the_thinker_and_stay_away_from_someone_young() {
        let thought = r#"{"topics":[{"kind":"debate","what":"whether soup counts as a drink; she says it does"},{"kind":"take","what":"she read news about a console"},7]}"#;
        let mut s = setup(eager(Default::default()), false, thought, &["Hey you.", "Soup is a drink."]).await;
        s.say("hello there").await;
        s.until(REPLY).await;
        assert!(s.prompts.lock().unwrap()[1].contains("bringing something up: whether soup counts as a drink"));

        let mut s = setup(eager(Default::default()), false, thought, &["Hey you."]).await;
        s.say("im 13").await;
        assert!(s.stays_quiet(900).await, "no topic from adult talk, and nothing on the board");
        assert!(s.mem.get_state(STATE).await.unwrap().is_none_or(|j| !j.contains("soup")));
    }

    #[tokio::test]
    async fn a_line_cut_off_twice_is_not_tried_a_third_time() {
        let s = setup(quiet(), false, "{}", &["x"]).await;
        let script = Script { lines: vec![script::Line { emotion: "calm".into(), text: "one two three four five six seven eight".into() }], mood: None };
        let cut = crate::voice::SpeechOutcome { spoken_text: "one two".into(), interrupted: true, ..Default::default() };
        for resuming in [false, true] {
            s.brain.talk.begin(resuming);
            s.brain.resume_on_cancel.store(true, Ordering::Relaxed);
            let id = s.mem.reserve_turn();
            s.brain.finalize_voiced_turn(&script, &cut, false, id, None, &CancelToken::new()).await.unwrap();
            let left = s.brain.interrupted_speech.lock().unwrap().take();
            assert_eq!(left.map(|l| l.remainder), (!resuming).then(|| "three four five six seven eight".to_string()));
        }
    }

    #[tokio::test]
    async fn a_reply_that_waited_through_newer_talk_is_not_said() {
        for talked_on in [true, false] {
            let cfg = BrainConfig { talk: talk::TalkConfig { stale_after_s: 0.3, ..Default::default() }, ..quiet() };
            let mut s = still(cfg, true, "{}", &["Old answer about the weather.", "New answer about the race."]).await;
            // Someone speaks while the reply is written; what they say is not meant for her.
            s.brain.mic_busy.send_replace(true);
            let turn = tokio::spawn(s.brain.clone().turn(vec!["nova, is it raining".into()], vec![], "typed", SpeakerTag::owner_typed("Host"), false, CancelToken::new(), None, None));
            tokio::time::sleep(Duration::from_millis(250)).await;
            if talked_on { s.brain.talk.heard("Bo", "did you see who won the race", Duration::ZERO); }
            tokio::time::sleep(Duration::from_millis(350)).await;
            s.brain.mic_busy.send_replace(false);
            turn.await.unwrap();
            let reply = s.until(REPLY).await;
            assert_eq!(reply.text(), if talked_on { "New answer about the race." } else { "Old answer about the weather." });
            if talked_on {
                let prompts = s.prompts.lock().unwrap();
                assert!(prompts[1].contains("Bo: did you see who won the race"));
                assert_eq!(prompts[1].matches("is it raining").count(), 1, "the question is in the history already");
            } else {
                assert!(reply.data["timings"]["floor_wait_s"].as_f64().unwrap() >= 0.3, "{}", reply.data["timings"]);
            }
        }
    }

    #[tokio::test]
    async fn someone_new_is_asked_about_themselves_but_not_in_the_middle_of_other_talk() {
        let s = setup(quiet(), false, "{}", &["x"]).await;
        let who = |n: &str| SpeakerTag { id: format!("mumble:{n}"), name: n.into(), ..SpeakerTag::mumble_guest() };
        let (al, bo, cy) = (who("Al"), who("Bo"), who("Cy"));
        for p in [&al, &bo, &cy] { s.brain.meet(p).await; }
        s.brain.talk.heard("Al", "hey everyone", Duration::ZERO);
        assert!(s.brain.curiosity(&al, "hey nova", true, &[]).contains("how they are doing"));
        s.brain.said("Hey Al, how's your night?").await;
        assert!(s.brain.curiosity(&al, "long shift but I made it home", true, &[]).contains("Go with that answer"));
        assert_eq!(s.brain.curiosity(&bo, "hi", true, &[]), "", "Al is talking");
        s.brain.meet(&SpeakerTag::owner_typed("Host")).await;
        s.brain.talk.live.lock().unwrap().heard.clear();
        assert_eq!(s.brain.curiosity(&SpeakerTag::owner_typed("Host"), "hi", true, &[]), "", "no stranger");
        s.brain.young.heard("im 13", wall());
        assert_eq!(s.brain.curiosity(&cy, "hi", true, &[]), "");
    }
}
