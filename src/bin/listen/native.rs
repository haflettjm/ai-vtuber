//! Native broadcast console. The listener owns audio, model loading, and shutdown.
use anyhow::Result;
use eframe::egui::{self, Color32, CornerRadius, RichText, Stroke};
use serde_json::Value;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;
use tokio::sync::{broadcast, mpsc};
use vtuber::{
    events::{self, Event},
    session::Meter,
};

pub(crate) const BG: Color32 = Color32::from_rgb(17, 19, 23);
pub(crate) const PANEL: Color32 = Color32::from_rgb(23, 26, 32);
pub(crate) const CARD: Color32 = Color32::from_rgb(30, 34, 42);
pub(crate) const RULE: Color32 = Color32::from_rgb(49, 56, 70);
pub(crate) const WHITE: Color32 = Color32::from_rgb(236, 239, 244);
pub(crate) const MUTED: Color32 = Color32::from_rgb(167, 178, 196);
pub(crate) const BLUE: Color32 = Color32::from_rgb(100, 202, 255);
pub(crate) const GREEN: Color32 = Color32::from_rgb(52, 211, 153);
pub(crate) const ACCENT: Color32 = Color32::from_rgb(245, 158, 11);
pub(crate) const RED: Color32 = Color32::from_rgb(248, 113, 113);

/// Opens the window and returns when it is closed. `done` is true once the listener has ended,
/// which closes the window too. It must run on the main thread.
pub fn run(
    commands: mpsc::Sender<Command>,
    meter: Arc<Mutex<Meter>>,
    muted: Arc<AtomicBool>,
    status: Arc<Mutex<Value>>,
    done: Arc<AtomicBool>,
    events: broadcast::Receiver<Event>,
    mumble: Arc<Mutex<Option<Arc<vtuber::mumble_control::MumbleController>>>>,
) -> Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1260., 840.])
            .with_min_inner_size([960., 680.])
            .with_icon(icons::app_icon())
            .with_app_id("ai-vtuber"),
        ..Default::default()
    };
    let result = eframe::run_native(
        "Nova Console",
        options,
        Box::new(move |cc| {
            configure_style(&cc.egui_ctx);
            Ok(Box::new(Monitor {
                commands,
                meter,
                muted,
                status,
                done,
                events,
                mumble,
                mumble_settings: vtuber::mumble::MumbleSettings::load().unwrap_or_default(),
                mumble_password: String::new(),
                discord_settings: vtuber::discord::DiscordSettings::load().unwrap_or_default(),
                discord_token: String::new(),
                model: Default::default(),
                input: String::new(),
                error: String::new(),
                voice_id: vtuber::voice::current_voice_id_in(std::path::Path::new("config.toml"))
                    .unwrap_or_else(|| vtuber::voice::VOICE_PRESETS[0].voice_id.to_string()),
                layout: Layout::default(),
                viewport: Default::default(),
            }))
        }),
    );

    result.map_err(|e| anyhow::anyhow!("opening native monitor: {e}"))
}

fn configure_style(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.global_style_mut(|style| {
        let r6 = CornerRadius::same(6);
        style.animation_time = 0.;
        style.visuals.panel_fill = BG;
        style.visuals.window_fill = PANEL;
        style.visuals.menu_corner_radius = r6;
        style.visuals.widgets.noninteractive.bg_fill = CARD;
        style.visuals.widgets.noninteractive.bg_stroke = Stroke::new(1., RULE);
        style.visuals.widgets.noninteractive.corner_radius = r6;
        style.visuals.widgets.inactive.weak_bg_fill = CARD;
        style.visuals.widgets.inactive.bg_fill = CARD;
        style.visuals.widgets.inactive.bg_stroke = Stroke::new(1., RULE);
        style.visuals.widgets.inactive.corner_radius = r6;
        style.visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(40, 46, 57);
        style.visuals.widgets.hovered.bg_stroke = Stroke::new(1., BLUE);
        style.visuals.widgets.hovered.corner_radius = r6;
        style.visuals.widgets.active.weak_bg_fill = Color32::from_rgb(46, 53, 66);
        style.visuals.widgets.active.corner_radius = r6;
        style.visuals.extreme_bg_color = Color32::from_rgb(13, 15, 19);
        style.visuals.override_text_color = Some(WHITE);
        style.visuals.selection.bg_fill = Color32::from_rgb(38, 63, 84);
        style.spacing.item_spacing = egui::vec2(8., 7.);
        style.spacing.button_padding = egui::vec2(10., 6.);
        style
            .text_styles
            .insert(egui::TextStyle::Body, egui::FontId::proportional(14.5));
        style
            .text_styles
            .insert(egui::TextStyle::Button, egui::FontId::proportional(14.5));
        style
            .text_styles
            .insert(egui::TextStyle::Small, egui::FontId::proportional(12.5));
        style
            .text_styles
            .insert(egui::TextStyle::Monospace, egui::FontId::monospace(12.5));
    });
}

