//! Tests for the counting of model use, and a check that no request goes around it.

use super::*;
use crate::llm::{LlmConfig, OpenAiCompat};
use axum::response::IntoResponse;

fn key(model: &str, job: &str) -> Key { Key { host: "h".into(), model: model.into(), job: job.into(), unit: "tokens".into() } }
fn used(input: u64, cached: u64, output: u64) -> Totals {
    let sum = |n| Sum { n: 1, sum: n };
    Totals { calls: 1, input: sum(input), cached: sum(cached), cached_of: input, output: sum(output), ..Default::default() }
}

#[test]
fn reads_every_providers_figures_without_counting_cache_twice() {
    let f = |v: Value| Figures::read(&v);
    let live = f(json!({"prompt_tokens":18,"completion_tokens":10,"total_tokens":28,"prompt_tokens_details":{"cached_tokens":4,"created_cache_tokens":2},
        "completion_tokens_details":{"reasoning_tokens":3},"cost":6.48e-06})).unwrap();
    assert_eq!(live, Figures { input: Some(18), cached: Some(4), cache_write: Some(2), output: Some(10), reasoning: Some(3), cost: Some(6.48e-06) });
    // tabbyAPI: cached tokens, but no reasoning count and no cost.
    let tabby = f(json!({"prompt_tokens":100,"prompt_tokens_details":{"cached_tokens":90},"completion_tokens":7,"total_tokens":107,
        "completion_tokens_details":{"accepted_prediction_tokens":0,"rejected_prediction_tokens":0}})).unwrap();
    assert_eq!((tabby.input, tabby.cached, tabby.reasoning, tabby.cost), (Some(100), Some(90), None, None));
    let operator = f(json!({"input_tokens":42,"output_tokens":0})).unwrap();
    assert_eq!((operator.input, operator.output, operator.cached), (Some(42), Some(0), None));
    let anthropic = f(json!({"input_tokens":10,"cache_read_input_tokens":80,"cache_creation_input_tokens":5,"output_tokens":1})).unwrap();
    assert_eq!((anthropic.input, anthropic.cached, anthropic.cache_write), (Some(95), Some(80), Some(5)));
    let gateway = f(json!({"prompt_tokens":95,"cache_read_input_tokens":80,"completion_tokens":1})).unwrap();
    assert_eq!((gateway.input, gateway.cached), (Some(95), Some(80)));
    assert_eq!(f(json!({"prompt_tokens":0,"completion_tokens":0})), None);
    assert_eq!(f(Value::Null), None);
}

#[test]
fn unreported_figures_stay_unknown_and_the_hit_rate_uses_only_calls_that_report_it() {
    let mut book = Book::default();
    book.0.insert(key("a", "x"), used(100, 50, 5));
    book.0.insert(key("b", "x"), Totals { calls: 1, input: Sum { n: 1, sum: 900 }, ..Default::default() });
    let v = book.view(None);
    assert_eq!(v["models"][1]["cached"], Value::Null);
    assert_eq!(v["models"][1]["cache_hit_pct"], Value::Null);
    assert_eq!(v["models"][1]["cost_usd"], Value::Null);
    assert_eq!((v["total"]["input"].as_u64(), v["total"]["cache_hit_pct"].as_f64()), (Some(1000), Some(50.0)));
    assert_eq!(v["total"]["reported_by"]["cached"], 1);
}

#[test]
fn totals_survive_a_restart_and_two_programs_can_share_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("data/usage.json");
    let (a, b) = (Meter::new(), Meter::new());
    a.open(&path, None);
    b.open(&path, None);
    a.note(key("m", SPEAKING), used(100, 60, 10));
    a.save().unwrap();
    b.note(key("m", THINKING), used(1000, 0, 1));
    b.save().unwrap();
    a.note(key("m", SPEAKING), used(5, 5, 5));
    let totals = |m: &Meter| { let v = m.view(0); [&v["all"], &v["today"], &v["session"]].map(|s| s["total"]["input"].as_u64()) };
    assert_eq!(totals(&a), [Some(105), Some(105), Some(105)], "counts show before they are saved");
    a.save().unwrap();
    let again = Meter::new();
    let handed = serde_json::to_string(&(77u64, &a.state.lock().unwrap().session)).unwrap();
    again.open(&path, Some(&handed));
    assert_eq!(totals(&again), [Some(1105), Some(1105), Some(105)]);
    assert_eq!(again.view(0)["session"]["since"], 77);
    let fresh = Meter::new();
    fresh.open(&path, None);
    assert_eq!(totals(&fresh), [Some(1105), Some(1105), None]);
    assert_eq!(fresh.view(now() + SLOT_S)["today"]["total"]["calls"], 0, "tomorrow starts empty");

    std::fs::write(&path, "{ half a fi").unwrap();
    fresh.note(key("m", SPEAKING), used(1, 0, 0));
    fresh.save().unwrap();
    let after = Meter::new();
    after.open(&path, None);
    assert_eq!(totals(&after)[0], Some(1106), "a file damaged while running is written again from memory");
    assert!(std::fs::read_dir(path.parent().unwrap()).unwrap().any(|f| f.unwrap().file_name().to_string_lossy().contains("damaged")));
}

