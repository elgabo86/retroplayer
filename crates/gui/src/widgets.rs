//! Widgets dessinés maison : waveform interactive, bouton lecture, pastilles,
//! mètres de canaux, mini-égaliseur et spinner de chargement.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Pos2, Rect, Response,
    RichText, Sense, Shape, Stroke, Vec2,
};
use retroplayer_core::model::LoopWindow;
use retroplayer_core::util;

use crate::theme;

/// Mini égaliseur animé (3 barres) : signale la piste en cours de lecture.
pub fn paint_eq(painter: &egui::Painter, rect: Rect, time: f64, paused: bool, color: Color32) {
    let bars = 3usize;
    let bw = 2.4f32;
    let gap = 1.8f32;
    let total_w = bars as f32 * bw + (bars as f32 - 1.0) * gap;
    let x0 = rect.center().x - total_w / 2.0;
    let max_h = rect.height();
    for i in 0..bars {
        let h = if paused {
            [0.34, 0.55, 0.42][i]
        } else {
            let ph = time * (5.2 + i as f64 * 1.35) + i as f64 * 1.9;
            (0.28 + 0.62 * (ph.sin() * 0.5 + 0.5)) as f32
        };
        let bh = (max_h * h).max(2.0);
        let x = x0 + i as f32 * (bw + gap);
        let bar = Rect::from_min_max(
            Pos2::new(x, rect.center().y - bh / 2.0),
            Pos2::new(x + bw, rect.center().y + bh / 2.0),
        );
        painter.rect_filled(bar, CornerRadius::same(1), color);
    }
}

/// Arc de cercle animé pour les chargements (tourne avec `time`).
pub fn paint_spinner(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    time: f64,
    color: Color32,
) {
    let a0 = time as f32 * 4.2;
    let steps = 16;
    let span = std::f32::consts::TAU * 0.78;
    let mut prev = center + Vec2::new(radius * a0.cos(), radius * a0.sin());
    for k in 1..=steps {
        let a = a0 + span * k as f32 / steps as f32;
        let p = center + Vec2::new(radius * a.cos(), radius * a.sin());
        let c = color.linear_multiply(0.25 + 0.75 * (k as f32 / steps as f32));
        painter.line_segment([prev, p], Stroke::new(2.0, c));
        prev = p;
    }
}

/// Bouton « pilule » (onglet, boucle, format, appliquer).
pub fn pill_button(
    ui: &mut egui::Ui,
    label: &str,
    active: bool,
    accent: Color32,
    enabled: bool,
) -> Response {
    let text_col = if !enabled {
        theme::MUTED.gamma_multiply(0.7)
    } else if active {
        accent
    } else {
        theme::TEXT
    };
    let fill = if !enabled {
        theme::CARD.gamma_multiply(0.55)
    } else if active {
        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 34)
    } else {
        theme::CARD
    };
    let stroke = if active {
        Stroke::new(1.0, accent)
    } else {
        Stroke::new(1.0, theme::BORDER)
    };
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(label).size(12.0).color(text_col))
            .fill(fill)
            .stroke(stroke)
            .corner_radius(14)
            .min_size(Vec2::new(0.0, 26.0)),
    )
}

/// Onglet de la barre supérieure.
pub fn tab_button(ui: &mut egui::Ui, label: &str, active: bool) -> Response {
    let text_col = if active { theme::TEXT } else { theme::MUTED };
    let fill = if active { theme::ACCENT_SOFT } else { theme::CARD };
    let stroke = if active {
        Stroke::new(1.0, theme::ACCENT)
    } else {
        Stroke::new(1.0, theme::BORDER)
    };
    ui.add(
        egui::Button::new(RichText::new(label).size(13.0).color(text_col).strong())
            .fill(fill)
            .stroke(stroke)
            .corner_radius(9)
            .min_size(Vec2::new(0.0, 30.0)),
    )
}

