//! View 3: Live 3D skeleton preview, avatar wardrobe selector, stage scene/shot/lighting
//! controls, 1-click emotes/gestures, and live motion tuning sliders.
use super::client::WorkerCmd;
use super::icons::Icon;
use super::state::ConsoleState;
use super::{card, title, BG, BLUE, MUTED, WHITE};
use eframe::egui::{self, RichText};
use serde_json::json;

const SCENES: [(&str, &str); 4] = [
    ("light", "Light city"),
    ("dark", "Dark city"),
    ("beach3d", "Beach"),
    ("void", "Empty"),
];

const TIMES: [(&str, &str); 5] = [
    ("auto", "Auto"),
    ("dawn", "Dawn"),
    ("noon", "Noon"),
    ("sunset", "Sunset"),
    ("night", "Night"),
];

const SHOTS: [(&str, &str); 6] = [
    ("default", "Normal"),
    ("close_up", "Close up"),
    ("medium", "Chest up"),
    ("full", "Whole body"),
    ("wide", "Far"),
    ("dramatic_low", "Low"),
];

const EMOTES: [(&str, &str); 10] = [
    ("singleHandWave", "Wave"),
    ("waving", "Big wave"),
    ("bowSalute", "Bow"),
    ("handHeart", "Heart"),
    ("cheerUp", "Cheer"),
    ("joyfulJump", "Jump"),
    ("catPaws", "Cat paws"),
    ("fistThinking", "Think"),
    ("modelPose", "Pose"),
    ("rumbaDance", "Rumba"),
];

const CAM_MOVES: [(&str, &str); 5] = [
    ("push_in", "Push in"),
    ("orbit_subtle", "Drift"),
    ("arc_sweep", "Sweep"),
    ("hero_spiral_orbit", "Spiral"),
    ("pedestal_up", "Rise"),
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
                .id_salt("avatar_stage_scroll")
                .show(ui, |ui| {
                    title(ui, Icon::Stage, "Avatar & Stage");
                    ui.add_space(8.0);
                    let two_col = ui.available_width() >= 760.0;
                    if two_col {
                        ui.columns(2, |cols| {
                            rig_card(&mut cols[0], state);
                            cols[0].add_space(8.0);
                            wardrobe_card(&mut cols[0], state, send);
                            stage_card(&mut cols[1], state, send);
                            cols[1].add_space(8.0);
                            tuning_card(&mut cols[1], state, send);
                        });
                    } else {
                        rig_card(ui, state);
                        ui.add_space(8.0);
                        wardrobe_card(ui, state, send);
                        ui.add_space(8.0);
                        stage_card(ui, state, send);
                        ui.add_space(8.0);
                        tuning_card(ui, state, send);
                    }
                });
        });
}

fn rig_card(ui: &mut egui::Ui, state: &mut ConsoleState) {
    card().show(ui, |ui| {
        title(ui, Icon::Stage, "Live Rig Preview");
        ui.add_space(4.0);
        state.viewport.show(ui, 290.0);
    });
}

fn wardrobe_card(ui: &mut egui::Ui, state: &ConsoleState, send: &mut dyn FnMut(WorkerCmd)) {
    card().show(ui, |ui| {
        title(ui, Icon::Setup, "Avatar Wardrobe");
        ui.add_space(4.0);
        let active_id = state.avatar_catalog["active_id"].as_str().unwrap_or("");
        let avatars = state.avatar_catalog["avatars"].as_array().cloned().unwrap_or_default();
        if avatars.is_empty() {
            ui.label(RichText::new("No avatars reported by backend").size(12.5).color(MUTED));
            return;
        }
        ui.horizontal_wrapped(|ui| {
            for a in &avatars {
                let id = a["id"].as_str().unwrap_or("");
                let name = a["name"].as_str().unwrap_or(id);
                let selected = id == active_id;
                if ui
                    .add(egui::Button::new(name).selected(selected))
                    .clicked()
                    && !selected
                {
                    send(WorkerCmd::SelectAvatar(id.to_string()));
                }
            }
        });
        if let Some(creator) = avatars
            .iter()
            .find(|a| a["id"].as_str() == Some(active_id))
            .and_then(|a| a["creator"].as_str())
            .filter(|s| !s.is_empty())
        {
            ui.label(RichText::new(format!("Creator: {creator}")).size(12.0).color(MUTED));
        }
    });
}

