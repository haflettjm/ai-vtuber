//! Tests for learning, recalling, changing and undoing facts.

use super::*;
use crate::embed::{Embed, FakeEmbed};
use crate::memory::{by_rule, choose, Proposal, Shelf};

fn emb(t: &str) -> Vec<f32> { FakeEmbed.embed(t).unwrap() }

async fn mem() -> (Memory, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    (Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap(), dir)
}

/// What her memory page showed after one call.
pub(crate) const TEN: [&str; 10] = [
    "There is a working mumble video client showing Nova's face - builders knew before she did",
    "mogg claims to be a big builder; owes three adjectives under house rules",
    "Mumble now has video and her face is streaming to the call",
    "7Q asked whether Nova has mumble video; she said audio-only, face is luxury tier",
    "mogg joined via mumble, claims to be a big builder, owes three adjectives",
    "mogg self-identifies as a big builder",
    "Ewan is part of the call crew; finn calls him Ewan Montero",
    "mogg claims to be a big builder on stage/avatar work and keeps re-checking in on Nova's feelings",
    "House rule bit: all builders owe three adjectives before the deluxe spin unlocks",
    "mogg self-identifies as a big builder on the stage/avatar work",
];

async fn ten() -> (Memory, tempfile::TempDir) {
    let (m, d) = mem().await;
    for t in TEN {
        // As the old version stored them.
        let conn = m.conn.lock().await;
        conn.execute("INSERT INTO facts (wall, updated, text, emb, heard_from, importance) VALUES (1.0, 1.0, ?1, vector32(?2), 'mogg, Tarvik, finn', 5)", (t, vec_lit(&emb(t)))).await.unwrap();
    }
    for name in ["mogg", "Tarvik", "finn"] { m.meet(&format!("mumble:{name}"), name).await.unwrap().unwrap(); }
    (m, d)
}

async fn learn(m: &Memory, text: &str, about: Option<i64>, from: &str, first_hand: bool) -> Learned {
    m.learn(&NewFact { text, about, heard_from: from, first_hand, session: "s", ..Default::default() }, &emb(text), 0.08).await.unwrap()
}

fn moment<'a>(e: &'a [f32], said: &'a str, who: &str) -> Moment<'a> {
    Moment { emb: e, said, speaker: (!who.is_empty()).then(|| (format!("mumble:{who}"), who.to_string())), k: 6, max_distance: 0.38, half_life_days: 30.0, counts: true, ..Default::default() }
}

#[tokio::test]
async fn a_repeat_makes_stronger_and_a_change_keeps_the_old_wording() {
    let (m, _d) = mem().await;
    let mogg = m.meet("mumble:mogg", "mogg").await.unwrap();
    let Learned::New(id) = learn(&m, "mogg is a big builder", mogg, "Sam", false).await else { panic!() };
    assert_eq!(learn(&m, "mogg self-identifies as a big builder", mogg, "mogg", true).await, Learned::Stronger(id));
    assert_eq!(learn(&m, "mogg is a big builder on the stage work", mogg, "mogg", true).await, Learned::Changed(id));
    let row = m.facts(30.0).await.unwrap().remove(0);
    assert_eq!((row.strength, row.first_hand, row.heard_from.as_str(), row.past.len()), (3, true, "mogg", 1));
    assert_eq!(row.past[0].text, "mogg is a big builder");
    // Another person says the opposite: mogg knows better. Mogg may change it, and pinned stays.
    let Learned::New(cats) = learn(&m, "mogg likes cats", mogg, "mogg", true).await else { panic!() };
    assert_eq!(learn(&m, "mogg hates cats", mogg, "Tarvik", false).await, Learned::Skipped("someone closer to it said otherwise"));
    assert_eq!(learn(&m, "mogg hates cats", mogg, "mogg", true).await, Learned::Changed(cats));
    let row = m.facts(30.0).await.unwrap().into_iter().find(|r| r.id == cats).unwrap();
    assert_eq!((row.text.as_str(), row.past[0].text.as_str(), row.past[0].why.as_str()), ("mogg hates cats", "mogg likes cats", "changed"));
    m.change_facts(&[cats], &FactChange::Pin(true)).await.unwrap();
    assert!(matches!(learn(&m, "mogg likes cats", mogg, "mogg", true).await, Learned::Skipped(_)));
    // The same words about someone else are another fact.
    let sam = m.meet("mumble:Sam", "Sam").await.unwrap();
    assert!(matches!(learn(&m, "Sam hates cats", sam, "Sam", true).await, Learned::New(_)));
    assert_eq!(m.fact_count().await.unwrap(), 3);
}

