//! Standalone native desktop control UI for Nova.
//!
//! Runs purely as an HTTP + SSE (`GET /events`) client on the operator's desktop
//! without loading Whisper, Silero VAD, ONNX models, Turso DB, or local audio devices.

#[cfg(not(feature = "desktop"))]
fn main() {
    eprintln!("console requires the 'desktop' feature (default enabled).");
    std::process::exit(1);
}

#[cfg(feature = "desktop")]
#[path = "listen/bones.rs"]
pub(crate) mod bones;
#[cfg(feature = "desktop")]
#[path = "listen/icons.rs"]
pub(crate) mod icons;
#[cfg(feature = "desktop")]
#[path = "listen/model.rs"]
pub(crate) mod model;

#[cfg(feature = "desktop")]
#[path = "console/avatar_stage.rs"]
mod avatar_stage;
#[cfg(feature = "desktop")]
#[path = "console/calls_battle.rs"]
mod calls_battle;
#[cfg(feature = "desktop")]
#[path = "console/client.rs"]
pub(crate) mod client;
#[cfg(feature = "desktop")]
#[path = "console/conversation.rs"]
mod conversation;
#[cfg(feature = "desktop")]
#[path = "console/desktop_avatar.rs"]
mod desktop_avatar;
#[cfg(feature = "desktop")]
#[path = "console/perf.rs"]
mod perf;
#[cfg(feature = "desktop")]
#[path = "console/state.rs"]
mod state;
#[cfg(feature = "desktop")]
#[path = "console/thoughts_pi.rs"]
mod thoughts_pi;

#[cfg(feature = "desktop")]
use anyhow::Result;
#[cfg(feature = "desktop")]
use clap::Parser;
#[cfg(feature = "desktop")]
use eframe::egui::{self, Color32, CornerRadius, RichText, Stroke};
#[cfg(feature = "desktop")]
use serde_json::json;
#[cfg(feature = "desktop")]
use std::time::Duration;
#[cfg(feature = "desktop")]
use tokio::sync::mpsc;
#[cfg(feature = "desktop")]
use vtuber::mute::MuteRoute;

#[cfg(feature = "desktop")]
use client::{ClientUpdate, WorkerCmd};
#[cfg(feature = "desktop")]
use desktop_avatar::ToggleOutcome;
#[cfg(feature = "desktop")]
use icons::Icon;
#[cfg(feature = "desktop")]
use state::{ConsoleState, NavView};

#[cfg(feature = "desktop")]
// Shared dark broadcast palette matching `src/bin/listen/native.rs`.
pub(crate) const BG: Color32 = Color32::from_rgb(17, 19, 23);
#[cfg(feature = "desktop")]
pub(crate) const PANEL: Color32 = Color32::from_rgb(23, 26, 32);
#[cfg(feature = "desktop")]
pub(crate) const CARD: Color32 = Color32::from_rgb(30, 34, 42);
#[cfg(feature = "desktop")]
pub(crate) const RULE: Color32 = Color32::from_rgb(49, 56, 70);
#[cfg(feature = "desktop")]
pub(crate) const WHITE: Color32 = Color32::from_rgb(236, 239, 244);
#[cfg(feature = "desktop")]
pub(crate) const MUTED: Color32 = Color32::from_rgb(167, 178, 196);
#[cfg(feature = "desktop")]
pub(crate) const BLUE: Color32 = Color32::from_rgb(100, 202, 255);
#[cfg(feature = "desktop")]
pub(crate) const GREEN: Color32 = Color32::from_rgb(52, 211, 153);
#[cfg(feature = "desktop")]
pub(crate) const ACCENT: Color32 = Color32::from_rgb(245, 158, 11);
#[cfg(feature = "desktop")]
pub(crate) const RED: Color32 = Color32::from_rgb(248, 113, 113);

#[cfg(feature = "desktop")]
#[derive(Parser)]
#[command(about = "Standalone native desktop control UI for Nova")]
struct Args {
    /// Backend Nova URL (e.g. http://127.0.0.1:8765)
    #[arg(long)]
    url: Option<String>,
    /// Optional bearer token for authenticated reverse proxies (also reads NOVA_API_TOKEN)
    #[arg(long)]
    token: Option<String>,
}

