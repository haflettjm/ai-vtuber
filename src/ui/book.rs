//! The memory page: read, change, import and forget what she remembers. Everything shown here
//! may hold words of strangers, so the page writes it as text, never as HTML.

use super::*;
use crate::lorebook::{self, Entry};
use crate::memory::{alike, one_line, usable_name, FactChange, Memory, Shelf, Who, DIARY_CHARS, FACT_CHARS, KINDS};
use axum::extract::DefaultBodyLimit;

/// The most facts, and the most diary entries, in one imported file.
const MAX_IMPORT: usize = 2000;

/// The page and everything it asks for.
pub(super) fn routes() -> Router<AppState> {
    use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
    Router::new()
        .route("/memory", get(|| async { ([(CACHE_CONTROL, "no-store")], Html(include_str!("memory.html"))) }))
        .route("/memory.js", get(|| async {
            ([(CONTENT_TYPE, "text/javascript; charset=utf-8"), (CACHE_CONTROL, "no-store")], include_str!("memory.js"))
        }))
        .route("/memory/data", get(data))
        .route("/memory/export", get(export))
        .route("/memory/fact", post(fact))
        .route("/memory/facts", post(facts))
        .route("/memory/again", post(again))
        .route("/memory/who", post(who))
        .route("/memory/who/merge", post(who_merge))
        .route("/memory/who/split", post(who_split))
        .route("/memory/who/forget", post(who_forget))
        .route("/memory/who/thread", post(who_thread))
        .route("/memory/relationship", post(relationship))
        .route("/memory/undo", post(undo))
        .route("/memory/try", post(try_out))
        .route("/memory/tidy", get(tidy).post(tidy_start))
        .route("/memory/tidy/accept", post(tidy_accept))
        .route("/memory/tidy/skip", post(tidy_skip))
        .route("/memory/diary", post(diary))
        .route("/memory/lore", post(lore))
        .route("/memory/forget", post(forget))
        .route("/memory/reset", post(reset))
        .route("/memory/wipe", post(wipe))
        .route("/memory/import", post(import).layer(DefaultBodyLimit::max(lorebook::MAX_FILE)))
}

/// Her memory is private, so it is read only through an address of this computer. A website
/// that points its own name at 127.0.0.1 is refused.
pub(super) fn from_here(headers: &HeaderMap) -> Result<(), Response> {
    let host = headers.get("host").and_then(|h| h.to_str().ok()).unwrap_or_default();
    let ok = host.strip_prefix("[::1]").is_some_and(|rest| rest.is_empty() || rest.starts_with(':'))
        || matches!(host.rsplit_once(':').map_or(host, |(name, _)| name), "127.0.0.1" | "localhost");
    if ok { Ok(()) } else { Err(err_resp(StatusCode::FORBIDDEN, "open this page through 127.0.0.1")) }
}

/// Her brain and memory for a request. With `change`, the `x-vtuber` header is required too.
pub(super) fn brain(s: &AppState, headers: &HeaderMap, change: bool) -> Result<(Arc<Brain>, Arc<Memory>), Response> {
    from_here(headers)?;
    if change { require_vtuber(headers)?; }
    let b = s.brain.clone().ok_or_else(|| err_resp(StatusCode::SERVICE_UNAVAILABLE, "Nova's brain is off, so her memory is closed."))?;
    let m = b.memory();
    Ok((b, m))
}

