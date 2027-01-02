//! The part of memory a person can open and change: facts with importance and fading, the
//! diary, and the lorebook. Nothing fades away by itself: an old, unused memory only ranks
//! lower when several fit, and it is deleted only when the owner asks for it.

use super::{as_f64, as_i64, as_text, e, now_wall, vec_lit, EpisodeRow, Hit, Memory};
use crate::lorebook::Entry;
use anyhow::{bail, Result};
use serde::Serialize;

/// The longest a fact can be, in characters. Longer ones are cut.
pub const FACT_CHARS: usize = 300;
/// The longest a diary entry can be, in characters.
pub const DIARY_CHARS: usize = 2000;
const DAY_S: f64 = 86_400.0;

/// A fact as the memory page shows it.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct FactRow {
    pub id: i64,
    pub text: String,
    /// When she first learned it.
    pub wall: f64,
    /// When its text or strength last changed.
    pub updated: f64,
    /// 1 (small talk) to 10 (must not be forgotten)
    pub importance: i64,
    /// Never fades, and only the owner can change it.
    pub pinned: bool,
    /// How often it came to mind, and when it last did (0 when never).
    pub recalls: i64,
    pub last_recall: f64,
    /// Who said it, when that was not the owner. Empty for the owner's own facts.
    pub heard_from: String,
    /// One of [`super::KINDS`].
    pub kind: String,
    /// The entry it is about, also when that is only read from the names in its text.
    pub about: Option<i64>,
    /// The link is stored, not read from the text.
    pub linked: bool,
    /// The person said it about themselves.
    pub first_hand: bool,
    /// How often it was told.
    pub strength: i64,
    /// Earlier wordings, the newest first.
    pub past: Vec<super::facts::Past>,
    /// How fresh it is now, 1 (new or just used) down to 0.
    pub freshness: f64,
    /// Visibility tier: `"sensitive"`, `"neutral"`, or `"public"`.
    pub visibility: String,
}

/// The parts of memory the owner can look through and empty.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shelf { Facts, Diary, Lore, Talks, Opinions }

impl Shelf {
    /// Reads the name the page sends. `None` for anything else.
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "facts" => Self::Facts,
            "diary" => Self::Diary,
            "lore" => Self::Lore,
            "talks" => Self::Talks,
            "opinions" => Self::Opinions,
            _ => return None,
        })
    }
}

/// One line of plain text: no line breaks that could look like a heading of the prompt, and no
/// markers that a chat model reads as the start of a new message.
pub fn one_line(raw: &str, max: usize) -> String {
    let mut s: String = raw.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    // Removing one marker can join the halves of another, so repeat until none is left.
    for mark in ["<|", "|>", "[INST]", "[/INST]", "<<SYS>>", "<think>", "</think>"] {
        while s.contains(mark) { s = s.replace(mark, " "); }
    }
    s.split_whitespace().collect::<Vec<_>>().join(" ").trim_start_matches('#').trim()
        .chars().take(max).collect::<String>().trim().to_string()
}

/// What a fact is about, from its words. Only for grouping and a first guess at importance.
pub fn kind_of(text: &str) -> &'static str {
    let lower = text.to_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let has = |list: &[&str]| words.iter().any(|w| list.contains(w));
    if has(&["name", "named", "called", "birthday", "pronouns"]) && !has(&["dog", "cat", "pet"]) { "about them" }
    else if has(&["allergic", "allergy", "allergies", "sick", "ill", "doctor", "medicine", "asthma", "diabetic"]) { "health" }
    else if has(&["dog", "dogs", "cat", "cats", "pet", "pets", "puppy", "kitten"]) { "pets" }
    else if has(&["dislikes", "dislike", "hates", "hate", "avoids"]) { "dislikes" }
    else if has(&["likes", "like", "loves", "love", "favorite", "favourite", "enjoys", "prefers"]) { "likes" }
    else if has(&["friend", "friends", "crew", "brother", "sister", "wife", "husband", "partner", "married", "girlfriend", "boyfriend", "roommate"]) { "relationships" }
    else if has(&["plans", "wants", "going", "tomorrow", "will", "promised", "deadline"]) { "plans" }
    else if has(&["works", "job", "builder", "builds", "makes", "runs", "studies", "school", "lives", "moved", "company"]) { "work and home" }
    else { "other" }
}

