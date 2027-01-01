//! View 5: Live `GET /thoughts` stream with click-to-inspect prompt/reasoning/response,
//! plus the interactive Pi Harness Task Runner (`GET /pi/status`, `POST /pi/task`).
use super::client::WorkerCmd;
use super::icons::Icon;
use super::state::ConsoleState;
use super::{card, title, ACCENT, BG, BLUE, GREEN, MUTED, RED, RULE, WHITE};
use eframe::egui::{self, Color32, CornerRadius, RichText, Stroke};

pub fn show(
    ui: &mut egui::Ui,
    state: &mut ConsoleState,
    send: &mut dyn FnMut(WorkerCmd),
) {
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.fill(BG).inner_margin(14))
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("thoughts_pi_scroll")
                .show(ui, |ui| {
                    title(ui, Icon::Inspector, "Thoughts & Pi Harness");
                    ui.add_space(8.0);
                    let two_col = ui.available_width() >= 760.0;
                    if two_col {
                        ui.columns(2, |cols| {
                            thoughts_card(&mut cols[0], state, send);
                            pi_card(&mut cols[1], state, send);
                        });
                    } else {
                        pi_card(ui, state, send);
                        ui.add_space(8.0);
                        thoughts_card(ui, state, send);
                    }
                });
        });
}

fn thoughts_card(ui: &mut egui::Ui, state: &mut ConsoleState, send: &mut dyn FnMut(WorkerCmd)) {
    card().show(ui, |ui| {
        title(ui, Icon::Chat, "Thoughts & Model Calls");
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            for (k, lbl) in [
                ("all", "All"),
                ("model_call", "Model calls"),
                ("thought", "Thought"),
                ("operator_decision", "Gate"),
                ("reply", "Reply"),
            ] {
                if ui
                    .add(egui::Button::new(lbl).selected(state.thought_filter == k))
                    .clicked()
                {
                    state.thought_filter = k.to_string();
                }
            }
        });
        ui.add_space(4.0);

        let items: Vec<_> = state
            .thoughts
            .iter()
            .filter(|t| state.thought_filter == "all" || t["kind"].as_str() == Some(state.thought_filter.as_str()))
            .take(50)
            .cloned()
            .collect();
        if items.is_empty() {
            ui.label(RichText::new("No thoughts recorded yet").size(12.5).color(MUTED));
        } else {
            for item in &items {
                let id = item["id"].as_u64().unwrap_or(0);
                let kind = item["kind"].as_str().unwrap_or("event");
                let summary = if kind == "model_call" {
                    let job = item["data"]["job"].as_str().unwrap_or("call");
                    let model = item["data"]["model"].as_str().unwrap_or("");
                    format!("{job} ({model})")
                } else {
                    item["data"]["goal"]
                        .as_str()
                        .or_else(|| item["data"]["text"].as_str())
                        .or_else(|| item["data"]["why"].as_str())
                        .unwrap_or("")
                        .chars()
                        .take(72)
                        .collect()
                };
                let selected = state.selected_thought_id == Some(id);
                let col = match kind {
                    "model_call" => BLUE,
                    "thought" => ACCENT,
                    "llm_error" | "error" => RED,
                    _ => GREEN,
                };
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new(format!("#{id} [{kind}] {summary}"))
                                .size(12.0)
                                .color(if selected { BLUE } else { col }),
                        )
                        .selected(selected)
                        .frame_when_inactive(false),
                    )
                    .clicked()
                {
                    state.selected_thought_id = Some(id);
                    state.thought_detail = None;
                    send(WorkerCmd::FetchThoughtDetail(id));
                }
            }
        }

        if let Some(id) = state.selected_thought_id {
            ui.separator();
            ui.label(RichText::new(format!("Entry #{id} detail")).size(12.5).strong().color(BLUE));
            match &state.thought_detail {
                None => {
                    ui.label(RichText::new("Loading full entry...").size(12.0).color(MUTED));
                }
                Some(Err(e)) => {
                    ui.label(RichText::new(e).size(12.0).color(RED));
                }
                Some(Ok(entry)) => {
                    let d = &entry["data"];
                    if let Some(sent) = d["sent"].as_array() {
                        ui.label(RichText::new("Prompt messages").size(12.0).strong().color(WHITE));
                        for m in sent {
                            let role = m["role"].as_str().unwrap_or("msg");
                            let text = m["text"].as_str().unwrap_or("");
                            code_box(ui, &format!("{role}: {text}"));
                        }
                    }
                    if let Some(r) = d["reasoning"].as_str().filter(|s| !s.is_empty()) {
                        ui.label(RichText::new("Reasoning").size(12.0).strong().color(ACCENT));
                        code_box(ui, r);
                    }
                    if let Some(a) = d["answer"].as_str().filter(|s| !s.is_empty()) {
                        ui.label(RichText::new("Response").size(12.0).strong().color(GREEN));
                        code_box(ui, a);
                    }
                    if d.get("sent").is_none() && d.get("answer").is_none() {
                        code_box(ui, &serde_json::to_string_pretty(d).unwrap_or_default());
                    }
                }
            }
        }
    });
}

