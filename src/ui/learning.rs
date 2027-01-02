//! The learning page: what she learned waits here for the owner, who says yes or no. All text in
//! it comes from logs and models, so the page writes it as text, never as HTML.

use super::*;
use crate::evolve::explain;
use crate::evolve::learner::Learner;
use crate::evolve::run::Lessons;
use crate::evolve::settings::{self, Settings};
use crate::evolve::store::{Proposal, Store};

/// The page and everything it asks for.
pub(super) fn routes() -> Router<AppState> {
    use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
    Router::new()
        .route("/learning", get(|| async { ([(CACHE_CONTROL, "no-store")], Html(include_str!("learning.html"))) }))
        .route("/learning.js", get(|| async {
            ([(CONTENT_TYPE, "text/javascript; charset=utf-8"), (CACHE_CONTROL, "no-store")], include_str!("learning.js"))
        }))
        .route("/learning/data", get(data))
        .route("/learning/status", get(status))
        .route("/learning/run", post(run))
        .route("/learning/stop", post(stop))
        .route("/learning/settings", post(choose))
        .route("/learning/approve", post(approve))
        .route("/learning/reject", post(reject))
        .route("/learning/undo", post(undo))
        .route("/learning/forget", post(forget))
        .route("/learning/watched", post(watched))
        .route("/learning/emotes/reset", post(reset_emotes))
}

/// The learner for a request. With `change`, the `x-vtuber` header is required too.
fn learner(s: &AppState, headers: &HeaderMap, change: bool) -> Result<Arc<Learner>, Response> {
    book::from_here(headers)?;
    if change { require_vtuber(headers)?; }
    s.learner.clone().ok_or_else(|| err_resp(StatusCode::SERVICE_UNAVAILABLE, "Learning is not available in this window."))
}

/// 409: it no longer fits, for example because another run is going or the file has changed.
fn refused(e: anyhow::Error) -> Response { err_resp(StatusCode::CONFLICT, format!("{e:#}")) }

async fn status(State(s): State<AppState>, headers: HeaderMap) -> Response {
    match learner(&s, &headers, false) { Ok(l) => Json(l.status()).into_response(), Err(r) => r }
}

/// The whole content of the page. `others` are proposals that the cards cannot show.
async fn data(State(s): State<AppState>, headers: HeaderMap) -> Response {
    let l = match learner(&s, &headers, false) { Ok(l) => l, Err(r) => return r };
    let store = l.store();
    let read = tokio::task::spawn_blocking(move || {
        let mut cards: Vec<Value> = store.list().iter().map(|p| explain::card(p, store.fits(p))).collect();
        cards.extend(store.others().into_iter().map(|(id, kind, created)| json!({"id": id, "kind": kind, "created": created, "state": "staged"})));
        (cards, store.own_files())
    }).await;
    let (cards, own) = match read { Ok(x) => x, Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()) };
    let lessons = match &s.brain {
        Some(b) => match b.memory().lessons().await {
            Ok(all) => json!(all.iter().map(|x| json!({"id": x.id, "skill": x.skill_name, "text": if x.skill_name == crate::evolve::motion::LESSONS { crate::evolve::explain::without_codes(&x.lesson) } else { x.lesson.clone() }, "created": x.created, "outcome": x.outcome})).collect::<Vec<_>>()),
            Err(e) => { eprintln!("Could not read the lessons: {e:#}"); Value::Null }
        },
        None => Value::Null,
    };
    let emotes = s.brain.as_ref().map(|b| b.emotes().page(crate::evolve::run::unix_now()));
    let service = settings::service(&l.live_config());
    Json(json!({
        "status": l.status(), "proposals": cards, "own": own, "stage": crate::stage::clips(), "lessons": lessons, "emotes": emotes, "settings": l.settings(),
        "service": service.as_ref().ok(), "no_service": service.as_ref().err().map(|e| format!("{e:#}")),
        "idle_after_min": l.config().evolve.idle_after_min, "idle_every_h": l.config().evolve.idle_every_h,
    })).into_response()
}