#[tokio::test]
async fn the_thinker_can_point_at_the_fact_that_changed_but_not_at_someone_elses() {
    let (m, _d) = mem().await;
    let (mogg, sam) = (m.meet("mumble:mogg", "mogg").await.unwrap(), m.meet("mumble:Sam", "Sam").await.unwrap());
    let Learned::New(old) = learn(&m, "mogg works at Valve", mogg, "mogg", true).await else { panic!() };
    let text = "mogg works at Epic";
    let new = |about, from| NewFact { text, about, heard_from: from, first_hand: true, updates: Some(old), session: "s", ..Default::default() };
    assert!(matches!(m.learn(&new(sam, "Sam"), &emb(text), 0.08).await.unwrap(), Learned::New(_)));
    assert_eq!(m.learn(&new(mogg, "mogg"), &emb(text), 0.08).await.unwrap(), Learned::Changed(old));
}

#[tokio::test]
async fn a_joke_is_kept_only_when_it_comes_back() {
    let (m, _d) = mem().await;
    let text = "the toaster is cursed";
    let joke = |session| NewFact { text, kind: "running joke", heard_from: "Sam", session, ..Default::default() };
    for _ in 0..2 { assert!(matches!(m.learn(&joke("monday"), &emb(text), 0.08).await.unwrap(), Learned::Skipped(_))); }
    assert!(matches!(m.learn(&joke("tuesday"), &emb(text), 0.08).await.unwrap(), Learned::New(_)));
    assert_eq!(m.facts(30.0).await.unwrap()[0].kind, "running joke");
}

