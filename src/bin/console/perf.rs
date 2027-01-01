//! View 4: Performance & Observability dashboard from `GET /telemetry` and `GET /usage`.
use super::client::WorkerCmd;
use super::icons::Icon;
use super::state::ConsoleState;
use super::{card, meter_row, title, ACCENT, BG, BLUE, GREEN, MUTED, RED, RULE, WHITE};
use eframe::egui::{self, RichText};
use serde_json::Value;

const STAGES: [(&str, &str); 9] = [
    ("mouth_to_ear_ms", "Mouth to ear"),
    ("barge_in_stop_ms", "Barge-in stop"),
    ("asr_ms", "ASR"),
    ("operator_ms", "Operator"),
    ("memory_retrieve_ms", "Memory retrieve"),
    ("speaker_total_ms", "Speaker LLM"),
    ("tts_ttfa_ms", "TTS first audio"),
    ("turn_total_ms", "Turn total"),
    ("pi_run_ms", "Pi harness"),
];

pub fn show(
    ui: &mut egui::Ui,
    state: &mut ConsoleState,
    send: &mut dyn FnMut(WorkerCmd),
) {
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.fill(BG).inner_margin(14))
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("perf_scroll")
                .show(ui, |ui| {
                    title(ui, Icon::Chart, "Performance & Observability");
                    ui.add_space(8.0);

                    machine_card(ui, &state.telemetry);
                    ui.add_space(8.0);
                    waterfall_card(ui, &state.telemetry);
                    ui.add_space(8.0);
                    traces_card(ui, state, send);
                    ui.add_space(8.0);
                    usage_card(ui, &state.usage);
                });
        });
}

fn machine_card(ui: &mut egui::Ui, tel: &Value) {
    card().show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            title(ui, Icon::Chart, "Backend Resources & Event Bus");
            ui.add_space(12.0);
            let rate = tel["bus_events_per_s"].as_f64().unwrap_or(0.0);
            let lagged = tel["counters"]["bus_lagged_total"].as_u64().unwrap_or(0);
            let missed = tel["counters"]["bus_missed_events_total"].as_u64().unwrap_or(0);
            let uptime = tel["uptime_s"].as_f64().unwrap_or(0.0) as u64;
            ui.label(RichText::new(format!("Uptime {uptime}s")).size(12.0).monospace().color(MUTED));
            ui.label(RichText::new(format!("Bus {rate:.1}/s")).size(12.0).monospace().color(BLUE));
            ui.label(
                RichText::new(format!("Lag {lagged} (missed {missed})"))
                    .size(12.0)
                    .monospace()
                    .color(if lagged > 0 { ACCENT } else { GREEN }),
            );
        });
        ui.add_space(4.0);
        let m = &tel["machine"];
        let cpu = m["cpu_pct"].as_f64().unwrap_or(0.0) as f32;
        let nova_cpu = m["nova_cpu_pct"].as_f64().unwrap_or(0.0) as f32;
        let ram_used = m["ram_used"].as_f64().unwrap_or(0.0);
        let ram_total = m["ram_total"].as_f64().unwrap_or(1.0).max(1.0);
        let gpu_busy = m["gpu"]["busy_pct"].as_f64().unwrap_or(0.0) as f32;
        let vram_used = m["gpu"]["vram_used"].as_f64().unwrap_or(0.0);
        let vram_total = m["gpu"]["vram_total"].as_f64().unwrap_or(0.0);

        meter_row(ui, "CPU", (cpu / 100.0).clamp(0.0, 1.0), format!("{cpu:.0}%"), BLUE);
        meter_row(ui, "Nova", (nova_cpu / 100.0).clamp(0.0, 1.0), format!("{nova_cpu:.0}%"), GREEN);
        meter_row(
            ui,
            "RAM",
            (ram_used / ram_total).clamp(0.0, 1.0) as f32,
            format!("{:.1}/{:.1}G", ram_used / 1e9, ram_total / 1e9),
            ACCENT,
        );
        if vram_total > 0.0 {
            meter_row(
                ui,
                "GPU",
                (gpu_busy / 100.0).clamp(0.0, 1.0),
                format!("{gpu_busy:.0}%"),
                BLUE,
            );
            meter_row(
                ui,
                "VRAM",
                (vram_used / vram_total).clamp(0.0, 1.0) as f32,
                format!("{:.1}/{:.1}G", vram_used / 1e9, vram_total / 1e9),
                ACCENT,
            );
        } else {
            ui.label(RichText::new("GPU/VRAM metrics unavailable on this backend").size(12.0).color(MUTED));
        }
    });
}