#[cfg(feature = "desktop")]
fn main() -> Result<()> {
    let args = Args::parse();
    let initial_url = args.url.clone();
    let initial_token = args
        .token
        .clone()
        .or_else(|| std::env::var("NOVA_API_TOKEN").ok());
    let display_url = args
        .url
        .clone()
        .or_else(|| std::env::var("NOVA_URL").ok())
        .or_else(|| client::ConsoleConfig::load().map(|c| c.backend_url))
        .unwrap_or_else(|| "http://127.0.0.1:8765".to_string());

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1360.0, 860.0])
            .with_min_inner_size([1024.0, 700.0])
            .with_app_id("nova-desktop-console"),
        ..Default::default()
    };

    eframe::run_native(
        "Nova Desktop Console",
        options,
        Box::new(move |cc| {
            configure_style(&cc.egui_ctx);
            let (cmd_tx, upd_rx) =
                client::spawn_worker(initial_url, initial_token.clone(), Some(cc.egui_ctx.clone()));
            Ok(Box::new(ConsoleApp {
                cmd_tx,
                upd_rx,
                state: ConsoleState::new(display_url, initial_token),
            }))
        }),
    )
    .map_err(|e| anyhow::anyhow!("opening desktop console: {e}"))
}

#[cfg(feature = "desktop")]
pub(crate) fn configure_style(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.global_style_mut(|style| {
        let r6 = CornerRadius::same(6);
        style.animation_time = 0.0;
        style.visuals.panel_fill = BG;
        style.visuals.window_fill = PANEL;
        style.visuals.menu_corner_radius = r6;
        style.visuals.widgets.noninteractive.bg_fill = CARD;
        style.visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, RULE);
        style.visuals.widgets.noninteractive.corner_radius = r6;
        style.visuals.widgets.inactive.weak_bg_fill = CARD;
        style.visuals.widgets.inactive.bg_fill = CARD;
        style.visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, RULE);
        style.visuals.widgets.inactive.corner_radius = r6;
        style.visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(40, 46, 57);
        style.visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, BLUE);
        style.visuals.widgets.hovered.corner_radius = r6;
        style.visuals.widgets.active.weak_bg_fill = Color32::from_rgb(46, 53, 66);
        style.visuals.widgets.active.corner_radius = r6;
        style.visuals.extreme_bg_color = Color32::from_rgb(13, 15, 19);
        style.visuals.override_text_color = Some(WHITE);
        style.visuals.selection.bg_fill = Color32::from_rgb(38, 63, 84);
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(9.0, 5.0);
        style
            .text_styles
            .insert(egui::TextStyle::Body, egui::FontId::proportional(13.5));
        style
            .text_styles
            .insert(egui::TextStyle::Button, egui::FontId::proportional(13.0));
        style
            .text_styles
            .insert(egui::TextStyle::Small, egui::FontId::proportional(12.0));
        style
            .text_styles
            .insert(egui::TextStyle::Monospace, egui::FontId::monospace(12.0));
    });
}

#[cfg(feature = "desktop")]
pub(crate) fn panel(color: Color32) -> egui::Frame {
    egui::Frame::NONE.fill(color).inner_margin(12)
}

#[cfg(feature = "desktop")]
pub(crate) fn card() -> egui::Frame {
    egui::Frame::NONE
        .fill(CARD)
        .stroke(Stroke::new(1.0, RULE))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(12)
}

#[cfg(feature = "desktop")]
pub(crate) fn title(ui: &mut egui::Ui, icon: Icon, text: &str) {
    ui.add(egui::WidgetAtom::new((
        icon.draw(BLUE),
        RichText::new(text).size(15.0).strong().color(WHITE),
    )));
}

#[cfg(feature = "desktop")]
pub(crate) fn tab(ui: &mut egui::Ui, label: &str, selected: bool) -> egui::Response {
    let r = ui.add(
        egui::Button::new(RichText::new(label).color(if selected { WHITE } else { MUTED }))
            .frame_when_inactive(false),
    );
    if selected {
        let rect = r.rect.shrink2(egui::vec2(6.0, 0.0));
        ui.painter().line_segment(
            [rect.left_bottom(), rect.right_bottom()],
            Stroke::new(2.0, BLUE),
        );
    }
    r
}