/// Starts a run now. It goes on when the page is closed.
async fn run(State(s): State<AppState>, headers: HeaderMap) -> Response {
    let l = match learner(&s, &headers, true) { Ok(l) => l, Err(r) => return r };
    if s.brain.is_none() { return err_resp(StatusCode::SERVICE_UNAVAILABLE, "Nova's brain is off, so she cannot learn right now."); }
    match l.start() { Ok(()) => Json(l.status()).into_response(), Err(e) => refused(e) }
}

async fn stop(State(s): State<AppState>, headers: HeaderMap) -> Response {
    let l = match learner(&s, &headers, true) { Ok(l) => l, Err(r) => return r };
    l.stop();
    Json(l.status()).into_response()
}

/// Saves the choices of the owner. See [`Settings`].
async fn choose(State(s): State<AppState>, headers: HeaderMap, Json(body): Json<Settings>) -> Response {
    let l = match learner(&s, &headers, true) { Ok(l) => l, Err(r) => return r };
    match l.choose(body) { Ok(s) => Json(json!(s)).into_response(), Err(e) => err_resp(StatusCode::BAD_REQUEST, format!("{e:#}")) }
}

#[derive(Deserialize)]
struct IdBody { id: String }

/// Writes the decision down and tells her lessons how it ended.
async fn decide(s: AppState, headers: HeaderMap, id: String, act: fn(&Store, &str) -> anyhow::Result<Proposal>) -> Response {
    let l = match learner(&s, &headers, true) { Ok(l) => l, Err(r) => return r };
    let store = l.store();
    let p = match tokio::task::spawn_blocking(move || act(&store, &id)).await {
        Ok(Ok(p)) => p,
        Ok(Err(e)) => return refused(e),
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    if let Some(b) = &s.brain && let Err(e) = Lessons::Shared(b.memory()).note_outcome(&p).await { eprintln!("The lesson was not updated: {e:#}"); }
    Json(json!({"id": p.id, "state": p.state})).into_response()
}

async fn approve(State(s): State<AppState>, headers: HeaderMap, Json(b): Json<IdBody>) -> Response { decide(s, headers, b.id, Store::approve).await }
async fn reject(State(s): State<AppState>, headers: HeaderMap, Json(b): Json<IdBody>) -> Response { decide(s, headers, b.id, Store::reject).await }
async fn undo(State(s): State<AppState>, headers: HeaderMap, Json(b): Json<IdBody>) -> Response { decide(s, headers, b.id, Store::undo).await }

#[derive(Deserialize)]
struct WatchedBody { id: String, pair: usize, verdict: crate::evolve::motion::Verdict }

/// The owner saw both clips of a pair and says which one is better.
async fn watched(State(s): State<AppState>, headers: HeaderMap, Json(b): Json<WatchedBody>) -> Response {
    let l = match learner(&s, &headers, true) { Ok(l) => l, Err(r) => return r };
    let store = l.store();
    match tokio::task::spawn_blocking(move || store.watched(&b.id, b.pair, b.verdict)).await {
        Ok(Ok(p)) => Json(json!({"id": p.id, "watched": p.clips.iter().filter(|c| c.verdict.is_some()).count()})).into_response(),
        Ok(Err(e)) => refused(e),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
struct LessonBody { id: i64 }

/// Deletes one lesson from her memory.
async fn forget(State(s): State<AppState>, headers: HeaderMap, Json(body): Json<LessonBody>) -> Response {
    if let Err(r) = learner(&s, &headers, true) { return r; }
    let Some(b) = &s.brain else { return err_resp(StatusCode::SERVICE_UNAVAILABLE, "Nova's brain is off, so her lessons are closed.") };
    match b.memory().forget_lesson(body.id).await {
        Ok(true) => Json(json!({"forgotten": 1})).into_response(),
        Ok(false) => err_resp(StatusCode::CONFLICT, "That lesson was already gone."),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}

/// Forgets how people took her emotes. A rule that the owner approved stays until they undo it.
async fn reset_emotes(State(s): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(r) = learner(&s, &headers, true) { return r; }
    let Some(b) = &s.brain else { return err_resp(StatusCode::SERVICE_UNAVAILABLE, "Nova's brain is off, so this is closed.") };
    match b.emotes().reset(&b.memory()).await {
        Ok(()) => Json(json!({"reset": true})).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::BrainConfig;
    use crate::embed::{Embed, FakeEmbed};
    use crate::evolve::learner::Around;
    use crate::evolve::store::tests::{proposal, OLD};
    use crate::llm::FakeLlm;
    use crate::memory::{Lesson, Memory};

    struct Page { tmp: tempfile::TempDir, url: String, brain: Arc<Brain>, store: Store, learner: Arc<Learner> }

    const EVIL: &str = "<img src=x onerror=alert(1)></script><script>alert(1)</script>";

    async fn page() -> Page {
        let tmp = tempfile::tempdir().unwrap();
        for d in ["skills", "persona", "runs"] { std::fs::create_dir(tmp.path().join(d)).unwrap(); }
        std::fs::write(tmp.path().join("skills/gaming.md"), OLD).unwrap();
        std::fs::write(tmp.path().join("persona/actor.md"), "ACTOR").unwrap();
        let at = |p: &str| tmp.path().join(p).to_str().unwrap().to_string();
        let mut cfg = crate::config::Config::default();
        cfg.evolve.dir = at("data/evolve");
        cfg.brain = BrainConfig { skills_dir: at("skills"), own_skills_dir: at("data/skills"), persona_path: at("persona/actor.md"), ..Default::default() };
        let mem = Arc::new(Memory::open(&at("m.db")).await.unwrap());
        let llm = Arc::new(FakeLlm(|_: &[crate::llm::Msg], _| "x".into()));
        let brain = Brain::new(cfg.brain.clone(), Default::default(), llm.clone(), llm, Arc::new(FakeEmbed), mem, "s".into(), Bus::new());
        let no = || -> Box<dyn Fn() -> bool + Send + Sync> { Box::new(|| false) };
        let learner = Learner::new(&cfg, tmp.path().join("runs"), Around { busy: no(), in_call: no(), someone_young: no() }, Some((brain.embedder(), brain.memory())));
        let url = serve_with_avatar_and_mumble(Bus::new(), Default::default(), Default::default(), Default::default(), 0, Some(brain.clone()), 45.0, 30, Default::default(), None, Some(learner.clone())).await.unwrap();
        Page { store: learner.store(), tmp, url, brain, learner }
    }

    impl Page {
        async fn post(&self, path: &str, body: Value) -> (u16, Value) {
            let r = reqwest::Client::new().post(format!("{}learning/{path}", self.url)).header("x-vtuber", "1").json(&body).send().await.unwrap();
            (r.status().as_u16(), r.json().await.unwrap_or_default())
        }
        async fn data(&self) -> Value { reqwest::get(format!("{}learning/data", self.url)).await.unwrap().json().await.unwrap() }
    }

    #[tokio::test]
    async fn the_owner_approves_and_undoes_and_each_click_counts_once() {
        let p = page().await;
        let emb = FakeEmbed.embed("x").unwrap();
        let lesson = p.brain.memory().add_lesson(&Lesson { skill_name: "gaming".into(), cue: "x".into(), lesson: EVIL.into(), outcome: "staged".into(), ..Default::default() }, &emb).await.unwrap();
        let mut one = proposal("p1", "gaming.md", Some(OLD), &format!("{OLD}- One jab, then stop.\n"));
        (one.lesson, one.lesson_ids, one.why) = (EVIL.into(), vec![lesson], EVIL.into());
        p.store.stage(&one).unwrap();

        let d = p.data().await;
        assert_eq!((d["proposals"][0]["state"].as_str(), d["proposals"][0]["why"].as_str(), d["lessons"][0]["text"].as_str()), (Some("staged"), Some(EVIL), Some(EVIL)));
        assert_eq!((d["status"]["on"].as_bool(), d["settings"]["reviewer"].as_str()), (Some(true), Some("service")));

        let id = json!({"id": "p1"});
        let (a, b) = tokio::join!(p.post("approve", id.clone()), p.post("approve", id.clone()));
        let mut codes = [a.0, b.0];
        codes.sort();
        assert_eq!(codes, [200, 409]);
        assert!(p.store.skills.files()["gaming.md"].contains("One jab"));
        assert_eq!(p.data().await["lessons"][0]["outcome"], "approved");
        let (code, v) = p.post("reject", id.clone()).await;
        assert_eq!((code, v["error"].as_str()), (409, Some("This suggestion is already approved.")));
        assert_eq!(p.post("undo", id.clone()).await.0, 200);
        assert_eq!((p.store.skills.files()["gaming.md"].as_str(), p.data().await["lessons"][0]["outcome"].as_str()), (OLD, Some("undone")));

        // One that no longer fits is marked, and approving it anyway writes nothing.
        p.store.stage(&proposal("p2", "gaming.md", Some(OLD), &format!("{OLD}- Two jabs.\n"))).unwrap();
        std::fs::write(p.tmp.path().join("skills/gaming.md"), OLD.replace("Opinions.", "Mine.")).unwrap();
        assert_eq!(p.data().await["proposals"].as_array().unwrap().iter().find(|c| c["id"] == "p2").unwrap()["stale"], true);
        let (code, v) = p.post("approve", json!({"id": "p2"})).await;
        assert!(code == 409 && v["error"].as_str().unwrap().contains("changed since"));
        assert_eq!(p.post("reject", json!({"id": "p2"})).await.0, 200);

        for id in ["../p1", "/etc/passwd", "p1.json", "", EVIL] { assert_eq!(p.post("approve", json!({"id": id})).await.0, 409, "{id}"); }
        assert_eq!((p.post("forget", json!({"id": lesson})).await.0, p.post("forget", json!({"id": lesson})).await.0), (200, 409));
        assert_eq!(p.data().await["lessons"], json!([]));
    }

    #[tokio::test]
    async fn the_owner_sees_how_emotes_land_and_can_start_over() {
        let p = page().await;
        p.brain.emotes().liked("gesture:dance", crate::emotes::Moment::Joke, 4, crate::evolve::run::unix_now());
        let item = p.data().await["emotes"]["items"][0].clone();
        assert_eq!((item["emote"].as_str(), item["moment"].as_str(), item["verdict"].as_str(), item["responses"].as_u64()), (Some("dance"), Some("joking"), Some("lands"), Some(4)));
        assert_eq!(p.post("emotes/reset", json!({})).await.0, 200);
        assert_eq!(p.data().await["emotes"]["items"], json!([]));
    }

    #[tokio::test]
    async fn other_sites_can_neither_read_nor_change_anything() {
        let p = page().await;
        p.store.stage(&proposal("p1", "gaming.md", Some(OLD), &format!("{OLD}- One jab.\n"))).unwrap();
        let c = reqwest::Client::new();
        for path in ["run", "stop", "settings", "approve", "reject", "undo", "forget", "watched", "emotes/reset"] {
            let send = |r: reqwest::RequestBuilder| r.json(&json!({"id": "p1", "reviewer": "service", "pair": 0, "verdict": "better"})).send();
            let url = format!("{}learning/{path}", p.url);
            let bare = send(c.post(&url)).await.unwrap().status();
            let elsewhere = send(c.post(&url).header("x-vtuber", "1").header("host", "evil.example")).await.unwrap().status();
            // The lesson's id is a number there, so that body is refused even earlier.
            let want = |s: StatusCode| s == 403 || (path == "forget" && s == 422);
            assert!(want(bare) && want(elsewhere), "{path}: {bare} {elsewhere}");
        }
        for path in ["", "events", "status", "speakers", "mutes", "voices", "situation", "audit/turns", "thoughts", "thoughts/1", "integrations/mumble", "studio/", "no-such-page", "learning/data", "learning/status"] {
            for host in ["evil.example", "evil.example:8766", "127.0.0.1.evil.example", "localhost.evil.example:80"] {
                assert_eq!(c.get(format!("{}{path}", p.url)).header("host", host).send().await.unwrap().status(), 403, "{path} {host}");
            }
        }
        for path in ["say", "chat", "mute", "voice", "brain", "interrupt", "integrations/mumble/disconnect"] {
            let r = c.post(format!("{}{path}", p.url)).header("x-vtuber", "1").header("host", "evil.example").json(&json!({})).send().await.unwrap();
            assert_eq!(r.status(), 403, "{path}");
        }
        for host in ["127.0.0.1:8766", "localhost:8766", "[::1]:8766"] {
            assert_eq!(c.get(format!("{}status", p.url)).header("host", host).send().await.unwrap().status(), 200, "{host}");
        }
        assert_eq!(c.post(format!("{}learning/forget", p.url)).json(&json!({"id": 1})).send().await.unwrap().status(), 403);
        assert_eq!(p.store.load("p1").unwrap().state.as_str(), "staged");
    }

    #[tokio::test]
    async fn the_reviewer_is_chosen_here_and_no_other_way() {
        let p = page().await;
        assert_eq!(p.post("settings", json!({"reviewer": "off"})).await.0, 200);
        assert_eq!(p.post("run", json!({})).await.0, 409, "off");
        let choose = |reviewer: &str, address: &str| p.post("settings", json!({"reviewer": reviewer, "address": address, "model": "qwen", "idle": true}));
        assert_eq!(choose("local", "https://api.elsewhere.org/v1").await.0, 400);
        assert_eq!(choose("local", "https://api.typesafe.ai").await.0, 400);
        assert_eq!(choose("everyone", "").await.0, 422);
        assert!(!p.learner.settings().idle && p.data().await["status"]["on"] == false, "a refused choice changes nothing");
        let (code, v) = choose("local", "127.0.0.1:9").await;
        assert_eq!((code, v["address"].as_str()), (200, Some("http://127.0.0.1:9/v1")));
        let d = p.data().await;
        assert_eq!((d["status"]["on"].as_bool(), d["settings"]["idle"].as_bool()), (Some(true), Some(true)));
        // auto_apply is exposed for the Learning page toggle while config stays false.
        assert_eq!(d["settings"]["auto_apply"].as_bool(), Some(true));
        assert_eq!(p.post("settings", json!({"reviewer": "off", "auto_apply": true})).await.0, 200);
        assert!(!p.learner.config().evolve.auto_apply);
    }

    #[tokio::test]
    async fn a_change_to_her_moves_needs_someone_who_watched() {
        use crate::evolve::motion::Clips;
        use crate::moves::motion::BUILT_IN;
        let p = page().await;
        let _ = std::fs::remove_dir_all(crate::moves::motion::folder());
        let after = BUILT_IN.replace("a spin takes 2.5", "a spin takes 3.2");
        let pair = |about: &str| Clips { about: about.into(), liked: false, old: json!({"poses": []}), new: json!({"poses": []}), old_score: Default::default(), new_score: Default::default(), verdict: None };
        p.store.stage(&Proposal { kind: "motion".into(), clips: vec![pair(EVIL), pair("waves")], ..proposal("m1", "motion.md", Some(BUILT_IN), &after) }).unwrap();
        let d = p.data().await;
        assert_eq!((d["proposals"][0]["kind"].as_str(), d["proposals"][0]["clips"][0]["about"].as_str(), d["proposals"][0]["stale"].as_bool()), (Some("motion"), Some(EVIL), Some(false)));
        let id = json!({"id": "m1"});
        let (code, v) = p.post("approve", id.clone()).await;
        assert!(code == 409 && v["error"].as_str().unwrap().contains("Watch at least one"), "{v}");
        assert_eq!(p.post("watched", json!({"id": "m1", "pair": 9, "verdict": "better"})).await.0, 409);
        assert_eq!(p.post("watched", json!({"id": "m1", "pair": 0, "verdict": "lovely"})).await.0, 422);
        assert_eq!(p.post("watched", json!({"id": "m1", "pair": 0, "verdict": "better"})).await, (200, json!({"id": "m1", "watched": 1})));
        assert_eq!(p.post("approve", id.clone()).await.0, 200);
        assert!(p.store.motion_text().contains("a spin takes 3.2") && p.data().await["own"][0]["kind"] == "motion");
        assert_eq!(p.post("undo", id).await.0, 200);
        assert_eq!(p.store.motion_text(), BUILT_IN);
    }

    #[tokio::test]
    async fn the_page_and_its_script_are_served_with_a_link_from_every_page() {
        let p = page().await;
        let get = |path: &'static str| { let url = format!("{}{path}", p.url); async move { reqwest::get(url).await.unwrap().text().await.unwrap() } };
        assert!(get("learning").await.contains("/learning.js") && get("nav.js").await.contains("'/learning'"));
        let js = get("learning.js").await;
        for bad in ["innerHTML", "outerHTML", "insertAdjacentHTML", "document.write", "eval("] { assert!(!js.contains(bad), "{bad}"); }
    }
}