#[test]
fn counts_are_kept_when_a_save_fails() {
    let dir = tempfile::tempdir().unwrap();
    let blocked = dir.path().join("data");
    std::fs::write(&blocked, "not a folder").unwrap();
    let m = Meter::new();
    m.open(&blocked.join("usage.json"), None);
    m.note(key("m", SPEAKING), used(9, 0, 1));
    assert!(m.save().is_err());
    std::fs::remove_file(&blocked).unwrap();
    m.save().unwrap();
    assert_eq!(read(&blocked.join("usage.json")).unwrap().unwrap().all.0[&key("m", SPEAKING)].input.sum, 9);
}

#[test]
fn list_price_is_kept_apart_from_reported_cost() {
    let list = json!({"data":[{"id":"m","pricing":{"prompt":"0.000001","completion":"0.00001","input_cache_read":"0.0000001"}},{"id":"auto","pricing":{"prompt":"-1","completion":"-1"}},{"id":"free"}]});
    assert!(Price::from_models(&list, "auto").is_none() && Price::from_models(&list, "free").is_none());
    let m = Meter::new();
    m.price("h", "m", Price::from_models(&list, "m").unwrap());
    m.note(key("m", SPEAKING), Totals { cost: Sum { n: 1, sum: 0.5 }, ..used(1000, 400, 10) });
    let t = &m.view(0)["all"]["total"];
    assert_eq!(t["cost_usd"], 0.5);
    assert!((t["estimate_usd"].as_f64().unwrap() - (600e-6 + 40e-6 + 100e-6)).abs() < 1e-12);
}

#[test]
fn openscale_schema_24_modality_pricing_is_parsed() {
    let list = json!({
        "data": [{
            "id": "deepseek/deepseek-v4.1-flash-abliterated:fast",
            "input_modalities": [
                {
                    "type": "text",
                    "pricing": [
                        {"type": "prompt", "unit": "token", "cost_usd": "0.00000012"},
                        {"type": "cached_prompt", "unit": "token", "cost_usd": "0.000000025"}
                    ]
                },
                {"type": "image"}
            ],
            "output_modalities": [
                {
                    "type": "text",
                    "pricing": [
                        {"type": "completion", "unit": "token", "cost_usd": "0.00000045"}
                    ]
                }
            ]
        }]
    });
    let price = Price::from_models(&list, "deepseek/deepseek-v4.1-flash-abliterated:fast").unwrap();
    let fig = Figures { input: Some(1_000_000), cached: Some(200_000), output: Some(100_000), ..Default::default() };
    let expected = 800_000.0 * 0.00000012 + 200_000.0 * 0.000000025 + 100_000.0 * 0.00000045;
    assert!((price.of(&fig).unwrap() - expected).abs() < 1e-12);
}

