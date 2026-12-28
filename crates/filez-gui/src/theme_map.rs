//! Mapping from the core theme palette to egui visuals and style.

use eframe::egui::{self, Color32, FontFamily, FontId, Stroke, TextStyle};
use filez_core::theme::{Rgb, ThemePalette};

pub fn col(rgb: Rgb) -> Color32 {
    Color32::from_rgb(rgb.r, rgb.g, rgb.b)
}

pub fn alpha(c: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let f = |x: u8, y: u8| (x as f32 * (1.0 - t) + y as f32 * t).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgb(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()))
}

/// Apply the resolved palette to the whole egui context. Cheap enough to call
/// whenever the theme, appearance or font scale changes.
pub fn apply(ctx: &egui::Context, p: &ThemePalette, font_scale: f32) {
    let mut v = if p.dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    let text = col(p.text);
    let secondary = col(p.text_secondary);
    let tertiary = col(p.text_tertiary);
    let accent = col(p.accent);
    let border = col(p.border);
    let hover = col(p.hover);
    let selection = col(p.selection);
    let selected_text = col(p.selected_text);
    let chrome = col(p.chrome);

    v.dark_mode = p.dark;
    v.override_text_color = None;
    v.panel_fill = col(p.content);
    v.window_fill = chrome;
    v.window_stroke = Stroke::new(1.0_f32, border);
    v.window_corner_radius = egui::CornerRadius::same(12);
    v.menu_corner_radius = egui::CornerRadius::same(9);
    v.extreme_bg_color = col(p.preview);
    v.faint_bg_color = col(p.alternating_row);
    v.code_bg_color = col(p.preview);
    v.hyperlink_color = accent;
    v.selection.bg_fill = selection;
    v.selection.stroke = Stroke::new(1.0_f32, accent);

    // Non-interactive (labels, separators, frames).
    v.widgets.noninteractive.bg_fill = col(p.content);
    v.widgets.noninteractive.weak_bg_fill = col(p.content);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, border);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, text);
    v.widgets.noninteractive.corner_radius = egui::CornerRadius::same(8);

    // Inactive widgets: subtle chrome fill, readable text.
    v.widgets.inactive.bg_fill = chrome;
    v.widgets.inactive.weak_bg_fill = chrome;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, border);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, text);
    v.widgets.inactive.corner_radius = egui::CornerRadius::same(7);
    v.widgets.inactive.expansion = 0.0;

    // Hovered.
    v.widgets.hovered.bg_fill = hover;
    v.widgets.hovered.weak_bg_fill = hover;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, alpha(accent, 160));
    v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, text);
    v.widgets.hovered.corner_radius = egui::CornerRadius::same(7);
    v.widgets.hovered.expansion = 0.0;

    // Active / pressed.
    v.widgets.active.bg_fill = selection;
    v.widgets.active.weak_bg_fill = selection;
    v.widgets.active.bg_stroke = Stroke::new(1.0_f32, accent);
    v.widgets.active.fg_stroke = Stroke::new(1.0_f32, selected_text);
    v.widgets.active.corner_radius = egui::CornerRadius::same(7);
    v.widgets.active.expansion = 0.0;

    // Open (combo boxes, menus).
    v.widgets.open.bg_fill = hover;
    v.widgets.open.weak_bg_fill = hover;
    v.widgets.open.bg_stroke = Stroke::new(1.0_f32, accent);
    v.widgets.open.fg_stroke = Stroke::new(1.0_f32, text);
    v.widgets.open.corner_radius = egui::CornerRadius::same(7);
    v.widgets.open.expansion = 0.0;

    ctx.set_visuals(v);

    let s = font_scale.clamp(0.8, 1.4);
    ctx.style_mut(|style| {
        style.text_styles.insert(TextStyle::Body, FontId::new(13.0 * s, FontFamily::Proportional));
        style.text_styles.insert(TextStyle::Button, FontId::new(13.0 * s, FontFamily::Proportional));
        style.text_styles.insert(TextStyle::Small, FontId::new(11.0 * s, FontFamily::Proportional));
        style.text_styles.insert(TextStyle::Heading, FontId::new(19.0 * s, FontFamily::Proportional));
        style.text_styles.insert(TextStyle::Monospace, FontId::new(12.5 * s, FontFamily::Monospace));
        style.spacing.item_spacing = egui::vec2(6.0, 4.0);
        style.spacing.button_padding = egui::vec2(8.0, 3.0);
        style.spacing.interact_size = egui::vec2(28.0, 24.0);
        style.spacing.menu_margin = egui::Margin::same(6);
        style.spacing.window_margin = egui::Margin::same(12);
        style.spacing.scroll = egui::style::ScrollStyle::thin();
        style.visuals.clip_rect_margin = 6.0;
    });

    // Keep text colors accessible to helpers that only have a `Ui`.
    ctx.data_mut(|d| {
        d.insert_temp(egui::Id::new("filez_secondary"), secondary);
        d.insert_temp(egui::Id::new("filez_tertiary"), tertiary);
    });
}
