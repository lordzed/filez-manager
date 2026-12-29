//! Overlays: the command palette, settings, shortcuts, transfer queue, history,
//! trash, batch rename, archive browser, duplicate finder and Quick Look.
//! Also hosts the modal dialogs (confirm, rename, new item, compress, conflict,
//! save search) and the toast stack.
//!
//! Every overlay paints from the resolved theme palette so it tracks theme,
//! appearance and font-scale changes instantly.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use eframe::egui::{
    self, vec2, Align, Align2, Color32, Context, CornerRadius, FontId, Frame, Key, Layout, Margin, Modifiers, RichText,
    ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui,
};
use filez_core::archive;
use filez_core::batch_rename::{self, CaseMode, Numbering};
use filez_core::model::{FileEntry, FileKind, SortKey};
use filez_core::ops::{ConflictChoice, TransferKind};
use filez_core::prefs::{AppearancePref, RowDensity, ViewMode};
use filez_core::preview as core_preview;
use filez_core::theme::{self, ThemePalette};
use filez_core::util;

use crate::app::FilezApp;
use crate::icons::{self, UiIcon};
use crate::preview_ui;
use crate::state::*;
use crate::theme_map::{alpha, col, mix};
use crate::util as ui_util;

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

pub fn show(ctx: &Context, app: &mut FilezApp) {
    let pal = app.palette;

    // Overlays sit underneath dialogs (confirm/rename/new item/...). When a
    // dialog is open it owns the Enter key; if the overlay's modal shell
    // consumed Enter first, pressing Enter in a confirm dialog opened from an
    // overlay (Trash, Settings, ...) would do nothing.
    let dialog_open = app.confirm.is_some()
        || app.conflict.is_some()
        || app.rename.is_some()
        || app.new_item.is_some()
        || app.compress.is_some()
        || app.save_search.is_some();
    let enter_block_id = egui::Id::new("filez-overlay-enter-blocked");
    ctx.data_mut(|d| d.insert_temp(enter_block_id, dialog_open));

    // Overlays first, dialogs on top of them, toasts above everything.
    if let Some(mut ov) = app.overlay.take() {
        let keep = match &mut ov {
            Overlay::OpenWith(st) => show_open_with(ctx, st, &mut app.system_icons, &pal),
            Overlay::Palette(st) => show_palette(ctx, app, st, &pal),
            Overlay::Settings(tab) => show_settings(ctx, app, tab, &pal),
            Overlay::Shortcuts => show_shortcuts(ctx, app, &pal),
            Overlay::Queue => show_queue(ctx, app, &pal),
            Overlay::History => show_history(ctx, app, &pal),
            Overlay::Trash(st) => show_trash(ctx, app, st, &pal),
            Overlay::BatchRename(st) => show_batch_rename(ctx, app, st, &pal),
            Overlay::Archive(st) => show_archive(ctx, app, st, &pal),
            Overlay::Duplicates(st) => show_duplicates(ctx, app, st, &pal),
            Overlay::QuickLook(st) => show_quick_look(ctx, app, st, &pal),
        };
        if keep && app.overlay.is_none() {
            app.overlay = Some(ov);
        }
    }
    ctx.data_mut(|d| d.insert_temp(enter_block_id, false));

    show_dialogs(ctx, app, &pal);
    show_toasts(ctx, app, &pal);
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

fn ok_col(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(104, 200, 142)
    } else {
        Color32::from_rgb(30, 134, 76)
    }
}

fn bad_col(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(238, 114, 102)
    } else {
        Color32::from_rgb(186, 50, 42)
    }
}

fn warn_col(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(232, 180, 86)
    } else {
        Color32::from_rgb(156, 104, 12)
    }
}

fn chip_text(bg: Color32) -> Frame {
    Frame::new().fill(bg).corner_radius(CornerRadius::same(5)).inner_margin(Margin::symmetric(6, 2))
}

fn badge(ui: &mut Ui, text: &str, fg: Color32, bg: Color32) {
    chip_text(bg).show(ui, |ui| {
        ui.add(egui::Label::new(RichText::new(text).size(10.0).strong().color(fg)).selectable(false));
    });
}

/// A rounded single-line text field that reads clearly on every theme.
fn text_field(ui: &mut Ui, value: &mut String, hint: &str, pal: &ThemePalette, id: egui::Id, font_size: f32) -> egui::Response {
    Frame::new()
        .fill(mix(col(pal.preview), col(pal.chrome), 0.3))
        .stroke(Stroke::new(1.0_f32, col(pal.border)))
        .corner_radius(CornerRadius::same(7))
        .inner_margin(Margin::symmetric(9, 5))
        .show(ui, |ui| {
            let w = ui.available_width();
            ui.add(
                TextEdit::singleline(value)
                    .id(id)
                    .hint_text(RichText::new(hint).size(font_size).color(col(pal.text_tertiary)))
                    .font(FontId::proportional(font_size))
                    .text_color(col(pal.text))
                    .frame(false)
                    .desired_width(w)
                    .margin(Margin::ZERO),
            )
        })
        .inner
}

/// Put the caret selection on a text field so the next keystroke replaces it.
/// `chars` is the number of leading characters to select (a stem or the whole value).
fn select_leading_chars(ctx: &Context, id: egui::Id, chars: usize) {
    let mut state = egui::text_edit::TextEditState::load(ctx, id).unwrap_or_default();
    state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
        egui::text::CCursor::new(0),
        egui::text::CCursor::new(chars),
    )));
    state.store(ctx, id);
}

fn small_label(ui: &mut Ui, text: &str, pal: &ThemePalette) {
    ui.label(RichText::new(text).size(11.5).color(col(pal.text_secondary)));
}

fn field_label(ui: &mut Ui, text: &str, pal: &ThemePalette) {
    ui.label(RichText::new(text).size(10.5).strong().color(col(pal.text_tertiary)));
    ui.add_space(1.0);
}

fn error_line(ui: &mut Ui, err: &Option<String>, pal: &ThemePalette) {
    if let Some(e) = err {
        ui.add_space(5.0);
        ui.add(egui::Label::new(RichText::new(e).size(12.0).color(bad_col(pal.dark))).wrap());
    }
}

fn hint_line(ui: &mut Ui, text: &str, pal: &ThemePalette) {
    ui.add_space(5.0);
    ui.add(egui::Label::new(RichText::new(text).size(11.0).color(col(pal.text_tertiary))).wrap());
}

/// Modal shell shared by all overlays and dialogs. Returns `(dismissed, enter)`.
/// `dismissed` covers Escape (only when this is the top-most modal and no popup
/// is open) and a click on the backdrop. `enter` is a plain Enter press.
fn modal_shell(ctx: &Context, id: &str, pal: &ThemePalette, width: f32, add: impl FnOnce(&mut Ui)) -> (bool, bool) {
    let modal = egui::Modal::new(egui::Id::new(id))
        .frame(ui_util::modal_frame(pal))
        .backdrop_color(Color32::from_black_alpha(118))
        .show(ctx, |ui| {
            ui.set_width(width);
            add(ui);
        });
    let closed = modal.should_close();
    // While a dialog is drawn on top of an overlay, the overlay must leave
    // Enter for the dialog; see `show`.
    let enter_blocked = ctx.data(|d| d.get_temp::<bool>(egui::Id::new("filez-overlay-enter-blocked")).unwrap_or(false));
    let enter = if enter_blocked {
        false
    } else {
        ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter))
    };
    (closed, enter)
}

/// Dialog footer: right-aligned primary action plus Cancel. Returns
/// `Some(true)` when confirmed, `Some(false)` when cancelled.
fn dialog_buttons(ui: &mut Ui, pal: &ThemePalette, confirm_label: &str, danger: bool) -> Option<bool> {
    let mut out = None;
    ui.add_space(14.0);
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let confirm = if danger {
                ui_util::danger_button(ui, confirm_label)
            } else {
                ui_util::primary_button(ui, confirm_label, pal)
            };
            if confirm.clicked() {
                out = Some(true);
            }
            if ui_util::subtle_button(ui, "Cancel", pal).clicked() {
                out = Some(false);
            }
        });
    });
    out
}

fn overlay_title(ui: &mut Ui, title: &str, subtitle: &str, pal: &ThemePalette, close: &mut bool) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(RichText::new(title).size(17.0).strong().color(col(pal.text)));
            if !subtitle.is_empty() {
                ui.add(egui::Label::new(RichText::new(subtitle).size(11.5).color(col(pal.text_secondary))).truncate());
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui_util::subtle_button(ui, "Close", pal).clicked() {
                *close = true;
            }
        });
    });
}

fn segmented<T: PartialEq + Copy>(
    ui: &mut Ui,
    current: T,
    opts: &[T],
    label: impl Fn(T) -> &'static str,
    pal: &ThemePalette,
) -> Option<T> {
    let mut picked = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for &o in opts {
            let selected = o == current;
            let fg = if selected { col(pal.accent_text) } else { col(pal.text) };
            let btn = egui::Button::new(RichText::new(label(o)).size(12.0).color(fg))
                .fill(if selected { col(pal.accent) } else { col(pal.chrome) })
                .stroke(if selected {
                    Stroke::new(1.0_f32, col(pal.accent))
                } else {
                    Stroke::new(1.0_f32, col(pal.border))
                })
                .corner_radius(CornerRadius::same(6))
                .min_size(vec2(0.0, 26.0));
            if ui.add(btn).clicked() && !selected {
                picked = Some(o);
            }
        }
    });
    picked
}

fn check_row(ui: &mut Ui, checked: bool, title: &str, desc: &str, pal: &ThemePalette) -> bool {
    let mut v = checked;
    ui.horizontal(|ui| {
        ui.checkbox(&mut v, RichText::new(title).size(12.5).color(col(pal.text)));
        if !desc.is_empty() {
            ui.label(RichText::new(desc).size(11.0).color(col(pal.text_tertiary)));
        }
    });
    v != checked
}

fn hline(ui: &mut Ui, pal: &ThemePalette) {
    ui.add_space(4.0);
    ui_util::hline(ui, pal);
    ui.add_space(4.0);
}

// ---------------------------------------------------------------------------
// Modal dialogs
// ---------------------------------------------------------------------------

fn show_dialogs(ctx: &Context, app: &mut FilezApp, pal: &ThemePalette) {
    if app.confirm.is_some() {
        show_confirm(ctx, app, pal);
    } else if app.conflict.is_some() {
        show_conflict(ctx, app, pal);
    } else if app.rename.is_some() {
        show_rename(ctx, app, pal);
    } else if app.new_item.is_some() {
        show_new_item(ctx, app, pal);
    } else if app.compress.is_some() {
        show_compress(ctx, app, pal);
    } else if app.save_search.is_some() {
        show_save_search(ctx, app, pal);
    }
}

fn show_confirm(ctx: &Context, app: &mut FilezApp, pal: &ThemePalette) {
    let Some(dlg) = app.confirm.take() else { return };
    let mut clicked: Option<bool> = None;
    let (closed, enter) = modal_shell(ctx, "filez-dialog-confirm", pal, 430.0, |ui| {
        ui.horizontal(|ui| {
            let (ir, _) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::hover());
            let tone = if dlg.danger { bad_col(pal.dark) } else { col(pal.accent) };
            ui.painter().circle_filled(ir.center(), 15.0, alpha(tone, 34));
            icons::ui_icon(ui.painter(), ir.shrink(6.5), if dlg.danger { UiIcon::Trash } else { UiIcon::Check }, tone);
            ui.add_space(4.0);
            ui.label(RichText::new(&dlg.title).size(16.0).strong().color(col(pal.text)));
        });
        ui.add_space(8.0);
        ui.add(egui::Label::new(RichText::new(&dlg.message).size(12.5).color(col(pal.text_secondary))).wrap());
        ui.add_space(6.0);
        if let Some(v) = dialog_buttons(ui, pal, &dlg.confirm_label.clone(), dlg.danger) {
            clicked = Some(v);
        }
    });
    let confirm = matches!(clicked, Some(true)) || (clicked.is_none() && enter);
    if confirm {
        app.confirm_action(dlg.action);
    } else if matches!(clicked, Some(false)) || closed {
        // Cancelled: dialog simply closes.
    } else {
        app.confirm = Some(dlg);
    }
}

fn show_rename(ctx: &Context, app: &mut FilezApp, pal: &ThemePalette) {
    let Some(mut dlg) = app.rename.take() else { return };
    let parent = dlg.path.parent().map(util::display_path).unwrap_or_default();
    let mut clicked: Option<bool> = None;
    let (closed, enter) = modal_shell(ctx, "filez-dialog-rename", pal, 440.0, |ui| {
        ui.label(RichText::new("Rename").size(16.5).strong().color(col(pal.text)));
        let where_to = if parent.is_empty() { "in /".to_string() } else { format!("in {parent}") };
        small_label(ui, &where_to, pal);
        ui.add_space(8.0);
        let resp = text_field(ui, &mut dlg.name, "Name", pal, egui::Id::new("rename-input"), 13.5);
        if dlg.focus {
            resp.request_focus();
            // Select the name without its extension (or the whole name for a
            // folder) so typing immediately replaces the old name.
            let select = if dlg.path.is_file() {
                util::split_ext(&dlg.name).0.chars().count()
            } else {
                dlg.name.chars().count()
            };
            select_leading_chars(ctx, resp.id, select);
            dlg.focus = false;
        }
        error_line(ui, &dlg.error, pal);
        if let Some(v) = dialog_buttons(ui, pal, "Rename", false) {
            clicked = Some(v);
        }
    });
    let submit = matches!(clicked, Some(true)) || (clicked.is_none() && enter);
    if submit {
        let name = dlg.name.clone();
        app.rename = Some(dlg);
        app.submit_rename(name);
    } else if matches!(clicked, Some(false)) || closed {
        // Cancelled.
    } else {
        app.rename = Some(dlg);
    }
}