#[tokio::test]
async fn whoever_is_here_or_named_comes_to_mind_without_matching_words() {
    let (m, _d) = mem().await;
    let (mogg, ewan) = (m.meet("mumble:mogg", "mogg").await.unwrap(), m.who_is("Ewan", "person", &[]).await.unwrap());
    m.also_called(ewan.unwrap(), "Montero").await.unwrap();
    for (t, w) in [("mogg builds stages", mogg), ("mogg owns two parrots", mogg), ("Ewan fears geese", ewan), ("Rust compiles slowly", None)] { learn(&m, t, w, "Sam", false).await; }
    let hello = "hey what is up";
    let e = emb(hello);
    assert!(m.recall_facts(&e, 6, 0.38, 30.0).await.unwrap().is_empty(), "the old way finds nothing");
    let hits = m.recall(&moment(&e, hello, "mogg")).await.unwrap();
    assert_eq!(hits.len(), 2);
    assert!(hits.iter().all(|h| h.about.as_deref() == Some("mogg") && h.why.as_deref() == Some("mogg is speaking")));
    let ask = "seen montero's new hat?";
    let e = emb(ask);
    let hits = m.recall(&moment(&e, ask, "")).await.unwrap();
    assert_eq!((hits[0].text.as_str(), hits[0].why.as_deref()), ("Ewan fears geese", Some("Ewan was mentioned")));
    let here = ["Ewan".to_string()];
    let hits = m.recall(&Moment { present: &here, ..moment(&e, "hm", "") }).await.unwrap();
    assert_eq!(hits[0].why.as_deref(), Some("Ewan is here"));
    assert!(m.recall(&Moment { present: &here, topic_only: true, ..moment(&e, "Ewan", "mogg") }).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_name_in_a_fact_is_enough_even_without_an_entry() {
    let (m, _d) = ten().await;
    let ask = "nova, do you remember ewan?";
    let e = emb(ask);
    let hits = m.recall(&Moment { max_distance: 0.0, ..moment(&e, ask, "") }).await.unwrap();
    assert_eq!((hits.len(), hits[0].id, hits[0].why.as_deref()), (1, 7, Some("it names Ewan")));
    // A backup comes back whole, but nothing twice.
    assert!(!m.restore_fact(TEN[5], &emb(TEN[5]), "", false, 5, false, "", None).await.unwrap());
    assert!(m.restore_fact("mogg is a big builder", &e, "", false, 5, false, "", None).await.unwrap());
}

#[tokio::test]
async fn recall_stays_small_and_quick() {
    let (m, _d) = mem().await;
    let mogg = m.meet("mumble:mogg", "mogg").await.unwrap();
    for i in 0..200 { m.who_is(&format!("person{i}"), "person", &[]).await.unwrap(); }
    let conn = m.conn.lock().await;
    conn.execute("BEGIN", ()).await.unwrap();
    for i in 0..1500 {
        let t = format!("mogg knows thing number {i} about {}", "stages ".repeat(20));
        conn.execute("INSERT INTO facts (wall, updated, text, emb, about) VALUES (?1, ?1, ?2, vector32(?3), ?4)", (i as f64, t.as_str(), vec_lit(&emb(&t)), if i % 2 == 0 { opt(mogg) } else { Value::Null })).await.unwrap();
    }
    conn.execute("COMMIT", ()).await.unwrap();
    drop(conn);
    let e = emb("mogg stages");
    let t = std::time::Instant::now();
    let hits = m.recall(&moment(&e, "mogg stages", "mogg")).await.unwrap();
    println!("recall over 1500 facts and 200 people: {:?}", t.elapsed());
    assert!(!hits.is_empty() && hits.len() <= 10);
    assert!(hits.iter().map(|h| h.text.len()).sum::<usize>() <= RECALL_CHARS);
}

#[tokio::test]
async fn names_nicknames_and_misheard_ones_lead_to_one_person() {
    let (m, _d) = mem().await;
    let mogg = m.meet("mumble:mogg", "mogg").await.unwrap().unwrap();
    let here = ["mogg".to_string()];
    assert_eq!(m.who_is("Mog", "person", &here).await.unwrap(), Some(mogg), "sounds the same and is here");
    assert_eq!(m.who_is("mog", "person", &[]).await.unwrap(), Some(mogg), "learned");
    assert_ne!(m.who_is("Mogget", "person", &here).await.unwrap(), Some(mogg));
    for vague in ["someone", "they", "", "Al and Bo"] { assert_eq!(m.who_is(vague, "person", &here).await.unwrap(), None, "{vague}"); }
    // A caller who takes the owner's name does not become the owner.
    let owner = m.meet(OWNER, "Kim").await.unwrap().unwrap();
    assert_eq!(m.meet("mumble:Kim", "Kim").await.unwrap(), None);
    assert!(m.who().await.unwrap().iter().find(|w| w.id == owner).unwrap().accounts == ["owner"]);
}

#[tokio::test]
async fn an_owner_has_an_entry_even_when_a_caller_took_the_name_first() {
    let (m, _d) = mem().await;
    let caller = m.meet("mumble:Kim", "Kim").await.unwrap().unwrap();
    let owner = m.meet(OWNER, "Kim").await.unwrap().unwrap();
    assert_ne!(caller, owner);
}

#[tokio::test]
async fn merging_splitting_and_forgetting_people_can_be_undone() {
    let (m, _d) = mem().await;
    let (a, b) = (m.meet("mumble:mogg", "mogg").await.unwrap().unwrap(), m.meet("mumble:Mogget", "Mogget").await.unwrap().unwrap());
    let Learned::New(f1) = learn(&m, "mogg builds stages", Some(a), "mogg", true).await else { panic!() };
    let Learned::New(f2) = learn(&m, "Mogget paints birds", Some(b), "Mogget", true).await else { panic!() };
    m.add_thread(b, "has a painting exam coming up", "coming up", 7.0).await.unwrap().unwrap();
    m.merge_who(a, b).await.unwrap();
    let who = m.who().await.unwrap();
    assert_eq!((who.len(), who[0].accounts.len(), who[0].names[0].0.as_str()), (1, 2, "Mogget"));
    assert!(m.facts(30.0).await.unwrap().iter().all(|f| f.about == Some(a)));
    assert_eq!(m.threads(a).await.unwrap().len(), 1);
    let c = m.split_who(a, "Mogget", &[], &["mumble:Mogget".into()], &[f2]).await.unwrap();
    assert_eq!(m.facts(30.0).await.unwrap().iter().find(|f| f.id == f2).unwrap().about, Some(c));
    assert!(m.split_who(a, "mogg", &[], &[], &[]).await.is_err(), "the main name stays");
    let before = m.who().await.unwrap();
    assert_eq!(m.undo_last().await.unwrap().label, "Split Mogget from mogg");
    m.undo_last().await.unwrap();
    assert_eq!(m.who().await.unwrap().len(), 2);
    assert_eq!(m.facts(30.0).await.unwrap().iter().find(|f| f.id == f2).unwrap().about, Some(b));
    assert_eq!(before.len(), 2);

    m.change_facts(&[f1], &FactChange::Wrong).await.unwrap();
    assert!(matches!(learn(&m, "mogg builds stages", Some(a), "mogg", true).await, Learned::Skipped("marked as wrong")));
    let (accounts, n) = m.forget_who(a).await.unwrap();
    assert_eq!((accounts, n), (vec!["mumble:mogg".to_string()], 0));
    assert!(m.wrong().await.unwrap().is_empty());
    m.undo_last().await.unwrap();
    assert_eq!((m.who().await.unwrap().len(), m.wrong().await.unwrap().len()), (2, 1));
    m.undo_last().await.unwrap();
    assert!(m.facts(30.0).await.unwrap().iter().any(|f| f.id == f1));
    assert_eq!(m.recall_facts(&emb("mogg builds stages"), 1, 0.1, 30.0).await.unwrap().len(), 1, "with its vector");
    assert!(m.undo_last().await.is_err());
}

#[tokio::test]
async fn an_undo_never_overwrites_what_was_learned_since_and_a_reset_leaves_nothing() {
    let (m, _d) = mem().await;
    let mogg = m.meet("mumble:mogg", "mogg").await.unwrap();
    let Learned::New(id) = learn(&m, "mogg likes cats", mogg, "mogg", true).await else { panic!() };
    m.change_facts(&[id], &FactChange::Importance(9)).await.unwrap();
    learn(&m, "mogg hates cats", mogg, "mogg", true).await;
    assert!(m.undo_last().await.is_err());
    assert_eq!(m.facts(30.0).await.unwrap()[0].text, "mogg hates cats");
    m.change_facts(&[id], &FactChange::Forget).await.unwrap();
    m.forget_all(Shelf::Facts, "s").await.unwrap();
    assert!(m.undo_label().is_none());
    let conn = m.conn.lock().await;
    let mut rows = conn.query("SELECT COUNT(*) FROM fact_history", ()).await.unwrap();
    assert_eq!(as_i64(&rows.next().await.unwrap().unwrap().get_value(0).unwrap()), 0);
}

#[tokio::test]
async fn a_feeling_fades_and_the_newest_one_counts() {
    let (m, _d) = mem().await;
    let mogg = m.meet("mumble:mogg", "mogg").await.unwrap().unwrap();
    m.add_thread(mogg, "had a rough day", "feeling", 0.0).await.unwrap().unwrap();
    m.add_thread(mogg, "feels much better now", "feeling", 0.0).await.unwrap().unwrap();
    let exam = m.add_thread(mogg, "has a driving test", "coming up", 2.0).await.unwrap().unwrap();
    assert_eq!(m.threads(mogg).await.unwrap().iter().map(|t| t.text.as_str()).collect::<Vec<_>>(), ["has a driving test", "feels much better now"]);
    m.conn.lock().await.execute("UPDATE open_threads SET until = until - ?1", (4.0 * DAY_S,)).await.unwrap();
    assert_eq!(m.threads(mogg).await.unwrap().len(), 1);
    assert!(!m.close_thread(mogg + 1, exam).await.unwrap());
    assert!(m.close_thread(mogg, exam).await.unwrap());
}

#[tokio::test]
async fn the_ten_entries_become_three() {
    let (m, _d) = ten().await;
    let (facts, who) = (m.facts(30.0).await.unwrap(), m.who().await.unwrap());
    let found = choose(&facts, &who, by_rule(&facts, &who, &emb, 0.08), vec![]);
    for p in &found { println!("{} {:?} -> \"{}\" [{}, {}, about {:?}, also {:?}, from {} {}] {}", p.action, p.facts, p.text, p.kind, p.importance, p.about, p.also, p.heard_from, p.first_hand, p.why); }
    let get = |action: &str| found.iter().filter(|p| p.action == action).collect::<Vec<_>>();
    let merge = get("merge");
    assert_eq!(merge.len(), 1);
    let mut ids = merge[0].facts.clone();
    ids.sort();
    assert_eq!(ids, [2, 5, 6, 8, 10]);
    assert_eq!((merge[0].about.as_deref(), merge[0].heard_from.as_str(), merge[0].first_hand, merge[0].kind.as_str()), (Some("mogg"), "mogg", true, "work and home"));
    assert!(merge[0].text.starts_with("mogg says they are a big builder on") && !merge[0].text.contains("adjectives"), "{}", merge[0].text);
    let mut gone: Vec<i64> = get("drop").iter().flat_map(|p| p.facts.clone()).collect();
    gone.sort();
    assert_eq!(gone, [1, 3, 4]);
    let ewan = get("change").into_iter().find(|p| p.facts == [7]).unwrap();
    assert_eq!((ewan.about.as_deref(), ewan.also.as_deref(), ewan.kind.as_str(), ewan.heard_from.as_str()), (Some("Ewan"), Some("Ewan Montero"), "relationships", "finn"));
    let joke = get("change").into_iter().find(|p| p.facts == [9]).unwrap();
    assert_eq!((joke.about.as_deref(), joke.kind.as_str()), (Some("Nova"), "running joke"));

    assert_eq!(m.facts(30.0).await.unwrap().iter().map(|f| f.text.clone()).collect::<Vec<_>>(), facts.iter().map(|f| f.text.clone()).collect::<Vec<_>>(), "nothing changes by itself");
    let work: Vec<_> = found.into_iter().map(|p| { let v = emb(&p.text); (p, v) }).collect();
    m.apply_tidy(&work).await.unwrap();
    let after = m.facts(30.0).await.unwrap();
    assert_eq!(after.len(), 3);
    let mogg = after.iter().find(|f| f.text.starts_with("mogg")).unwrap();
    assert_eq!((mogg.strength, mogg.past.len()), (5, 5), "all five wordings stay as history");
    assert!(m.who().await.unwrap().iter().any(|w| w.name == "Ewan" && w.names[0].0 == "Ewan Montero"));
    assert!(m.apply_tidy(&work).await.is_err(), "old proposals do not fit any more");
    m.undo_last().await.unwrap();
    let back = m.facts(30.0).await.unwrap();
    assert_eq!(back.len(), 10);
    assert!(!m.who().await.unwrap().iter().any(|w| w.name == "Ewan"));
}

#[tokio::test]
async fn a_model_can_help_to_tidy_but_cannot_invent_or_touch_what_is_pinned() {
    let (m, _d) = ten().await;
    m.change_facts(&[9], &FactChange::Pin(true)).await.unwrap();
    let (facts, who) = (m.facts(30.0).await.unwrap(), m.who().await.unwrap());
    let p = |action: &str, ids: &[i64], text: &str| Proposal { action: action.into(), facts: ids.to_vec(), text: text.into(), about: Some("mogg".into()), ..Default::default() };
    let found = choose(&facts, &who, vec![], vec![
        p("merge", &[2, 5, 6, 8, 10], "mogg is a big builder who does stage and avatar work"), p("change", &[7], "Ewan robbed a bank in Texas last summer"),
        p("drop", &[9], ""), p("drop", &[99], ""), p("change", &[2], "mogg is a builder"),
    ]);
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].text.as_str(), found[0].heard_from.as_str()), ("mogg is a big builder who does stage and avatar work", "mogg"));
    // A model that names a fact twice must not get the one it keeps deleted.
    let twice = choose(&facts, &who, vec![], vec![p("merge", &[2, 5, 2, 6, 8, 10, 2], "mogg is a big builder who does stage and avatar work")]);
    assert_eq!(twice[0].facts, found[0].facts);
    let n = facts.len();
    m.apply_tidy(&twice.into_iter().map(|t| { let v = emb(&t.text); (t, v) }).collect::<Vec<_>>()).await.unwrap();
    let left = m.facts(30.0).await.unwrap();
    assert_eq!(left.len(), n - 4);
    assert!(left.iter().any(|f| f.text == "mogg is a big builder who does stage and avatar work"));
}

