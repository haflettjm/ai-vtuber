//! Full database memory wipe ("Start fresh") while keeping avatar and persona settings.

use super::{e, Memory};
use anyhow::Result;
use serde_json::json;
use std::sync::atomic::Ordering;

const WIPE_TABLES: &[&str] = &[
    "turns",
    "facts",
    "fact_history",
    "wrong_facts",
    "open_threads",
    "waiting_jokes",
    "episodes",
    "opinions",
    "goals",
    "action_log",
    "subjects",
    "subject_names",
    "skill_lessons",
    "emote_responses",
    "visual_cache",
];

impl Memory {
    /// Removes a single key from `self_state`.
    pub async fn delete_state(&self, key: &str) -> Result<()> {
        let conn = self.conn.lock().await;
        conn.execute("DELETE FROM self_state WHERE key = ?1", (key,))
            .await
            .map_err(e)?;
        Ok(())
    }

    /// Deletes all remembered rows in one transaction, resets turn numbering and undo history,
    /// and clears the optional remote Turso HTTP sidecar if configured.
    pub async fn wipe_all_memories(
        &self,
        keep_lore: bool,
        wipe_voiceprints: bool,
    ) -> Result<serde_json::Value> {
        let conn = self.conn.lock().await;
        conn.execute("BEGIN", ()).await.map_err(e)?;

        let mut wiped: Result<()> = Ok(());
        for table in WIPE_TABLES {
            if let Err(err) = conn.execute(&format!("DELETE FROM {table}"), ()).await {
                wiped = Err(e(err));
                break;
            }
        }
        if wiped.is_ok() {
            let rag_sqls: &[&str] = if keep_lore {
                &[
                    "DELETE FROM rag_chunks WHERE source != 'lorebook'",
                    "DELETE FROM rag_documents WHERE source != 'lorebook'",
                ]
            } else {
                &[
                    "DELETE FROM lorebook",
                    "DELETE FROM rag_chunks",
                    "DELETE FROM rag_documents",
                ]
            };
            for sql in rag_sqls {
                if let Err(err) = conn.execute(sql, ()).await {
                    wiped = Err(e(err));
                    break;
                }
            }
        }
        if wiped.is_ok() && wipe_voiceprints {
            if let Err(err) = conn.execute("DELETE FROM speakers", ()).await {
                wiped = Err(e(err));
            }
        }
        if wiped.is_ok() {
            if let Err(err) = conn
                .execute(
                    "DELETE FROM self_state WHERE key NOT IN ('avatar', 'persona_mode')",
                    (),
                )
                .await
            {
                wiped = Err(e(err));
            }
        }

        if let Err(err) = wiped {
            let _ = conn.execute("ROLLBACK", ()).await;
            return Err(err);
        }
        conn.execute("COMMIT", ()).await.map_err(e)?;
        drop(conn);

        self.next_turn.store(1, Ordering::SeqCst);
        self.undo.lock().unwrap().clear();

        let remote_cleared = if let Some(remote) = &self.turso_http {
            let mut ok = remote.execute("DELETE FROM visual_cache", vec![]).await.is_ok();
            let (chunks_sql, docs_sql) = if keep_lore {
                (
                    "DELETE FROM rag_chunks WHERE source != 'lorebook'",
                    "DELETE FROM rag_documents WHERE source != 'lorebook'",
                )
            } else {
                ("DELETE FROM rag_chunks", "DELETE FROM rag_documents")
            };
            ok &= remote.execute(chunks_sql, vec![]).await.is_ok();
            ok &= remote.execute(docs_sql, vec![]).await.is_ok();
            ok
        } else {
            false
        };

        Ok(json!({
            "local_cleared": true,
            "remote_cleared": remote_cleared,
            "keep_lore": keep_lore,
            "wipe_voiceprints": wipe_voiceprints,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::embed::{Embed, FakeEmbed};

    fn emb(s: &str) -> Vec<f32> {
        FakeEmbed.embed(s).unwrap()
    }

    #[tokio::test]
    async fn wipe_all_memories_clears_everything_and_resets_turn_counter() {
        let dir = tempfile::tempdir().unwrap();
        let mem = Memory::open(dir.path().join("m.db").to_str().unwrap())
            .await
            .unwrap();

        mem.add_turn("s1", "user", "hello", None, None).await.unwrap();
        mem.write_fact(None, "likes coffee", &emb("likes coffee"), 5, false)
            .await
            .unwrap();
        mem.add_episode("s1", 1, 1, "talked about coffee", &[], &emb("coffee"))
            .await
            .unwrap();
        mem.upsert_opinion("coffee", "likes it", 0.6, 0.8, "tastes good", None, &emb("coffee"))
            .await
            .unwrap();
        mem.set_state("story", "once upon a time").await.unwrap();
        mem.set_state("board", "{}").await.unwrap();
        mem.set_state("persona_mode", "chill").await.unwrap();

        let summary = mem.wipe_all_memories(false, false).await.unwrap();
        assert_eq!(summary["local_cleared"], true);
        assert_eq!(summary["remote_cleared"], false);
        assert_eq!(mem.talk_count().await.unwrap(), 0);
        assert_eq!(mem.fact_count().await.unwrap(), 0);
        assert!(mem.recent_episodes("", 10).await.unwrap().is_empty());
        assert!(mem.recent_opinions(10).await.unwrap().is_empty());
        assert_eq!(mem.get_state("story").await.unwrap(), None);
        assert_eq!(mem.get_state("board").await.unwrap(), None);
        assert_eq!(mem.get_state("persona_mode").await.unwrap().as_deref(), Some("chill"));
        assert_eq!(mem.next_turn.load(Ordering::SeqCst), 1);
    }
}