fn show_new_item(ctx: &Context, app: &mut FilezApp, pal: &ThemePalette) {
    let Some(mut dlg) = app.new_item.take() else { return };
    let is_folder = dlg.kind == NewKind::Folder;
    let cwd = app.active_tab().cwd.clone();
    let parent = util::display_path(&cwd);
    let mut clicked: Option<bool> = None;
    let (closed, enter) = modal_shell(ctx, "filez-dialog-new", pal, 440.0, |ui| {
        ui.label(
            RichText::new(if is_folder { "New Folder" } else { "New File" })
                .size(16.5)
                .strong()
                .color(col(pal.text)),
        );
        small_label(ui, &format!("in {}", if parent.is_empty() { "/" } else { parent.as_str() }), pal);
        ui.add_space(8.0);
        let resp = text_field(
            ui,
            &mut dlg.name,
            if is_folder { "Folder name" } else { "File name" },
            pal,
            egui::Id::new("new-item-input"),
            13.5,
        );
        if dlg.focus {
            resp.request_focus();
            select_leading_chars(ctx, resp.id, dlg.name.chars().count());
            dlg.focus = false;
        }
        error_line(ui, &dlg.error, pal);
        if let Some(v) = dialog_buttons(ui, pal, if is_folder { "Create Folder" } else { "Create File" }, false) {
            clicked = Some(v);
        }
    });
    let submit = matches!(clicked, Some(true)) || (clicked.is_none() && enter);
    if submit {
        let name = dlg.name.clone();
        app.new_item = Some(dlg);
        app.submit_new_item(name);
    } else if matches!(clicked, Some(false)) || closed {
        // Cancelled.
    } else {
        app.new_item = Some(dlg);
    }
}

fn show_compress(ctx: &Context, app: &mut FilezApp, pal: &ThemePalette) {
    let Some(mut dlg) = app.compress.take() else { return };
    let cwd = app.active_tab().cwd.clone();
    let parent = util::display_path(&cwd);
    let n = dlg.sources.len();
    let mut clicked: Option<bool> = None;
    let (closed, enter) = modal_shell(ctx, "filez-dialog-compress", pal, 460.0, |ui| {
        ui.label(RichText::new("Compress to ZIP").size(16.5).strong().color(col(pal.text)));
        small_label(
            ui,
            &format!("{n} item{} → ZIP archive in {}", if n == 1 { "" } else { "s" }, if parent.is_empty() { "/" } else { parent.as_str() }),
            pal,
        );
        ui.add_space(8.0);
        field_label(ui, "ARCHIVE NAME", pal);
        let resp = text_field(ui, &mut dlg.name, "archive.zip", pal, egui::Id::new("compress-name-input"), 13.5);
        if dlg.focus {
            resp.request_focus();
            select_leading_chars(ctx, resp.id, util::split_ext(&dlg.name).0.chars().count());
            dlg.focus = false;
        }
        error_line(ui, &dlg.error, pal);
        hint_line(ui, "A .zip extension is added automatically. Compression runs in the background - watch the transfer queue.", pal);
        if let Some(v) = dialog_buttons(ui, pal, "Create Archive", false) {
            clicked = Some(v);
        }
    });
    let submit = matches!(clicked, Some(true)) || (clicked.is_none() && enter);
    if submit {
        let name = dlg.name.clone();
        app.compress = Some(dlg);
        app.submit_compress(name);
    } else if matches!(clicked, Some(false)) || closed {
        // Cancelled.
    } else {
        app.compress = Some(dlg);
    }
}

fn show_save_search(ctx: &Context, app: &mut FilezApp, pal: &ThemePalette) {
    let Some(mut dlg) = app.save_search.take() else { return };
    let mut clicked: Option<bool> = None;
    let (closed, enter) = modal_shell(ctx, "filez-dialog-save-search", pal, 440.0, |ui| {
        ui.label(RichText::new("Save Search").size(16.5).strong().color(col(pal.text)));
        small_label(ui, "Keep this query in the sidebar and the command palette.", pal);
        ui.add_space(8.0);
        field_label(ui, "QUERY", pal);
        Frame::new()
            .fill(col(pal.preview))
            .stroke(Stroke::new(1.0_f32, col(pal.border)))
            .corner_radius(CornerRadius::same(6))
            .inner_margin(Margin::symmetric(8, 5))
            .show(ui, |ui| {
                ui.add(egui::Label::new(RichText::new(&dlg.query).monospace().size(12.0).color(col(pal.text))).truncate());
            });
        ui.add_space(8.0);
        field_label(ui, "NAME", pal);
        let resp = text_field(ui, &mut dlg.name, "e.g. Big videos", pal, egui::Id::new("save-search-name-input"), 13.5);
        if dlg.focus {
            resp.request_focus();
            select_leading_chars(ctx, resp.id, dlg.name.chars().count());
            dlg.focus = false;
        }
        error_line(ui, &dlg.error, pal);
        if let Some(v) = dialog_buttons(ui, pal, "Save Search", false) {
            clicked = Some(v);
        }
    });
    let submit = matches!(clicked, Some(true)) || (clicked.is_none() && enter);
    if submit {
        let name = dlg.name.clone();
        let query = dlg.query.clone();
        app.save_search = Some(dlg);
        app.submit_save_search(name, query);
    } else if matches!(clicked, Some(false)) || closed {
        // Cancelled.
    } else {
        app.save_search = Some(dlg);
    }
}

fn show_conflict(ctx: &Context, app: &mut FilezApp, pal: &ThemePalette) {
    let Some(dlg) = app.conflict.take() else { return };
    let n = dlg.conflicts.len();
    // Some(Some(choice)) = resolved with choice, Some(None) = cancelled.
    let mut decision: Option<Option<ConflictChoice>> = None;
    let (closed, enter) = modal_shell(ctx, "filez-dialog-conflict", pal, 560.0, |ui| {
        ui.horizontal(|ui| {
            let (ir, _) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::hover());
            ui.painter().circle_filled(ir.center(), 14.0, alpha(warn_col(pal.dark), 36));
            ui.painter().text(ir.center(), Align2::CENTER_CENTER, "!", FontId::proportional(16.0), warn_col(pal.dark));
            ui.add_space(4.0);
            ui.label(RichText::new("Items already exist").size(16.0).strong().color(col(pal.text)));
        });
        ui.add_space(6.0);
        let dest = util::display_path(&dlg.dest_dir);
        let verb = match dlg.kind {
            TransferKind::Copy => "copying",
            TransferKind::Move => "moving",
        };
        let message = if dlg.note.is_empty() {
            format!(
                "{n} item{} being {verb} to “{dest}” already exist{} there. Choose what to do for all of them:",
                if n == 1 { "" } else { "s" },
                if n == 1 { "s" } else { "" },
            )
        } else {
            dlg.note.clone()
        };
        ui.add(egui::Label::new(RichText::new(message).size(12.5).color(col(pal.text_secondary))).wrap());
        ui.add_space(8.0);
        let list_h = (n as f32 * 44.0 + 8.0).clamp(60.0, 230.0);
        Frame::new()
            .fill(col(pal.preview))
            .stroke(Stroke::new(1.0_f32, col(pal.border)))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ScrollArea::vertical()
                    .id_salt("conflict-list")
                    .max_height(list_h)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for c in &dlg.conflicts {
                            let name = c
                                .destination
                                .file_name()
                                .map(|x| x.to_string_lossy().to_string())
                                .unwrap_or_else(|| util::display_path(&c.destination));
                            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::hover());
                            let p = ui.painter();
                            let is_dir_row = c.source_is_dir || c.destination_is_dir;
                            let kind_col = preview_ui::kind_color(FileKind::from_name(&name, is_dir_row, false));
                            p.circle_filled(egui::pos2(rect.left() + 14.0, rect.center().y), 5.0, kind_col);
                            p.text(
                                egui::pos2(rect.left() + 28.0, rect.top() + 13.0),
                                Align2::LEFT_CENTER,
                                ui_util::fit_px(&name, (rect.width() - 36.0).max(30.0), 6.8),
                                FontId::proportional(12.5),
                                col(pal.text),
                            );
                            let sub = format!(
                                "New: {} · Existing: {} · Existing modified {}",
                                c.source_label,
                                c.destination_label,
                                util::format_modified(c.destination_modified),
                            );
                            p.text(
                                egui::pos2(rect.left() + 28.0, rect.top() + 31.0),
                                Align2::LEFT_CENTER,
                                ui_util::fit_px(&sub, (rect.width() - 36.0).max(30.0), 5.9),
                                FontId::proportional(10.5),
                                col(pal.text_tertiary),
                            );
                        }
                    });
            });
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if ui_util::subtle_button(ui, "Cancel", pal).clicked() {
                decision = Some(None);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // Keep Both is the highlighted default and what Enter chooses:
                // it never overwrites or drops a file.
                if ui_util::primary_button(ui, "Keep Both", pal).clicked() {
                    decision = Some(Some(ConflictChoice::KeepBoth));
                }
                if ui_util::subtle_button(ui, "Replace", pal).clicked() {
                    decision = Some(Some(ConflictChoice::Replace));
                }
                if ui_util::subtle_button(ui, "Skip Existing", pal).clicked() {
                    decision = Some(Some(ConflictChoice::Skip));
                }
            });
        });
        hint_line(ui, "Keep Both renames the incoming copy (Enter) · Replace overwrites · Skip leaves the existing item untouched.", pal);
    });
    let resolved = match decision {
        Some(v) => Some(v),
        None if closed => Some(None),
        None if enter => Some(Some(ConflictChoice::KeepBoth)),
        None => None,
    };
    if let Some(choice) = resolved {
        app.conflict = Some(dlg);
        app.resolve_conflict(choice);
    } else {
        app.conflict = Some(dlg);
    }
}

// ---------------------------------------------------------------------------
// Toasts
// ---------------------------------------------------------------------------

fn show_toasts(ctx: &Context, app: &FilezApp, pal: &ThemePalette) {
    if app.toasts.is_empty() {
        return;
    }
    egui::Area::new(egui::Id::new("filez-toasts"))
        .anchor(Align2::RIGHT_BOTTOM, vec2(-16.0, -44.0))
        .order(egui::Order::Foreground)
        .interactable(false)
        .show(ctx, |ui| {
            ui.set_max_width(440.0);
            ui.with_layout(Layout::bottom_up(Align::RIGHT), |ui| {
                for t in &app.toasts {
                    let (tone, icon) = match t.kind {
                        ToastKind::Info => (col(pal.accent), UiIcon::Check),
                        ToastKind::Success => (ok_col(pal.dark), UiIcon::Check),
                        ToastKind::Error => (bad_col(pal.dark), UiIcon::Close),
                    };
                    Frame::new()
                        .fill(mix(col(pal.chrome), col(pal.content), 0.25))
                        .stroke(Stroke::new(1.0_f32, col(pal.border)))
                        .corner_radius(CornerRadius::same(9))
                        .inner_margin(Margin::symmetric(11, 8))
                        .shadow(egui::epaint::Shadow {
                            offset: [0, 4],
                            blur: 16,
                            spread: 0,
                            color: Color32::from_black_alpha(70),
                        })
                        .show(ui, |ui| {
                            ui.set_max_width(400.0);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                let (ir, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                                ui.painter().circle_filled(ir.center(), 8.0, alpha(tone, 40));
                                icons::ui_icon(ui.painter(), ir.shrink(3.0), icon, tone);
                                ui.add(
                                    egui::Label::new(RichText::new(&t.text).size(12.5).color(col(pal.text))).wrap(),
                                );
                            });
                        });
                    ui.add_space(6.0);
                }
            });
        });
}

// ---------------------------------------------------------------------------
// Command palette (Ctrl+K)
// ---------------------------------------------------------------------------

enum PalTarget {
    Action(Action),
    SavedSearch(String),
    Workspace(usize),
    Recent(PathBuf),
}

struct PalRow {
    target: PalTarget,
    title: String,
    subtitle: String,
    hint: String,
    tag: &'static str,
    score: i64,
}

fn pal_action(t: &PalTarget) -> Action {
    match t {
        PalTarget::Action(a) => a.clone(),
        PalTarget::SavedSearch(n) => Action::ApplySavedSearch(n.clone()),
        PalTarget::Workspace(i) => Action::OpenWorkspace(*i),
        PalTarget::Recent(p) => Action::GoTo(p.clone()),
    }
}

fn best_score(query: &str, targets: &[&str]) -> Option<i64> {
    if query.is_empty() {
        return Some(0);
    }
    targets.iter().filter_map(|t| util::fuzzy_match(query, t).map(|m| m.score)).max()
}

fn palette_rows(app: &FilezApp, query: &str) -> Vec<PalRow> {
    let q = query.trim();
    let mut rows: Vec<PalRow> = Vec::new();

    for cmd in &app.commands {
        let combined = format!("{} {}", cmd.category, cmd.title);
        if let Some(score) = best_score(q, &[cmd.title, &combined]) {
            rows.push(PalRow {
                target: PalTarget::Action(cmd.action.clone()),
                title: cmd.title.to_string(),
                subtitle: cmd.category.to_string(),
                hint: cmd.hint.clone(),
                tag: cmd.category,
                score: score - 4,
            });
        }
    }
    for s in &app.prefs.saved_searches {
        if let Some(score) = best_score(q, &[&s.name, &s.query]) {
            let sub = format!("Search · {}", s.query);
            rows.push(PalRow {
                target: PalTarget::SavedSearch(s.name.clone()),
                title: format!("Search: {}", s.name),
                subtitle: sub,
                hint: "Enter".into(),
                tag: "Saved",
                score,
            });
        }
    }
    for (i, ws) in app.prefs.workspaces.iter().enumerate() {
        if let Some(score) = best_score(q, &[&ws.name]) {
            rows.push(PalRow {
                target: PalTarget::Workspace(i),
                title: format!("Workspace: {}", ws.name),
                subtitle: format!("{} tab{}", ws.tabs.len(), if ws.tabs.len() == 1 { "" } else { "s" }),
                hint: "Enter".into(),
                tag: "Workspace",
                score,
            });
        }
    }
    let recent_limit = if q.is_empty() { 6 } else { 80 };
    let mut added = 0usize;
    for (path, _) in &app.palette_recent {
        if added >= recent_limit {
            break;
        }
        let shown = util::display_path(path);
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| shown.clone());
        if let Some(score) = best_score(q, &[&shown, &name]) {
            rows.push(PalRow {
                target: PalTarget::Recent(path.clone()),
                title: name,
                subtitle: shown,
                hint: "Enter".into(),
                tag: "Recent",
                score: score - 8,
            });
            added += 1;
        }
    }
    if !q.is_empty() {
        rows.sort_by_key(|a| std::cmp::Reverse(a.score));
        rows.truncate(100);
    }
    rows
}

