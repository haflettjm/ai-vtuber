//! The saved conversation, a page at a time, for the pages that show it. Reading only: what
//! Nova herself remembers of it is not touched.

use super::*;
use crate::memory::PastTurn;
use crate::script::{performance, Script};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};

/// Turns in a page when it does not say how many, and the most it can ask for.
const PAGE: usize = 50;
const MAX_PAGE: usize = 200;

/// The saved talk as data, and the script that shows it.
pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/conversation", get(conversation))
        .route("/history.js", get(|| async {
            ([(CONTENT_TYPE, "text/javascript; charset=utf-8"), (CACHE_CONTROL, "no-store")], include_str!("history.js"))
        }))
}

#[derive(Deserialize)]
struct Which {
    before: Option<i64>,
    limit: Option<usize>,
}

/// Turns before the id `before`, or the newest ones, oldest first. `next` is the `before` of the
/// page further back, `newest` the highest id in this one.
async fn conversation(State(s): State<AppState>, headers: HeaderMap, Query(which): Query<Which>) -> Response {
    let (b, m) = match book::brain(&s, &headers, false) { Ok(x) => x, Err(r) => return r };
    match m.history(which.before, which.limit.unwrap_or(PAGE).clamp(1, MAX_PAGE)).await {
        Ok(page) => {
            let newest = page.turns.last().map(|t| t.row.id);
            let turns: Vec<Value> = page.turns.iter().filter_map(shown).collect();
            ([(CACHE_CONTROL, "no-store")], Json(json!({"turns": turns, "next": page.next, "newest": newest, "session": b.session_id()}))).into_response()
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}

/// A turn as the live events would have shown it, or nothing when it holds no words.
fn shown(t: &PastTurn) -> Option<Value> {
    let ai = t.row.speaker == "ai";
    let said = serde_json::from_str::<Script>(&t.script).map(|s| s.lines).unwrap_or_default();
    // A script saved before it was performed still holds stage directions. The live reply does not.
    let mut lines: Vec<Value> = said.iter().map(|l| json!({"emotion": l.emotion, "text": performance(&l.text).0})).collect();
    if !ai || lines.iter().all(|l| l["text"].as_str().is_none_or(|t| t.trim().is_empty())) {
        if t.row.text.trim().is_empty() { return None; }
        lines = vec![json!({"emotion": "", "text": t.row.text})];
    }
    Some(json!({
        "id": t.row.id, "session": t.row.session, "wall": t.row.wall, "role": if ai { "nova" } else { "user" },
        "name": t.row.speaker_name, "channel": t.channel, "to": t.to, "text": t.row.text, "lines": lines, "interrupted": t.row.interrupted,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::BrainConfig;
    use crate::embed::FakeEmbed;
    use crate::llm::{FakeLlm, Msg};
    use crate::memory::Memory;

    async fn page() -> (String, Arc<Memory>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let mem = Arc::new(Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap());
        let quiet = || Arc::new(FakeLlm(|_: &[Msg], _| "{}".into()));
        let bus = Bus::new();
        let brain = Brain::new(BrainConfig::default(), Default::default(), quiet(), quiet(), Arc::new(FakeEmbed), mem.clone(), "now".into(), bus.clone());
        let url = serve_with_brain(bus, Default::default(), Default::default(), Default::default(), 0, Some(brain), 45.0, 30, "none.vrm".into()).await.unwrap();
        (url, mem, dir)
    }
    async fn get(url: String) -> Value {
        reqwest::get(url).await.unwrap().json().await.unwrap()
    }

    #[tokio::test]
    async fn the_saved_conversation_is_read_in_pages_to_its_start() {
        let (url, mem, _dir) = page().await;
        let empty = get(format!("{url}conversation")).await;
        assert_eq!(empty, json!({"turns": [], "next": null, "newest": null, "session": "now"}));
        for i in 1..=250 {
            mem.add_turn_meta(if i <= 120 { "before" } else { "now" }, "user", "Sam", "mumble", &format!("<b>{i}</b>"), None, None, false).await.unwrap();
        }
        let first = get(format!("{url}conversation")).await;
        assert_eq!((first["turns"].as_array().unwrap().len(), &first["next"], &first["newest"]), (PAGE, &json!(201), &json!(250)));
        let (mut seen, mut before) = (vec![], String::new());
        loop {
            let p = get(format!("{url}conversation?limit=100000{before}")).await;
            let turns = p["turns"].as_array().unwrap();
            assert!(turns.len() <= MAX_PAGE);
            seen.splice(0..0, turns.iter().map(|t| t["id"].as_i64().unwrap()));
            match p["next"].as_i64() { Some(n) => before = format!("&before={n}"), None => break }
        }
        assert_eq!(seen, (1..=250).collect::<Vec<i64>>());
        assert_eq!(get(format!("{url}conversation?limit=0")).await["turns"].as_array().unwrap().len(), 1);
        let one = &get(format!("{url}conversation?before=2")).await["turns"][0];
        assert_eq!((&one["session"], &one["name"], &one["channel"], &one["lines"][0]["text"]), (&json!("before"), &json!("Sam"), &json!("mumble"), &json!("<b>1</b>")));
        assert_eq!(reqwest::get(format!("{url}conversation?before=x")).await.unwrap().status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn a_saved_reply_looks_like_the_live_one() {
        let (url, mem, _dir) = page().await;
        mem.add_turn_meta("now", "user", "Sam", "typed", "hi", None, None, false).await.unwrap();
        let script = r#"{"lines":[{"emotion":"happy","text":"Hey!"},{"emotion":"calm","text":"All good."}]}"#;
        mem.add_turn_ext("now", "ai", "Hey!", Some(script), None, true).await.unwrap();
        mem.add_turn_ext("now", "ai", "", None, None, true).await.unwrap(); // Cut off before the first word.
        let p = get(format!("{url}conversation")).await;
        assert_eq!((p["turns"].as_array().unwrap().len(), &p["newest"]), (2, &json!(3)));
        let reply = &p["turns"][1];
        assert_eq!(reply["lines"], json!([{"emotion": "happy", "text": "Hey!"}, {"emotion": "calm", "text": "All good."}]));
        assert_eq!((&reply["role"], &reply["to"], &reply["channel"], &reply["interrupted"]), (&json!("nova"), &json!("Sam"), &json!("typed"), &json!(true)));
    }

    #[tokio::test]
    async fn the_conversation_is_private_to_this_computer() {
        let (url, _mem, _dir) = page().await;
        let http = reqwest::Client::new();
        let sent = |host: &'static str| http.get(format!("{url}conversation")).header("host", host).send();
        assert_eq!(sent("evil.example:80").await.unwrap().status(), StatusCode::FORBIDDEN);
        assert_eq!(sent("localhost:80").await.unwrap().status(), StatusCode::OK);
        let off = serve_with_brain(Bus::new(), Default::default(), Default::default(), Default::default(), 0, None, 45.0, 30, "none.vrm".into()).await.unwrap();
        assert_eq!(reqwest::get(format!("{off}conversation")).await.unwrap().status(), StatusCode::SERVICE_UNAVAILABLE);
    }
}
