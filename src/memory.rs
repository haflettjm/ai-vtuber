//! Long-term memory in Turso (embedded, one file): turns, facts, episodes,
//! opinions, durable goals, action audit log, and self-state. Vector search uses
//! Turso's built-in vector32/vector_distance_cos.
//!
//! This file opens the database and holds the plain tables: turns, episodes, opinions, goals, the
//! action log and speakers. The submodules add more methods to [`Memory`]: `book` (what the memory
//! page shows and changes), `facts` (learning and recall), `who` (people and things), `story` (the
//! running story), `history` (pages of old turns), `tidy` (proposals), `undo`, `lessons` and
//! `emotes`.
//!
//! All times called `wall` or `updated` are seconds since the Unix epoch. All embeddings come from
//! [`crate::embed`], and every distance is a cosine distance: 0 is the same meaning, and about 1 is
//! unrelated.

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use turso::{Builder, Connection, Value};

mod book;
mod emotes;
mod facts;
mod history;
mod lessons;
pub mod rag;
mod story;
mod tidy;
pub mod turso_http;
mod undo;
mod who;
mod wipe;
pub mod words;
pub use rag::{
    rag_prompt_block, RagDocInput, RagDocRow, RagHit, RagIngestResult, RagQueryOpts, RagStatus,
    VisualMediaInput, VisualMediaRow, VisualMediaTag,
};
pub use facts::{alike, FactChange, Learned, Moment, NewFact, Past, Thread, HERSELF, KINDS};
pub use history::{HistoryPage, PastTurn};
pub use lessons::{card, Lesson};
#[cfg(test)]
pub(crate) use story::day_start;
pub use story::{day, older_limit, Compaction, Story};
pub use tidy::{by_rule, choose, Proposal};
pub use undo::Undo;
pub use who::{usable_name, Who, OWNER, WHO_KINDS};
pub use book::{importance_of, one_line, FactRow, Shelf, DIARY_CHARS, FACT_CHARS};

/// Three-tier memory visibility controlling where a stored memory may be recalled.
pub const VISIBILITIES: [&str; 3] = ["sensitive", "neutral", "public"];

/// Normalizes a visibility string to one of `"sensitive"`, `"neutral"`, or `"public"`.
pub fn clean_visibility(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "sensitive" | "private" | "1:1" | "direct" => "sensitive",
        "public" | "stream" | "streamer" | "open" => "public",
        _ => "neutral",
    }
}

/// Returns the more restrictive of two visibility tiers (`sensitive` < `neutral` < `public`).
pub fn stricter_visibility(a: &str, b: &str) -> &'static str {
    let rank = |v: &str| match clean_visibility(v) {
        "sensitive" => 0,
        "neutral" => 1,
        _ => 2,
    };
    if rank(a) <= rank(b) {
        clean_visibility(a)
    } else {
        clean_visibility(b)
    }
}

/// One saved line of a conversation, by someone or by Nova.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TurnRow {
    pub id: i64,
    /// The run it belongs to. Each start of the program has its own.
    pub session: String,
    pub wall: f64,
    /// `"ai"` for Nova, `"user"` for everybody else. See `speaker_name` for who it was.
    pub speaker: String,
    pub text: String,
    /// Nova was cut off while she said it, so `text` is only what was heard.
    pub interrupted: bool,
    /// Empty when the speaker is not known.
    pub speaker_name: String,
    /// Where it was said, such as `mic`, `typed` or `mumble`. Nova's own turns are stored as `mic`,
    /// whatever the call was; [`PastTurn::channel`] has the real place.
    pub channel: String,
    /// Visibility tier: `"sensitive"`, `"neutral"`, or `"public"`.
    #[serde(default = "default_neutral")]
    pub visibility: String,
}

fn default_neutral() -> String { "neutral".into() }

/// A diary entry: a short summary of a stretch of turns from one session.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EpisodeRow {
    pub id: i64,
    pub session: String,
    pub wall: f64,
    /// The first and last turn it covers, by id. Both are 0 for an entry that came from an import.
    pub start_turn: i64,
    pub end_turn: i64,
    pub summary: String,
    /// Things that were left unfinished in that talk.
    pub open_threads: Vec<String>,
    /// Visibility tier derived from the summarized turns (`"sensitive"`, `"neutral"`, or `"public"`).
    #[serde(default = "default_neutral")]
    pub visibility: String,
}

/// What Nova thinks about a topic.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OpinionRow {
    pub id: i64,
    /// Unique: there is one opinion per topic.
    pub topic: String,
    pub stance: String,
    /// From -1 (dislikes it) to 1 (likes it).
    pub valence: f64,
    /// From 0 to 1.
    pub confidence: f64,
    pub reason: String,
    /// The turn that gave her the opinion, when that is known.
    pub source_turn: Option<i64>,
    /// Unix time.
    pub updated: f64,
}

/// An opinion that was found by meaning. The fields are those of [`OpinionRow`].
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct OpinionHit {
    pub id: i64,
    pub topic: String,
    pub stance: String,
    pub valence: f64,
    pub confidence: f64,
    pub reason: String,
    /// Cosine distance between the search and the topic.
    pub distance: f64,
}

/// Something Nova wants to do, kept over restarts.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GoalRow {
    pub id: i64,
    pub title: String,
    pub why: String,
    /// `active` goals are shown to her. Any other word takes the goal out of her prompt.
    pub status: String,
    /// The lowest number comes first.
    pub priority: i64,
    pub next_step: String,
    /// Unix time.
    pub updated: f64,
}

/// One line of the audit log: something Nova tried to do on the computer, allowed or not.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ActionLogRow {
    pub id: i64,
    pub session: String,
    pub wall: f64,
    /// The kind of action, as [`crate::harness`] names it.
    pub kind: String,
    /// The permission tier the action needed.
    pub tier: i64,
    pub target: String,
    pub allowed: bool,
    /// Why it was allowed or refused.
    pub reason: String,
}

