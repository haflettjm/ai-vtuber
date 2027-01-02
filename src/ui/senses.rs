//! Doors for the stage page: show her a picture, have a sentence written down by her own
//! Whisper, have her voice read a line, and take turns making sound.

use super::*;
use axum::extract::DefaultBodyLimit;

const MAX_PICTURES: usize = 4;
/// In bytes, as a file. In the request it is a third larger, because it is sent as base64.
const MAX_PICTURE: usize = 4 * 1024 * 1024;
/// The longest line she reads out, in characters.
const MAX_LINE: usize = 600;

/// All of these change something or cost a model call, so they need the `x-vtuber` header, except
/// `/senses`, which only tells what works.
pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/senses", get(able))
        .route("/look", post(look).layer(DefaultBodyLimit::max(MAX_PICTURES * MAX_PICTURE * 4 / 3 + 64 * 1024)))
        .route("/hear", post(hear))
        .route("/read-out", post(read_out))
        .route("/floor", post(floor))
}

/// Her brain for a request that comes from a page on this computer.
fn brain(s: &AppState, headers: &HeaderMap) -> Result<Arc<Brain>, Response> {
    book::from_here(headers)?;
    require_vtuber(headers)?;
    s.brain.clone().ok_or_else(|| err_resp(StatusCode::SERVICE_UNAVAILABLE, "Nova's brain is off."))
}

fn in_call(s: &AppState) -> bool { s.mumble.as_ref().is_some_and(|m| m.is_connected()) }

/// True when her own microphone is live, so a recording of the page would be the same sentence
/// again.
fn hears_already(s: &AppState) -> bool {
    if let Some(m) = s.mumble.as_ref().and_then(|m| m.mute_snapshot()) {
        return !m.deafened && !m.local_input;
    }
    !in_call(s) && !s.muted.load(Ordering::Relaxed)
}

/// What works right now, and why she cannot see when she cannot.
async fn able(State(s): State<AppState>) -> Json<Value> {
    let (ear, sees, voice) = match &s.brain {
        Some(b) => (b.ear.ready(), b.sees().await, b.voice_engine().is_some()),
        None => (false, Err("Nova's brain is off.".to_string()), false),
    };
    Json(json!({"brain": s.brain.is_some(), "ear": ear, "mic_live": hears_already(&s), "in_call": in_call(&s), "voice": voice,
        "sees": sees.is_ok(), "why_blind": sees.err()}))
}

/// A picture as a data URL, checked by its first bytes and not by what it claims to be.
fn picture(url: &str) -> Result<String, &'static str> {
    let (_, data) = url.strip_prefix("data:image/").and_then(|r| r.split_once(";base64,")).ok_or("a picture must be a JPEG, PNG or WebP file")?;
    if data.len() > MAX_PICTURE * 4 / 3 + 4 { return Err("a picture is larger than 4 MB"); }
    let bytes = crate::voice::decode_base64(data).map_err(|_| "a picture is damaged")?;
    let kind = match &bytes[..] {
        [0xFF, 0xD8, 0xFF, ..] => "jpeg",
        [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, ..] => "png",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "webp",
        _ => return Err("a picture must be a JPEG, PNG or WebP file"),
    };
    Ok(format!("data:image/{kind};base64,{data}"))
}