fn show_palette(ctx: &Context, app: &mut FilezApp, st: &mut PaletteState, pal: &ThemePalette) -> bool {
    let screen = ctx.screen_rect();
    let width = (screen.width() - 80.0).clamp(380.0, 680.0);
    let list_h = (screen.height() * 0.52).clamp(170.0, 440.0);
    let top = (screen.height() * 0.09).max(32.0);

    let rows = palette_rows(app, &st.query);
    if rows.is_empty() {
        st.selected = 0;
    } else if st.selected >= rows.len() {
        st.selected = rows.len() - 1;
    }

    let area = egui::Modal::default_area(egui::Id::new("filez-palette"))
        .anchor(Align2::CENTER_TOP, vec2(0.0, top));
    let mut executed: Option<Action> = None;
    let query_before = st.query.clone();

    let modal = egui::Modal::new(egui::Id::new("filez-palette"))
        .area(area)
        .frame(ui_util::modal_frame(pal))
        .backdrop_color(Color32::from_black_alpha(112))
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 0.0;

            // Search bar.
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let (ir, _) = ui.allocate_exact_size(vec2(22.0, 28.0), Sense::hover());
                icons::ui_icon(ui.painter(), ir.shrink(3.0), UiIcon::Search, col(pal.accent));
                let resp = text_field(ui, &mut st.query, "Search commands, folders, saved searches…", pal, egui::Id::new("palette-query"), 14.5);
                if st.focus {
                    resp.request_focus();
                    st.focus = false;
                }
            });
            ui.add_space(8.0);
            ui_util::hline(ui, pal);
            ui.add_space(4.0);

            if rows.is_empty() {
                ui.add_space(26.0);
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new(format!("No commands or places match “{}”", st.query.trim())).size(13.0).color(col(pal.text_secondary)));
                    ui.add_space(4.0);
                    ui.label(RichText::new("Try a shorter word, or clear the field to browse everything.").size(11.5).color(col(pal.text_tertiary)));
                });
                ui.add_space(26.0);
            } else {
                ScrollArea::vertical()
                    .id_salt("palette-list")
                    .max_height(list_h)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        let w = ui.available_width();
                        for (i, r) in rows.iter().enumerate() {
                            let (rect, resp) = ui.allocate_exact_size(vec2(w, 44.0), Sense::click());
                            let selected = i == st.selected;
                            let p = ui.painter();
                            if selected {
                                p.rect_filled(rect, CornerRadius::same(6), col(pal.selection));
                            } else if resp.hovered() {
                                p.rect_filled(rect, CornerRadius::same(6), col(pal.hover));
                            }
                            let fg = if selected { col(pal.selected_text) } else { col(pal.text) };
                            let fg2 = if selected { alpha(col(pal.selected_text), 210) } else { col(pal.text_secondary) };
                            let fg3 = if selected { alpha(col(pal.selected_text), 190) } else { col(pal.text_tertiary) };

                            // Right side: key hint cap, then category tag.
                            let mut right_x = rect.right() - 10.0;
                            if !r.hint.is_empty() {
                                let galley = p.layout_no_wrap(r.hint.clone(), FontId::monospace(10.5), fg3);
                                let hw = galley.size().x + 14.0;
                                let hrect = egui::Rect::from_min_size(
                                    egui::pos2(rect.right() - 8.0 - hw, rect.center().y - 9.0),
                                    vec2(hw, 18.0),
                                );
                                p.rect_filled(hrect, CornerRadius::same(4), if selected { alpha(col(pal.selected_text), 34) } else { col(pal.chrome) });
                                p.rect_stroke(
                                    hrect,
                                    CornerRadius::same(4),
                                    Stroke::new(1.0_f32, if selected { alpha(col(pal.selected_text), 80) } else { col(pal.border) }),
                                    StrokeKind::Inside,
                                );
                                p.galley(egui::pos2(hrect.left() + 7.0, rect.center().y - galley.size().y * 0.5), galley, fg3);
                                right_x = hrect.left() - 8.0;
                            }
                            {
                                let galley = p.layout_no_wrap(r.tag.to_string(), FontId::proportional(10.0), fg3);
                                let tw = galley.size().x + 12.0;
                                let trect = egui::Rect::from_min_size(
                                    egui::pos2(right_x - tw, rect.center().y - 8.5),
                                    vec2(tw, 17.0),
                                );
                                p.rect_filled(trect, CornerRadius::same(4), if selected { alpha(col(pal.selected_text), 26) } else { alpha(col(pal.text), 13) });
                                p.galley(egui::pos2(trect.left() + 6.0, rect.center().y - galley.size().y * 0.5), galley, fg3);
                                right_x = trect.left() - 8.0;
                            }

                            let room = (right_x - (rect.left() + 12.0)).max(30.0);
                            p.text(
                                egui::pos2(rect.left() + 12.0, rect.top() + 14.0),
                                Align2::LEFT_CENTER,
                                ui_util::fit_px(&r.title, room, 7.2),
                                FontId::proportional(13.0),
                                fg,
                            );
                            if !r.subtitle.is_empty() {
                                p.text(
                                    egui::pos2(rect.left() + 12.0, rect.top() + 31.0),
                                    Align2::LEFT_CENTER,
                                    ui_util::fit_px(&r.subtitle, room, 5.9),
                                    FontId::proportional(11.0),
                                    fg2,
                                );
                            }
                            if selected && st.scroll_to == Some(i) {
                                ui.scroll_to_rect(rect, Some(Align::Center));
                            }
                            if resp.clicked() {
                                executed = Some(pal_action(&r.target));
                            }
                        }
                    });
                st.scroll_to = None;
            }

            ui.add_space(4.0);
            ui_util::hline(ui, pal);
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                ui_util::kbd(ui, "Up / Down", pal);
                ui.label(RichText::new("navigate").size(11.0).color(col(pal.text_tertiary)));
                ui.add_space(6.0);
                ui_util::kbd(ui, "Enter", pal);
                ui.label(RichText::new("run").size(11.0).color(col(pal.text_tertiary)));
                ui.add_space(6.0);
                ui_util::kbd(ui, "Esc", pal);
                ui.label(RichText::new("close").size(11.0).color(col(pal.text_tertiary)));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(format!("{} results", rows.len())).size(11.0).color(col(pal.text_tertiary)));
                });
            });
        });

    let dismissed = modal.should_close();
    if st.query != query_before {
        // The query changed this frame: the filtered list is rebuilt next
        // frame, so jump the highlight back to the best match.
        st.selected = 0;
        st.scroll_to = Some(0);
    }

    // Keyboard navigation (Up/Down move the highlight, Enter runs it).
    let mut moved = false;
    if !rows.is_empty() {
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowDown)) {
            st.selected = (st.selected + 1).min(rows.len() - 1);
            st.scroll_to = Some(st.selected);
            moved = true;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowUp)) {
            st.selected = st.selected.saturating_sub(1);
            st.scroll_to = Some(st.selected);
            moved = true;
        }
        if executed.is_none() && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
            executed = Some(pal_action(&rows[st.selected].target));
        }
    }
    let _ = moved;

    if let Some(action) = executed {
        app.close_overlay();
        app.focus_file_area = true;
        app.act(action);
        return false;
    }
    !dismissed
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

fn settings_tab_bar(ui: &mut Ui, current: SettingsTab, pal: &ThemePalette) -> Option<SettingsTab> {
    let mut picked = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        for tab in SettingsTab::ALL {
            let selected = tab == current;
            let fg = if selected { col(pal.accent_text) } else { col(pal.text) };
            let btn = egui::Button::new(RichText::new(tab.label()).size(12.0).color(fg))
                .fill(if selected { col(pal.accent) } else { col(pal.chrome) })
                .stroke(if selected {
                    Stroke::new(1.0_f32, col(pal.accent))
                } else {
                    Stroke::new(1.0_f32, col(pal.border))
                })
                .corner_radius(CornerRadius::same(7))
                .min_size(vec2(0.0, 28.0));
            if ui.add(btn).clicked() && !selected {
                picked = Some(tab);
            }
        }
    });
    picked
}

