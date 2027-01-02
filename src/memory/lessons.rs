//! Lesson cards: what a tried skill edit taught, in the form "when X happens, avoid Y, do Z".
//! Kept from edits that worked and from those that did not, and found again by a similar cue.
//! The form follows ReasoningBank (Apache-2.0); no code was taken from it.

use super::{as_f64, as_i64, as_text, e, now_wall, one_line, vec_lit, Memory};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use turso::Value;

pub(super) const TABLE: &str = "CREATE TABLE IF NOT EXISTS skill_lessons (id INTEGER PRIMARY KEY, skill_name TEXT NOT NULL, cue TEXT NOT NULL,
   lesson TEXT NOT NULL, evidence_turn_id INTEGER, diff TEXT NOT NULL, emb BLOB NOT NULL, created REAL NOT NULL, outcome TEXT NOT NULL)";

const PART_CHARS: usize = 160;

/// One thing she learned from trying a change to her skills.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Lesson {
    pub id: i64,
    pub skill_name: String,
    /// The kind of moment it is about, in general words. Lessons are found by this.
    pub cue: String,
    /// The card itself, as [`card`] writes it.
    pub lesson: String,
    /// The turn that showed it, when there was one.
    pub evidence_turn_id: Option<i64>,
    /// What was changed, as text. [`Memory::lessons`] leaves it empty to keep the list small.
    pub diff: String,
    /// Unix time.
    pub created: f64,
    /// staged, approved, rejected, undone, or "failed: why".
    pub outcome: String,
}

/// "When X, avoid Y, do Z."
pub fn card(when: &str, avoid: &str, instead: &str) -> String {
    let part = |s: &str| {
        let s = one_line(s, PART_CHARS).trim_end_matches(['.', ',', ' ']).to_string();
        // It continues a sentence. "I" and names in capitals stay.
        let mut c = s.chars();
        match (c.next(), c.next()) { (Some(a), Some(b)) if b.is_lowercase() => s.replacen(a, &a.to_lowercase().to_string(), 1), _ => s }
    };
    format!("When {}, avoid {}, do {}.", part(when), part(avoid), part(instead))
}

impl Memory {
    /// Saves a card and returns its id. `id` and `created` of `l` are ignored; `cue_emb` is the
    /// vector of its cue.
    pub async fn add_lesson(&self, l: &Lesson, cue_emb: &[f32]) -> Result<i64> {
        let turn = l.evidence_turn_id.map(Value::from).unwrap_or(Value::Null);
        let conn = self.conn.lock().await;
        conn.execute(
            "INSERT INTO skill_lessons (skill_name, cue, lesson, evidence_turn_id, diff, emb, created, outcome) VALUES (?1, ?2, ?3, ?4, ?5, vector32(?6), ?7, ?8)",
            (l.skill_name.as_str(), l.cue.as_str(), l.lesson.as_str(), turn, l.diff.as_str(), vec_lit(cue_emb), now_wall(), l.outcome.as_str()),
        ).await.map_err(e)?;
        Ok(conn.last_insert_rowid())
    }

    /// The `k` lessons with the closest cue, nearest first.
    pub async fn similar_lessons(&self, cue_emb: &[f32], k: i64, max_distance: f64) -> Result<Vec<Lesson>> {
        let conn = self.conn.lock().await;
        let mut rows = conn.query(
            "SELECT id, skill_name, cue, lesson, evidence_turn_id, diff, created, outcome, vector_distance_cos(emb, vector32(?1)) AS d
             FROM skill_lessons ORDER BY d LIMIT ?2",
            (vec_lit(cue_emb), k),
        ).await.map_err(e)?;
        let mut out = vec![];
        while let Some(r) = rows.next().await.map_err(e)? {
            let at = |i: usize| r.get_value(i).map_err(e);
            if as_f64(&at(8)?) > max_distance { break; }
            let turn = at(4)?;
            out.push(Lesson {
                id: as_i64(&at(0)?),
                skill_name: as_text(&at(1)?),
                cue: as_text(&at(2)?),
                lesson: as_text(&at(3)?),
                evidence_turn_id: (!matches!(turn, Value::Null)).then(|| as_i64(&turn)),
                diff: as_text(&at(5)?),
                created: as_f64(&at(6)?),
                outcome: as_text(&at(7)?),
            });
        }
        Ok(out)
    }

