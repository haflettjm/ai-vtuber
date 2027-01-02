//! Full diagnostics, actionable health analyzer, and interactive debugging suite (`/debug`).
//! Aggregates backend latency histograms, correlated traces, per-window 3D stage and ARKit-52
//! face telemetry, custom moves audit metrics, skill overrides, and live actions.

use super::{err_resp, require_vtuber, AppState};
use axum::http::{header::CACHE_CONTROL, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{extract::State, Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::Path;

const PAGE: &str = include_str!("debug.html");

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/debug", get(|| async { ([(CACHE_CONTROL, "no-store")], Html(PAGE)) }))
        .route(
            "/debug.js",
            get(|| async {
                (
                    [(axum::http::header::CONTENT_TYPE, "text/javascript; charset=utf-8"), (CACHE_CONTROL, "no-store")],
                    include_str!("debug.js"),
                )
            }),
        )
        .route("/debug/bundle", get(bundle))
        .route("/debug/moves/purge-auto", post(purge_auto_moves))
        .route("/debug/skills/clear-overrides", post(clear_skill_overrides))
}

fn find_shadowed_skills() -> Vec<String> {
    let data_dir = Path::new("data/skills");
    let builtin_dir = Path::new("skills");
    let Ok(rd) = std::fs::read_dir(data_dir) else { return Vec::new() };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.ends_with(".md") && builtin_dir.join(&name).is_file() {
            out.push(name);
        }
    }
    out.sort();
    out
}

fn tail_recent_run(limit: usize) -> Value {
    let Ok(rd) = std::fs::read_dir("runs") else { return json!({ "file": null, "events": [] }) };
    let mut files: Vec<_> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("jsonl"))
        .collect();
    files.sort();
    let Some(latest) = files.pop() else { return json!({ "file": null, "events": [] }) };
    let file_name = latest.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let Ok(text) = std::fs::read_to_string(&latest) else { return json!({ "file": file_name, "events": [] }) };
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(limit);
    let events: Vec<Value> = lines[start..]
        .iter()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .collect();
    json!({ "file": file_name, "events": events })
}

async fn bundle(State(s): State<AppState>) -> Response {
    let stage_latest = crate::stage::live_motion();
    let stage_windows = crate::stage::live_windows();
    let moves_summary = crate::moves::audit_summary();
    let skill_overrides = find_shadowed_skills();
    let findings = crate::telemetry::actionable_diagnostics(&stage_latest, &moves_summary, &skill_overrides);
    let telemetry = crate::telemetry::snapshot(s.machine.read());
    let brains = {
        use crate::llm::brains::BrainRole;
        match crate::llm::brains::Brains::shared() {
            Some(b) => json!({
                "active": b.now_for(BrainRole::Speaker).key,
                "selected": {
                    "speaker": b.now_for(BrainRole::Speaker).key,
                    "thinker": b.now_for(BrainRole::Thinker).key,
                    "vision": b.now_for(BrainRole::Vision).key,
                },
                "models": {
                    "speaker": b.now_for(BrainRole::Speaker).llm.model,
                    "thinker": b.now_for(BrainRole::Thinker).llm.model,
                    "vision": b.now_for(BrainRole::Vision).llm.model,
                },
            }),
            None => json!({}),
        }
    };
    let thoughts = crate::thoughts::since(0);
    let recent_calls: Vec<Value> = thoughts["entries"]
        .as_array()
        .map(|arr| arr.iter().filter(|e| e["kind"] == "model_call").rev().take(20).cloned().collect())
        .unwrap_or_default();
    let recent_steps: Vec<Value> = thoughts["entries"]
        .as_array()
        .map(|arr| arr.iter().filter(|e| e["kind"] != "model_call").rev().take(30).cloned().collect())
        .unwrap_or_default();
    let (pi_status, rag_status, social_learning, flagged_moves, mode) = match &s.brain {
        Some(b) => (
            b.pi_harness().map(|p| p.status()).unwrap_or_else(|| json!({ "enabled": false })),
            b.memory().rag_status().await.ok().and_then(|r| serde_json::to_value(r).ok()).unwrap_or_else(|| json!({})),
            b.social_snapshot(),
            b.flagged_vision_moves(),
            b.persona_mode().as_str(),
        ),
        None => (json!({ "enabled": false }), json!({}), json!({}), Vec::new(), "off"),
    };
    let mut findings = findings;
    if !flagged_moves.is_empty() {
        let names: Vec<String> = flagged_moves.iter().map(|(n, _)| n.clone()).collect();
        findings.push(json!({
            "severity": "warn",
            "code": "vision_flagged_moves",
            "subsystem": "moves",
            "metric": "vision_flagged_count",
            "value": flagged_moves.len(),
            "target": "0 flagged",
            "summary": format!("Vision self-critique flagged {} move(s) for low score or clipping: {}", names.len(), names.join(", ")),
            "suggested_action": "Auto moves are skipped automatically; inspect saved moves on /debug and rebuild or remove if needed.",
        }));
    }
    let mut snap_meta = crate::stage::stream_meta(
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs_f64(),
    );
    if let (Some(obj), Some(sn)) = (snap_meta.as_object_mut(), s.stage_snapshot.lock().unwrap().as_ref()) {
        obj.insert("width".into(), json!(sn.width));
        obj.insert("height".into(), json!(sn.height));
        obj.insert("scene".into(), json!(sn.scene));
        obj.insert("facing_deg".into(), json!(sn.facing_deg));
        obj.insert("camera_shot".into(), json!(sn.camera_shot));
    }

    let health_score = {
        let mut score = 100i32;
        for f in &findings {
            score -= if f["severity"] == "error" { 20 } else { 8 };
        }
        score.clamp(0, 100)
    };

    (
        [(CACHE_CONTROL, "no-store")],
        Json(json!({
            "health_score": health_score,
            "findings": findings,
            "persona_mode": mode,
            "brains": brains,
            "stage": {
                "watched": crate::stage::watched(),
                "look": crate::stage::look(),
                "latest": stage_latest,
                "windows": stage_windows,
                "snapshot": snap_meta,
            },
            "moves": moves_summary,
            "skills": {
                "shadowed_overrides": skill_overrides,
            },
            "telemetry": telemetry,
            "pi": pi_status,
            "rag": rag_status,
            "social_learning": social_learning,
            "recent_model_calls": recent_calls,
            "recent_steps": recent_steps,
            "recent_run": tail_recent_run(35),
        })),
    )
        .into_response()
}

