//! View 2: Session modes, models/voices, live audio meters, speakers, Mumble/Discord calls,
//! and the TikTok PK Stream Battle Control Deck.
use super::client::WorkerCmd;
use super::icons::Icon;
use super::state::ConsoleState;
use super::{card, meter_row, title, ACCENT, BG, BLUE, GREEN, MUTED, RED, RULE, WHITE};
use eframe::egui::{self, Color32, CornerRadius, RichText, Stroke};
use serde_json::{json, Value};

pub fn show(
    ui: &mut egui::Ui,
    state: &mut ConsoleState,
    send: &mut dyn FnMut(WorkerCmd),
) {
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.fill(BG).inner_margin(14))
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("calls_battle_scroll")
                .show(ui, |ui| {
                    title(ui, Icon::Setup, "Calls & Stream Battles");
                    ui.add_space(8.0);

                    // Top row: Session / Brain / Voice + Audio & Speakers
                    let two_col = ui.available_width() >= 760.0;
                    if two_col {
                        ui.columns(2, |cols| {
                            session_card(&mut cols[0], state, send);
                            cols[0].add_space(8.0);
                            audio_speakers_card(&mut cols[0], state, send);
                            battle_deck_card(&mut cols[1], state, send);
                        });
                    } else {
                        session_card(ui, state, send);
                        ui.add_space(8.0);
                        audio_speakers_card(ui, state, send);
                        ui.add_space(8.0);
                        battle_deck_card(ui, state, send);
                    }
                    ui.add_space(8.0);

                    // Second row: Mumble + Discord
                    if two_col {
                        ui.columns(2, |cols| {
                            mumble_card(&mut cols[0], state, send);
                            discord_card(&mut cols[1], state, send);
                        });
                    } else {
                        mumble_card(ui, state, send);
                        ui.add_space(8.0);
                        discord_card(ui, state, send);
                    }
                });
        });
}

fn session_card(ui: &mut egui::Ui, state: &mut ConsoleState, send: &mut dyn FnMut(WorkerCmd)) {
    card().show(ui, |ui| {
        title(ui, Icon::Setup, "Mode, Brain & Voice");
        ui.add_space(4.0);

        // Situation selector
        let cur_mode = state.situation["mode"].as_str().unwrap_or("auto");
        let cur_label = state.situation["label"].as_str().unwrap_or("Auto (detect)");
        ui.label(RichText::new("Conversation situation").size(12.5).color(MUTED));
        let mut pick_mode = None;
        egui::ComboBox::from_id_salt("console_situation")
            .width(ui.available_width())
            .selected_text(cur_label)
            .show_ui(ui, |ui| {
                for (mode, label) in [
                    ("auto", "Auto (detect)"),
                    ("direct", "Direct 1:1"),
                    ("voice_call", "Voice call"),
                    ("video_call", "Video call"),
                    ("livestream", "Livestream"),
                ] {
                    if ui.selectable_label(cur_mode == mode, label).clicked() {
                        pick_mode = Some(mode.to_string());
                    }
                }
            });
        if let Some(m) = pick_mode {
            send(WorkerCmd::SetSituation(m));
        }

        ui.add_space(6.0);
        // Brain switcher
        ui.label(RichText::new("Brain model").size(12.5).color(MUTED));
        let active_brain = state.brains["brain"].as_str().unwrap_or("");
        let choices = state.brains["choices"].as_array().cloned().unwrap_or_default();
        if choices.is_empty() {
            ui.label(
                RichText::new(state.status["brain"].as_str().unwrap_or("Single/default brain"))
                    .size(12.5)
                    .color(WHITE),
            );
        } else {
            let brain_label = choices
                .iter()
                .find(|c| c["key"].as_str() == Some(active_brain))
                .and_then(|c| c["label"].as_str())
                .unwrap_or(active_brain);
            let mut pick_brain = None;
            egui::ComboBox::from_id_salt("console_brain")
                .width(ui.available_width())
                .selected_text(brain_label)
                .show_ui(ui, |ui| {
                    for c in &choices {
                        let key = c["key"].as_str().unwrap_or("");
                        let lbl = c["label"].as_str().unwrap_or(key);
                        if ui.selectable_label(key == active_brain, lbl).clicked() {
                            pick_brain = Some(key.to_string());
                        }
                    }
                });
            if let Some(b) = pick_brain {
                send(WorkerCmd::SetBrain(b));
            }
        }

        ui.add_space(6.0);
        // Voice preset switcher
        ui.label(RichText::new("Voice preset").size(12.5).color(MUTED));
        let active_voice = state.voices["voice_id"].as_str().unwrap_or("");
        let presets = state.voices["presets"].as_array().cloned().unwrap_or_default();
        if presets.is_empty() {
            ui.label(RichText::new("No voice presets loaded").size(12.5).color(MUTED));
        } else {
            let vlabel = presets
                .iter()
                .find(|p| p["voice_id"].as_str() == Some(active_voice) || p["id"].as_str() == Some(active_voice))
                .and_then(|p| p["label"].as_str())
                .unwrap_or("Custom");
            let mut pick_voice = None;
            egui::ComboBox::from_id_salt("console_voice")
                .width(ui.available_width())
                .selected_text(vlabel)
                .show_ui(ui, |ui| {
                    for p in &presets {
                        let vid = p["voice_id"].as_str().unwrap_or("");
                        let lbl = p["label"].as_str().unwrap_or(vid);
                        if ui.selectable_label(vid == active_voice, lbl).clicked() {
                            pick_voice = Some(vid.to_string());
                        }
                    }
                });
            if let Some(v) = pick_voice {
                send(WorkerCmd::SetVoice(v));
            }
        }
    });
}

