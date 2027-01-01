//! Read-only illustration of avatar commands; this is not tracking feedback.
use std::collections::BTreeMap;
use std::time::Duration;

use eframe::egui::{self, Color32, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use vtuber::avatar::AvatarCmd;
use vtuber::events::{
    AVATAR_STATE, Event, REPLY, SPEECH_END, SPEECH_START, SPEECH_VISEME, THOUGHT, TURN_CANCEL,
    USER_TURN, VOICE_DISCARD, VOICE_END, VOICE_START,
};
use vtuber::face_policy::NEURO_EMOTIONS;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
enum Pose {
    #[default]
    Rest,
    Wave,
    Nod,
    Bow,
    Point,
    Walk,
    Speaking,
}

impl Pose {
    fn name(self) -> &'static str {
        match self {
            Self::Rest => "rest",
            Self::Wave => "wave",
            Self::Nod => "nod",
            Self::Bow => "bow",
            Self::Point => "point",
            Self::Walk => "walk",
            Self::Speaking => "speaking",
        }
    }
    fn gesture(name: &str) -> Self {
        match name.to_ascii_lowercase().as_str() {
            "wave" => Self::Wave,
            "nod" => Self::Nod,
            "bow" => Self::Bow,
            "point" => Self::Point,
            "walk" => Self::Walk,
            _ => Self::Rest,
        }
    }
}

/// The figure in the window and the last commands it was given.
#[derive(Default)]
pub struct Viewport {
    avatar_tab: bool,
    side: bool,
    paused: bool,
    sample: Option<Pose>,
    gesture: Pose,
    movement: [f32; 3],
    gaze: [f32; 2],
    speaking: bool,
    listening: bool,
    thinking: bool,
    viseme: String,
    weight: f32,
    rms: f32,
    // Yaw, pitch and roll, in spite of the name.
    head_rpy: [f32; 3],
    emotions: [f32; 7],
    mood_label: String,
    trackers: BTreeMap<String, [f32; 3]>,
    status: &'static str,
    time: f32,
}

