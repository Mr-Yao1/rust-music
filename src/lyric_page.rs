//! The lyrics page shares the player's cover texture. Only its texture
//! coordinates move; the visible disc, shadow and hit area stay put.
use super::{switch, t, Lang, LyricLine, MusicApp, Pal};
use crate::player::AudioSnapshot;
use eframe::egui::{
    self, emath::Rot2, epaint::Vertex, pos2, vec2, Align, Align2, Color32, FontId, Layout, Mesh,
    Rect, RichText, Sense, TextureHandle, Ui, UiBuilder, Vec2,
};
use std::{f32::consts::TAU, sync::LazyLock, time::Duration};

const STEPS: usize = 128;
const TURN_SECONDS: f32 = 24.;
static RIM: LazyLock<[Vec2; STEPS]> =
    LazyLock::new(|| std::array::from_fn(|i| Vec2::angled(TAU * i as f32 / STEPS as f32)));

#[derive(Default)]
pub(super) struct Disc {
    track: u64,
    angle: f32,
    last: Option<f64>,
    followed: Option<usize>,
    viewport: Vec2,
}

impl Disc {
    fn advance(&mut self, track: u64, now: f64, playing: bool, enabled: bool) {
        if self.track != track {
            *self = Self {
                track,
                ..Default::default()
            };
        }
        // Accumulate only visible playing time. Seeking, a hidden window or an
        // extended pause must not spin the artwork through a sudden jump.
        if !enabled {
            self.angle = 0.;
        }
        if enabled && playing {
            if let Some(last) = self.last.replace(now) {
                let elapsed = (now - last).clamp(0., 0.1) as f32;
                self.angle = (self.angle + TAU * elapsed / TURN_SECONDS) % TAU;
            }
        } else {
            self.last = None;
        }
    }
}

fn cover_mesh(
    rect: Rect,
    source: Vec2,
    angle: f32,
    ppp: f32,
    art: Option<egui::TextureId>,
    pal: Pal,
) -> Mesh {
    let radius = rect.width() * 0.5;
    // Fade the last physical pixel to avoid a jagged edge at any DPI.
    let inner = (radius - 1. / ppp).max(0.);
    let center = rect.center();
    let rotation = Rot2::from_angle(-angle);
    let crop = Vec2::splat(0.5 * source.min_elem()) / source;
    let mut mesh = Mesh::with_texture(art.unwrap_or_default());
    mesh.vertices.reserve(1 + STEPS * 2);
    mesh.indices.reserve(STEPS * 9);
    let ink = Color32::from_rgb(29, 35, 60);
    let glow = pal.accent.lerp_to_gamma(Color32::WHITE, 0.48);
    let sample = |dir: Vec2| {
        if art.is_some() {
            (pos2(0.5, 0.5) + dir * crop, Color32::WHITE)
        } else {
            // A moving wash for local tracks without embedded artwork.
            (
                egui::epaint::WHITE_UV,
                ink.lerp_to_gamma(glow, 0.5 - dir.dot(vec2(0.3, 0.4))),
            )
        }
    };
    let (uv, color) = sample(Vec2::ZERO);
    mesh.vertices.push(Vertex {
        pos: center,
        uv,
        color,
    });
    for (i, &dir) in RIM.iter().enumerate() {
        let (uv, color) = sample(rotation * dir);
        mesh.vertices.push(Vertex {
            pos: center + dir * inner,
            uv,
            color,
        });
        mesh.vertices.push(Vertex {
            pos: center + dir * radius,
            uv,
            color: Color32::TRANSPARENT,
        });
        let a = 1 + 2 * i as u32;
        let b = 1 + 2 * ((i + 1) % STEPS) as u32;
        mesh.add_triangle(0, a, b);
        mesh.add_triangle(a, a + 1, b);
        mesh.add_triangle(b, a + 1, b + 1);
    }
    mesh
}

fn cover(ui: &mut Ui, rect: Rect, texture: Option<&TextureHandle>, angle: f32, pal: Pal) {
    let painter = ui.painter();
    let shadow = egui::epaint::Shadow {
        offset: [0, 7],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(if pal.canvas.r() < 100 { 70 } else { 40 }),
    };
    painter.add(shadow.as_shape(rect.shrink(2.), (rect.width() * 0.5).ceil() as u8));
    let size = texture.map_or(Vec2::splat(1.), TextureHandle::size_vec2);
    painter.add(cover_mesh(
        rect,
        size,
        angle,
        ui.ctx().pixels_per_point(),
        texture.map(TextureHandle::id),
        pal,
    ));
    if texture.is_none() {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            "♫",
            FontId::proportional(rect.width() * 0.34),
            Color32::from_white_alpha(222),
        );
    }
}

fn disc_size(available: Vec2) -> f32 {
    (available.x * 0.87)
        .min(available.y - 144.)
        .clamp(48., 376.)
        .floor()
}