fn audio_speakers_card(ui: &mut egui::Ui, state: &mut ConsoleState, send: &mut dyn FnMut(WorkerCmd)) {
    card().show(ui, |ui| {
        title(ui, Icon::Mic, "Audio & Speakers");
        ui.add_space(4.0);
        let db = 20.0 * state.meter.level.max(0.000_001).log10();
        let norm_db = (1.0 + db / 60.0).clamp(0.0, 1.0);
        meter_row(ui, "Level", norm_db, format!("{db:.0} dBFS"), if state.meter.muted { RED } else { GREEN });
        meter_row(
            ui,
            "Speech",
            state.meter.prob.clamp(0.0, 1.0),
            format!("{:.0}%", state.meter.prob * 100.0),
            if state.meter.speaking { GREEN } else { BLUE },
        );
        ui.separator();

        if let Some(arr) = state.speakers["speakers"].as_array() {
            if arr.is_empty() {
                ui.label(RichText::new("No enrolled speakers yet").size(12.5).color(MUTED));
            } else {
                for sp in arr {
                    let name = sp["name"].as_str().unwrap_or("?");
                    let role = sp["role"].as_str().unwrap_or("guest");
                    let samples = sp["samples"].as_u64().unwrap_or(0);
                    let trusted = sp["trusted"].as_bool().unwrap_or(false);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(name).color(if trusted { GREEN } else { WHITE }));
                        ui.label(RichText::new(format!("{role}, {samples} samples")).size(12.0).color(MUTED));
                    });
                }
            }
        } else {
            ui.label(RichText::new("Waiting for speaker list").size(12.5).color(MUTED));
        }

        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::TextEdit::singleline(&mut state.enroll_name).desired_width(110.0).hint_text("Host"));
            ui.add(egui::TextEdit::singleline(&mut state.enroll_role).desired_width(80.0).hint_text("owner"));
            if ui.add_enabled(state.connected, egui::Button::new("Enroll host voice")).clicked() {
                send(WorkerCmd::EnrollSpeaker {
                    name: state.enroll_name.clone(),
                    role: state.enroll_role.clone(),
                });
            }
        });
    });
}