impl Viewport {
    /// Takes in one event.
    pub fn apply(&mut self, e: &Event) {
        match e.kind.as_str() {
            VOICE_START => {
                self.listening = true;
                self.thinking = false;
                if !self.speaking {
                    self.status = "Listening to mic";
                }
                return;
            }
            VOICE_END | VOICE_DISCARD => {
                self.listening = false;
                if !self.speaking && !self.thinking {
                    self.status = "Idle";
                }
                return;
            }
            USER_TURN => {
                self.thinking = true;
                self.listening = false;
                self.status = "Thinking";
                return;
            }
            THOUGHT | REPLY => {
                if let Some(lbl) = e.data.get("mood").and_then(|m| m.get("label")).and_then(|v| v.as_str()) {
                    self.mood_label = lbl.to_string();
                }
                if e.kind == REPLY {
                    self.thinking = false;
                }
                return;
            }
            SPEECH_START => {
                self.speaking = true;
                self.thinking = false;
                self.listening = false;
                self.time = 0.0;
                self.status = "Speaking (live)";
                return;
            }
            SPEECH_VISEME => {
                self.speaking = true;
                if let Some(v) = e.data.get("viseme").and_then(|v| v.as_str()) {
                    self.viseme = v.to_string();
                }
                self.weight = e.data.get("weight").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                self.rms = e.data.get("rms").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                if let Some(arr) = e.data.get("head").and_then(|v| v.as_array()) {
                    for k in 0..3 {
                        self.head_rpy[k] = arr.get(k).and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                    }
                }
                if let Some(arr) = e.data.get("emotions").and_then(|v| v.as_array()) {
                    for k in 0..7 {
                        self.emotions[k] = arr.get(k).and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                    }
                }
                return;
            }
            SPEECH_END => {
                self.speaking = false;
                self.weight = 0.0;
                self.rms = 0.0;
                self.viseme.clear();
                self.head_rpy = [0.0; 3];
                self.status = "Idle";
                return;
            }
            TURN_CANCEL => {
                self.speaking = false;
                self.thinking = false;
                self.weight = 0.0;
                self.rms = 0.0;
                self.viseme.clear();
                self.head_rpy = [0.0; 3];
                self.status = "Interrupted";
                return;
            }
            AVATAR_STATE => {}
            _ => return,
        }
        let Some(allowed) = e.data.get("allowed").and_then(|v| v.as_bool()) else {
            return;
        };
        if !allowed {
            self.status = "Blocked command";
            return;
        }
        let Some(cmd) = e
            .data
            .get("cmd")
            .and_then(|v| serde_json::from_value::<AvatarCmd>(v.clone()).ok())
        else {
            return;
        };
        if e.data.get("reason").and_then(|v| v.as_str()) == Some("emergency_stop") {
            self.gesture = Pose::Rest;
            self.movement = [0.0; 3];
            self.gaze = [0.0; 2];
            self.speaking = false;
            self.trackers.clear();
            self.sample = None;
            self.status = "Emergency stop";
            return;
        }
        self.status = match e.data.get("result").and_then(|v| v.as_str()) {
            Some(s) if s.starts_with("osc:") => "OSC sent: no tracking feedback",
            Some(s) if s.starts_with("dry-run:") => "Dry run: no VR output",
            _ => "Accepted: delivery unknown",
        };
        match cmd {
            AvatarCmd::Gesture { name } => {
                self.gesture = Pose::gesture(&name);
                self.time = 0.0;
            }
            AvatarCmd::Gaze { x, y } => self.gaze = [x.clamp(-1.0, 1.0), y.clamp(-1.0, 1.0)],
            AvatarCmd::Speaking { on } => self.speaking = on,
            AvatarCmd::Move {
                forward,
                strafe,
                turn,
            } => {
                self.movement = [
                    forward.clamp(-1.0, 1.0),
                    strafe.clamp(-1.0, 1.0),
                    turn.clamp(-1.0, 1.0),
                ]
            }
            AvatarCmd::StopMove => self.movement = [0.0; 3],
            AvatarCmd::TrackerPose { slot, pos, .. }
                if vtuber::avatar::valid_tracker_slot(&slot)
                    && pos.iter().all(|x| x.is_finite()) =>
            {
                self.trackers.insert(slot, pos);
            }
            _ => {}
        }
    }

    fn pose(&self) -> Pose {
        self.sample.unwrap_or_else(|| {
            if self.movement.iter().any(|v| *v != 0.0) {
                Pose::Walk
            } else if self.gesture != Pose::Rest {
                self.gesture
            } else if self.speaking {
                Pose::Speaking
            } else {
                Pose::Rest
            }
        })
    }

