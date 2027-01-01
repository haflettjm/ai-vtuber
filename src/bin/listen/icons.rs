//! Small line icons drawn in logical points, independent of installed fonts.
use eframe::egui::{self, Color32, Stroke, vec2};

pub(super) fn app_icon() -> egui::IconData {
    eframe::icon_data::from_png_bytes(include_bytes!("../../ui/favicon.png"))
        .expect("embedded Nova icon is a valid PNG")
}

/// Icons drawn in code, so that no font is needed.
pub(super) enum Icon {
    Wave,
    Mic,
    MicOff,
    Stop,
    Setup,
    Stage,
    Inspector,
    Gate,
    Chat,
    Send,
    Chart,
    Down,
    Right,
    Close,
}

impl Icon {
    pub(super) fn draw(self, color: Color32) -> egui::Atom<'static> {
        egui::Atom::paint(vec2(18., 18.), move |ui, args| {
            let painter = ui.painter();
            let point = |x, y| args.rect.min + vec2(x, y);
            let stroke = Stroke::new(1.6, color);
            let line = |path: &[(f32, f32)]| {
                painter.add(egui::Shape::line(
                    path.iter().map(|&(x, y)| point(x, y)).collect(),
                    stroke,
                ));
            };
            let rect = |x, y, w, h, radius| {
                painter.rect_stroke(
                    egui::Rect::from_min_size(point(x, y), vec2(w, h)),
                    radius,
                    stroke,
                    egui::StrokeKind::Middle,
                );
            };
            match self {
                Self::Wave => {
                    for (x, h) in [(1., 2.), (5., 5.), (9., 8.), (13., 5.), (17., 2.)] {
                        line(&[(x, 9. - h), (x, 9. + h)]);
                    }
                }
                Self::Mic | Self::MicOff => {
                    rect(6.5, 1., 5., 10., 3.);
                    line(&[
                        (3., 8.),
                        (4., 11.),
                        (6., 13.),
                        (9., 14.),
                        (12., 13.),
                        (14., 11.),
                        (15., 8.),
                    ]);
                    line(&[(9., 14.), (9., 17.)]);
                    if matches!(self, Self::MicOff) {
                        line(&[(1., 1.), (17., 17.)]);
                    }
                }
                Self::Stop => rect(3., 3., 12., 12., 2.),
                Self::Setup => {
                    for (x, y) in [(6., 5.), (12., 13.)] {
                        line(&[(1., y), (x - 2., y)]);
                        line(&[(x + 2., y), (17., y)]);
                        painter.circle_stroke(point(x, y), 2., stroke);
                    }
                }
                Self::Stage => {
                    rect(1., 2., 16., 11., 2.);
                    line(&[(9., 13.), (9., 16.)]);
                    line(&[(5., 16.), (13., 16.)]);
                }
                Self::Inspector => {
                    rect(1., 2., 16., 14., 2.);
                    line(&[(11., 2.), (11., 16.)]);
                }
                Self::Gate => {
                    line(&[(4., 2.), (4., 16.)]);
                    line(&[(4., 12.), (10., 11.), (14., 4.)]);
                    line(&[(9., 6.), (14., 4.), (16., 9.)]);
                }
                Self::Chat => {
                    line(&[
                        (2., 16.),
                        (2., 3.),
                        (16., 3.),
                        (16., 13.),
                        (6., 13.),
                        (2., 16.),
                    ]);
                    line(&[(6., 8.), (12., 8.)]);
                }
                Self::Send => {
                    line(&[(2., 2.), (17., 9.), (2., 16.), (5., 9.), (2., 2.)]);
                    line(&[(5., 9.), (17., 9.)]);
                }
                Self::Chart => {
                    line(&[(2., 2.), (2., 16.), (16., 16.)]);
                    for (x, y) in [(6., 9.), (10., 3.), (14., 6.)] {
                        line(&[(x, 13.), (x, y)]);
                    }
                }
                Self::Down => line(&[(4., 7.), (9., 12.), (14., 7.)]),
                Self::Right => line(&[(7., 4.), (12., 9.), (7., 14.)]),
                Self::Close => {
                    line(&[(4., 4.), (14., 14.)]);
                    line(&[(4., 14.), (14., 4.)]);
                }
            }
        })
    }
}