struct Monitor {
    commands: mpsc::Sender<Command>,
    meter: Arc<Mutex<Meter>>,
    muted: Arc<AtomicBool>,
    status: Arc<Mutex<Value>>,
    done: Arc<AtomicBool>,
    events: broadcast::Receiver<Event>,
    mumble: Arc<Mutex<Option<Arc<vtuber::mumble_control::MumbleController>>>>,
    mumble_settings: vtuber::mumble::MumbleSettings,
    mumble_password: String,
    discord_settings: vtuber::discord::DiscordSettings,
    discord_token: String,
    model: model::Model,
    input: String,
    error: String,
    voice_id: String,
    layout: Layout,
    viewport: bones::Viewport,
}

#[path = "icons.rs"]
mod icons;
use icons::Icon;
#[path = "commands.rs"]
pub(super) mod commands;
pub(super) use commands::Command;
#[path = "bones.rs"]
mod bones;
#[path = "model.rs"]
mod model;
#[path = "activity.rs"]
mod activity;
#[path = "inspector.rs"]
mod inspector;

fn panel(color: Color32) -> egui::Frame {
    egui::Frame::NONE.fill(color).inner_margin(14)
}

pub(crate) fn card() -> egui::Frame {
    egui::Frame::NONE
        .fill(CARD)
        .stroke(Stroke::new(1., RULE))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(12)
}

fn title(ui: &mut egui::Ui, icon: Icon, text: &str) {
    ui.add(egui::WidgetAtom::new((
        icon.draw(BLUE),
        RichText::new(text).size(15.5).strong().color(WHITE),
    )));
}

fn time(t: f64) -> String {
    let t = t as u64;
    format!("{:02}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60)
}

fn plot(ui: &mut egui::Ui, values: impl Iterator<Item = f64>, color: Color32) {
    let data: Vec<_> = values.collect();
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width().max(1.), 20.),
        egui::Sense::hover(),
    );
    let max = data.iter().copied().fold(0.001, f64::max);
    let pts: Vec<_> = data
        .iter()
        .enumerate()
        .map(|(i, v)| {
            egui::pos2(
                rect.left() + rect.width() * i as f32 / data.len().saturating_sub(1).max(1) as f32,
                rect.bottom() - rect.height() * (v / max) as f32,
            )
        })
        .collect();
    if pts.len() > 1 {
        ui.painter()
            .add(egui::Shape::line(pts, Stroke::new(1.4, color)));
    }
}

#[derive(Default)]
struct Layout {
    hide_preview: bool,
    hide_mind: bool,
    pipeline_details: bool,
    drawer: bool,
    // Index of the open log tab.
    log: usize,
}

fn tab(ui: &mut egui::Ui, label: &str, selected: bool) -> egui::Response {
    let r = ui.add(
        egui::Button::new(RichText::new(label).color(if selected { WHITE } else { MUTED }))
            .frame_when_inactive(false),
    );
    if selected {
        let rect = r.rect.shrink2(egui::vec2(6., 0.));
        ui.painter().line_segment(
            [rect.left_bottom(), rect.right_bottom()],
            Stroke::new(2., BLUE),
        );
    }
    r
}

fn meter_row(ui: &mut egui::Ui, name: &str, value: f32, label: String, color: Color32) {
    ui.horizontal(|ui| {
        ui.add_sized([54., 20.], egui::Label::new(RichText::new(name).size(13.).color(MUTED)));
        let (r, _) = ui.allocate_exact_size(
            egui::vec2((ui.available_width() - 88.).max(30.), 6.),
            egui::Sense::hover(),
        );
        ui.painter().rect_filled(r, 3., RULE);
        if value > 0. {
            ui.painter().rect_filled(
                egui::Rect::from_min_size(r.min, egui::vec2(r.width() * value.min(1.), r.height())),
                3.,
                color,
            );
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(label).size(12.5).monospace().color(WHITE));
        });
    });
}

