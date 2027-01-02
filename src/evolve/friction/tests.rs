//! Tests for finding moments that went wrong in a session.

use super::*;
use crate::audit::SkillCandidate;
use serde_json::json;

/// Builds an invented session log.
struct Log {
    lines: Vec<String>,
    wall: f64,
    uid: u64,
}

impl Log {
    fn new() -> Self {
        let mut l = Self { lines: vec![], wall: 1000.0, uid: 0 };
        l.push("session_start", json!({}));
        l
    }
    fn push(&mut self, kind: &str, data: Value) -> &mut Self {
        self.lines.push(json!({"type": kind, "data": data, "t": self.wall - 1000.0, "wall": self.wall}).to_string());
        self
    }
    fn wait(&mut self, s: f64) -> &mut Self {
        self.wall += s;
        self
    }
    fn hear(&mut self, tag: &Value, text: &str) -> &mut Self {
        self.uid += 1;
        let uid = self.uid;
        self.push("final_text", json!({"text": text, "utterance_id": uid, "speaker": tag}))
    }
    fn turn(&mut self, tag: &Value, text: &str) -> &mut Self {
        self.push("user_turn", json!({"text": text, "parts": 1, "speaker": tag})).wait(1.0)
    }
    fn ask(&mut self, tag: &Value, text: &str) -> &mut Self {
        if tag["channel"] == "typed" { self.push("typed_text", json!({"text": text})); } else { self.hear(tag, text); }
        self.turn(tag, text)
    }
    fn begin(&mut self, text: &str) -> &mut Self {
        self.push("speech_start", json!({"filler": false})).push("reply", json!({"text": text, "proactive": false, "skills": ["conversation"]}))
    }
    fn end(&mut self, id: i64, played: f64, spoken: &str, cut: bool) -> &mut Self {
        self.push("speech_end", json!({"filler": false, "turn_id": id, "playback_s": played, "spoken_text": spoken, "interrupted": cut}))
    }
    fn say(&mut self, id: i64, text: &str) -> &mut Self {
        self.begin(text).wait(3.0).end(id, 3.0, text, false).wait(1.0)
    }
    fn cut(&mut self, reason: &str) -> &mut Self {
        self.push("turn_cancel", json!({"reason": reason, "from_brain": true}))
    }
    fn mined_with(&self, audited: &[TurnRecord], min_strength: f64) -> Mined {
        let (events, bad) = parse_log(&self.lines.join("\n"));
        let mut out = Mined { sessions: 1, ..Default::default() };
        out.skipped.unreadable_lines = bad;
        mine_session("s1", &events, audited, &Options { min_strength, ..Default::default() }, &mut None, &mut out);
        out
    }
    fn mined(&self) -> Mined {
        self.mined_with(&[], 0.3)
    }
}

fn typed() -> Value {
    json!({"id": "owner", "name": "Host", "role": "owner", "channel": "typed", "trusted": true})
}
fn mic(similarity: Option<f64>) -> Value {
    let mut v = json!({"id": "owner", "name": "Host", "role": "owner", "channel": "mic", "trusted": true});
    if let Some(s) = similarity { v["similarity"] = json!(s); }
    v
}
fn caller() -> Value {
    json!({"id": "guest", "name": "Bo", "role": "guest", "channel": "mumble", "trusted": false})
}
fn viewer() -> Value {
    json!({"id": "studio:vi", "name": "vi", "role": "chat_viewer", "channel": "stream_chat", "trusted": false})
}

#[test]
fn a_calm_session_gives_nothing() {
    let mut l = Log::new();
    let feel = |v: f64, at: f64| json!({"mood": {"valence": v, "energy": 0.5, "label": "calm", "updated": at}});
    l.ask(&typed(), "tell me about the moon").say(2, "It is far away.");
    l.push("thought", feel(0.5, 1005.0));
    l.wait(300.0).push("thought", feel(0.4, 1305.0)); // plain drift
    l.ask(&caller(), "nice, how far").say(4, "Very far.");
    // Someone adds more before she answers, and she is muted once.
    l.ask(&typed(), "and mars").cut("superseded").ask(&typed(), "and mars and venus").begin("Farther.").wait(9.0).cut("deafened").end(6, 9.0, "Farther.", true);
    // Laughter over her.
    l.ask(&mic(Some(0.6)), "one more").begin("A long story about a goat").wait(12.0).hear(&mic(Some(0.6)), "haha").cut("barge_in").end(8, 12.0, "A long story", true);
    let m = l.mined_with(&[], 0.0);
    assert_eq!(m.entries, vec![], "{m:#?}");
    assert_eq!(m.skipped.reactions, 1);
}