fn stage_card(ui: &mut egui::Ui, state: &mut ConsoleState, send: &mut dyn FnMut(WorkerCmd)) {
    card().show(ui, |ui| {
        title(ui, Icon::Stage, "Stage, Camera & Emotes");
        ui.add_space(4.0);
        let cur_scene = state.avatar_stage["scene"].as_str().unwrap_or("light").to_string();
        let cur_time = state.avatar_stage["time"].as_str().unwrap_or("auto").to_string();
        let cur_shot = state.avatar_stage["shot"].as_str().unwrap_or("default").to_string();
        let mut light = state.avatar_stage["light"].as_f64().unwrap_or(1.0) as f32;
        let mut wind = state.avatar_stage["wind"].as_f64().unwrap_or(0.0) as f32;
        let gaze = state.avatar_stage["gaze"].as_bool().unwrap_or(true);
        let turn = state.avatar_stage["turn"].as_bool().unwrap_or(true);

        ui.label(RichText::new("Scene").size(12.5).color(MUTED));
        ui.horizontal_wrapped(|ui| {
            for (k, lbl) in SCENES {
                if ui.add(egui::Button::new(lbl).selected(cur_scene == k)).clicked() {
                    send(WorkerCmd::StageControl(json!({ "set": { "scene": k } })));
                }
            }
        });

        if cur_scene == "beach3d" {
            ui.label(RichText::new("Time of day").size(12.5).color(MUTED));
            ui.horizontal_wrapped(|ui| {
                for (k, lbl) in TIMES {
                    if ui.add(egui::Button::new(lbl).selected(cur_time == k)).clicked() {
                        send(WorkerCmd::StageControl(json!({ "set": { "time": k } })));
                    }
                }
            });
        }

        ui.add_space(4.0);
        ui.label(RichText::new("Camera shot").size(12.5).color(MUTED));
        ui.horizontal_wrapped(|ui| {
            for (k, lbl) in SHOTS {
                if ui.add(egui::Button::new(lbl).selected(cur_shot == k)).clicked() {
                    send(WorkerCmd::StageControl(json!({ "set": { "shot": k } })));
                }
            }
        });

        ui.add_space(4.0);
        ui.label(RichText::new("Lighting & environment").size(12.5).color(MUTED));
        if ui.add(egui::Slider::new(&mut light, 0.2..=2.0).text("Light")).changed() {
            state.avatar_stage["light"] = json!(light);
            send(WorkerCmd::StageControl(json!({ "set": { "light": light } })));
        }
        if ui.add(egui::Slider::new(&mut wind, 0.0..=3.0).text("Wind")).changed() {
            state.avatar_stage["wind"] = json!(wind);
            send(WorkerCmd::StageControl(json!({ "set": { "wind": wind } })));
        }
        ui.horizontal_wrapped(|ui| {
            if ui.add(egui::Button::new("Look at viewer").selected(gaze)).clicked() {
                send(WorkerCmd::StageControl(json!({ "set": { "gaze": !gaze } })));
            }
            if ui.add(egui::Button::new("Turn body").selected(turn)).clicked() {
                send(WorkerCmd::StageControl(json!({ "set": { "turn": !turn } })));
            }
        });

        ui.separator();
        ui.label(RichText::new("Camera moves").size(12.5).color(MUTED));
        ui.horizontal_wrapped(|ui| {
            for (k, lbl) in CAM_MOVES {
                if ui.add_enabled(state.connected, egui::Button::new(lbl)).clicked() {
                    send(WorkerCmd::StageControl(json!({ "do": { "move": k } })));
                }
            }
        });

        ui.add_space(4.0);
        ui.label(RichText::new("One-click emotes & gestures").size(12.5).color(MUTED));
        ui.horizontal_wrapped(|ui| {
            for (k, lbl) in EMOTES {
                if ui
                    .add_enabled(state.connected, egui::Button::new(RichText::new(lbl).color(WHITE)))
                    .clicked()
                {
                    send(WorkerCmd::StageControl(json!({ "do": { "clip": k } })));
                }
            }
        });
    });
}

fn tuning_card(ui: &mut egui::Ui, state: &mut ConsoleState, send: &mut dyn FnMut(WorkerCmd)) {
    card().show(ui, |ui| {
        ui.horizontal(|ui| {
            title(ui, Icon::Chart, "Motion Tuning");
            if ui.small_button("Reset").clicked() {
                state.tuning = [1.0, 1.0, 1.0, 1.0];
                send(WorkerCmd::SetTuning(json!({
                    "spring_stiffness": 1.0,
                    "talk_amplitude": 1.0,
                    "gesture_amplitude": 1.0,
                    "idle_sway": 1.0,
                })));
            }
        });
        let mut changed = false;
        changed |= ui.add(egui::Slider::new(&mut state.tuning[0], 0.35..=2.5).text("Spring stiffness")).changed();
        changed |= ui.add(egui::Slider::new(&mut state.tuning[1], 0.0..=2.2).text("Talk amplitude")).changed();
        changed |= ui.add(egui::Slider::new(&mut state.tuning[2], 0.2..=2.0).text("Gesture amplitude")).changed();
        changed |= ui.add(egui::Slider::new(&mut state.tuning[3], 0.0..=2.0).text("Idle sway")).changed();
        if changed {
            send(WorkerCmd::SetTuning(json!({
                "spring_stiffness": state.tuning[0],
                "talk_amplitude": state.tuning[1],
                "gesture_amplitude": state.tuning[2],
                "idle_sway": state.tuning[3],
            })));
        }
        ui.label(RichText::new("Applies live on open stages (not saved on restart).").size(11.5).color(BLUE));
    });
}
