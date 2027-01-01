//! Saved turns of every session, one page at a time, for the pages that show the conversation.

use super::*;

/// One saved turn, with what the page needs to show it as it looked live.
#[derive(Debug, Clone, PartialEq)]
pub struct PastTurn {
    pub row: TurnRow,
    /// Nova's lines as JSON. Empty for other people, and for a reply that was cut off early.
    pub script: String,
    /// Whom a turn of Nova answers. `None` when she spoke up on her own.
    pub to: Option<String>,
    /// Where it was said. A turn of Nova is saved without a channel of its own, so it has the one
    /// of the last person who spoke before it in that session.
    pub channel: Option<String>,
}

/// One page of old turns.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HistoryPage {
    /// Oldest first.
    pub turns: Vec<PastTurn>,
    /// Ask for the turns before this id to go further back. `None` at the start of history.
    pub next: Option<i64>,
}

impl Memory {
    /// The newest `limit` turns before the turn `before`, from all sessions.
    pub async fn history(&self, before: Option<i64>, limit: usize) -> Result<HistoryPage> {
        let limit = limit.max(1);
        let conn = self.conn.lock().await;
        // One more than asked for: it tells if there is more, and whom the first turn answers.
        let mut found = conn.query(
            "SELECT id, session, wall, speaker, text, COALESCE(interrupted, 0), COALESCE(speaker_name, ''), COALESCE(channel, 'mic'), COALESCE(script, '')
             FROM turns WHERE id < ?1 ORDER BY id DESC LIMIT ?2",
            (before.unwrap_or(i64::MAX), limit as i64 + 1),
        ).await.map_err(e)?;
        let mut rows: Vec<(TurnRow, String)> = vec![];
        while let Some(r) = found.next().await.map_err(e)? {
            rows.push((Self::turn_row(&r)?, as_text(&r.get_value(8).map_err(e)?)));
        }
        drop(found);
        let more = rows.len() > limit;
        rows.reverse();

        let mut turns: Vec<PastTurn> = vec![];
        let mut heard: Option<(String, String)> = None; // The session, and the channel last heard in it.
        for (i, (row, script)) in rows.iter().enumerate() {
            let ai = row.speaker == "ai";
            if !ai {
                heard = Some((row.session.clone(), row.channel.clone()));
            } else if heard.as_ref().is_none_or(|(session, _)| *session != row.session) {
                let mut last = conn.query(
                    "SELECT COALESCE(channel, 'mic') FROM turns WHERE session = ?1 AND id < ?2 AND speaker != 'ai' ORDER BY id DESC LIMIT 1",
                    (row.session.as_str(), row.id),
                ).await.map_err(e)?;
                let channel = match last.next().await.map_err(e)? { Some(r) => as_text(&r.get_value(0).map_err(e)?), None => String::new() };
                heard = Some((row.session.clone(), channel));
            }
            if more && i == 0 {
                continue;
            }
            let answered = i.checked_sub(1).map(|p| &rows[p].0).filter(|p| ai && p.speaker != "ai" && p.session == row.session);
            turns.push(PastTurn {
                to: answered.map(|p| p.speaker_name.clone()),
                channel: heard.as_ref().map(|(_, c)| c.clone()).filter(|c| !c.is_empty()),
                row: row.clone(),
                script: script.clone(),
            });
        }
        Ok(HistoryPage { next: turns.first().filter(|_| more).map(|t| t.row.id), turns })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn mem() -> (Memory, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        (Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap(), dir)
    }
    fn ids(p: &HistoryPage) -> Vec<i64> {
        p.turns.iter().map(|t| t.row.id).collect()
    }

    #[tokio::test]
    async fn history_pages_go_back_over_sessions_without_gaps_or_repeats() {
        let (m, _dir) = mem().await;
        for i in 1..=7 {
            m.add_turn(if i <= 3 { "monday" } else { "tuesday" }, "user", &format!("turn {i}"), None, None).await.unwrap();
        }
        let newest = m.history(None, 3).await.unwrap();
        assert_eq!((ids(&newest), newest.next), (vec![5, 6, 7], Some(5)), "the newest, oldest first");
        // A turn saved while someone reads back does not move the next page.
        m.add_turn("tuesday", "user", "turn 8", None, None).await.unwrap();
        let middle = m.history(newest.next, 3).await.unwrap();
        assert_eq!((ids(&middle), middle.next), (vec![2, 3, 4], Some(2)));
        assert_eq!(middle.turns.iter().map(|t| t.row.session.as_str()).collect::<Vec<_>>(), ["monday", "monday", "tuesday"]);
        let last = m.history(middle.next, 3).await.unwrap();
        assert_eq!((ids(&last), last.next), (vec![1], None));
        assert_eq!(m.history(Some(1), 3).await.unwrap(), HistoryPage::default(), "nothing before the first");
    }

    #[tokio::test]
    async fn a_page_that_ends_on_the_first_turn_is_the_last_one() {
        let (m, _dir) = mem().await;
        assert_eq!(m.history(None, 5).await.unwrap(), HistoryPage::default());
        for _ in 0..4 {
            m.add_turn("s", "user", "hi", None, None).await.unwrap();
        }
        let all = m.history(None, 4).await.unwrap();
        assert_eq!((all.turns.len(), all.next), (4, None));
        assert_eq!(m.history(None, 3).await.unwrap().next, Some(2));
    }

    #[tokio::test]
    async fn a_reply_knows_whom_it_answers_and_where_also_across_a_page_boundary() {
        let (m, _dir) = mem().await;
        m.add_turn_meta("a", "user", "Sam", "mumble", "hey", None, None, false).await.unwrap(); // 1
        m.add_turn_ext("a", "ai", "hi", Some("{}"), None, false).await.unwrap(); // 2, answers Sam
        m.add_turn_ext("a", "ai", "so anyway", None, None, true).await.unwrap(); // 3, on her own
        m.add_turn_ext("b", "ai", "anyone here", None, None, false).await.unwrap(); // 4, nobody spoke yet
        let page = m.history(None, 3).await.unwrap();
        let seen: Vec<_> = page.turns.iter().map(|t| (t.row.id, t.to.as_deref(), t.channel.as_deref(), t.row.interrupted)).collect();
        assert_eq!(seen, [(2, Some("Sam"), Some("mumble"), false), (3, None, Some("mumble"), true), (4, None, None, false)]);
        assert_eq!(page.turns[0].script, "{}");
        let alone = m.history(Some(4), 1).await.unwrap();
        assert_eq!((alone.turns[0].to.as_deref(), alone.turns[0].channel.as_deref()), (None, Some("mumble")), "looked up before the page");
    }
}