#[test]
fn a_correction_lands_on_the_reply_before_it() {
    let mut l = Log::new();
    l.ask(&typed(), "how was your day").say(2, "As an assistant I do not have days.");
    l.ask(&typed(), "Hey Nova, stop talking like an assistant.").say(4, "Fair.");
    let m = l.mined();
    assert_eq!(m.entries.len(), 1);
    let e = &m.entries[0];
    assert_eq!((e.kind, e.who, e.turn_id, e.session.as_str()), (Kind::Correction, Who::Owner, Some(2), "s1"));
    assert_eq!((e.person_said.as_str(), e.nova_said.as_str()), ("how was your day", "As an assistant I do not have days."));
    assert_eq!(e.signals[0].said, "Hey Nova, stop talking like an assistant.");
    assert!(e.may_steer() && e.strength >= 0.7);
}

#[test]
fn only_a_confirmed_owner_corrects() {
    let assumed = mic(None);
    let first_voice = mic(Some(1.0));
    let mut claims = caller();
    claims["role"] = json!("owner");
    claims["trusted"] = json!(true);
    for tag in [caller(), viewer(), assumed, first_voice, mic(Some(0.1)), claims, json!(null), json!({"role": 3})] {
        let mut l = Log::new();
        l.ask(&typed(), "how was your day").say(2, "Long.").ask(&tag, "stop talking like an assistant").say(4, "No.");
        let m = l.mined_with(&[], 0.0);
        assert_eq!(m.entries, vec![], "{tag}");
        assert_eq!(m.skipped.corrections_not_from_owner, 1, "{tag}");
    }
    let mut l = Log::new();
    l.ask(&typed(), "how was your day").say(2, "Long.").ask(&mic(Some(0.6)), "stop talking like an assistant").say(4, "No.");
    assert_eq!(l.mined().entries.len(), 1);
}

#[test]
fn a_turn_with_two_voices_is_not_the_owners() {
    for order in [[caller(), mic(Some(0.6))], [mic(Some(0.6)), caller()]] {
        let mut l = Log::new();
        l.ask(&typed(), "how was your day").say(2, "Long.");
        l.hear(&order[0], "make it shorter").hear(&order[1], "keep it short");
        l.push("user_turn", json!({"text": "make it shorter keep it short", "parts": 2, "speaker": order[1]}));
        assert_eq!(l.mined_with(&[], 0.0).entries, vec![]);
    }
}

#[test]
fn a_correction_needs_a_recent_reply_and_to_be_meant_for_her() {
    let mut l = Log::new();
    l.ask(&typed(), "make it shorter").say(2, "What?");
    l.wait(500.0).ask(&typed(), "make it shorter");
    // Said in the room, never answered.
    l.say(4, "Okay.").hear(&mic(Some(0.6)), "make it shorter");
    assert_eq!(l.mined_with(&[], 0.0).entries, vec![]);
}

#[test]
fn an_interruption_needs_support() {
    let run = |played: f64, reason: &str, text: &str, answered: bool| {
        let mut l = Log::new();
        l.ask(&caller(), "tell me a story").begin("Once there was a goat").wait(played);
        l.push("partial_text", json!({"text": "so", "utterance_id": 2})).cut(reason).end(2, played, "Once there", true);
        l.wait(1.0).hear(&caller(), text);
        if answered { l.turn(&caller(), text); }
        l.mined()
    };
    assert!(run(3.0, "barge_in", "so what about lunch today", true).entries.is_empty());
    let long = run(14.0, "barge_in", "so what about lunch today", true);
    assert_eq!((long.entries[0].kind, long.entries[0].who), (Kind::Interrupted, Who::Caller));
    assert_eq!(long.entries[0].nova_said, "Once there was a goat");
    assert!(!long.entries[0].may_steer());
    assert!(run(3.0, "barge_in", "stop talking", false).entries[0].strength >= 0.5);
    assert!(run(14.0, "interject_resume", "no way a goat did that", true).entries.is_empty());
    assert!(run(14.0, "barge_in", "pass me the salt please", false).entries.is_empty(), "talk between others");
}

