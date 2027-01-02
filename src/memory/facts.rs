//! Writing facts and bringing them to mind. A fact is about someone or something, says who told
//! it, and is kept once: a repeat makes it stronger, a change replaces it and keeps the old
//! wording as history. Facts come to mind by topic, by a name that is said, and by who is here.

use super::book::{first_importance, freshness, kind_of, score, FACT_CHARS};
use super::undo::Scope;
use super::who::{everyone, Who, OWNER};
use super::words::{content, compare, name_key, passing, plain_line, says_more, says_name, tokens, Names, Same};
use super::{as_f64, as_i64, as_text, e, now_wall, vec_lit, Hit, Memory};
use anyhow::{bail, Result};
use serde::Serialize;
use turso::{Connection, Value};

/// What a fact can be. "running joke", "promise", "opinion" and "shared history" are hers too.
pub const KINDS: [&str; 14] = ["about them", "likes", "dislikes", "work and home", "relationships", "pets", "plans", "shared history", "running joke", "promise", "opinion", "details", "health", "other"];
/// The source of what she said or decided herself. Nobody in a call can have this name.
pub const HERSELF: &str = "Nova herself";
const DAY_S: f64 = 86_400.0;
/// A joke counts as a running one when it comes up again after this long, or in another talk.
const JOKE_GAP_S: f64 = 1800.0;
/// Days that a joke waits to come back before it is dropped, and how many can wait at once.
const JOKE_DAYS: f64 = 60.0;
const MAX_WAITING: i64 = 60;
/// More memory than this never joins one reply.
const RECALL_CHARS: usize = 1400;
/// How many facts of one source join a reply at least: about a name that was said, about the
/// speaker, and about each other reason to think of someone who is only here.
const NAMED_FACTS: usize = 4;
const SPEAKER_FACTS: usize = 3;
const HERE_FACTS: usize = 2;
/// Days until an open thread closes by itself: how someone felt, and something without a date.
const FEELING_DAYS: f64 = 3.0;
const COMING_DAYS: f64 = 30.0;
/// Open threads per person. The oldest one makes room for a new one.
const MAX_THREADS: usize = 6;

pub(super) const TABLES: [&str; 4] = [
    "CREATE TABLE IF NOT EXISTS fact_history (id INTEGER PRIMARY KEY, fact INTEGER NOT NULL, fact_wall REAL NOT NULL, text TEXT NOT NULL,
       heard_from TEXT NOT NULL, wall REAL NOT NULL, until REAL NOT NULL, why TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS wrong_facts (id INTEGER PRIMARY KEY, text TEXT NOT NULL, about INTEGER, wall REAL NOT NULL, emb BLOB NOT NULL)",
    "CREATE TABLE IF NOT EXISTS open_threads (id INTEGER PRIMARY KEY, subject INTEGER NOT NULL, text TEXT NOT NULL, kind TEXT NOT NULL,
       wall REAL NOT NULL, due REAL NOT NULL, until REAL NOT NULL)",
    "CREATE TABLE IF NOT EXISTS waiting_jokes (id INTEGER PRIMARY KEY, text TEXT NOT NULL, about INTEGER, session TEXT NOT NULL, wall REAL NOT NULL, heard_from TEXT NOT NULL, emb BLOB NOT NULL)",
];
/// Columns added to `facts` after its first version.
pub(super) const COLUMNS: [&str; 5] = ["kind TEXT DEFAULT ''", "about INTEGER", "first_hand INTEGER DEFAULT 0", "strength INTEGER DEFAULT 1", "visibility TEXT DEFAULT 'neutral'"];

/// An earlier wording of a fact.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Past { pub text: String, pub heard_from: String, pub until: f64, pub why: String }

/// A name in a fact, written with a capital, that was just said. Her own name is in every greeting
/// and does not count. For facts about someone who has no entry yet.
fn named_word(text: &str, said: &[String]) -> Option<String> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() >= 3 && w.starts_with(char::is_uppercase) && !content(w, &[]).is_empty())
        .find(|w| !w.eq_ignore_ascii_case("nova") && said.iter().any(|s| *s == w.to_lowercase())).map(str::to_string)
}

/// Something the thinker wants to keep.
#[derive(Debug, Clone, Default)]
pub struct NewFact<'a> {
    pub text: &'a str,
    /// The entry it is about. `None`: look for a known name in the text.
    pub about: Option<i64>,
    /// One of [`KINDS`]. Anything else is replaced by a guess from the words.
    pub kind: &'a str,
    /// 1 to 9. 0 or less: start from the kind.
    pub importance: i64,
    /// Empty for her owner, [`HERSELF`] for herself, else the name.
    pub heard_from: &'a str,
    /// The person said it about themselves.
    pub first_hand: bool,
    /// The turn it was learned from.
    pub source_turn: Option<i64>,
    /// The old fact that this one repeats or changes, as far as the thinker can tell.
    pub updates: Option<i64>,
    /// The running talk.
    pub session: &'a str,
    /// Visibility tier (`"sensitive"`, `"neutral"`, or `"public"`). Empty defaults to `"neutral"`.
    pub visibility: &'a str,
}

/// What became of a fact that was offered. The number is the id of the stored fact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Learned {
    New(i64),
    /// She knew it; now it counts more.
    Stronger(i64),
    /// The old wording went into its history.
    Changed(i64),
    /// Not kept, and why.
    Skipped(&'static str),
}

/// A stored fact that a new one is compared with.
struct Old { id: i64, text: String, distance: f64, about: Option<i64>, pinned: bool, heard_from: String, first_hand: bool }

/// Newest from the person themselves wins, then her owner, then whoever said it last.
fn may_replace(old: &Old, heard_from: &str, first_hand: bool) -> bool {
    if old.pinned { return false; }
    if old.heard_from.is_empty() && !heard_from.is_empty() { return false; }
    if heard_from.is_empty() || first_hand { return true; }
    !old.heard_from.is_empty() && !old.first_hand
}

/// The names to leave out when two facts about the same one are compared.
fn names_of(all: &[Who], id: Option<i64>) -> Vec<String> { all.iter().find(|w| Some(w.id) == id).map(Who::keys).unwrap_or_default() }

fn opt(id: Option<i64>) -> Value { id.map(Value::from).unwrap_or(Value::Null) }
fn as_opt(v: &Value) -> Option<i64> { matches!(v, Value::Integer(_)).then(|| as_i64(v)) }

/// Everybody but herself, to find whom a text names.
pub(super) struct Index { names: Names, owner: Option<i64> }

impl Index {
    /// Builds the lookup. Nova is left out, because her name is in most of what is said to her.
    pub fn new(all: &[Who]) -> Self {
        Self {
            names: Names::new(all.iter().filter(|w| w.kind != "self").flat_map(|w| w.keys().into_iter().map(|k| (k, w.id)))),
            owner: all.iter().find(|w| w.is_owner()).map(|w| w.id),
        }
    }