#[cfg(feature = "desktop")]
pub(crate) fn meter_row(
    ui: &mut egui::Ui,
    name: &str,
    value: f32,
    label: String,
    color: Color32,
) {
    ui.horizontal(|ui| {
        ui.add_sized([50.0, 18.0], egui::Label::new(RichText::new(name).size(12.0).color(MUTED)));
        let (r, _) = ui.allocate_exact_size(
            egui::vec2((ui.available_width() - 78.0).max(24.0), 6.0),
            egui::Sense::hover(),
        );
        ui.painter().rect_filled(r, 3.0, RULE);
        if value > 0.0 {
            ui.painter().rect_filled(
                egui::Rect::from_min_size(r.min, egui::vec2(r.width() * value.min(1.0), r.height())),
                3.0,
                color,
            );
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(label).size(11.5).monospace().color(WHITE));
        });
    });
}

#[cfg(feature = "desktop")]
struct ConsoleApp {
    cmd_tx: mpsc::Sender<WorkerCmd>,
    upd_rx: mpsc::Receiver<ClientUpdate>,
    state: ConsoleState,
}

#[cfg(feature = "desktop")]
impl ConsoleApp {
    fn send(&mut self, cmd: WorkerCmd) {
        if let Err(e) = self.cmd_tx.try_send(cmd) {
            self.state.notice_ok = false;
            self.state.notice = format!("Queue error: {e}");
        }
    }