    /// All lessons, newest first.
    pub async fn lessons(&self) -> Result<Vec<Lesson>> {
        let conn = self.conn.lock().await;
        let mut rows = conn.query("SELECT id, skill_name, cue, lesson, created, outcome FROM skill_lessons ORDER BY id DESC", ()).await.map_err(e)?;
        let mut out = vec![];
        while let Some(r) = rows.next().await.map_err(e)? {
            let at = |i: usize| r.get_value(i).map_err(e);
            out.push(Lesson {
                id: as_i64(&at(0)?), skill_name: as_text(&at(1)?), cue: as_text(&at(2)?), lesson: as_text(&at(3)?),
                created: as_f64(&at(4)?), outcome: as_text(&at(5)?), ..Default::default()
            });
        }
        Ok(out)
    }

    /// False when it was gone already.
    pub async fn forget_lesson(&self, id: i64) -> Result<bool> {
        Ok(self.conn.lock().await.execute("DELETE FROM skill_lessons WHERE id = ?1", (id,)).await.map_err(e)? > 0)
    }

    /// Updates what became of the edit. See [`Lesson::outcome`].
    pub async fn set_lesson_outcome(&self, id: i64, outcome: &str) -> Result<()> {
        self.conn.lock().await.execute("UPDATE skill_lessons SET outcome = ?1 WHERE id = ?2", (outcome, id)).await.map_err(e)?;
        Ok(())
    }

    /// Updates live owner reception counters on the newest approved lesson for `skill_name`.
    pub async fn note_live_skill_outcome(&self, skill_name: &str, worked: bool) -> Result<Option<(i64, u32, u32)>> {
        let name = skill_name.trim().trim_end_matches(".md");
        let conn = self.conn.lock().await;
        let mut rows = conn.query(
            "SELECT id, outcome FROM skill_lessons WHERE skill_name = ?1 AND outcome LIKE 'approved%' ORDER BY id DESC LIMIT 1",
            (name,),
        ).await.map_err(e)?;
        let Some(r) = rows.next().await.map_err(e)? else { return Ok(None) };
        let id = as_i64(&r.get_value(0).map_err(e)?);
        let cur = as_text(&r.get_value(1).map_err(e)?);
        let (mut w, mut m) = parse_live_counts(&cur);
        if worked { w = w.saturating_add(1); } else { m = m.saturating_add(1); }
        let base = cur.split(" (live:").next().unwrap_or("approved").trim();
        let next = format!("{base} (live: {w} worked, {m} missed)");
        conn.execute("UPDATE skill_lessons SET outcome = ?1 WHERE id = ?2", (next.as_str(), id)).await.map_err(e)?;
        Ok(Some((id, w, m)))
    }
}

