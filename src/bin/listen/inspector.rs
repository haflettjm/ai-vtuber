//! Live view of Nova's mood, goal, intention queue, and working memory.
use eframe::egui::{self, Color32, FontId, RichText, Stroke};
use serde_json::Value;
use vtuber::events;

use super::{ACCENT, BLUE, CARD, GREEN, MUTED, RULE, WHITE, card, model::Model, time};

fn card_section(
    ui: &mut egui::Ui,
    id: &'static str,
    title: &str,
    badge: &str,
    default_open: bool,
    contents: impl FnOnce(&mut egui::Ui),
) {
    ui.push_id(id, |ui| {
        let state_id = ui.scope_id().with("open");
        let mut open = ui
            .data_mut(|data| data.get_persisted::<bool>(state_id))
            .unwrap_or(default_open);
        card().show(ui, |ui| {
            ui.horizontal(|ui| {
                let chevron = if open { super::Icon::Down } else { super::Icon::Right };
                if ui
                    .add(
                        egui::Button::new((
                            chevron.draw(BLUE),
                            RichText::new(title)
                                .size(14.5)
                                .strong()
                                .color(WHITE),
                        ))
                        .frame_when_inactive(false),
                    )
                    .clicked()
                {
                    open = !open;
                    ui.data_mut(|data| data.insert_persisted(state_id, open));
                }
                if !badge.is_empty() {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(badge).size(12.5).color(MUTED));
                    });
                }
            });
            if open {
                ui.add_space(6.);
                contents(ui);
            }
        });
        ui.add_space(8.);
    });
}

fn meter(
    ui: &mut egui::Ui,
    name: &str,
    value: Option<f64>,
    ratio: impl FnOnce(f64) -> f64,
    color: Color32,
    center_tick: bool,
) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(name).size(13.).color(MUTED));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                RichText::new(value.map_or_else(|| "--".into(), |v| format!("{v:+.2}")))
                    .size(13.)
                    .monospace()
                    .color(WHITE),
            );
        });
    });
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 6.), egui::Sense::hover());
    ui.painter().rect_filled(rect, 3., RULE);
    if let Some(v) = value {
        let fill = rect.width() * ratio(v).clamp(0., 1.) as f32;
        ui.painter().rect_filled(
            egui::Rect::from_min_size(rect.min, egui::vec2(fill, rect.height())),
            3.,
            color,
        );
    }
    if center_tick {
        let cx = rect.center().x;
        ui.painter().line_segment(
            [egui::pos2(cx, rect.top() - 1.), egui::pos2(cx, rect.bottom() + 1.)],
            Stroke::new(1., MUTED),
        );
    }
    ui.add_space(6.);
}

/// Draws the panel with her mood, board and last decisions.
pub(super) fn show(ui: &mut egui::Ui, m: &Model) {
    let mood_label = m.mood["label"].as_str().unwrap_or("--");
    card_section(ui, "mood", "Mood", mood_label, true, |ui| {
        meter(
            ui,
            "Valence",
            m.mood["valence"].as_f64(),
            |v| (v + 1.) / 2.,
            GREEN,
            true,
        );
        meter(
            ui,
            "Energy",
            m.mood["energy"].as_f64(),
            |v| v,
            BLUE,
            false,
        );
        if m.mood_history.len() >= 2 {
            let (rect, response) = ui.allocate_exact_size(
                egui::vec2(ui.available_width(), 32.),
                egui::Sense::hover(),
            );
            response.on_hover_text("Green: valence (-1 to +1) | Blue: energy (0 to 1)");
            let step = m.mood_history.len().div_ceil(rect.width().max(1.) as usize);
            for (index, color) in [GREEN, BLUE].into_iter().enumerate() {
                let points = m
                    .mood_history
                    .iter()
                    .enumerate()
                    .rev()
                    .step_by(step)
                    .map(|(i, sample)| {
                        egui::pos2(
                            rect.left()
                                + rect.width() * i as f32 / (m.mood_history.len() - 1) as f32,
                            rect.bottom() - rect.height() * sample[index].clamp(0., 1.),
                        )
                    })
                    .collect();
                ui.painter()
                    .add(egui::Shape::line(points, Stroke::new(1.5, color)));
            }
        }
        if let Some(why) = m.mood["reason"].as_str().filter(|s| !s.is_empty()) {
            ui.add_space(2.);
            ui.label(RichText::new(why).size(13.).color(MUTED));
        }
    });

    card_section(ui, "focus", "Focus and queue", "", true, |ui| {
        if let Some(t) = m.goal_changed {
            ui.label(
                RichText::new(format!("Updated {}", time(t)))
                    .size(12.5)
                    .color(MUTED),
            );
        }
        ui.label(
            RichText::new(m.board["goal"].as_str().unwrap_or("--"))
                .size(14.)
                .color(WHITE),
        );
        if let Some(why) = m.board["why"].as_str().filter(|s| !s.is_empty()) {
            ui.label(RichText::new(why).size(13.).color(MUTED));
        }
        if !m.queue.is_empty() {
            ui.add_space(6.);
            ui.label(RichText::new("Queued intentions").size(12.5).color(MUTED));
            for (what, urgency) in &m.queue {
                ui.horizontal_wrapped(|ui| {
                    let tag_color = if urgency == "soon" { ACCENT } else { BLUE };
                    ui.label(RichText::new(format!("[{urgency}]")).size(12.5).monospace().color(tag_color));
                    ui.label(RichText::new(what).size(13.).color(WHITE));
                });
            }
        }
    });

    let mut facts = Vec::new();
    for e in m.history.iter().rev().filter(|e| e.kind == events::THOUGHT) {
        facts.extend(
            e.data["facts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|fact| fact["text"].as_str()),
        );
        if facts.len() >= 4 {
            break;
        }
    }
    card_section(
        ui,
        "memory",
        "Memory",
        &format!("{} recent", facts.len()),
        true,
        |ui| {
            if facts.is_empty() {
                ui.label(RichText::new("No recent facts").size(13.).color(MUTED));
            } else {
                for fact in facts {
                    ui.label(RichText::new(format!("- {fact}")).size(13.5).color(WHITE));
                }
            }
        },
    );

    for (key, label) in [
        ("plan", "Next steps"),
        ("notes", "Notes"),
        ("bring_up", "Bring up"),
    ] {
        let items: Vec<_> = m.board[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        card_section(ui, key, label, &format!("{}", items.len()), false, |ui| {
            if items.is_empty() {
                ui.label(RichText::new("Nothing yet").size(13.).color(MUTED));
            } else {
                for item in items {
                    ui.label(RichText::new(format!("- {item}")).size(13.5).color(WHITE));
                }
            }
        });
    }
    let _ = (CARD, FontId::proportional(13.));
}