    /// Draws the figure and its controls, `height` points high.
    pub fn show(&mut self, ui: &mut egui::Ui, height: f32) {
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                if super::tab(ui, "Avatar", self.avatar_tab).clicked() {
                    self.avatar_tab = true;
                }
                if super::tab(ui, "Bones", !self.avatar_tab).clicked() {
                    self.avatar_tab = false;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .small_button("3D Stage")
                        .on_hover_text("Open Nova 3D VRM Stage (/avatar?cam=half)")
                        .clicked()
                    {
                        vtuber::ui::open_window("http://127.0.0.1:8765/avatar?cam=half");
                    }
                });
            });
            if self.avatar_tab {
                let stage_h = (height - 45.0).max(80.0);
                egui::Frame::NONE
                    .fill(super::BG)
                    .stroke(Stroke::new(1.0, super::RULE))
                    .corner_radius(6.0)
                    .inner_margin(10.0)
                    .show(ui, |ui| {
                        ui.set_min_height((stage_h - 20.0).max(60.0));
                        let phase = if self.speaking {
                            "Speaking"
                        } else if self.listening {
                            "Listening"
                        } else if self.thinking {
                            "Thinking"
                        } else {
                            "Idle"
                        };
                        let top_em = self
                            .emotions
                            .iter()
                            .enumerate()
                            .max_by(|a, b| a.1.total_cmp(b.1))
                            .filter(|(_, v)| **v > 0.05)
                            .map(|(i, _)| NEURO_EMOTIONS[i])
                            .unwrap_or_else(|| {
                                if self.mood_label.is_empty() { "neutral" } else { &self.mood_label }
                            });
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Web VRM Stage").strong().color(super::WHITE));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(RichText::new(phase).size(12.0).color(super::BLUE));
                            });
                        });
                        ui.label(
                            RichText::new(format!("Model: default.vrm | Affect: {top_em}"))
                                .size(12.0)
                                .color(super::MUTED),
                        );
                        ui.add_space(6.0);
                        let v_label = if self.viseme.is_empty() { "neutral" } else { &self.viseme };
                        super::meter_row(ui, "Mouth", self.weight, v_label.to_string(), super::ACCENT);
                        super::meter_row(
                            ui,
                            "Voice",
                            (self.rms * 4.0).min(1.0),
                            format!("{:.0}%", (self.rms * 400.0).min(100.0)),
                            super::GREEN,
                        );
                        ui.add_space(6.0);
                        if ui.button("Open 3D VRM Stage (/avatar)").clicked() {
                            vtuber::ui::open_window("http://127.0.0.1:8765/avatar?cam=half");
                        }
                    });
                return;
            }
            let stage_height = (height - 102.0).max(80.0);
            let (rect, _) = ui.allocate_exact_size(
                Vec2::new(ui.available_width(), stage_height),
                Sense::hover(),
            );
            let pose = self.pose();
            if !self.paused && (pose != Pose::Rest || self.listening || self.thinking) {
                self.time += ui.input(|i| i.stable_dt).min(0.1);
                ui.ctx().request_repaint_after(Duration::from_millis(33));
            }
            self.draw(ui.painter(), rect, pose);
            ui.colored_label(
                super::MUTED,
                if self.sample.is_some() {
                    "Sample only: no VR output"
                } else if self.status.is_empty() {
                    "Waiting for avatar commands"
                } else {
                    self.status
                },
            );
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.;
                ui.spacing_mut().button_padding.x = 6.;
                egui::ComboBox::from_id_salt("bones_sample")
                    .selected_text(self.sample.map_or("Commands", |p| match p {
                        Pose::Wave => "Sample wave",
                        Pose::Nod => "Sample nod",
                        Pose::Bow => "Sample bow",
                        Pose::Point => "Sample point",
                        Pose::Walk => "Sample walk",
                        _ => "Sample rest",
                    }))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.sample, None, "Commands");
                        for p in [
                            Pose::Wave,
                            Pose::Nod,
                            Pose::Bow,
                            Pose::Point,
                            Pose::Walk,
                            Pose::Rest,
                        ] {
                            ui.selectable_value(
                                &mut self.sample,
                                Some(p),
                                format!("Sample {}", p.name()),
                            );
                        }
                    });
                if ui
                    .button(if self.side { "Side" } else { "Front" })
                    .clicked()
                {
                    self.side = !self.side;
                }
                if ui
                    .button(if self.paused { "Play" } else { "Pause" })
                    .clicked()
                {
                    self.paused = !self.paused;
                }
            });
        });
    }

    fn draw(&self, painter: &egui::Painter, rect: Rect, pose: Pose) {
        let painter = painter.with_clip_rect(rect);
        let pale = Color32::from_rgb(176, 190, 212);
        let accent = super::BLUE;
        let gaze_color = super::GREEN;
        painter.rect_filled(rect, 6.0, super::BG);
        painter.rect_stroke(
            rect,
            6.0,
            Stroke::new(1.0, super::RULE),
            egui::StrokeKind::Inside,
        );
        let scale = (rect.height() / 2.24).min(rect.width() / 1.92);
        let yaw = if self.side { 1.25_f32 } else { -0.14_f32 } + self.movement[2] * 0.8;
        let project = |p: [f32; 3]| -> Pos2 {
            let depth = p[0] * yaw.sin() + p[2] * yaw.cos();
            Pos2::new(
                rect.center().x + scale * (p[0] * yaw.cos() - p[2] * yaw.sin()),
                rect.center().y + scale * (0.91 - p[1] + depth * 0.19),
            )
        };
        for i in -10..=10 {
            let d = i as f32 * 0.2;
            for (a, b) in [
                ([d, 0.0, -2.0], [d, 0.0, 2.0]),
                ([-2.0, 0.0, d], [2.0, 0.0, d]),
            ] {
                painter.line_segment(
                    [project(a), project(b)],
                    Stroke::new(1.0, Color32::from_rgb(32, 37, 48)),
                );
            }
        }
        let bone = |a, b, active: bool| {
            let color = if active { accent } else { pale };
            let (a, b) = (project(a), project(b));
            painter.line_segment([a, b], Stroke::new((scale * 0.024).max(2.0), color));
            for p in [a, b] {
                painter.circle_filled(p, (scale * 0.035).max(2.0), color);
            }
        };
        let t = self.time;
        let walk = pose == Pose::Walk;
        let lean = if pose == Pose::Bow {
            0.55 + 0.42 * (t * 2.7).cos()
        } else if self.listening {
            0.06
        } else if pose == Pose::Speaking {
            0.03 * (t * 2.4).sin()
        } else {
            0.0
        };
        let hip = [0.0, 0.94, 0.0];
        let neck = [0.0, hip[1] + 0.56 * lean.cos(), 0.56 * lean.sin()];
        let pitch = if pose == Pose::Nod {
            0.25 + 0.24 * (t * 5.0).cos()
        } else if pose == Pose::Speaking {
            lean + self.head_rpy[1] + 0.08 * (t * 3.1).sin() * (0.3 + self.weight)
        } else if self.thinking {
            -0.08
        } else {
            lean
        };
        let head = [
            if pose == Pose::Speaking {
                self.head_rpy[0] * 0.14
            } else if self.thinking {
                0.04
            } else {
                0.0
            },
            neck[1] + 0.17 * pitch.cos(),
            neck[2] + 0.17 * pitch.sin(),
        ];
        bone(hip, neck, pose == Pose::Bow);
        bone(neck, head, pose == Pose::Nod);
        for side in [-1.0_f32, 1.0] {
            let step = if walk { side * (t * 5.0).sin() } else { 0.0 };
            let waist = [side * 0.11, hip[1], 0.0];
            let knee = [side * 0.13, 0.52, step * 0.12];
            let ankle = [
                side * 0.145,
                0.09 + if walk { 0.08 * step.max(0.0) } else { 0.0 },
                step * 0.22,
            ];
            bone(hip, waist, false);
            bone(waist, knee, walk);
            bone(knee, ankle, walk);
            bone(ankle, [ankle[0], 0.04, ankle[2] + 0.14], walk);
            let shoulder = [side * 0.205, neck[1] - 0.04, neck[2]];
            bone(neck, shoulder, false);
            let active = side < 0.0 && (pose == Pose::Wave || pose == Pose::Point);
            let speak_arm = pose == Pose::Speaking;
            let amp = (0.35 + self.weight * 0.65).min(1.0);
            let phase = if side < 0.0 { t * 2.4 } else { t * 2.4 + 2.2 };
            let upper: f32 = if active {
                if pose == Pose::Wave { 1.36 } else { 1.48 }
            } else if speak_arm {
                0.30 + 0.28 * amp * (0.5 + 0.5 * phase.sin())
            } else {
                0.28
            };
            let lower: f32 = if active {
                if pose == Pose::Wave {
                    3.1 + 0.44 * (t * 6.0).sin()
                } else {
                    1.64
                }
            } else if speak_arm {
                0.65 + 0.85 * amp * (0.5 + 0.5 * (phase - 0.4).sin())
            } else {
                0.19
            };
            let swing = if walk && !active {
                -0.15 * step
            } else if speak_arm {
                0.14 * amp * phase.cos()
            } else {
                0.0
            };
            let elbow = [
                shoulder[0] + side * 0.32 * upper.sin(),
                shoulder[1] - 0.32 * upper.cos(),
                shoulder[2] + swing,
            ];
            let wrist = [
                elbow[0] + side * 0.285 * lower.sin(),
                elbow[1] - 0.285 * lower.cos(),
                elbow[2] + swing,
            ];
            bone(shoulder, elbow, active);
            bone(elbow, wrist, active);
        }
        painter.circle_filled(
            project(head),
            scale * 0.12,
            if pose == Pose::Nod { accent } else { pale },
        );
        painter.circle_filled(project(head), scale * 0.10, Color32::from_rgb(38, 58, 80));
        let look = [
            head[0] + self.gaze[0] * 0.09,
            head[1] + self.gaze[1] * 0.08,
            head[2] + 0.1,
        ];
        painter.circle_filled(project(look), 3.0, gaze_color);
        if self.speaking {
            let r = 2.0 + 3.0 * self.weight.max(0.2);
            painter.circle_filled(project([look[0], look[1] - 0.05, look[2]]), r, super::ACCENT);
        }
        if self.sample.is_none() {
            for (slot, pos) in &self.trackers {
                let point = project(*pos);
                painter.rect_stroke(
                    Rect::from_center_size(point, Vec2::splat(10.0)),
                    0.0,
                    Stroke::new(2.0, gaze_color),
                    egui::StrokeKind::Inside,
                );
                painter.text(
                    point + Vec2::new(8.0, 0.0),
                    egui::Align2::LEFT_CENTER,
                    slot,
                    egui::FontId::monospace(11.0),
                    gaze_color,
                );
            }
        }
        painter.text(
            rect.left_top() + Vec2::new(8.0, 6.0),
            egui::Align2::LEFT_TOP,
            format!("Pose: {}", pose.name()),
            egui::FontId::proportional(13.0),
            super::MUTED,
        );
        if !self.trackers.is_empty() && self.sample.is_none() {
            painter.text(
                rect.left_bottom() + Vec2::new(8.0, -5.0),
                egui::Align2::LEFT_BOTTOM,
                "Raw tracker points (unassigned)",
                egui::FontId::proportional(11.0),
                gaze_color,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn event(cmd: serde_json::Value, allowed: bool, reason: &str) -> Event {
        Event::new(
            AVATAR_STATE,
            json!({"cmd": cmd, "allowed": allowed, "reason": reason, "result": "dry-run: test"}),
        )
    }
    #[test]
    fn blocked_commands_do_not_change_pose_or_trackers() {
        let mut v = Viewport::default();
        v.apply(&event(
            json!({"op":"gesture","name":"wave"}),
            true,
            "allowed",
        ));
        v.apply(&event(
            json!({"op":"move","forward":1.0,"strafe":0.0,"turn":0.0}),
            false,
            "blocked",
        ));
        v.apply(&event(
            json!({"op":"tracker_pose","slot":"1","pos":[1,2,3],"rot":[0,0,0]}),
            false,
            "blocked",
        ));
        assert_eq!(v.pose(), Pose::Wave);
        assert!(v.trackers.is_empty());
    }
    #[test]
    fn motion_stop_and_emergency_clear_state() {
        let mut v = Viewport::default();
        v.apply(&event(
            json!({"op":"move","forward":1.0,"strafe":0.0,"turn":0.0}),
            true,
            "allowed",
        ));
        assert_eq!(v.pose(), Pose::Walk);
        v.apply(&event(json!({"op":"stop_move"}), true, "allowed"));
        assert_eq!(v.pose(), Pose::Rest);
        v.sample = Some(Pose::Bow);
        v.apply(&event(
            json!({"op":"speaking","on":false}),
            true,
            "emergency_stop",
        ));
        assert_eq!(v.pose(), Pose::Rest);
        assert!(v.sample.is_none());
    }
    #[test]
    fn tracker_commands_remain_unassigned_and_delivery_is_distinct() {
        let mut v = Viewport::default();
        let mut e = event(
            json!({"op":"tracker_pose","slot":"1","pos":[1,2,3],"rot":[0,0,0]}),
            true,
            "allowed",
        );
        v.apply(&e);
        assert_eq!(v.trackers.get("1"), Some(&[1.0, 2.0, 3.0]));
        assert_eq!(v.pose(), Pose::Rest);
        assert!(v.status.starts_with("Dry run"));
        e.data["result"] = json!("osc: sent");
        v.apply(&e);
        assert!(v.status.starts_with("OSC sent"));
    }
}