#[tokio::test]
async fn an_old_database_is_upgraded_and_again_and_still_opens_in_the_old_version() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.db");
    let path = path.to_str().unwrap();
    {
        let conn = turso::Builder::new_local(path).build().await.unwrap().connect().unwrap();
        for sql in ["CREATE TABLE facts (id INTEGER PRIMARY KEY, wall REAL NOT NULL, updated REAL NOT NULL, text TEXT NOT NULL, source_turn INTEGER, emb BLOB NOT NULL, importance INTEGER DEFAULT 5, pinned INTEGER DEFAULT 0, recalls INTEGER DEFAULT 0, last_recall REAL DEFAULT 0, heard_from TEXT DEFAULT '')",
            "CREATE TABLE self_state (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
            r#"INSERT INTO self_state VALUES ('callers', '{"owner":{"met":3},"mumble:Robin":{"met":2,"last_seen":5.0,"warmth":0.3,"notes":[]}}')"#] { conn.execute(sql, ()).await.unwrap(); }
        conn.execute("INSERT INTO facts (wall, updated, text, emb, heard_from, pinned) VALUES (1.0, 1.0, 'Robin plays the harp', vector32(?1), 'Robin', 1)", (vec_lit(&emb("Robin plays the harp")),)).await.unwrap();
    }
    for _ in 0..3 {
        let m = Memory::open(path).await.unwrap();
        let (facts, who) = (m.facts(30.0).await.unwrap(), m.who().await.unwrap());
        assert_eq!((facts.len(), who.len(), who[0].name.as_str(), &who[0].accounts), (1, 1, "Robin", &vec!["mumble:Robin".to_string()]));
        assert_eq!((facts[0].about, facts[0].pinned, facts[0].kind.as_str()), (Some(who[0].id), true, "other"));
        let e = emb("good evening");
        assert_eq!(m.recall(&moment(&e, "good evening", "Robin")).await.unwrap().len(), 1, "known without any tidying");
    }
    // What the version before this one runs on the same file.
    let conn = turso::Builder::new_local(path).build().await.unwrap().connect().unwrap();
    for column in ["importance INTEGER DEFAULT 5", "heard_from TEXT DEFAULT ''"] { let _ = conn.execute(&format!("ALTER TABLE facts ADD COLUMN {column}"), ()).await; }
    conn.execute("INSERT INTO facts (wall, updated, text, source_turn, emb) VALUES (2.0, 2.0, 'written by the old one', NULL, vector32(?1))", (vec_lit(&emb("x")),)).await.unwrap();
    conn.execute("UPDATE facts SET heard_from = 'Sam', importance = 6 WHERE id = 2", ()).await.unwrap();
    let mut rows = conn.query("SELECT COUNT(*) FROM facts", ()).await.unwrap();
    assert_eq!(as_i64(&rows.next().await.unwrap().unwrap().get_value(0).unwrap()), 2);
    drop(rows);
    drop(conn);
    let m = Memory::open(path).await.unwrap();
    assert_eq!((m.facts(30.0).await.unwrap()[0].strength, m.facts(30.0).await.unwrap()[0].about), (1, None));
}

