//! Conversation timeline for the native broadcast console.
use super::{ACCENT, BLUE, CARD, GREEN, MUTED, RED, RULE, WHITE, model::Model, time};
use eframe::egui::{self, Align, Color32, CornerRadius, FontId, Layout, RichText, Stroke, text::LayoutJob};
use serde_json::Value;
use vtuber::events::{self, Event};

const USER_SURFACE: Color32 = Color32::from_rgb(21, 25, 33);

/// Draws the talk of the session: what was heard, what she said and what went wrong.
pub(super) fn show(ui: &mut egui::Ui, m: &Model) {
    let mut empty = true;
    for e in &m.session {
        let (name, tag, accent, bg): (&str, String, Color32, Color32) = match e.kind.as_str() {
            events::TYPED_TEXT => ("Host", "typed".to_string(), BLUE, USER_SURFACE),
            events::FINAL_TEXT => {
                let spk_name = e.data["speaker"]["name"].as_str().unwrap_or("You");
                let spk_role = e.data["speaker"]["role"].as_str().unwrap_or("owner");
                let sim = e.data["speaker"]["similarity"].as_f64();
                let badge = match sim {
                    Some(s) => format!("mic {:.0}%", s * 100.0),
                    None => "mic".to_string(),
                };
                let color = if spk_role == "guest" { ACCENT } else { BLUE };
                (spk_name, badge, color, USER_SURFACE)
            }
            events::CHAT_MESSAGE => {
                let author = e.data["author"].as_str().unwrap_or("viewer");
                let plat = e.data["platform"].as_str().unwrap_or("chat");
                (author, plat.to_string(), ACCENT, USER_SURFACE)
            }
            events::REPLY if e.data["proactive"] == true => ("Nova", "proactive".to_string(), ACCENT, CARD),
            events::REPLY => ("Nova", String::new(), GREEN, CARD),
            events::LLM_ERROR | events::ERROR => ("System", "error".to_string(), RED, USER_SURFACE),
            events::TURN_CANCEL => ("System", "interrupted".to_string(), MUTED, USER_SURFACE),
            _ => continue,
        };
        empty = false;
        ui.push_id((e.t.to_bits(), e.wall.to_bits(), &e.kind), |ui| {
            egui::Frame::NONE
                .fill(bg)
                .stroke(Stroke::new(1.0, RULE))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(egui::Margin::symmetric(14, 10))
                .show(ui, |ui| {
                    let lines = e.data["lines"].as_array().filter(|l| !l.is_empty());
                    let inline_emotion = tag.is_empty() && lines.is_some_and(|l| l.len() == 1);
                    let badge = if inline_emotion {
                        e.data["lines"][0]["emotion"].as_str().unwrap_or("")
                    } else {
                        tag.as_str()
                    };
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(name).size(14.5).strong().color(accent));
                        if !badge.is_empty() {
                            egui::Frame::NONE
                                .fill(Color32::from_rgb(38, 43, 54))
                                .corner_radius(CornerRadius::same(4))
                                .inner_margin(egui::Margin::symmetric(6, 2))
                                .show(ui, |ui| {
                                    ui.label(RichText::new(badge).size(12.).color(MUTED));
                                });
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(RichText::new(time(e.t)).size(12.5).monospace().color(MUTED));
                            if e.kind == events::REPLY {
                                if let Some(total) = e.data["timings"]["total_s"].as_f64() {
                                    ui.label(
                                        RichText::new(format!("{total:.2}s"))
                                            .size(12.5)
                                            .monospace()
                                            .color(if total > 3.0 { ACCENT } else { MUTED }),
                                    );
                                }
                            } else if e.kind == events::FINAL_TEXT {
                                if let Some(asr) = e.data["asr_s"].as_f64() {
                                    ui.label(
                                        RichText::new(format!("{asr:.2}s asr"))
                                            .size(12.5)
                                            .monospace()
                                            .color(MUTED),
                                    );
                                }
                            }
                        });
                    });
                    ui.add_space(4.);
                    if let Some(lines) = lines {
                        for line in lines {
                            if let Some(emotion) = line["emotion"]
                                .as_str()
                                .filter(|s| !inline_emotion && !s.is_empty())
                            {
                                ui.label(RichText::new(emotion).size(12.5).color(MUTED));
                            }
                            message(ui, line["text"].as_str().unwrap_or(""));
                        }
                    } else if !e.text().is_empty() {
                        message(ui, e.text());
                    } else if let Some(text) =
                        e.data["error"].as_str().or(e.data["message"].as_str())
                    {
                        message(ui, text);
                    }
                    if matches!(e.kind.as_str(), events::REPLY | events::FINAL_TEXT) {
                        details(ui, e);
                    }
                });
            ui.add_space(8.);
        });
    }
    if !m.partial.is_empty() {
        egui::Frame::NONE
            .fill(USER_SURFACE)
            .stroke(Stroke::new(1.0, BLUE))
            .corner_radius(CornerRadius::same(6))
            .inner_margin(egui::Margin::symmetric(14, 10))
            .show(ui, |ui| {
                ui.label(RichText::new("Listening").size(12.5).strong().color(BLUE));
                ui.label(RichText::new(&m.partial).size(15.5).color(WHITE));
            });
    } else if empty {
        ui.add_space(((ui.available_height() - 108.) * 0.5).max(0.));
        ui.vertical_centered(|ui| {
            egui::Frame::NONE
                .fill(Color32::from_rgb(25, 44, 60))
                .corner_radius(12)
                .inner_margin(12)
                .show(ui, |ui| {
                    ui.add(egui::WidgetAtom::new(super::Icon::Wave.draw(BLUE)));
                });
            ui.label(RichText::new("Start a conversation").size(18.).strong());
            ui.colored_label(MUTED, "Speak into your mic or send Nova a message.");
        });
    }
}