#[derive(Deserialize)]
struct LookBody { #[serde(default)] text: String, pictures: Vec<String> }

/// Shows her 1 to 4 pictures with an optional question. She answers on the live feed, not here.
async fn look(State(s): State<AppState>, headers: HeaderMap, Json(body): Json<LookBody>) -> Response {
    let b = match brain(&s, &headers) { Ok(b) => b, Err(r) => return r };
    if body.pictures.is_empty() || body.pictures.len() > MAX_PICTURES {
        return err_resp(StatusCode::BAD_REQUEST, format!("send 1 to {MAX_PICTURES} pictures"));
    }
    let pictures = match body.pictures.iter().map(|p| picture(p)).collect::<Result<Vec<_>, _>>() {
        Ok(p) => p,
        Err(why) => return err_resp(StatusCode::BAD_REQUEST, why),
    };
    if let Err(why) = b.sees().await { return err_resp(StatusCode::CONFLICT, why); }
    let text: String = body.text.trim().chars().take(500).collect();
    let number = b.hold_pictures(pictures);
    s.bus.publish(crate::events::Event::new(crate::events::CHAT_MESSAGE, json!({
        "author": "studio", "platform": "studio", "pictures": number,
        "text": if text.is_empty() { "What do you think of this?" } else { &text },
    })));
    StatusCode::NO_CONTENT.into_response()
}

/// One recorded sentence as 16 kHz mono 16-bit little-endian samples. Only its text goes back;
/// the sound is not kept.
async fn hear(State(s): State<AppState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let b = match brain(&s, &headers) { Ok(b) => b, Err(r) => return r };
    if hears_already(&s) {
        return err_resp(StatusCode::CONFLICT, "Nova already listens through this computer's microphone. Just talk, or mute that microphone first.");
    }
    if body.len() % 2 != 0 { return err_resp(StatusCode::BAD_REQUEST, "the recording is damaged"); }
    let audio = body.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).collect();
    match b.ear.write_down(audio).await {
        Ok(text) => Json(json!({"text": text})).into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

#[derive(Deserialize)]
struct LineBody { text: String }

/// Says a line of another model in her voice, and answers once it is over. Refused in a call.
async fn read_out(State(s): State<AppState>, headers: HeaderMap, Json(body): Json<LineBody>) -> Response {
    let b = match brain(&s, &headers) { Ok(b) => b, Err(r) => return r };
    if in_call(&s) {
        return err_resp(StatusCode::CONFLICT, "Nova is in a call. Lines from another model are not said there.");
    }
    let text = crate::memory::one_line(&body.text, MAX_LINE);
    if text.is_empty() { return err_resp(StatusCode::BAD_REQUEST, "nothing to say"); }
    match b.read_out(&text).await {
        Ok(o) => Json(json!({"spoken": o.spoken_text, "interrupted": o.interrupted, "muted": o.muted})).into_response(),
        Err(e) => err_resp(StatusCode::CONFLICT, format!("{e:#}")),
    }
}

#[derive(Deserialize)]
// `page` is an id that the page made up for itself.
struct FloorBody { page: String, hold: bool }

/// Gives a page the turn to make sound, or takes it back. She does not speak in the meantime.
async fn floor(State(s): State<AppState>, headers: HeaderMap, Json(body): Json<FloorBody>) -> Response {
    let b = match brain(&s, &headers) { Ok(b) => b, Err(r) => return r };
    if body.page.is_empty() || body.page.len() > 64 { return err_resp(StatusCode::BAD_REQUEST, "name the page"); }
    if !body.hold {
        b.page_gives_floor(&body.page);
        return Json(json!({"held": false})).into_response();
    }
    if b.page_takes_floor(&body.page) { Json(json!({"held": true})).into_response() }
    else { err_resp(StatusCode::CONFLICT, "Nova is speaking") }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::BrainConfig;
    use crate::embed::FakeEmbed;
    use crate::llm::{FakeLlm, Msg};
    use crate::memory::Memory;

    struct Page { url: String, http: reqwest::Client, muted: Arc<AtomicBool>, _dir: tempfile::TempDir }

    async fn page() -> Page {
        let dir = tempfile::tempdir().unwrap();
        let mem = Arc::new(Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap());
        let quiet = || Arc::new(FakeLlm(|_: &[Msg], _| "{}".into()));
        let bus = Bus::new();
        let cfg = BrainConfig { memory_half_life_days: 30.0, ..Default::default() };
        let brain = Brain::new(cfg, Default::default(), quiet(), quiet(), Arc::new(FakeEmbed), mem, "s".into(), bus.clone());
        let muted = Arc::new(AtomicBool::new(false));
        let url = serve_with_brain(bus, Default::default(), muted.clone(), Default::default(), 0, Some(brain), 45.0, 30, "none.vrm".into()).await.unwrap();
        Page { url, http: reqwest::Client::new(), muted, _dir: dir }
    }

    impl Page {
        async fn post(&self, path: &str, body: Value) -> (StatusCode, Value) {
            let r = self.http.post(format!("{}{path}", self.url)).header("x-vtuber", "1").json(&body).send().await.unwrap();
            (r.status(), r.json().await.unwrap_or_default())
        }
        async fn get(&self, path: &str) -> Value { self.http.get(format!("{}{path}", self.url)).send().await.unwrap().json().await.unwrap() }
    }

    #[test]
    fn a_picture_is_judged_by_its_bytes() {
        assert_eq!(picture("data:image/jpeg;base64,iVBORw0KGgo=").unwrap(), "data:image/png;base64,iVBORw0KGgo=");
        for bad in ["http://x/y.png", "data:image/svg+xml;base64,PHN2Zz4=", "data:image/png;base64,PHN2Zz4=", "data:image/png;base64,***"] {
            assert!(picture(bad).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn every_change_needs_the_header_and_an_address_of_this_computer() {
        let p = page().await;
        for path in ["memory/fact", "memory/diary", "memory/lore", "memory/forget", "memory/reset", "memory/import", "memory/facts", "memory/again", "memory/who", "memory/who/merge", "memory/who/split", "memory/who/forget", "memory/who/thread", "memory/undo", "memory/try", "memory/tidy", "memory/tidy/accept", "memory/tidy/skip", "look", "hear", "read-out", "floor"] {
            let body = json!({"text": "x", "id": 1, "summary": "x", "shelf": "facts", "sure": "forget", "pictures": [], "page": "a", "hold": true, "ids": [1], "do": "forget", "name": "x", "kind": "person", "into": 1, "from": 2, "who": 1});
            let r = p.http.post(format!("{}{path}", p.url)).json(&body).send().await.unwrap();
            assert_eq!(r.status(), StatusCode::FORBIDDEN, "{path}");
            let r = p.http.post(format!("{}{path}", p.url)).header("x-vtuber", "1").header("host", "evil.example").json(&body).send().await.unwrap();
            assert_eq!(r.status(), StatusCode::FORBIDDEN, "{path} by another name");
        }
        for path in ["memory/data", "memory/export", "memory/tidy"] {
            let r = p.http.get(format!("{}{path}", p.url)).header("host", "evil.example:80").send().await.unwrap();
            assert_eq!(r.status(), StatusCode::FORBIDDEN, "{path}");
        }
    }

    #[tokio::test]
    async fn memory_can_be_written_backed_up_forgotten_and_brought_back() {
        let p = page().await;
        assert_eq!(p.post("memory/fact", json!({"text": "likes <b>tea</b>", "importance": 8, "pinned": true})).await.0, StatusCode::OK);
        assert_eq!(p.post("memory/fact", json!({"text": "  "})).await.0, StatusCode::BAD_REQUEST);
        let (_, added) = p.post("memory/import", json!({"entries": {"0": {"key": ["harbor"], "content": "Foggy.", "comment": "Harbor"}, "1": {"content": ""}}})).await;
        assert_eq!((added["lore"].as_u64(), added["skipped"].as_u64()), (Some(1), Some(1)));
        let mut saved = p.get("memory/export").await;
        saved["diary"] = json!([{"wall": 1000.0, "summary": "We talked about boats."}]);
        saved["facts"].as_array_mut().unwrap().push(json!({"text": "sam rows", "heard_from": "Sam"}));
        assert_eq!(p.post("memory/reset", json!({"shelf": "facts", "sure": "yes"})).await.0, StatusCode::BAD_REQUEST);
        for shelf in ["facts", "lore"] { assert_eq!(p.post("memory/reset", json!({"shelf": shelf, "sure": "forget"})).await.0, StatusCode::OK); }
        assert!(p.get("memory/data").await["facts"].as_array().unwrap().is_empty());
        let (code, back) = p.post("memory/import", saved.clone()).await;
        assert_eq!((code, &back["facts"], &back["diary"], &back["lore"]), (StatusCode::OK, &json!(2), &json!(1), &json!(1)));
        assert_eq!(p.post("memory/import", saved).await.1, json!({"facts": 0, "diary": 0, "lore": 0, "skipped": 0}));
        let all = p.get("memory/data").await;
        let tea = all["facts"].as_array().unwrap().iter().find(|f| f["text"] == "likes <b>tea</b>").unwrap().clone();
        assert_eq!((&tea["importance"], &tea["pinned"]), (&json!(8), &json!(true)));
        assert!(all["facts"].as_array().unwrap().iter().any(|f| f["heard_from"] == "Sam"), "hearsay stays hearsay");
        assert_eq!(all["diary"][0]["wall"], 1000.0);
        assert_eq!(all["story"], "1970-01-01: We talked about boats.");
        assert_eq!(p.get("memory/export").await["story"], Value::Null, "it is made again from the diary");
        assert_eq!(p.post("memory/diary", json!({"id": all["diary"][0]["id"], "summary": "We talked about ships."})).await.0, StatusCode::OK);
        assert_eq!(p.get("memory/data").await["story"], "1970-01-01: We talked about ships.");
        assert_eq!(p.post("memory/forget", json!({"shelf": "facts", "id": tea["id"]})).await.0, StatusCode::OK);
        assert_eq!(p.post("memory/forget", json!({"shelf": "facts", "id": tea["id"]})).await.0, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn people_and_facts_can_be_managed_and_the_last_change_undone() {
        let p = page().await;
        let ok = |r: (StatusCode, Value)| { assert_eq!(r.0, StatusCode::OK, "{}", r.1); r.1 };
        let one = ok(p.post("memory/fact", json!({"text": "Robin builds stages", "kind": "work and home", "new_name": "Robin", "new_kind": "person"})).await)["id"].clone();
        let two = ok(p.post("memory/fact", json!({"text": "Birdie hates jazz", "new_name": "Birdie", "new_kind": "person"})).await)["id"].clone();
        let all = p.get("memory/data").await;
        let id = |name: &str| all["who"].as_array().unwrap().iter().find(|w| w["name"] == name).unwrap()["id"].clone();
        let (robin, birdie) = (id("Robin"), id("Birdie"));
        assert_eq!(p.post("memory/who", json!({"id": robin, "name": "Robin", "kind": "person", "names": ["Birdie"]})).await.0, StatusCode::BAD_REQUEST, "the name is taken");
        ok(p.post("memory/who/merge", json!({"into": robin, "from": birdie})).await);
        let hits = ok(p.post("memory/try", json!({"text": "seen Birdie?"})).await);
        assert_eq!((hits["facts"].as_array().unwrap().len(), &hits["facts"][0]["why"]), (2, &json!("Robin was mentioned")));
        assert_eq!(p.get("memory/data").await["undo"]["label"], "Merged Birdie into Robin");
        ok(p.post("memory/facts", json!({"ids": [one, two], "do": "pin"})).await);
        assert_eq!(p.post("memory/facts", json!({"ids": [one], "do": "kind", "value": "nonsense"})).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(p.post("memory/who/forget", json!({"id": robin})).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(ok(p.post("memory/who/forget", json!({"id": robin, "sure": "forget"})).await)["facts"], 2);
        assert!(p.get("memory/data").await["facts"].as_array().unwrap().is_empty());
        for label in ["Forgot everything about Robin", "Pinned 2 facts", "Merged Birdie into Robin"] { assert_eq!(ok(p.post("memory/undo", json!({})).await)["undone"], label); }
        assert_eq!(p.get("memory/data").await["who"].as_array().unwrap().len(), 2);
        // Another memory file gets the same people and links.
        let saved = p.get("memory/export").await;
        assert_eq!(saved["facts"].as_array().unwrap().iter().filter(|f| f["about"] == "Robin").count(), 1);
        let other = page().await;
        assert_eq!(ok(other.post("memory/import", saved).await)["facts"], 2);
        assert_eq!(other.get("memory/data").await["who"].as_array().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn a_blind_model_and_a_live_microphone_are_explained() {
        let p = page().await;
        let (code, why) = p.post("look", json!({"text": "hi", "pictures": ["data:image/png;base64,iVBORw0KGgo="]})).await;
        assert_eq!((code, why["error"].as_str().unwrap()), (StatusCode::CONFLICT, "Nova's model reads text only."));
        let hear = || p.http.post(format!("{}hear", p.url)).header("x-vtuber", "1").body(vec![0u8; 32000]).send();
        assert_eq!(hear().await.unwrap().status(), StatusCode::CONFLICT, "her own microphone hears it already");
        p.muted.store(true, Ordering::Relaxed);
        let r = hear().await.unwrap();
        assert_eq!((r.status(), r.json::<Value>().await.unwrap()), (StatusCode::OK, json!({"text": ""})));
        let able = p.get("senses").await;
        assert_eq!((&able["sees"], &able["mic_live"], &able["voice"]), (&json!(false), &json!(false), &json!(false)));
        assert_eq!(p.post("read-out", json!({"text": "hi"})).await.0, StatusCode::CONFLICT);
        assert_eq!(p.post("floor", json!({"page": "a", "hold": true})).await.0, StatusCode::OK);
        assert_eq!(p.post("floor", json!({"page": "b", "hold": true})).await.0, StatusCode::CONFLICT);
    }
}