    /// Whom a fact without a link is about: the first known name in it. "The user" is her owner
    /// in facts from before there were links.
    pub fn about(&self, text: &str, heard_from: &str) -> Option<i64> {
        // In "Ewan is in the crew; finn calls them B" the first part says whom it is about.
        let said = tokens(text.split(';').next().unwrap_or(text));
        self.names.said_in(&said).first().copied()
            .or_else(|| self.owner.filter(|_| heard_from.is_empty() && said.iter().take(2).any(|w| w == "user")))
    }
}

/// Copies the present wording to the history. Call it before the fact is changed.
pub(super) async fn remember_past(conn: &Connection, fact: i64, why: &str) -> Result<()> {
    conn.execute("INSERT INTO fact_history (fact, fact_wall, text, heard_from, wall, until, why)
        SELECT id, wall, text, COALESCE(heard_from, ''), updated, ?1, ?2 FROM facts WHERE id = ?3", (now_wall(), why, fact)).await.map_err(e)?;
    Ok(())
}

// ---------- coming to mind ----------

/// The moment facts are looked up for.
#[derive(Debug, Clone, Default)]
pub struct Moment<'a> {
    pub emb: &'a [f32],
    /// The last words, for names that are said.
    pub said: &'a str,
    /// Account and name of the one speaking.
    pub speaker: Option<(String, String)>,
    /// Names of the others who are here.
    pub present: &'a [String],
    /// Only the topic counts, not who is here.
    pub topic_only: bool,
    /// How many facts about the topic. Names and people who are here add up to 4 more.
    pub k: usize,
    /// Cosine distance above which a fact does not fit the topic.
    pub max_distance: f64,
    /// Days after which an unused fact counts half as fresh.
    pub half_life_days: f64,
    /// Whether being found counts as being used.
    pub counts: bool,
    /// Allowed visibility tiers (`sensitive`, `neutral`, `public`). Empty allows all tiers.
    pub allowed_visibilities: &'a [&'static str],
}

/// Something open with a person, to ask about another time.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Thread {
    pub id: i64,
    pub text: String,
    /// "feeling" or "coming up".
    pub kind: String,
    /// When they said it, and when it was due (0: not said).
    pub wall: f64,
    pub due: f64,
}

impl Memory {
    /// Adds the tables and columns of this part, and meets the callers she had notes on.
    pub(super) async fn open_facts(conn: &Connection) -> Result<()> {
        for sql in super::who::TABLES.iter().chain(&TABLES) { conn.execute(sql, ()).await.map_err(e)?; }
        for column in COLUMNS { let _ = conn.execute(&format!("ALTER TABLE facts ADD COLUMN {column}"), ()).await; }
        // An older version can forget a fact without its history, and give its id to a new one.
        conn.execute("DELETE FROM fact_history WHERE NOT EXISTS (SELECT 1 FROM facts WHERE facts.id = fact_history.fact AND facts.wall = fact_history.fact_wall)", ()).await.map_err(e)?;
        super::who::meet_callers(conn).await
    }

    /// The facts that fit this moment, best first, each with the reason. Returns at most `k + 4`
    /// facts and about 1,400 characters, whichever comes first.
    ///
    /// A fact can come from the topic, from a name that was said, or from who is here. Each of
    /// these has its own number of places, so that a well known person does not push out the topic.
    pub async fn recall(&self, m: &Moment<'_>) -> Result<Vec<Hit>> {
        let now = now_wall();
        let conn = self.conn.lock().await;
        let all = everyone(&conn).await?;
        let index = Index::new(&all);
        let named: Vec<i64> = if m.topic_only { vec![] } else { index.names.said_in(&tokens(m.said)) };
        // The account first. A name alone is enough to come to mind; it proves nothing.
        let speaking = m.speaker.as_ref().filter(|_| !m.topic_only).and_then(|(account, name)| {
            let key = name_key(name);
            all.iter().find(|w| w.has_account(account)).or_else(|| all.iter().find(|w| w.kind != "self" && w.keys().contains(&key))).map(|w| w.id)
        });
        let here: Vec<i64> = if m.topic_only { vec![] } else {
            m.present.iter().map(|p| name_key(p)).filter_map(|p| all.iter().find(|w| w.kind != "self" && w.keys().contains(&p))).map(|w| w.id).filter(|id| Some(*id) != speaking).collect()
        };
        let mut rows = conn.query(
            "SELECT id, text, vector_distance_cos(emb, vector32(?1)), COALESCE(importance, 5), COALESCE(pinned, 0), updated, COALESCE(last_recall, 0),
               COALESCE(heard_from, ''), about, COALESCE(first_hand, 0), COALESCE(strength, 1), COALESCE(visibility, 'neutral') FROM facts", (vec_lit(m.emb),),
        ).await.map_err(e)?;
        /// Where a fact comes from: the topic, a name, the speaker or someone who is here.
        #[derive(PartialEq, Clone, Copy)]
        enum By { Topic, Name, Speaker, Here, Word }
        let said_words = if m.topic_only { vec![] } else { tokens(m.said.lines().last().unwrap_or_default()) };
        let mut found: Vec<(By, f64, Option<i64>, Hit)> = vec![];
        while let Some(r) = rows.next().await.map_err(e)? {
            let v = |i| r.get_value(i).map_err(e);
            let vis = as_text(&v(11)?);
            if !m.allowed_visibilities.is_empty() && !m.allowed_visibilities.contains(&vis.as_str()) { continue; }
            let (text, distance, from) = (as_text(&v(1)?), as_f64(&v(2)?), as_text(&v(7)?));
            let about = as_opt(&v(8)?).or_else(|| index.about(&text, &from));
            let is = |ids: &[i64]| about.is_some_and(|a| ids.contains(&a));
            let by = if is(&named) { By::Name } else if about.is_some() && about == speaking { By::Speaker }
                else if distance <= m.max_distance { By::Topic } else if is(&here) { By::Here } else if named_word(&text, &said_words).is_some() { By::Word } else { continue };
            let who = about.and_then(|a| all.iter().find(|w| w.id == a));
            let (importance, pinned, updated, used) = (as_i64(&v(3)?), as_i64(&v(4)?) != 0, as_f64(&v(5)?), as_f64(&v(6)?));
            // A fact that is shown because of who is here must not stay on top just for being shown.
            let last = if by == By::Topic { updated.max(used) } else { updated };
            let fresh = if pinned { 1.0 } else { freshness(last, now, m.half_life_days) };
            let floor = match by { By::Name => 0.8, By::Speaker => 0.5, By::Here => 0.2, By::Word => 0.5, By::Topic => 0.0 };
            let near = distance.min(m.max_distance * (1.0 - floor));
            let points = score(near, m.max_distance, importance, fresh) + 0.02 * (as_i64(&v(10)?) - 1).clamp(0, 5) as f64;
            let name = who.map(|w| w.name.clone()).unwrap_or_default();
            let why = match by {
                By::Name => format!("{name} was mentioned"),
                By::Speaker => format!("{name} is speaking"),
                By::Here => format!("{name} is here"),
                By::Word => format!("it names {}", named_word(&text, &said_words).unwrap_or_default()),
                By::Topic => "fits what was said".into(),
            };
            found.push((by, points, about, Hit {
                id: as_i64(&v(0)?), text, distance, speaker: (!from.is_empty()).then_some(from), wall: None,
                about: who.map(|w| w.name.clone()), first_hand: as_i64(&v(9)?) != 0, why: Some(why),
            }));
        }
        drop(rows);
        found.sort_by(|a, b| b.1.total_cmp(&a.1));
        let (mut out, mut chars, mut taken): (Vec<(Option<i64>, Hit)>, usize, [usize; 5]) = (vec![], 0, [0; 5]);
        for (by, _, about, hit) in found {
            let room = match by { By::Topic => m.k, By::Name => NAMED_FACTS.max(m.k / 2), By::Speaker => SPEAKER_FACTS.max(m.k / 2), By::Here | By::Word => HERE_FACTS };
            let len = hit.text.chars().count();
            if taken[by as usize] >= room || out.len() >= m.k + 4 || (chars + len > RECALL_CHARS && !out.is_empty()) { continue; }
            if by == By::Here && out.iter().any(|(a, _)| *a == about) { continue; }
            let names = names_of(&all, about);
            if out.iter().any(|(a, h)| *a == about && compare(&h.text, &hit.text, &names, 1.0, 0.0) == Same::Repeat) { continue; }
            taken[by as usize] += 1;
            chars += len;
            out.push((about, hit));
        }
        if m.counts && !out.is_empty() {
            // One write for all of them: she is waiting to answer, and each write goes to the disk.
            let ids = out.iter().map(|(_, h)| h.id.to_string()).collect::<Vec<_>>().join(",");
            conn.execute(&format!("UPDATE facts SET recalls = COALESCE(recalls, 0) + 1, last_recall = ?1 WHERE id IN ({ids})"), (now,)).await.map_err(e)?;
        }
        Ok(out.into_iter().map(|(_, h)| h).collect())
    }