fn show_settings(ctx: &Context, app: &mut FilezApp, tab: &mut SettingsTab, pal: &ThemePalette) -> bool {
    let mut close = false;
    let screen = ctx.screen_rect();
    let body_h = (screen.height() - 275.0).clamp(220.0, 560.0);

    let (closed, _enter) = modal_shell(ctx, "filez-settings", pal, 860.0, |ui| {
        overlay_title(ui, "Settings", "Appearance, folders, workspaces, cloud accounts, storage and updates", pal, &mut close);
        ui.add_space(2.0);
        hline(ui, pal);
        if let Some(picked) = settings_tab_bar(ui, *tab, pal) {
            *tab = picked;
            if picked == SettingsTab::DefaultApps {
                app.default_apps.request(None);
            }
        }
        ui.add_space(2.0);
        small_label(ui, tab.description(), pal);
        ui.add_space(4.0);

        ScrollArea::vertical()
            .id_salt("settings-scroll")
            .max_height(body_h)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_width((ui.available_width() - 8.0).max(200.0));

                match *tab {
                    SettingsTab::Appearance => {
                        // ---- Appearance -------------------------------------------
                        ui.horizontal(|ui| {
                            small_label(ui, "Mode", pal);
                            if let Some(a) = segmented(ui, app.prefs.appearance, &AppearancePref::ALL, |a| a.label(), pal) {
                                app.prefs.appearance = a;
                                app.save_prefs();
                            }
                        });
                        ui.add_space(6.0);
                        small_label(ui, "Theme", pal);
                        ui.add_space(4.0);
                        let dark = app.prefs.appearance.is_dark(app.system_dark);
                        let current_theme = app.prefs.theme.clone();
                        let mut chosen_theme: Option<String> = None;
                        let mut items: Vec<(String, String, String)> = Vec::with_capacity(app.catalog.len() + 1);
                        items.push(("system".to_string(), "System".to_string(), "Follows the desktop palette".to_string()));
                        for t in &app.catalog {
                            items.push((t.id.clone(), t.name.clone(), t.comment.clone()));
                        }
                        let avail = ui.available_width().max(200.0);
                        let gap = 8.0_f32;
                        let cols = (((avail + gap) / (250.0 + gap)).floor() as usize).max(1);
                        let card_w = ((avail - gap * (cols as f32 - 1.0)) / cols as f32).max(120.0);
                        let mut idx = 0usize;
                        while idx < items.len() {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = gap;
                                for _ in 0..cols {
                                    if idx >= items.len() {
                                        break;
                                    }
                                    let (id, name, comment) = &items[idx];
                                    idx += 1;
                                    let (rect, resp) = ui.allocate_exact_size(vec2(card_w, 50.0), Sense::click());
                                    let p = ui.painter();
                                    let sel = *id == current_theme;
                                    if sel {
                                        p.rect_filled(rect, CornerRadius::same(8), alpha(col(pal.accent), 28));
                                    } else if resp.hovered() {
                                        p.rect_filled(rect, CornerRadius::same(8), col(pal.hover));
                                    }
                                    p.rect_stroke(
                                        rect,
                                        CornerRadius::same(8),
                                        Stroke::new(if sel { 1.6 } else { 1.0_f32 }, if sel { col(pal.accent) } else { col(pal.border) }),
                                        StrokeKind::Inside,
                                    );
                                    let preview = theme::resolve(id.as_str(), &app.catalog, dark);
                                    let sw = egui::Rect::from_min_size(rect.min + vec2(9.0, 9.0), vec2(32.0, 32.0));
                                    p.rect_filled(sw, CornerRadius::same(6), col(preview.preview));
                                    p.rect_filled(
                                        egui::Rect::from_min_size(egui::pos2(sw.left() + 0.0, sw.top() + 17.0), vec2(32.0, 5.0)),
                                        CornerRadius::ZERO,
                                        col(preview.sidebar),
                                    );
                                    p.rect_filled(
                                        egui::Rect::from_min_size(egui::pos2(sw.left() + 4.0, sw.top() + 24.0), vec2(22.0, 4.0)),
                                        CornerRadius::same(2),
                                        col(preview.accent),
                                    );
                                    p.rect_filled(
                                        egui::Rect::from_min_size(egui::pos2(sw.left() + 17.0, sw.top() + 3.0), vec2(11.0, 3.0)),
                                        CornerRadius::same(2),
                                        col(preview.text),
                                    );
                                    p.rect_stroke(sw, CornerRadius::same(6), Stroke::new(1.0_f32, alpha(col(pal.text), 45)), StrokeKind::Inside);
                                    let tx = sw.right() + 9.0;
                                    let room = (rect.right() - tx - 24.0).max(24.0);
                                    p.text(
                                        egui::pos2(tx, rect.top() + 18.0),
                                        Align2::LEFT_CENTER,
                                        ui_util::fit_px(name, room, 6.9),
                                        FontId::proportional(12.5),
                                        col(pal.text),
                                    );
                                    let sub = if comment.is_empty() { "Theme" } else { comment.as_str() };
                                    p.text(
                                        egui::pos2(tx, rect.top() + 33.0),
                                        Align2::LEFT_CENTER,
                                        ui_util::fit_px(sub, room, 5.8),
                                        FontId::proportional(10.5),
                                        col(pal.text_secondary),
                                    );
                                    if sel {
                                        let cr = egui::Rect::from_center_size(egui::pos2(rect.right() - 15.0, rect.center().y), vec2(14.0, 14.0));
                                        icons::ui_icon(p, cr, UiIcon::Check, col(pal.accent));
                                    }
                                    if resp.clicked() && !sel {
                                        chosen_theme = Some(id.clone());
                                    }
                                }
                            });
                            ui.add_space(6.0);
                        }
                        if let Some(id) = chosen_theme {
                            app.act(Action::SetTheme(id));
                        }
                        ui.horizontal(|ui| {
                            if ui_util::subtle_button(ui, "Reload Themes", pal).clicked() {
                                app.act(Action::ReloadThemes);
                            }
                            hint_line(ui, "Drop JSON themes into the themes folder, then reload.", pal);
                        });

                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            small_label(ui, "Text size", pal);
                            if ui_util::subtle_button(ui, "Smaller", pal).clicked() {
                                app.prefs.font_scale = (app.prefs.font_scale - 0.06).clamp(0.8, 1.4);
                                app.save_prefs();
                            }
                            ui.label(
                                RichText::new(format!("{:.0}%", app.prefs.font_scale * 100.0))
                                    .size(12.0)
                                    .color(col(pal.text)),
                            );
                            if ui_util::subtle_button(ui, "Larger", pal).clicked() {
                                app.prefs.font_scale = (app.prefs.font_scale + 0.06).clamp(0.8, 1.4);
                                app.save_prefs();
                            }
                            if ui_util::subtle_button(ui, "Reset", pal).clicked() {
                                app.prefs.font_scale = 1.0;
                                app.save_prefs();
                            }
                        });

                    }
                    SettingsTab::FoldersViews => {
                        ui.horizontal(|ui| {
                            small_label(ui, "Default view", pal);
                            if let Some(v) = segmented(ui, app.prefs.view, &ViewMode::ALL, |v| v.label(), pal) {
                                app.prefs.view = v;
                                app.save_prefs();
                            }
                        });
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            small_label(ui, "Row density", pal);
                            if let Some(d) = segmented(ui, app.prefs.row_density, &RowDensity::ALL, |d| d.label(), pal) {
                                app.prefs.row_density = d;
                                app.save_prefs();
                            }
                        });
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            small_label(ui, "Icon size", pal);
                            let resp = ui.add(egui::Slider::new(&mut app.prefs.icon_size, 48..=256).suffix(" px"));
                            if resp.changed() {
                                app.prefs.icon_size = app.prefs.icon_size.clamp(48, 256);
                                app.save_prefs();
                            }
                        });
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            small_label(ui, "Default sort", pal);
                            let mut key = app.prefs.default_sort.key;
                            egui::ComboBox::from_id_salt("settings-sort-key")
                                .selected_text(key.label())
                                .width(160.0)
                                .show_ui(ui, |ui| {
                                    for k in SortKey::ALL {
                                        if k != SortKey::Relevance {
                                            ui.selectable_value(&mut key, k, k.label());
                                        }
                                    }
                                });
                            let mut desc = app.prefs.default_sort.descending;
                            let mut changed = false;
                            if key != app.prefs.default_sort.key {
                                app.prefs.default_sort.key = key;
                                changed = true;
                            }
                            if ui.checkbox(&mut desc, RichText::new("Descending").size(12.0).color(col(pal.text))).changed() {
                                app.prefs.default_sort.descending = desc;
                                changed = true;
                            }
                            if changed {
                                app.save_prefs();
                                for p in 0..2 {
                                    for t in 0..app.panes[p].tabs.len() {
                                        app.resort_tab(p, t);
                                    }
                                }
                            }
                        });
                        ui.add_space(6.0);
                        if check_row(ui, app.prefs.hidden_files, "Show hidden files", "Dotfiles and hidden folders", pal) {
                            app.act(Action::ToggleHidden);
                        }
                        if check_row(ui, app.prefs.folder_sizes, "Measure folder sizes", "Totals folders in the background", pal) {
                            app.act(Action::ToggleFolderSizes);
                        }
                        if check_row(ui, app.prefs.folders_first, "Keep folders on top", "Sort folders before files", pal) {
                            app.prefs.folders_first = !app.prefs.folders_first;
                            app.prefs.default_sort.folders_first = app.prefs.folders_first;
                            app.save_prefs();
                            for p in 0..2 {
                                for t in 0..app.panes[p].tabs.len() {
                                    app.resort_tab(p, t);
                                }
                            }
                        }
                        if check_row(ui, app.prefs.verify_copies, "Verify copies", "Re-read written files after copying", pal) {
                            app.act(Action::ToggleVerify);
                        }
                        if check_row(ui, app.prefs.show_git, "Show git badges", "Mark changed files in repositories", pal) {
                            app.act(Action::ToggleGit);
                        }

                    }
                    SettingsTab::DefaultApps => {
                        default_apps_settings(ui, app, pal);
                    }
                    SettingsTab::Workspaces => {
                        let workspaces = app.prefs.workspaces.clone();
                        ui.horizontal(|ui| {
                            if ui_util::subtle_button(ui, "Save Current Workspace", pal).clicked() {
                                app.act(Action::SaveWorkspace);
                            }
                            hint_line(ui, "Captures open tabs, active tab and dual-pane state.", pal);
                        });
                        ui.add_space(4.0);
                        if workspaces.is_empty() {
                            hint_line(ui, "No saved workspaces yet.", pal);
                        } else {
                            for (i, ws) in workspaces.iter().enumerate() {
                                Frame::new()
                                    .fill(mix(col(pal.preview), col(pal.chrome), 0.45))
                                    .stroke(Stroke::new(1.0_f32, col(pal.border)))
                                    .corner_radius(CornerRadius::same(7))
                                    .inner_margin(Margin::symmetric(10, 6))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.vertical(|ui| {
                                                ui.label(RichText::new(&ws.name).size(12.5).strong().color(col(pal.text)));
                                                let first = ws.tabs.first().map(|p| util::display_path(p)).unwrap_or_default();
                                                let meta = format!(
                                                    "{} tab{} · {}{}",
                                                    ws.tabs.len(),
                                                    if ws.tabs.len() == 1 { "" } else { "s" },
                                                    first,
                                                    if ws.dual_pane { " · dual pane" } else { "" },
                                                );
                                                ui.add(egui::Label::new(RichText::new(meta).size(10.5).color(col(pal.text_tertiary))).truncate());
                                            });
                                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                                if ui_util::subtle_button(ui, "Delete", pal).clicked() {
                                                    app.act(Action::DeleteWorkspace(i));
                                                }
                                                if ui_util::subtle_button(ui, "Open", pal).clicked() {
                                                    app.act(Action::OpenWorkspace(i));
                                                }
                                            });
                                        });
                                    });
                                ui.add_space(4.0);
                            }
                        }

                    }
                    SettingsTab::CloudAccounts => {
                        if !filez_core::cloud::rclone_available() {
                            hint_line(ui, "rclone is not installed or is unavailable in PATH.", pal);
                            hint_line(ui, "Install rclone, configure a remote, then reopen Settings.", pal);
                        } else {
                            let remotes = filez_core::cloud::configured_remotes().unwrap_or_default();
                            if remotes.is_empty() {
                                hint_line(ui, "rclone is available, but no configured remotes were found.", pal);
                                hint_line(ui, "Run `rclone config` once, then reopen Settings.", pal);
                            } else {
                                ui.horizontal_wrapped(|ui| {
                                    for remote in &remotes {
                                        let provider = remote.provider.as_deref().unwrap_or("configured remote");
                                        let already = app.prefs.cloud_accounts.iter().any(|a| a.remote_name == remote.name);
                                        if ui_util::subtle_button(ui, &format!("+ {} ({provider})", remote.name), pal).clicked() && !already {
                                            let provider_kind = provider.to_lowercase();
                                            let provider = if provider_kind.contains("google") && provider_kind.contains("drive") {
                                                "google_drive"
                                            } else if provider_kind.contains("google") {
                                                "google_cloud_storage"
                                            } else if provider_kind.contains("mega") {
                                                "mega"
                                            } else if provider_kind.contains("zoho") {
                                                "zoho_workdrive"
                                            } else {
                                                "google_drive"
                                            };
                                            let id = format!("cloud-{}", remote.name);
                                            let account = filez_core::prefs::CloudAccount {
                                                id,
                                                display_name: remote.name.clone(),
                                                provider: provider.into(),
                                                remote_name: remote.name.clone(),
                                                root_location: None,
                                            };
                                            let _ = app.prefs.upsert_cloud_account(account);
                                            app.save_prefs();
                                        }
                                    }
                                });
                            }

                            let accounts = app.prefs.cloud_accounts.clone();
                            if accounts.is_empty() {
                                hint_line(ui, "No cloud accounts have been added to FileZ yet.", pal);
                            } else {
                                for account in accounts {
                                    Frame::new()
                                        .fill(mix(col(pal.preview), col(pal.chrome), 0.45))
                                        .stroke(Stroke::new(1.0_f32, col(pal.border)))
                                        .corner_radius(CornerRadius::same(7))
                                        .inner_margin(Margin::symmetric(10, 6))
                                        .show(ui, |ui| {
                                            ui.horizontal(|ui| {
                                                ui.vertical(|ui| {
                                                    ui.label(RichText::new(&account.display_name).size(12.5).strong().color(col(pal.text)));
                                                    let status = if app.cloud_mounts.is_mounted(&account.remote_name) { "Connected" } else { "Not mounted" };
                                                    ui.label(RichText::new(format!("{} · {} · {}", account.provider, account.remote_name, status)).size(10.5).color(col(pal.text_secondary)));
                                                });
                                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                                    if ui_util::subtle_button(ui, "Remove", pal).clicked() {
                                                        let _ = app.disconnect_cloud_account(&account);
                                                        app.prefs.remove_cloud_account(&account.id);
                                                        app.save_prefs();
                                                    }
                                                    if app.cloud_mounts.is_mounted(&account.remote_name) {
                                                        if ui_util::subtle_button(ui, "Disconnect", pal).clicked() {
                                                            let _ = app.disconnect_cloud_account(&account);
                                                        }
                                                        if ui_util::subtle_button(ui, "Open", pal).clicked() {
                                                            match app.connect_cloud_account(&account) {
                                                                Ok(path) => app.act(Action::GoTo(path)),
                                                                Err(err) => app.push_toast(format!("Couldn’t open cloud account: {err}"), ToastKind::Error),
                                                            }
                                                        }
                                                    } else if ui_util::subtle_button(ui, "Connect", pal).clicked() {
                                                        match app.connect_cloud_account(&account) {
                                                            Ok(path) => app.act(Action::GoTo(path)),
                                                            Err(err) => app.push_toast(format!("Couldn’t mount cloud account: {err}"), ToastKind::Error),
                                                        }
                                                    }
                                                });
                                            });
                                        });
                                    ui.add_space(4.0);
                                }
                            }
                        }

                    }
                    SettingsTab::StorageMaintenance => {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                            if ui_util::subtle_button(ui, "Clear Thumbnail Cache", pal).clicked() {
                                app.act(Action::ClearThumbs);
                            }
                            if ui_util::subtle_button(ui, "Clear Recent Folders", pal).clicked() {
                                app.act(Action::ClearRecentFolders);
                            }
                            if ui_util::subtle_button(ui, "Clear Operation History…", pal).clicked() {
                                app.act(Action::ClearHistory);
                            }
                            if ui_util::subtle_button(ui, "Rebuild Search Index", pal).clicked() {
                                app.act(Action::RebuildIndex);
                            }
                            if ui_util::subtle_button(ui, "Open Trash", pal).clicked() {
                                app.act(Action::OpenTrash);
                            }
                            if ui_util::subtle_button(ui, "Find Duplicate Files…", pal).clicked() {
                                app.act(Action::FindDuplicates);
                            }
                        });
                        ui.add_space(8.0);

                    }
                    SettingsTab::AboutUpdates => {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(format!("FileZ Manager {}", env!("CARGO_PKG_VERSION"))).size(12.5).strong().color(col(pal.text)));
                            if ui_util::subtle_button(ui, "Open GitLab", pal).clicked() {
                                let _ = open::that("https://gitlab.com/lzzed07/filez-manager");
                            }
                            if ui_util::subtle_button(ui, "Check for Updates", pal).clicked() {
                                app.check_for_updates();
                            }
                        });

                        match &app.update_status {
                            Some(Ok(None)) => hint_line(ui, "You are running the latest release.", pal),
                            Some(Ok(Some(info))) => {
                                let info = info.clone();
                                hint_line(ui, &format!("Update available: {}", info.latest), pal);
                                let downloading = app.update_downloading;
                                ui.horizontal(|ui| {
                                    if ui_util::subtle_button(ui, "Open Release", pal).clicked() {
                                        let _ = open::that(&info.release_url);
                                    }
                                    if !downloading && ui_util::subtle_button(ui, "Download AppImage", pal).clicked() {
                                        app.download_update(info.clone());
                                    }
                                });
                                if downloading {
                                    hint_line(ui, "Downloading AppImage…", pal);
                                }
                            }
                            Some(Err(err)) if err == "Checking…" => hint_line(ui, "Checking GitLab for a newer release…", pal),
                            Some(Err(err)) => hint_line(ui, err, pal),
                            None => hint_line(ui, "Updates are available for AppImage builds.", pal),
                        }

                        ui.add(
                            egui::Label::new(
                                RichText::new(format!(
                                    "settings: {} · themes: {}",
                                    util::display_path(&app.paths.config_dir),
                                    util::display_path(&app.paths.themes_dir()),
                                ))
                                .size(10.5)
                                .color(col(pal.text_tertiary)),
                            )
                            .wrap(),
                        );
                    }
                }
            });

        ui.add_space(6.0);
        hline(ui, pal);
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui_util::primary_button(ui, "Done", pal).clicked() {
                    close = true;
                }
            });
        });
    });
    !(close || closed)
}

// ---------------------------------------------------------------------------
// Keyboard shortcuts cheat sheet (F1)
// ---------------------------------------------------------------------------

fn shortcuts_group(ui: &mut Ui, title: &str, rows: &[(String, String)], pal: &ThemePalette) {
    ui_util::section_title(ui, title, pal);
    Frame::new()
        .fill(mix(col(pal.preview), col(pal.chrome), 0.45))
        .stroke(Stroke::new(1.0_f32, col(pal.border)))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            for (i, (label, keys)) in rows.iter().enumerate() {
                if i > 0 {
                    ui.add_space(4.0);
                }
                ui.horizontal(|ui| {
                    let key_w = 190.0_f32.min(ui.available_width() * 0.5);
                    let label_w = (ui.available_width() - key_w - 8.0).max(40.0);
                    ui.allocate_ui_with_layout(vec2(label_w, 20.0), Layout::left_to_right(Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new(label).size(12.0).color(col(pal.text))).truncate());
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let parts: Vec<&str> = keys.split('+').filter(|s| !s.is_empty()).collect();
                        for part in parts.iter().rev() {
                            ui_util::kbd(ui, part, pal);
                        }
                    });
                });
            }
        });
}