/// A memory that was found by meaning: an old turn, a diary entry or a fact.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Hit {
    pub id: i64,
    pub text: String,
    /// Cosine distance (0 = identical meaning).
    pub distance: f64,
    /// For a turn, `user` or `ai`. For a fact, who told it; `None` means the owner.
    pub speaker: Option<String>,
    /// When it was said. Only set for turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wall: Option<f64>,
    /// Whom or what a fact is about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    /// They said it about themselves.
    #[serde(default)]
    pub first_hand: bool,
    /// Why it came to mind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

/// The database. All calls share one connection behind a lock, so a slow query holds up the others.
/// Errors start with "memory db:".
pub struct Memory {
    conn: tokio::sync::Mutex<Connection>,
    /// The id of the next saved turn.
    next_turn: std::sync::atomic::AtomicI64,
    /// The owner's last changes, only in RAM.
    undo: std::sync::Mutex<Vec<Undo>>,
    /// Optional local/remote hosted Turso (`sqld`) HTTP client for DiskANN vector RAG.
    turso_http: Option<std::sync::Arc<turso_http::TursoHttpClient>>,
}

/// The text form that Turso's `vector32()` reads.
pub(super) fn vec_lit(v: &[f32]) -> String {
    let parts: Vec<String> = v.iter().map(|x| format!("{x}")).collect();
    format!("[{}]", parts.join(","))
}

pub(super) fn e(err: turso::Error) -> anyhow::Error {
    anyhow!("memory db: {err}")
}

pub(super) fn as_f64(v: &Value) -> f64 {
    match v {
        Value::Real(x) => *x,
        Value::Integer(i) => *i as f64,
        _ => 0.0,
    }
}

pub(super) fn as_i64(v: &Value) -> i64 {
    match v {
        Value::Integer(i) => *i,
        Value::Real(x) => *x as i64,
        _ => 0,
    }
}

pub(super) fn as_text(v: &Value) -> String {
    match v {
        Value::Text(s) => s.clone(),
        _ => String::new(),
    }
}

pub(super) fn now_wall() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