fn pi_card(ui: &mut egui::Ui, state: &mut ConsoleState, send: &mut dyn FnMut(WorkerCmd)) {
    card().show(ui, |ui| {
        title(ui, Icon::Send, "Pi Harness Task Runner");
        ui.add_space(4.0);
        let st = &state.pi_status;
        let enabled = st["enabled"].as_bool().unwrap_or(false);
        let built = st["built"].as_bool().unwrap_or(false);
        let busy = st["busy"].as_bool().unwrap_or(false) || state.pi_busy_local;
        let web = st["web_search_available"].as_bool().unwrap_or(false);
        let skills = st["skill_authoring"].as_bool().unwrap_or(false);

        ui.horizontal_wrapped(|ui| {
            status_chip(ui, if enabled { "Enabled" } else { "Disabled" }, if enabled { GREEN } else { MUTED });
            status_chip(ui, if built { "Built" } else { "Missing bundle" }, if built { GREEN } else { RED });
            status_chip(ui, if web { "Web search ready" } else { "No web search" }, if web { BLUE } else { MUTED });
            status_chip(ui, if skills { "Skills on" } else { "Skills off" }, if skills { BLUE } else { MUTED });
            if busy {
                status_chip(ui, "Running task...", ACCENT);
            }
        });
        if let Some(node) = st["node_path"].as_str() {
            ui.label(RichText::new(format!("Node: {node}")).size(11.5).monospace().color(MUTED));
        }

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label("Label");
            ui.add(egui::TextEdit::singleline(&mut state.pi_label).desired_width(140.0));
        });
        ui.label(RichText::new("Task prompt (owner trusted)").size(12.5).color(MUTED));
        ui.add(
            egui::TextEdit::multiline(&mut state.pi_prompt)
                .desired_rows(4)
                .desired_width(ui.available_width())
                .hint_text("Search the web for the latest patch notes, or create a new skill..."),
        );
        ui.add_space(4.0);
        if ui
            .add_enabled(
                state.connected && !busy && !state.pi_prompt.trim().is_empty(),
                egui::Button::new(RichText::new("Run Pi task").strong().color(WHITE)),
            )
            .clicked()
        {
            state.pi_busy_local = true;
            state.pi_last_result = None;
            let prompt = std::mem::take(&mut state.pi_prompt);
            send(WorkerCmd::PiTask {
                prompt,
                label: state.pi_label.clone(),
                model: None,
            });
        }

        if let Some(res) = &state.pi_last_result {
            ui.separator();
            match res {
                Err(e) => {
                    ui.label(RichText::new(format!("Task failed: {e}")).size(12.5).color(RED));
                }
                Ok(v) => {
                    let ms = v["elapsed_ms"].as_f64().unwrap_or(0.0);
                    let tid = v["trace_id"].as_str().unwrap_or("");
                    let skill_changed = v["skill_changed"].as_bool().unwrap_or(false);
                    ui.label(
                        RichText::new(format!(
                            "Completed {tid} in {ms:.0} ms{}",
                            if skill_changed { " (skill updated)" } else { "" }
                        ))
                        .size(12.0)
                        .color(GREEN),
                    );
                    if let Some(tools) = v["tools_used"].as_array().filter(|a| !a.is_empty()) {
                        let joined: Vec<&str> = tools.iter().filter_map(|t| t.as_str()).collect();
                        ui.label(RichText::new(format!("Tools: {}", joined.join(", "))).size(11.5).color(BLUE));
                    }
                    code_box(ui, v["answer"].as_str().unwrap_or("(empty answer)"));
                }
            }
        }
    });
}

fn status_chip(ui: &mut egui::Ui, text: &str, color: Color32) {
    egui::Frame::NONE
        .fill(Color32::from_rgb(38, 43, 54))
        .stroke(Stroke::new(1.0, RULE))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(7, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(11.5).color(color));
        });
}

fn code_box(ui: &mut egui::Ui, text: &str) {
    egui::Frame::NONE
        .fill(Color32::from_rgb(13, 15, 19))
        .stroke(Stroke::new(1.0, RULE))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(8)
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(11.5).monospace().color(WHITE));
        });
    ui.add_space(4.0);
}