#[test]
fn the_stop_button_has_no_known_owner() {
    let mut l = Log::new();
    l.ask(&typed(), "tell me a story").begin("Once there was a goat").wait(14.0).cut("ui_interrupt").end(2, 14.0, "Once", true);
    let e = &l.mined().entries[0];
    assert_eq!((e.kind, e.who, e.may_steer()), (Kind::Interrupted, Who::Unknown, false));
}

#[test]
fn a_late_reply_counts_by_its_wait_and_model_trouble_does_not() {
    let run = |wait: f64, trouble: bool| {
        let mut l = Log::new();
        l.ask(&typed(), "what do you think of rust").push("speech_filler", json!({"text": "Uh, hang on a sec."}));
        l.push("speech_start", json!({"filler": true})).push("speech_end", json!({"filler": true, "interrupted": false}));
        if trouble { l.push("llm_error", json!({"stage": "speaker", "error": "x"})); }
        l.wait(wait).say(2, "Solid.");
        l.mined()
    };
    assert!(run(2.0, false).entries.is_empty());
    let late = run(11.0, false);
    assert_eq!((late.entries[0].kind, late.entries[0].who, late.entries[0].turn_id), (Kind::Late, Who::Owner, Some(2)));
    let broken = run(11.0, true);
    assert!(broken.entries.is_empty());
    assert_eq!(broken.skipped.model_trouble, 1);
}

#[test]
fn a_mood_drop_is_more_than_drift() {
    let feel = |v: f64, at: f64| json!({"valence": v, "energy": 0.5, "label": "hurt", "updated": at});
    let run = |after: f64, skills: Value| {
        let mut l = Log::new();
        l.ask(&typed(), "hi").push("reply", json!({"text": "Hey.", "mood": feel(0.1, 1001.0)}));
        l.ask(&typed(), "your singing was awful").push("reply", json!({"text": "Ouch.", "skills": skills, "mood": feel(after, 1003.0)}));
        l.mined()
    };
    let m = run(-0.1, json!([]));
    assert_eq!((m.entries.len(), m.entries[0].kind, m.entries[0].nova_said.as_str()), (1, Kind::MoodDrop, "Ouch."));
    assert!(run(0.06, json!([])).entries.is_empty());
    assert!(run(-0.1, json!(["comfort"])).entries.is_empty(), "she is meant to feel along");
}

fn record(text: &str, similarity: f64, selected: bool) -> TurnRecord {
    TurnRecord {
        turn_key: format!("s1:{text}:{similarity}"),
        session: "s1".into(),
        assembled_text: text.into(),
        created: 1002.0,
        skill_candidates: vec![
            SkillCandidate { name: "comfort".into(), similarity, cutoff: 0.72, selected },
            SkillCandidate { name: "gaming".into(), similarity: 0.4, cutoff: 0.72, selected: false },
        ],
        ..Default::default()
    }
}

#[test]
fn a_skill_just_under_the_cutoff_is_listed() {
    let mut l = Log::new();
    l.ask(&typed(), "today was rough").say(2, "Cool.");
    let m = l.mined_with(&[record("today was rough", 0.719, false)], 0.3);
    assert_eq!((m.entries[0].kind, m.entries[0].turn_id), (Kind::SkillNearMiss, Some(2)));
    assert!(m.entries[0].signals[0].evidence.contains("comfort"));
    for other in [record("today was rough", 0.6, false), record("today was rough", 0.73, true), record("something else", 0.719, false)] {
        assert!(l.mined_with(&[other], 0.0).entries.is_empty());
    }
}

#[test]
fn signals_on_one_reply_become_one_entry() {
    let mut l = Log::new();
    l.ask(&typed(), "tell me about cheese").push("speech_filler", json!({"text": "Uh, hang on a sec."})).wait(6.0);
    l.begin("Cheese is made of").wait(12.0).push("typed_text", json!({"text": "too long"})).cut("barge_in");
    l.end(2, 12.0, "Cheese is", true).turn(&typed(), "too long").say(4, "Milk.");
    let m = l.mined();
    assert_eq!(m.entries.len(), 1);
    let e = &m.entries[0];
    assert_eq!(e.signals.iter().map(|s| s.kind).collect::<Vec<_>>(), [Kind::Correction, Kind::Interrupted, Kind::Late]);
    assert!(e.strength > e.signals[0].strength && e.strength <= 1.0);
    assert_eq!((e.who, e.nova_said.as_str()), (Who::Owner, "Cheese is made of"));
}