#[derive(Deserialize)]
struct PurgeBody {
    #[serde(default)]
    only_bad: bool,
}

async fn purge_auto_moves(State(s): State<AppState>, headers: HeaderMap, body: Option<Json<PurgeBody>>) -> Response {
    if let Err(r) = require_vtuber(&headers) {
        return r;
    }
    let only_bad = body.is_some_and(|b| b.only_bad);
    let removed = crate::moves::purge_auto(only_bad);
    if let Some(b) = &s.brain {
        b.clear_move_grades(&removed);
    }
    Json(json!({ "ok": true, "removed": removed.len(), "names": removed, "only_bad": only_bad })).into_response()
}

async fn clear_skill_overrides(headers: HeaderMap) -> Response {
    if let Err(r) = require_vtuber(&headers) {
        return r;
    }
    let data_dir = Path::new("data/skills");
    let mut removed = Vec::new();
    for name in find_shadowed_skills() {
        let p = data_dir.join(&name);
        if let Err(e) = std::fs::remove_file(&p) {
            return err_resp(StatusCode::INTERNAL_SERVER_ERROR, format!("Could not remove {name}: {e}"));
        }
        removed.push(name);
    }
    Json(json!({ "ok": true, "removed": removed })).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::Bus;

    #[tokio::test]
    async fn debug_routes_serve_bundle_and_guard_mutations() {
        let dir = tempfile::tempdir().unwrap();
        let url = super::super::serve_with_brain(
            Bus::new(), Default::default(), Default::default(), Default::default(),
            0, None, 45.0, 30, dir.path().join("a.vrm"),
        ).await.unwrap();
        let client = reqwest::Client::new();
        let html = client.get(format!("{url}debug")).send().await.unwrap();
        assert_eq!(html.status(), StatusCode::OK);
        let bundle: Value = client.get(format!("{url}debug/bundle")).send().await.unwrap().json().await.unwrap();
        assert!(bundle["health_score"].is_number());
        assert!(bundle["findings"].is_array());
        assert!(bundle["moves"].is_object());
        assert!(bundle["stage"].is_object());
        let refused = client.post(format!("{url}debug/moves/purge-auto")).json(&json!({ "only_bad": true })).send().await.unwrap();
        assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    }
}