/// Every end a call can have, through the real client against a server that reports known usage.
#[tokio::test]
async fn counts_streams_failures_retries_and_calls_that_were_cut_off() {
    use axum::{body::Body, http::StatusCode, routing::post, Json, Router};
    let loading = Arc::new(AtomicBool::new(true));
    let app = Router::new().route("/v1/chat/completions", post(move |Json(q): Json<Value>| {
        let (first, ask) = (loading.swap(false, Ordering::Relaxed), q["messages"][0]["content"].as_str().unwrap().to_string());
        async move {
            let usage = json!({"prompt_tokens":100,"completion_tokens":20,"prompt_tokens_details":{"cached_tokens":64},"cost":0.25});
            if first { return StatusCode::SERVICE_UNAVAILABLE.into_response(); }
            if ask == "fail" { return (StatusCode::INTERNAL_SERVER_ERROR, "{}").into_response(); }
            if q["stream"] != true { return Json(json!({"choices":[{"message":{"content":"x"}}],"usage":usage})).into_response(); }
            let word = "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}],\"usage\":null}\n\n".to_string();
            if ask == "hang" {
                let never = futures::stream::once(async { Ok::<_, std::io::Error>(word) }).chain(futures::stream::pending());
                return Body::from_stream(never).into_response();
            }
            // The usage arrives in pieces that do not match its lines.
            let all = format!("{word}data: {}\n\ndata: [DONE]\n\n", json!({"choices":[],"usage":usage}));
            let (a, b) = all.split_at(all.len() - 40);
            let parts = [a.to_string(), b.to_string()].map(Ok::<_, std::io::Error>);
            Body::from_stream(futures::stream::iter(parts)).into_response()
        }
    }));
    use futures::StreamExt;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let base_url = format!("http://user:pass@{host}/v1?key=secret");
    assert_eq!(host_of(&base_url), host, "an address is stored without its secrets");
    let api = Arc::new(OpenAiCompat::from_env(&LlmConfig { base_url: format!("http://{host}/v1"), model: "m".into(), ..Default::default() }).unwrap());
    let (speaker, thinker) = (tagged(api.clone(), SPEAKING), tagged(api.clone(), THINKING));
    let ask = |t: &str| vec![Msg::user(t)];

    thinker.chat(ask("think"), true).await.unwrap();
    speaker.chat_stream(ask("hi"), false, Box::new(|_| {})).await.unwrap();
    assert!(speaker.chat(ask("fail"), false).await.is_err());
    speaker.warm(ask("hi")).await.unwrap();
    api.chat(ask("untagged"), false).await.unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let cut = tokio::spawn({
        let speaker = speaker.clone();
        async move { speaker.chat_stream(ask("hang"), false, Box::new(move |_| { let _ = tx.send(()); })).await.map(|_| ()) }
    });
    rx.recv().await.unwrap();
    cut.abort();
    let _ = cut.await;

    let book = Book(METER.state.lock().unwrap().session.0.iter().filter(|(k, _)| k.host == host).map(|(k, t)| (k.clone(), t.clone())).collect());
    let v = book.view(None);
    let t = &v["total"];
    // 4 answers of 100 in, 64 from cache, 20 out. The 503 while loading ran no model.
    assert_eq!([&t["calls"], &t["failed"], &t["cancelled"], &t["unknown"]].map(|n| n.as_u64().unwrap()), [6, 1, 1, 2]);
    assert_eq!([&t["input"], &t["cached"], &t["output"]].map(|n| n.as_u64().unwrap()), [400, 256, 80]);
    assert_eq!((t["cost_usd"].as_f64(), &t["reasoning"], &t["estimate_usd"]), (Some(1.0), &Value::Null, &Value::Null));
    let jobs: Vec<_> = v["jobs"].as_array().unwrap().iter().map(|j| (j["job"].as_str().unwrap(), j["calls"].as_u64().unwrap())).collect();
    assert_eq!(jobs, [(OTHER, 1), (SPEAKING, 3), (THINKING, 1), (WARMING, 1)]);
}