fn waterfall_card(ui: &mut egui::Ui, tel: &Value) {
    card().show(ui, |ui| {
        title(ui, Icon::Chart, "Stage Latency Waterfall (5m / Session)");
        ui.add_space(4.0);
        let hists = &tel["histograms"];
        egui::Grid::new("perf_waterfall")
            .num_columns(5)
            .striped(true)
            .spacing([18.0, 5.0])
            .show(ui, |ui| {
                for h in ["Stage", "5m p50/p95/p99", "Session p50/p95/p99", "5m n", "Session n"] {
                    ui.label(RichText::new(h).size(12.0).strong().color(MUTED));
                }
                ui.end_row();
                for (key, label) in STAGES {
                    let w5 = &hists[key]["window_5m"];
                    let ses = &hists[key]["session"];
                    ui.label(RichText::new(label).size(12.5).color(WHITE));
                    ui.label(RichText::new(fmt_pct(w5)).size(12.0).monospace().color(BLUE));
                    ui.label(RichText::new(fmt_pct(ses)).size(12.0).monospace().color(WHITE));
                    ui.label(RichText::new(format!("{}", w5["count"].as_u64().unwrap_or(0))).size(12.0).monospace().color(MUTED));
                    ui.label(RichText::new(format!("{}", ses["count"].as_u64().unwrap_or(0))).size(12.0).monospace().color(MUTED));
                    ui.end_row();
                }
            });
    });
}

fn fmt_pct(v: &Value) -> String {
    let n = v["count"].as_u64().unwrap_or(0);
    if n == 0 {
        return "--".to_string();
    }
    let f = |k: &str| v[k].as_f64().map(|x| format!("{x:.0}")).unwrap_or_else(|| "--".into());
    format!("{} / {} / {} ms", f("p50"), f("p95"), f("p99"))
}

fn traces_card(ui: &mut egui::Ui, state: &mut ConsoleState, send: &mut dyn FnMut(WorkerCmd)) {
    card().show(ui, |ui| {
        title(ui, Icon::Inspector, "Recent Traces");
        ui.add_space(4.0);
        let traces = state.telemetry["recent_traces"].as_array().cloned().unwrap_or_default();
        if traces.is_empty() {
            ui.label(RichText::new("No traces recorded yet").size(12.5).color(MUTED));
            return;
        }
        ui.horizontal_wrapped(|ui| {
            for tr in traces.iter().take(16) {
                let id = tr["trace_id"].as_str().unwrap_or("").to_string();
                let dur = tr["duration_ms"].as_f64().unwrap_or(0.0);
                let errs = tr["errors"].as_u64().unwrap_or(0);
                let selected = state.selected_trace_id.as_deref() == Some(id.as_str());
                let lbl = format!("{id} ({dur:.0}ms)");
                let btn = egui::Button::new(
                    RichText::new(lbl)
                        .size(11.5)
                        .monospace()
                        .color(if errs > 0 { RED } else if selected { BLUE } else { WHITE }),
                )
                .selected(selected);
                if ui.add(btn).clicked() {
                    state.selected_trace_id = Some(id.clone());
                    state.trace_detail = None;
                    send(WorkerCmd::FetchTraceDetail(id));
                }
            }
        });
        if let Some(id) = &state.selected_trace_id {
            ui.separator();
            ui.label(RichText::new(format!("Trace {id}")).size(12.5).strong().color(BLUE));
            match &state.trace_detail {
                None => {
                    ui.label(RichText::new("Loading spans...").size(12.0).color(MUTED));
                }
                Some(Err(e)) => {
                    ui.label(RichText::new(e).size(12.0).color(RED));
                }
                Some(Ok(tr)) => {
                    if let Some(spans) = tr["spans"].as_array() {
                        for sp in spans {
                            let name = sp["name"].as_str().unwrap_or("span");
                            let dur = sp["duration_ms"].as_f64().unwrap_or(0.0);
                            let status = sp["status"].as_str().unwrap_or("ok");
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!("[{status}]"))
                                        .size(11.5)
                                        .monospace()
                                        .color(if status == "error" { RED } else { GREEN }),
                                );
                                ui.label(RichText::new(name).size(12.5).color(WHITE));
                                ui.label(RichText::new(format!("{dur:.1} ms")).size(12.0).monospace().color(MUTED));
                            });
                        }
                    }
                }
            }
        }
    });
}