/// Gros bouton lecture / pause circulaire, avec halo au survol.
pub fn transport_play(ui: &mut egui::Ui, paused: bool, enabled: bool) -> Response {
    let size = 38.0;
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), sense);
    let t = ui
        .ctx()
        .animate_bool_with_time(resp.id.with("hover"), resp.hovered() && enabled, 0.12);
    let center = rect.center();
    let radius = size / 2.0 - 1.5;
    let painter = ui.painter();
    if enabled && (resp.hovered() || resp.has_focus()) {
        painter.circle_filled(
            center,
            radius + 3.0,
            Color32::from_rgba_unmultiplied(0x5a, 0xa9, 0xff, 34),
        );
    }
    let fill = if enabled {
        theme::ACCENT.lerp_to_gamma(Color32::WHITE, 0.16 * t)
    } else {
        theme::BORDER
    };
    painter.circle_filled(center, radius, fill);
    if paused {
        let pts = vec![
            center + Vec2::new(-4.0, -7.0),
            center + Vec2::new(7.5, 0.0),
            center + Vec2::new(-4.0, 7.0),
        ];
        painter.add(Shape::convex_polygon(pts, theme::BG, Stroke::NONE));
    } else {
        for dx in [-4.5f32, 1.5f32] {
            painter.rect_filled(
                Rect::from_center_size(center + Vec2::new(dx + 1.5, 0.0), Vec2::new(4.0, 13.0)),
                CornerRadius::same(1),
                theme::BG,
            );
        }
    }
    if resp.hovered() && enabled {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    resp
}

/// Pastille de canal : mètre vertical + nom, clic = couper/réactiver.
pub fn channel_strip(
    ui: &mut egui::Ui,
    id: egui::Id,
    label: &str,
    full_name: &str,
    level: f32,
    audible: bool,
) -> Response {
    let w = if label.chars().count() > 2 {
        (label.chars().count() as f32 * 6.4 + 14.0).max(38.0)
    } else {
        30.0
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 44.0), Sense::click());
    let hover = ui.ctx().animate_bool_with_time(id, resp.hovered(), 0.10);
    let painter = ui.painter_at(rect);
    let bg = if !audible {
        Color32::from_rgb(0x0e, 0x13, 0x1c)
    } else {
        theme::CARD.lerp_to_gamma(theme::CARD_HI, hover)
    };
    let border = if resp.hovered() {
        Stroke::new(1.0, theme::ACCENT)
    } else if audible {
        Stroke::new(1.0, theme::BORDER)
    } else {
        Stroke::new(1.0, theme::BORDER.gamma_multiply(0.55))
    };
    painter.rect(rect, CornerRadius::same(7), bg, border, egui::StrokeKind::Inside);

    // mètre
    let mr = Rect::from_min_max(
        Pos2::new(rect.left() + 5.0, rect.top() + 5.0),
        Pos2::new(rect.right() - 5.0, rect.bottom() - 16.0),
    );
    painter.rect_filled(mr, CornerRadius::same(3), Color32::from_rgb(0x07, 0x0a, 0x10));
    let lvl = level.clamp(0.0, 1.0);
    if lvl > 0.002 {
        let h = (mr.height() * lvl).max(1.5);
        let fr = Rect::from_min_max(
            Pos2::new(mr.left(), mr.bottom() - h),
            Pos2::new(mr.right(), mr.bottom()),
        );
        let col = if audible {
            theme::ACCENT
        } else {
            Color32::from_rgb(0x55, 0x60, 0x72)
        };
        painter.rect_filled(fr, CornerRadius::same(2), col);
        painter.line_segment(
            [Pos2::new(fr.left(), fr.top()), Pos2::new(fr.right(), fr.top())],
            Stroke::new(
                1.2,
                if audible {
                    Color32::from_rgb(0xd6, 0xe9, 0xff)
                } else {
                    theme::MUTED
                },
            ),
        );
    }

    let tcol = if audible { theme::TEXT } else { theme::MUTED };
    let lr = painter.text(
        Pos2::new(rect.center().x, rect.bottom() - 8.0),
        Align2::CENTER_CENTER,
        label,
        FontId::new(10.0, FontFamily::Proportional),
        tcol,
    );
    if !audible {
        painter.line_segment(
            [
                Pos2::new(lr.left(), lr.center().y),
                Pos2::new(lr.right(), lr.center().y),
            ],
            Stroke::new(1.0, theme::DANGER.gamma_multiply(0.8)),
        );
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    resp.on_hover_text(format!(
        "{full_name}\n{}",
        if audible {
            "cliquer pour couper ce canal"
        } else {
            "cliquer pour réactiver ce canal"
        }
    ))
}