#[tokio::test]
async fn three_tier_visibility_isolates_sensitive_neutral_and_public_memories() {
    let (m, _d) = mem().await;
    let e = emb("shared topic");
    let learn_vis = |text: &str, vis: &str| {
        let m = &m;
        let text = text.to_string();
        let vis = vis.to_string();
        async move {
            let ev = emb(&text);
            match m.learn(&NewFact { text: &text, visibility: &vis, session: "s1", ..Default::default() }, &ev, 0.01).await.unwrap() {
                Learned::New(id) | Learned::Stronger(id) | Learned::Changed(id) => id,
                Learned::Skipped(why) => panic!("skipped {text}: {why}"),
            }
        }
    };
    let s_id = learn_vis("Host private health detail", "sensitive").await;
    let n_id = learn_vis("Host loves cozy indie games", "neutral").await;
    let p_id = learn_vis("Nova streams arcade nights", "public").await;
    assert_ne!(s_id, n_id);
    assert_ne!(n_id, p_id);

    let ids = |hits: Vec<Hit>| {
        let mut v: Vec<i64> = hits.into_iter().map(|h| h.id).collect();
        v.sort();
        v
    };
    let direct = m.recall(&Moment { emb: &e, max_distance: 2.0, k: 10, half_life_days: 30.0, allowed_visibilities: &["sensitive", "neutral", "public"], ..Default::default() }).await.unwrap();
    assert_eq!(ids(direct), vec![s_id, n_id, p_id]);

    let group = m.recall(&Moment { emb: &e, max_distance: 2.0, k: 10, half_life_days: 30.0, allowed_visibilities: &["neutral", "public"], ..Default::default() }).await.unwrap();
    assert_eq!(ids(group), vec![n_id, p_id]);

    let stream_before = m.recall(&Moment { emb: &e, max_distance: 2.0, k: 10, half_life_days: 30.0, allowed_visibilities: &["public"], ..Default::default() }).await.unwrap();
    assert_eq!(ids(stream_before), vec![p_id]);

    m.change_facts(&[n_id], &FactChange::Visibility("public".into())).await.unwrap();
    let stream_after = m.recall(&Moment { emb: &e, max_distance: 2.0, k: 10, half_life_days: 30.0, allowed_visibilities: &["public"], ..Default::default() }).await.unwrap();
    assert_eq!(ids(stream_after), vec![n_id, p_id]);

    // Check story_for omits compacted older history and sensitive/neutral episodes when only public is allowed.
    let t_sens = m.add_turn_meta_vis("ep1", "user", "Host", "typed", "private note", None, None, false, "sensitive").await.unwrap();
    let t_pub = m.add_turn_meta_vis("ep2", "user", "Chat", "stream_chat", "public shoutout", None, None, false, "public").await.unwrap();
    let (_, turns1) = m.pending_turns(10).await.unwrap();
    m.close_turns(0, &turns1, Some(("private episode".into(), vec![], e.clone()))).await.unwrap();
    let (_, turns2) = m.pending_turns(10).await.unwrap();
    m.close_turns(t_sens, &turns2, Some(("public episode".into(), vec![], e.clone()))).await.unwrap();
    assert!(t_pub > t_sens);
    let pub_story = m.story_for(4000, &["public"]).await.unwrap();
    assert!(pub_story.older.is_empty());
    assert_eq!(pub_story.newest.len(), 1);
    assert_eq!(pub_story.newest[0].summary, "public episode");
}