fn caption(ui: &mut Ui, title: &str, artist: &str, album: &str, pal: Pal, small: bool) {
    let text = RichText::new(title)
        .size(if small { 19. } else { 23. })
        .strong()
        .color(pal.text);
    ui.add(egui::Label::new(text).truncate())
        .on_hover_text(title);
    let byline = match (artist.is_empty(), album.is_empty() || artist == album) {
        (true, _) => album.to_owned(),
        (_, true) => artist.to_owned(),
        _ => format!("{artist}  ·  {album}"),
    };
    if !byline.is_empty() {
        ui.add_space(if small { 3. } else { 5. });
        ui.add(egui::Label::new(RichText::new(&byline).size(14.).color(pal.dim)).truncate())
            .on_hover_text(byline);
    }
}

fn desktop_toggle(ui: &mut Ui, pal: Pal, lang: Lang, enabled: &mut bool) {
    let label = t(lang, "桌面歌词", "Desktop lyrics");
    let galley = ui
        .painter()
        .layout_no_wrap(label.into(), FontId::proportional(13.), pal.dim);
    let width = galley.size().x + 52.;
    let (rect, _) = ui.allocate_exact_size(vec2(width, 24.), Sense::hover());
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = 10.;
    if row
        .add(
            egui::Label::new(galley)
                .sense(Sense::click())
                .selectable(false),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
    {
        *enabled = !*enabled;
    }
    switch(&mut row, pal, enabled);
}

impl MusicApp {
    pub(super) fn render_lyrics(&mut self, ui: &mut Ui, snap: &AudioSnapshot, pal: Pal) {
        let lang = self.lang();
        let area = ui.available_rect_before_wrap();
        if area.height() < 1. || area.width() < 1. {
            return;
        }
        let Some(song) = self.current_song.as_ref() else {
            ui.painter().text(
                area.center(),
                Align2::CENTER_CENTER,
                t(lang, "尚未播放歌曲", "Nothing playing yet"),
                FontId::proportional(18.),
                pal.dim,
            );
            return;
        };
        let left = Rect::from_min_max(
            area.min,
            pos2(area.left() + area.width() * 0.45, area.bottom()),
        );
        let right = Rect::from_min_max(
            pos2(area.left() + area.width() * 0.515, area.top()),
            area.max,
        );
        let (now, minimized) = ui.input(|i| (i.time, i.viewport().minimized.unwrap_or(false)));
        let playing = snap.is_playing
            && !snap.is_paused
            && !snap.finished
            && !self.loading_audio
            && !minimized
            && !self.hidden_to_tray;
        let spin = self.saved.settings.appearance.spin_cover;
        self.disc.advance(self.play_seq, now, playing, spin);
        let mut floating = self.saved.settings.show_floating_lyrics;
        let mut toggle = false;
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(left)
                .layout(Layout::top_down(Align::Center)),
            |ui| {
                ui.shrink_clip_rect(left);
                ui.spacing_mut().item_spacing.y = 4.;
                let side = disc_size(left.size());
                let compact = left.height() < 455.;
                ui.add_space(((left.height() - side - 118.) * 0.5).max(8.));
                let (rect, response) = ui.allocate_exact_size(Vec2::splat(side), Sense::click());
                if ui.is_rect_visible(rect) {
                    cover(ui, rect, self.cover_tex.as_ref(), self.disc.angle, pal);
                    if playing && spin {
                        ui.ctx().request_repaint_after(Duration::from_millis(25));
                    }
                }
                let on_disc = ui.input(|i| {
                    i.pointer
                        .hover_pos()
                        .is_some_and(|p| p.distance(rect.center()) <= side * 0.5)
                });
                if on_disc
                    || (response.has_focus() && !response.clicked_by(egui::PointerButton::Primary))
                {
                    toggle = response
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(if spin {
                            t(lang, "停止旋转并回正封面", "Stop rotation and reset cover")
                        } else {
                            t(lang, "播放时旋转封面", "Rotate cover during playback")
                        })
                        .clicked();
                }
                ui.add_space(if compact { 10. } else { 16. });
                caption(ui, &song.title, &song.artist, &song.album, pal, compact);
                ui.add_space(if compact { 7. } else { 12. });
                desktop_toggle(ui, pal, lang, &mut floating);
            },
        );
        let active = self
            .lyrics
            .iter()
            .rposition(|l| l.time_secs <= snap.position_secs + 0.25);
        let follow = self.disc.followed != active || self.disc.viewport != right.size();
        self.disc.followed = active;
        self.disc.viewport = right.size();
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(right)
                .layout(Layout::top_down(Align::LEFT)),
            |ui| {
                ui.shrink_clip_rect(right);
                if self.lyrics.is_empty() {
                    ui.painter().text(
                        right.center(),
                        Align2::CENTER_CENTER,
                        t(lang, "暂无歌词", "No lyrics available"),
                        FontId::proportional(16.),
                        pal.dim,
                    );
                    return;
                }
                let compact = right.width() < 340.;
                let pad = (right.height() * 0.5 - 18.).max(0.);
                egui::ScrollArea::vertical()
                    .id_salt(("synced-lyrics", self.play_seq))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.;
                        ui.add_space(pad);
                        for (index, line) in self.lyrics.iter().enumerate() {
                            let selected = Some(index) == active;
                            let response = lyric_line(
                                ui,
                                line,
                                selected,
                                self.saved.settings.translate,
                                compact,
                                pal,
                            );
                            if response.clicked() {
                                self.audio.seek(line.time_secs)
                            }
                            if selected && follow {
                                response.scroll_to_me(Some(Align::Center));
                            }
                            response
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text(t(lang, "点击跳转到此处", "Click to seek"));
                            ui.add_space(if compact { 13. } else { 17. });
                        }
                        ui.add_space(pad);
                    });
            },
        );
        if toggle || floating != self.saved.settings.show_floating_lyrics {
            if toggle {
                self.saved.settings.appearance.spin_cover = !spin;
            }
            self.saved.settings.show_floating_lyrics = floating;
            self.persist();
        }
    }
}

