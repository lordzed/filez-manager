//! Small reusable egui helpers: chips, buttons, labels, truncation.

use eframe::egui::{self, Color32, CornerRadius, Frame, Margin, Response, RichText, Stroke, Ui};
use filez_core::theme::ThemePalette;

use crate::theme_map::{alpha, col};

pub fn secondary(ui: &Ui) -> Color32 {
    ui.data(|d| d.get_temp::<Color32>(egui::Id::new("filez_secondary"))).unwrap_or(Color32::GRAY)
}

pub fn tertiary(ui: &Ui) -> Color32 {
    ui.data(|d| d.get_temp::<Color32>(egui::Id::new("filez_tertiary"))).unwrap_or(Color32::DARK_GRAY)
}

pub fn text_color(ui: &Ui) -> Color32 {
    ui.visuals().text_color()
}

/// Accent fill + readable selected text for primary buttons.
pub fn primary_button(ui: &mut Ui, label: &str, pal: &ThemePalette) -> Response {
    ui.add(
        egui::Button::new(RichText::new(label).color(col(pal.accent_text)).strong())
            .fill(col(pal.accent))
            .stroke(Stroke::NONE)
            .corner_radius(7),
    )
}

pub fn danger_button(ui: &mut Ui, label: &str) -> Response {
    ui.add(
        egui::Button::new(RichText::new(label).color(Color32::WHITE).strong())
            .fill(Color32::from_rgb(196, 62, 54))
            .stroke(Stroke::NONE)
            .corner_radius(7),
    )
}

pub fn subtle_button(ui: &mut Ui, label: &str, pal: &ThemePalette) -> Response {
    ui.add(
        egui::Button::new(RichText::new(label).color(col(pal.text)))
            .fill(col(pal.chrome))
            .stroke(Stroke::new(1.0, col(pal.border)))
            .corner_radius(7),
    )
}

/// Non-interactive rounded tag.
pub fn chip(ui: &mut Ui, text: &str, fg: Color32, bg: Color32) -> Response {
    Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(5))
        .inner_margin(Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.add(egui::Label::new(RichText::new(text).size(11.0).color(fg)).selectable(false));
        })
        .response
}

pub fn soft_chip(ui: &mut Ui, text: &str, pal: &ThemePalette) -> Response {
    chip(ui, text, col(pal.text_secondary), alpha(col(pal.text), 14))
}

pub fn accent_chip(ui: &mut Ui, text: &str, pal: &ThemePalette) -> Response {
    chip(ui, text, col(pal.accent_text), col(pal.accent))
}

pub fn section_title(ui: &mut Ui, text: &str, pal: &ThemePalette) {
    ui.add_space(4.0);
    ui.label(RichText::new(text.to_uppercase()).size(10.5).strong().color(col(pal.text_tertiary)));
    ui.add_space(2.0);
}

pub fn side_card(pal: &ThemePalette) -> Frame {
    Frame::new()
        .fill(col(pal.sidebar))
        .stroke(Stroke::new(1.0, col(pal.border)))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(12))
}

/// Truncate `text` to roughly `max_chars` characters, adding an ellipsis.
pub fn shorten(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    if max_chars <= 1 {
        return "…".into();
    }
    let mut out: String = text.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

/// Truncate painted text to fit `width` pixels (rough proportional estimate).
pub fn fit_px(text: &str, width: f32, px_per_char: f32) -> String {
    if width <= 4.0 || px_per_char <= 0.1 {
        return String::new();
    }
    let max_chars = (width / px_per_char).floor() as usize;
    if max_chars == 0 {
        return String::new();
    }
    shorten(text, max_chars)
}

/// A full-width selectable row (sidebar entries).
pub fn side_row(ui: &mut Ui, selected: bool, pal: &ThemePalette, add: impl FnOnce(&mut Ui)) -> Response {
    let fill = if selected { col(pal.selection) } else { Color32::TRANSPARENT };
    let resp = Frame::new()
        .fill(fill)
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        })
        .response;
    resp
}

/// Kbd key cap label.
pub fn kbd(ui: &mut Ui, text: &str, pal: &ThemePalette) {
    Frame::new()
        .fill(col(pal.chrome))
        .stroke(Stroke::new(1.0, col(pal.border)))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(5, 1))
        .show(ui, |ui| {
            ui.add(egui::Label::new(RichText::new(text).size(10.5).monospace().color(col(pal.text_secondary))).selectable(false));
        });
}

/// Paint a subtle dot indicator.
pub fn dot(ui: &mut Ui, color: Color32, radius: f32) -> Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(radius * 2.0 + 4.0, radius * 2.0 + 4.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), radius, color);
    resp
}

/// Rounded progress bar painted inside the available width.
pub fn progress_bar(ui: &mut Ui, fraction: f32, pal: &ThemePalette, height: f32) -> Response {
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(4), alpha(col(pal.text), 22));
    let f = fraction.clamp(0.0, 1.0);
    if f > 0.0 {
        let mut fill = rect;
        fill.set_width((rect.width() * f).max(3.0));
        painter.rect_filled(fill, CornerRadius::same(4), col(pal.accent));
    }
    resp
}

/// Horizontal separator painted in the palette border colour.
pub fn hline(ui: &mut Ui, pal: &ThemePalette) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::ZERO, col(pal.border));
}

/// A modal dialog frame consistent across overlays.
pub fn modal_frame(pal: &ThemePalette) -> Frame {
    Frame::new()
        .fill(col(pal.chrome))
        .stroke(Stroke::new(1.0, col(pal.border)))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(16))
        .shadow(egui::epaint::Shadow {
            offset: [0, 10],
            blur: 32,
            spread: 0,
            color: Color32::from_black_alpha(90),
        })
}

/// Centered modal shell used by the hand-rolled dialogs (rename, new item, ...).
pub fn dialog_shell<R>(
    ctx: &egui::Context,
    title: &str,
    pal: &ThemePalette,
    width: f32,
    add: impl FnOnce(&mut Ui) -> R,
) -> (R, bool) {
    let modal = egui::Modal::new(egui::Id::new(("filez-dialog", title)))
        .frame(modal_frame(pal))
        .backdrop_color(Color32::from_black_alpha(110))
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.label(RichText::new(title).size(16.0).strong().color(col(pal.text)));
            ui.add_space(6.0);
            add(ui)
        });
    let should_close = modal.should_close();
    (modal.inner, should_close)
}