    /// Whom a text names first.
    pub async fn named_in(&self, text: &str, heard_from: &str) -> Result<Option<i64>> {
        Ok(Index::new(&everyone(&*self.conn.lock().await).await?).about(text, heard_from))
    }

    // ---------- learning ----------

    /// Keeps a fact once. `close`: the distance at which the embedding alone tells that two are the
    /// same. Facts of fewer than two words, facts the owner marked as wrong and first-time jokes
    /// are skipped. All of it happens in one transaction.
    pub async fn learn(&self, new: &NewFact<'_>, emb: &[f32], close: f64) -> Result<Learned> {
        let text = plain_line(new.text, FACT_CHARS);
        if text.split_whitespace().count() < 2 { return Ok(Learned::Skipped("too short")); }
        let conn = self.conn.lock().await;
        conn.execute("BEGIN", ()).await.map_err(e)?;
        let work = Self::learn_with(&conn, new, &text, emb, close).await;
        conn.execute(if work.is_ok() { "COMMIT" } else { "ROLLBACK" }, ()).await.map_err(e)?;
        work
    }

    /// The work of [`Self::learn`]: check the wrong facts, find the nearest old fact about the same
    /// one, then make it stronger, reword it, or add a new fact.
    async fn learn_with(conn: &Connection, new: &NewFact<'_>, text: &str, emb: &[f32], close: f64) -> Result<Learned> {
        let all = everyone(conn).await?;
        let index = Index::new(&all);
        let about = new.about.or_else(|| index.about(text, new.heard_from));
        let names = names_of(&all, about);
        let fits = |other: Option<i64>| other == about || other.is_none() || about.is_none();
        let kind = if KINDS.contains(&new.kind) { new.kind } else { kind_of(text) };

        let mut rows = conn.query("SELECT text, about, vector_distance_cos(emb, vector32(?1)) FROM wrong_facts", (vec_lit(emb),)).await.map_err(e)?;
        while let Some(r) = rows.next().await.map_err(e)? {
            let v = |i| r.get_value(i).map_err(e);
            if fits(as_opt(&v(1)?)) && compare(&as_text(&v(0)?), text, &names, as_f64(&v(2)?), close) == Same::Repeat { return Ok(Learned::Skipped("marked as wrong")); }
        }
        drop(rows);

        let mut rows = conn.query("SELECT id, text, vector_distance_cos(emb, vector32(?1)), about, COALESCE(pinned, 0), COALESCE(heard_from, ''), COALESCE(first_hand, 0) FROM facts", (vec_lit(emb),)).await.map_err(e)?;
        let mut best: Option<(Old, Same)> = None;
        while let Some(r) = rows.next().await.map_err(e)? {
            let v = |i| r.get_value(i).map_err(e);
            let mut old = Old { id: as_i64(&v(0)?), text: as_text(&v(1)?), distance: as_f64(&v(2)?), about: as_opt(&v(3)?), pinned: as_i64(&v(4)?) != 0, heard_from: as_text(&v(5)?), first_hand: as_i64(&v(6)?) != 0 };
            old.about = old.about.or_else(|| index.about(&old.text, &old.heard_from));
            if !fits(old.about) { continue; }
            let mut same = compare(&old.text, text, &names, old.distance, close);
            // The thinker saw both and says one replaces the other. It must at least be the same matter.
            let told = new.updates == Some(old.id) && old.about == about && old.distance <= 0.4;
            if told && same == Same::No { same = Same::Changed; }
            if same == Same::No { continue; }
            let nearer = best.as_ref().is_none_or(|(b, _)| new.updates != Some(b.id) && (told || old.distance < b.distance));
            if nearer { best = Some((old, same)); }
        }
        drop(rows);

        let first_hand = new.first_hand as i64;
        let vis = if new.visibility.trim().is_empty() { "neutral" } else { super::clean_visibility(new.visibility) };
        let importance = if new.importance > 0 { new.importance.clamp(1, 9) } else { first_importance(text) };
        if let Some((old, same)) = best {
            let allowed = may_replace(&old, new.heard_from, new.first_hand);
            let reword = same == Same::Changed || says_more(&old.text, text, &names);
            if reword && allowed {
                remember_past(conn, old.id, if same == Same::Changed { "changed" } else { "said in more detail" }).await?;
                conn.execute(
                    "UPDATE facts SET text = ?1, emb = vector32(?2), updated = ?3, heard_from = ?4, first_hand = ?5, kind = ?6, about = COALESCE(?7, about),
                       importance = MAX(?8, CASE WHEN ?9 THEN 1 ELSE COALESCE(importance, 5) END), strength = COALESCE(strength, 1) + 1, source_turn = ?10,
                       visibility = CASE WHEN ?12 = 'sensitive' OR COALESCE(visibility, 'neutral') = 'sensitive' THEN 'sensitive'
                                         WHEN ?12 = 'neutral' OR COALESCE(visibility, 'neutral') = 'neutral' THEN 'neutral'
                                         ELSE 'public' END WHERE id = ?11",
                    (text, vec_lit(emb), now_wall(), new.heard_from, first_hand, kind, opt(about), importance, (same == Same::Changed) as i64, opt(new.source_turn), old.id, vis),
                ).await.map_err(e)?;
                return Ok(Learned::Changed(old.id));
            }
            if same == Same::Changed { return Ok(Learned::Skipped("someone closer to it said otherwise")); }
            if !allowed { return Ok(Learned::Skipped("known already")); }
            // The person confirming it themselves makes hearsay first hand.
            conn.execute(
                "UPDATE facts SET updated = ?1, strength = COALESCE(strength, 1) + 1, importance = MAX(COALESCE(importance, 5), ?2), about = COALESCE(about, ?3),
                   heard_from = CASE WHEN ?4 THEN ?5 ELSE heard_from END, first_hand = MAX(COALESCE(first_hand, 0), ?4),
                   visibility = CASE WHEN ?7 = 'sensitive' OR COALESCE(visibility, 'neutral') = 'sensitive' THEN 'sensitive'
                                     WHEN ?7 = 'neutral' OR COALESCE(visibility, 'neutral') = 'neutral' THEN 'neutral'
                                     ELSE 'public' END WHERE id = ?6",
                (now_wall(), importance, opt(about), first_hand, new.heard_from, old.id, vis),
            ).await.map_err(e)?;
            return Ok(Learned::Stronger(old.id));
        }

        if kind == "running joke" && !Self::joke_is_back(conn, new, text, about, &names, emb, close).await? { return Ok(Learned::Skipped("a joke counts when it comes back")); }
        conn.execute(
            "INSERT INTO facts (wall, updated, text, source_turn, emb, heard_from, importance, kind, about, first_hand, visibility) VALUES (?1, ?1, ?2, ?3, vector32(?4), ?5, ?6, ?7, ?8, ?9, ?10)",
            (now_wall(), text, opt(new.source_turn), vec_lit(emb), new.heard_from, importance, kind, opt(about), first_hand, vis),
        ).await.map_err(e)?;
        Ok(Learned::New(conn.last_insert_rowid()))
    }