fn lyric_line(
    ui: &mut Ui,
    line: &LyricLine,
    active: bool,
    translate: bool,
    compact: bool,
    pal: Pal,
) -> egui::Response {
    let size = if compact { 15. } else { 17. };
    let text = if active {
        RichText::new(&line.text)
            .size(size + 4.)
            .strong()
            .color(pal.accent)
    } else {
        RichText::new(&line.text).size(size).color(pal.dim)
    };
    let label = |ui: &mut Ui, text: RichText| {
        ui.add(
            egui::Label::new(text)
                .wrap()
                .selectable(false)
                .sense(Sense::click()),
        )
    };
    let mut response = label(ui, text);
    if translate && !line.translation.is_empty() {
        ui.add_space(3.);
        response = response.union(label(
            ui,
            RichText::new(&line.translation)
                .size(size - 2.)
                .color(if active { pal.text } else { pal.faint }),
        ));
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_clock_pauses_resumes_and_resets_per_track() {
        let mut disc = Disc::default();
        for step in 0..=240 {
            disc.advance(1, step as f64 / 40., true, true);
        }
        assert!((disc.angle - TAU / 4.).abs() < 0.0001);
        let angle = disc.angle;
        disc.advance(1, 6.01, false, true);
        disc.advance(1, 876., false, true);
        disc.advance(1, 880., true, true);
        assert_eq!(disc.angle, angle);
        disc.advance(1, 880.05, true, true);
        assert!(disc.angle > angle);
        disc.advance(2, 881., true, true);
        assert_eq!(disc.angle, 0.);
        disc.advance(2, 882., true, false);
        assert_eq!(disc.angle, 0.);
        assert!(disc.last.is_none());
    }

    #[test]
    fn rotates_uv_clockwise_and_crops_rectangles_without_stretching() {
        for size in [vec2(640., 480.), vec2(640., 640.), vec2(360., 640.)] {
            let make = |angle| {
                cover_mesh(
                    Rect::from_center_size(pos2(200., 200.), Vec2::splat(300.)),
                    size,
                    angle,
                    2.,
                    Some(egui::TextureId::Managed(2)),
                    super::super::palette(false),
                )
            };
            let initial = make(0.);
            let next = make(TAU / 4.);
            assert!(initial.is_valid() && next.is_valid());
            let center = next.vertices[0].uv;
            assert_eq!(center, pos2(0.5, 0.5));
            assert!((initial.vertices[1].uv - next.vertices[1 + STEPS / 2].uv).length() < 0.00001);
            for (idx, v) in next.vertices.iter().enumerate().skip(1) {
                assert_eq!(v.pos, initial.vertices[idx].pos);
                let rad = ((v.uv - center) * size).length();
                assert!((rad - size.min_elem() * 0.5).abs() < 0.001);
                assert!((0.0..=1.0).contains(&v.uv.x) && (0.0..=1.0).contains(&v.uv.y));
                if idx % 2 == 0 {
                    assert_eq!(v.color, Color32::TRANSPARENT);
                }
            }
        }
    }

    #[test]
    fn old_appearance_defaults_to_rotation_and_keeps_explicit_opt_out() {
        use crate::appearance::Appearance;
        let mut old: Appearance = serde_json::from_str(r#"{"marquee":false}"#).unwrap();
        assert!(old.spin_cover && !old.marquee);
        old.spin_cover = false;
        let restored: Appearance =
            serde_json::from_value(serde_json::to_value(&old).unwrap()).unwrap();
        assert!(!restored.spin_cover);
    }
}