fn usage_card(ui: &mut egui::Ui, usage: &Value) {
    card().show(ui, |ui| {
        title(ui, Icon::Chart, "Token & TTS Usage (Session)");
        ui.add_space(4.0);
        let ses = &usage["session"];
        let models = ses["models"].as_array().cloned().unwrap_or_default();
        let speech = ses["speech"].as_array().cloned().unwrap_or_default();
        if models.is_empty() && speech.is_empty() {
            ui.label(RichText::new("No model or TTS usage recorded yet").size(12.5).color(MUTED));
            return;
        }
        egui::Grid::new("usage_models")
            .num_columns(5)
            .striped(true)
            .spacing([16.0, 4.0])
            .show(ui, |ui| {
                for h in ["Model / Service", "Calls", "Input", "Output", "Cost (USD)"] {
                    ui.label(RichText::new(h).size(12.0).strong().color(MUTED));
                }
                ui.end_row();
                for m in &models {
                    ui.label(RichText::new(m["model"].as_str().unwrap_or("?")).size(12.0).color(WHITE));
                    ui.label(RichText::new(m["calls"].to_string()).size(12.0).monospace().color(WHITE));
                    ui.label(RichText::new(num_or_dash(&m["input"])).size(12.0).monospace().color(MUTED));
                    ui.label(RichText::new(num_or_dash(&m["output"])).size(12.0).monospace().color(MUTED));
                    let cost = m["cost_usd"].as_f64().or_else(|| m["estimate_usd"].as_f64());
                    ui.label(
                        RichText::new(cost.map_or_else(|| "--".into(), |c| format!("${c:.4}")))
                            .size(12.0)
                            .monospace()
                            .color(GREEN),
                    );
                    ui.end_row();
                }
                for sp in &speech {
                    let lbl = format!("{} ({})", sp["model"].as_str().unwrap_or("tts"), sp["job"].as_str().unwrap_or("voice"));
                    ui.label(RichText::new(lbl).size(12.0).color(WHITE));
                    ui.label(RichText::new(sp["calls"].to_string()).size(12.0).monospace().color(WHITE));
                    let amt = sp["amount"].as_f64().unwrap_or(0.0);
                    let unit = sp["unit"].as_str().unwrap_or("");
                    ui.label(RichText::new(format!("{amt:.0} {unit}")).size(12.0).monospace().color(MUTED));
                    ui.label(RichText::new(num_or_dash(&sp["billed"])).size(12.0).monospace().color(MUTED));
                    ui.label(RichText::new("--").size(12.0).monospace().color(MUTED));
                    ui.end_row();
                }
            });
        let _ = RULE;
    });
}

fn num_or_dash(v: &Value) -> String {
    v.as_u64().map(|n| n.to_string()).unwrap_or_else(|| "--".into())
}