fn show_shortcuts(ctx: &Context, app: &mut FilezApp, pal: &ThemePalette) -> bool {
    let _ = app;
    let mut close = false;
    let screen = ctx.screen_rect();
    let body_h = (screen.height() - 230.0).clamp(240.0, 600.0);
    let defs = command_defs();
    let cats = ["File", "Edit", "Navigate", "View", "Search", "Tools", "Window", "Workspaces"];
    let m = primary_mod();

    let essentials: Vec<(String, String)> = vec![
        ("Open selected / enter folder".into(), "Enter".into()),
        ("Quick Look".into(), "Space".into()),
        ("Command palette".into(), format!("{m}+K")),
        ("Go to folder by path".into(), format!("{m}+L")),
        ("Rename selected".into(), "F2".into()),
        ("Batch rename…".into(), "Shift+F2".into()),
        ("Move to Trash".into(), "Delete".into()),
        ("Delete permanently…".into(), "Shift+Delete".into()),
        ("Search".into(), format!("{m}+F")),
        ("Dismiss overlay / clear search".into(), "Esc".into()),
    ];

    let (closed, _enter) = modal_shell(ctx, "filez-shortcuts", pal, 780.0, |ui| {
        overlay_title(
            ui,
            "Keyboard Shortcuts",
            "FileZ Manager is built to be driven from the keyboard — releases feel instant, no mouse required.",
            pal,
            &mut close,
        );
        ui.add_space(2.0);
        hline(ui, pal);

        ScrollArea::vertical()
            .id_salt("shortcuts-scroll")
            .max_height(body_h)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_width((ui.available_width() - 8.0).max(200.0));
                shortcuts_group(ui, "Essentials", &essentials, pal);
                for cat in cats {
                    let rows: Vec<(String, String)> = defs
                        .iter()
                        .filter(|d| d.category == cat && !d.hint.is_empty())
                        .map(|d| (d.title.to_string(), d.hint.clone()))
                        .collect();
                    if rows.is_empty() {
                        continue;
                    }
                    shortcuts_group(ui, cat, &rows, pal);
                }
                ui.add_space(6.0);
            });

        ui.add_space(6.0);
        hline(ui, pal);
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui_util::primary_button(ui, "Done", pal).clicked() {
                    close = true;
                }
            });
        });
    });
    !(close || closed)
}

// ---------------------------------------------------------------------------
// Transfer queue
// ---------------------------------------------------------------------------

fn state_tone(state: &filez_core::ops::TransferState, pal: &ThemePalette) -> Color32 {
    use filez_core::ops::TransferState as TS;
    match state {
        TS::Queued => col(pal.text_secondary),
        TS::Running => col(pal.accent),
        TS::Paused => warn_col(pal.dark),
        TS::Completed => ok_col(pal.dark),
        TS::Failed(_) => bad_col(pal.dark),
        TS::Cancelled => col(pal.text_tertiary),
    }
}

fn show_queue(ctx: &Context, app: &mut FilezApp, pal: &ThemePalette) -> bool {
    use filez_core::ops::TransferState as TS;
    let mut close = false;
    let screen = ctx.screen_rect();
    let body_h = (screen.height() - 250.0).clamp(180.0, 560.0);
    let jobs = app.transfers.jobs();
    let active = app.transfers.active_count();

    let (closed, _enter) = modal_shell(ctx, "filez-queue", pal, 650.0, |ui| {
        overlay_title(
            ui,
            "Transfer Queue",
            &format!(
                "{} active · {} job{} total · copy and move operations run in the background",
                active,
                jobs.len(),
                if jobs.len() == 1 { "" } else { "s" },
            ),
            pal,
            &mut close,
        );
        ui.add_space(2.0);
        hline(ui, pal);

        if jobs.is_empty() {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                let (ir, _) = ui.allocate_exact_size(vec2(44.0, 44.0), Sense::hover());
                ui.painter().circle_filled(ir.center(), 22.0, alpha(col(pal.accent), 26));
                icons::ui_icon(ui.painter(), ir.shrink(10.0), UiIcon::Sort, col(pal.accent));
                ui.add_space(8.0);
                ui.label(RichText::new("No transfers yet").size(14.0).strong().color(col(pal.text)));
                ui.add_space(3.0);
                ui.label(
                    RichText::new("Copy, move or extract files and their progress shows up here.")
                        .size(11.5)
                        .color(col(pal.text_tertiary)),
                );
            });
            ui.add_space(40.0);
        } else {
            ScrollArea::vertical()
                .id_salt("queue-scroll")
                .max_height(body_h)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.set_width((ui.available_width() - 8.0).max(200.0));
                    for job in &jobs {
                        let tone = state_tone(&job.state, pal);
                        Frame::new()
                            .fill(mix(col(pal.preview), col(pal.chrome), 0.45))
                            .stroke(Stroke::new(1.0_f32, col(pal.border)))
                            .corner_radius(CornerRadius::same(9))
                            .inner_margin(Margin::symmetric(12, 9))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(job.summary()).size(12.5).strong().color(col(pal.text)));
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        badge(ui, &job.state.label(), tone, alpha(tone, 28));
                                    });
                                });
                                ui.add_space(4.0);
                                if !job.current_file.is_empty() && matches!(job.state, TS::Running | TS::Paused) {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(format!("Current: {}", job.current_file))
                                                .size(10.5)
                                                .color(col(pal.text_tertiary)),
                                        )
                                        .truncate(),
                                    );
                                }
                                if let TS::Failed(errors) = &job.state {
                                    for e in errors.iter().take(4) {
                                        ui.add(
                                            egui::Label::new(RichText::new(format!("• {e}")).size(10.5).color(bad_col(pal.dark))).wrap(),
                                        );
                                    }
                                }
                                ui.add_space(5.0);
                                ui_util::progress_bar(ui, job.fraction(), pal, 6.0);
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    let meta = if job.bytes_total > 0 {
                                        format!(
                                            "{} / {} · {:.0}% · {}/{} files",
                                            util::human_size(job.bytes_done),
                                            util::human_size(job.bytes_total),
                                            job.fraction() * 100.0,
                                            job.files_done,
                                            job.files_total,
                                        )
                                    } else {
                                        format!("{}/{} files", job.files_done, job.files_total)
                                    };
                                    ui.label(RichText::new(meta).size(10.5).color(col(pal.text_secondary)));
                                    if job.verify {
                                        ui.label(RichText::new("· verify").size(10.5).color(col(pal.text_tertiary)));
                                    }
                                    ui.label(
                                        RichText::new(format!("· {}", job.conflict.label()))
                                            .size(10.5)
                                            .color(col(pal.text_tertiary)),
                                    );
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        match job.state {
                                            TS::Queued | TS::Running | TS::Paused => {
                                                if ui_util::subtle_button(ui, "Cancel", pal).clicked() {
                                                    app.transfers.cancel(job.id);
                                                    app.push_toast("Transfer cancelled", ToastKind::Info);
                                                }
                                                if matches!(job.state, TS::Paused) {
                                                    if ui_util::primary_button(ui, "Resume", pal).clicked() {
                                                        app.transfers.resume(job.id);
                                                    }
                                                } else if ui_util::subtle_button(ui, "Pause", pal).clicked() {
                                                    app.transfers.pause(job.id);
                                                }
                                            }
                                            _ => {}
                                        }
                                    });
                                });
                            });
                        ui.add_space(6.0);
                    }
                });
        }

        ui.add_space(6.0);
        hline(ui, pal);
        ui.horizontal(|ui| {
            if ui_util::subtle_button(ui, "Clear Finished", pal).clicked() {
                app.transfers.clear_finished();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui_util::primary_button(ui, "Done", pal).clicked() {
                    close = true;
                }
            });
        });
    });
    !(close || closed)
}

// ---------------------------------------------------------------------------
// Operation history
// ---------------------------------------------------------------------------

fn show_history(ctx: &Context, app: &mut FilezApp, pal: &ThemePalette) -> bool {
    let mut close = false;
    let screen = ctx.screen_rect();
    let body_h = (screen.height() - 250.0).clamp(180.0, 560.0);
    let entries: Vec<filez_core::history::HistoryEntry> = app.log.entries_newest_first().cloned().collect();
    let can_undo = app.log.can_undo();

    let (closed, _enter) = modal_shell(ctx, "filez-history", pal, 650.0, |ui| {
        overlay_title(
            ui,
            "Operation History",
            "Undoable file operations, newest first. Snapshots are kept on disk.",
            pal,
            &mut close,
        );
        ui.add_space(2.0);
        hline(ui, pal);

        if entries.is_empty() {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("Nothing here yet").size(14.0).strong().color(col(pal.text)));
                ui.add_space(3.0);
                ui.label(
                    RichText::new("Trash, rename, copy, move, duplicate and new-file operations will be listed here.")
                        .size(11.5)
                        .color(col(pal.text_tertiary)),
                );
            });
            ui.add_space(40.0);
        } else {
            ScrollArea::vertical()
                .id_salt("history-scroll")
                .max_height(body_h)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.set_width((ui.available_width() - 8.0).max(200.0));
                    for (i, e) in entries.iter().enumerate() {
                        let row_h = 46.0;
                        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::hover());
                        let p = ui.painter();
                        if i % 2 == 0 {
                            p.rect_filled(rect, CornerRadius::same(6), alpha(col(pal.preview), 120));
                        }
                        if resp.hovered() {
                            p.rect_filled(rect, CornerRadius::same(6), col(pal.hover));
                        }
                        let dot_col = if e.undone {
                            col(pal.text_tertiary)
                        } else if i == 0 {
                            col(pal.accent)
                        } else {
                            alpha(col(pal.accent), 170)
                        };
                        p.circle_filled(egui::pos2(rect.left() + 14.0, rect.center().y), 4.0, dot_col);
                        let desc_col = if e.undone { col(pal.text_tertiary) } else { col(pal.text) };
                        p.text(
                            egui::pos2(rect.left() + 28.0, rect.top() + 15.0),
                            Align2::LEFT_CENTER,
                            ui_util::fit_px(&e.description, (rect.width() - 120.0).max(60.0), 6.8),
                            FontId::proportional(12.5),
                            desc_col,
                        );
                        let when = util::format_full_time(Some(util::from_unix_secs(e.timestamp)));
                        p.text(
                            egui::pos2(rect.left() + 28.0, rect.top() + 32.0),
                            Align2::LEFT_CENTER,
                            format!("#{} · {}", e.id, when),
                            FontId::proportional(10.5),
                            col(pal.text_tertiary),
                        );
                        if e.undone {
                            let tcol = col(pal.text_tertiary);
                            let g = p.layout_no_wrap("Undone".to_string(), FontId::proportional(10.0), tcol);
                            let w = g.size().x + 12.0;
                            let cr = egui::Rect::from_min_size(
                                egui::pos2(rect.right() - 10.0 - w, rect.center().y - 8.5),
                                vec2(w, 17.0),
                            );
                            p.rect_filled(cr, CornerRadius::same(4), alpha(col(pal.text), 20));
                            p.galley(egui::pos2(cr.left() + 6.0, cr.center().y - g.size().y * 0.5), g, tcol);
                        }
                    }
                });
        }

        ui.add_space(6.0);
        hline(ui, pal);
        ui.horizontal(|ui| {
            if !can_undo {
                ui.add_enabled_ui(false, |ui| {
                    ui_util::subtle_button(ui, "Undo Last", pal);
                });
            } else if ui_util::subtle_button(ui, "Undo Last", pal).clicked() {
                app.act(Action::Undo);
            }
            if !entries.is_empty() && ui_util::subtle_button(ui, "Clear History…", pal).clicked() {
                app.act(Action::ClearHistory);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui_util::primary_button(ui, "Done", pal).clicked() {
                    close = true;
                }
            });
        });
    });
    !(close || closed)
}

// ---------------------------------------------------------------------------
// Trash
// ---------------------------------------------------------------------------