fn mumble_card(ui: &mut egui::Ui, state: &mut ConsoleState, send: &mut dyn FnMut(WorkerCmd)) {
    card().show(ui, |ui| {
        title(ui, Icon::Setup, "Mumble Call");
        let (st_text, st_str, people) = match &state.mumble_status {
            Ok(v) => (
                v["message"].as_str().unwrap_or("").to_string(),
                v["state"].as_str().unwrap_or("disconnected").to_string(),
                v["people"].as_array().cloned().unwrap_or_default(),
            ),
            Err(e) => (e.clone(), "unavailable".to_string(), Vec::new()),
        };
        let badge_col = match st_str.as_str() {
            "connected" => GREEN,
            "waiting" | "restarting" => ACCENT,
            _ => MUTED,
        };
        ui.label(RichText::new(format!("State: {st_str}")).size(12.5).color(badge_col));
        if !st_text.is_empty() {
            ui.label(RichText::new(st_text).size(12.0).color(MUTED));
        }
        if !people.is_empty() {
            ui.add_space(4.0);
            ui.label(RichText::new("Channel roster").size(12.5).strong().color(WHITE));
            for p in &people {
                let name = p["name"].as_str().unwrap_or_else(|| p.as_str().unwrap_or("user"));
                let speaking = p["speaking"].as_bool().unwrap_or(false);
                ui.label(RichText::new(format!("- {name}{}", if speaking { " (speaking)" } else { "" })).size(12.0).color(if speaking { GREEN } else { WHITE }));
            }
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label("Host");
            ui.text_edit_singleline(&mut state.mumble_host);
        });
        ui.horizontal(|ui| {
            ui.label("Port");
            ui.add(egui::DragValue::new(&mut state.mumble_port).range(1..=65535));
            ui.label("User");
            ui.text_edit_singleline(&mut state.mumble_user);
        });
        ui.horizontal(|ui| {
            ui.label("Channel");
            ui.text_edit_singleline(&mut state.mumble_channel);
        });
        ui.horizontal(|ui| {
            ui.label("Password");
            ui.add(egui::TextEdit::singleline(&mut state.mumble_password).password(true));
        });
        ui.checkbox(&mut state.mumble_insecure, "Skip server TLS check");
        ui.horizontal_wrapped(|ui| {
            let active = matches!(st_str.as_str(), "connected" | "waiting");
            if active && ui.button("Disconnect Mumble").clicked() {
                send(WorkerCmd::MumbleDisconnect);
            }
            if !active && ui.add_enabled(state.connected, egui::Button::new("Connect Mumble")).clicked() {
                let settings = json!({
                    "host": state.mumble_host,
                    "port": state.mumble_port,
                    "username": state.mumble_user,
                    "channel": state.mumble_channel,
                    "ca_file": state.mumble_ca,
                    "insecure": state.mumble_insecure,
                });
                let password = std::mem::take(&mut state.mumble_password);
                send(WorkerCmd::MumbleConnect { settings, password });
            }
        });
    });
}

fn discord_card(ui: &mut egui::Ui, state: &mut ConsoleState, send: &mut dyn FnMut(WorkerCmd)) {
    card().show(ui, |ui| {
        title(ui, Icon::Setup, "Discord Voice");
        let (st_text, st_str) = match &state.discord_status {
            Ok(v) => (
                v["message"].as_str().unwrap_or("").to_string(),
                v["state"].as_str().unwrap_or("disconnected").to_string(),
            ),
            Err(e) => (e.clone(), "unavailable".to_string()),
        };
        ui.label(RichText::new(format!("State: {st_str}")).size(12.5).color(if st_str == "connected" { GREEN } else { MUTED }));
        if !st_text.is_empty() {
            ui.label(RichText::new(st_text).size(12.0).color(MUTED));
        }
        ui.horizontal(|ui| {
            ui.label("Guild ID");
            ui.text_edit_singleline(&mut state.discord_guild);
        });
        ui.horizontal(|ui| {
            ui.label("Channel ID");
            ui.text_edit_singleline(&mut state.discord_channel);
        });
        ui.horizontal(|ui| {
            ui.label("Bot token");
            ui.add(egui::TextEdit::singleline(&mut state.discord_token).password(true));
        });
        ui.horizontal_wrapped(|ui| {
            if st_str == "connected" && ui.button("Disconnect Discord").clicked() {
                send(WorkerCmd::DiscordDisconnect);
            }
            if st_str != "connected" && ui.add_enabled(state.connected, egui::Button::new("Connect Discord")).clicked() {
                let settings = json!({
                    "guild_id": state.discord_guild,
                    "channel_id": state.discord_channel,
                });
                let token = std::mem::take(&mut state.discord_token);
                send(WorkerCmd::DiscordConnect { settings, token });
            }
        });
    });
}

