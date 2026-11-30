//! Thème sombre inspiré de Blender 5 et des logiciels Adobe.

use eframe::egui::{self, Color32, CornerRadius, Stroke};

pub const BG: Color32 = Color32::from_rgb(0x1d, 0x1d, 0x1f);
pub const PANEL: Color32 = Color32::from_rgb(0x26, 0x26, 0x29);
pub const SECTION: Color32 = Color32::from_rgb(0x2e, 0x2e, 0x32);
pub const WIDGET: Color32 = Color32::from_rgb(0x3a, 0x3a, 0x3f);
pub const WIDGET_HOVER: Color32 = Color32::from_rgb(0x48, 0x48, 0x4e);
pub const ACCENT: Color32 = Color32::from_rgb(0x47, 0x72, 0xb3);
pub const TEXT: Color32 = Color32::from_rgb(0xd8, 0xd8, 0xdc);
pub const TEXT_WEAK: Color32 = Color32::from_rgb(0x8e, 0x8e, 0x96);
pub const OK: Color32 = Color32::from_rgb(0x7c, 0xc4, 0x7f);
pub const ERR: Color32 = Color32::from_rgb(0xe8, 0x6a, 0x6a);

pub fn apply(ctx: &egui::Context) {
    let mut style = (*ctx.global_style()).clone();
    let v = &mut style.visuals;
    *v = egui::Visuals::dark();
    v.panel_fill = PANEL;
    v.window_fill = PANEL;
    v.extreme_bg_color = Color32::from_rgb(0x1a, 0x1a, 0x1c);
    v.faint_bg_color = SECTION;
    v.override_text_color = Some(TEXT);
    v.selection.bg_fill = ACCENT;
    v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    v.slider_trailing_fill = true;
    v.window_corner_radius = CornerRadius::same(6);
    v.menu_corner_radius = CornerRadius::same(6);
    v.window_stroke = Stroke::new(1.0, Color32::from_rgb(0x3c, 0x3c, 0x42));
    let r = CornerRadius::same(4);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = SECTION;
    w.noninteractive.weak_bg_fill = SECTION;
    w.noninteractive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x36, 0x36, 0x3b));
    w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    w.noninteractive.corner_radius = r;
    for (wv, fill) in [(&mut w.inactive, WIDGET), (&mut w.hovered, WIDGET_HOVER), (&mut w.active, ACCENT)] {
        wv.bg_fill = fill;
        wv.weak_bg_fill = fill;
        wv.corner_radius = r;
        wv.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x4a, 0x4a, 0x50));
        wv.fg_stroke = Stroke::new(1.0, TEXT);
        wv.expansion = 0.0;
    }
    w.open.bg_fill = WIDGET_HOVER;
    w.open.weak_bg_fill = WIDGET_HOVER;
    w.open.corner_radius = r;
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(10.0, 4.0);
    style.spacing.interact_size.y = 24.0;
    style.spacing.slider_width = 150.0;
    use egui::{FontId, TextStyle};
    style.text_styles.insert(TextStyle::Body, FontId::proportional(13.0));
    style.text_styles.insert(TextStyle::Button, FontId::proportional(13.0));
    style.text_styles.insert(TextStyle::Small, FontId::proportional(11.0));
    style.text_styles.insert(TextStyle::Heading, FontId::proportional(15.0));
    ctx.set_global_style(style);
}