#[test]
fn a_line_of_her_own_is_not_tied_to_the_last_person() {
    let mut l = Log::new();
    l.ask(&typed(), "hello").push("speech_start", json!({"filler": false}));
    l.push("reply", json!({"text": "I was thinking about bees.", "proactive": true})).wait(2.0).end(3, 2.0, "", false);
    l.ask(&typed(), "stop saying weird things").say(5, "Never.");
    let e = &l.mined().entries[0];
    assert!(e.proactive && e.person_said.is_empty());
    assert_eq!(e.nova_said, "I was thinking about bees.");
}

#[test]
fn correction_phrases() {
    for yes in [
        "Shorter.", "nova, shorter please", "okay that was too long", "can you make it shorter", "Don\u{2019}t call me sir",
        "bro you sound like a customer support bot", "why do you sound like an assistant", "That's not what I asked.", "You keep saying that word",
        "Cool. But stop repeating yourself.", "just talk normally",
        "you don't have to call me captain", "can you just answer like a normal person", "I want you to be more serious", "you need to talk less",
        "no, you're doing it wrong",
    ] {
        assert!(correction(yes).is_some(), "{yes}");
    }
    for no in [
        "", "...", "this movie was too long to watch twice", "I need shorter hair", "you sound happy", "she said you talk too much",
        "they told me to stop saying it", "do you sound like a robot in the recording", "don't say that", "stop", "the ride got shorter",
        "I like talking to you", "I need to keep it short today", "he eats like a normal person", "please", "nova", "you", "you were right about the bot",
    ] {
        assert_eq!(correction(no), None, "{no}");
    }
}

#[test]
fn broken_and_old_lines_do_not_stop_it() {
    let text = [
        "not json", "{\"type\":\"user_turn\"", "[]", "7", "{\"data\":{}}", "{\"type\":\"log_lagged\",\"data\":{\"missed\":3}}",
        "{\"type\":\"user_turn\"}", "{\"type\":\"reply\",\"data\":null}", "{\"type\":\"speech_start\",\"data\":[1]}",
        "{\"type\":\"turn_cancel\",\"data\":{\"reason\":5}}", "{\"type\":\"speech_end\",\"wall\":\"x\"}", "{\"type\":\"speech_filler\"}",
        "{\"type\":\"thought\",\"data\":{\"mood\":\"sad\"}}", "{\"type\":\"reply\",\"data\":{\"mood\":{\"valence\":null},\"skills\":7}}",
        "{\"type\":\"final_text\",\"data\":{\"speaker\":[]}}", "{\"type\":\"turn_cancel\"}",
    ].join("\n");
    let (events, bad) = parse_log(&text);
    assert_eq!((events.len(), bad), (11, 5));
    let mut out = Mined::default();
    mine_session("old", &events, &[], &Options { min_strength: 0.0, ..Default::default() }, &mut None, &mut out);
}

#[tokio::test]
async fn reads_a_folder_and_a_database_without_changing_either() {
    let dir = tempfile::tempdir().unwrap();
    let runs = dir.path().join("runs");
    std::fs::create_dir(&runs).unwrap();
    let mut l = Log::new();
    l.ask(&typed(), "today was rough").say(2, "Cool.");
    std::fs::write(runs.join("s1.jsonl"), l.lines.join("\n")).unwrap();
    std::fs::write(runs.join("s2.jsonl"), b"\xff\xfe broken\n").unwrap();
    std::fs::write(runs.join("notes.txt"), "not a log").unwrap();
    let db = dir.path().join("audit.db");
    {
        let store = AuditStore::open(&db.to_string_lossy()).await.unwrap();
        store.record_turn(&record("today was rough", 0.719, false), 1002.0).await.unwrap();
    }
    let state = || {
        let mut files: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|f| f.unwrap().path()).filter(|p| p.is_file()).collect();
        files.sort();
        files.into_iter().map(|p| (std::fs::read(&p).unwrap(), p)).collect::<Vec<_>>()
    };
    let before = state();
    let m = mine(&runs, Some(&db), &Options::default()).await.unwrap();
    assert_eq!((m.sessions, m.entries.len(), m.skipped.unreadable_lines), (2, 1, 1));
    assert_eq!(m.entries[0].kind, Kind::SkillNearMiss);
    assert!(before == state(), "the database or its folder changed");
    let store = AuditStore::open_read_only(&db.to_string_lossy()).await.unwrap();
    assert!(store.record_turn(&record("x", 0.1, false), 1.0).await.is_err());
    assert!(mine(&runs, Some(&dir.path().join("none.db")), &Options::default()).await.is_err());
    assert!(!dir.path().join("none.db").exists());
}