    /// Notes a joke the first time. True when it was heard before, in another talk or a while ago.
    async fn joke_is_back(conn: &Connection, new: &NewFact<'_>, text: &str, about: Option<i64>, names: &[String], emb: &[f32], close: f64) -> Result<bool> {
        let now = now_wall();
        conn.execute("DELETE FROM waiting_jokes WHERE wall < ?1 OR id <= (SELECT COALESCE(MAX(id), 0) FROM waiting_jokes) - ?2", (now - JOKE_DAYS * DAY_S, MAX_WAITING)).await.map_err(e)?;
        let mut rows = conn.query("SELECT id, text, session, wall, vector_distance_cos(emb, vector32(?1)) FROM waiting_jokes", (vec_lit(emb),)).await.map_err(e)?;
        let mut known = None;
        while let Some(r) = rows.next().await.map_err(e)? {
            let v = |i| r.get_value(i).map_err(e);
            if compare(&as_text(&v(1)?), text, names, as_f64(&v(4)?), close) != Same::No {
                known = Some((as_i64(&v(0)?), as_text(&v(2)?) != new.session || now - as_f64(&v(3)?) > JOKE_GAP_S));
                break;
            }
        }
        drop(rows);
        match known {
            Some((id, true)) => { conn.execute("DELETE FROM waiting_jokes WHERE id = ?1", (id,)).await.map_err(e)?; Ok(true) }
            Some(_) => Ok(false),
            None => {
                conn.execute("INSERT INTO waiting_jokes (text, about, session, wall, heard_from, emb) VALUES (?1, ?2, ?3, ?4, ?5, vector32(?6))",
                    (text, opt(about), new.session, now, new.heard_from, vec_lit(emb))).await.map_err(e)?;
                Ok(false)
            }
        }
    }

    // ---------- open threads ----------

    /// Something worth asking about later: how someone was doing (gone after 3 days), or what
    /// they said was coming up (gone two weeks after it was due, or after 30 days).
    pub async fn add_thread(&self, who: i64, text: &str, kind: &str, in_days: f64) -> Result<Option<i64>> {
        let text = plain_line(text, 160);
        if text.split_whitespace().count() < 2 || passing(&text) { return Ok(None); }
        let feeling = kind == "feeling";
        let now = now_wall();
        let due = if !feeling && in_days.is_finite() && in_days > 0.0 { now + in_days.min(365.0) * DAY_S } else { 0.0 };
        let until = if feeling { now + FEELING_DAYS * DAY_S } else if due > 0.0 { due + 14.0 * DAY_S } else { now + COMING_DAYS * DAY_S };
        let conn = self.conn.lock().await;
        let all = everyone(&conn).await?;
        if !all.iter().any(|w| w.id == who) { return Ok(None); }
        conn.execute("DELETE FROM open_threads WHERE until < ?1", (now,)).await.map_err(e)?;
        let (names, kind) = (names_of(&all, Some(who)), if feeling { "feeling" } else { "coming up" });
        for old in Self::threads_with(&conn, who).await? {
            // The newest word on how they are is the one that counts.
            if (feeling && old.kind == "feeling") || compare(&old.text, &text, &names, 1.0, 0.0) != Same::No {
                conn.execute("DELETE FROM open_threads WHERE id = ?1", (old.id,)).await.map_err(e)?;
            }
        }
        let left = Self::threads_with(&conn, who).await?;
        if left.len() >= MAX_THREADS && let Some(oldest) = left.iter().min_by(|a, b| a.wall.total_cmp(&b.wall)) {
            conn.execute("DELETE FROM open_threads WHERE id = ?1", (oldest.id,)).await.map_err(e)?;
        }
        conn.execute("INSERT INTO open_threads (subject, text, kind, wall, due, until) VALUES (?1, ?2, ?3, ?4, ?5, ?6)", (who, text, kind, now, due, until)).await.map_err(e)?;
        Ok(Some(conn.last_insert_rowid()))
    }

    /// The threads with one person that have not run out, newest first.
    async fn threads_with(conn: &Connection, who: i64) -> Result<Vec<Thread>> {
        let mut rows = conn.query("SELECT id, text, kind, wall, due FROM open_threads WHERE subject = ?1 AND until >= ?2 ORDER BY wall DESC", (who, now_wall())).await.map_err(e)?;
        let mut out = vec![];
        while let Some(r) = rows.next().await.map_err(e)? {
            let v = |i| r.get_value(i).map_err(e);
            out.push(Thread { id: as_i64(&v(0)?), text: as_text(&v(1)?), kind: as_text(&v(2)?), wall: as_f64(&v(3)?), due: as_f64(&v(4)?) });
        }
        Ok(out)
    }