impl Monitor {
    fn voice_picker(&mut self, ui: &mut egui::Ui, id_salt: &'static str) {
        let selected_label = vtuber::voice::VOICE_PRESETS
            .iter()
            .find(|p| p.voice_id == self.voice_id)
            .map(|p| p.label)
            .unwrap_or("Custom");
        let mut picked: Option<String> = None;
        egui::ComboBox::from_id_salt(id_salt)
            .width(ui.available_width())
            .truncate()
            .selected_text(selected_label)
            .show_ui(ui, |ui| {
                for p in vtuber::voice::VOICE_PRESETS {
                    if ui
                        .selectable_label(self.voice_id == p.voice_id, p.label)
                        .clicked()
                    {
                        picked = Some(p.voice_id.to_string());
                    }
                }
            });
        if let Some(id) = picked {
            if id != self.voice_id {
                self.voice_id = id.clone();
                self.send(Command::SetVoice(id));
            }
        }
    }

    fn situation_picker(&mut self, ui: &mut egui::Ui) {
        let current_mode = if self.model.situation_mode.is_empty() {
            "auto"
        } else {
            self.model.situation_mode.as_str()
        };
        let label = if self.model.situation_label.is_empty() {
            "Auto: detecting"
        } else {
            self.model.situation_label.as_str()
        };
        let mut picked: Option<&'static str> = None;
        egui::ComboBox::from_id_salt("situation_picker")
            .width(ui.available_width())
            .truncate()
            .selected_text(label)
            .show_ui(ui, |ui| {
                for (mode, text) in [
                    ("auto", "Auto (detect)"),
                    ("direct", "Direct 1:1"),
                    ("voice_call", "Voice call"),
                    ("video_call", "Video call"),
                    ("livestream", "Livestream"),
                ] {
                    if ui.selectable_label(current_mode == mode, text).clicked() {
                        picked = Some(mode);
                    }
                }
            });
        if let Some(mode) = picked {
            self.model.situation_mode = mode.to_string();
            self.send(Command::SetSituation(mode.to_string()));
        }
    }

