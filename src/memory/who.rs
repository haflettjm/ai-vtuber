//! Who and what she knows: people, things, places and groups, with the names they go by. A
//! person can have several names (nicknames, spellings the speech recognition made up) and is
//! tied to the name they use in a call. None of this gives anyone rights.

use super::words::{name_key, plain_line, sound_key};
use super::{as_f64, as_i64, as_text, e, now_wall, one_line, Memory};
use anyhow::{bail, Result};
use serde::Serialize;
use turso::Connection;

/// What an entry can be. There is one `self`, which is Nova.
pub const WHO_KINDS: [&str; 5] = ["person", "thing", "place", "group", "self"];
/// The longest a name can be, in characters.
pub const NAME_CHARS: usize = 40;
/// No new entries are made above this, so that a long call cannot fill the list.
const MAX_WHO: usize = 1000;
/// The account of her owner. Callers have `mumble:<name>`.
pub const OWNER: &str = "owner";

pub(super) const TABLES: [&str; 2] = [
    "CREATE TABLE IF NOT EXISTS subjects (id INTEGER PRIMARY KEY, kind TEXT NOT NULL, name TEXT NOT NULL, created REAL NOT NULL, updated REAL NOT NULL)",
    // `how`: name, nickname, misheard or account.
    "CREATE TABLE IF NOT EXISTS subject_names (key TEXT PRIMARY KEY, subject INTEGER NOT NULL, name TEXT NOT NULL, how TEXT NOT NULL)",
];

/// A person, thing, place or group she knows.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Who {
    pub id: i64,
    /// One of [`WHO_KINDS`].
    pub kind: String,
    pub name: String,
    pub created: f64,
    /// Other names, with how she got them: nickname or misheard.
    pub names: Vec<(String, String)>,
    /// How they are known in calls, or "owner".
    pub accounts: Vec<String>,
}

impl Who {
    /// Every name as [`name_key`], for comparing. The main name comes first.
    pub fn keys(&self) -> Vec<String> {
        std::iter::once(name_key(&self.name)).chain(self.names.iter().map(|n| name_key(&n.0))).filter(|k| !k.is_empty()).collect()
    }
    /// This is the owner: the entry with the account that only the owner has.
    pub fn is_owner(&self) -> bool { self.accounts.iter().any(|a| a == OWNER) }
    /// An empty account belongs to nobody.
    pub fn has_account(&self, account: &str) -> bool { !account.is_empty() && self.accounts.iter().any(|a| a == account) }
}

/// A name that can be kept, or None for "someone", "everyone" and the like.
pub fn usable_name(raw: &str) -> Option<String> {
    let name = plain_line(raw, 200);
    let name = name.trim_matches(|c: char| !c.is_alphanumeric()).to_string();
    let key = name_key(&name);
    let vague = ["", "someone", "somebody", "everyone", "everybody", "anyone", "nobody", "they", "them", "he", "she", "him", "her", "it", "we", "us", "you", "people", "callers", "caller", "viewer", "viewers",
        "guest", "owner", "other voice", "unknown", "stranger", "friend", "call", "voice call", "chat", "none", "null", "n a", "person", "thing", "place", "group"];
    if vague.contains(&key.as_str()) || key.contains(" and ") || name.chars().count() > NAME_CHARS || key.split(' ').count() > 5 || crate::callers::has_slur(&name) { return None; }
    Some(name)
}

/// Every entry with its names and accounts, by id.
pub(super) async fn everyone(conn: &Connection) -> Result<Vec<Who>> {
    let mut rows = conn.query("SELECT id, kind, name, created FROM subjects ORDER BY id", ()).await.map_err(e)?;
    let mut out: Vec<Who> = vec![];
    while let Some(r) = rows.next().await.map_err(e)? {
        let v = |i| r.get_value(i).map_err(e);
        out.push(Who { id: as_i64(&v(0)?), kind: as_text(&v(1)?), name: as_text(&v(2)?), created: as_f64(&v(3)?), names: vec![], accounts: vec![] });
    }
    drop(rows);
    let mut rows = conn.query("SELECT subject, key, name, how FROM subject_names ORDER BY key", ()).await.map_err(e)?;
    while let Some(r) = rows.next().await.map_err(e)? {
        let v = |i| r.get_value(i).map_err(e);
        let id = as_i64(&v(0)?);
        let Ok(at) = out.binary_search_by_key(&id, |w| w.id) else { continue };
        let (key, name, how) = (as_text(&v(1)?), as_text(&v(2)?), as_text(&v(3)?));
        match how.as_str() { "account" => out[at].accounts.push(key), "name" => {} _ => out[at].names.push((name, how)) }
    }
    Ok(out)
}

/// Adds a name or account. Fails when the key is taken: a name belongs to one entry only.
pub(super) async fn add_name(conn: &Connection, id: i64, key: &str, name: &str, how: &str) -> Result<()> {
    conn.execute("INSERT INTO subject_names (key, subject, name, how) VALUES (?1, ?2, ?3, ?4)", (key, id, name, how)).await.map_err(e)?;
    Ok(())
}

/// Makes an entry with its first name. An unknown kind becomes `thing`.
pub(super) async fn create(conn: &Connection, kind: &str, name: &str) -> Result<i64> {
    let kind = if WHO_KINDS.contains(&kind) { kind } else { "thing" };
    conn.execute("INSERT INTO subjects (kind, name, created, updated) VALUES (?1, ?2, ?3, ?3)", (kind, name, now_wall())).await.map_err(e)?;
    let id = conn.last_insert_rowid();
    add_name(conn, id, &name_key(name), name, "name").await?;
    Ok(id)
}