    fn toggle_desktop_avatar(&mut self) {
        let url = self.state.backend_url.clone();
        match self.state.local_desktop.toggle(&url) {
            ToggleOutcome::LocalToggled { running, note } => {
                self.state.notice_ok = true;
                self.state.notice = note;
                let _ = running;
            }
            ToggleOutcome::UseRemote => {
                self.send(WorkerCmd::DesktopAvatarRemote(None));
            }
        }
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        let activity = self.state.activity_label();
        let state_color = match activity {
            "Listening" => BLUE,
            "Thinking" => ACCENT,
            "Speaking" => GREEN,
            "Reconnecting" => RED,
            _ => GREEN,
        };
        let (in_route, out_route) = self.state.active_mute_routes();
        let mutes = self.state.mutes.clone().unwrap_or_default();
        let hearing_muted = match in_route {
            MuteRoute::MumbleInput => mutes.mumble_input,
            MuteRoute::DiscordInput => mutes.discord_input,
            _ => mutes.local_input,
        };
        let voice_muted = match out_route {
            MuteRoute::MumbleOutput => mutes.mumble_output,
            MuteRoute::DiscordOutput => mutes.discord_output,
            _ => mutes.local_output,
        };
        let video_on = self
            .state
            .mumble_status
            .as_ref()
            .ok()
            .and_then(|v| v["video"]["running"].as_bool())
            .unwrap_or(false);
        let desktop_on = self.state.local_desktop.is_local_running()
            || self.state.desktop_remote["running"].as_bool().unwrap_or(false);
        let mutes_avail = self.state.mutes.is_some();

        // Row 1: brand + state pill + quick switches
        ui.horizontal(|ui| {
            ui.add(egui::WidgetAtom::new((
                Icon::Wave.draw(BLUE),
                RichText::new("Nova").size(19.0).strong().color(WHITE),
            )));
            egui::Frame::NONE
                .fill(CARD)
                .stroke(Stroke::new(1.0, RULE))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(egui::Margin::symmetric(8, 3))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let (dot, _) =
                            ui.allocate_exact_size(egui::vec2(7.0, 7.0), egui::Sense::hover());
                        ui.painter().circle_filled(dot.center(), 3.5, state_color);
                        ui.label(RichText::new(activity).size(12.0).color(state_color));
                    });
                });
            if let Some(ms) = self.state.latency_ms {
                ui.label(
                    RichText::new(format!("{ms:.0} ms"))
                        .size(11.5)
                        .monospace()
                        .color(MUTED),
                );
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                if ui
                    .add_enabled(
                        self.state.connected,
                        egui::Button::new((Icon::Stop.draw(RED), RichText::new("Stop").color(RED)))
                            .fill(Color32::from_rgb(56, 28, 32))
                            .stroke(Stroke::new(1.0, Color32::from_rgb(94, 42, 48))),
                    )
                    .on_hover_text("Interrupt active turn (POST /interrupt)")
                    .clicked()
                {
                    self.send(WorkerCmd::Interrupt);
                }
                if ui
                    .button("Studio")
                    .on_hover_text("Open Web Studio in browser")
                    .clicked()
                {
                    vtuber::ui::open_window(&format!("{}/studio/", self.state.backend_url));
                }
                if ui
                    .add(egui::Button::new("Desktop").selected(desktop_on))
                    .on_hover_text("Toggle desktop avatar (local project-nova if present, else backend)")
                    .clicked()
                {
                    self.toggle_desktop_avatar();
                }
                if ui
                    .add_enabled(
                        self.state.connected,
                        egui::Button::new("Video").selected(video_on),
                    )
                    .on_hover_text("Toggle Mumble camera video")
                    .clicked()
                {
                    self.send(WorkerCmd::SetVideo(!video_on));
                }
                if ui
                    .add_enabled(
                        self.state.connected && mutes_avail,
                        toggle_btn("Deafen", mutes.deafened),
                    )
                    .clicked()
                {
                    self.send(WorkerCmd::SetMute {
                        route: MuteRoute::Deafened,
                        muted: !mutes.deafened,
                    });
                }
                if ui
                    .add_enabled(
                        self.state.connected && mutes_avail,
                        toggle_btn("Voice", voice_muted),
                    )
                    .clicked()
                {
                    self.send(WorkerCmd::SetMute {
                        route: out_route,
                        muted: !voice_muted,
                    });
                }
                if ui
                    .add_enabled(
                        self.state.connected && mutes_avail,
                        toggle_btn("Hearing", hearing_muted),
                    )
                    .clicked()
                {
                    self.send(WorkerCmd::SetMute {
                        route: in_route,
                        muted: !hearing_muted,
                    });
                }
            });
        });

        // Row 2: editable backend URL + Connect button
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Backend").size(12.0).color(MUTED));
            let url_w = (ui.available_width() - 165.0).max(180.0);
            let edit = ui.add(
                egui::TextEdit::singleline(&mut self.state.url_draft)
                    .hint_text("http://127.0.0.1:8765")
                    .desired_width(url_w),
            );
            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if ui.button("Connect").clicked() || enter {
                let url = self.state.url_draft.clone();
                let token = self.state.token.clone();
                self.send(WorkerCmd::Reconnect { url, token });
            }
            if self.state.token.is_some() {
                ui.label(RichText::new("Bearer").size(11.5).monospace().color(GREEN));
            }
            if ui.small_button("Sync").clicked() {
                self.send(WorkerCmd::RefreshAll);
            }
        });

        if !self.state.conn_error.is_empty() && !self.state.connected {
            ui.label(RichText::new(&self.state.conn_error).size(11.5).color(RED));
        } else if !self.state.notice.is_empty() {
            ui.label(
                RichText::new(&self.state.notice)
                    .size(11.5)
                    .color(if self.state.notice_ok { GREEN } else { ACCENT }),
            );
        }
    }

    fn nav_rail(&mut self, ui: &mut egui::Ui) {
        ui.vertical(|ui| {
            for view in NavView::ALL {
                let selected = self.state.view == view;
                let fill = if selected {
                    Color32::from_rgb(38, 63, 84)
                } else {
                    Color32::TRANSPARENT
                };
                let stroke = if selected {
                    Stroke::new(1.0, BLUE)
                } else {
                    Stroke::NONE
                };
                let r = ui.add_sized(
                    [ui.available_width(), 34.0],
                    egui::Button::new(
                        RichText::new(view.label())
                            .size(13.0)
                            .color(if selected { WHITE } else { MUTED }),
                    )
                    .fill(fill)
                    .stroke(stroke),
                );
                if r.clicked() {
                    self.state.view = view;
                }
                ui.add_space(2.0);
            }

            ui.add_space(12.0);
            ui.separator();
            ui.add_space(6.0);
            let host = self
                .state
                .backend_url
                .trim_start_matches("http://")
                .trim_start_matches("https://");
            ui.label(RichText::new("Target").size(11.5).color(MUTED));
            ui.add(egui::Label::new(RichText::new(host).size(11.5).monospace().color(BLUE)).truncate());
            let brain = self.state.status["brain"].as_str().unwrap_or("--");
            let brain = brain.strip_prefix("brain: ").unwrap_or(brain);
            ui.add_space(4.0);
            ui.label(RichText::new("Brain").size(11.5).color(MUTED));
            ui.add(egui::Label::new(RichText::new(brain).size(11.5).color(WHITE)).truncate());

            ui.add_space(8.0);
            let db = 20.0 * self.state.meter.level.max(0.000_001).log10();
            let norm = (1.0 + db / 60.0).clamp(0.0, 1.0);
            meter_row(
                ui,
                "Mic",
                norm,
                format!("{db:.0}dB"),
                if self.state.meter.muted { RED } else { GREEN },
            );
            meter_row(
                ui,
                "VAD",
                self.state.meter.prob.clamp(0.0, 1.0),
                format!("{:.0}%", self.state.meter.prob * 100.0),
                BLUE,
            );
        });
    }
}

