//! Changes by the owner that touch several rows happen whole or not at all, and the last ones
//! can be undone. What was there before is kept only in RAM: after a restart, forgotten is
//! really forgotten.

use super::{e, now_wall, Memory};
use anyhow::{bail, Result};
use std::collections::BTreeSet;
use turso::{Connection, Value};

/// How many changes can be undone. The oldest goes first.
const KEPT: usize = 20;

/// Table, columns, and the column a change is found by. A change saves and restores whole rows. The
/// order matters: [`Scope::of`] picks the ids by position.
const TABLES: [(&str, &str, &str); 7] = [
    ("facts", "id, wall, updated, text, source_turn, emb, importance, pinned, heard_from, kind, about, first_hand, strength, visibility, recalls, last_recall", "id"),
    ("fact_history", "id, fact, fact_wall, text, heard_from, wall, until, why", "fact"),
    ("wrong_facts", "id, text, about, wall, emb", "id"),
    ("subjects", "id, kind, name, created, updated", "id"),
    ("subject_names", "key, subject, name, how", "subject"),
    ("open_threads", "id, subject, text, kind, wall, due, until", "subject"),
    ("waiting_jokes", "id, text, about, session, wall, heard_from, emb", "about"),
];
/// How many of the last columns of `facts` only count uses. They do not stop an undo.
const USE_COLUMNS: usize = 2;

/// The rows a change may touch. Ids of rows it creates are added while it runs.
#[derive(Debug, Clone, Default)]
pub(super) struct Scope { pub facts: BTreeSet<i64>, pub wrong: BTreeSet<i64>, pub who: BTreeSet<i64> }

impl Scope {
    pub fn facts(ids: &[i64]) -> Self { Self { facts: ids.iter().copied().collect(), ..Self::default() } }
    /// The ids that belong to a table, by its position in [`TABLES`].
    fn of(&self, table: usize) -> &BTreeSet<i64> { match table { 0 | 1 => &self.facts, 2 => &self.wrong, _ => &self.who } }
}

/// For each table in [`TABLES`], its rows, each a list of values.
type Rows = Vec<Vec<Vec<Value>>>;

/// A change that can be taken back. At most 20 are kept, and only in RAM.
pub struct Undo {
    /// What was done, in words for the owner.
    pub label: String,
    pub wall: f64,
    scope: Scope,
    before: Rows,
    after: Rows,
    /// Caller notes that went with it; whoever undoes this puts them back.
    pub callers: Vec<(String, serde_json::Value)>,
}

/// A change that is running. Without [`Memory::end`] it does not count.
pub(super) struct Tx { before: Rows, pub scope: Scope }

fn list(ids: &BTreeSet<i64>) -> String { ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",") }

/// Reads the rows a change may touch, as they are now.
async fn capture(conn: &Connection, scope: &Scope) -> Result<Rows> {
    let mut out = vec![];
    for (i, (table, columns, by)) in TABLES.iter().enumerate() {
        let mut found = vec![];
        if !scope.of(i).is_empty() {
            let mut rows = conn.query(&format!("SELECT {columns} FROM {table} WHERE {by} IN ({}) ORDER BY 1", list(scope.of(i))), ()).await.map_err(e)?;
            while let Some(r) = rows.next().await.map_err(e)? {
                found.push((0..columns.split(", ").count()).map(|c| r.get_value(c).map_err(e)).collect::<Result<Vec<_>>>()?);
            }
        }
        out.push(found);
    }
    Ok(out)
}

/// Being recalled in the meantime is not a change.
fn same(a: &Rows, b: &Rows) -> bool {
    let core = |rows: &Rows, i: usize| rows[i].iter().map(|r| r[..r.len() - if i == 0 { USE_COLUMNS } else { 0 }].to_vec()).collect::<Vec<_>>();
    (0..TABLES.len()).all(|i| core(a, i) == core(b, i))
}

impl Memory {
    /// Starts a transaction and notes what the rows were. Every `begin` needs an [`Self::end`], or
    /// the database stays in the transaction.
    pub(super) async fn begin(conn: &Connection, scope: Scope) -> Result<Tx> {
        conn.execute("BEGIN", ()).await.map_err(e)?;
        match capture(conn, &scope).await {
            Ok(before) => Ok(Tx { before, scope }),
            Err(err) => { let _ = conn.execute("ROLLBACK", ()).await; Err(err) }
        }
    }

    /// Commits the work, or rolls it back when it failed. A change that made a difference can be
    /// undone from now on, under `label`.
    pub(super) async fn end<T>(&self, conn: &Connection, tx: Tx, label: String, work: Result<T>) -> Result<T> {
        let done = match work {
            Ok(v) => capture(conn, &tx.scope).await.map(|after| (v, after)),
            Err(err) => Err(err),
        };
        match done {
            Ok((v, after)) => {
                conn.execute("COMMIT", ()).await.map_err(e)?;
                if !same(&tx.before, &after) {
                    let mut undo = self.undo.lock().unwrap();
                    if undo.len() == KEPT { undo.remove(0); }
                    undo.push(Undo { label, wall: now_wall(), scope: tx.scope, before: tx.before, after, callers: vec![] });
                }
                Ok(v)
            }
            Err(err) => { let _ = conn.execute("ROLLBACK", ()).await; Err(err) }
        }
    }

    /// Ties removed caller notes to the last change.
    pub fn undo_with(&self, callers: Vec<(String, serde_json::Value)>) {
        if let Some(last) = self.undo.lock().unwrap().last_mut() { last.callers = callers; }
    }

    /// What the next undo takes back, and when that was done.
    pub fn undo_label(&self) -> Option<(String, f64)> { self.undo.lock().unwrap().last().map(|u| (u.label.clone(), u.wall)) }

    /// Nothing that was forgotten for good may come back.
    pub(super) fn drop_undo(&self) { self.undo.lock().unwrap().clear(); }

    /// Takes the last change back. Refuses when something in it has changed since. The change is
    /// off the list either way, so a refused one cannot be tried again.
    pub async fn undo_last(&self) -> Result<Undo> {
        let conn = self.conn.lock().await;
        let Some(u) = self.undo.lock().unwrap().pop() else { bail!("there is nothing to undo") };
        conn.execute("BEGIN", ()).await.map_err(e)?;
        let work = async {
            if !same(&capture(&conn, &u.scope).await?, &u.after) { bail!("\"{}\" cannot be undone, because Nova has changed the same memory since", u.label); }
            for (i, (table, columns, by)) in TABLES.iter().enumerate() {
                if u.scope.of(i).is_empty() { continue; }
                conn.execute(&format!("DELETE FROM {table} WHERE {by} IN ({})", list(u.scope.of(i))), ()).await.map_err(e)?;
                let marks = (1..=columns.split(", ").count()).map(|n| format!("?{n}")).collect::<Vec<_>>().join(", ");
                for row in &u.before[i] {
                    conn.execute(&format!("INSERT INTO {table} ({columns}) VALUES ({marks})"), row.clone()).await
                        .map_err(|_| anyhow::anyhow!("\"{}\" cannot be undone, because its name or place is in use again", u.label))?;
                }
            }
            Ok(())
        }.await;
        conn.execute(if work.is_ok() { "COMMIT" } else { "ROLLBACK" }, ()).await.map_err(e)?;
        work.map(|_| u)
    }
}