pub struct TimelineView<'a> {
    pub pos: f64,
    pub total: f64,
    pub window: LoopWindow,
    pub looping: bool,
    pub waveform: &'a [f32],
    pub ab_a: Option<f64>,
    pub ab_b: Option<f64>,
}

pub struct TimelineOut {
    pub seek: Option<f64>,
}

/// Barre de progression : waveform sur toute la piste, région de boucle teintée
/// (avec poignées), marqueurs A/B, tête de lecture avec halo et bulle de temps
/// au survol. Clic / glisser = seek absolu.
pub fn timeline(ui: &mut egui::Ui, v: TimelineView<'_>) -> TimelineOut {
    let width = ui.available_width().max(120.0);
    let height = 40.0;
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(width, height), Sense::click_and_drag());
    let hovered = resp.hovered() || resp.dragged();
    let anim = ui
        .ctx()
        .animate_bool_with_time(resp.id.with("hover"), hovered, 0.12);
    let painter = ui.painter_at(rect);

    let bg = Color32::from_rgb(0x0a, 0x0f, 0x17);
    painter.rect_filled(rect, CornerRadius::same(10), bg);
    painter.rect_stroke(
        rect,
        CornerRadius::same(10),
        Stroke::new(
            1.0,
            theme::BORDER.lerp_to_gamma(theme::ACCENT, 0.5 * anim),
        ),
        egui::StrokeKind::Inside,
    );

    let inner = rect.shrink2(Vec2::new(4.0, 4.0));
    let total = v.total.max(0.001);
    let x_of = |t: f64| -> f32 {
        inner.left() + (t / total).clamp(0.0, 1.0) as f32 * inner.width()
    };

    // région de boucle
    let has_loop = v.looping && v.window.end > v.window.start;
    if has_loop {
        let x0 = x_of(v.window.start.max(0.0));
        let x1 = x_of(v.window.end);
        let lr = Rect::from_min_max(
            Pos2::new(x0, inner.top()),
            Pos2::new(x1.max(x0 + 1.0), inner.bottom()),
        );
        painter.rect_filled(
            lr,
            CornerRadius::same(6),
            Color32::from_rgba_unmultiplied(0xff, 0xb8, 0x6b, 24),
        );
        let edge = Stroke::new(
            1.5,
            Color32::from_rgba_unmultiplied(0xff, 0xb8, 0x6b, 140),
        );
        painter.line_segment([Pos2::new(x0, lr.top()), Pos2::new(x0, lr.bottom())], edge);
        painter.line_segment([Pos2::new(x1, lr.top()), Pos2::new(x1, lr.bottom())], edge);
        for x in [x0, x1] {
            painter.rect_filled(
                Rect::from_center_size(Pos2::new(x, lr.top() + 3.0), Vec2::new(5.0, 3.0)),
                CornerRadius::same(1),
                theme::LOOP,
            );
        }
    }

    // waveform
    let mid_y = inner.center().y;
    let max_h = (inner.height() * 0.43).max(4.0);
    if v.waveform.is_empty() {
        painter.line_segment(
            [Pos2::new(inner.left(), mid_y), Pos2::new(inner.right(), mid_y)],
            Stroke::new(1.0, theme::BORDER),
        );
    } else {
        let n = v.waveform.len();
        let step = inner.width() / n as f32;
        let bw = (step * 0.62).clamp(1.2, 3.2);
        let (loop_s, loop_e) = (v.window.start, v.window.end);
        for (i, &amp) in v.waveform.iter().enumerate() {
            let t = (i as f64 + 0.5) / n as f64 * total;
            let in_loop = has_loop && t >= loop_s && t <= loop_e;
            let active = if has_loop {
                t <= v.pos && t >= loop_s
            } else {
                t <= v.pos
            };
            let color = if active {
                theme::ACCENT
            } else if in_loop {
                Color32::from_rgb(0x4b, 0x6b, 0x96)
            } else {
                Color32::from_rgb(0x2c, 0x37, 0x49)
            };
            let h = (amp.clamp(0.0, 1.0).powf(0.72) * max_h).max(1.0);
            let x = inner.left() + (i as f32 + 0.5) * step;
            painter.rect_filled(
                Rect::from_center_size(Pos2::new(x, mid_y), Vec2::new(bw, h * 2.0)),
                CornerRadius::same(1),
                color,
            );
        }
    }

    // marqueurs A/B (brouillon ou appliqués)
    for (label, val) in [("A", v.ab_a), ("B", v.ab_b)] {
        if let Some(t) = val {
            let x = x_of(t);
            painter.line_segment(
                [Pos2::new(x, inner.top()), Pos2::new(x, inner.bottom())],
                Stroke::new(1.0, theme::LOOP.gamma_multiply(0.65)),
            );
            painter.text(
                Pos2::new(x + 3.0, inner.top()),
                Align2::LEFT_TOP,
                label,
                FontId::new(9.0, FontFamily::Monospace),
                theme::LOOP,
            );
        }
    }

    // tête de lecture
    if v.total > 0.0 {
        let x = x_of(v.pos);
        painter.line_segment(
            [Pos2::new(x, inner.top()), Pos2::new(x, inner.bottom())],
            Stroke::new(1.5, theme::TEXT),
        );
        painter.circle_filled(
            Pos2::new(x, mid_y),
            7.0,
            Color32::from_rgba_unmultiplied(0x5a, 0xa9, 0xff, 60),
        );
        painter.circle_filled(Pos2::new(x, mid_y), 4.2, theme::ACCENT);
        painter.circle_stroke(
            Pos2::new(x, mid_y),
            4.2,
            Stroke::new(1.2, theme::TEXT),
        );
    }

    // survol : ligne + bulle de temps
    if hovered && !resp.dragged() {
        if let Some(p) = resp.hover_pos() {
            let frac = ((p.x - inner.left()) / inner.width()).clamp(0.0, 1.0);
            let t = frac as f64 * v.total;
            let x = inner.left() + frac * inner.width();
            painter.line_segment(
                [Pos2::new(x, inner.top()), Pos2::new(x, inner.bottom())],
                Stroke::new(1.0, Color32::from_rgba_unmultiplied(0xe9, 0xee, 0xf7, 110)),
            );
            let label = util::fmt_time_cs(t);
            let tip_w = 62.0;
            let tx = (x - tip_w / 2.0).clamp(rect.left() + 2.0, rect.right() - tip_w - 2.0);
            let tr = Rect::from_min_size(Pos2::new(tx, rect.top() + 2.0), Vec2::new(tip_w, 16.0));
            painter.rect_filled(
                tr,
                CornerRadius::same(5),
                Color32::from_rgba_unmultiplied(0x0b, 0x0e, 0x14, 235),
            );
            painter.rect_stroke(
                tr,
                CornerRadius::same(5),
                Stroke::new(1.0, theme::BORDER),
                egui::StrokeKind::Inside,
            );
            painter.text(
                tr.center(),
                Align2::CENTER_CENTER,
                label,
                FontId::new(10.0, FontFamily::Monospace),
                theme::TEXT,
            );
        }
    }

    // clic / glisser = seek
    let mut seek = None;
    if v.total > 0.0 && (resp.clicked() || resp.dragged()) {
        if let Some(p) = resp.interact_pointer_pos() {
            let frac = ((p.x - inner.left()) / inner.width()).clamp(0.0, 1.0);
            seek = Some(frac as f64 * v.total);
        }
    }
    if hovered {
        ui.ctx().set_cursor_icon(if resp.dragged() {
            CursorIcon::Grabbing
        } else {
            CursorIcon::PointingHand
        });
    }
    TimelineOut { seek }
}