#[tokio::test]
async fn characters_count_when_sent_and_keep_what_the_provider_bills() {
    use axum::{http::StatusCode, routing::post, Router};
    let app = Router::new().route("/ok", post(|| async { ([("character-cost", "3")], "sound") })).route("/bad", post(|| async { StatusCode::UNAUTHORIZED }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    for path in ["ok", "bad"] {
        let url = format!("http://{host}/{path}");
        let mut r = send(Call::characters(&url, "voice", "héllo"), reqwest::Client::new().post(&url)).await.unwrap();
        while r.chunk().await.unwrap().is_some() {}
    }
    let s = METER.state.lock().unwrap();
    let t = s.session.0.iter().find(|(k, _)| k.host == host).unwrap().1;
    assert_eq!((t.calls, t.failed, t.amount, t.billed, t.input.n), (2, 1, 5.0, Sum { n: 1, sum: 3 }, 0));
}

#[tokio::test]
async fn turn_decisions_count_also_when_they_come_too_late() {
    use axum::{routing::post, Json, Router};
    let late = Arc::new(AtomicBool::new(false));
    let app = Router::new().route("/v1/systemone", post(move || {
        let wait = late.swap(true, Ordering::Relaxed);
        async move {
            if wait { tokio::time::sleep(Duration::from_secs(5)).await; }
            Json(json!({"answers":{"turn_complete":{"noul":0.9},"addressed_to_nova":{"noul":0.9},"user_wants_floor":{"noul":0.1}},"usage":{"input_tokens":42,"output_tokens":0}}))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let cfg = crate::operator::OperatorConfig { backend: "jev".into(), base_url: format!("http://{host}"), api_key_env: "PATH".into(), timeout_ms: 300, ..Default::default() };
    let op = crate::operator::Operator::from_config(cfg);
    for source in ["jev", "local"] {
        assert_eq!(op.evaluate(&Default::default(), &crate::events::Bus::new()).await.source, source);
    }
    let s = METER.state.lock().unwrap();
    let (k, t) = s.session.0.iter().find(|(k, _)| k.host == host).unwrap();
    assert_eq!((k.job.as_str(), t.calls, t.unknown, t.input.sum), (TURNS, 2, 1, 42));
}

#[test]
fn jev_decisions_compute_list_price_billing_and_summary() {
    let m = Meter::new();
    let k = Key { host: "api.typesafe.ai".into(), model: "jev-1.14.0".into(), job: TURNS.into(), unit: "tokens".into() };
    // First call reports input_tokens and output_tokens (101 free output tokens).
    m.note(k.clone(), Totals { calls: 1, input: Sum { n: 1, sum: 950 }, output: Sum { n: 1, sum: 101 }, ..Default::default() });
    // Second call omits output_tokens entirely; output is free so estimate must still compute.
    m.note(k.clone(), Totals { calls: 1, input: Sum { n: 1, sum: 1050 }, ..Default::default() });
    // Third call timed out with no usage report.
    m.note(k, Totals { calls: 1, cancelled: 1, unknown: 1, ..Default::default() });

    let view = m.view(0);
    let jev = &view["session"]["jev"];
    let expected_cost = 2000.0 * (JEV_USD_PER_1M_INPUT / 1_000_000.0);
    assert_eq!(jev["calls"], 3);
    assert_eq!(jev["cancelled"], 1);
    assert_eq!(jev["unknown"], 1);
    assert_eq!(jev["input_tokens"], 2000);
    assert_eq!(jev["output_tokens"], 101);
    assert_eq!(jev["rate_per_1m_input_usd"], JEV_USD_PER_1M_INPUT);
    assert_eq!(jev["cost_usd"], Value::Null);
    assert!((jev["estimate_usd"].as_f64().unwrap() - expected_cost).abs() < 1e-12);
    assert!((jev["effective_cost_usd"].as_f64().unwrap() - expected_cost).abs() < 1e-12);
    assert_eq!(jev["avg_input_tokens"], 1000.0);
}

/// A new caller must not go around the count: outside this module and tests, nothing sends a request.
#[test]
fn every_request_goes_through_this_module() {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for p in std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()) {
            if p.is_dir() { walk(&p, out) } else if p.extension().is_some_and(|e| e == "rs") { out.push(p) }
        }
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = vec![];
    walk(&src, &mut files);
    let mut checked = 0;
    for f in files.iter().filter(|f| !f.starts_with(src.join("usage")) && **f != src.join("usage.rs")) {
        let text = std::fs::read_to_string(f).unwrap();
        // Test modules start at the left margin and end with a brace there.
        let mut code = String::new();
        let mut rest = text.as_str();
        while let Some(at) = rest.find("#[cfg(test)]\nmod ") {
            code.push_str(&rest[..at]);
            let block = &rest[at..];
            rest = if block.lines().nth(1).unwrap().ends_with(';') { &block[13..] } else { block.find("\n}\n").map_or("", |e| &block[e + 3..]) };
        }
        code.push_str(rest);
        let squeezed: String = code.split_whitespace().collect();
        for direct in [".send().await", ".send();", ".send()=>", ".send())", ".send(),", ".execute(req", "reqwest::get("] {
            assert!(!squeezed.contains(direct), "{} sends a request that is not counted: use usage::send for models, usage::send_free for the rest", f.display());
        }
        checked += 1;
    }
    assert!(checked > 40);
}
