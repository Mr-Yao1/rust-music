//! Bottom bar volume control. The percentage has a fixed slot, so the
//! slider does not move when the display changes from 9% to 10% or 100%.
use super::{t, Lang, Pal};
use eframe::egui::{self, pos2, vec2, Align2, Color32, FontId, Rect, Sense, Shape, Stroke, Ui};

fn buttons_width(lang: Lang) -> f32 {
    if lang == Lang::Zh {
        86.
    } else {
        112.
    }
}
pub(super) fn width(dock: f32, lang: Lang) -> f32 {
    buttons_width(lang) + 76. + (dock * 0.12).clamp(98., 156.)
}

fn speaker(ui: &Ui, box_rect: Rect, color: Color32, value: f32) {
    let p = ui.painter();
    let c = box_rect.center();
    let at = |x, y| c + vec2(x, y);
    p.add(Shape::convex_polygon(
        vec![
            at(-9., -3.),
            at(-6., -3.),
            at(-1., -7.),
            at(-1., 7.),
            at(-6., 3.),
            at(-9., 3.),
        ],
        color,
        Stroke::NONE,
    ));
    let stroke = Stroke::new(1.7_f32, color);
    if value <= 0. {
        p.line_segment([at(3., -3.), at(9., 3.)], stroke);
        p.line_segment([at(9., -3.), at(3., 3.)], stroke);
    } else {
        for r in [5., 9.] {
            if value < 0.5 && r > 5. {
                break;
            }
            let points = (0..=12)
                .map(|i| {
                    let a = (i as f32 / 6. - 1.) * 0.82;
                    at(-1. + r * a.cos(), r * a.sin())
                })
                .collect();
            p.add(Shape::line(points, stroke));
        }
    }
}

fn volume_at(x: f32, rail: Rect) -> f32 {
    (100. * ((x - rail.left()) / rail.width()).clamp(0., 1.)).round() / 100.
}

// The caller updates the audio engine live and saves settings once on release.
pub(super) fn control(ui: &mut Ui, pal: Pal, lang: Lang, value: &mut f32) -> bool {
    let before = *value;
    let width = (ui.available_width() - buttons_width(lang)).max(126.);
    let (rect, _) = ui.allocate_exact_size(vec2(width, 32.), Sense::hover());
    let icon = Rect::from_center_size(rect.left_center() + vec2(13., 0.), vec2(26., 30.));
    let hit = Rect::from_min_max(rect.min + vec2(27., 0.), rect.max - vec2(39., 0.));
    let rail = Rect::from_center_size(hit.center(), vec2(hit.width() - 14., 7.));
    let saved = ui.id().with("before-mute");
    let mute = ui
        .interact(icon, ui.id().with("volume-mute"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(if before <= 0. {
            t(lang, "取消静音", "Unmute")
        } else {
            t(lang, "静音", "Mute")
        });
    if mute.clicked() {
        *value = if before > 0. {
            0.
        } else {
            ui.data(|d| d.get_temp::<f32>(saved)).unwrap_or(0.75)
        };
    }
    let mut slider = ui
        .interact(hit, ui.id().with("volume-level"), Sense::click_and_drag())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if slider.clicked() || slider.dragged() || slider.drag_stopped() {
        if let Some(pos) = slider.interact_pointer_pos() {
            *value = volume_at(pos.x, rail);
        }
    }
    if slider.has_focus() {
        let steps = ui.input_mut(|i| {
            use egui::{Key, Modifiers};
            i.consume_key(Modifiers::NONE, Key::ArrowRight) as i32
                - i.consume_key(Modifiers::NONE, Key::ArrowLeft) as i32
        });
        if steps != 0 {
            *value = ((*value * 100.).round() + steps as f32).clamp(0., 100.) / 100.;
        }
    }
    if *value != before {
        if *value == 0. && before > 0. {
            ui.data_mut(|d| d.insert_temp(saved, before));
        }
        slider.mark_changed();
    }
    slider.widget_info(|| {
        egui::WidgetInfo::slider(
            true,
            (*value * 100.).round() as f64,
            t(lang, "音量", "Volume"),
        )
    });
    let dark = pal.canvas.r() < 100;
    let track = if dark {
        Color32::from_rgb(103, 109, 127)
    } else {
        Color32::from_rgb(181, 186, 201)
    };
    let accent = if dark {
        pal.accent.lerp_to_gamma(Color32::WHITE, 0.17)
    } else {
        pal.accent
            .lerp_to_gamma(Color32::from_rgb(25, 39, 83), 0.15)
    };
    let hot = slider.dragged() || slider.hovered() || slider.has_focus();
    let x = egui::lerp(rail.x_range(), *value);
    let painter = ui.painter();
    speaker(
        ui,
        icon,
        if mute.hovered() || mute.has_focus() {
            accent
        } else {
            pal.text
        },
        *value,
    );
    painter.rect_filled(rail, 4., track);
    if *value > 0. {
        painter.rect_filled(
            Rect::from_min_max(rail.min, pos2(x, rail.bottom())),
            4.,
            accent,
        );
    }
    let center = pos2(x, rail.center().y);
    if hot {
        painter.circle_filled(center, 11., accent.gamma_multiply(0.18));
    }
    painter.circle(
        center,
        if hot { 7. } else { 6. },
        Color32::WHITE,
        Stroke::new(2.0_f32, accent),
    );
    painter.text(
        rect.right_center(),
        Align2::RIGHT_CENTER,
        format!("{:.0}%", *value * 100.),
        FontId::proportional(13.),
        pal.text,
    );
    slider.drag_stopped() || (*value != before && !slider.dragged())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn endpoints_and_rounding() {
        let r = Rect::from_min_max(pos2(25., 0.), pos2(125., 7.));
        for (x, v) in [
            (-25., 0.),
            (25., 0.),
            (50., 0.25),
            (75.4, 0.50),
            (125., 1.),
            (200., 1.),
        ] {
            assert_eq!(volume_at(x, r), v);
        }
    }

    #[test]
    fn clicking_dragging_and_muting_share_one_level() {
        use egui::{Align, Event, Layout, PointerButton, Pos2, RawInput, UiBuilder};
        let ctx = egui::Context::default();
        let mut value = 0.75;
        let lang = Lang::Zh;
        let area = Rect::from_min_size(Pos2::ZERO, vec2(width(788., lang), 54.));
        let mut frame = |x: f32, press: Option<bool>| {
            let pos = pos2(x, 27.);
            let mut input = RawInput {
                screen_rect: Some(area),
                ..Default::default()
            };
            input.events.push(Event::PointerMoved(pos));
            if let Some(pressed) = press {
                input.events.push(Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                });
            }
            let mut commit = false;
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        let mut right = ui.new_child(
                            UiBuilder::new()
                                .max_rect(area)
                                .layout(Layout::right_to_left(Align::Center)),
                        );
                        commit =
                            control(&mut right, super::super::palette(false), lang, &mut value);
                    });
            });
            (value, commit)
        };
        let left = buttons_width(lang);
        let mid = (left + area.right()) * 0.5 - 6.;
        let icon = left + 13.;
        frame(mid, None);
        frame(mid, Some(true));
        assert_eq!(frame(mid, Some(false)), (0.5, true));
        frame(icon, Some(true));
        assert_eq!(frame(icon, Some(false)), (0., true));
        frame(icon, Some(true));
        assert_eq!(frame(icon, Some(false)), (0.5, true));
        frame(mid, Some(true));
        assert_eq!(frame(area.right() + 12., None), (1., false));
        assert_eq!(frame(area.right() + 12., Some(false)), (1., true));
    }
}