    /// What is still open with someone, newest first.
    pub async fn threads(&self, who: i64) -> Result<Vec<Thread>> { Self::threads_with(&*self.conn.lock().await, who).await }

    /// Everything that is open, by entry.
    pub async fn all_threads(&self) -> Result<Vec<(i64, Thread)>> {
        let conn = self.conn.lock().await;
        let mut out = vec![];
        for w in everyone(&conn).await?.iter().filter(|w| w.kind == "person") { out.extend(Self::threads_with(&conn, w.id).await?.into_iter().map(|t| (w.id, t))); }
        Ok(out)
    }

    /// It was asked about, or it is over.
    pub async fn close_thread(&self, who: i64, id: i64) -> Result<bool> {
        Ok(self.conn.lock().await.execute("DELETE FROM open_threads WHERE id = ?1 AND subject = ?2", (id, who)).await.map_err(e)? > 0)
    }

    #[cfg(test)]
    pub(crate) async fn move_threads(&self, secs: f64) {
        self.conn.lock().await.execute("UPDATE open_threads SET wall = wall + ?1, due = CASE WHEN due > 0 THEN due + ?1 ELSE 0 END, until = until + ?1", (secs,)).await.unwrap();
    }

    /// For each account and name: how many facts there are about them, and what is open. An unknown
    /// person gets 0 and an empty list. The order is that of `people`.
    pub async fn familiar(&self, people: &[(String, String)]) -> Result<Vec<(usize, Vec<Thread>)>> {
        let conn = self.conn.lock().await;
        let all = everyone(&conn).await?;
        let index = Index::new(&all);
        let mut rows = conn.query("SELECT text, about, COALESCE(heard_from, '') FROM facts", ()).await.map_err(e)?;
        let mut about = vec![];
        while let Some(r) = rows.next().await.map_err(e)? {
            let v = |i| r.get_value(i).map_err(e);
            let (text, from) = (as_text(&v(0)?), as_text(&v(2)?));
            about.push(as_opt(&v(1)?).or_else(|| index.about(&text, &from)));
        }
        drop(rows);
        let mut out = vec![];
        for (account, name) in people {
            let key = name_key(name);
            // What is open is personal, so there a name alone does not make someone her owner.
            let who = all.iter().find(|w| w.has_account(account)).or_else(|| all.iter().find(|w| !w.is_owner() && w.keys().contains(&key)));
            out.push(match who {
                Some(w) => (about.iter().filter(|a| **a == Some(w.id)).count(), Self::threads_with(&conn, w.id).await?),
                None => (0, vec![]),
            });
        }
        Ok(out)
    }

    // ---------- changes by the owner ----------

    /// Adds (`id` None) or changes a fact by hand, and can be undone. What the owner words anew is
    /// the owner's word. `kind` and `about` stay as they are when they are None.
    #[allow(clippy::too_many_arguments)]
    pub async fn save_fact(&self, id: Option<i64>, text: &str, emb: &[f32], importance: i64, pinned: bool, kind: Option<&str>, about: Option<Option<i64>>) -> Result<i64> {
        let text = plain_line(text, FACT_CHARS);
        if text.is_empty() { bail!("the fact is empty"); }
        if kind.is_some_and(|k| !KINDS.contains(&k)) { bail!("that kind does not exist"); }
        let conn = self.conn.lock().await;
        let mut tx = Self::begin(&conn, Scope::facts(&id.into_iter().collect::<Vec<_>>())).await?;
        let work = async {
            if let Some(Some(who)) = about { must_know(&conn, who).await?; }
            let id = match id {
                Some(id) => {
                    let mut rows = conn.query("SELECT text FROM facts WHERE id = ?1", (id,)).await.map_err(e)?;
                    let Some(old) = rows.next().await.map_err(e)? else { bail!("that fact is gone") };
                    let old = as_text(&old.get_value(0).map_err(e)?);
                    drop(rows);
                    if old != text {
                        remember_past(&conn, id, "changed by you").await?;
                        conn.execute("UPDATE facts SET text = ?1, emb = vector32(?2), heard_from = '', first_hand = 0 WHERE id = ?3", (text.as_str(), vec_lit(emb), id)).await.map_err(e)?;
                    }
                    id
                }
                None => {
                    conn.execute("INSERT INTO facts (wall, updated, text, emb, kind) VALUES (?1, ?1, ?2, vector32(?3), ?4)", (now_wall(), text.as_str(), vec_lit(emb), kind_of(&text))).await.map_err(e)?;
                    conn.last_insert_rowid()
                }
            };
            tx.scope.facts.insert(id);
            conn.execute("UPDATE facts SET updated = ?1, importance = ?2, pinned = ?3, kind = COALESCE(?4, kind) WHERE id = ?5",
                (now_wall(), importance.clamp(1, 10), pinned as i64, kind.map(Value::from).unwrap_or(Value::Null), id)).await.map_err(e)?;
            if let Some(about) = about { conn.execute("UPDATE facts SET about = ?1 WHERE id = ?2", (opt(about), id)).await.map_err(e)?; }
            Ok(id)
        }.await;
        self.end(&conn, tx, if id.is_some() { "Changed a fact".into() } else { "Added a fact".into() }, work).await
    }

    /// Puts back a fact from an export, unless she knows it. What she knows is not touched.
    #[allow(clippy::too_many_arguments)]
    pub async fn restore_fact(&self, text: &str, emb: &[f32], heard_from: &str, first_hand: bool, importance: i64, pinned: bool, kind: &str, about: Option<i64>) -> Result<bool> {
        let text = plain_line(text, FACT_CHARS);
        if text.is_empty() { return Ok(false); }
        let conn = self.conn.lock().await;
        let mut rows = conn.query("SELECT text, about FROM facts", ()).await.map_err(e)?;
        while let Some(r) = rows.next().await.map_err(e)? {
            let v = |i| r.get_value(i).map_err(e);
            let other = as_opt(&v(1)?);
            // Only the same words: a backup must come back whole, and tidying up is up to the owner.
            if (other == about || other.is_none() || about.is_none()) && tokens(&as_text(&v(0)?)) == tokens(&text) { return Ok(false); }
        }
        drop(rows);
        let kind = if KINDS.contains(&kind) { kind } else { kind_of(&text) };
        conn.execute(
            "INSERT INTO facts (wall, updated, text, emb, heard_from, importance, pinned, kind, about, first_hand) VALUES (?1, ?1, ?2, vector32(?3), ?4, ?5, ?6, ?7, ?8, ?9)",
            (now_wall(), text.as_str(), vec_lit(emb), heard_from, importance.clamp(1, 10), pinned as i64, kind, opt(about), first_hand as i64),
        ).await.map_err(e)?;
        Ok(true)
    }