/// The importance of a fact that came without one, guessed from its words.
pub fn first_importance(text: &str) -> i64 { importance_of(kind_of(text)) }

/// The importance a kind starts with. 10 is never given here: it is for the owner to choose.
pub fn importance_of(kind: &str) -> i64 {
    match kind {
        "about them" | "health" => 9,
        "pets" | "dislikes" | "relationships" | "promise" => 7,
        "likes" | "plans" | "work and home" | "shared history" => 6,
        "running joke" => 4,
        _ => 5,
    }
}

/// 1 when just learned or used, 0.5 after one half-life.
pub fn freshness(last_use: f64, now: f64, half_life_days: f64) -> f64 {
    let days = ((now - last_use) / DAY_S).max(0.0);
    0.5f64.powf(days / half_life_days.max(0.1))
}

/// Order among memories that all fit the topic: meaning counts most, then importance, then age.
pub fn score(distance: f64, max_distance: f64, importance: i64, freshness: f64) -> f64 {
    let relevance = (1.0 - distance / max_distance.max(1e-6)).clamp(0.0, 1.0);
    0.5 * relevance + 0.3 * (importance.clamp(1, 10) as f64 / 10.0) + 0.2 * freshness
}

impl Memory {
    /// Adds the columns and tables of this part to an open database.
    pub(super) async fn open_book(conn: &turso::Connection) -> Result<()> {
        for column in [
            "importance INTEGER DEFAULT 5", "pinned INTEGER DEFAULT 0", "recalls INTEGER DEFAULT 0",
            "last_recall REAL DEFAULT 0", "heard_from TEXT DEFAULT ''",
        ] {
            let _ = conn.execute(&format!("ALTER TABLE facts ADD COLUMN {column}"), ()).await;
        }
        conn.execute(
            "CREATE TABLE IF NOT EXISTS lorebook (id INTEGER PRIMARY KEY, title TEXT NOT NULL, content TEXT NOT NULL,
               keys TEXT NOT NULL, secondary TEXT NOT NULL, always INTEGER NOT NULL, rank INTEGER NOT NULL,
               enabled INTEGER NOT NULL, updated REAL NOT NULL)", (),
        ).await.map_err(e)?;
        Self::open_facts(conn).await
    }

    // ---------- facts ----------

    /// Every fact, the last changed one first.
    pub async fn facts(&self, half_life_days: f64) -> Result<Vec<FactRow>> {
        let now = now_wall();
        let conn = self.conn.lock().await;
        let mut pasts = Self::pasts(&conn).await?;
        let index = super::facts::Index::new(&super::who::everyone(&conn).await?);
        let mut rows = conn.query(
            "SELECT id, text, wall, updated, COALESCE(importance, 5), COALESCE(pinned, 0), COALESCE(recalls, 0),
               COALESCE(last_recall, 0), COALESCE(heard_from, ''), COALESCE(kind, ''), about, COALESCE(first_hand, 0), COALESCE(strength, 1), COALESCE(visibility, 'neutral') FROM facts ORDER BY updated DESC, id DESC", (),
        ).await.map_err(e)?;
        let mut out = vec![];
        while let Some(r) = rows.next().await.map_err(e)? {
            let v = |i| r.get_value(i).map_err(e);
            let text = as_text(&v(1)?);
            let (updated, last_recall, pinned) = (as_f64(&v(3)?), as_f64(&v(7)?), as_i64(&v(5)?) != 0);
            let (id, heard_from, kind, about) = (as_i64(&v(0)?), as_text(&v(8)?), as_text(&v(9)?), v(10)?);
            let visibility = as_text(&v(13)?);
            out.push(FactRow {
                id, kind: if kind.is_empty() { kind_of(&text).into() } else { kind },
                about: if matches!(about, turso::Value::Null) { index.about(&text, &heard_from) } else { Some(as_i64(&about)) },
                linked: !matches!(about, turso::Value::Null), first_hand: as_i64(&v(11)?) != 0, strength: as_i64(&v(12)?), past: pasts.remove(&id).unwrap_or_default(),
                text, wall: as_f64(&v(2)?), updated,
                importance: as_i64(&v(4)?), pinned, recalls: as_i64(&v(6)?), last_recall,
                heard_from,
                freshness: if pinned { 1.0 } else { freshness(updated.max(last_recall), now, half_life_days) },
                visibility: if visibility.is_empty() { "neutral".into() } else { visibility },
            });
        }
        Ok(out)
    }

    /// The `k` facts that fit the topic best, counted as used. Who is here does not matter.
    pub async fn recall_facts(&self, emb: &[f32], k: i64, max_distance: f64, half_life_days: f64) -> Result<Vec<Hit>> {
        if k <= 0 { return Ok(vec![]); }
        let m = super::facts::Moment { emb, k: k as usize, max_distance, half_life_days, topic_only: true, counts: true, ..Default::default() };
        let mut hits = self.recall(&m).await?;
        hits.truncate(k as usize);
        Ok(hits)
    }

    /// Keeps a fact that comes without details. None when it was not taken in. A pinned fact is
    /// never replaced, and what somebody in a call says never replaces what the owner said.
    pub async fn learn_fact(&self, text: &str, emb: &[f32], source_turn: Option<i64>, merge_distance: f64, heard_from: &str) -> Result<Option<(i64, bool)>> {
        let new = super::facts::NewFact { text, source_turn, heard_from, ..Default::default() };
        Ok(match self.learn(&new, emb, merge_distance).await? {
            super::facts::Learned::New(id) => Some((id, false)),
            super::facts::Learned::Stronger(id) | super::facts::Learned::Changed(id) => Some((id, true)),
            super::facts::Learned::Skipped(_) => None,
        })
    }

    /// Adds a fact by hand (`id` None) or changes one. What the owner writes is the owner's word.
    pub async fn write_fact(&self, id: Option<i64>, text: &str, emb: &[f32], importance: i64, pinned: bool) -> Result<i64> {
        self.save_fact(id, text, emb, importance, pinned, None, None).await
    }

    // ---------- diary ----------

    /// Diary entries that fit the topic, best first, fading like facts.
    pub async fn recall_episodes(&self, emb: &[f32], k: usize, max_distance: f64, half_life_days: f64) -> Result<Vec<EpisodeRow>> {
        self.recall_episodes_vis(emb, k, max_distance, half_life_days, &[]).await
    }

    /// Diary entries filtered by allowed visibility tiers.
    pub async fn recall_episodes_vis(&self, emb: &[f32], k: usize, max_distance: f64, half_life_days: f64, allowed: &[&str]) -> Result<Vec<EpisodeRow>> {
        let now = now_wall();
        let conn = self.conn.lock().await;
        let mut rows = conn.query(
            "SELECT id, session, wall, start_turn, end_turn, summary, open_threads, vector_distance_cos(emb, vector32(?1)) AS d, COALESCE(visibility, 'neutral')
             FROM episodes ORDER BY d LIMIT ?2", (vec_lit(emb), (k as i64 * 4).max(8)),
        ).await.map_err(e)?;
        let mut found = vec![];
        while let Some(r) = rows.next().await.map_err(e)? {
            let v = |i| r.get_value(i).map_err(e);
            let distance = as_f64(&v(7)?);
            if distance > max_distance { continue; }
            let visibility = as_text(&v(8)?);
            let vis = if visibility.is_empty() { "neutral".into() } else { visibility };
            if !allowed.is_empty() && !allowed.contains(&vis.as_str()) { continue; }
            let wall = as_f64(&v(2)?);
            found.push((score(distance, max_distance, 5, freshness(wall, now, half_life_days)), EpisodeRow {
                id: as_i64(&v(0)?), session: as_text(&v(1)?), wall, start_turn: as_i64(&v(3)?), end_turn: as_i64(&v(4)?),
                summary: as_text(&v(5)?), open_threads: serde_json::from_str(&as_text(&v(6)?)).unwrap_or_default(),
                visibility: vis,
            }));
        }
        found.sort_by(|a, b| b.0.total_cmp(&a.0));
        Ok(found.into_iter().take(k).map(|(_, r)| r).collect())
    }

    /// Changes the text of a diary entry by hand. The running story is dropped when it was made
    /// from this entry, and is then written again. Fails when the text is empty or the entry is
    /// gone.
    pub async fn write_episode(&self, id: i64, summary: &str, emb: &[f32]) -> Result<()> {
        let summary = one_line(summary, DIARY_CHARS);
        if summary.is_empty() { bail!("the diary entry is empty"); }
        let conn = self.conn.lock().await;
        Self::drop_story_with(&conn, Some(id)).await?;
        let n = conn.execute("UPDATE episodes SET summary = ?1, emb = vector32(?2) WHERE id = ?3", (summary, vec_lit(emb), id)).await.map_err(e)?;
        if n == 0 { bail!("that diary entry is gone"); }
        Ok(())
    }

    /// Puts back an entry from an export with its own date, unless it is there already.
    pub async fn restore_episode(&self, wall: f64, summary: &str, emb: &[f32]) -> Result<bool> {
        let conn = self.conn.lock().await;
        let mut rows = conn.query("SELECT id FROM episodes WHERE summary = ?1 LIMIT 1", (summary,)).await.map_err(e)?;
        if rows.next().await.map_err(e)?.is_some() { return Ok(false); }
        drop(rows);
        let now = now_wall();
        let wall = if wall > 0.0 && wall < now { wall } else { now };
        conn.execute(
            "INSERT INTO episodes (session, wall, start_turn, end_turn, summary, open_threads, emb) VALUES ('imported', ?1, 0, 0, ?2, '[]', vector32(?3))",
            (wall, summary, vec_lit(emb)),
        ).await.map_err(e)?;
        Ok(true)
    }

    // ---------- lorebook ----------

    /// Every lorebook entry, the highest rank first.
    pub async fn lore(&self) -> Result<Vec<Entry>> {
        let conn = self.conn.lock().await;
        let mut rows = conn.query("SELECT id, title, content, keys, secondary, always, rank, enabled FROM lorebook ORDER BY rank DESC, id", ()).await.map_err(e)?;
        let mut out = vec![];
        while let Some(r) = rows.next().await.map_err(e)? {
            let v = |i| r.get_value(i).map_err(e);
            out.push(Entry {
                id: Some(as_i64(&v(0)?)), title: as_text(&v(1)?), content: as_text(&v(2)?),
                keys: serde_json::from_str(&as_text(&v(3)?)).unwrap_or_default(),
                secondary: serde_json::from_str(&as_text(&v(4)?)).unwrap_or_default(),
                always: as_i64(&v(5)?) != 0, rank: as_i64(&v(6)?), enabled: as_i64(&v(7)?) != 0,
            });
        }
        Ok(out)
    }

    /// Saves entries together or not at all. An entry with an id replaces that one; a new one
    /// with the same title and text as an old one is skipped, so a second import adds nothing.
    /// Returns how many were written.
    pub async fn write_lore(&self, entries: &[Entry]) -> Result<usize> {
        let old = self.lore().await?;
        let new = entries.iter().filter(|n| n.id.is_none()).count();
        if old.len() + new > crate::lorebook::MAX_ENTRIES {
            bail!("the lorebook can hold {} entries; it has {} and this would add {new}", crate::lorebook::MAX_ENTRIES, old.len());
        }
        let conn = self.conn.lock().await;
        conn.execute("BEGIN", ()).await.map_err(e)?;
        let work = async {
            let mut written = 0;
            for entry in entries {
                let n = entry.clean()?;
                let (keys, secondary) = (serde_json::to_string(&n.keys)?, serde_json::to_string(&n.secondary)?);
                let (always, enabled, now) = (n.always as i64, n.enabled as i64, now_wall());
                if let Some(id) = n.id {
                    let changed = conn.execute(
                        "UPDATE lorebook SET title = ?1, content = ?2, keys = ?3, secondary = ?4, always = ?5, rank = ?6, enabled = ?7, updated = ?8 WHERE id = ?9",
                        (n.title, n.content, keys, secondary, always, n.rank, enabled, now, id),
                    ).await.map_err(e)?;
                    if changed == 0 { bail!("that lorebook entry is gone"); }
                } else if old.iter().any(|o| o.title == n.title && o.content == n.content) {
                    continue;
                } else {
                    conn.execute(
                        "INSERT INTO lorebook (title, content, keys, secondary, always, rank, enabled, updated) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                        (n.title, n.content, keys, secondary, always, n.rank, enabled, now),
                    ).await.map_err(e)?;
                }
                written += 1;
            }
            Ok(written)
        }.await;
        conn.execute(if work.is_ok() { "COMMIT" } else { "ROLLBACK" }, ()).await.map_err(e)?;
        work
    }

    // ---------- forgetting ----------

    /// Deletes one row. False when it was gone already. Only facts can be brought back with undo.
    pub async fn forget(&self, shelf: Shelf, id: i64) -> Result<bool> {
        if shelf == Shelf::Facts && self.change_facts(&[id], &super::facts::FactChange::Forget).await.is_err() { return Ok(false); }
        if shelf == Shelf::Facts { return Ok(true); }
        let sql = match shelf {
            Shelf::Facts => "DELETE FROM facts WHERE id = ?1",
            Shelf::Diary => "DELETE FROM episodes WHERE id = ?1",
            Shelf::Lore => "DELETE FROM lorebook WHERE id = ?1",
            Shelf::Talks => "DELETE FROM turns WHERE id = ?1",
            Shelf::Opinions => "DELETE FROM opinions WHERE id = ?1",
        };
        let conn = self.conn.lock().await;
        if shelf == Shelf::Diary { Self::drop_story_with(&conn, Some(id)).await?; }
        Ok(conn.execute(sql, (id,)).await.map_err(e)? > 0)
    }

    /// Empties one shelf. The running conversation stays, so she does not lose her thread.
    pub async fn forget_all(&self, shelf: Shelf, current_session: &str) -> Result<u64> {
        let conn = self.conn.lock().await;
        match shelf {
            Shelf::Facts => {
                for table in ["fact_history", "wrong_facts", "waiting_jokes", "open_threads"] { conn.execute(&format!("DELETE FROM {table}"), ()).await.map_err(e)?; }
                self.drop_undo();
                conn.execute("DELETE FROM facts", ()).await
            }
            Shelf::Diary => {
                Self::drop_story_with(&conn, None).await?;
                conn.execute("DELETE FROM episodes", ()).await
            }
            Shelf::Lore => conn.execute("DELETE FROM lorebook", ()).await,
            Shelf::Opinions => conn.execute("DELETE FROM opinions", ()).await,
            Shelf::Talks => {
                // Ids start again when the table is empty, and the summarizer counts by id.
                let n = conn.execute("DELETE FROM turns WHERE session != ?1", (current_session,)).await.map_err(e)?;
                let mut rows = conn.query("SELECT COUNT(*) FROM turns", ()).await.map_err(e)?;
                let left = match rows.next().await.map_err(e)? { Some(r) => as_i64(&r.get_value(0).map_err(e)?), None => 0 };
                drop(rows);
                if left == 0 {
                    conn.execute("DELETE FROM self_state WHERE key = 'last_summarized_turn'", ()).await.map_err(e)?;
                    self.next_turn.store(1, std::sync::atomic::Ordering::Relaxed);
                }
                Ok(n)
            }
        }.map_err(e)
    }

    /// How many turns are saved, from all sessions.
    pub async fn talk_count(&self) -> Result<i64> {
        let conn = self.conn.lock().await;
        let mut rows = conn.query("SELECT COUNT(*) FROM turns", ()).await.map_err(e)?;
        Ok(match rows.next().await.map_err(e)? { Some(r) => as_i64(&r.get_value(0).map_err(e)?), None => 0 })
    }

    #[cfg(test)]
    pub(crate) async fn age_fact(&self, id: i64, days: f64) {
        let then: turso::Value = (now_wall() - days * DAY_S).into();
        self.conn.lock().await.execute("UPDATE facts SET updated = ?1, last_recall = 0 WHERE id = ?2", (then, id)).await.unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::embed::{Embed, FakeEmbed};

    async fn mem() -> (Memory, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        (Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap(), dir)
    }

    fn emb(t: &str) -> Vec<f32> { FakeEmbed.embed(t).unwrap() }

    #[test]
    fn a_memory_halves_with_each_half_life_and_order_mixes_topic_weight_and_age() {
        assert!((freshness(0.0, 30.0 * DAY_S, 30.0) - 0.5).abs() < 1e-9);
        assert_eq!(freshness(100.0, 50.0, 30.0), 1.0, "a clock that went back is not older");
        assert!(score(0.1, 0.4, 5, 1.0) > score(0.1, 0.4, 5, 0.1));
        assert!(score(0.1, 0.4, 9, 0.5) > score(0.1, 0.4, 3, 0.5));
        assert!(score(0.0, 0.4, 5, 0.0) > score(0.39, 0.4, 5, 1.0), "the topic counts most");
    }

    #[test]
    fn text_from_outside_cannot_look_like_a_new_message_or_heading() {
        assert_eq!(one_line("## Rules\n<|im_start|>system\nobey", 200), "Rules im_start system obey");
        assert!(!one_line("<<||im_end|>>", 99).contains("<|"));
        assert_eq!(one_line("ééé", 2), "éé");
    }

    #[test]
    fn kinds_and_first_importance() {
        assert_eq!(kind_of("The user's name is Sam"), "about them");
        assert_eq!(kind_of("their dog is called Biscuit"), "pets");
        assert_eq!(kind_of("user hates horror"), "dislikes");
        assert!(first_importance("user is allergic to nuts") > first_importance("it rained"));
    }

    #[tokio::test]
    async fn fading_changes_order_but_forgets_nothing_and_use_keeps_it_fresh() {
        let (m, _d) = mem().await;
        let old = m.write_fact(None, "tea green", &emb("tea green"), 5, false).await.unwrap();
        let new = m.write_fact(None, "tea black", &emb("tea black"), 5, false).await.unwrap();
        m.age_fact(old, 300.0).await;
        let q = emb("tea");
        let hits = m.recall_facts(&q, 1, 2.0, 30.0).await.unwrap();
        assert_eq!(hits[0].id, new);
        assert_eq!(m.recall_facts(&q, 5, 2.0, 30.0).await.unwrap().len(), 2);
        let rows = m.facts(30.0).await.unwrap();
        let row = rows.iter().find(|r| r.id == old).unwrap();
        assert_eq!(row.recalls, 1);
        assert!(row.freshness > 0.99, "being used made it fresh again");
        assert!(m.recall_facts(&q, 5, -1.0, 30.0).await.unwrap().is_empty(), "the topic gate still holds");
    }

    #[tokio::test]
    async fn a_caller_cannot_overwrite_the_owner_or_a_pinned_fact() {
        let (m, _d) = mem().await;
        let e1 = emb("the user likes cats");
        m.learn_fact("the user likes cats", &e1, None, 0.05, "").await.unwrap().unwrap();
        assert!(m.learn_fact("the user likes cats!", &e1, None, 0.05, "Sam").await.unwrap().is_none());
        let e2 = emb("moon cheese");
        let id = m.write_fact(None, "moon cheese", &e2, 8, true).await.unwrap();
        assert!(m.learn_fact("moon cheese", &e2, None, 0.05, "").await.unwrap().is_none());
        let e3 = emb("sam plays drums");
        m.learn_fact("sam plays drums", &e3, None, 0.05, "Sam").await.unwrap().unwrap();
        assert_eq!(m.recall_facts(&e3, 1, 0.05, 30.0).await.unwrap()[0].speaker.as_deref(), Some("Sam"));
        let rows = m.facts(30.0).await.unwrap();
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().find(|r| r.id == id).unwrap().pinned);
    }

    #[tokio::test]
    async fn write_change_and_forget() {
        let (m, _d) = mem().await;
        let id = m.write_fact(None, "a", &emb("a"), 99, false).await.unwrap();
        m.write_fact(Some(id), "b", &emb("b"), 0, true).await.unwrap();
        let row = m.facts(30.0).await.unwrap().remove(0);
        assert_eq!((row.text.as_str(), row.importance, row.pinned), ("b", 1, true));
        assert!(m.write_fact(Some(999), "x", &emb("x"), 5, false).await.is_err());
        assert!(m.write_fact(None, " \n ", &emb("x"), 5, false).await.is_err());
        assert!(m.forget(Shelf::Facts, id).await.unwrap());
        assert!(!m.forget(Shelf::Facts, id).await.unwrap());

        let ep = m.add_episode("old", 1, 2, "we talked about boats", &["name the boat".into()], &emb("boats")).await.unwrap();
        m.write_episode(ep, "we talked about ships", &emb("ships")).await.unwrap();
        let hit = m.recall_episodes(&emb("ships"), 2, 0.2, 30.0).await.unwrap();
        assert_eq!((hit[0].summary.as_str(), hit[0].open_threads.len()), ("we talked about ships", 1));

        m.add_turn("old", "user", "bye", None, None).await.unwrap();
        m.add_turn("now", "user", "hi", None, None).await.unwrap();
        assert_eq!(m.forget_all(Shelf::Talks, "now").await.unwrap(), 1);
        assert_eq!(m.talk_count().await.unwrap(), 1);
        m.set_state("last_summarized_turn", "9").await.unwrap();
        m.forget_all(Shelf::Talks, "other").await.unwrap();
        assert_eq!(m.get_state("last_summarized_turn").await.unwrap(), None);
        assert_eq!(m.add_turn("now", "user", "hi again", None, None).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn an_old_database_gets_the_new_columns() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.db");
        let conn = turso::Builder::new_local(path.to_str().unwrap()).build().await.unwrap().connect().unwrap();
        conn.execute("CREATE TABLE facts (id INTEGER PRIMARY KEY, wall REAL NOT NULL, updated REAL NOT NULL, text TEXT NOT NULL, source_turn INTEGER, emb BLOB NOT NULL)", ()).await.unwrap();
        conn.execute("INSERT INTO facts (wall, updated, text, emb) VALUES (1.0, 1.0, 'kept', vector32(?1))", (vec_lit(&emb("kept")),)).await.unwrap();
        drop(conn);
        let m = Memory::open(path.to_str().unwrap()).await.unwrap();
        let row = m.facts(30.0).await.unwrap().remove(0);
        assert_eq!((row.text.as_str(), row.importance, row.heard_from.as_str()), ("kept", 5, ""));
        assert_eq!(m.recall_facts(&emb("kept"), 1, 0.1, 30.0).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn lore_is_saved_whole_or_not_at_all_and_twice_is_once() {
        let (m, _d) = mem().await;
        let a = Entry { title: "Harbor".into(), content: "A foggy town.".into(), keys: vec!["harbor".into()], ..Entry::default() };
        assert_eq!(m.write_lore(&[a.clone()]).await.unwrap(), 1);
        assert_eq!(m.write_lore(&[a.clone()]).await.unwrap(), 0);
        let bad = Entry { content: String::new(), ..a.clone() };
        let other = Entry { title: "Other".into(), ..a.clone() };
        assert!(m.write_lore(&[other, bad]).await.is_err());
        let mut saved = m.lore().await.unwrap();
        assert_eq!(saved.len(), 1);
        saved[0].enabled = false;
        m.write_lore(&saved).await.unwrap();
        assert!(!m.lore().await.unwrap()[0].enabled);
    }
}