fn battle_deck_card(ui: &mut egui::Ui, state: &mut ConsoleState, send: &mut dyn FnMut(WorkerCmd)) {
    card().show(ui, |ui| {
        title(ui, Icon::Chart, "TikTok PK Battle Deck");
        ui.add_space(4.0);
        let b = &state.battle;
        let phase = b["phase"].as_str().unwrap_or("idle");
        let opp = b["opponent"].as_str().unwrap_or("");
        let ours = b["our_score"].as_u64().unwrap_or(0);
        let theirs = b["opponent_score"].as_u64().unwrap_or(0);
        let rem = b["remaining_s"].as_u64().unwrap_or(0);
        let streak = b["win_streak"].as_u64().unwrap_or(0);

        // Scoreboard header
        egui::Frame::NONE
            .fill(Color32::from_rgb(17, 19, 23))
            .stroke(Stroke::new(1.0, if phase == "final_snipe" { RED } else { RULE }))
            .corner_radius(CornerRadius::same(6))
            .inner_margin(10)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("NOVA: {ours}")).size(15.0).strong().color(BLUE));
                    ui.add_space(10.0);
                    ui.label(RichText::new("vs").color(MUTED));
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new(format!(
                            "{}: {theirs}",
                            if opp.is_empty() { "OPPONENT" } else { opp }
                        ))
                        .size(15.0)
                        .strong()
                        .color(ACCENT),
                    );
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!("Clock {:02}:{:02}", rem / 60, rem % 60))
                            .size(13.0)
                            .monospace()
                            .color(if phase == "final_snipe" { RED } else { WHITE }),
                    );
                    ui.label(RichText::new(format!("Phase: {phase}")).size(12.5).color(MUTED));
                    ui.label(RichText::new(format!("Streak: {streak}")).size(12.5).color(GREEN));
                });
                let total = (ours + theirs).max(1) as f32;
                let ratio = (ours as f32 / total).clamp(0.0, 1.0);
                let (bar, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 8.0), egui::Sense::hover());
                ui.painter().rect_filled(bar, 4.0, ACCENT);
                ui.painter().rect_filled(
                    egui::Rect::from_min_size(bar.min, egui::vec2(bar.width() * ratio, bar.height())),
                    4.0,
                    BLUE,
                );
            });

        // Active powerup badges
        if let Some(powerups) = b["powerups"].as_array().filter(|a| !a.is_empty()) {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                for p in powerups {
                    let kind = p["kind"].as_str().unwrap_or("powerup");
                    let mult = p["multiplier"].as_u64().unwrap_or(1);
                    let secs = p["remaining_s"].as_u64().unwrap_or(0);
                    let side = if p["ours"].as_bool().unwrap_or(true) { "OUR" } else { "THEM" };
                    let text = if kind == "boosting_glove" {
                        format!("{side} x{mult} Glove ({secs}s)")
                    } else {
                        format!("{side} {kind} ({secs}s)")
                    };
                    egui::Frame::NONE
                        .fill(Color32::from_rgb(56, 38, 18))
                        .stroke(Stroke::new(1.0, ACCENT))
                        .corner_radius(CornerRadius::same(4))
                        .inner_margin(egui::Margin::symmetric(6, 2))
                        .show(ui, |ui| {
                            ui.label(RichText::new(text).size(11.5).color(ACCENT));
                        });
                }
            });
        }

        // Top 3 MVPs
        if let Some(mvps) = b["top_mvps"].as_array().filter(|a| !a.is_empty()) {
            ui.add_space(4.0);
            ui.label(RichText::new("Top 3 MVPs").size(12.5).strong().color(WHITE));
            for (i, m) in mvps.iter().take(3).enumerate() {
                let name = m["name"].as_str().unwrap_or("viewer");
                let pts = m["points"].as_u64().unwrap_or(0);
                ui.label(RichText::new(format!("{}. @{name} ({pts} pts)", i + 1)).size(12.0).color(MUTED));
            }
        }

        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.label("Opponent");
            ui.add(egui::TextEdit::singleline(&mut state.battle_opponent).desired_width(110.0));
            ui.label("Sec");
            ui.add(egui::DragValue::new(&mut state.battle_duration_s).range(30..=900));
            if ui.add_enabled(state.connected, egui::Button::new("Start PK")).clicked() {
                send(WorkerCmd::StreamEvent(json!({
                    "kind": "battle_start",
                    "opponent": state.battle_opponent,
                    "duration_s": state.battle_duration_s,
                })));
            }
            if ui.add_enabled(state.connected, egui::Button::new("End PK")).clicked() {
                send(WorkerCmd::StreamEvent(json!({ "kind": "battle_end" })));
            }
        });

        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::DragValue::new(&mut state.powerup_mult).range(2..=5).prefix("x"));
            if ui.add_enabled(state.connected, egui::Button::new("Glove Boost")).clicked() {
                send(WorkerCmd::StreamEvent(json!({
                    "kind": "battle_powerup",
                    "powerup": "boosting_glove",
                    "ours": true,
                    "multiplier": state.powerup_mult,
                    "duration_s": 30,
                })));
            }
            if ui.add_enabled(state.connected, egui::Button::new("Mist")).clicked() {
                send(WorkerCmd::StreamEvent(json!({
                    "kind": "battle_powerup",
                    "powerup": "mist",
                    "ours": true,
                    "duration_s": 30,
                })));
            }
            if ui.add_enabled(state.connected, egui::Button::new("+30s Time")).clicked() {
                send(WorkerCmd::StreamEvent(json!({
                    "kind": "battle_powerup",
                    "powerup": "time_maker",
                    "ours": true,
                    "duration_s": 30,
                })));
            }
        });

        ui.separator();
        ui.label(RichText::new("Test stream chat / gift").size(12.5).strong().color(WHITE));
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::TextEdit::singleline(&mut state.test_author).desired_width(80.0).hint_text("author"));
            ui.add(egui::TextEdit::singleline(&mut state.test_platform).desired_width(64.0).hint_text("tiktok"));
            ui.add(egui::TextEdit::singleline(&mut state.test_text).desired_width(140.0).hint_text("chat text"));
            if ui.add_enabled(state.connected, egui::Button::new("Send chat")).clicked() {
                send(WorkerCmd::StreamEvent(json!({
                    "kind": "chat",
                    "author": state.test_author,
                    "platform": state.test_platform,
                    "text": state.test_text,
                })));
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::TextEdit::singleline(&mut state.test_gift_name).desired_width(90.0).hint_text("Galaxy"));
            ui.add(egui::DragValue::new(&mut state.test_gift_diamonds).range(1..=100_000).suffix(" dia"));
            if ui.add_enabled(state.connected, egui::Button::new("Send gift")).clicked() {
                send(WorkerCmd::StreamEvent(json!({
                    "kind": "gift",
                    "author": state.test_author,
                    "platform": state.test_platform,
                    "gift_name": state.test_gift_name,
                    "diamonds": state.test_gift_diamonds,
                    "repeat_count": 1,
                    "combo_done": true,
                })));
            }
        });
        let _ = Value::Null;
    });
}