fn owner_typed() -> Value { json!({"id": "owner", "name": "Host", "role": "owner", "channel": "typed", "trusted": true}) }
fn owner_voice() -> Value { json!({"id": "owner", "name": "Host", "role": "owner", "channel": "mic", "trusted": true, "similarity": 0.6}) }

#[test]
fn skill_scores_in_the_log_replace_the_audit_database() {
    let near = |similarity: f64, selected: bool| {
        let mut l = Log::new();
        l.ask(&owner_typed(), "my squad fell apart again").push("speech_start", json!({"filler": false})).push("reply", json!({
            "text": "Oh well then.", "proactive": false, "skills": ["conversation"], "turn_id": 3,
            "skill_candidates": [{"name": "gaming", "similarity": similarity, "cutoff": 0.72, "selected": selected}, {"name": "comfort", "similarity": 0.4, "cutoff": 0.72, "selected": false}],
        }));
        l.mined()
    };
    let m = near(0.719, false);
    assert_eq!((m.entries[0].kind, m.entries[0].turn_id, m.entries[0].may_steer()), (Kind::SkillNearMiss, Some(3), true));
    assert!(m.entries[0].signals[0].evidence.contains("gaming scored 0.719"));
    for (s, chosen) in [(0.60, false), (0.80, true), (0.719, true)] { assert!(near(s, chosen).entries.is_empty(), "{s}"); }
}

#[test]
fn a_cancel_that_names_its_utterance_is_joined_with_the_words() {
    let cut = |by: Value, tag: Value| {
        let mut l = Log::new();
        l.ask(&owner_typed(), "tell me everything").begin("Well, where do I even start with all of this").wait(8.0);
        // An older voice in the window that did not do it.
        l.push("partial_text", json!({"text": "unrelated", "utterance_id": 90}));
        l.push("turn_cancel", json!({"reason": "barge_in", "from_brain": true, "utterance_id": 77, "by": by})).end(2, 8.0, "Well, where", true).wait(3.0);
        l.push("final_text", json!({"text": "shut up already", "utterance_id": 77, "speaker": tag}));
        l.mined().entries.remove(0)
    };
    let e = cut(Value::Null, owner_voice());
    assert_eq!((e.kind, e.who, e.signals[0].said.as_str()), (Kind::Interrupted, Who::Owner, "shut up already"));
    let short = json!({"role": "owner", "channel": "mic", "trusted": true, "similarity": 0.6});
    assert_eq!(cut(short.clone(), owner_voice()).who, Who::Owner);
    let caller = json!({"id": "m", "name": "Robin", "role": "guest", "channel": "mumble", "trusted": false});
    assert_eq!(cut(Value::Null, caller.clone()).who, Who::Caller);
    assert_eq!(cut(short, caller).who, Who::Unknown, "the two do not agree");
}

#[test]
fn utterance_ids_say_which_lines_a_turn_is_made_of() {
    let caller = json!({"id": "m", "name": "Robin", "role": "guest", "channel": "mumble", "trusted": false});
    let mut l = Log::new();
    l.ask(&owner_typed(), "hi").say(1, "Hello there you lovely human being.");
    // The caller says the same words, but is not in the turn.
    l.push("final_text", json!({"text": "be shorter", "utterance_id": 50, "speaker": caller}));
    l.push("final_text", json!({"text": "be shorter", "utterance_id": 51, "speaker": owner_voice()}));
    l.push("user_turn", json!({"text": "be shorter", "parts": 1, "utterance_ids": [51], "speaker": owner_voice()}));
    let m = l.mined();
    assert_eq!((m.entries.len(), m.entries[0].who, m.skipped.corrections_not_from_owner), (1, Who::Owner, 0));
}