    /// The same small change on several facts at once. Returns how many there were.
    pub async fn change_facts(&self, ids: &[i64], change: &FactChange) -> Result<u64> {
        if ids.is_empty() { bail!("choose at least one fact"); }
        let conn = self.conn.lock().await;
        let mut tx = Self::begin(&conn, Scope::facts(ids)).await?;
        let list = ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
        let work = async {
            let n = match change {
                FactChange::Forget => Self::drop_facts(&conn, &list).await?,
                FactChange::Wrong => {
                    let mut rows = conn.query("SELECT COALESCE(MAX(id), 0) FROM wrong_facts", ()).await.map_err(e)?;
                    let last = match rows.next().await.map_err(e)? { Some(r) => as_i64(&r.get_value(0).map_err(e)?), None => 0 };
                    drop(rows);
                    let n = conn.execute(&format!("INSERT INTO wrong_facts (text, about, wall, emb) SELECT text, about, ?1, emb FROM facts WHERE id IN ({list})"), (now_wall(),)).await.map_err(e)?;
                    tx.scope.wrong.extend(last + 1..=last + n as i64);
                    Self::drop_facts(&conn, &list).await?
                }
                FactChange::Pin(on) => conn.execute(&format!("UPDATE facts SET pinned = ?1 WHERE id IN ({list})"), (*on as i64,)).await.map_err(e)?,
                FactChange::Importance(n) => conn.execute(&format!("UPDATE facts SET importance = ?1 WHERE id IN ({list})"), ((*n).clamp(1, 10),)).await.map_err(e)?,
                FactChange::Kind(k) => {
                    if !KINDS.contains(&k.as_str()) { bail!("that kind does not exist"); }
                    conn.execute(&format!("UPDATE facts SET kind = ?1 WHERE id IN ({list})"), (k.as_str(),)).await.map_err(e)?
                }
                FactChange::About(who) => {
                    if let Some(who) = who { must_know(&conn, *who).await?; }
                    conn.execute(&format!("UPDATE facts SET about = ?1 WHERE id IN ({list})"), (opt(*who),)).await.map_err(e)?
                }
                FactChange::Visibility(v) => {
                    let vis = super::clean_visibility(v);
                    conn.execute(&format!("UPDATE facts SET visibility = ?1 WHERE id IN ({list})"), (vis,)).await.map_err(e)?
                }
            };
            if n == 0 { bail!("{}", if ids.len() == 1 { "that fact is gone" } else { "those facts are gone" }); }
            Ok(n)
        }.await;
        let what = if ids.len() == 1 { "a fact".to_string() } else { format!("{} facts", ids.len()) };
        let label = match change {
            FactChange::Forget => format!("Forgot {what}"), FactChange::Wrong => format!("Marked {what} as wrong"),
            FactChange::Pin(true) => format!("Pinned {what}"), FactChange::Pin(false) => format!("Unpinned {what}"),
            FactChange::Importance(_) => format!("Changed the importance of {what}"), FactChange::Kind(_) => format!("Changed the kind of {what}"),
            FactChange::About(_) => format!("Moved {what}"),
            FactChange::Visibility(v) => format!("Set visibility of {what} to {}", super::clean_visibility(v)),
        };
        self.end(&conn, tx, label, work).await
    }

    /// Deletes facts with their history. `list` is ids joined by commas and goes into the SQL as it
    /// is, so it may only be built from numbers.
    pub(super) async fn drop_facts(conn: &Connection, list: &str) -> Result<u64> {
        conn.execute(&format!("DELETE FROM fact_history WHERE fact IN ({list})"), ()).await.map_err(e)?;
        conn.execute(&format!("DELETE FROM facts WHERE id IN ({list})"), ()).await.map_err(e)
    }

    /// Things the owner marked as wrong, so that they are not learned again: id, text and when.
    pub async fn wrong(&self) -> Result<Vec<(i64, String, f64)>> {
        let conn = self.conn.lock().await;
        let mut rows = conn.query("SELECT id, text, wall FROM wrong_facts ORDER BY id DESC", ()).await.map_err(e)?;
        let mut out = vec![];
        while let Some(r) = rows.next().await.map_err(e)? { out.push((as_i64(&r.get_value(0).map_err(e)?), as_text(&r.get_value(1).map_err(e)?), as_f64(&r.get_value(2).map_err(e)?))); }
        Ok(out)
    }

    /// Lets her learn it again.
    pub async fn allow_again(&self, id: i64) -> Result<()> {
        let conn = self.conn.lock().await;
        let tx = Self::begin(&conn, Scope { wrong: [id].into(), ..Scope::default() }).await?;
        let work = conn.execute("DELETE FROM wrong_facts WHERE id = ?1", (id,)).await.map_err(e).and_then(|n| if n == 0 { bail!("that was already gone") } else { Ok(()) });
        self.end(&conn, tx, "Let Nova learn something again".into(), work).await
    }

    /// Earlier wordings by fact, the newest first.
    pub(super) async fn pasts(conn: &Connection) -> Result<std::collections::HashMap<i64, Vec<Past>>> {
        let mut rows = conn.query("SELECT h.fact, h.text, h.heard_from, h.until, h.why FROM fact_history h JOIN facts f ON f.id = h.fact AND f.wall = h.fact_wall ORDER BY h.id DESC", ()).await.map_err(e)?;
        let mut out: std::collections::HashMap<i64, Vec<Past>> = Default::default();
        while let Some(r) = rows.next().await.map_err(e)? {
            let v = |i| r.get_value(i).map_err(e);
            out.entry(as_i64(&v(0)?)).or_default().push(Past { text: as_text(&v(1)?), heard_from: as_text(&v(2)?), until: as_f64(&v(3)?), why: as_text(&v(4)?) });
        }
        Ok(out)
    }

    // ---------- people and things, by the owner ----------