/// Finds whom a name means, and whether it was only a misheard one. `present`: people who are
/// here; only their names are matched by sound.
pub fn find<'a>(all: &'a [Who], name: &str, present: &[String]) -> Option<(&'a Who, bool)> {
    let key = name_key(name);
    if key.is_empty() { return None; }
    if let Some(w) = all.iter().find(|w| w.keys().contains(&key)) { return Some((w, false)); }
    let sound = sound_key(name);
    if sound.chars().count() < 3 { return None; }
    let mut near = all.iter().filter(|w| w.kind == "person" && sound_key(&w.name) == sound && present.iter().any(|p| w.keys().contains(&name_key(p))));
    match (near.next(), near.next()) { (Some(w), None) => Some((w, true)), _ => None }
}

impl Memory {
    /// Everyone and everything she knows, the oldest first.
    pub async fn who(&self) -> Result<Vec<Who>> { everyone(&*self.conn.lock().await).await }

    /// The entry for someone she hears, made on first sight. `account` is how the call knows
    /// them. None when the name belongs to someone else already or cannot be kept.
    pub async fn meet(&self, account: &str, name: &str) -> Result<Option<i64>> {
        let conn = self.conn.lock().await;
        meet_with(&conn, account, name).await
    }

    /// Whom a fact is about, by the name the thinker wrote. New names get an entry.
    pub async fn who_is(&self, name: &str, kind: &str, present: &[String]) -> Result<Option<i64>> {
        let Some(name) = usable_name(name) else { return Ok(None) };
        let conn = self.conn.lock().await;
        let all = everyone(&conn).await?;
        if let Some((w, misheard)) = find(&all, &name, present) {
            if misheard { add_name(&conn, w.id, &name_key(&name), &name, "misheard").await?; }
            return Ok(Some(w.id));
        }
        if all.len() >= MAX_WHO { return Ok(None); }
        let kind = match name_key(&name).as_str() { "nova" => "self", _ if kind == "self" => "thing", _ => kind };
        create(&conn, kind, &name).await.map(Some)
    }

    /// Another name for somebody, unless it is taken.
    pub async fn also_called(&self, id: i64, name: &str) -> Result<bool> {
        let Some(name) = usable_name(name) else { return Ok(false) };
        let conn = self.conn.lock().await;
        let all = everyone(&conn).await?;
        let key = name_key(&name);
        if key == "nova" || !all.iter().any(|w| w.id == id) || all.iter().any(|w| w.keys().contains(&key)) { return Ok(false); }
        add_name(&conn, id, &key, &name, "nickname").await?;
        Ok(true)
    }
}

/// The work of [`Memory::meet`], for a caller that holds the lock already.
pub(super) async fn meet_with(conn: &Connection, account: &str, name: &str) -> Result<Option<i64>> {
    let all = everyone(conn).await?;
    if let Some(w) = all.iter().find(|w| w.has_account(account)) { return Ok(Some(w.id)); }
    let Some(name) = usable_name(name) else { return Ok(None) };
    let key = name_key(&name);
    let id = match all.iter().find(|w| w.keys().contains(&key)) {
        // Her owner always has an entry, also when a caller took the name first.
        Some(w) if account == OWNER && !(w.kind == "person" && w.accounts.is_empty()) => {
            conn.execute("INSERT INTO subjects (kind, name, created, updated) VALUES ('person', ?1, ?2, ?2)", (name.as_str(), now_wall())).await.map_err(e)?;
            conn.last_insert_rowid()
        }
        // A name in a call proves nothing, so it never becomes her owner's account by itself.
        Some(w) if w.kind == "person" && w.accounts.is_empty() => w.id,
        Some(_) => return Ok(None),
        None if all.len() >= MAX_WHO || key == "nova" => return Ok(None),
        None => create(conn, "person", &name).await?,
    };
    add_name(conn, id, account, &name, "account").await?;
    Ok(Some(id))
}

/// Everyone she kept notes on before there were entries for people.
pub(super) async fn meet_callers(conn: &Connection) -> Result<()> {
    let mut rows = conn.query("SELECT value FROM self_state WHERE key = 'callers'", ()).await.map_err(e)?;
    let Some(r) = rows.next().await.map_err(e)? else { return Ok(()) };
    let known: serde_json::Map<String, serde_json::Value> = serde_json::from_str(&as_text(&r.get_value(0).map_err(e)?)).unwrap_or_default();
    drop(rows);
    for account in known.keys() {
        // The owner's name is in the settings, so that entry is made when they are heard.
        if let Some((_, name)) = account.split_once(':') { meet_with(conn, account, name).await?; }
    }
    Ok(())
}

/// The names for an entry as the page sends them, checked and without doubles: key and name.
pub(super) fn clean_names(names: &[String]) -> Result<Vec<(String, String)>> {
    let mut out: Vec<(String, String)> = vec![];
    for raw in names.iter().map(|n| one_line(n, 200)).filter(|n| !n.is_empty()) {
        let Some(name) = usable_name(&raw) else { bail!("\"{}\" cannot be used as a name", one_line(&raw, NAME_CHARS)) };
        let key = name_key(&name);
        if !out.iter().any(|(k, _)| *k == key) { out.push((key, name)); }
    }
    if out.len() > 20 { bail!("20 names are enough for one entry"); }
    Ok(out)
}