    fn header(&mut self, ui: &mut egui::Ui, status: &Value, ready: bool, muted: bool, active_muted: bool) {
        ui.horizontal(|ui| {
            ui.add(egui::WidgetAtom::new((Icon::Wave.draw(BLUE), RichText::new("Nova").size(21.).strong().color(WHITE))));
            let activity = if active_muted { "Input muted" } else { self.model.activity() };
            let state_color = if active_muted {
                RED
            } else if !ready {
                MUTED
            } else {
                match activity {
                    "Listening" => BLUE,
                    "Thinking" => ACCENT,
                    "Speaking" => GREEN,
                    _ => GREEN,
                }
            };
            egui::Frame::NONE
                .fill(CARD)
                .stroke(Stroke::new(1., RULE))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(egui::Margin::symmetric(8, 3))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let (dot, _) =
                            ui.allocate_exact_size(egui::vec2(8., 8.), egui::Sense::hover());
                        ui.painter().circle_filled(dot.center(), 4., state_color);
                        ui.label(RichText::new(activity).size(13.).color(state_color));
                    });
                });
            let brain = status["brain"].as_str().unwrap_or("Loading");
            let brain = brain.strip_prefix("brain: ").unwrap_or(brain);
            ui.add_sized([(ui.available_width() - 570.).clamp(60., 320.), 22.],
                egui::Label::new(RichText::new(brain).size(12.5).color(MUTED)).truncate())
                .on_hover_text(brain);

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.;
                if ui
                    .add_enabled(
                        ready && status["ok"] == true,
                        egui::Button::new((Icon::Stop.draw(RED), RichText::new("Interrupt").color(RED)))
                            .fill(Color32::from_rgb(56, 28, 32))
                            .stroke(Stroke::new(1., Color32::from_rgb(94, 42, 48))),
                    )
                    .on_hover_text("Interrupt current turn")
                    .clicked()
                {
                    self.send(Command::Interrupt);
                }
                let mic_btn = if muted {
                    egui::Button::new((Icon::MicOff.draw(RED), RichText::new("Unmute local mic").color(RED)))
                        .fill(Color32::from_rgb(56, 28, 32))
                } else {
                    egui::Button::new((Icon::Mic.draw(WHITE), "Mute local mic"))
                };
                if ui
                    .add_enabled(ready, mic_btn)
                    .on_hover_text("Toggle local microphone (M)")
                    .clicked()
                {
                    self.send(Command::ToggleMute);
                }
                ui.separator();
                if ui
                    .add(egui::Button::new((Icon::Inspector.draw(BLUE), "Inspector")).selected(!self.layout.hide_mind))
                    .on_hover_text("Toggle inspector (F4)")
                    .clicked()
                {
                    self.layout.hide_mind = !self.layout.hide_mind;
                }
                if ui
                    .add(egui::Button::new((Icon::Setup.draw(BLUE), "Setup")).selected(!self.layout.hide_preview))
                    .on_hover_text("Toggle session setup and stage (F3)")
                    .clicked()
                {
                    self.layout.hide_preview = !self.layout.hide_preview;
                }
                ui.separator();
                ui.label(
                    RichText::new(time(events::now()))
                        .size(12.5)
                        .monospace()
                        .color(MUTED),
                );
            });
        });
    }

    fn pipeline(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let expanded = self.layout.pipeline_details;
            if ui
                .add(
                    egui::Button::new((Icon::Chart.draw(BLUE), "Stats"))
                        .selected(expanded)
                        .frame_when_inactive(false),
                )
                .on_hover_text("Toggle session averages and p95 (F5)")
                .clicked()
            {
                self.layout.pipeline_details = !expanded;
            }
            ui.separator();
            let m = &self.model;
            let items = [
                ("VAD", &m.metrics[0], "ms", 5.),
                ("Whisper", &m.metrics[1], "x", 0.5),
                ("Memory", &m.metrics[2], "ms", f64::INFINITY),
                ("Speaker", &m.metrics[3], "s", f64::INFINITY),
                ("First audio", &m.ttfa, "ms", f64::INFINITY),
                ("Reply", &m.metrics[4], "s", 3.),
            ];
            let width = ui.available_width();
            ui.allocate_ui_with_layout(
                egui::vec2(width, if expanded { 46. } else { 24. }),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.columns(items.len(), |cols| {
                        for (i, (name, metric, unit, limit)) in items.into_iter().enumerate() {
                            let ui = &mut cols[i];
                            let color = if metric.latest.is_some_and(|x| x > limit) {
                                ACCENT
                            } else {
                                WHITE
                            };
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(name).size(12.5).color(MUTED));
                                let text = metric
                                    .latest
                                    .map_or_else(|| "--".into(), |v| format!("{v:.2} {unit}"));
                                ui.label(
                                    RichText::new(text).size(13.5).monospace().color(color),
                                );
                            });
                            if expanded {
                                let stats = match (metric.mean(), metric.p95()) {
                                    (Some(a), Some(p)) => format!("avg {a:.2} | p95 {p:.2}"),
                                    _ => "avg -- | p95 --".into(),
                                };
                                ui.label(RichText::new(stats).size(11.5).monospace().color(MUTED));
                            }
                        }
                    });
                },
            );
        });
    }

    fn send(&mut self, c: Command) -> bool {
        match self.commands.try_send(c) {
            Ok(()) => {
                self.error.clear();
                true
            }
            Err(e) => {
                self.error = format!("Command failed: {e}");
                false
            }
        }
    }

    fn diagnostics(&self, ui: &mut egui::Ui) {
        let m = &self.model;
        egui::Grid::new("diagnostics")
            .num_columns(5)
            .striped(true)
            .spacing([24., 5.])
            .show(ui, |ui| {
                for label in ["Stage", "Latest", "Session avg", "p95", "Trend"] {
                    ui.colored_label(MUTED, label);
                }
                ui.end_row();
                for (name, metric, unit, limit) in [
                    ("VAD average", &m.metrics[0], "ms", 5.),
                    ("VAD peak", &m.vad_max, "ms", 5.),
                    ("Audio backlog", &m.backlog, "ms", 100.),
                    ("Utterance", &m.audio, "s", f64::INFINITY),
                    ("End wait", &m.end_wait, "s", f64::INFINITY),
                    ("Queue", &m.wait, "s", f64::INFINITY),
                    ("Whisper", &m.asr, "s", f64::INFINITY),
                    ("Real-time factor", &m.metrics[1], "x", 0.5),
                    ("Embedding", &m.embed, "ms", f64::INFINITY),
                    ("Retrieval", &m.metrics[2], "ms", f64::INFINITY),
                    ("Speaker", &m.metrics[3], "s", f64::INFINITY),
                    ("Total reply", &m.metrics[4], "s", 3.),
                    ("First audio", &m.ttfa, "ms", f64::INFINITY),
                    ("Playback", &m.playback, "s", f64::INFINITY),
                ] {
                    ui.label(name);
                    for v in [metric.latest, metric.mean(), metric.p95()] {
                        match v {
                            Some(v) => {
                                ui.colored_label(
                                    if v > limit { ACCENT } else { BLUE },
                                    format!("{v:.2} {unit}"),
                                );
                            }
                            None => {
                                ui.colored_label(MUTED, "--");
                            }
                        }
                    }
                    ui.allocate_ui(egui::vec2(140., 20.), |ui| {
                        plot(ui, metric.trend.iter().rev().take(80).rev().copied(), BLUE)
                    });
                    ui.end_row();
                }
            });
    }

    fn logs(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.;
            if ui
                .add(
                    egui::Button::new((
                        if self.layout.drawer { Icon::Down } else { Icon::Right }.draw(BLUE),
                        "Logs",
                    ))
                    .frame_when_inactive(false),
                )
                .on_hover_text("Toggle logs (F6)")
                .clicked()
            {
                self.layout.drawer = !self.layout.drawer;
            }
            ui.separator();
            for (i, label) in ["Session", "Events", "Thoughts", "Actions", "Diagnostics"]
                .iter()
                .enumerate()
            {
                let active = self.layout.drawer && self.layout.log == i;
                if tab(ui, label, active).clicked() {
                    self.layout.log = i;
                    self.layout.drawer = !active;
                }
            }
            if self.model.backlog.latest.is_some_and(|x| x > 100.) {
                ui.colored_label(ACCENT, "Backlog >100 ms");
            }
            if self.model.vad_max.latest.is_some_and(|x| x > 5.) {
                ui.colored_label(ACCENT, "VAD >5 ms");
            }
            if self.model.missed > 0 {
                ui.colored_label(ACCENT, format!("{} events missed", self.model.missed));
            }
        });
        if !self.layout.drawer {
            return;
        }
        egui::ScrollArea::vertical()
            .id_salt(self.layout.log)
            .stick_to_bottom(self.layout.log != 4)
            .show(ui, |ui| {
                if self.layout.log == 4 {
                    self.diagnostics(ui);
                    return;
                }
                let entries = if self.layout.log == 1 {
                    &self.model.history
                } else {
                    &self.model.session
                };
                for e in entries {
                    let k = e.kind.as_str();
                    if !match self.layout.log {
                        0 | 1 => true,
                        2 => k == events::THOUGHT,
                        _ => matches!(
                            k,
                            events::COMPUTER_ACTION
                                | events::AVATAR_STATE
                                | events::OPERATOR_DECISION
                        ),
                    } {
                        continue;
                    }
                    ui.horizontal_top(|ui| {
                        ui.label(RichText::new(time(e.t)).size(12.5).monospace().color(MUTED));
                        ui.label(
                            RichText::new(k)
                                .size(12.5)
                                .monospace()
                                .color(if k == events::THOUGHT { ACCENT } else { BLUE }),
                        );
                        if self.layout.log == 0 {
                            ui.add(
                                egui::Label::new(e.data["goal"].as_str().unwrap_or(e.text()))
                                    .truncate(),
                            );
                        } else {
                            ui.label(e.data.to_string());
                        }
                    });
                }
            });
    }
}