    /// Adds an entry (`id` None) or changes its name, kind and other names.
    pub async fn save_who(&self, id: Option<i64>, name: &str, kind: &str, names: &[String]) -> Result<i64> {
        let list: Vec<String> = std::iter::once(name.to_string()).chain(names.iter().cloned()).collect();
        let names = super::who::clean_names(&list)?;
        let Some((key, name)) = names.first().cloned() else { bail!("the name is empty") };
        if name_key(name.as_str()) != name_key(&list[0]) { bail!("the name is empty"); }
        let conn = self.conn.lock().await;
        let all = everyone(&conn).await?;
        let old = match id { Some(id) => Some(all.iter().find(|w| w.id == id).ok_or_else(|| anyhow::anyhow!("that entry is gone"))?), None => None };
        let is_self = old.is_some_and(|w| w.kind == "self");
        if !is_self && (!super::who::WHO_KINDS.contains(&kind) || kind == "self") { bail!("choose person, thing, place or group"); }
        for (key, name) in &names {
            if let Some(w) = all.iter().find(|w| Some(w.id) != id && w.keys().contains(key)) { bail!("\"{name}\" already belongs to {}. Merge the two entries if they are the same", w.name); }
            if key == "nova" && !is_self { bail!("Nova is herself"); }
        }
        let mut tx = Self::begin(&conn, Scope { who: id.into_iter().collect(), ..Scope::default() }).await?;
        let work = async {
            let id = match old {
                Some(w) => {
                    conn.execute("UPDATE subjects SET name = ?1, kind = ?2, updated = ?3 WHERE id = ?4", (name.as_str(), if is_self { "self" } else { kind }, now_wall(), w.id)).await.map_err(e)?;
                    conn.execute("DELETE FROM subject_names WHERE subject = ?1 AND how != 'account'", (w.id,)).await.map_err(e)?;
                    super::who::add_name(&conn, w.id, &key, &name, "name").await?;
                    w.id
                }
                None => super::who::create(&conn, kind, &name).await?,
            };
            tx.scope.who.insert(id);
            for (key, name) in &names[1..] {
                let how = old.and_then(|w| w.names.iter().find(|n| name_key(&n.0) == *key)).map_or("nickname", |n| n.1.as_str());
                super::who::add_name(&conn, id, key, name, how).await?;
            }
            Ok(id)
        }.await;
        self.end(&conn, tx, if id.is_some() { format!("Changed {name}") } else { format!("Added {name}") }, work).await
    }

    /// `from` turns out to be `into`: facts, names, accounts and open threads move over.
    pub async fn merge_who(&self, into: i64, from: i64) -> Result<()> {
        if into == from { bail!("choose two different entries"); }
        let conn = self.conn.lock().await;
        let all = everyone(&conn).await?;
        let get = |id| all.iter().find(|w| w.id == id).ok_or_else(|| anyhow::anyhow!("that entry is gone"));
        let (a, b) = (get(into)?, get(from)?);
        if a.kind == "self" || b.kind == "self" { bail!("Nova cannot be merged with someone else"); }
        if b.is_owner() { bail!("merge {} into your own entry instead, not the other way round", a.name); }
        // Facts without a link that name one of them get one now, or the split could not take them apart.
        let facts = Self::facts_about(&conn, &all, &[into, from]).await?;
        let tx = Self::begin(&conn, Scope { facts: facts.iter().map(|f| f.0).collect(), who: [into, from].into(), wrong: Self::wrong_about(&conn, from).await? }).await?;
        let work = async {
            for (id, _) in &facts { conn.execute("UPDATE facts SET about = ?1 WHERE id = ?2", (into, *id)).await.map_err(e)?; }
            conn.execute("UPDATE wrong_facts SET about = ?1 WHERE about = ?2", (into, from)).await.map_err(e)?;
            conn.execute("UPDATE open_threads SET subject = ?1 WHERE subject = ?2", (into, from)).await.map_err(e)?;
            conn.execute("UPDATE waiting_jokes SET about = ?1 WHERE about = ?2", (into, from)).await.map_err(e)?;
            conn.execute("UPDATE subject_names SET subject = ?1, how = CASE WHEN how = 'name' THEN 'nickname' ELSE how END WHERE subject = ?2", (into, from)).await.map_err(e)?;
            conn.execute("DELETE FROM subjects WHERE id = ?1", (from,)).await.map_err(e)?;
            Ok(())
        }.await;
        self.end(&conn, tx, format!("Merged {} into {}", b.name, a.name), work).await
    }

    /// Takes a wrong merge apart: some names, accounts and facts of `id` go to a new entry.
    pub async fn split_who(&self, id: i64, name: &str, names: &[String], accounts: &[String], facts: &[i64]) -> Result<i64> {
        let conn = self.conn.lock().await;
        let all = everyone(&conn).await?;
        let Some(old) = all.iter().find(|w| w.id == id && w.kind != "self") else { bail!("that entry is gone") };
        let list: Vec<String> = std::iter::once(name.to_string()).chain(names.iter().cloned()).collect();
        let moved = super::who::clean_names(&list)?;
        let Some((key, name)) = moved.first().cloned() else { bail!("give the new entry a name") };
        if accounts.iter().any(|a| a == OWNER || !old.has_account(a)) { bail!("that call name does not belong to {}", old.name); }
        for (key, name) in &moved {
            if *key == name_key(&old.name) { bail!("{} keeps the name \"{name}\"", old.name); }
            if let Some(w) = all.iter().find(|w| w.id != id && w.keys().contains(key)) { bail!("\"{name}\" already belongs to {}", w.name); }
        }
        let mut tx = Self::begin(&conn, Scope { facts: facts.iter().copied().collect(), who: [id].into(), ..Scope::default() }).await?;
        let work = async {
            for (key, _) in &moved { conn.execute("DELETE FROM subject_names WHERE key = ?1", (key.as_str(),)).await.map_err(e)?; }
            let new = super::who::create(&conn, &old.kind, &name).await?;
            tx.scope.who.insert(new);
            for (k, n) in moved.iter().filter(|(k, _)| *k != key) { super::who::add_name(&conn, new, k, n, "nickname").await?; }
            for a in accounts { conn.execute("UPDATE subject_names SET subject = ?1 WHERE key = ?2", (new, a.as_str())).await.map_err(e)?; }
            for f in facts { conn.execute("UPDATE facts SET about = ?1 WHERE id = ?2", (new, *f)).await.map_err(e)?; }
            Ok(new)
        }.await;
        self.end(&conn, tx, format!("Split {name} from {}", old.name), work).await
    }

    /// Forgets someone: the entry, every name, every fact about them with its history, and what
    /// was open. Returns their accounts, so that the caller notes can go too, and the number of facts.
    pub async fn forget_who(&self, id: i64) -> Result<(Vec<String>, usize)> {
        let conn = self.conn.lock().await;
        let all = everyone(&conn).await?;
        let Some(who) = all.iter().find(|w| w.id == id) else { bail!("that entry is gone") };
        let facts = Self::facts_about(&conn, &all, &[id]).await?;
        let wrong = Self::wrong_about(&conn, id).await?;
        let list = facts.iter().map(|f| f.0.to_string()).collect::<Vec<_>>().join(",");
        let tx = Self::begin(&conn, Scope { facts: facts.iter().map(|f| f.0).collect(), wrong, who: [id].into() }).await?;
        let work = async {
            if !facts.is_empty() { Self::drop_facts(&conn, &list).await?; }
            for sql in ["DELETE FROM wrong_facts WHERE about = ?1", "DELETE FROM waiting_jokes WHERE about = ?1", "DELETE FROM open_threads WHERE subject = ?1", "DELETE FROM subject_names WHERE subject = ?1", "DELETE FROM subjects WHERE id = ?1"] {
                conn.execute(sql, (id,)).await.map_err(e)?;
            }
            Ok((who.accounts.clone(), facts.len()))
        }.await;
        self.end(&conn, tx, format!("Forgot everything about {}", who.name), work).await
    }

