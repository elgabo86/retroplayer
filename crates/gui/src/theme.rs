//! Thème sombre et helpers visuels de RetroPlayer.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, Margin, Stroke, TextStyle};

pub const BG: Color32 = Color32::from_rgb(0x0b, 0x0e, 0x14);
pub const PANEL: Color32 = Color32::from_rgb(0x11, 0x16, 0x20);
pub const CARD: Color32 = Color32::from_rgb(0x17, 0x1e, 0x2b);
pub const CARD_HI: Color32 = Color32::from_rgb(0x1f, 0x28, 0x38);
pub const BORDER: Color32 = Color32::from_rgb(0x25, 0x30, 0x42);
pub const TEXT: Color32 = Color32::from_rgb(0xe9, 0xee, 0xf7);
pub const MUTED: Color32 = Color32::from_rgb(0x8b, 0x99, 0xae);
pub const ACCENT: Color32 = Color32::from_rgb(0x5a, 0xa9, 0xff);
pub const ACCENT_SOFT: Color32 = Color32::from_rgb(0x1b, 0x2c, 0x46);
pub const LOOP: Color32 = Color32::from_rgb(0xff, 0xb8, 0x6b);
pub const LOOP_SOFT: Color32 = Color32::from_rgb(0x33, 0x27, 0x1a);
pub const GREEN: Color32 = Color32::from_rgb(0x5e, 0xe0, 0xa8);
pub const DANGER: Color32 = Color32::from_rgb(0xff, 0x6b, 0x7a);

/// Applique le thème à tout le contexte egui (surcharge les deux thèmes pour
/// que le système clair/sombre ne casse jamais la palette).
pub fn install(ctx: &egui::Context) {
    ctx.set_theme(egui::ThemePreference::Dark);
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(9.0, 4.0);
        s.spacing.interact_size.y = 24.0;
        s.spacing.window_margin = Margin::same(12);
        s.spacing.menu_margin = Margin::same(8);
        s.text_styles
            .insert(TextStyle::Heading, FontId::new(20.0, FontFamily::Proportional));
        s.text_styles
            .insert(TextStyle::Body, FontId::new(13.5, FontFamily::Proportional));
        s.text_styles
            .insert(TextStyle::Button, FontId::new(13.0, FontFamily::Proportional));
        s.text_styles
            .insert(TextStyle::Small, FontId::new(11.5, FontFamily::Proportional));
        s.text_styles
            .insert(TextStyle::Monospace, FontId::new(11.5, FontFamily::Monospace));

        let mut v = egui::Visuals::dark();
        v.panel_fill = PANEL;
        v.window_fill = CARD;
        v.window_stroke = Stroke::new(1.0, BORDER);
        v.window_corner_radius = CornerRadius::same(12);
        v.menu_corner_radius = CornerRadius::same(8);
        v.extreme_bg_color = BG;
        v.faint_bg_color = CARD;
        v.code_bg_color = CARD;
        v.text_edit_bg_color = Some(BG);
        v.hyperlink_color = ACCENT;
        v.warn_fg_color = LOOP;
        v.error_fg_color = DANGER;
        v.weak_text_alpha = 0.86;
        v.selection.bg_fill = ACCENT_SOFT;
        v.selection.stroke = Stroke::new(1.0, ACCENT);
        v.slider_trailing_fill = true;
        v.button_frame = true;

        let widget = |fill: Color32, stroke: Stroke, fg: Color32| egui::style::WidgetVisuals {
            bg_fill: fill,
            weak_bg_fill: fill,
            bg_stroke: stroke,
            corner_radius: CornerRadius::same(8),
            fg_stroke: Stroke::new(1.0, fg),
            expansion: 0.0,
        };
        v.widgets.noninteractive = widget(PANEL, Stroke::new(1.0, BORDER), TEXT);
        v.widgets.inactive = widget(CARD, Stroke::new(1.0, BORDER), TEXT);
        v.widgets.hovered = widget(CARD_HI, Stroke::new(1.0, ACCENT), TEXT);
        v.widgets.active = widget(ACCENT_SOFT, Stroke::new(1.0, ACCENT), TEXT);
        v.widgets.open = widget(ACCENT_SOFT, Stroke::new(1.0, ACCENT), TEXT);

        s.visuals = v;
    });
}

/// Couleur stable et lisible par console (pastille de la liste des archives).
pub fn console_color(console: &str) -> Color32 {
    const PALETTE: [Color32; 10] = [
        Color32::from_rgb(0x5a, 0xa9, 0xff),
        Color32::from_rgb(0xff, 0x8a, 0x7a),
        Color32::from_rgb(0x5e, 0xe0, 0xa8),
        Color32::from_rgb(0xff, 0xb8, 0x6b),
        Color32::from_rgb(0xc7, 0x92, 0xea),
        Color32::from_rgb(0x4d, 0xd0, 0xe1),
        Color32::from_rgb(0xf7, 0x8f, 0xb3),
        Color32::from_rgb(0xa3, 0xd9, 0x77),
        Color32::from_rgb(0xff, 0xd1, 0x66),
        Color32::from_rgb(0x9a, 0xa8, 0xff),
    ];
    let mut h = DefaultHasher::new();
    console.hash(&mut h);
    PALETTE[(h.finish() as usize) % PALETTE.len()]
}

/// Couleur vive et distincte par canal (blocs du plan d'activité).
pub fn channel_color(index: usize) -> Color32 {
    const PALETTE: [Color32; 12] = [
        Color32::from_rgb(0x5a, 0xa9, 0xff),
        Color32::from_rgb(0x5e, 0xe0, 0xa8),
        Color32::from_rgb(0xff, 0xb8, 0x6b),
        Color32::from_rgb(0xff, 0x7b, 0x96),
        Color32::from_rgb(0xc7, 0x92, 0xea),
        Color32::from_rgb(0x4d, 0xd0, 0xe1),
        Color32::from_rgb(0xf2, 0xd1, 0x5c),
        Color32::from_rgb(0x9a, 0xa8, 0xff),
        Color32::from_rgb(0xff, 0x9f, 0x6e),
        Color32::from_rgb(0x7e, 0xe7, 0x87),
        Color32::from_rgb(0xe8, 0x79, 0xf9),
        Color32::from_rgb(0x67, 0xe8, 0xf9),
    ];
    PALETTE[index % PALETTE.len()]
}

/// Titre de section : petites capitales grises.
pub fn section_header(ui: &mut egui::Ui, text: &str) {
    ui.label(
        egui::RichText::new(text)
            .size(10.0)
            .color(MUTED)
            .strong(),
    );
}