#[test]
fn nothing_is_learned_from_a_session_with_someone_under_18() {
    let mut l = Log::new();
    l.ask(&owner_typed(), "hi").say(1, "Hello there.").ask(&owner_typed(), "be shorter").say(2, "Fine.").ask(&owner_typed(), "I'm 13").say(3, "Okay little gamer.").ask(&owner_typed(), "be more fun").say(4, "Fine.");
    let m = l.mined();
    assert_eq!((m.entries.len(), m.skipped.someone_under_18), (0, 2), "also not from what came before they said it");
}

#[tokio::test]
async fn someone_under_18_is_still_here_right_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let talk = |wall: f64, said: &str| {
        let mut l = Log::new();
        l.wall = wall;
        l.lines.clear();
        l.push("session_start", json!({})).ask(&owner_typed(), said).say(1, "Hello there.").ask(&owner_typed(), "be shorter");
        l.lines.join("\n")
    };
    std::fs::write(dir.path().join("1.jsonl"), talk(1000.0, "I'm 13")).unwrap();
    std::fs::write(dir.path().join("2.jsonl"), talk(5000.0, "hi")).unwrap();
    std::fs::write(dir.path().join("3.jsonl"), talk(50_000.0, "hi")).unwrap();
    let m = mine(dir.path(), None, &Options::default()).await.unwrap();
    assert_eq!(m.entries.iter().map(|e| e.session.as_str()).collect::<Vec<_>>(), ["3"]);
    assert_eq!(m.skipped.someone_under_18, 2);
}

#[test]
fn being_wrong_about_her_own_state_counts_with_what_it_really_was() {
    let owner = json!({"channel": "typed", "role": "owner", "trusted": true, "name": "O"});
    let caller = json!({"channel": "mumble", "role": "guest", "trusted": false, "name": "Al"});
    for (tag, who) in [(&owner, Who::Owner), (&caller, Who::Caller)] {
        let mut l = Log::new();
        l.ask(tag, "is there video").say(5, "Mumble gets audio only.").ask(tag, "we can see your face")
            .push("self_wrong", json!({"turn_id": 5, "thought": "that nobody could see her", "was": "her camera was live in the call", "speaker": tag}))
            .say(6, "Oh. Hi then.");
        let m = l.mined();
        assert_eq!(m.entries.len(), 1);
        let e = &m.entries[0];
        assert_eq!((e.kind, e.who, e.turn_id, e.may_steer()), (Kind::WrongState, who, Some(5), who == Who::Owner));
        assert!(e.signals[0].evidence.contains("her camera was live"), "{:?}", e.signals);
    }
}

#[test]
fn operator_decision_tuned_out_becomes_owner_correction() {
    let mut l = Log::new();
    l.ask(&owner_typed(), "tell me about ranked")
        .say(8, "Long rambling reply with way too many words here.")
        .push("operator_decision", json!({
            "action": "ReplyNow",
            "last_turn_outcome": "tuned_out_too_long",
            "last_turn_confidence": 0.84,
            "scores": { "addressed_to_nova": 0.92, "user_wants_shorter": 0.72 }
        }))
        .ask(&owner_typed(), "yeah cool whatever");
    let m = l.mined();
    assert_eq!(m.entries.len(), 1);
    let e = &m.entries[0];
    assert_eq!((e.kind, e.who, e.may_steer()), (Kind::Correction, Who::Owner, true));
    assert!(e.signals[0].evidence.contains("tuned_out_too_long"), "{:?}", e.signals);
}

#[test]
fn operator_decision_wait_more_or_unaddressed_is_ignored() {
    let mut l = Log::new();
    l.ask(&owner_typed(), "tell me about ranked")
        .say(9, "Short reply.")
        .push("operator_decision", json!({
            "action": { "WaitMore": 650 },
            "last_turn_outcome": "tuned_out_too_long",
            "last_turn_confidence": 0.91,
            "scores": { "addressed_to_nova": 0.92, "user_wants_shorter": 0.80 }
        }))
        .ask(&owner_typed(), "whatever");
    let m = l.mined();
    assert!(m.entries.is_empty(), "{:?}", m.entries);
}