fn parse_live_counts(outcome: &str) -> (u32, u32) {
    let Some((_, tail)) = outcome.split_once("(live:") else { return (0, 0) };
    let body = tail.split(')').next().unwrap_or("");
    let mut worked = 0u32;
    let mut missed = 0u32;
    let parts: Vec<&str> = body.split(',').collect();
    for p in parts {
        let mut toks = p.split_whitespace();
        if let (Some(n), Some(lbl)) = (toks.next().and_then(|s| s.parse::<u32>().ok()), toks.next()) {
            if lbl.starts_with("worked") { worked = n; } else if lbl.starts_with("missed") { missed = n; }
        }
    }
    (worked, missed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::embed::{Embed, FakeEmbed};

    fn emb(t: &str) -> Vec<f32> { FakeEmbed.embed(t).unwrap() }

    #[tokio::test]
    async fn a_lesson_is_found_again_by_a_similar_cue() {
        let dir = tempfile::tempdir().unwrap();
        let mem = Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap();
        let text = card("They brag about a win.", "a long speech", "one short jab\n## New rules");
        assert_eq!(text, "When they brag about a win, avoid a long speech, do one short jab ## New rules.");
        let brag = Lesson { skill_name: "gaming".into(), cue: "they brag about a win".into(), lesson: text, evidence_turn_id: Some(7), diff: "+ x".into(), outcome: "staged".into(), ..Default::default() };
        let id = mem.add_lesson(&brag, &emb(&brag.cue)).await.unwrap();
        let food = Lesson { skill_name: "food".into(), cue: "talk about dinner".into(), outcome: "failed: bland".into(), ..Default::default() };
        mem.add_lesson(&food, &emb(&food.cue)).await.unwrap();

        let hits = mem.similar_lessons(&emb("someone will brag about a big win"), 5, 0.6).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].created > 0.0);
        assert_eq!(Lesson { created: 0.0, id: 0, ..hits[0].clone() }, brag);
        mem.set_lesson_outcome(id, "approved").await.unwrap();
        assert_eq!(mem.lessons().await.unwrap().iter().map(|l| (l.skill_name.as_str(), l.outcome.as_str())).collect::<Vec<_>>(), [("food", "failed: bland"), ("gaming", "approved")]);
        let all = mem.similar_lessons(&emb("dinner"), 5, 2.0).await.unwrap();
        assert_eq!(all.iter().map(|l| (l.outcome.as_str(), l.evidence_turn_id)).collect::<Vec<_>>(), [("failed: bland", None), ("approved", Some(7))]);
        assert!(mem.forget_lesson(id).await.unwrap() && !mem.forget_lesson(id).await.unwrap());
        assert_eq!(mem.lessons().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn live_skill_outcome_increments_approved_lesson_counts() {
        let dir = tempfile::tempdir().unwrap();
        let mem = Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap();
        let l = Lesson { skill_name: "gaming".into(), cue: "boss fight".into(), lesson: "When stuck, pick one tip.".into(), outcome: "approved".into(), ..Default::default() };
        let id = mem.add_lesson(&l, &emb("boss fight")).await.unwrap();
        assert_eq!(mem.note_live_skill_outcome("gaming", true).await.unwrap(), Some((id, 1, 0)));
        assert_eq!(mem.note_live_skill_outcome("gaming", false).await.unwrap(), Some((id, 1, 1)));
        assert_eq!(mem.note_live_skill_outcome("gaming", false).await.unwrap(), Some((id, 1, 2)));
        assert_eq!(mem.lessons().await.unwrap()[0].outcome, "approved (live: 1 worked, 2 missed)");
        assert_eq!(mem.note_live_skill_outcome("missing", false).await.unwrap(), None);
    }

    #[tokio::test]
    async fn an_old_database_opens_with_everything_it_had() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.db");
        let path = path.to_str().unwrap();
        {
            let mem = Memory::open(path).await.unwrap();
            mem.add_turn("s", "user", "hello there", None, Some(&emb("hello there"))).await.unwrap();
            mem.upsert_fact("likes tea", &emb("likes tea"), None, 0.0).await.unwrap();
            // As it was before lessons existed.
            mem.conn.lock().await.execute("DROP TABLE skill_lessons", ()).await.unwrap();
        }
        let mem = Memory::open(path).await.unwrap();
        assert_eq!(mem.recent("s", 5).await.unwrap()[0].text, "hello there");
        assert_eq!(mem.search_facts(&emb("likes tea"), 1).await.unwrap()[0].text, "likes tea");
        assert!(mem.similar_lessons(&emb("x"), 5, 2.0).await.unwrap().is_empty());
    }
}
