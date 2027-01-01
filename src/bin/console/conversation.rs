//! View 1: Persisted + live conversation timeline, source filters, emotion badges, composer.
use super::client::WorkerCmd;
use super::icons::Icon;
use super::state::{ConsoleState, ConvFilter};
use super::{card, panel, title, ACCENT, BG, BLUE, GREEN, MUTED, PANEL, RED, RULE, WHITE};
use eframe::egui::{self, Align, Color32, CornerRadius, Layout, RichText, Stroke};

pub fn show(
    ui: &mut egui::Ui,
    state: &mut ConsoleState,
    send: &mut dyn FnMut(WorkerCmd),
) {
    // Bottom composer panel inside the conversation view.
    egui::Panel::bottom("conv_composer")
        .frame(panel(PANEL).inner_margin(egui::Margin::symmetric(14, 10)))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let edit = ui.add(
                    egui::TextEdit::singleline(&mut state.composer)
                        .id(egui::Id::unique("console_composer"))
                        .hint_text("Message Nova (F2)")
                        .desired_width((ui.available_width() - 96.0).max(120.0))
                        .margin(8)
                        .char_limit(2000),
                );
                if ui.input(|i| i.key_pressed(egui::Key::F2)) {
                    edit.request_focus();
                }
                let btn = ui.add_enabled(
                    state.connected && !state.composer.trim().is_empty(),
                    egui::Button::new((Icon::Send.draw(BG), RichText::new("Send").strong().color(BG)))
                        .min_size(egui::vec2(72.0, 34.0))
                        .fill(BLUE),
                );
                let pressed_enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (btn.clicked() || pressed_enter) && !state.composer.trim().is_empty() {
                    let msg = std::mem::take(&mut state.composer);
                    send(WorkerCmd::Say(msg));
                    edit.request_focus();
                }
            });
        });

    egui::CentralPanel::default()
        .frame(panel(BG).inner_margin(14))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                title(ui, Icon::Chat, "Conversation");
                ui.add_space(8.0);
                for filter in ConvFilter::ALL {
                    let selected = state.conv_filter == filter;
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(filter.label())
                                    .size(12.5)
                                    .color(if selected { BG } else { WHITE }),
                            )
                            .fill(if selected { BLUE } else { Color32::from_rgb(30, 34, 42) })
                            .stroke(Stroke::new(1.0, if selected { BLUE } else { RULE }))
                            .corner_radius(CornerRadius::same(12)),
                        )
                        .clicked()
                    {
                        state.conv_filter = filter;
                    }
                }
            });
            ui.add_space(8.0);

            let turns: Vec<_> = state.visible_turns().into_iter().cloned().collect();
            let partial = state.model.partial.clone();

            egui::ScrollArea::vertical()
                .id_salt("conv_scroll")
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    if turns.is_empty() && partial.is_empty() {
                        card().show(ui, |ui| {
                            ui.label(RichText::new("No messages yet").size(15.0).strong().color(WHITE));
                            ui.label(
                                RichText::new("Type below or connect to an active Nova backend to see live turns.")
                                    .size(13.0)
                                    .color(MUTED),
                            );
                        });
                        return;
                    }
                    for t in &turns {
                        let (accent, fill) = if t.is_error {
                            (RED, Color32::from_rgb(42, 24, 28))
                        } else if t.is_nova {
                            (GREEN, Color32::from_rgb(30, 34, 42))
                        } else if t.source == ConvFilter::Chat {
                            (ACCENT, Color32::from_rgb(24, 27, 34))
                        } else {
                            (BLUE, Color32::from_rgb(21, 25, 33))
                        };
                        ui.push_id(&t.key, |ui| {
                            egui::Frame::NONE
                                .fill(fill)
                                .stroke(Stroke::new(1.0, RULE))
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(egui::Margin::symmetric(12, 8))
                                .show(ui, |ui| {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(RichText::new(&t.speaker).size(14.0).strong().color(accent));
                                        if !t.badge.is_empty() {
                                            pill_badge(ui, &t.badge, MUTED);
                                        }
                                        if !t.emotion.is_empty() {
                                            pill_badge(ui, &t.emotion, ACCENT);
                                        }
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            if t.wall_s > 0.0 {
                                                let secs = (t.wall_s as u64) % 86400;
                                                ui.label(
                                                    RichText::new(format!(
                                                        "{:02}:{:02}:{:02}",
                                                        secs / 3600,
                                                        secs / 60 % 60,
                                                        secs % 60
                                                    ))
                                                    .size(11.5)
                                                    .monospace()
                                                    .color(MUTED),
                                                );
                                            }
                                            if let Some(dur) = t.total_s {
                                                ui.label(
                                                    RichText::new(format!("{dur:.2}s"))
                                                        .size(11.5)
                                                        .monospace()
                                                        .color(if dur > 3.0 { ACCENT } else { MUTED }),
                                                );
                                            }
                                        });
                                    });
                                    ui.add_space(3.0);
                                    ui.label(RichText::new(&t.text).size(14.5).color(WHITE));
                                });
                            ui.add_space(6.0);
                        });
                    }
                    if !partial.is_empty() {
                        egui::Frame::NONE
                            .fill(Color32::from_rgb(21, 25, 33))
                            .stroke(Stroke::new(1.0, BLUE))
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(egui::Margin::symmetric(12, 8))
                            .show(ui, |ui| {
                                ui.label(RichText::new("Listening (live)").size(12.0).strong().color(BLUE));
                                ui.label(RichText::new(&partial).size(14.5).color(WHITE));
                            });
                    }
                });
        });
}

fn pill_badge(ui: &mut egui::Ui, text: &str, color: Color32) {
    egui::Frame::NONE
        .fill(Color32::from_rgb(38, 43, 54))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(egui::Margin::symmetric(6, 1))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(11.5).color(color));
        });
}