impl eframe::App for Monitor {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        if self.done.load(Ordering::Acquire) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ctx.request_repaint_after(Duration::from_millis(100));
        for _ in 0..512 {
            match self.events.try_recv() {
                Ok(e) => {
                    self.viewport.apply(&e);
                    self.model.apply(e);
                }
                Err(broadcast::error::TryRecvError::Lagged(n)) => {
                    self.model.lagged(n);
                    self.viewport = Default::default();
                }
                Err(_) => break,
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let meter = self.meter.lock().unwrap().clone();
        let status = self.status.lock().unwrap().clone();
        let muted = self.muted.load(Ordering::Relaxed);
        let ready = self.model.started && !self.model.ended;
        let width = ui.available_width();
        if ready
            && !ui.memory(|m| m.has_focus(egui::Id::unique("composer_input")))
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::M))
        {
            self.send(Command::ToggleMute);
        }
        for (key, flag) in [
            (egui::Key::F3, &mut self.layout.hide_preview),
            (egui::Key::F4, &mut self.layout.hide_mind),
            (egui::Key::F5, &mut self.layout.pipeline_details),
            (egui::Key::F6, &mut self.layout.drawer),
        ] {
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key)) {
                *flag = !*flag;
            }
        }

        egui::Panel::top("header")
            .frame(panel(PANEL).inner_margin(egui::Margin::symmetric(16, 10)))
            .show(ui, |ui| self.header(ui, &status, ready, muted, meter.muted));
        let logs = if self.layout.drawer {
            egui::Panel::bottom("logs")
                .default_size(200.)
                .size_range(120. ..=ui.available_height() * 0.43)
                .resizable(true)
        } else {
            egui::Panel::bottom("logs-bar").exact_size(44.)
        };
        logs.frame(panel(PANEL).inner_margin(egui::Margin::symmetric(14, 7)))
            .show(ui, |ui| self.logs(ui));

        egui::Panel::bottom("pipeline")
            .frame(panel(BG).inner_margin(egui::Margin::symmetric(14, 6)))
            .show(ui, |ui| self.pipeline(ui));

        if !self.layout.hide_preview {
            egui::Panel::left("rig")
                .frame(panel(PANEL))
                .default_size(280.)
                .size_range(250. ..=width * 0.34)
                .resizable(true)
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("preview")
                        .show(ui, |ui| {
                            card().show(ui, |ui| {
                                title(ui, Icon::Setup, "Session");
                                ui.label(RichText::new("Conversation mode").size(13.).color(MUTED));
                                self.situation_picker(ui);
                                ui.label(RichText::new("Nova’s voice").size(13.).color(MUTED));
                                self.voice_picker(ui, "left_voice_picker");
                            });
                            ui.add_space(8.);
                            card().show(ui, |ui| {
                                title(ui, Icon::Setup, "Mumble");
                                ui.label(RichText::new("A call replaces local input and output. One call at a time.").size(11.).color(MUTED));
                                let status = self.mumble.lock().unwrap().as_ref().map(|m| m.status());
                                let mutes = self.mumble.lock().unwrap().as_ref().and_then(|m| m.mute_snapshot());
                                let discord_status = self.mumble.lock().unwrap().as_ref().map(|m| m.discord_status());
                                let state = status.as_ref().map(|s| s.state.as_str()).unwrap_or("starting");
                                ui.label(RichText::new(status.as_ref().map(|s| s.message.as_str()).unwrap_or("Starting integration…")).size(12.).color(MUTED));
                                if let Some(mutes) = mutes {
                                    let mut listen_muted = mutes.mumble_input;
                                    if ui.checkbox(&mut listen_muted, "Mute Mumble listening").changed() {
                                        self.send(Command::SetMute(vtuber::mute::MuteRoute::MumbleInput, listen_muted));
                                    }
                                    let mut speak_muted = mutes.mumble_output;
                                    if ui.checkbox(&mut speak_muted, "Mute Mumble speech").changed() {
                                        self.send(Command::SetMute(vtuber::mute::MuteRoute::MumbleOutput, speak_muted));
                                    }
                                }
                                let editing = matches!(state, "disconnected" | "waiting") && discord_status.as_ref().is_some_and(|s| s.state == "disconnected");
                                ui.add_enabled_ui(editing, |ui| {
                                    ui.label("Server");
                                    ui.text_edit_singleline(&mut self.mumble_settings.host);
                                    ui.horizontal(|ui| {
                                        ui.label("Port");
                                        ui.add(egui::DragValue::new(&mut self.mumble_settings.port).range(1..=65535));
                                    });
                                    ui.label("Nova’s username");
                                    ui.text_edit_singleline(&mut self.mumble_settings.username);
                                    ui.label("Channel path (optional)");
                                    ui.text_edit_singleline(&mut self.mumble_settings.channel);
                                    ui.label("Server password (optional)");
                                    ui.add(egui::TextEdit::singleline(&mut self.mumble_password).password(true));
                                    ui.label("Server CA certificate path (optional)");
                                    ui.text_edit_singleline(&mut self.mumble_settings.ca_file);
                                    ui.checkbox(&mut self.mumble_settings.insecure, "Skip server certificate check");
                                });
                                ui.label(RichText::new("Nova’s certificate: data/mumble/nova-cert.pem").size(11.).color(MUTED));
                                if matches!(state, "connected" | "waiting") && ui.button("Disconnect").clicked() {
                                    self.send(Command::MumbleDisconnect);
                                }
                                if state != "connected" && ui.add_enabled(editing, egui::Button::new("Connect")).clicked() {
                                    let password = std::mem::take(&mut self.mumble_password);
                                    self.send(Command::MumbleConnect(self.mumble_settings.clone(), password));
                                }
                            });
                            ui.add_space(8.);
                            card().show(ui, |ui| {
                                title(ui, Icon::Setup, "Discord voice (experimental)");
                                ui.label(RichText::new("A call replaces local input and output. One call at a time.").size(11.).color(MUTED));
                                let status = self.mumble.lock().unwrap().as_ref().map(|m| m.discord_status());
                                let mutes = self.mumble.lock().unwrap().as_ref().and_then(|m| m.mute_snapshot());
                                let mumble_status = self.mumble.lock().unwrap().as_ref().map(|m| m.status());
                                let state = status.as_ref().map(|s| s.state.as_str()).unwrap_or("starting");
                                if let Some(mutes) = mutes {
                                    let mut listen_muted = mutes.discord_input;
                                    if ui.checkbox(&mut listen_muted, "Mute Discord listening").changed() {
                                        self.send(Command::SetMute(vtuber::mute::MuteRoute::DiscordInput, listen_muted));
                                    }
                                    let mut speak_muted = mutes.discord_output;
                                    if ui.checkbox(&mut speak_muted, "Mute Discord speech").changed() {
                                        self.send(Command::SetMute(vtuber::mute::MuteRoute::DiscordOutput, speak_muted));
                                    }
                                }
                                ui.label(RichText::new(status.as_ref().map(|s| s.message.as_str()).unwrap_or("Starting integration…")).size(12.).color(MUTED));
                                ui.label(RichText::new("One call service at a time. Voice receive is experimental.").size(11.).color(MUTED));
                                let editing = state == "disconnected" && mumble_status.as_ref().is_some_and(|s| s.state == "disconnected");
                                ui.add_enabled_ui(editing, |ui| {
                                    ui.label("Server ID");
                                    ui.text_edit_singleline(&mut self.discord_settings.guild_id);
                                    ui.label("Voice channel ID");
                                    ui.text_edit_singleline(&mut self.discord_settings.channel_id);
                                    ui.label("Bot token");
                                    ui.add(egui::TextEdit::singleline(&mut self.discord_token).password(true));
                                });
                                if state == "connected" {
                                    if ui.button("Disconnect").clicked() { self.send(Command::DiscordDisconnect); }
                                } else if ui.add_enabled(editing, egui::Button::new("Connect")).clicked() {
                                    let token = std::mem::take(&mut self.discord_token);
                                    self.send(Command::DiscordConnect(self.discord_settings.clone(), token));
                                }
                            });
                            ui.add_space(8.);
                            card().show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    title(ui, Icon::Mic, "Audio input");
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.label(
                                                RichText::new(if !ready { "Offline" } else if meter.muted { "Muted" } else { "Live" })
                                                    .size(12.5)
                                                    .color(if !ready { MUTED } else if meter.muted { RED } else { GREEN }),
                                            );
                                        },
                                    );
                                });
                                ui.add_space(4.);
                                let db = 20. * meter.level.max(0.000001).log10();
                                meter_row(ui, "Level", 1. + db / 60., format!("{db:.0} dBFS"), GREEN);
                                meter_row(
                                    ui,
                                    "Speech",
                                    meter.prob,
                                    format!("{:.0}%", meter.prob * 100.),
                                    BLUE,
                                );
                                ui.separator();
                                {
                                    let spk_text = match &self.model.last_speaker {
                                        Some((name, role, Some(sim))) => {
                                            format!("{name} ({role}, {:.0}%)", sim * 100.0)
                                        }
                                        Some((name, role, None)) => format!("{name} ({role})"),
                                        None => "Waiting for speech".into(),
                                    };
                                    ui.label(RichText::new(spk_text).size(12.5).color(MUTED));
                                    if ui
                                        .add_enabled(ready, egui::Button::new("Enroll host voice"))
                                        .on_hover_text("Say three or more full sentences first")
                                        .clicked()
                                    {
                                        self.send(Command::EnrollOwnerVoice);
                                    }
                                }
                            });
                            ui.add_space(8.);
                            card().show(ui, |ui| {
                                title(ui, Icon::Stage, "Stage");
                                ui.add_space(4.);
                                self.viewport.show(ui, 210.);
                            });
                        });
                });
        }

        if !self.layout.hide_mind {
            egui::Panel::right("mind")
                .frame(panel(PANEL))
                .default_size(width * 0.27)
                .size_range(254. ..=width * 0.34)
                .resizable(true)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        title(ui, Icon::Inspector, "Inspector");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add(egui::Button::new(Icon::Close.draw(MUTED)).frame_when_inactive(false))
                                .on_hover_text("Hide inspector (F4)")
                                .clicked()
                            {
                                self.layout.hide_mind = true;
                            }
                        });
                    });
                    ui.add_space(6.);
                    egui::ScrollArea::vertical()
                        .id_salt("mind_sections")
                        .show(ui, |ui| {
                            card().show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    title(ui, Icon::Gate, "Turn gate");
                                    if let Some(g) = &self.model.last_gate {
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.label(
                                                    RichText::new(format!(
                                                        "{} ({:.0} ms)",
                                                        g.source, g.latency_ms
                                                    ))
                                                    .size(12.)
                                                    .monospace()
                                                    .color(MUTED),
                                                );
                                            },
                                        );
                                    }
                                });
                                ui.add_space(4.);
                                if let Some(g) = &self.model.last_gate {
                                    let action_color = if g.action == "ReplyNow" {
                                        GREEN
                                    } else if g.action == "ChimeIn" {
                                        ACCENT
                                    } else if g.action.starts_with("Ignored") {
                                        MUTED
                                    } else {
                                        BLUE
                                    };
                                    ui.label(
                                        RichText::new(&g.action)
                                            .size(14.)
                                            .strong()
                                            .color(action_color),
                                    );
                                    ui.add_space(4.);
                                    meter_row(
                                        ui,
                                        "Direct",
                                        g.addressed as f32,
                                        format!("{:.0}%", g.addressed * 100.),
                                        BLUE,
                                    );
                                    meter_row(
                                        ui,
                                        "Comedy",
                                        g.comedic as f32,
                                        format!("{:.0}%", g.comedic * 100.),
                                        ACCENT,
                                    );
                                    meter_row(
                                        ui,
                                        "Done",
                                        g.turn_complete as f32,
                                        format!("{:.0}%", g.turn_complete * 100.),
                                        GREEN,
                                    );
                                } else {
                                    ui.label(
                                        RichText::new("Waiting for speech")
                                            .size(13.)
                                            .color(MUTED),
                                    );
                                }
                            });
                            ui.add_space(8.);
                            inspector::show(ui, &self.model);
                        });
                });
        }

        egui::Panel::bottom("composer")
            .frame(panel(PANEL).inner_margin(egui::Margin::symmetric(16, 10)))
            .show(ui, |ui| {
                if !self.error.is_empty() {
                    ui.label(RichText::new(&self.error).size(13.).color(RED));
                }
                ui.add_enabled_ui(ready, |ui| {
                    ui.horizontal(|ui| {
                        let edit = ui.add(
                            egui::TextEdit::singleline(&mut self.input)
                                .id(egui::Id::unique("composer_input"))
                                .hint_text("Message Nova (F2)")
                                .desired_width(ui.available_width() - 102.)
                                .margin(9)
                                .char_limit(2000),
                        );
                        if ready && ui.input(|i| i.key_pressed(egui::Key::F2)) {
                            edit.request_focus();
                        }
                        let send = ui.add(
                            egui::Button::new((Icon::Send.draw(BG), RichText::new("Send").strong().color(BG)))
                                .min_size(egui::vec2(68., 36.))
                                .fill(BLUE),
                        );
                        if (send.clicked()
                            || edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                            && !self.input.trim().is_empty()
                            && self.send(Command::Say(self.input.clone()))
                        {
                            self.input.clear();
                            edit.request_focus();
                        }
                    });
                });
            });

        egui::CentralPanel::default()
            .frame(panel(BG).inner_margin(16))
            .show(ui, |ui| {
                title(ui, Icon::Chat, "Conversation");
                ui.add_space(6.);
                egui::ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .show(ui, |ui| activity::show(ui, &self.model));
            });
    }
}