fn show_trash(ctx: &Context, app: &mut FilezApp, st: &mut TrashState, pal: &ThemePalette) -> bool {
    let mut close = false;
    let screen = ctx.screen_rect();
    let body_h = (screen.height() - 310.0).clamp(160.0, 540.0);
    let mut restore_now: Option<Vec<String>> = None;
    let mut purge_now: Option<Vec<String>> = None;
    let mut empty_now = false;

    let n = st.items.len();
    let sel_count = st.selected.len();
    let total_size: u64 = st.items.iter().filter(|i| st.selected.contains(&i.id)).map(|i| i.size).sum();

    let (closed, _enter) = modal_shell(ctx, "filez-trash", pal, 700.0, |ui| {
        overlay_title(
            ui,
            "Trash",
            &format!(
                "{} item{} · Freedesktop trash · {}",
                n,
                if n == 1 { "" } else { "s" },
                if n == 0 {
                    "nothing to recover".to_string()
                } else {
                    format!("{} total", util::human_size(st.items.iter().map(|i| i.size).sum()))
                },
            ),
            pal,
            &mut close,
        );
        ui.add_space(2.0);
        hline(ui, pal);

        ui.horizontal(|ui| {
            ui.add_enabled_ui(sel_count > 0, |ui| {
                if ui_util::subtle_button(ui, &format!("Restore Selected ({sel_count})"), pal).clicked() {
                    restore_now = Some(st.selected.iter().cloned().collect());
                }
                if ui_util::danger_button(ui, &format!("Delete Selected ({sel_count})")).clicked() {
                    purge_now = Some(st.selected.iter().cloned().collect());
                }
            });
            if n > 0 {
                if ui_util::subtle_button(ui, "Select All", pal).clicked() {
                    if sel_count == n {
                        st.selected.clear();
                    } else {
                        st.selected = st.items.iter().map(|i| i.id.clone()).collect();
                    }
                }
                if ui_util::subtle_button(ui, "Empty Trash…", pal).clicked() {
                    empty_now = true;
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui_util::subtle_button(ui, "Refresh", pal).clicked() {
                    st.items = app.trash.list();
                    let ids: std::collections::HashSet<String> = st.items.iter().map(|i| i.id.clone()).collect();
                    st.selected.retain(|id| ids.contains(id));
                }
                if sel_count > 0 {
                    ui.label(RichText::new(format!("{} selected", util::human_size(total_size))).size(10.5).color(col(pal.text_tertiary)));
                }
            });
        });
        ui.add_space(6.0);

        if st.items.is_empty() {
            ui.add_space(44.0);
            ui.vertical_centered(|ui| {
                let (ir, _) = ui.allocate_exact_size(vec2(46.0, 46.0), Sense::hover());
                ui.painter().circle_filled(ir.center(), 23.0, alpha(col(pal.accent), 24));
                icons::ui_icon(ui.painter(), ir.shrink(11.0), UiIcon::Trash, col(pal.accent));
                ui.add_space(8.0);
                ui.label(RichText::new("Trash is empty").size(14.0).strong().color(col(pal.text)));
                ui.add_space(3.0);
                ui.label(
                    RichText::new("Items you move to Trash are kept here until you empty it, so they stay recoverable.")
                        .size(11.5)
                        .color(col(pal.text_tertiary)),
                );
            });
            ui.add_space(44.0);
        } else {
            ScrollArea::vertical()
                .id_salt("trash-scroll")
                .max_height(body_h)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.set_width((ui.available_width() - 8.0).max(200.0));
                    let w = ui.available_width();
                    for item in &st.items {
                        let checked = st.selected.contains(&item.id);
                        let (rect, resp) = ui.allocate_exact_size(vec2(w, 44.0), Sense::click());
                        let p = ui.painter();
                        if checked {
                            p.rect_filled(rect, CornerRadius::same(6), alpha(col(pal.selection), 140));
                        } else if resp.hovered() {
                            p.rect_filled(rect, CornerRadius::same(6), col(pal.hover));
                        }
                        // Checkbox
                        let cb = egui::Rect::from_center_size(egui::pos2(rect.left() + 16.0, rect.center().y), vec2(14.0, 14.0));
                        p.rect_filled(cb, CornerRadius::same(3), if checked { col(pal.accent) } else { col(pal.preview) });
                        p.rect_stroke(
                            cb,
                            CornerRadius::same(3),
                            Stroke::new(1.0_f32, if checked { col(pal.accent) } else { col(pal.border) }),
                            StrokeKind::Inside,
                        );
                        if checked {
                            icons::ui_icon(p, cb.shrink(2.5), UiIcon::Check, col(pal.accent_text));
                        }
                        let kind = FileKind::from_name(&item.name, item.is_dir, false);
                        p.circle_filled(egui::pos2(rect.left() + 36.0, rect.center().y), 4.5, preview_ui::kind_color(kind));
                        let room = (rect.width() - 230.0).max(60.0);
                        p.text(
                            egui::pos2(rect.left() + 48.0, rect.top() + 15.0),
                            Align2::LEFT_CENTER,
                            ui_util::fit_px(&item.name, room, 6.9),
                            FontId::proportional(12.5),
                            col(pal.text),
                        );
                        let orig = format!("from {}", util::display_path(&item.original_path));
                        p.text(
                            egui::pos2(rect.left() + 48.0, rect.top() + 32.0),
                            Align2::LEFT_CENTER,
                            ui_util::fit_px(&orig, room, 5.9),
                            FontId::proportional(10.5),
                            col(pal.text_tertiary),
                        );
                        let size_text = if item.is_dir { "Folder".to_string() } else { util::human_size(item.size) };
                        p.text(
                            egui::pos2(rect.right() - 10.0, rect.top() + 15.0),
                            Align2::RIGHT_CENTER,
                            size_text,
                            FontId::proportional(11.0),
                            col(pal.text_secondary),
                        );
                        p.text(
                            egui::pos2(rect.right() - 10.0, rect.top() + 32.0),
                            Align2::RIGHT_CENTER,
                            util::format_full_time(Some(item.deleted_at)),
                            FontId::proportional(10.0),
                            col(pal.text_tertiary),
                        );
                        if resp.clicked() {
                            if checked {
                                st.selected.remove(&item.id);
                            } else {
                                st.selected.insert(item.id.clone());
                            }
                        }
                    }
                });
        }

        ui.add_space(6.0);
        hline(ui, pal);
        ui.horizontal(|ui| {
            hint_line(ui, "Restored items return to their original folders. Deleting here is permanent.", pal);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui_util::primary_button(ui, "Done", pal).clicked() {
                    close = true;
                }
            });
        });
    });

    // Resolve actions after the modal borrow released.
    if let Some(ids) = restore_now {
        let mut restored: Vec<PathBuf> = Vec::new();
        let mut errors: Vec<String> = Vec::new();
        for id in &ids {
            match app.trash.restore(id) {
                Ok(path) => restored.push(path),
                Err(e) => errors.push(e.to_string()),
            }
        }
        // The overlay is temporarily taken out of `app.overlay` while it is
        // being drawn, so refresh this state directly instead of calling
        // `App::refresh_trash_overlay` (which would find no overlay and do
        // nothing, leaving the restored item listed here).
        let items = app.trash.list();
        let ids: std::collections::HashSet<String> = items.iter().map(|i| i.id.clone()).collect();
        st.selected.retain(|id| ids.contains(id));
        st.items = items;
        if !restored.is_empty() {
            app.refresh_parents_of(&restored);
            let n = restored.len();
            app.push_toast(format!("Restored {n} item{}", if n == 1 { "" } else { "s" }), ToastKind::Success);
        }
        for e in errors {
            app.push_toast(format!("Couldn’t restore: {e}"), ToastKind::Error);
        }
    }
    if let Some(ids) = purge_now {
        let names: Vec<String> = ids
            .iter()
            .map(|id| {
                st.items
                    .iter()
                    .find(|i| &i.id == id)
                    .map(|i| i.name.clone())
                    .unwrap_or_else(|| id.clone())
            })
            .collect();
        let shown = if names.len() <= 3 {
            names.join(", ")
        } else {
            format!("{}, {} and {} more", names[0], names[1], names.len() - 2)
        };
        let action = if ids.len() == 1 {
            ConfirmAction::PurgeTrash(ids[0].clone())
        } else {
            ConfirmAction::PurgeTrashMany(ids.clone())
        };
        app.confirm = Some(ConfirmDialog {
            title: "Delete Permanently".into(),
            message: format!(
                "Permanently delete {} item{} from Trash ({shown})? This cannot be undone.",
                ids.len(),
                if ids.len() == 1 { "" } else { "s" },
            ),
            confirm_label: "Delete Permanently".into(),
            danger: true,
            action,
        });
    }
    if empty_now {
        app.confirm = Some(ConfirmDialog {
            title: "Empty Trash".into(),
            message: format!(
                "Permanently delete all {} item{} in Trash? This cannot be undone.",
                st.items.len(),
                if st.items.len() == 1 { "" } else { "s" },
            ),
            confirm_label: "Empty Trash".into(),
            danger: true,
            action: ConfirmAction::EmptyTrash,
        });
    }
    !(close || closed)
}

// ---------------------------------------------------------------------------
// Batch rename
// ---------------------------------------------------------------------------

fn show_batch_rename(ctx: &Context, app: &mut FilezApp, st: &mut BatchRenameState, pal: &ThemePalette) -> bool {
    let mut close = false;
    let screen = ctx.screen_rect();
    let preview_h = (screen.height() * 0.3).clamp(120.0, 280.0);
    let plan = batch_rename::plan_renames(&st.paths, &st.options);
    let applyable = plan.applyable_count();
    let has_conflicts = plan.has_conflicts();
    let mut apply_now = false;
    let mut can_apply = false;

    let (closed, enter) = modal_shell(ctx, "filez-batch-rename", pal, 780.0, |ui| {
        overlay_title(
            ui,
            "Batch Rename",
            &format!(
                "{} item{} · live preview updates as you type · {} ready to rename",
                st.paths.len(),
                if st.paths.len() == 1 { "" } else { "s" },
                applyable,
            ),
            pal,
            &mut close,
        );
        ui.add_space(2.0);
        hline(ui, pal);

        let avail = ui.available_width();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            let col_w = ((avail - 10.0) / 2.0).max(160.0);
            ui.vertical(|ui| {
                ui.set_width(col_w);
                field_label(ui, "FIND", pal);
                let find_resp = text_field(ui, &mut st.options.find, "Text or pattern to find", pal, egui::Id::new("batch-find"), 12.5);
                if st.focus_find {
                    find_resp.request_focus();
                    st.focus_find = false;
                }
                ui.add_space(6.0);
                field_label(ui, "REPLACE WITH", pal);
                text_field(ui, &mut st.options.replace, "Replacement (supports $1 with regex)", pal, egui::Id::new("batch-replace"), 12.5);
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.checkbox(&mut st.options.use_regex, RichText::new("Regular expression").size(12.0).color(col(pal.text)));
                    ui.checkbox(&mut st.options.match_case, RichText::new("Match case").size(12.0).color(col(pal.text)));
                });
                ui.checkbox(&mut st.options.include_extension, RichText::new("Include file extension").size(12.0).color(col(pal.text)));
            });
            ui.vertical(|ui| {
                ui.set_width(col_w);
                field_label(ui, "PREFIX", pal);
                text_field(ui, &mut st.options.prefix, "Added before the name", pal, egui::Id::new("batch-prefix"), 12.5);
                ui.add_space(6.0);
                field_label(ui, "SUFFIX", pal);
                text_field(ui, &mut st.options.suffix, "Added after the name", pal, egui::Id::new("batch-suffix"), 12.5);
                ui.add_space(6.0);
                field_label(ui, "CASE", pal);
                if let Some(c) = segmented(ui, st.options.case, &CaseMode::ALL, |c| c.label(), pal) {
                    st.options.case = c;
                }
            });
        });

        ui.add_space(8.0);
        let mut numbering_on = st.numbering_on;
        if ui.checkbox(&mut numbering_on, RichText::new("Add numbering").size(12.0).color(col(pal.text))).changed() {
            st.numbering_on = numbering_on;
            if numbering_on {
                st.options.numbering = Some(Numbering {
                    start: 1,
                    step: 1,
                    padding: 2,
                    at_start: false,
                    separator: "-".into(),
                });
            } else {
                st.options.numbering = None;
            }
        }
        if let Some(num) = st.options.numbering.as_mut() {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                small_label(ui, "Start", pal);
                ui.add(egui::DragValue::new(&mut num.start).speed(1.0));
                small_label(ui, "Step", pal);
                ui.add(egui::DragValue::new(&mut num.step).range(1..=9999).speed(1.0));
                small_label(ui, "Digits", pal);
                ui.add(egui::DragValue::new(&mut num.padding).range(1..=8).speed(0.1));
                ui.checkbox(&mut num.at_start, RichText::new("At start").size(12.0).color(col(pal.text)));
                small_label(ui, "Separator", pal);
                let resp = ui.add(
                    TextEdit::singleline(&mut num.separator)
                        .id(egui::Id::new("batch-number-sep"))
                        .desired_width(44.0)
                        .font(FontId::monospace(12.0))
                        .text_color(col(pal.text)),
                );
                let _ = resp;
                ui.label(
                    RichText::new(format!("e.g. {:0width$}", num.start, width = num.padding.max(1)))
                        .size(10.5)
                        .color(col(pal.text_tertiary)),
                );
            });
        }

        ui.add_space(8.0);
        field_label(ui, "PREVIEW", pal);
        Frame::new()
            .fill(col(pal.preview))
            .stroke(Stroke::new(1.0_f32, col(pal.border)))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(4))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ScrollArea::vertical()
                    .id_salt("batch-preview-scroll")
                    .max_height(preview_h)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if let Some(err) = &plan.error {
                            ui.add_space(8.0);
                            ui.add(egui::Label::new(RichText::new(err).size(12.0).color(bad_col(pal.dark))).wrap());
                            ui.add_space(8.0);
                        }
                        for item in &plan.items {
                            let old = item.from.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::hover());
                            let p = ui.painter();
                            if item.conflict.is_some() {
                                p.rect_filled(rect, CornerRadius::same(5), alpha(bad_col(pal.dark), 22));
                            } else if item.changed {
                                p.rect_filled(rect, CornerRadius::same(5), alpha(col(pal.accent), 16));
                            }
                            let tone = if item.conflict.is_some() {
                                bad_col(pal.dark)
                            } else if item.changed {
                                ok_col(pal.dark)
                            } else {
                                col(pal.text_tertiary)
                            };
                            let arrow = if item.conflict.is_some() { "!" } else if item.changed { "→" } else { "=" };
                            p.text(
                                egui::pos2(rect.left() + 10.0, rect.center().y),
                                Align2::LEFT_CENTER,
                                arrow,
                                FontId::proportional(12.0),
                                tone,
                            );
                            let half = (rect.width() - 42.0) / 2.0;
                            p.text(
                                egui::pos2(rect.left() + 28.0, rect.center().y),
                                Align2::LEFT_CENTER,
                                ui_util::fit_px(&old, half.max(30.0), 6.7),
                                FontId::proportional(12.0),
                                col(pal.text_secondary),
                            );
                            let new_shown = if item.new_name.is_empty() { "—" } else { item.new_name.as_str() };
                            p.text(
                                egui::pos2(rect.left() + 28.0 + half + 8.0, rect.center().y),
                                Align2::LEFT_CENTER,
                                ui_util::fit_px(new_shown, half.max(30.0), 6.7),
                                FontId::proportional(12.0),
                                if item.changed { col(pal.text) } else { col(pal.text_tertiary) },
                            );
                            if let Some(conflict) = &item.conflict {
                                p.text(
                                    egui::pos2(rect.right() - 8.0, rect.center().y),
                                    Align2::RIGHT_CENTER,
                                    "",
                                    FontId::proportional(10.0),
                                    bad_col(pal.dark),
                                );
                                let _ = conflict;
                            }
                        }
                    });
            });
        if has_conflicts && plan.error.is_none() {
            hint_line(ui, "Some names conflict with existing files or with each other - resolve them to apply.", pal);
        } else {
            hint_line(ui, "Enter renames when all rows are ready - Esc cancels without changing anything.", pal);
        }

        ui.add_space(8.0);
        hline(ui, pal);
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                can_apply = applyable > 0 && !has_conflicts;
                ui.add_enabled_ui(can_apply, |ui| {
                    if ui_util::primary_button(ui, &format!("Rename {applyable} Item{}", if applyable == 1 { "" } else { "s" }), pal).clicked() {
                        apply_now = true;
                    }
                });
                if ui_util::subtle_button(ui, "Cancel", pal).clicked() {
                    close = true;
                }
            });
        });
    });

    if apply_now || (enter && can_apply) {
        match app.apply_batch_rename(st) {
            Ok(_) => return false,
            Err(e) => {
                app.push_toast(e, ToastKind::Error);
                return true;
            }
        }
    }
    !(close || closed)
}

// ---------------------------------------------------------------------------
// Archive browser
// ---------------------------------------------------------------------------