#[cfg(feature = "desktop")]
fn toggle_btn(label: &str, muted: bool) -> egui::Button<'static> {
    if muted {
        egui::Button::new(RichText::new(label).color(RED))
            .fill(Color32::from_rgb(56, 28, 32))
            .stroke(Stroke::new(1.0, Color32::from_rgb(94, 42, 48)))
    } else {
        egui::Button::new(RichText::new(label).color(WHITE))
    }
}

#[cfg(feature = "desktop")]
impl eframe::App for ConsoleApp {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        ctx.request_repaint_after(Duration::from_millis(120));
        for _ in 0..256 {
            match self.upd_rx.try_recv() {
                Ok(msg) => self.state.apply(msg),
                Err(_) => break,
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        egui::Panel::top("console_top")
            .frame(panel(PANEL).inner_margin(egui::Margin::symmetric(14, 8)))
            .show(ui, |ui| self.top_bar(ui));

        egui::Panel::left("console_nav")
            .frame(panel(PANEL).inner_margin(egui::Margin::symmetric(10, 12)))
            .exact_size(176.0)
            .show(ui, |ui| self.nav_rail(ui));

        let mut queued = Vec::new();
        let mut push = |cmd: WorkerCmd| queued.push(cmd);

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(BG))
            .show(ui, |ui| match self.state.view {
                NavView::Conversation => conversation::show(ui, &mut self.state, &mut push),
                NavView::CallsBattle => calls_battle::show(ui, &mut self.state, &mut push),
                NavView::AvatarStage => avatar_stage::show(ui, &mut self.state, &mut push),
                NavView::Performance => perf::show(ui, &mut self.state, &mut push),
                NavView::ThoughtsPi => thoughts_pi::show(ui, &mut self.state, &mut push),
            });

        for cmd in queued {
            self.send(cmd);
        }
    }
}