#[test]
fn monitor_layout_keeps_controls_visible() {
    let mut app = Monitor {
        commands: mpsc::channel(1).0,
        events: broadcast::channel(1).1,
        meter: Default::default(),
        muted: Default::default(),
        done: Default::default(),
        status: Arc::new(Mutex::new(serde_json::json!({
            "ok": true, "brain": "brain: a long model name with facts and a voice status"
        }))),
        model: Default::default(),
        input: String::new(),
        error: String::new(),
        voice_id: String::new(),
        mumble: Arc::new(Mutex::new(None)),
        mumble_settings: Default::default(),
        mumble_password: String::new(),
        discord_settings: Default::default(),
        discord_token: String::new(),
        layout: Layout::default(),
        viewport: Default::default(),
    };
    app.model.started = true;
    let mut frame = eframe::Frame::_new_kittest();
    for size in [egui::vec2(960., 680.), egui::vec2(1260., 840.)] {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
        let render = || egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        configure_style(&ctx);
        let mut draw = || {
            let mut output = ctx.run_ui(render(), |ui| eframe::App::ui(&mut app, ui, &mut frame));
            output.textures_delta.clear();
            output.shapes
        };
        draw(); // egui sizes panels on the first pass.
        let shapes = draw();
        for label in ["Setup", "Mute local mic", "Interrupt", "Conversation", "Send", "Stats", "Logs"] {
            assert!(shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Text(t)
                    if t.galley.text() == label
                    && screen.intersect(shape.clip_rect).contains_rect(t.galley.rect.translate(t.pos.to_vec2())))
            }), "Missing or clipped {label} at {size:?}");
        }
    }
}