fn archive_preview_for(path: &Path, entry: &filez_core::archive::ArchiveEntry) -> (String, ArchivePreview) {
    if entry.is_dir {
        return (entry.name.clone(), ArchivePreview::Message("Folder inside the archive".into()));
    }
    const MAX: usize = 512 * 1024;
    match archive::read_entry(path, &entry.name, MAX) {
        Ok(bytes) => {
            if core_preview::is_binary(&bytes) {
                (
                    entry.name.clone(),
                    ArchivePreview::Message(format!("Binary file · {}", util::human_size(entry.size))),
                )
            } else {
                let (text, lossy) = core_preview::decode_text(&bytes);
                let mut out = text;
                if lossy {
                    out.push_str("\n\n— Some bytes were replaced while decoding —");
                }
                if entry.size > bytes.len() as u64 {
                    out.push_str(&format!(
                        "\n\n— Preview truncated · showing first {} of {} —",
                        util::human_size(bytes.len() as u64),
                        util::human_size(entry.size)
                    ));
                }
                (entry.name.clone(), ArchivePreview::Text(out))
            }
        }
        Err(e) => (
            entry.name.clone(),
            ArchivePreview::Message(format!("Couldn’t read this entry: {e}")),
        ),
    }
}

fn show_archive(ctx: &Context, app: &mut FilezApp, st: &mut ArchiveState, pal: &ThemePalette) -> bool {
    let mut close = false;
    let screen = ctx.screen_rect();
    let body_h = (screen.height() - 280.0).clamp(180.0, 540.0);
    let mut extract_now = false;
    let list_w = 360.0_f32.min((screen.width() - 140.0) * 0.46).max(180.0);
    let name = st.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| util::display_path(&st.path));
    let format = archive::detect_format(&st.path).map(|f| f.label()).unwrap_or("Archive");
    let total_entries = st.entries.len();
    let total_size: u64 = st.entries.iter().map(|e| e.size).sum();
    if st.preview.is_none() {
        if let Some(entry) = st.selected.and_then(|i| st.entries.get(i)) {
            st.preview = Some(archive_preview_for(&st.path, entry));
        }
    }

    let (closed, enter) = modal_shell(ctx, "filez-archive", pal, 860.0, |ui| {
        overlay_title(
            ui,
            &name,
            &format!(
                "{format} · {total_entries} entr{} · {} uncompressed · {}",
                if total_entries == 1 { "y" } else { "ies" },
                util::human_size(total_size),
                util::display_path(&st.path),
            ),
            pal,
            &mut close,
        );
        ui.add_space(2.0);
        hline(ui, pal);

        if let Some(err) = &st.error {
            ui.add(egui::Label::new(RichText::new(err).size(12.0).color(bad_col(pal.dark))).wrap());
            ui.add_space(6.0);
        }

        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            // ---- Entry list ------------------------------------------------
            ui.vertical(|ui| {
                ui.set_width(list_w);
                Frame::new()
                    .fill(col(pal.preview))
                    .stroke(Stroke::new(1.0_f32, col(pal.border)))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(4))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ScrollArea::vertical()
                            .id_salt("archive-entries")
                            .max_height(body_h)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                if st.entries.is_empty() {
                                    ui.add_space(16.0);
                                    ui.vertical_centered(|ui| {
                                        ui.label(RichText::new("This archive is empty").size(12.0).color(col(pal.text_tertiary)));
                                    });
                                    ui.add_space(16.0);
                                }
                                let w = ui.available_width();
                                for (i, entry) in st.entries.iter().enumerate() {
                                    let selected = st.selected == Some(i);
                                    let (rect, resp) = ui.allocate_exact_size(vec2(w, 26.0), Sense::click());
                                    let p = ui.painter();
                                    if selected {
                                        p.rect_filled(rect, CornerRadius::same(5), col(pal.selection));
                                    } else if resp.hovered() {
                                        p.rect_filled(rect, CornerRadius::same(5), col(pal.hover));
                                    }
                                    let fg = if selected { col(pal.selected_text) } else { col(pal.text) };
                                    let fg2 = if selected { alpha(col(pal.selected_text), 205) } else { col(pal.text_tertiary) };
                                    let indent = if entry.is_dir { 0.0 } else { 12.0 } + if entry.name.matches('/').count() > 1 { 4.0 } else { 0.0 };
                                    let kind = FileKind::from_name(&entry.name, entry.is_dir, false);
                                    if entry.is_dir {
                                        p.circle_filled(egui::pos2(rect.left() + 13.0, rect.center().y), 3.5, preview_ui::kind_color(FileKind::Folder));
                                    } else {
                                        p.circle_filled(egui::pos2(rect.left() + 12.0 + indent, rect.center().y), 3.0, preview_ui::kind_color(kind));
                                    }
                                    let size_text = if entry.is_dir { String::new() } else { util::human_size(entry.size) };
                                    let size_w = if size_text.is_empty() { 0.0 } else { 62.0 };
                                    p.text(
                                        egui::pos2(rect.left() + 22.0 + indent, rect.center().y),
                                        Align2::LEFT_CENTER,
                                        ui_util::fit_px(&entry.name, (rect.width() - size_w - 34.0 - indent).max(30.0), 6.6),
                                        FontId::proportional(11.5),
                                        fg,
                                    );
                                    if !size_text.is_empty() {
                                        p.text(
                                            egui::pos2(rect.right() - 8.0, rect.center().y),
                                            Align2::RIGHT_CENTER,
                                            size_text,
                                            FontId::proportional(10.5),
                                            fg2,
                                        );
                                    }
                                    if resp.clicked() {
                                        st.selected = Some(i);
                                        st.preview = Some(archive_preview_for(&st.path, entry));
                                    }
                                }
                            });
                    });
            });

            // ---- Preview -----------------------------------------------------
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                match &st.preview {
                    None => {
                        Frame::new()
                            .fill(alpha(col(pal.preview), 150))
                            .stroke(Stroke::new(1.0_f32, col(pal.border)))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(Margin::same(12))
                            .show(ui, |ui| {
                                ui.set_min_height(body_h);
                                ui.set_width(ui.available_width());
                                ui.vertical_centered(|ui| {
                                    ui.add_space(body_h * 0.36);
                                    ui.label(RichText::new("Select an entry to preview it").size(12.0).color(col(pal.text_tertiary)));
                                });
                            });
                    }
                    Some((title, ArchivePreview::Text(text))) => {
                        field_label(ui, &format!("PREVIEW · {title}"), pal);
                        Frame::new()
                            .fill(col(pal.preview))
                            .stroke(Stroke::new(1.0_f32, col(pal.border)))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(Margin::same(8))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ScrollArea::both()
                                    .id_salt("archive-preview-text")
                                    .max_height(body_h - 14.0)
                                    .auto_shrink([false, false])
                                    .show(ui, |ui| {
                                        ui.add(
                                            egui::Label::new(RichText::new(text).monospace().size(11.0).color(col(pal.text)))
                                                .selectable(true)
                                                .wrap_mode(egui::TextWrapMode::Extend),
                                        );
                                    });
                            });
                    }
                    Some((title, ArchivePreview::Message(msg))) => {
                        field_label(ui, &format!("PREVIEW · {title}"), pal);
                        Frame::new()
                            .fill(alpha(col(pal.preview), 150))
                            .stroke(Stroke::new(1.0_f32, col(pal.border)))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(Margin::same(12))
                            .show(ui, |ui| {
                                ui.set_min_height(body_h);
                                ui.set_width(ui.available_width());
                                ui.vertical_centered(|ui| {
                                    ui.add_space(body_h * 0.36);
                                    ui.add(egui::Label::new(RichText::new(msg).size(12.5).color(col(pal.text_secondary))).wrap());
                                });
                            });
                    }
                }
            });
        });

        ui.add_space(8.0);
        hline(ui, pal);
        ui.horizontal(|ui| {
            if st.extracting {
                ui.add(egui::Spinner::new().size(14.0));
                ui.label(RichText::new("Extracting in the background…").size(11.5).color(col(pal.text_secondary)));
            } else {
                hint_line(ui, "Click an entry to preview it. Enter or Extract All Here writes everything into the current folder.", pal);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_enabled_ui(!st.extracting && !st.entries.is_empty(), |ui| {
                    if ui_util::primary_button(ui, "Extract All Here", pal).clicked() {
                        extract_now = true;
                    }
                });
                if ui_util::subtle_button(ui, "Close", pal).clicked() {
                    close = true;
                }
            });
        });
    });

    let enter_extract = enter && !st.extracting && !st.entries.is_empty() && !close && !closed;
    if extract_now || enter_extract {
        let dest = app.active_tab().cwd.clone();
        st.extracting = true;
        app.extract_async(st.path.clone(), dest);
    }
    !(close || closed)
}

// ---------------------------------------------------------------------------
// Duplicate finder
// ---------------------------------------------------------------------------

fn show_duplicates(ctx: &Context, app: &mut FilezApp, st: &mut DuplicatesState, pal: &ThemePalette) -> bool {
    let mut close = false;
    let screen = ctx.screen_rect();
    let body_h = (screen.height() - 300.0).clamp(160.0, 500.0);
    let mut trash_now: Option<Vec<PathBuf>> = None;
    let mut rescan = false;
    let mut stop_scan = false;
    let root_shown = util::display_path(&st.root);
    let phase_label = match st.phase {
        DupPhase::Idle => "Ready to scan",
        DupPhase::Running => "Scanning…",
        DupPhase::Done => "Scan complete",
    };
    let n_groups = st.groups.len();
    let reclaim: u64 = st
        .groups
        .iter()
        .map(|g| {
            let sz = g.first().and_then(|p| std::fs::metadata(p).ok()).map(|m| m.len()).unwrap_or(0);
            sz.saturating_mul(g.len().saturating_sub(1) as u64)
        })
        .sum();
    let sel_count = st.selected.len();
    let sel_size: u64 = st
        .selected
        .iter()
        .filter_map(|p| std::fs::metadata(p).ok())
        .map(|m| m.len())
        .sum();

    let (closed, _enter) = modal_shell(ctx, "filez-duplicates", pal, 780.0, |ui| {
        overlay_title(
            ui,
            "Find Duplicate Files",
            &format!("{root_shown} · {phase_label}"),
            pal,
            &mut close,
        );
        ui.add_space(2.0);
        hline(ui, pal);

        // Status strip.
        Frame::new()
            .fill(mix(col(pal.preview), col(pal.chrome), 0.45))
            .stroke(Stroke::new(1.0_f32, col(pal.border)))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    match st.phase {
                        DupPhase::Running => {
                            ui.add(egui::Spinner::new().size(15.0));
                            ui.label(RichText::new("Scanning and hashing files…").size(12.0).strong().color(col(pal.text)));
                        }
                        DupPhase::Done => {
                            ui.label(
                                RichText::new(format!("{n_groups} duplicate group{}", if n_groups == 1 { "" } else { "s" }))
                                    .size(12.0)
                                    .strong()
                                    .color(col(pal.text)),
                            );
                            if n_groups > 0 {
                                ui.label(
                                    RichText::new(format!("· {} reclaimable if you keep one of each", util::human_size(reclaim)))
                                        .size(11.5)
                                        .color(col(pal.text_secondary)),
                                );
                            }
                        }
                        DupPhase::Idle => {
                            ui.label(RichText::new("Start a scan to look for byte-identical files under this folder.").size(12.0).color(col(pal.text_secondary)));
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if st.phase == DupPhase::Running {
                            if ui_util::subtle_button(ui, "Stop Scan", pal).clicked() {
                                stop_scan = true;
                            }
                        } else if ui_util::subtle_button(ui, "Scan Again", pal).clicked() {
                            rescan = true;
                        }
                    });
                });
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!("{} files scanned · {} candidate{} hashed", st.scanned, st.hashed, if st.hashed == 1 { "" } else { "s" }))
                        .size(10.5)
                        .color(col(pal.text_tertiary)),
                );
            });
        ui.add_space(6.0);

        if let Some(err) = &st.error {
            ui.add(egui::Label::new(RichText::new(err).size(12.0).color(bad_col(pal.dark))).wrap());
            ui.add_space(4.0);
        }

        match st.phase {
            DupPhase::Running => {
                ui.add_space(20.0);
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("Hashing files in the background").size(13.0).color(col(pal.text_secondary)));
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Groups appear here as soon as the scan finishes. You can keep working — close this window any time.")
                            .size(11.0)
                            .color(col(pal.text_tertiary)),
                    );
                });
                ui.add_space(20.0);
            }
            DupPhase::Done | DupPhase::Idle if st.groups.is_empty() => {
                ui.add_space(34.0);
                ui.vertical_centered(|ui| {
                    let (ir, _) = ui.allocate_exact_size(vec2(42.0, 42.0), Sense::hover());
                    ui.painter().circle_filled(ir.center(), 21.0, alpha(col(pal.accent), 24));
                    icons::ui_icon(ui.painter(), ir.shrink(10.0), UiIcon::Check, col(pal.accent));
                    ui.add_space(8.0);
                    let title = if st.phase == DupPhase::Done { "No duplicates found" } else { "No scan has run yet" };
                    ui.label(RichText::new(title).size(14.0).strong().color(col(pal.text)));
                    ui.add_space(3.0);
                    let msg = if st.phase == DupPhase::Done {
                        "Every file under this folder has unique contents."
                    } else {
                        "Choose Scan Again to search this folder for identical files."
                    };
                    ui.add(egui::Label::new(RichText::new(msg).size(11.5).color(col(pal.text_tertiary))).wrap());
                });
                ui.add_space(34.0);
            }
            DupPhase::Done | DupPhase::Idle => {
                ScrollArea::vertical()
                    .id_salt("duplicates-scroll")
                    .max_height(body_h)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_width((ui.available_width() - 8.0).max(200.0));
                        for (gi, group) in st.groups.iter().enumerate() {
                            let first_size = group.first().and_then(|p| std::fs::metadata(p).ok()).map(|m| m.len()).unwrap_or(0);
                            let group_reclaim = first_size.saturating_mul(group.len().saturating_sub(1) as u64);
                            Frame::new()
                                .fill(mix(col(pal.preview), col(pal.chrome), 0.45))
                                .stroke(Stroke::new(1.0_f32, col(pal.border)))
                                .corner_radius(CornerRadius::same(8))
                                .inner_margin(Margin::symmetric(10, 7))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(format!("Group {}", gi + 1))
                                                .size(12.0)
                                                .strong()
                                                .color(col(pal.text)),
                                        );
                                        ui.label(
                                            RichText::new(format!(
                                                "{} copies · {} each · {} reclaimable",
                                                group.len(),
                                                util::human_size(first_size),
                                                util::human_size(group_reclaim)
                                            ))
                                            .size(10.5)
                                            .color(col(pal.text_tertiary)),
                                        );
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            // Mark every copy except the first in one click.
                                            let others_selected = group.iter().skip(1).all(|p| st.selected.contains(p));
                                            if ui_util::subtle_button(
                                                ui,
                                                if others_selected { "Keep All" } else { "Keep First Only" },
                                                pal,
                                            )
                                            .clicked()
                                            {
                                                if others_selected {
                                                    for p in group.iter().skip(1) {
                                                        st.selected.remove(p);
                                                    }
                                                } else {
                                                    for p in group.iter().skip(1) {
                                                        st.selected.insert(p.clone());
                                                    }
                                                }
                                            }
                                        });
                                    });
                                    ui.add_space(4.0);
                                    for (pi, path) in group.iter().enumerate() {
                                        let checked = st.selected.contains(path);
                                        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
                                        let p = ui.painter();
                                        if checked {
                                            p.rect_filled(rect, CornerRadius::same(5), alpha(col(pal.selection), 130));
                                        } else if resp.hovered() {
                                            p.rect_filled(rect, CornerRadius::same(5), col(pal.hover));
                                        }
                                        let cb = egui::Rect::from_center_size(egui::pos2(rect.left() + 13.0, rect.center().y), vec2(13.0, 13.0));
                                        p.rect_filled(cb, CornerRadius::same(3), if checked { col(pal.accent) } else { col(pal.preview) });
                                        p.rect_stroke(
                                            cb,
                                            CornerRadius::same(3),
                                            Stroke::new(1.0_f32, if checked { col(pal.accent) } else { col(pal.border) }),
                                            StrokeKind::Inside,
                                        );
                                        if checked {
                                            icons::ui_icon(p, cb.shrink(2.0), UiIcon::Check, col(pal.accent_text));
                                        }
                                        let shown = util::display_path(path);
                                        let room = (rect.width() - 34.0).max(50.0);
                                        if pi == 0 {
                                            let tag = "Original";
                                            let g = p.layout_no_wrap(tag.to_string(), FontId::proportional(9.5), col(pal.text_tertiary));
                                            let tw = g.size().x + 10.0;
                                            let tr = egui::Rect::from_min_size(
                                                egui::pos2(rect.right() - 8.0 - tw, rect.center().y - 8.0),
                                                vec2(tw, 16.0),
                                            );
                                            p.rect_filled(tr, CornerRadius::same(4), alpha(col(pal.text), 18));
                                            p.galley(egui::pos2(tr.left() + 5.0, tr.center().y - g.size().y * 0.5), g, col(pal.text_tertiary));
                                        }
                                        let tag_room = if pi == 0 { 66.0 } else { 0.0 };
                                        p.text(
                                            egui::pos2(rect.left() + 26.0, rect.center().y),
                                            Align2::LEFT_CENTER,
                                            ui_util::fit_px(&shown, (room - tag_room).max(40.0), 6.8),
                                            FontId::proportional(12.0),
                                            if checked { col(pal.text) } else { col(pal.text_secondary) },
                                        );
                                        if resp.clicked() {
                                            if checked {
                                                st.selected.remove(path);
                                            } else {
                                                st.selected.insert(path.clone());
                                            }
                                        }
                                    }
                                });
                            ui.add_space(6.0);
                        }
                    });
            }
        }

        ui.add_space(6.0);
        hline(ui, pal);
        ui.horizontal(|ui| {
            ui.add_enabled_ui(sel_count > 0 && st.phase != DupPhase::Running, |ui| {
                if ui_util::danger_button(
                    ui,
                    &format!("Move {sel_count} Selected to Trash ({})", util::human_size(sel_size)),
                )
                .clicked()
                {
                    trash_now = Some(st.selected.iter().cloned().collect());
                }
            });
            if sel_count > 0 && ui_util::subtle_button(ui, "Clear Selection", pal).clicked() {
                st.selected.clear();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui_util::primary_button(ui, "Done", pal).clicked() {
                    close = true;
                }
            });
        });
    });

    if stop_scan {
        st.cancel.store(true, Ordering::Relaxed);
        app.push_toast("Stopping duplicate scan…", ToastKind::Info);
    }
    if rescan {
        let root = st.root.clone();
        st.cancel.store(true, Ordering::Relaxed);
        app.start_duplicates(root);
        return false;
    }
    if let Some(paths) = trash_now {
        app.trash_paths(paths);
        return false;
    }
    !(close || closed)
}