impl Memory {
    /// Opens the file, and makes it, its folder and all tables when they are missing. Older files
    /// get the new columns here; nothing is ever removed from them.
    pub async fn open(path: &str) -> Result<Self> {
        if let Some(dir) = std::path::Path::new(path).parent() {
            std::fs::create_dir_all(dir)?;
        }
        let db = Builder::new_local(path).build().await.map_err(e)?;
        let conn = db.connect().map_err(e)?;
        for sql in [
            "CREATE TABLE IF NOT EXISTS turns (id INTEGER PRIMARY KEY, session TEXT NOT NULL, wall REAL NOT NULL,
               speaker TEXT NOT NULL, text TEXT NOT NULL, script TEXT, emb BLOB, interrupted INTEGER DEFAULT 0)",
            "CREATE TABLE IF NOT EXISTS facts (id INTEGER PRIMARY KEY, wall REAL NOT NULL, updated REAL NOT NULL,
               text TEXT NOT NULL, source_turn INTEGER, emb BLOB NOT NULL)",
            "CREATE TABLE IF NOT EXISTS self_state (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
            "CREATE TABLE IF NOT EXISTS episodes (id INTEGER PRIMARY KEY, session TEXT NOT NULL, wall REAL NOT NULL,
               start_turn INTEGER NOT NULL, end_turn INTEGER NOT NULL, summary TEXT NOT NULL, open_threads TEXT NOT NULL, emb BLOB NOT NULL)",
            "CREATE TABLE IF NOT EXISTS opinions (id INTEGER PRIMARY KEY, topic TEXT NOT NULL UNIQUE, stance TEXT NOT NULL,
               valence REAL NOT NULL, confidence REAL NOT NULL, reason TEXT NOT NULL, source_turn INTEGER, updated REAL NOT NULL, emb BLOB NOT NULL)",
            "CREATE TABLE IF NOT EXISTS goals (id INTEGER PRIMARY KEY, title TEXT NOT NULL, why TEXT NOT NULL,
               status TEXT NOT NULL, priority INTEGER NOT NULL, next_step TEXT NOT NULL, updated REAL NOT NULL)",
            "CREATE TABLE IF NOT EXISTS action_log (id INTEGER PRIMARY KEY, session TEXT NOT NULL, wall REAL NOT NULL,
               kind TEXT NOT NULL, tier INTEGER NOT NULL, target TEXT NOT NULL, allowed INTEGER NOT NULL, reason TEXT NOT NULL)",
            "CREATE TABLE IF NOT EXISTS speakers (id TEXT PRIMARY KEY, name TEXT NOT NULL, role TEXT NOT NULL,
               trusted INTEGER NOT NULL, samples INTEGER NOT NULL, updated REAL NOT NULL, emb_json TEXT NOT NULL)",
            lessons::TABLE,
            emotes::TABLE,
            "CREATE INDEX IF NOT EXISTS turns_session ON turns(session, id)",
            "CREATE INDEX IF NOT EXISTS episodes_session ON episodes(session, id)",
            "CREATE INDEX IF NOT EXISTS action_log_session ON action_log(session, id)",
        ] {
            conn.execute(sql, ()).await.map_err(e)?;
        }
        // Existing databases created before newer columns existed ignore duplicate-column errors.
        let _ = conn.execute("ALTER TABLE turns ADD COLUMN interrupted INTEGER DEFAULT 0", ()).await;
        let _ = conn.execute("ALTER TABLE turns ADD COLUMN speaker_name TEXT DEFAULT ''", ()).await;
        let _ = conn.execute("ALTER TABLE turns ADD COLUMN channel TEXT DEFAULT 'mic'", ()).await;
        let _ = conn.execute("ALTER TABLE turns ADD COLUMN visibility TEXT DEFAULT 'neutral'", ()).await;
        let _ = conn.execute("ALTER TABLE episodes ADD COLUMN visibility TEXT DEFAULT 'neutral'", ()).await;
        let _ = conn.execute("ALTER TABLE speakers ADD COLUMN saved INTEGER DEFAULT 0", ()).await;
        Self::open_book(&conn).await?;
        rag::open_rag_local(&conn).await?;
        let mut last = conn.query("SELECT COALESCE(MAX(id), 0) FROM turns", ()).await.map_err(e)?;
        let last = match last.next().await.map_err(e)? {
            Some(row) => as_i64(&row.get_value(0).map_err(e)?),
            None => 0,
        };
        Ok(Self {
            conn: tokio::sync::Mutex::new(conn),
            next_turn: (last + 1).into(),
            undo: Default::default(),
            turso_http: None,
        })
    }

    /// [`Self::add_turn_ext`] for a turn that was not cut off.
    pub async fn add_turn(&self, session: &str, speaker: &str, text: &str, script: Option<&str>, emb: Option<&[f32]>) -> Result<i64> {
        self.add_turn_ext(session, speaker, text, script, emb, false).await
    }

    /// Saves a turn said at the microphone by nobody in particular. Nova's own replies go through
    /// this.
    pub async fn add_turn_ext(
        &self,
        session: &str,
        speaker: &str,
        text: &str,
        script: Option<&str>,
        emb: Option<&[f32]>,
        interrupted: bool,
    ) -> Result<i64> {
        self.add_turn_meta(session, speaker, "", "mic", text, script, emb, interrupted)
            .await
    }

    /// The id of a turn that is saved later, so an event can already name it.
    pub fn reserve_turn(&self) -> i64 {
        self.next_turn.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }

    /// Saves a turn with who said it and where, under the next free id. `script` is the performed
    /// reply as JSON, and `emb` is `None` when the turn should not be found by meaning.
    #[allow(clippy::too_many_arguments)]
    pub async fn add_turn_meta(
        &self,
        session: &str,
        speaker: &str,
        speaker_name: &str,
        channel: &str,
        text: &str,
        script: Option<&str>,
        emb: Option<&[f32]>,
        interrupted: bool,
    ) -> Result<i64> {
        self.add_turn_as(self.reserve_turn(), session, speaker, speaker_name, channel, text, script, emb, interrupted).await
    }

    /// Saves a turn under an id from [`Self::reserve_turn`].
    #[allow(clippy::too_many_arguments)]
    pub async fn add_turn_as(
        &self,
        id: i64,
        session: &str,
        speaker: &str,
        speaker_name: &str,
        channel: &str,
        text: &str,
        script: Option<&str>,
        emb: Option<&[f32]>,
        interrupted: bool,
    ) -> Result<i64> {
        let script = script.map(Value::from).unwrap_or(Value::Null);
        let intr = if interrupted { 1i64 } else { 0i64 };
        let conn = self.conn.lock().await;
        match emb {
            Some(v) => conn.execute(
                "INSERT INTO turns (id, session, wall, speaker, speaker_name, channel, text, script, emb, interrupted) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, vector32(?9), ?10)",
                (id, session, now_wall(), speaker, speaker_name, channel, text, script, vec_lit(v), intr),
            ).await.map_err(e)?,
            None => conn.execute(
                "INSERT INTO turns (id, session, wall, speaker, speaker_name, channel, text, script, interrupted) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                (id, session, now_wall(), speaker, speaker_name, channel, text, script, intr),
            ).await.map_err(e)?,
        };
        // A reply reserved before the conversations were forgotten can come after ids started again.
        self.next_turn.fetch_max(id + 1, std::sync::atomic::Ordering::Relaxed);
        Ok(id)
    }

    /// Adds the vector to a turn that was saved without one.
    pub async fn set_turn_embedding(&self, id: i64, emb: &[f32]) -> Result<()> {
        let conn = self.conn.lock().await;
        conn.execute("UPDATE turns SET emb = vector32(?1) WHERE id = ?2", (vec_lit(emb), id)).await.map_err(e)?;
        Ok(())
    }

    /// Saves a turn with who said it, where, and its visibility tier (`sensitive`, `neutral`, `public`).
    #[allow(clippy::too_many_arguments)]
    pub async fn add_turn_meta_vis(
        &self,
        session: &str,
        speaker: &str,
        speaker_name: &str,
        channel: &str,
        text: &str,
        script: Option<&str>,
        emb: Option<&[f32]>,
        interrupted: bool,
        visibility: &str,
    ) -> Result<i64> {
        let id = self.reserve_turn();
        let vis = clean_visibility(visibility);
        let script = script.map(Value::from).unwrap_or(Value::Null);
        let intr = if interrupted { 1i64 } else { 0i64 };
        let conn = self.conn.lock().await;
        match emb {
            Some(v) => conn.execute(
                "INSERT INTO turns (id, session, wall, speaker, speaker_name, channel, text, script, emb, interrupted, visibility) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, vector32(?9), ?10, ?11)",
                (id, session, now_wall(), speaker, speaker_name, channel, text, script, vec_lit(v), intr, vis),
            ).await.map_err(e)?,
            None => conn.execute(
                "INSERT INTO turns (id, session, wall, speaker, speaker_name, channel, text, script, interrupted, visibility) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                (id, session, now_wall(), speaker, speaker_name, channel, text, script, intr, vis),
            ).await.map_err(e)?,
        };
        self.next_turn.fetch_max(id + 1, std::sync::atomic::Ordering::Relaxed);
        Ok(id)
    }

    /// Reads id, session, wall, speaker, text, interrupted, speaker_name, channel, and optional visibility.
    fn turn_row(r: &turso::Row) -> Result<TurnRow> {
        let visibility = r.get_value(8).ok().map(|v| as_text(&v)).filter(|s| !s.is_empty()).unwrap_or_else(default_neutral);
        Ok(TurnRow {
            id: as_i64(&r.get_value(0).map_err(e)?),
            session: as_text(&r.get_value(1).map_err(e)?),
            wall: as_f64(&r.get_value(2).map_err(e)?),
            speaker: as_text(&r.get_value(3).map_err(e)?),
            text: as_text(&r.get_value(4).map_err(e)?),
            interrupted: as_i64(&r.get_value(5).map_err(e)?) != 0,
            speaker_name: as_text(&r.get_value(6).map_err(e)?),
            channel: as_text(&r.get_value(7).map_err(e)?),
            visibility,
        })
    }

    async fn turn_rows(mut rows: turso::Rows) -> Result<Vec<TurnRow>> {
        let mut out = vec![];
        while let Some(r) = rows.next().await.map_err(e)? {
            out.push(Self::turn_row(&r)?);
        }
        Ok(out)
    }

    /// Last `n` turns of a session, oldest first.
    pub async fn recent(&self, session: &str, n: i64) -> Result<Vec<TurnRow>> {
        let conn = self.conn.lock().await;
        let rows = conn.query(
            "SELECT id, session, wall, speaker, text, COALESCE(interrupted, 0), COALESCE(speaker_name, ''), COALESCE(channel, 'mic') FROM turns WHERE session = ?1 ORDER BY id DESC LIMIT ?2",
            (session, n),
        ).await.map_err(e)?;
        let mut out = Self::turn_rows(rows).await?;
        out.reverse();
        Ok(out)
    }

    /// The stored script of each of her last `n` replies, by turn id.
    pub async fn recent_scripts(&self, session: &str, n: i64) -> Result<std::collections::HashMap<i64, String>> {
        let conn = self.conn.lock().await;
        let mut rows = conn.query(
            "SELECT id, script FROM turns WHERE session = ?1 AND speaker = 'ai' AND script IS NOT NULL ORDER BY id DESC LIMIT ?2",
            (session, n),
        ).await.map_err(e)?;
        let mut out = std::collections::HashMap::new();
        while let Some(r) = rows.next().await.map_err(e)? {
            out.insert(as_i64(&r.get_value(0).map_err(e)?), as_text(&r.get_value(1).map_err(e)?));
        }
        Ok(out)
    }

    /// Past turns from other sessions closest in meaning to `emb`.
    pub async fn search_turns(&self, emb: &[f32], k: i64, exclude_session: &str) -> Result<Vec<Hit>> {
        let conn = self.conn.lock().await;
        let rows = conn.query(
            "SELECT id, text, vector_distance_cos(emb, vector32(?1)) AS d, speaker, wall FROM turns
             WHERE emb IS NOT NULL AND session != ?2 ORDER BY d LIMIT ?3",
            (vec_lit(emb), exclude_session, k),
        ).await.map_err(e)?;
        Self::hits(rows, true).await
    }

    /// The `k` facts closest in meaning, with no limit on the distance and without counting as use.
    /// Replies use [`Self::recall`] instead.
    pub async fn search_facts(&self, emb: &[f32], k: i64) -> Result<Vec<Hit>> {
        let conn = self.conn.lock().await;
        let rows = conn.query(
            "SELECT id, text, vector_distance_cos(emb, vector32(?1)) AS d FROM facts ORDER BY d LIMIT ?2",
            (vec_lit(emb), k),
        ).await.map_err(e)?;
        Self::hits(rows, false).await
    }

    /// Past turns from other sessions closest in meaning to `emb`, filtered by allowed visibility tiers.
    pub async fn search_turns_vis(&self, emb: &[f32], k: i64, exclude_session: &str, allowed: &[&str]) -> Result<Vec<Hit>> {
        let conn = self.conn.lock().await;
        let rows = conn.query(
            "SELECT id, text, vector_distance_cos(emb, vector32(?1)) AS d, speaker, wall, COALESCE(visibility, 'neutral') FROM turns
             WHERE emb IS NOT NULL AND session != ?2 ORDER BY d LIMIT ?3",
            (vec_lit(emb), exclude_session, k.saturating_mul(3).max(k)),
        ).await.map_err(e)?;
        let mut out = vec![];
        let mut rows = rows;
        while let Some(r) = rows.next().await.map_err(e)? {
            let vis = as_text(&r.get_value(5).map_err(e)?);
            if !allowed.is_empty() && !allowed.contains(&vis.as_str()) {
                continue;
            }
            out.push(Hit {
                id: as_i64(&r.get_value(0).map_err(e)?),
                text: as_text(&r.get_value(1).map_err(e)?),
                distance: as_f64(&r.get_value(2).map_err(e)?),
                speaker: Some(r.get_value(3).map(|v| as_text(&v)).unwrap_or_default()),
                wall: r.get_value(4).ok().map(|v| as_f64(&v)),
                about: None, first_hand: false, why: None,
            });
            if out.len() >= k.max(0) as usize {
                break;
            }
        }
        Ok(out)
    }

    /// Reads id, text and distance, and for turns also the speaker and the time, in that order.
    async fn hits(mut rows: turso::Rows, with_speaker: bool) -> Result<Vec<Hit>> {
        let mut out = vec![];
        while let Some(r) = rows.next().await.map_err(e)? {
            out.push(Hit {
                id: as_i64(&r.get_value(0).map_err(e)?),
                text: as_text(&r.get_value(1).map_err(e)?),
                distance: as_f64(&r.get_value(2).map_err(e)?),
                speaker: with_speaker.then(|| r.get_value(3).map(|v| as_text(&v)).unwrap_or_default()),
                wall: with_speaker.then(|| r.get_value(4).ok().map(|v| as_f64(&v))).flatten(),
                about: None, first_hand: false, why: None,
            });
        }
        Ok(out)
    }

    /// Stores a fact, or replaces a near-duplicate (distance below `merge_distance`).
    /// Returns (id, merged).
    pub async fn upsert_fact(&self, text: &str, emb: &[f32], source_turn: Option<i64>, merge_distance: f64) -> Result<(i64, bool)> {
        if let Some(near) = self.search_facts(emb, 1).await?.into_iter().next() {
            if near.distance <= merge_distance {
                let conn = self.conn.lock().await;
                conn.execute(
                    "UPDATE facts SET text = ?1, emb = vector32(?2), updated = ?3 WHERE id = ?4",
                    (text, vec_lit(emb), now_wall(), near.id),
                ).await.map_err(e)?;
                return Ok((near.id, true));
            }
        }
        let src = source_turn.map(Value::from).unwrap_or(Value::Null);
        let conn = self.conn.lock().await;
        conn.execute(
            "INSERT INTO facts (wall, updated, text, source_turn, emb) VALUES (?1, ?1, ?2, ?3, vector32(?4))",
            (now_wall(), text, src, vec_lit(emb)),
        ).await.map_err(e)?;
        Ok((conn.last_insert_rowid(), false))
    }

    /// All facts in the database, whoever they are about.
    pub async fn fact_count(&self) -> Result<i64> {
        let conn = self.conn.lock().await;
        let mut rows = conn.query("SELECT count(*) FROM facts", ()).await.map_err(e)?;
        Ok(match rows.next().await.map_err(e)? {
            Some(r) => as_i64(&r.get_value(0).map_err(e)?),
            None => 0,
        })
    }

    /// Reads one small value that is kept over restarts, such as her mood. `None` when never set.
    pub async fn get_state(&self, key: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().await;
        let mut rows = conn.query("SELECT value FROM self_state WHERE key = ?1", (key,)).await.map_err(e)?;
        Ok(match rows.next().await.map_err(e)? {
            Some(r) => Some(as_text(&r.get_value(0).map_err(e)?)),
            None => None,
        })
    }

    /// Writes a value for [`Self::get_state`], replacing the old one.
    pub async fn set_state(&self, key: &str, value: &str) -> Result<()> {
        let conn = self.conn.lock().await;
        conn.execute(
            "INSERT INTO self_state (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            (key, value),
        ).await.map_err(e)?;
        Ok(())
    }

    // ---------- episodes ----------

    /// Saves a diary entry. The program itself uses [`Self::close_turns`], which also marks the
    /// turns as written down.
    pub async fn add_episode(
        &self,
        session: &str,
        start_turn: i64,
        end_turn: i64,
        summary: &str,
        open_threads: &[String],
        emb: &[f32],
    ) -> Result<i64> {
        let threads_json = serde_json::to_string(open_threads)?;
        let conn = self.conn.lock().await;
        conn.execute(
            "INSERT INTO episodes (session, wall, start_turn, end_turn, summary, open_threads, emb)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, vector32(?7))",
            (session, now_wall(), start_turn, end_turn, summary, threads_json, vec_lit(emb)),
        ).await.map_err(e)?;
        Ok(conn.last_insert_rowid())
    }

    /// Most recent `n` episodes (newest first). Empty `session` matches all sessions.
    pub async fn recent_episodes(&self, session: &str, n: i64) -> Result<Vec<EpisodeRow>> {
        let conn = self.conn.lock().await;
        let rows = conn.query(
            "SELECT id, session, wall, start_turn, end_turn, summary, open_threads FROM episodes
             WHERE (?1 = '' OR session = ?1) ORDER BY id DESC LIMIT ?2",
            (session, n),
        ).await.map_err(e)?;
        Self::episode_rows(rows).await
    }

    /// Reads id, session, wall, start_turn, end_turn, summary, open_threads, and optional visibility.
    async fn episode_rows(mut rows: turso::Rows) -> Result<Vec<EpisodeRow>> {
        let mut out = vec![];
        while let Some(r) = rows.next().await.map_err(e)? {
            let threads_str = as_text(&r.get_value(6).map_err(e)?);
            let open_threads: Vec<String> = serde_json::from_str(&threads_str).unwrap_or_default();
            let visibility = r.get_value(7).ok().map(|v| as_text(&v)).filter(|s| !s.is_empty()).unwrap_or_else(default_neutral);
            out.push(EpisodeRow {
                id: as_i64(&r.get_value(0).map_err(e)?),
                session: as_text(&r.get_value(1).map_err(e)?),
                wall: as_f64(&r.get_value(2).map_err(e)?),
                start_turn: as_i64(&r.get_value(3).map_err(e)?),
                end_turn: as_i64(&r.get_value(4).map_err(e)?),
                summary: as_text(&r.get_value(5).map_err(e)?),
                open_threads,
                visibility,
            });
        }
        Ok(out)
    }

    /// The `k` diary entries closest in meaning. Replies use [`Self::recall_episodes`], which also
    /// looks at age and distance.
    pub async fn search_episodes(&self, emb: &[f32], k: i64) -> Result<Vec<Hit>> {
        let conn = self.conn.lock().await;
        let rows = conn.query(
            "SELECT id, summary, vector_distance_cos(emb, vector32(?1)) AS d FROM episodes ORDER BY d LIMIT ?2",
            (vec_lit(emb), k),
        ).await.map_err(e)?;
        Self::hits(rows, false).await
    }

    // ---------- opinions ----------

    /// Inserts or updates an opinion on `topic`. When updating an existing topic,
    /// valence moves by at most 0.15 per update so opinions drift slowly.
    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_opinion(
        &self,
        topic: &str,
        stance: &str,
        target_valence: f64,
        confidence: f64,
        reason: &str,
        source_turn: Option<i64>,
        emb: &[f32],
    ) -> Result<i64> {
        let topic = topic.trim();
        let conf = confidence.clamp(0.0, 1.0);
        let src = source_turn.map(Value::from).unwrap_or(Value::Null);
        let conn = self.conn.lock().await;
        let mut existing = conn.query("SELECT id, valence FROM opinions WHERE topic = ?1", (topic,)).await.map_err(e)?;
        if let Some(r) = existing.next().await.map_err(e)? {
            let id = as_i64(&r.get_value(0).map_err(e)?);
            let old_valence = as_f64(&r.get_value(1).map_err(e)?);
            drop(existing);
            let delta = (target_valence.clamp(-1.0, 1.0) - old_valence).clamp(-0.15, 0.15);
            let new_valence = (old_valence + delta).clamp(-1.0, 1.0);
            conn.execute(
                "UPDATE opinions SET stance = ?1, valence = ?2, confidence = ?3, reason = ?4, source_turn = ?5, updated = ?6, emb = vector32(?7) WHERE id = ?8",
                (stance, new_valence, conf, reason, src, now_wall(), vec_lit(emb), id),
            ).await.map_err(e)?;
            return Ok(id);
        }
        drop(existing);
        let valence = target_valence.clamp(-1.0, 1.0);
        conn.execute(
            "INSERT INTO opinions (topic, stance, valence, confidence, reason, source_turn, updated, emb)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, vector32(?8))",
            (topic, stance, valence, conf, reason, src, now_wall(), vec_lit(emb)),
        ).await.map_err(e)?;
        Ok(conn.last_insert_rowid())
    }

    /// The `k` opinions closest in meaning to `emb`, nearest first. The caller checks the distance.
    pub async fn search_opinions(&self, emb: &[f32], k: i64) -> Result<Vec<OpinionHit>> {
        let conn = self.conn.lock().await;
        let mut rows = conn.query(
            "SELECT id, topic, stance, valence, confidence, reason, vector_distance_cos(emb, vector32(?1)) AS d
             FROM opinions ORDER BY d LIMIT ?2",
            (vec_lit(emb), k),
        ).await.map_err(e)?;
        let mut out = vec![];
        while let Some(r) = rows.next().await.map_err(e)? {
            out.push(OpinionHit {
                id: as_i64(&r.get_value(0).map_err(e)?),
                topic: as_text(&r.get_value(1).map_err(e)?),
                stance: as_text(&r.get_value(2).map_err(e)?),
                valence: as_f64(&r.get_value(3).map_err(e)?),
                confidence: as_f64(&r.get_value(4).map_err(e)?),
                reason: as_text(&r.get_value(5).map_err(e)?),
                distance: as_f64(&r.get_value(6).map_err(e)?),
            });
        }
        Ok(out)
    }

    /// The last changed opinions, newest first.
    pub async fn recent_opinions(&self, limit: i64) -> Result<Vec<OpinionRow>> {
        let conn = self.conn.lock().await;
        let mut rows = conn.query(
            "SELECT id, topic, stance, valence, confidence, reason, source_turn, updated FROM opinions ORDER BY updated DESC LIMIT ?1",
            (limit,),
        ).await.map_err(e)?;
        let mut out = vec![];
        while let Some(r) = rows.next().await.map_err(e)? {
            let source_turn = match r.get_value(6).map_err(e)? {
                Value::Integer(i) => Some(i),
                _ => None,
            };
            out.push(OpinionRow {
                id: as_i64(&r.get_value(0).map_err(e)?),
                topic: as_text(&r.get_value(1).map_err(e)?),
                stance: as_text(&r.get_value(2).map_err(e)?),
                valence: as_f64(&r.get_value(3).map_err(e)?),
                confidence: as_f64(&r.get_value(4).map_err(e)?),
                reason: as_text(&r.get_value(5).map_err(e)?),
                source_turn,
                updated: as_f64(&r.get_value(7).map_err(e)?),
            });
        }
        Ok(out)
    }

    // ---------- goals ----------

    /// Adds a goal, or updates the one with the same title. An empty `status` means `active`.
    pub async fn upsert_goal(&self, title: &str, why: &str, status: &str, priority: i64, next_step: &str) -> Result<i64> {
        let title = title.trim();
        let status = if status.trim().is_empty() { "active" } else { status.trim() };
        let conn = self.conn.lock().await;
        let mut existing = conn.query("SELECT id FROM goals WHERE title = ?1", (title,)).await.map_err(e)?;
        if let Some(r) = existing.next().await.map_err(e)? {
            let id = as_i64(&r.get_value(0).map_err(e)?);
            drop(existing);
            conn.execute(
                "UPDATE goals SET why = ?1, status = ?2, priority = ?3, next_step = ?4, updated = ?5 WHERE id = ?6",
                (why, status, priority, next_step, now_wall(), id),
            ).await.map_err(e)?;
            return Ok(id);
        }
        drop(existing);
        conn.execute(
            "INSERT INTO goals (title, why, status, priority, next_step, updated) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            (title, why, status, priority, next_step, now_wall()),
        ).await.map_err(e)?;
        Ok(conn.last_insert_rowid())
    }

    /// Active goals ordered by priority (lowest number first), then most recently updated.
    pub async fn active_goals(&self, limit: i64) -> Result<Vec<GoalRow>> {
        let conn = self.conn.lock().await;
        let mut rows = conn.query(
            "SELECT id, title, why, status, priority, next_step, updated FROM goals
             WHERE status = 'active' ORDER BY priority ASC, updated DESC LIMIT ?1",
            (limit,),
        ).await.map_err(e)?;
        let mut out = vec![];
        while let Some(r) = rows.next().await.map_err(e)? {
            out.push(GoalRow {
                id: as_i64(&r.get_value(0).map_err(e)?),
                title: as_text(&r.get_value(1).map_err(e)?),
                why: as_text(&r.get_value(2).map_err(e)?),
                status: as_text(&r.get_value(3).map_err(e)?),
                priority: as_i64(&r.get_value(4).map_err(e)?),
                next_step: as_text(&r.get_value(5).map_err(e)?),
                updated: as_f64(&r.get_value(6).map_err(e)?),
            });
        }
        Ok(out)
    }

    /// Changes the status by id. An id that does not exist is not an error.
    pub async fn set_goal_status(&self, id: i64, status: &str) -> Result<()> {
        let conn = self.conn.lock().await;
        conn.execute(
            "UPDATE goals SET status = ?1, updated = ?2 WHERE id = ?3",
            (status, now_wall(), id),
        ).await.map_err(e)?;
        Ok(())
    }

    // ---------- action_log ----------

    /// Writes one line to the audit log and returns its id. Called by [`crate::harness`] for
    /// refused actions too.
    pub async fn log_action(
        &self,
        session: &str,
        kind: &str,
        tier: i64,
        target: &str,
        allowed: bool,
        reason: &str,
    ) -> Result<i64> {
        let allow_int = if allowed { 1i64 } else { 0i64 };
        let conn = self.conn.lock().await;
        conn.execute(
            "INSERT INTO action_log (session, wall, kind, tier, target, allowed, reason) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            (session, now_wall(), kind, tier, target, allow_int, reason),
        ).await.map_err(e)?;
        Ok(conn.last_insert_rowid())
    }

    /// Most recent `n` logged actions (newest first). Empty `session` matches all sessions.
    pub async fn recent_actions(&self, session: &str, n: i64) -> Result<Vec<ActionLogRow>> {
        let conn = self.conn.lock().await;
        let mut rows = conn.query(
            "SELECT id, session, wall, kind, tier, target, allowed, reason FROM action_log
             WHERE (?1 = '' OR session = ?1) ORDER BY id DESC LIMIT ?2",
            (session, n),
        ).await.map_err(e)?;
        let mut out = vec![];
        while let Some(r) = rows.next().await.map_err(e)? {
            out.push(ActionLogRow {
                id: as_i64(&r.get_value(0).map_err(e)?),
                session: as_text(&r.get_value(1).map_err(e)?),
                wall: as_f64(&r.get_value(2).map_err(e)?),
                kind: as_text(&r.get_value(3).map_err(e)?),
                tier: as_i64(&r.get_value(4).map_err(e)?),
                target: as_text(&r.get_value(5).map_err(e)?),
                allowed: as_i64(&r.get_value(6).map_err(e)?) != 0,
                reason: as_text(&r.get_value(7).map_err(e)?),
            });
        }
        Ok(out)
    }

    // ---------- speakers ----------

    /// Every stored voice. A voice with an unreadable embedding gets an empty one.
    pub async fn load_speakers(&self) -> Result<Vec<crate::speaker_id::SpeakerProfile>> {
        let conn = self.conn.lock().await;
        let mut rows = conn
            .query("SELECT id, name, role, trusted, samples, emb_json, saved FROM speakers ORDER BY id ASC", ())
            .await
            .map_err(e)?;
        let mut out = vec![];
        while let Some(r) = rows.next().await.map_err(e)? {
            let emb_str = as_text(&r.get_value(5).map_err(e)?);
            let emb: Vec<f32> = serde_json::from_str(&emb_str).unwrap_or_default();
            out.push(crate::speaker_id::SpeakerProfile {
                id: as_text(&r.get_value(0).map_err(e)?),
                name: as_text(&r.get_value(1).map_err(e)?),
                role: as_text(&r.get_value(2).map_err(e)?),
                trusted: as_i64(&r.get_value(3).map_err(e)?) != 0,
                samples: as_i64(&r.get_value(4).map_err(e)?).max(1) as u32,
                saved: as_i64(&r.get_value(6).map_err(e)?) != 0,
                emb,
            });
        }
        Ok(out)
    }

    /// Adds a voice, or replaces the one with the same id.
    pub async fn upsert_speaker(&self, p: &crate::speaker_id::SpeakerProfile) -> Result<()> {
        let emb_json = serde_json::to_string(&p.emb)?;
        let trusted = if p.trusted { 1i64 } else { 0i64 };
        let conn = self.conn.lock().await;
        conn.execute(
            "INSERT INTO speakers (id, name, role, trusted, samples, updated, emb_json, saved)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
               name = excluded.name,
               role = excluded.role,
               trusted = excluded.trusted,
               samples = excluded.samples,
               updated = excluded.updated,
               emb_json = excluded.emb_json,
               saved = excluded.saved",
            (p.id.as_str(), p.name.as_str(), p.role.as_str(), trusted, p.samples as i64, now_wall(), emb_json, p.saved as i64),
        )
        .await
        .map_err(e)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::embed::{Embed, FakeEmbed};

    async fn mem() -> (Memory, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let m = Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap();
        (m, dir)
    }

    #[tokio::test]
    async fn turns_round_trip_and_recent_order() {
        let (m, _d) = mem().await;
        let f = FakeEmbed;
        m.add_turn("s1", "user", "hello there", None, Some(&f.embed("hello there").unwrap())).await.unwrap();
        m.add_turn("s1", "ai", "hi!", Some("{}"), None).await.unwrap();
        let r = m.recent("s1", 10).await.unwrap();
        assert_eq!(r.iter().map(|t| t.text.as_str()).collect::<Vec<_>>(), vec!["hello there", "hi!"]);
    }

    #[tokio::test]
    async fn fact_search_finds_closest_and_merges_duplicates() {
        let (m, _d) = mem().await;
        let f = FakeEmbed;
        for t in ["user loves cats", "user hates horror games", "user plays rust every day"] {
            m.upsert_fact(t, &f.embed(t).unwrap(), None, 0.05).await.unwrap();
        }
        let q = f.embed("does the user like horror games").unwrap();
        let hits = m.search_facts(&q, 1).await.unwrap();
        assert_eq!(hits[0].text, "user hates horror games");
        let (_, merged) = m.upsert_fact("user hates horror games", &f.embed("user hates horror games").unwrap(), None, 0.05).await.unwrap();
        assert!(merged);
        assert_eq!(m.fact_count().await.unwrap(), 3);
    }

    #[tokio::test]
    async fn search_turns_skips_current_session() {
        let (m, _d) = mem().await;
        let f = FakeEmbed;
        m.add_turn("old", "user", "my dog is named biscuit", None, Some(&f.embed("my dog is named biscuit").unwrap())).await.unwrap();
        m.add_turn("now", "user", "my dog is named biscuit", None, Some(&f.embed("my dog is named biscuit").unwrap())).await.unwrap();
        let hits = m.search_turns(&f.embed("dog name").unwrap(), 5, "now").await.unwrap();
        assert_eq!(hits.len(), 1);
    }

    #[tokio::test]
    async fn state_upsert() {
        let (m, _d) = mem().await;
        m.set_state("mood", "a").await.unwrap();
        m.set_state("mood", "b").await.unwrap();
        assert_eq!(m.get_state("mood").await.unwrap().as_deref(), Some("b"));
    }

    #[tokio::test]
    async fn episode_round_trip_and_vector_search() {
        let (m, _d) = mem().await;
        let f = FakeEmbed;
        let t1 = m.add_turn_ext("s1", "user", "we built a rust synthesizer", None, None, false).await.unwrap();
        let t2 = m.add_turn_ext("s1", "ai", "halfway through...", None, None, true).await.unwrap();
        assert_eq!(m.pending_turns(10).await.unwrap().1.len(), 2);

        let ep_id = m.add_episode(
            "s1",
            t1,
            t2,
            "Built a Rust audio synthesizer prototype",
            &["test oscillators".into()],
            &f.embed("Built a Rust audio synthesizer prototype").unwrap(),
        ).await.unwrap();
        m.add_episode(
            "s1",
            t2 + 1,
            t2 + 2,
            "Baked sourdough bread all afternoon",
            &[],
            &f.embed("Baked sourdough bread all afternoon").unwrap(),
        ).await.unwrap();

        let recent = m.recent_episodes("s1", 1).await.unwrap();
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].summary, "Baked sourdough bread all afternoon");

        let hits = m.search_episodes(&f.embed("rust synthesizer audio").unwrap(), 1).await.unwrap();
        assert_eq!(hits[0].id, ep_id);
        assert!(hits[0].text.contains("synthesizer"));
    }

    #[tokio::test]
    async fn opinion_drift_is_clamped_and_searchable() {
        let (m, _d) = mem().await;
        let f = FakeEmbed;
        let emb_rust = f.embed("rust language memory safety").unwrap();
        m.upsert_opinion("rust", "solid systems language", 0.20, 0.7, "fast and safe", None, &emb_rust).await.unwrap();
        // Try jumping valence from 0.20 to 0.95; clamped to +0.15 => 0.35.
        m.upsert_opinion("rust", "love the borrow checker", 0.95, 0.9, "zero data races", Some(1), &emb_rust).await.unwrap();
        let ops = m.recent_opinions(5).await.unwrap();
        assert_eq!(ops.len(), 1);
        assert!((ops[0].valence - 0.35).abs() < 1e-6, "got valence {}", ops[0].valence);
        assert_eq!(ops[0].stance, "love the borrow checker");

        m.upsert_opinion("horror games", "too stressful at night", -0.6, 0.8, "jumpscares", None, &f.embed("horror games scary").unwrap()).await.unwrap();
        let hits = m.search_opinions(&f.embed("rust borrow checker").unwrap(), 1).await.unwrap();
        assert_eq!(hits[0].topic, "rust");
    }

    #[tokio::test]
    async fn goal_lifecycle_active_to_done() {
        let (m, _d) = mem().await;
        let g_low = m.upsert_goal("clean desk", "tidy workspace", "active", 3, "sort cables").await.unwrap();
        let g_high = m.upsert_goal("ship v1", "finish release", "active", 1, "run tests").await.unwrap();
        let active = m.active_goals(10).await.unwrap();
        assert_eq!(active.iter().map(|g| g.id).collect::<Vec<_>>(), vec![g_high, g_low]);

        m.set_goal_status(g_high, "done").await.unwrap();
        let active_after = m.active_goals(10).await.unwrap();
        assert_eq!(active_after.iter().map(|g| g.id).collect::<Vec<_>>(), vec![g_low]);
    }

    #[tokio::test]
    async fn action_log_round_trip() {
        let (m, _d) = mem().await;
        m.log_action("s1", "emote", 0, "happy", true, "allowed").await.unwrap();
        m.log_action("s1", "key_tap", 3, "term", false, "untrusted input").await.unwrap();
        let rows = m.recent_actions("s1", 5).await.unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].kind, "key_tap");
        assert!(!rows[0].allowed);
        assert_eq!(rows[1].kind, "emote");
        assert!(rows[1].allowed);
    }

    #[tokio::test]
    async fn reopen_existing_db_migrates_turns_and_tables() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy.db");
        let db = Builder::new_local(path.to_str().unwrap()).build().await.unwrap();
        let conn = db.connect().unwrap();
        conn.execute(
            "CREATE TABLE turns (id INTEGER PRIMARY KEY, session TEXT NOT NULL, wall REAL NOT NULL, speaker TEXT NOT NULL, text TEXT NOT NULL, script TEXT, emb BLOB)",
            (),
        ).await.unwrap();
        conn.execute(
            "INSERT INTO turns (session, wall, speaker, text) VALUES ('old', 1.0, 'user', 'legacy turn')",
            (),
        ).await.unwrap();
        drop(conn);
        drop(db);

        let m = Memory::open(path.to_str().unwrap()).await.unwrap();
        let rows = m.recent("old", 10).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].text, "legacy turn");
        m.add_turn_ext("old", "ai", "interrupted reply", None, None, true).await.unwrap();
        assert_eq!(m.pending_turns(10).await.unwrap().1.len(), 2);
    }

    #[tokio::test]
    async fn a_reserved_turn_keeps_its_id_also_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("m.db");
        let m = Memory::open(path.to_str().unwrap()).await.unwrap();
        let reply = m.reserve_turn();
        assert_eq!(m.add_turn("s", "user", "wait", None, None).await.unwrap(), reply + 1);
        m.add_turn_as(reply, "s", "ai", "", "mic", "hello", None, None, false).await.unwrap();
        drop(m);
        let m = Memory::open(path.to_str().unwrap()).await.unwrap();
        assert_eq!(m.recent("s", 9).await.unwrap()[0].id, reply);
        assert_eq!(m.add_turn("s", "ai", "again", None, None).await.unwrap(), reply + 2);
    }

    #[tokio::test]
    async fn a_voice_survives_a_restart_and_one_from_an_older_version_is_provisional() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("voices.db");
        let path = path.to_str().unwrap();
        let conn = Builder::new_local(path).build().await.unwrap().connect().unwrap();
        conn.execute("CREATE TABLE speakers (id TEXT PRIMARY KEY, name TEXT NOT NULL, role TEXT NOT NULL,
            trusted INTEGER NOT NULL, samples INTEGER NOT NULL, updated REAL NOT NULL, emb_json TEXT NOT NULL)", ()).await.unwrap();
        conn.execute("INSERT INTO speakers VALUES ('owner', 'Host', 'owner', 1, 1, 0.0, '[1.0,0.0]')", ()).await.unwrap();
        drop(conn);
        let mut p = Memory::open(path).await.unwrap().load_speakers().await.unwrap().remove(0);
        assert!(!p.saved && p.trusted);
        (p.saved, p.samples, p.emb) = (true, 5, vec![0.6, 0.8]);
        Memory::open(path).await.unwrap().upsert_speaker(&p).await.unwrap();
        assert_eq!(Memory::open(path).await.unwrap().load_speakers().await.unwrap(), vec![p]);
    }
}