/// The answer, or 400 with the reason. The page shows that text to the owner.
fn done(r: anyhow::Result<Value>) -> Response {
    match r {
        Ok(v) => Json(v).into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

/// Finishes the change also when the page goes away: half of one must not stay open.
async fn steady(work: impl Future<Output = anyhow::Result<Value>> + Send + 'static) -> Response {
    done(tokio::spawn(work).await.unwrap_or_else(|e| Err(anyhow::anyhow!("the change stopped: {e}"))))
}

/// Everyone and everything she knows, with what the caller notes tell about people.
async fn who_list(b: &Brain, m: &Memory, all: &[Who], facts: &[crate::memory::FactRow]) -> anyhow::Result<Value> {
    let callers = b.callers();
    let notes: std::collections::HashMap<_, _> = callers.all().await?.into_iter().collect();
    let threads = m.all_threads().await?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs_f64();
    Ok(all.iter().map(|w| {
        let seen_pairs: Vec<_> = w.accounts.iter().filter_map(|a| notes.get(a).map(|c| (a.as_str(), c))).collect();
        let seen: Vec<_> = seen_pairs.iter().map(|(_, c)| *c).collect();
        let rel = seen_pairs.iter().max_by(|a, b| a.1.last_seen.total_cmp(&b.1.last_seen)).map(|(k, c)| callers.summary_for(k, c, now));
        let mut told: Vec<&str> = vec![];
        for f in facts.iter().filter(|f| f.about == Some(w.id)) {
            let from = if f.heard_from.is_empty() { "you" } else { f.heard_from.as_str() };
            if !told.contains(&from) { told.push(from); }
        }
        json!({
            "id": w.id, "kind": w.kind, "name": w.name, "owner": w.is_owner(),
            "names": w.names.iter().map(|(name, how)| json!({"name": name, "how": how})).collect::<Vec<_>>(),
            "accounts": w.accounts, "told_by": told,
            "met": seen.iter().map(|c| c.met).sum::<u32>(), "last_seen": seen.iter().map(|c| c.last_seen).fold(0.0, f64::max),
            "notes": seen.iter().flat_map(|c| &c.notes).collect::<Vec<_>>(),
            "relationship": rel,
            "open": threads.iter().filter(|t| t.0 == w.id).map(|t| &t.1).collect::<Vec<_>>(),
            "alike": all.iter().filter(|o| o.id != w.id && alike(w, o)).map(|o| o.id).collect::<Vec<_>>(),
        })
    }).collect())
}

/// The whole content of the page.
async fn everything(b: &Brain, m: &Memory) -> anyhow::Result<Value> {
    let callers = b.callers();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs_f64();
    let people: Vec<Value> = callers.all().await?.into_iter().map(|(key, c)| {
        let name = key.split_once(':').map_or(key.as_str(), |(_, n)| n).to_string();
        let rel = callers.summary_for(&key, &c, now);
        json!({"key": key, "name": name, "met": c.met, "last_seen": c.last_seen, "warmth": c.warmth, "notes": c.notes, "relationship": rel})
    }).collect();
    let (facts, all) = (m.facts(b.half_life_days()).await?, m.who().await?);
    Ok(json!({
        "who": who_list(b, m, &all, &facts).await?,
        "facts": facts,
        "kinds": KINDS,
        "visibilities": crate::memory::VISIBILITIES,
        "wrong": m.wrong().await?.into_iter().map(|(id, text, wall)| json!({"id": id, "text": text, "wall": wall})).collect::<Vec<_>>(),
        "opinions": m.recent_opinions(500).await?,
        "undo": m.undo_label().map(|(label, wall)| json!({"label": label, "wall": wall})),
        "diary": m.recent_episodes("", 1000).await?,
        "story": b.story_text().await?,
        "lore": m.lore().await?,
        "people": people,
        "talks": m.talk_count().await?,
        "half_life_days": b.half_life_days(),
    }))
}

async fn data(State(s): State<AppState>, headers: HeaderMap) -> Response {
    let (b, m) = match brain(&s, &headers, false) { Ok(x) => x, Err(r) => return r };
    done(everything(&b, &m).await)
}

/// The memory as a file that [`import`] reads back.
async fn export(State(s): State<AppState>, headers: HeaderMap) -> Response {
    let (b, m) = match brain(&s, &headers, false) { Ok(x) => x, Err(r) => return r };
    let all = match everything(&b, &m).await { Ok(v) => v, Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")) };
    let mut file = json!({"nova_memory": 1, "facts": all["facts"], "diary": all["diary"], "lore": all["lore"], "who": all["who"]});
    // Numbers differ in another memory file, so a fact names whom it is about.
    let names: std::collections::HashMap<i64, String> = all["who"].as_array().into_iter().flatten().filter_map(|w| Some((w["id"].as_i64()?, w["name"].as_str()?.to_string()))).collect();
    for f in file["facts"].as_array_mut().into_iter().flatten() { f["about"] = json!(f["about"].as_i64().and_then(|id| names.get(&id))); }
    let mut r = Json(file).into_response();
    r.headers_mut().insert("content-disposition", axum::http::HeaderValue::from_static("attachment; filename=\"nova-memory.json\""));
    r
}

/// `about`: an entry, 0 for nobody, or a new entry with `new_name` and `new_kind`. Left out, it stays.
#[derive(Deserialize)]
struct FactBody { id: Option<i64>, text: String, importance: Option<i64>, #[serde(default)] pinned: bool, kind: Option<String>, visibility: Option<String>, about: Option<i64>, new_name: Option<String>, new_kind: Option<String> }

/// The entry a page chose, made when it is new.
async fn chosen(m: &Memory, about: Option<i64>, name: Option<String>, kind: Option<String>) -> anyhow::Result<Option<Option<i64>>> {
    let Some(name) = name.filter(|n| !n.trim().is_empty()) else { return Ok(about.map(|id| (id != 0).then_some(id))) };
    anyhow::ensure!(usable_name(&name).is_some(), "\"{}\" cannot be used as a name", one_line(&name, 40));
    Ok(Some(m.who_is(&name, kind.as_deref().unwrap_or("person"), &[]).await?))
}

async fn fact(State(s): State<AppState>, headers: HeaderMap, Json(body): Json<FactBody>) -> Response {
    let (b, m) = match brain(&s, &headers, true) { Ok(x) => x, Err(r) => return r };
    steady(async move {
        let text = one_line(&body.text, FACT_CHARS);
        anyhow::ensure!(!text.is_empty(), "the fact is empty");
        let emb = b.embed_text(&text).await?;
        let about = chosen(&m, body.about, body.new_name, body.new_kind).await?;
        let id = m.save_fact(body.id, &text, &emb, body.importance.unwrap_or(7), body.pinned, body.kind.as_deref(), about).await?;
        if let Some(vis) = body.visibility.as_deref() {
            let _ = m.change_facts(&[id], &FactChange::Visibility(vis.into())).await?;
        }
        Ok(json!({"id": id}))
    }).await
}

#[derive(Deserialize)]
struct FactsBody { ids: Vec<i64>, r#do: String, #[serde(default)] value: Value, new_name: Option<String>, new_kind: Option<String> }

/// One change for several facts.
async fn facts(State(s): State<AppState>, headers: HeaderMap, Json(body): Json<FactsBody>) -> Response {
    let (_, m) = match brain(&s, &headers, true) { Ok(x) => x, Err(r) => return r };
    steady(async move {
        let change = match body.r#do.as_str() {
            "forget" => FactChange::Forget,
            "wrong" => FactChange::Wrong,
            "pin" => FactChange::Pin(true),
            "unpin" => FactChange::Pin(false),
            "importance" => FactChange::Importance(body.value.as_i64().ok_or_else(|| anyhow::anyhow!("choose an importance from 1 to 10"))?),
            "kind" => FactChange::Kind(body.value.as_str().unwrap_or_default().into()),
            "visibility" => FactChange::Visibility(body.value.as_str().unwrap_or_default().into()),
            "about" => FactChange::About(chosen(&m, body.value.as_i64(), body.new_name, body.new_kind).await?.ok_or_else(|| anyhow::anyhow!("choose whom they are about"))?),
            _ => anyhow::bail!("say what to do with the facts"),
        };
        Ok(json!({"changed": m.change_facts(&body.ids, &change).await?}))
    }).await
}

#[derive(Deserialize)]
struct IdBody { id: i64 }

/// Lets her learn a fact again that was marked as wrong.
async fn again(State(s): State<AppState>, headers: HeaderMap, Json(body): Json<IdBody>) -> Response {
    let (_, m) = match brain(&s, &headers, true) { Ok(x) => x, Err(r) => return r };
    steady(async move { m.allow_again(body.id).await?; Ok(json!({"id": body.id})) }).await
}

#[derive(Deserialize)]
struct WhoBody { id: Option<i64>, name: String, kind: String, #[serde(default)] names: Vec<String> }

async fn who(State(s): State<AppState>, headers: HeaderMap, Json(body): Json<WhoBody>) -> Response {
    let (_, m) = match brain(&s, &headers, true) { Ok(x) => x, Err(r) => return r };
    steady(async move { Ok(json!({"id": m.save_who(body.id, &body.name, &body.kind, &body.names).await?})) }).await
}

#[derive(Deserialize)]
struct MergeBody { into: i64, from: i64 }

async fn who_merge(State(s): State<AppState>, headers: HeaderMap, Json(body): Json<MergeBody>) -> Response {
    let (_, m) = match brain(&s, &headers, true) { Ok(x) => x, Err(r) => return r };
    steady(async move { m.merge_who(body.into, body.from).await?; Ok(json!({"id": body.into})) }).await
}

#[derive(Deserialize)]
struct SplitBody { id: i64, name: String, #[serde(default)] names: Vec<String>, #[serde(default)] accounts: Vec<String>, #[serde(default)] facts: Vec<i64> }

/// Moves some names, accounts and facts of an entry to a new one.
async fn who_split(State(s): State<AppState>, headers: HeaderMap, Json(body): Json<SplitBody>) -> Response {
    let (_, m) = match brain(&s, &headers, true) { Ok(x) => x, Err(r) => return r };
    steady(async move { Ok(json!({"id": m.split_who(body.id, &body.name, &body.names, &body.accounts, &body.facts).await?})) }).await
}

#[derive(Deserialize)]
// `sure` holds the word "forget", typed by the owner.
struct ForgetWho { id: i64, #[serde(default)] sure: String }

async fn who_forget(State(s): State<AppState>, headers: HeaderMap, Json(body): Json<ForgetWho>) -> Response {
    let (b, _) = match brain(&s, &headers, true) { Ok(x) => x, Err(r) => return r };
    steady(async move {
        anyhow::ensure!(body.sure == "forget", "type forget to confirm");
        Ok(json!({"facts": b.forget_who(body.id).await?}))
    }).await
}

// Something she wanted to ask `who` about.
#[derive(Deserialize)]
struct ThreadBody { who: i64, id: i64 }

async fn who_thread(State(s): State<AppState>, headers: HeaderMap, Json(body): Json<ThreadBody>) -> Response {
    let (_, m) = match brain(&s, &headers, true) { Ok(x) => x, Err(r) => return r };
    steady(async move { anyhow::ensure!(m.close_thread(body.who, body.id).await?, "that was already gone"); Ok(json!({"id": body.id})) }).await
}

#[derive(Deserialize)]
struct RelationshipBody {
    key: String,
    action: String,
    friendly_only: Option<bool>,
    paused: Option<bool>,
    allow_invitations: Option<bool>,
    flirt_ceiling: Option<Option<u8>>,
    rapport: Option<u8>,
    flirt: Option<u8>,
    topic: Option<String>,
}

async fn relationship(State(s): State<AppState>, headers: HeaderMap, Json(body): Json<RelationshipBody>) -> Response {
    let (b, _) = match brain(&s, &headers, true) { Ok(x) => x, Err(r) => return r };
    done(async {
        let callers = b.callers();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs_f64();
        let key = body.key.trim().to_string();
        anyhow::ensure!(!key.is_empty(), "missing caller key");
        match body.action.as_str() {
            "set_preferences" => {
                let ok = callers.set_preferences(&key, body.friendly_only, body.paused, body.allow_invitations, body.flirt_ceiling, now).await?;
                anyhow::ensure!(ok, "person not found in caller memory");
            }
            "set_override" => {
                callers.set_override(&key, crate::callers::RelationshipOverride { rapport: body.rapport, flirt: body.flirt });
            }
            "clear_override" => {
                callers.clear_override(&key);
            }
            "reopen_topic" => {
                let topic = body.topic.as_deref().unwrap_or_default();
                let _ = callers.reopen_topic(&key, topic, now).await?;
            }
            "clear_invite" => {
                let _ = callers.clear_invite(&key, now).await?;
            }
            _ => anyhow::bail!("unknown relationship action"),
        }
        Ok(json!({"ok": true, "key": key, "action": body.action}))
    }.await)
}

async fn undo(State(s): State<AppState>, headers: HeaderMap) -> Response {
    let (b, _) = match brain(&s, &headers, true) { Ok(x) => x, Err(r) => return r };
    steady(async move { Ok(json!({"undone": b.undo_memory().await?})) }).await
}

#[derive(Deserialize)]
struct TryBody { text: String, #[serde(default)] who: i64 }

/// Which facts she would think of. Nothing is counted or changed.
async fn try_out(State(s): State<AppState>, headers: HeaderMap, Json(body): Json<TryBody>) -> Response {
    let (b, m) = match brain(&s, &headers, true) { Ok(x) => x, Err(r) => return r };
    done(async {
        let text = one_line(&body.text, 500);
        anyhow::ensure!(!text.is_empty(), "write a sentence first");
        let all = m.who().await?;
        Ok(json!({"facts": b.try_recall(&text, all.iter().find(|w| w.id == body.who)).await?}))
    }.await)
}

/// The state of the tidying and what it proposes.
async fn tidy(State(s): State<AppState>, headers: HeaderMap) -> Response {
    let (b, _) = match brain(&s, &headers, false) { Ok(x) => x, Err(r) => return r };
    Json(b.tidy_state()).into_response()
}

async fn tidy_start(State(s): State<AppState>, headers: HeaderMap) -> Response {
    let (b, _) = match brain(&s, &headers, true) { Ok(x) => x, Err(r) => return r };
    b.tidy_start();
    Json(b.tidy_state()).into_response()
}

#[derive(Deserialize)]
// Places in the list of proposals.
struct TidyBody { ids: Vec<usize> }

async fn tidy_accept(State(s): State<AppState>, headers: HeaderMap, Json(body): Json<TidyBody>) -> Response {
    let (b, _) = match brain(&s, &headers, true) { Ok(x) => x, Err(r) => return r };
    steady(async move { Ok(json!({"accepted": b.tidy_accept(&body.ids).await?})) }).await
}

async fn tidy_skip(State(s): State<AppState>, headers: HeaderMap, Json(body): Json<TidyBody>) -> Response {
    let (b, _) = match brain(&s, &headers, true) { Ok(x) => x, Err(r) => return r };
    b.tidy_skip(&body.ids);
    Json(b.tidy_state()).into_response()
}

#[derive(Deserialize)]
struct DiaryBody { id: i64, summary: String }

async fn diary(State(s): State<AppState>, headers: HeaderMap, Json(body): Json<DiaryBody>) -> Response {
    let (b, m) = match brain(&s, &headers, true) { Ok(x) => x, Err(r) => return r };
    done(async {
        let text = one_line(&body.summary, DIARY_CHARS);
        let emb = b.embed_text(&text).await?;
        m.write_episode(body.id, &text, &emb).await?;
        Ok(json!({"id": body.id}))
    }.await)
}

/// Adds or replaces one entry of the lorebook and syncs it to vector RAG.
async fn lore(State(s): State<AppState>, headers: HeaderMap, Json(entry): Json<Entry>) -> Response {
    let (b, m) = match brain(&s, &headers, true) { Ok(x) => x, Err(r) => return r };
    done(async {
        let saved = m.write_lore(&[entry.clone()]).await?;
        for row in m.lore().await.unwrap_or_default() {
            if row.title == entry.title || (entry.id.is_some() && row.id == entry.id) {
                let _ = b.ingest_rag(crate::memory::RagDocInput::from_lore(&row)).await;
            }
        }
        Ok(json!({"saved": saved}))
    }.await)
}

// `shelf` is "people" with a `key`, or a name that [`Shelf::parse`] knows with an `id`.
#[derive(Deserialize)]
struct ForgetBody { shelf: String, id: Option<i64>, key: Option<String> }

async fn forget(State(s): State<AppState>, headers: HeaderMap, Json(body): Json<ForgetBody>) -> Response {
    let (b, m) = match brain(&s, &headers, true) { Ok(x) => x, Err(r) => return r };
    done(async {
        let gone = match (body.shelf.as_str(), Shelf::parse(&body.shelf), body.id, body.key) {
            ("people", _, _, Some(key)) => b.callers().forget(&key).await?,
            (_, Some(shelf), Some(id), _) => {
                let ok = m.forget(shelf, id).await?;
                if ok {
                    let doc_key = match shelf {
                        Shelf::Lore => Some(format!("lore:{id}")),
                        Shelf::Diary => Some(format!("episode:{id}")),
                        Shelf::Facts => Some(format!("fact:{id}")),
                        Shelf::Opinions => Some(format!("opinion:{id}")),
                        Shelf::Talks => None,
                    };
                    if let Some(k) = doc_key {
                        let _ = m.delete_rag_doc(&k).await;
                    }
                }
                ok
            }
            _ => anyhow::bail!("say what to forget"),
        };
        anyhow::ensure!(gone, "that was already gone");
        Ok(json!({"forgotten": 1}))
    }.await)
}

#[derive(Deserialize)]
struct ResetBody { shelf: String, #[serde(default)] sure: String }

/// Empties one shelf.
async fn reset(State(s): State<AppState>, headers: HeaderMap, Json(body): Json<ResetBody>) -> Response {
    let (b, m) = match brain(&s, &headers, true) { Ok(x) => x, Err(r) => return r };
    done(async {
        anyhow::ensure!(body.sure == "forget", "type forget to confirm");
        let shelf = Shelf::parse(&body.shelf).ok_or_else(|| anyhow::anyhow!("say what to forget"))?;
        let n = m.forget_all(shelf, b.session_id()).await?;
        let src = match shelf {
            Shelf::Lore => Some("lorebook"),
            Shelf::Diary => Some("episode"),
            Shelf::Facts => Some("fact"),
            Shelf::Opinions => Some("thinker"),
            Shelf::Talks => None,
        };
        if let Some(src) = src {
            let _ = m.delete_rag_source(src).await;
        }
        Ok(json!({"forgotten": n}))
    }.await)
}

#[derive(Deserialize)]
struct WipeBody {
    #[serde(default)]
    sure: String,
    #[serde(default)]
    keep_lore: bool,
    #[serde(default)]
    wipe_voiceprints: bool,
}

/// Wipes all memories ("Start fresh"), preserving avatar and persona mode.
async fn wipe(State(s): State<AppState>, headers: HeaderMap, Json(body): Json<WipeBody>) -> Response {
    let (b, _) = match brain(&s, &headers, true) { Ok(x) => x, Err(r) => return r };
    done(async {
        anyhow::ensure!(body.sure == "forget", "type forget to confirm");
        b.wipe_all_memories(body.keep_lore, body.wipe_voiceprints).await
    }.await)
}

/// Takes a lorebook file, or a file this page exported.
async fn import(State(s): State<AppState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let (b, m) = match brain(&s, &headers, true) { Ok(x) => x, Err(r) => return r };
    done(async {
        let v: Value = serde_json::from_slice(&body).map_err(|_| anyhow::anyhow!("the file is not JSON"))?;
        if v["nova_memory"] != 1 {
            let book = lorebook::parse(&body)?;
            let added = m.write_lore(&book.entries).await?;
            for row in m.lore().await.unwrap_or_default() {
                let _ = b.ingest_rag(crate::memory::RagDocInput::from_lore(&row)).await;
            }
            return Ok(json!({"lore": added, "known": book.entries.len() - added, "skipped": book.skipped}));
        }
        let list = |name: &str| v[name].as_array().cloned().unwrap_or_default();
        let (facts, diary) = (list("facts"), list("diary"));
        anyhow::ensure!(facts.len() <= MAX_IMPORT && diary.len() <= MAX_IMPORT, "the file holds more than {MAX_IMPORT} memories of one kind");
        let book = lorebook::parse(&serde_json::to_vec(&json!({"entries": list("lore")}))?)?;
        let lore = m.write_lore(&book.entries).await?;
        let (mut new_facts, mut new_diary) = (0usize, 0);
        for w in list("who").iter().take(MAX_IMPORT) {
            let (name, kind) = (w["name"].as_str().unwrap_or_default(), w["kind"].as_str().unwrap_or("person"));
            let Some(id) = m.who_is(name, kind, &[]).await? else { continue };
            for n in w["names"].as_array().into_iter().flatten() { m.also_called(id, n["name"].as_str().unwrap_or_default()).await?; }
        }
        for f in &facts {
            let text = one_line(f["text"].as_str().unwrap_or_default(), FACT_CHARS);
            if text.is_empty() { continue; }
            let emb = b.embed_text(&text).await?;
            // Hearsay stays hearsay, and what she already knows wins.
            let from = one_line(f["heard_from"].as_str().unwrap_or_default(), 120);
            let about = match f["about"].as_str() { Some(name) => m.who_is(name, "person", &[]).await?, None => None };
            let new = m.restore_fact(&text, &emb, &from, f["first_hand"] == true, f["importance"].as_i64().unwrap_or(5), f["pinned"] == true, f["kind"].as_str().unwrap_or_default(), about).await?;
            new_facts += new as usize;
        }
        for d in &diary {
            let text = one_line(d["summary"].as_str().unwrap_or_default(), DIARY_CHARS);
            if text.is_empty() { continue; }
            let emb = b.embed_text(&text).await?;
            if m.restore_episode(d["wall"].as_f64().unwrap_or(0.0), &text, &emb).await? { new_diary += 1; }
        }
        Ok(json!({"facts": new_facts, "diary": new_diary, "lore": lore, "skipped": book.skipped}))
    }.await)
}