#[cfg(all(test, feature = "desktop"))]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};
    use vtuber::events::Bus;

    #[test]
    fn console_layout_renders_all_views_without_clipping() {
        let (cmd_tx, _cmd_rx) = mpsc::channel(16);
        let (_upd_tx, upd_rx) = mpsc::channel(16);
        let mut app = ConsoleApp {
            cmd_tx,
            upd_rx,
            state: ConsoleState::new("http://127.0.0.1:8765".into(), None),
        };
        app.state.connected = true;
        app.state.latency_ms = Some(4.0);
        app.state.status = json!({ "ok": true, "brain": "brain: test-model" });
        app.state.mutes = Some(Default::default());
        app.state.battle = json!({
            "phase": "active",
            "opponent": "RivalVT",
            "our_score": 1200,
            "opponent_score": 900,
            "remaining_s": 145,
            "win_streak": 2,
            "top_mvps": [{ "name": "Kai", "points": 1000 }],
            "powerups": [{ "kind": "boosting_glove", "ours": true, "multiplier": 2, "remaining_s": 18 }]
        });
        app.state.telemetry = json!({
            "uptime_s": 42,
            "bus_events_per_s": 3.2,
            "counters": { "bus_lagged_total": 0, "bus_missed_events_total": 0 },
            "machine": { "cpu_pct": 18.0, "nova_cpu_pct": 12.0, "ram_used": 4_000_000_000.0, "ram_total": 16_000_000_000.0 },
            "histograms": {},
            "recent_traces": []
        });
        let mut frame = eframe::Frame::_new_kittest();
        let required = [
            "Nova",
            "Hearing",
            "Voice",
            "Deafen",
            "Video",
            "Desktop",
            "Studio",
            "Stop",
            "Connect",
            "Conversation",
            "Calls & Battles",
            "Avatar & Stage",
            "Performance",
            "Thoughts & Pi",
        ];
        for view in NavView::ALL {
            app.state.view = view;
            for size in [egui::vec2(1024.0, 700.0), egui::vec2(1360.0, 860.0)] {
                let ctx = egui::Context::default();
                let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
                let render = || egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                };
                configure_style(&ctx);
                let mut draw = || {
                    let mut output =
                        ctx.run_ui(render(), |ui| eframe::App::ui(&mut app, ui, &mut frame));
                    output.textures_delta.clear();
                    output.shapes
                };
                draw();
                let shapes = draw();
                for label in required {
                    assert!(
                        shapes.iter().any(|shape| {
                            matches!(&shape.shape, egui::Shape::Text(t)
                                if t.galley.text() == label
                                && screen.intersect(shape.clip_rect)
                                    .contains_rect(t.galley.rect.translate(t.pos.to_vec2())))
                        }),
                        "Missing or clipped '{label}' in {view:?} at {size:?}"
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn client_talks_to_remote_nova_api_with_csrf_header() {
        let bus = Bus::new();
        let meter = Arc::new(Mutex::new(vtuber::session::Meter::default()));
        let muted = Arc::new(AtomicBool::new(false));
        let status = Arc::new(Mutex::new(json!({ "ok": true, "brain": "brain: test" })));
        let url = vtuber::ui::serve(bus, meter, muted, status, 0).await.unwrap();
        let client = client::BackendClient::new(url, None).unwrap();

        let st = client.get_json("/status").await.unwrap();
        assert_eq!(st["ok"], true);
        let tel = client.get_json("/telemetry").await.unwrap();
        assert!(tel.get("histograms").is_some());
        let battle = client.get_json("/stream/battle").await.unwrap();
        assert_eq!(battle["phase"], "idle");
        let mutes_err = client.get_json("/mutes").await.unwrap_err().to_string();
        assert!(mutes_err.contains("Mute controls unavailable"), "{mutes_err}");

        let mut sse = client.open_sse().await.unwrap();
        client.post_json("/say", &json!({ "text": "hello remote console" })).await.unwrap();

        let mut parser = client::SseParser::default();
        let got_typed = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let chunk = sse.chunk().await.unwrap().expect("sse open");
                for (ev_name, data) in parser.push(&chunk) {
                    if ev_name == "message"
                        && let Ok(v) = serde_json::from_str::<serde_json::Value>(&data)
                        && v["type"] == vtuber::events::TYPED_TEXT
                    {
                        return v;
                    }
                }
            }
        })
        .await
        .expect("received typed_text over SSE");
        assert_eq!(got_typed["data"]["text"], "hello remote console");

        let int_err = client.post_json("/interrupt", &json!({})).await.unwrap_err().to_string();
        assert!(int_err.contains("brain offline"), "{int_err}");
        assert!(!int_err.contains("x-vtuber"), "{int_err}");

        let dir = tempfile::tempdir().unwrap();
        let store = vtuber::mute::MuteStore::open(dir.path().join("mutes.json")).unwrap();
        let local = Arc::new(AtomicBool::new(false));
        let (restart, _) = vtuber::mumble_control::RestartCoordinator::new();
        let ctrl = vtuber::mumble_control::MumbleController::new(None, restart, true, None, false);
        ctrl.attach_mutes(store, local);
        let murl = vtuber::ui::serve_with_avatar_and_mumble(
            Bus::new(),
            Default::default(),
            Default::default(),
            Default::default(),
            0,
            None,
            45.0,
            30,
            Default::default(),
            Some(ctrl),
            None,
        )
        .await
        .unwrap();
        let mc = client::BackendClient::new(murl, None).unwrap();
        let m0 = mc.get_json("/mutes").await.unwrap();
        assert_eq!(m0["deafened"], false);
        let m1 = mc
            .post_json("/mutes", &json!({ "route": "deafened", "muted": true }))
            .await
            .unwrap();
        assert_eq!(m1["deafened"], true);
    }
}