fn message(ui: &mut egui::Ui, text: &str) {
    let mut job = LayoutJob::default();
    let normal = egui::TextFormat {
        font_id: FontId::proportional(15.5),
        color: WHITE,
        ..Default::default()
    };
    let tag_fmt = egui::TextFormat {
        font_id: FontId::proportional(14.5),
        color: ACCENT,
        ..Default::default()
    };
    let mut remaining = text;
    while !remaining.is_empty() {
        let next_sq = remaining.find('[');
        let next_ang = remaining.find('<');
        let next = match (next_sq, next_ang) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let Some(idx) = next else {
            job.append(remaining, 0., normal.clone());
            break;
        };
        if idx > 0 {
            job.append(&remaining[..idx], 0., normal.clone());
        }
        let open = remaining.as_bytes()[idx] as char;
        let close = if open == '[' { ']' } else { '>' };
        let after_open = &remaining[idx + 1..];
        let Some(end) = after_open.find(close) else {
            job.append(&remaining[idx..], 0., normal.clone());
            break;
        };
        let inner = &after_open[..end];
        let is_tag = !inner.is_empty()
            && inner.len() <= 24
            && inner.chars().all(|c| c.is_ascii_alphanumeric() || c == ' ' || c == '_' || c == '-');
        if is_tag {
            job.append(&format!("[{inner}]"), 0., tag_fmt.clone());
        } else {
            job.append(&remaining[idx..idx + 1 + end + 1], 0., normal.clone());
        }
        remaining = &after_open[end + 1..];
    }
    ui.add(egui::Label::new(job).wrap());
}

fn details(ui: &mut egui::Ui, e: &Event) {
    egui::CollapsingHeader::new(RichText::new("Inspect").size(12.5).color(MUTED))
        .id_salt("details")
        .show(ui, |ui| {
            for (key, title) in [
                ("goal", "Goal"),
                ("mood", "Mood"),
                ("memories", "Memories"),
                ("past_turns", "Past turns"),
                ("skills", "Skills"),
                ("validation", "Validation"),
                ("timings", "Timings"),
            ] {
                if let Some(value) = e.data.get(key).filter(|v| !v.is_null()) {
                    section(ui, title, value);
                }
            }
            if e.kind == events::FINAL_TEXT {
                for (key, title, unit) in [
                    ("audio_s", "Audio", "s"),
                    ("wait_s", "Queue", "s"),
                    ("asr_s", "Transcription", "s"),
                    ("rtf", "Real-time factor", "x"),
                ] {
                    if let Some(value) = e.data.get(key).and_then(Value::as_f64) {
                        ui.label(RichText::new(format!("{title}: {value:.2} {unit}")).size(13.).color(MUTED));
                    }
                }
            }
            egui::CollapsingHeader::new(RichText::new("Raw event").size(12.5).color(MUTED))
                .id_salt("raw")
                .show(ui, |ui| {
                    ui.monospace(format!("{:#}", e.data));
                });
        });
}

fn section(ui: &mut egui::Ui, title: &str, value: &Value) {
    if value.as_array().is_some_and(Vec::is_empty) || value.as_str() == Some("") {
        return;
    }
    ui.add_space(4.);
    ui.label(RichText::new(title).size(12.5).strong().color(MUTED));
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                if key == "updated"
                    || value.is_null()
                    || value.as_array().is_some_and(Vec::is_empty)
                {
                    continue;
                }
                ui.label(
                    RichText::new(format!("{}: {}", key.replace('_', " "), readable(value)))
                        .size(13.),
                );
            }
        }
        Value::Array(items) => {
            for item in items {
                ui.label(RichText::new(format!("- {}", readable(item))).size(13.));
            }
        }
        _ => {
            ui.label(RichText::new(readable(value)).size(13.));
        }
    }
}

fn readable(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Number(n) if n.is_f64() => format!("{:.3}", n.as_f64().unwrap())
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned(),
        Value::Bool(true) => "Yes".into(),
        Value::Bool(false) => "No".into(),
        Value::Array(items) => items.iter().map(readable).collect::<Vec<_>>().join(", "),
        Value::Object(fields) => fields
            .iter()
            .map(|(k, v)| format!("{}: {}", k.replace('_', " "), readable(v)))
            .collect::<Vec<_>>()
            .join(" | "),
        _ => value.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn formats_details_without_float_noise() {
        assert_eq!(readable(&Value::from(0.30000001192092896)), "0.3");
        assert_eq!(readable(&Value::from(0.007)), "0.007");
        assert_eq!(readable(&Value::from(10.0)), "10");
        assert_eq!(readable(&Value::from(false)), "No");
    }
}