    /// Facts about these entries, also those from before there were links. Id and text.
    pub(super) async fn facts_about(conn: &Connection, all: &[Who], ids: &[i64]) -> Result<Vec<(i64, String)>> {
        let index = Index::new(all);
        let mut rows = conn.query("SELECT id, text, about, COALESCE(heard_from, '') FROM facts", ()).await.map_err(e)?;
        let mut out = vec![];
        while let Some(r) = rows.next().await.map_err(e)? {
            let v = |i| r.get_value(i).map_err(e);
            let (text, from) = (as_text(&v(1)?), as_text(&v(3)?));
            if as_opt(&v(2)?).or_else(|| index.about(&text, &from)).is_some_and(|a| ids.contains(&a)) { out.push((as_i64(&v(0)?), text)); }
        }
        Ok(out)
    }

    /// Ids of the wrong facts that are linked to `who`.
    async fn wrong_about(conn: &Connection, who: i64) -> Result<std::collections::BTreeSet<i64>> {
        let mut out = std::collections::BTreeSet::new();
        let mut rows = conn.query("SELECT id FROM wrong_facts WHERE about = ?1", (who,)).await.map_err(e)?;
        while let Some(r) = rows.next().await.map_err(e)? { out.insert(as_i64(&r.get_value(0).map_err(e)?)); }
        Ok(out)
    }

    /// Writes accepted tidy proposals, all of them or none, as one change that can be undone.
    pub async fn apply_tidy(&self, work: &[(super::tidy::Proposal, Vec<f32>)]) -> Result<usize> {
        let conn = self.conn.lock().await;
        let all = everyone(&conn).await?;
        let mut scope = Scope::default();
        for (p, _) in work {
            scope.facts.extend(&p.facts);
            // An entry that gets a new name.
            if let Some((w, _)) = find_about(&all, p) { scope.who.insert(w); }
        }
        let mut tx = Self::begin(&conn, scope).await?;
        let done = async {
            for (p, emb) in work {
                for (id, was) in p.facts.iter().zip(&p.before) {
                    let mut rows = conn.query("SELECT text FROM facts WHERE id = ?1", (*id,)).await.map_err(e)?;
                    let now = match rows.next().await.map_err(e)? { Some(r) => as_text(&r.get_value(0).map_err(e)?), None => String::new() };
                    if now != *was { bail!("a fact has changed since the proposals were made. Look for proposals again"); }
                }
                let Some((&keep, rest)) = p.facts.split_first() else { continue };
                if p.action == "drop" { Self::drop_facts(&conn, &p.facts.iter().map(i64::to_string).collect::<Vec<_>>().join(",")).await?; continue; }
                let about = match &p.about {
                    Some(name) => {
                        let now = everyone(&conn).await?;
                        let found = find_about(&now, p).map(|f| f.0);
                        let id = match (found, super::who::usable_name(name)) {
                            (Some(id), _) => Some(id),
                            (None, Some(name)) => Some(super::who::create(&conn, if name_key(&name) == "nova" { "self" } else { &p.about_kind }, &name).await?),
                            _ => None,
                        };
                        if let Some(id) = id {
                            tx.scope.who.insert(id);
                            if let Some(aka) = p.also.as_deref().and_then(super::who::usable_name) {
                                let key = name_key(&aka);
                                if !everyone(&conn).await?.iter().any(|w| w.keys().contains(&key)) { super::who::add_name(&conn, id, &key, &aka, "nickname").await?; }
                            }
                        }
                        id
                    }
                    None => None,
                };
                if p.text != p.before[0] { remember_past(&conn, keep, if rest.is_empty() { "reworded" } else { "merged" }).await?; }
                for other in rest {
                    // The wordings that go stay as history of the one that is kept.
                    conn.execute("INSERT INTO fact_history (fact, fact_wall, text, heard_from, wall, until, why)
                        SELECT ?1, (SELECT wall FROM facts WHERE id = ?1), text, COALESCE(heard_from, ''), updated, ?2, 'merged' FROM facts WHERE id = ?3", (keep, now_wall(), *other)).await.map_err(e)?;
                    conn.execute("UPDATE facts SET strength = COALESCE(strength, 1) + 1, pinned = MAX(COALESCE(pinned, 0), (SELECT COALESCE(pinned, 0) FROM facts WHERE id = ?1)),
                        recalls = COALESCE(recalls, 0) + (SELECT COALESCE(recalls, 0) FROM facts WHERE id = ?1) WHERE id = ?2", (*other, keep)).await.map_err(e)?;
                    conn.execute("DELETE FROM fact_history WHERE fact = ?1", (*other,)).await.map_err(e)?;
                    conn.execute("DELETE FROM facts WHERE id = ?1", (*other,)).await.map_err(e)?;
                }
                conn.execute("UPDATE facts SET text = ?1, emb = vector32(?2), kind = ?3, importance = ?4, about = COALESCE(?5, about), heard_from = ?6, first_hand = ?7 WHERE id = ?8",
                    (p.text.as_str(), vec_lit(emb), p.kind.as_str(), p.importance.clamp(1, 10), opt(about), p.heard_from.as_str(), p.first_hand as i64, keep)).await.map_err(e)?;
            }
            Ok(work.len())
        }.await;
        self.end(&conn, tx, if work.len() == 1 { "Accepted a proposal".into() } else { format!("Accepted {} proposals", work.len()) }, done).await
    }
}

/// The entry a proposal names, and whether that was only a misheard name.
fn find_about(all: &[Who], p: &super::tidy::Proposal) -> Option<(i64, bool)> {
    p.about.as_deref().and_then(|name| super::who::find(all, name, &[])).map(|(w, m)| (w.id, m))
}

/// Fails when the entry does not exist.
async fn must_know(conn: &Connection, who: i64) -> Result<()> {
    let mut rows = conn.query("SELECT 1 FROM subjects WHERE id = ?1", (who,)).await.map_err(e)?;
    if rows.next().await.map_err(e)?.is_none() { bail!("that person or thing is gone"); }
    Ok(())
}

/// A change for [`Memory::change_facts`]. `Forget` may be learned again and `Wrong` may not.
/// `Importance` is 1 to 10, `Kind` is one of [`KINDS`], and `About(None)` removes the link.
#[derive(Debug, Clone, PartialEq)]
pub enum FactChange { Forget, Wrong, Pin(bool), Importance(i64), Kind(String), About(Option<i64>), Visibility(String) }

/// Whether two names are close enough to ask if they are the same person.
pub fn alike(a: &Who, b: &Who) -> bool {
    let (x, y) = (name_key(&a.name), name_key(&b.name));
    a.kind == b.kind && x != y && (says_name(&tokens(&x), &y) || says_name(&tokens(&y), &x) || super::words::sound_key(&x) == super::words::sound_key(&y))
}

#[cfg(test)]
#[path = "facts_tests.rs"]
pub(crate) mod tests;