// ---------------------------------------------------------------------------
// Quick Look (Space)
// ---------------------------------------------------------------------------

fn show_quick_look(ctx: &Context, app: &mut FilezApp, st: &mut QuickLookState, pal: &ThemePalette) -> bool {
    let mut close = false;
    let screen = ctx.screen_rect();
    let width = (screen.width() - 180.0).clamp(440.0, 1040.0);
    let body_h = (screen.height() - 250.0).clamp(180.0, 640.0);
    let path = st.path.clone();

    let entry = match FileEntry::from_path(&path) {
        Ok(e) => e,
        Err(err) => {
            // File vanished under us — close quietly, optionally telling the user.
            let _ = err;
            return false;
        }
    };
    let modified = entry.modified.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs());
    let _ = app.preview_for(&entry);
    let kind_label = entry.kind.label();
    let size_label = if entry.is_dir { "Folder".to_string() } else { util::human_size(entry.size) };

    let (closed, _enter) = modal_shell(ctx, "filez-quick-look", pal, width, |ui| {
        ui.horizontal(|ui| {
            let (ir, _) = ui.allocate_exact_size(vec2(34.0, 34.0), Sense::hover());
            ui.painter().circle_filled(ir.center(), 17.0, alpha(preview_ui::kind_color(entry.kind), 34));
            icons::ui_icon(
                ui.painter(),
                ir.shrink(8.5),
                if entry.is_dir { UiIcon::Folder } else { UiIcon::Star },
                preview_ui::kind_color(entry.kind),
            );
            ui.add_space(6.0);
            ui.vertical(|ui| {
                ui.add(egui::Label::new(RichText::new(&entry.name).size(16.0).strong().color(col(pal.text))).truncate());
                let meta = if entry.is_dir {
                    format!("{kind_label} · Modified {}", util::format_modified(entry.modified))
                } else {
                    format!("{kind_label} · {size_label} · Modified {}", util::format_modified(entry.modified))
                };
                ui.add(egui::Label::new(RichText::new(meta).size(11.0).color(col(pal.text_secondary))).truncate());
                ui.add(
                    egui::Label::new(
                        RichText::new(util::display_path(path.parent().unwrap_or(&path)))
                            .size(10.5)
                            .color(col(pal.text_tertiary)),
                    )
                    .truncate(),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui_util::subtle_button(ui, "Close", pal).clicked() {
                    close = true;
                }
                ui_util::kbd(ui, "Space", pal);
            });
        });
        ui.add_space(6.0);
        hline(ui, pal);

        Frame::new()
            .fill(col(pal.preview))
            .stroke(Stroke::new(1.0_f32, col(pal.border)))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ScrollArea::both()
                    .id_salt("quicklook-scroll")
                    .max_height(body_h)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if entry.is_dir {
                            ui.add_space(30.0);
                            ui.vertical_centered(|ui| {
                                ui.label(RichText::new("Folder").size(14.0).strong().color(col(pal.text)));
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new(format!("{} · Shared with the main window’s inspector", util::display_path(&path)))
                                        .size(11.5)
                                        .color(col(pal.text_tertiary)),
                                );
                            });
                            ui.add_space(30.0);
                        } else if let Some((_, data)) = app.preview.as_ref() {
                            preview_ui::preview_ui(ui, data, &path, pal, &mut app.thumbs, body_h);
                        }
                    });
            });

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("Modified {}", util::format_full_time(entry.modified))).size(10.5).color(col(pal.text_tertiary)));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new("Esc or Space closes · Arrow keys browse files").size(10.5).color(col(pal.text_tertiary)));
            });
        });
    });
    let _ = modified;

    !(close || closed)
}




fn show_open_with(ctx: &Context, state: &mut OpenWithState, icons: &mut crate::system_icons::SystemIcons, pal: &ThemePalette) -> bool {
    let mut close = false;
    let (closed, enter) = modal_shell(ctx, "filez-open-with", pal, 480.0, |ui| {
        ui.label(RichText::new("Open With").size(17.0).strong().color(col(pal.text)));
        let name = state.path.file_name().unwrap_or_default().to_string_lossy();
        small_label(ui, &name, pal);
        ui.add_space(8.0);
        if ui.add(TextEdit::singleline(&mut state.search).hint_text("Search applications…")).changed() {
            state.selected = None;
        }
        ui.add_space(6.0);
        let search = state.search.to_lowercase();
        let list_width = ui.available_width();
        ScrollArea::vertical()
            .id_salt("open-with-apps")
            .max_width(list_width)
            .max_height(280.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            let mut count = 0;
            for (index, app) in state.apps.iter().enumerate() {
                if !app.name.to_lowercase().contains(&search) {
                    continue;
                }
                count += 1;
                let selected = state.selected == Some(index);
                let texture = icons.app_texture(ui.ctx(), app.icon.as_deref());
                let button = if let Some(texture) = texture {
                    egui::Button::image_and_text(egui::Image::new((texture, vec2(20.0, 20.0))), &app.name)
                } else {
                    egui::Button::new(&app.name)
                }.selected(selected).min_size(vec2(ui.available_width(), 28.0));
                if ui.add(button).clicked() {
                    state.selected = Some(index);
                }
            }
            if count == 0 {
                small_label(ui, "No matching applications.", pal);
            }
        });
        error_line(ui, &state.error, pal);
        ui.horizontal(|ui| {
            if ui.button("Cancel").clicked() {
                close = true;
            }
            if ui.add_enabled(state.selected.is_some(), egui::Button::new("Open")).clicked() {
                if let Some(app) = state.selected.and_then(|i| state.apps.get(i)) {
                    match filez_core::desktop_apps::open_with(app, &state.path) {
                        Ok(()) => close = true,
                        Err(err) => state.error = Some(err.to_string()),
                    }
                }
            }
        });
    });
    let _ = enter;
    !(close || closed)
}

fn default_apps_settings(ui: &mut Ui, app: &mut FilezApp, pal: &ThemePalette) {
    app.default_apps.poll();
    if app.default_apps.busy() {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
    }
    ui.horizontal(|ui| {
        ui.add(TextEdit::singleline(&mut app.default_apps.search).hint_text("Search formats or apps…"));
        if ui.add_enabled(!app.default_apps.busy(), egui::Button::new("Refresh")).clicked() {
            app.default_apps.request(None);
        }
    });
    hint_line(ui, "Changes apply to your desktop's default applications.", pal);
    if app.default_apps.busy() {
        ui.label("Reading desktop associations…");
    }
    if let Some(message) = &app.default_apps.message {
        ui.colored_label(col(pal.text), message);
    }
    let search = app.default_apps.search.trim().trim_start_matches('.').to_lowercase();
    let mut category = "";
    let mut change = None;
    let mut count = 0;
    for row in &app.default_apps.rows {
        let format = row.format;
        if !search.is_empty()
            && !format.name.to_lowercase().contains(&search)
            && !format.extension.contains(&search)
            && !row.apps.iter().any(|a| a.name.to_lowercase().contains(&search))
        {
            continue;
        }
        count += 1;
        if category != format.category {
            category = format.category;
            ui.add_space(10.0);
            ui.label(RichText::new(category).strong().color(col(pal.text)));
            hline(ui, pal);
        }
        ui.push_id(format.extension, |ui| {
            ui.horizontal(|ui| {
                ui.add_sized([170.0, 26.0], egui::Label::new(
                    RichText::new(format!("{}  .{}", format.name, format.extension)).color(col(pal.text))
                ));
                let current = row.current.as_ref().map_or("No default", |a| a.name.as_str());
                let current_icon = row.current.as_ref().and_then(|a|
                    app.system_icons.app_texture(ui.ctx(), a.icon.as_deref())
                );
                ui.add_enabled_ui(!app.default_apps.busy(), |ui| {
                    let response = egui::ComboBox::from_id_salt("default-app")
                        .width(220.0)
                        .selected_text("")
                        .show_ui(ui, |ui| {
                            if row.apps.is_empty() {
                                ui.label("No compatible apps found");
                            }
                            for candidate in &row.apps {
                                let selected = row.current.as_ref().is_some_and(|a| a.entry == candidate.entry);
                                let texture = app.system_icons.app_texture(ui.ctx(), candidate.icon.as_deref());
                                let button = if let Some(texture) = texture {
                                    egui::Button::image_and_text(
                                        egui::Image::new((texture, vec2(16.0, 16.0))),
                                        &candidate.name,
                                    )
                                } else {
                                    egui::Button::new(&candidate.name)
                                }.selected(selected);
                                if ui.add(button).clicked() && !selected {
                                    change = Some((format.mime.to_owned(), candidate.clone()));
                                }
                            }
                        });
                    response.response.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::WidgetType::ComboBox, ui.is_enabled(), current)
                    });
                    let rect = response.response.rect;
                    if ui.is_rect_visible(rect) {
                        let left = rect.left() + ui.spacing().button_padding.x;
                        if let Some(texture) = current_icon {
                            let center = egui::pos2(left + 8.0, rect.center().y);
                            ui.painter().image(
                                texture,
                                egui::Rect::from_center_size(center, vec2(16.0, 16.0)),
                                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                                Color32::WHITE,
                            );
                        }
                        let text_left = left + if current_icon.is_some() { 22.0 } else { 0.0 };
                        let text_right = rect.right() - ui.spacing().button_padding.x
                            - ui.spacing().icon_width - ui.spacing().icon_spacing;
                        let clip = egui::Rect::from_min_max(
                            egui::pos2(text_left, rect.top()),
                            egui::pos2(text_right.max(text_left), rect.bottom()),
                        );
                        ui.painter().with_clip_rect(ui.clip_rect().intersect(clip)).text(
                            egui::pos2(text_left, rect.center().y),
                            Align2::LEFT_CENTER,
                            current,
                            egui::TextStyle::Button.resolve(ui.style()),
                            ui.style().interact(&response.response).text_color(),
                        );
                    }
                });
            });
        });
        if format.extension == "appimage" && !row.apps.iter().any(|a| a.name.replace(' ', "").eq_ignore_ascii_case("appmanager")) {
            hint_line(ui, "Register AppManager for AppImage files to select it here.", pal);
        }
    }
    if count == 0 && !app.default_apps.busy() && app.default_apps.message.is_none() {
        hint_line(ui, "No matching formats.", pal);
    }
    if let Some(change) = change {
        app.default_apps.request(Some(change));
    }
}
