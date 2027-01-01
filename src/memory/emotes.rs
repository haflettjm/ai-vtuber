//! What people made of her emotes, one row per response. Rows hold words from closed lists and
//! numbers only: never what someone said, and never who. Fading with time is worked out when they
//! are read, so rows of a certain time can still be taken out.

use super::{as_f64, as_text, e, Memory};
use crate::emotes::Row;
use anyhow::Result;

pub(super) const TABLE: &str = "CREATE TABLE IF NOT EXISTS emote_responses (id INTEGER PRIMARY KEY, wall REAL NOT NULL, emote TEXT NOT NULL,
   moment TEXT NOT NULL, who TEXT NOT NULL, response TEXT NOT NULL, about TEXT NOT NULL, amount REAL NOT NULL)";

impl Memory {
    /// Saves the rows together or not at all.
    pub(crate) async fn add_emote_rows(&self, rows: &[Row]) -> Result<()> {
        if rows.is_empty() { return Ok(()); }
        let conn = self.conn.lock().await;
        conn.execute("BEGIN", ()).await.map_err(e)?;
        for r in rows {
            let done = conn.execute(
                "INSERT INTO emote_responses (wall, emote, moment, who, response, about, amount) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                (r.wall, r.emote.as_str(), r.moment.key(), r.who.key(), r.what.key(), r.about.key(), r.n),
            ).await;
            if let Err(err) = done { let _ = conn.execute("ROLLBACK", ()).await; return Err(e(err)); }
        }
        conn.execute("COMMIT", ()).await.map_err(e)?;
        Ok(())
    }

    /// Rows since `since`, oldest first. Older ones are deleted, and any that this version cannot read are left out.
    pub(crate) async fn emote_rows(&self, since: f64) -> Result<Vec<Row>> {
        let conn = self.conn.lock().await;
        conn.execute("DELETE FROM emote_responses WHERE wall < ?1", (since,)).await.map_err(e)?;
        let mut rows = conn.query("SELECT wall, emote, moment, who, response, about, amount FROM emote_responses ORDER BY id", ()).await.map_err(e)?;
        let mut out = vec![];
        while let Some(r) = rows.next().await.map_err(e)? {
            let at = |i: usize| r.get_value(i).map_err(e);
            let row = Row::read(as_f64(&at(0)?), &as_text(&at(1)?), &as_text(&at(2)?), &as_text(&at(3)?), &as_text(&at(4)?), &as_text(&at(5)?), as_f64(&at(6)?));
            out.extend(row);
        }
        Ok(out)
    }

    /// Deletes the rows from `since` on; 0 deletes all.
    pub(crate) async fn forget_emote_rows(&self, since: f64) -> Result<()> {
        self.conn.lock().await.execute("DELETE FROM emote_responses WHERE wall >= ?1", (since,)).await.map_err(e)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_database_from_before_gets_the_table_and_keeps_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("m.db");
        let old = Memory::open(path.to_str().unwrap()).await.unwrap();
        old.set_state("x", "kept").await.unwrap();
        old.conn.lock().await.execute("DROP TABLE emote_responses", ()).await.unwrap();
        drop(old);
        let new = Memory::open(path.to_str().unwrap()).await.unwrap();
        new.add_emote_rows(&[Row::read(5.0, "gesture:nod", "calm", "owner", "liked", "emote", 1.0).unwrap()]).await.unwrap();
        assert_eq!((new.emote_rows(0.0).await.unwrap().len(), new.get_state("x").await.unwrap().as_deref()), (1, Some("kept")));
    }
}
