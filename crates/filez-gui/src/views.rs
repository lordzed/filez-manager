//! The five folder views: List, Icons, Columns, Gallery and Disk Usage.
//!
//! List and Icons are virtualised with `ScrollArea::show_rows`, so folders with
//! tens of thousands of entries still scroll smoothly. Clicking, context menus
//! and keyboard navigation all funnel through the shared `Action` queue.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, CornerRadius, FontId, Rect, RichText, ScrollArea, Sense, Stroke,
    StrokeKind, Ui,
};
use filez_core::archive;
use filez_core::git;
use filez_core::model::{self, FileEntry, FileKind, SortKey};
use filez_core::prefs::{RowDensity, ViewMode};
use filez_core::theme::ThemePalette;
use filez_core::treemap;
use filez_core::util;

use crate::app::FilezApp;
use crate::icons::{self, UiIcon};
use crate::preview_ui;
use crate::state::{Action, ClickMods, InternalDragPayload, PreviewData, ToastKind};
use crate::theme_map::{alpha, col, mix};
use crate::thumbs::{bucket_for, BUCKET_SMALL, BUCKET_TILE};
use crate::util as ui_util;

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

pub fn show_pane(ui: &mut Ui, app: &mut FilezApp, pane: usize) {
    let pane = pane.min(1);
    if app.panes[pane].tabs.is_empty() {
        return;
    }
    let tab_idx = app.panes[pane].active.min(app.panes[pane].tabs.len() - 1);
    let rv = app.resolved_for_tab(pane, tab_idx);
    let searching = app.tab_at(pane, tab_idx).search.is_some();
    let tagged = app.tab_at(pane, tab_idx).tag_filter.is_some();
    let mut view = if searching { app.prefs.view } else { rv.view };
    // Disk Usage measures a folder; on a search results tab show results as a list.
    view = results_view(view, searching || tagged);
    let pal = app.palette;
    ui.spacing_mut().item_spacing.y = 0.0;
    match view {
        ViewMode::List => show_list(ui, app, pane, tab_idx, &pal),
        ViewMode::Icons => show_icons(ui, app, pane, tab_idx, &pal),
        ViewMode::Columns => show_columns(ui, app, pane, tab_idx, &pal),
        ViewMode::Gallery => show_gallery(ui, app, pane, tab_idx, &pal),
        ViewMode::DiskUsage => show_disk_usage(ui, app, pane, tab_idx, &pal),
    }
}

fn results_view(view: ViewMode, showing_results: bool) -> ViewMode {
    if showing_results && matches!(view, ViewMode::Columns | ViewMode::DiskUsage) {
        ViewMode::List
    } else {
        view
    }
}

fn click_mods(ui: &Ui) -> ClickMods {
    let m = ui.input(|i| i.modifiers);
    ClickMods { ctrl: m.ctrl || m.command, shift: m.shift }
}

fn select_entry(app: &mut FilezApp, pane: usize, tab_idx: usize, idx: usize, mods: ClickMods) {
    app.active_pane = pane;
    app.focus_file_area = true;
    if let Some(tab) = app.panes[pane].tabs.get_mut(tab_idx) {
        tab.click_select(idx, mods);
    }
}

fn open_entry_at(app: &mut FilezApp, pane: usize, tab_idx: usize, idx: usize) {
    let Some(entry) = app.panes[pane].tabs.get(tab_idx).and_then(|t| t.entries.get(idx)).cloned() else { return };
    app.active_pane = pane;
    if entry.is_dir {
        app.act(Action::GoTo(entry.path).in_pane(pane));
    } else {
        app.act(Action::OpenPath(entry.path).in_pane(pane));
    }
}

fn hover_select(app: &mut FilezApp, pane: usize, tab_idx: usize, idx: usize, selected: bool) {
    if !selected {
        app.active_pane = pane;
        if let Some(tab) = app.panes[pane].tabs.get_mut(tab_idx) {
            tab.click_select(idx, ClickMods::default());
        }
    }
}

fn drag_source_paths(selection: &BTreeSet<PathBuf>, path: &Path) -> Vec<PathBuf> {
    if selection.contains(path) {
        selection.iter().cloned().collect()
    } else {
        vec![path.to_path_buf()]
    }
}

fn entry_drag_and_drop(
    ui: &Ui,
    app: &mut FilezApp,
    response: &egui::Response,
    pane: usize,
    tab_idx: usize,
    entry: &FileEntry,
) {
    if response.drag_started_by(egui::PointerButton::Primary) {
        let sources = app.panes[pane].tabs.get(tab_idx)
            .map(|tab| drag_source_paths(&tab.selection, &entry.path))
            .unwrap_or_else(|| vec![entry.path.clone()]);
        response.dnd_set_drag_payload(InternalDragPayload { sources, preview: entry.clone() });
    }
    if entry.is_dir {
        if response.dnd_hover_payload::<InternalDragPayload>().is_some() {
            ui.painter().rect_filled(response.rect.shrink(1.0), CornerRadius::same(5),
                alpha(col(app.palette.accent), 35));
            ui.painter().rect_stroke(response.rect.shrink(1.0), CornerRadius::same(5),
                Stroke::new(1.5_f32, col(app.palette.accent)), StrokeKind::Inside);
        }
        if let Some(payload) = response.dnd_release_payload::<InternalDragPayload>() {
            crate::panels::apply_internal_drop(app, pane, None, &entry.path, payload.sources.clone(), ui.ctx());
        }
    }
}

/// Draw the dragged item above the file views without taking pointer input.
pub(crate) fn show_drag_preview(ctx: &egui::Context, app: &mut FilezApp) {
    let Some(payload) = egui::DragAndDrop::payload::<InternalDragPayload>(ctx) else { return };
    let Some(pointer) = ctx.input(|i| i.pointer.hover_pos()) else { return };
    let screen = ctx.screen_rect();
    let pal = app.palette;
    let name = &payload.preview.name;
    let label = if payload.sources.len() > 1 {
        format!("{name}  (+{} more)", payload.sources.len() - 1)
    } else {
        name.clone()
    };
    let mut job = egui::text::LayoutJob::simple(
        label,
        FontId::proportional(14.0),
        col(pal.text),
        (screen.width() - 60.0).clamp(20.0, 280.0),
    );
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let galley = ctx.fonts(|fonts| fonts.layout_job(job));
    let size = vec2(galley.size().x + 46.0, 34.0);
    let mut min = pointer + vec2(16.0, 18.0);
    if min.x + size.x > screen.right() {
        min.x = pointer.x - size.x - 12.0;
    }
    if min.y + size.y > screen.bottom() {
        min.y = pointer.y - size.y - 12.0;
    }
    min.x = min.x.max(screen.left());
    min.y = min.y.max(screen.top());
    let rect = Rect::from_min_size(min, size);
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Tooltip,
        egui::Id::new("filez-drag-preview"),
    ));
    painter.rect_filled(rect.translate(vec2(1.0, 3.0)), CornerRadius::same(7), Color32::from_black_alpha(65));
    painter.rect_filled(rect, CornerRadius::same(7), col(pal.chrome));
    painter.rect_stroke(rect, CornerRadius::same(7), Stroke::new(1.0_f32, col(pal.border)), StrokeKind::Inside);
    let icon_rect = Rect::from_center_size(pos2(rect.left() + 17.0, rect.center().y), vec2(22.0, 22.0));
    icons::entry_icon(&painter, icon_rect, &payload.preview, folder_color(&pal), None, &mut app.system_icons);
    painter.galley(
        pos2(rect.left() + 34.0, rect.center().y - galley.size().y * 0.5),
        galley,
        col(pal.text),
    );
}

fn folder_color(pal: &ThemePalette) -> Color32 {
    mix(Color32::from_rgb(92, 160, 250), col(pal.accent), 0.25)
}

fn is_git_tracked(app: &FilezApp, cwd: &Path, entry: &FileEntry) -> Option<(char, &'static str)> {
    if !app.prefs.show_git {
        return None;
    }
    let info = app.git_for(cwd)?;
    let letter = info.status_of(&entry.path)?;
    let badge = git::badge_for(letter)?;
    Some((letter, badge))
}

fn git_badge_color(letter: char) -> Color32 {
    match letter {
        '?' | 'A' => Color32::from_rgb(46, 160, 96),
        'D' | 'U' => Color32::from_rgb(200, 72, 66),
        'R' | 'C' => Color32::from_rgb(64, 132, 214),
        'T' => Color32::from_rgb(160, 96, 208),
        _ => Color32::from_rgb(208, 140, 44),
    }
}

fn paint_git_badge(painter: &egui::Painter, center: egui::Pos2, letter: char, badge: &str) {
    let c = git_badge_color(letter);
    painter.circle_filled(center, 8.0, c);
    painter.text(center, Align2::CENTER_CENTER, badge, FontId::proportional(10.0), Color32::WHITE);
}

fn empty_state(ui: &mut Ui, icon: UiIcon, title: &str, detail: &str, pal: &ThemePalette) {
    ui.vertical_centered(|ui| {
        ui.add_space((ui.available_height() * 0.28).clamp(24.0, 160.0));
        let (rect, _) = ui.allocate_exact_size(vec2(46.0, 46.0), Sense::hover());
        icons::ui_icon(ui.painter(), rect.shrink(4.0), icon, col(pal.text_tertiary));
        ui.add_space(6.0);
        ui.label(RichText::new(title).size(15.0).strong().color(col(pal.text)));
        if !detail.is_empty() {
            ui.add_space(2.0);
            ui.add(egui::Label::new(RichText::new(detail).size(12.0).color(col(pal.text_secondary))).wrap());
        }
    });
}

fn error_state(ui: &mut Ui, app: &mut FilezApp, pane: usize, message: &str, pal: &ThemePalette) {
    ui.vertical_centered(|ui| {
        ui.add_space((ui.available_height() * 0.25).clamp(24.0, 150.0));
        ui.label(RichText::new("This folder couldn’t be opened").size(15.0).strong().color(col(pal.text)));
        ui.add_space(4.0);
        ui.add(egui::Label::new(RichText::new(message).size(12.0).color(col(pal.text_secondary))).wrap());
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            if ui_util::primary_button(ui, "Try Again", pal).clicked() {
                app.act(Action::Refresh.in_pane(pane));
            }
            if ui_util::subtle_button(ui, "Go Up", pal).clicked() {
                app.act(Action::Up.in_pane(pane));
            }
        });
    });
}

fn typeahead_chip(ui: &mut Ui, app: &FilezApp, tab_idx: usize, pane: usize, pal: &ThemePalette) {
    let Some(tab) = app.panes[pane].tabs.get(tab_idx) else { return };
    if tab.typeahead.is_empty() {
        return;
    }
    let text = format!("Type to select: {}", tab.typeahead);
    let painter = ui.painter();
    let rect = ui.max_rect();
    let galley = painter.layout_no_wrap(text, FontId::proportional(12.0), col(pal.text));
    let chip_rect = Rect::from_min_size(
        pos2(rect.center().x - galley.size().x * 0.5 - 10.0, rect.bottom() - 42.0),
        vec2(galley.size().x + 20.0, 26.0),
    );
    let painter = ui.painter();
    painter.rect_filled(chip_rect, CornerRadius::same(13), alpha(col(pal.chrome), 240));
    painter.rect_stroke(chip_rect, CornerRadius::same(13), Stroke::new(1.0_f32, col(pal.accent)), StrokeKind::Inside);
    painter.galley(pos2(chip_rect.left() + 10.0, chip_rect.center().y - galley.size().y * 0.5), galley, col(pal.text));
}

// ---------------------------------------------------------------------------
// Context menus
// ---------------------------------------------------------------------------

fn menu_item(ui: &mut Ui, app: &mut FilezApp, label: &str, action: Action) -> bool {
    if ui.button(label).clicked() {
        app.act(action);
        ui.close_menu();
        true
    } else {
        false
    }
}

fn menu_icon_item(ui: &mut Ui, app: &mut FilezApp, label: &str, icon: UiIcon, action: Action) -> bool {
    let theme_name = match icon {
        UiIcon::Copy => "edit-copy",
        UiIcon::Cut => "edit-cut",
        UiIcon::Duplicate => "edit-duplicate",
        UiIcon::CopyPath => "insert-link",
        UiIcon::CopyName => "format-text-normal",
        UiIcon::Edit => "document-edit",
        UiIcon::Archive => "package-x-generic",
        UiIcon::Trash => "user-trash",
        UiIcon::Delete => "edit-delete",
        UiIcon::Folder => "folder-new",
        UiIcon::File => "document-new",
        UiIcon::Paste => "edit-paste",
        UiIcon::Check => "edit-select-all",
        UiIcon::Refresh => "view-refresh",
        UiIcon::Eye => "view-visible",
        UiIcon::Ruler => "document-properties",
        _ => "",
    };
    let texture = if theme_name.is_empty() {
        None
    } else {
        app.system_icons.symbolic_texture(ui.ctx(), vec![theme_name.into()])
    };
    let fg = col(app.palette.text_secondary);
    let response = if let Some(texture) = texture {
        ui.add(egui::Button::image_and_text(
            egui::Image::new((texture, vec2(16.0, 16.0))).tint(fg),
            label,
        ))
    } else {
        let text = ui.painter().layout_no_wrap(label.to_owned(), egui::TextStyle::Button.resolve(ui.style()), fg);
        let width = (text.size().x + 36.0).max(ui.available_width());
        let (rect, response) = ui.allocate_exact_size(vec2(width, 24.0), Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
        if response.hovered() {
            ui.painter().rect_filled(rect, CornerRadius::same(4), col(app.palette.hover));
        }
        let icon_rect = Rect::from_center_size(pos2(rect.left() + 10.0, rect.center().y), vec2(16.0, 16.0));
        icons::ui_icon(ui.painter(), icon_rect, icon, fg);
        ui.painter().galley(pos2(rect.left() + 24.0, rect.center().y - text.size().y * 0.5), text, fg);
        response
    };
    if response.clicked() {
        app.act(action);
        ui.close_menu();
        true
    } else {
        false
    }
}

pub(crate) fn default_open_item(ui: &mut Ui, app: &mut FilezApp, path: &std::path::Path) {
    let Some(default) = app.default_app_for(path) else { return };
    let label = format!("Open with {}", default.name);
    let texture = app.system_icons.app_texture(ui.ctx(), default.icon.as_deref());
    let button = if let Some(texture) = texture {
        egui::Button::image_and_text(egui::Image::new((texture, vec2(16.0, 16.0))), label)
    } else {
        egui::Button::new(label)
    };
    if ui.add(button).clicked() {
        app.act(Action::OpenWithDefault(path.to_owned()));
        ui.close_menu();
    }
}

fn entry_menu(ui: &mut Ui, app: &mut FilezApp, pane: usize, entry: &FileEntry, sel_count: usize, search_mode: bool) {
    ui.set_min_width(224.0);
    let archive_kind = !entry.is_dir && archive::detect_format(&entry.path).is_some();
    if search_mode {
        let _ = menu_item(ui, app, "Reveal in Folder", Action::RevealPath(entry.path.clone()).in_pane(pane));
        ui.separator();
    }
    if !entry.is_dir {
        default_open_item(ui, app, &entry.path);
        let _ = menu_item(ui, app, "Open With…", Action::OpenWith(entry.path.clone()).in_pane(pane));
    }
    if sel_count <= 1 {
        let _ = menu_item(ui, app, "Open", Action::OpenCursor.in_pane(pane));
        if entry.is_dir {
            if menu_item(ui, app, "Open in New Tab", Action::GoToInNewTab(entry.path.clone()).in_pane(pane)) {
                return;
            }
        } else if let Some(fmt) = archive::detect_format(&entry.path) {
            let label = format!("Open Archive ({})…", fmt.label());
            let _ = menu_item(ui, app, &label, Action::OpenAsArchive(entry.path.clone()).in_pane(pane));
        }
        let _ = menu_item(ui, app, "Quick Look", Action::QuickLook.in_pane(pane));
        ui.separator();
    }
    if entry.is_dir {
        let _ = menu_item(ui, app, "Open Terminal Here", Action::OpenTerminalIn(entry.path.clone()).in_pane(pane));
        if ui.button("Add to Places").clicked() {
            if app.prefs.add_custom_place(&entry.path) {
                app.save_prefs();
                app.push_toast("Added to Places", ToastKind::Info);
            } else {
                app.push_toast("Folder is already in Places", ToastKind::Info);
            }
            ui.close_menu();
        }
        ui.separator();
    }
    let _ = menu_icon_item(ui, app, "Copy", UiIcon::Copy, Action::CopySelection.in_pane(pane));
    let _ = menu_icon_item(ui, app, "Cut", UiIcon::Cut, Action::CutSelection.in_pane(pane));
    let _ = menu_icon_item(ui, app, "Duplicate", UiIcon::Duplicate, Action::DuplicateSelection.in_pane(pane));
    let _ = menu_icon_item(ui, app, "Copy Path", UiIcon::CopyPath, Action::CopyPath.in_pane(pane));
    let _ = menu_icon_item(ui, app, "Copy Name", UiIcon::CopyName, Action::CopyName.in_pane(pane));
    ui.separator();
    ui.menu_button("Color Tag", |ui| {
        for (color, label) in [("none", "Clear Tag"), ("red", "Red"), ("orange", "Orange"), ("yellow", "Yellow"), ("green", "Green"), ("blue", "Blue"), ("purple", "Purple")] {
            let dot = tag_dot(Some(color));
            let clicked = ui.horizontal(|ui| {
                let (rect, dot_resp) = ui.allocate_exact_size(vec2(14.0, 16.0), Sense::click());
                if dot != Color32::TRANSPARENT {
                    ui.painter().circle_filled(rect.center(), 5.0, dot);
                } else {
                    icons::ui_icon(ui.painter(), rect, UiIcon::Close, col(app.palette.text_tertiary));
                }
                let selected = app.prefs.color_tag(&entry.path) == Some(color);
                dot_resp.clicked() || ui.selectable_label(selected, label).clicked()
            }).inner;
            if clicked {
                let paths: Vec<_> = app.panes[pane].tab().selection.iter().cloned().collect();
                if paths.len() > 1 && paths.contains(&entry.path) {
                    for path in paths {
                        app.prefs.set_color_tag(&path, color);
                    }
                } else {
                    app.prefs.set_color_tag(&entry.path, color);
                }
                app.save_prefs();
                app.refresh_tag_filters();
                ui.close_menu();
            }
        }
    });
    ui.separator();
    if sel_count > 1 {
        let _ = menu_icon_item(ui, app, "Batch Rename…", UiIcon::Edit, Action::BatchRename.in_pane(pane));
    } else {
        let _ = menu_icon_item(ui, app, "Rename…", UiIcon::Edit, Action::RenameSelection.in_pane(pane));
    }
    let _ = menu_icon_item(ui, app, "Compress to ZIP…", UiIcon::Archive, Action::Compress.in_pane(pane));
    if archive_kind {
        let _ = menu_item(ui, app, "Extract Here", Action::ExtractHere(entry.path.clone()).in_pane(pane));
    }
    if !entry.is_dir && !archive_kind {
        let _ = menu_icon_item(ui, app, "Open in Editor", UiIcon::Edit, Action::OpenEditor.in_pane(pane));
    }
    ui.separator();
    let _ = menu_icon_item(ui, app, "Move to Trash", UiIcon::Trash, Action::TrashSelection.in_pane(pane));
    let _ = menu_icon_item(ui, app, "Delete Permanently…", UiIcon::Delete, Action::DeletePermanently.in_pane(pane));
}

fn background_menu(ui: &mut Ui, app: &mut FilezApp, pane: usize) {
    ui.set_min_width(210.0);
    let _ = menu_icon_item(ui, app, "New Folder", UiIcon::Folder, Action::NewFolder.in_pane(pane));
    let _ = menu_icon_item(ui, app, "New File", UiIcon::File, Action::NewFile.in_pane(pane));
    if app.clipboard.is_some() {
        ui.separator();
        let _ = menu_icon_item(ui, app, "Paste", UiIcon::Paste, Action::Paste.in_pane(pane));
    }
    ui.separator();
    let _ = menu_icon_item(ui, app, "Select All", UiIcon::Check, Action::SelectAll.in_pane(pane));
    let _ = menu_icon_item(ui, app, "Refresh", UiIcon::Refresh, Action::Refresh.in_pane(pane));
    ui.separator();
    let hidden_label = if app.prefs.hidden_files { "Hide Hidden Files" } else { "Show Hidden Files" };
    let _ = menu_icon_item(ui, app, hidden_label, UiIcon::Eye, Action::ToggleHidden.in_pane(pane));
    let sizes_label = if app.prefs.folder_sizes { "Stop Measuring Folder Sizes" } else { "Measure Folder Sizes" };
    let _ = menu_icon_item(ui, app, sizes_label, UiIcon::Ruler, Action::ToggleFolderSizes.in_pane(pane));
}

// ---------------------------------------------------------------------------
// List view
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct ListCols {
    name_w: f32,
    size_w: f32,
    mod_w: f32,
    kind_w: f32,
    location_w: f32,
    show_mod: bool,
    show_kind: bool,
    show_size: bool,
}

fn list_cols(width: f32, show_locations: bool) -> ListCols {
    let show_mod = width >= 390.0;
    let show_kind = width >= 500.0;
    let show_size = width >= 300.0;
    let size_w = if show_size { 72.0 } else { 0.0 };
    let mod_w = if show_mod { 116.0 } else { 0.0 };
    let kind_w = if show_kind { 100.0 } else { 0.0 };
    let location_w = if show_locations && width >= 620.0 { 125.0 } else { 0.0 };
    let name_w = (width - 34.0 - size_w - mod_w - kind_w - location_w - 12.0).max(90.0);
    ListCols { name_w, size_w, mod_w, kind_w, location_w, show_mod, show_kind, show_size }
}

fn list_header(ui: &mut Ui, app: &mut FilezApp, pane: usize, tab_idx: usize, pal: &ThemePalette) {
    let width = ui.available_width();
    let show_locations = app.panes[pane].tabs[tab_idx].search.is_some()
        || app.panes[pane].tabs[tab_idx].tag_filter.is_some();
    let cols = list_cols(width, show_locations);
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 29.0), Sense::click());
    if resp.clicked() || resp.secondary_clicked() {
        app.active_pane = pane;
    }
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::ZERO, mix(col(pal.content), col(pal.chrome), 0.55));
    painter.line_segment(
        [pos2(rect.left(), rect.bottom() - 0.5), pos2(rect.right(), rect.bottom() - 0.5)],
        Stroke::new(1.0_f32, col(pal.border)),
    );

    let sorting = app.resolved_for_tab(pane, tab_idx).sort;
    let font = FontId::proportional(11.5);
    let mut headers = vec![(rect.left() + 32.0, rect.left() + 34.0 + cols.name_w, SortKey::Name)];
    let mut x = rect.left() + 34.0 + cols.name_w;
    for (visible, w, key) in [
        (cols.show_mod, cols.mod_w, SortKey::Modified),
        (cols.show_size, cols.size_w, SortKey::Size),
        (cols.show_kind, cols.kind_w, SortKey::Kind),
    ] {
        if visible {
            headers.push((x, x + w, key));
            x += w;
        }
    }

    let mut clicked = None;
    for (left, right, key) in headers {
        let r = Rect::from_min_max(pos2(left, rect.top()), pos2(right, rect.bottom()));
        let response = ui.interact(r, ui.id().with(("list-hdr", pane, tab_idx, key.label())), Sense::click());
        let selected = sorting.key == key;
        let pill = r.shrink2(vec2(3.0, 3.0));
        if selected {
            painter.rect_filled(pill, CornerRadius::same(6), mix(col(pal.content), col(pal.accent), 0.17));
            painter.rect_stroke(pill, CornerRadius::same(6), Stroke::new(1.0_f32, alpha(col(pal.accent), 95)), StrokeKind::Inside);
        } else if response.hovered() {
            painter.rect_filled(pill, CornerRadius::same(6), col(pal.hover));
        }
        let fg = if selected { col(pal.text) } else { col(pal.text_secondary) };
        let label = key.label();
        let label_w = painter.layout_no_wrap(label.to_owned(), font.clone(), fg).size().x;
        let cy = r.center().y;
        let label_x = if key == SortKey::Size { right - 9.0 - label_w } else { left + 9.0 };
        painter.text(pos2(label_x, cy), Align2::LEFT_CENTER, label, font.clone(), fg);
        if selected {
            let arrow_x = if key == SortKey::Size { label_x - 8.0 } else { label_x + label_w + 8.0 };
            let arrow = Rect::from_center_size(pos2(arrow_x, cy), vec2(12.0, 12.0));
            icons::ui_icon(painter, arrow, if sorting.descending { UiIcon::ChevronDown } else { UiIcon::ChevronUp }, col(pal.accent));
        }
        if right < rect.right() - 1.0 {
            painter.line_segment(
                [pos2(right, rect.top() + 8.0), pos2(right, rect.bottom() - 8.0)],
                Stroke::new(1.0_f32, alpha(col(pal.border), 150)),
            );
        }
        let hint = if selected { "Click to reverse sort direction" } else { "Click to sort" };
        if response.on_hover_text(format!("{} · {hint}", key.label())).clicked() {
            clicked = Some(key);
        }
    }
    if cols.location_w > 0.0 {
        painter.text(pos2(x + 8.0, rect.center().y), Align2::LEFT_CENTER, "Where", font, col(pal.text_secondary));
    }

    // The menu keeps every sort key available when narrow panes hide columns.
    let menu_rect = Rect::from_min_size(pos2(rect.left() + 3.0, rect.top() + 3.0), vec2(27.0, 23.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(menu_rect), |ui| {
        ui.spacing_mut().button_padding = vec2(3.0, 2.0);
        ui.menu_button(RichText::new("⋯").size(14.0).color(col(pal.text_secondary)), |ui| {
            ui.label(RichText::new("Sort files").size(11.0).color(col(pal.text_tertiary)));
            for key in [SortKey::Name, SortKey::Modified, SortKey::Size, SortKey::Kind] {
                let label = if sorting.key == key {
                    format!("{} {}", key.label(), if sorting.descending { "↓" } else { "↑" })
                } else {
                    key.label().to_owned()
                };
                if ui.selectable_label(sorting.key == key, label).clicked() {
                    clicked = Some(key);
                    ui.close_menu();
                }
            }
        }).response.on_hover_text("Sort files");
    });
    if let Some(key) = clicked {
        app.active_pane = pane;
        let action = if sorting.key == key { Action::ToggleSortDir } else { Action::SortBy(key) };
        app.act(action.in_pane(pane));
    }
    resp.context_menu(|ui| background_menu(ui, app, pane));
}

pub(crate) fn tag_dot(tag: Option<&str>) -> Color32 {
    match tag {
        Some("red") => Color32::from_rgb(220, 80, 70),
        Some("orange") => Color32::from_rgb(235, 145, 55),
        Some("yellow") => Color32::from_rgb(235, 205, 70),
        Some("green") => Color32::from_rgb(80, 185, 110),
        Some("blue") => Color32::from_rgb(75, 145, 220),
        Some("purple") => Color32::from_rgb(170, 105, 215),
        _ => Color32::TRANSPARENT,
    }
}

#[derive(Clone, Copy)]
struct RowTarget {
    pane: usize,
    tab_idx: usize,
    idx: usize,
}

fn paint_list_row(
    ui: &mut Ui,
    app: &mut FilezApp,
    target: RowTarget,
    rect: Rect,
    pal: &ThemePalette,
    cols: ListCols,
) {
    let RowTarget { pane, tab_idx, idx } = target;
    let Some(entry) = app.panes[pane].tabs.get(tab_idx).and_then(|t| t.entries.get(idx)).cloned() else { return };
    let cwd = app.panes[pane].tabs.get(tab_idx).map(|t| t.cwd.clone()).unwrap_or_default();
    let (selected, is_cursor) = match app.panes[pane].tabs.get(tab_idx) {
        Some(t) => (t.selection.contains(&entry.path), t.cursor == Some(idx)),
        None => (false, false),
    };
    let id = ui.id().with(("list-row", pane, tab_idx, idx));
    let resp = ui.interact(rect, id, Sense::click_and_drag());
    let hovered = resp.hovered();
    let fill = if selected {
        col(pal.selection)
    } else if hovered {
        col(pal.hover)
    } else if idx % 2 == 1 {
        col(pal.alternating_row)
    } else {
        Color32::TRANSPARENT
    };
    let painter = ui.painter();
    if fill != Color32::TRANSPARENT {
        painter.rect_filled(rect, CornerRadius::ZERO, fill);
    }
    if is_cursor && !selected && app.panes[pane].tabs[tab_idx].selection.len() > 1 {
        painter.rect_stroke(rect.shrink(1.0), CornerRadius::ZERO, Stroke::new(1.0_f32, col(pal.accent)), StrokeKind::Inside);
    }
    let fg = if selected { col(pal.selected_text) } else { col(pal.text) };
    let fg2 = if selected { alpha(col(pal.selected_text), 210) } else { col(pal.text_secondary) };
    let cy = rect.center().y;
    let icon_px = 18.0;
    let icon_rect = Rect::from_center_size(pos2(rect.left() + 20.0, cy), vec2(icon_px, icon_px));
    let bucket = BUCKET_SMALL;
    if entry.kind == FileKind::Image && !entry.is_dir {
        app.thumbs.request(&entry.path, bucket);
    }
    let thumb = app.thumbs.ready(&entry.path, bucket);
    icons::entry_icon(painter, icon_rect, &entry, folder_color(pal), thumb, &mut app.system_icons);
    let dot = tag_dot(app.prefs.color_tag(&entry.path));
    if dot != Color32::TRANSPARENT {
        painter.circle_filled(pos2(rect.left() + 7.0, cy), 3.5, dot);
    }

    // Git badge sits just after the name column's text area.
    let name_x = rect.left() + 36.0;
    let name_room = (rect.left() + 34.0 + cols.name_w - name_x - 26.0).max(20.0);
    let name_text = ui_util::fit_px(&entry.name, name_room, 6.9);
    painter.text(pos2(name_x, cy), Align2::LEFT_CENTER, name_text, FontId::proportional(13.0), fg);
    if let Some((letter, badge)) = is_git_tracked(app, &cwd, &entry) {
        paint_git_badge(painter, pos2(rect.left() + 34.0 + cols.name_w - 12.0, cy), letter, badge);
    }

    let mut x_col = rect.left() + 34.0 + cols.name_w;
    if cols.show_mod {
        let modified = util::format_modified(entry.modified);
        let text = ui_util::fit_px(&modified, cols.mod_w - 12.0, 6.6);
        painter.text(pos2(x_col + 8.0, cy), Align2::LEFT_CENTER, text, FontId::proportional(12.0), fg2);
        x_col += cols.mod_w;
    }
    if cols.show_size {
        let size_text = entry.size_text(&app.dir_sizes).unwrap_or_default();
        painter.text(pos2(x_col + cols.size_w - 10.0, cy), Align2::RIGHT_CENTER, size_text, FontId::proportional(12.0), fg2);
        x_col += cols.size_w;
    }
    if cols.show_kind {
        let kind = entry.kind_label();
        let text = ui_util::fit_px(&kind, cols.kind_w - 12.0, 6.7);
        painter.text(pos2(x_col + 8.0, cy), Align2::LEFT_CENTER, text, FontId::proportional(12.0), fg2);
        x_col += cols.kind_w;
    }
    if cols.location_w > 0.0 {
        let location = entry.path.parent().map(util::abbreviate_home).unwrap_or_default();
        let text = ui_util::fit_px(&location, cols.location_w - 12.0, 6.7);
        painter.text(pos2(x_col + 8.0, cy), Align2::LEFT_CENTER, text, FontId::proportional(12.0), fg2);
    }

    entry_drag_and_drop(ui, app, &resp, pane, tab_idx, &entry);

    if resp.double_clicked() {
        open_entry_at(app, pane, tab_idx, idx);
    } else if resp.clicked() {
        select_entry(app, pane, tab_idx, idx, click_mods(ui));
    }
    if resp.secondary_clicked() {
        hover_select(app, pane, tab_idx, idx, selected);
    }
    let search_mode = app.panes[pane].tabs.get(tab_idx).map(|t| t.search.is_some()).unwrap_or(false);
    resp.context_menu(|ui| {
        let count = app.panes[pane]
            .tabs
            .get(tab_idx)
            .map(|t| if t.selection.is_empty() { 1 } else { t.selection.len() })
            .unwrap_or(1);
        entry_menu(ui, app, pane, &entry, count, search_mode);
    });
}

/// Register the empty-space interaction below the header and above row widgets.
fn list_background(ui: &mut Ui, tab_id: u64) -> egui::Response {
    let rect = ui.available_rect_before_wrap();
    ui.interact(rect, ui.id().with(("list-bg", tab_id)), Sense::click_and_drag())
}

fn show_list(ui: &mut Ui, app: &mut FilezApp, pane: usize, tab_idx: usize, pal: &ThemePalette) {
    if let Some(tab) = app.panes[pane].tabs.get(tab_idx) {
        if let Some(err) = tab.error.clone() {
            error_state(ui, app, pane, &err, pal);
            return;
        }
    }
    let _ = pane;
    let tab = app.panes[pane].tabs.get(tab_idx);
    let n = tab.map(|t| t.entries.len()).unwrap_or(0);
    let search_raw = tab.and_then(|t| t.search.as_ref().map(|s| s.raw.clone()));
    let show_locations = tab.map(|t| t.search.is_some() || t.tag_filter.is_some()).unwrap_or(false);
    if n == 0 {
        let (icon, title, detail) = if let Some(raw) = &search_raw {
            if raw.trim().is_empty() {
                (UiIcon::Search, "Search your indexed files".to_string(), "Type a name, or try kind:image, size:>10mb, modified:this week, content:budget. Press Enter to jump to the best match.".to_string())
            } else {
                (UiIcon::Search, format!("No matches for “{}”", raw.trim()), format!("Try fewer words or a broader query. Index: {}.", app.index.status().state.label()))
            }
        } else {
            (UiIcon::Folder, "This folder is empty".to_string(), "Press Ctrl+Shift+N for a new folder, or drop files here.".to_string())
        };
        list_header(ui, app, pane, tab_idx, pal);
        empty_state(ui, icon, &title, &detail, pal);
        return;
    }
    list_header(ui, app, pane, tab_idx, pal);

    let row_h = app.prefs.row_density.row_height();
    let cols = list_cols(ui.available_width(), show_locations);
    let tab_id = app.panes[pane].tabs[tab_idx].id;
    let scroll_target = app.panes[pane].tabs[tab_idx].scroll_to.take();
    let mut area = ScrollArea::vertical()
        .id_salt(("list-view", tab_id))
        .auto_shrink([false, false]);
    if let Some(t) = scroll_target {
        let top = (t as f32 * row_h - row_h * 2.0).max(0.0);
        area = area.vertical_scroll_offset(top);
    }
    // Register the empty-space background *before* the rows: egui gives the
    // most recently added widget priority for pointer input, so adding this
    // after the rows would swallow every click on a file.
    let bg = list_background(ui, tab_id);
    let mut lasso_row_rects: Vec<(usize, Rect)> = Vec::new();
    area.show_rows(ui, row_h, n, |ui, range| {
        let width = ui.available_width();
        for idx in range {
            let (rect, _) = ui.allocate_exact_size(vec2(width, row_h), Sense::hover());
            lasso_row_rects.push((idx, rect));
            paint_list_row(ui, app, RowTarget { pane, tab_idx, idx }, rect, pal, cols);
        }
    });
    // Empty space below the rows still answers right-clicks.
    if bg.drag_started_by(egui::PointerButton::Primary) {
        app.active_pane = pane;
        if let Some(start) = bg.interact_pointer_pos {
            app.lasso = Some((pane, tab_idx, start, start));
        }
    }
    if bg.dragged_by(egui::PointerButton::Primary) {
        if let Some(pos) = bg.interact_pointer_pos {
            if let Some((lasso_pane, lasso_tab, start, _)) = app.lasso {
                app.lasso = Some((lasso_pane, lasso_tab, start, pos));
            }
        }
    }
    if let Some((lasso_pane, lasso_tab, start, end)) = app.lasso {
        if lasso_pane == pane && lasso_tab == tab_idx {
            let rect = egui::Rect::from_two_pos(start, end);
            ui.painter().rect_filled(rect, CornerRadius::same(3), alpha(col(pal.accent), 28));
            ui.painter().rect_stroke(rect, CornerRadius::same(3), Stroke::new(1.0_f32, col(pal.accent)), StrokeKind::Inside);
        }
    }
    if bg.drag_stopped() {
        if let Some((lasso_pane, lasso_tab, start, end)) = app.lasso.take() {
            if lasso_pane == pane && lasso_tab == tab_idx {
                let rect = egui::Rect::from_two_pos(start, end);
                if let Some(tab) = app.panes[pane].tabs.get_mut(tab_idx) {
                    let mut selected = BTreeSet::new();
                    for (idx, row_rect) in &lasso_row_rects {
                        if rect.intersects(*row_rect) {
                            if let Some(entry) = tab.entries.get(*idx) {
                                selected.insert(entry.path.clone());
                            }
                        }
                    }
                    tab.selection = selected;
                }
            }
        }
    }
    if bg.secondary_clicked() {
        app.active_pane = pane;
    }
    bg.context_menu(|ui| background_menu(ui, app, pane));
    typeahead_chip(ui, app, tab_idx, pane, pal);
}

// ---------------------------------------------------------------------------
// Icons view (virtualised tile grid)
// ---------------------------------------------------------------------------

fn empty_tab_state(ui: &mut Ui, app: &FilezApp, pane: usize, tab_idx: usize, pal: &ThemePalette) {
    let tab = app.panes[pane].tabs.get(tab_idx);
    let search = tab.and_then(|t| t.search.as_ref().map(|s| s.raw.clone()));
    if let Some(raw) = search {
        if raw.trim().is_empty() {
            empty_state(
                ui,
                UiIcon::Search,
                "Search your indexed files",
                "Type a name, or try kind:image, size:>10mb, modified:this week, content:budget. Press Enter to jump to the best match.",
                pal,
            );
        } else {
            let detail = format!("Try fewer words or a broader query. Index: {}.", app.index.status().state.label());
            empty_state(ui, UiIcon::Search, &format!("No matches for “{}”", raw.trim()), &detail, pal);
        }
    } else {
        empty_state(
            ui,
            UiIcon::Folder,
            "This folder is empty",
            "Press Ctrl+Shift+N for a new folder, paste with Ctrl+V, or drop files here.",
            pal,
        );
    }
}

fn show_icons(ui: &mut Ui, app: &mut FilezApp, pane: usize, tab_idx: usize, pal: &ThemePalette) {
    if let Some(tab) = app.panes[pane].tabs.get(tab_idx) {
        if let Some(err) = tab.error.clone() {
            error_state(ui, app, pane, &err, pal);
            return;
        }
    }
    let (n, tab_id) = match app.panes[pane].tabs.get(tab_idx) {
        Some(t) => (t.entries.len(), t.id),
        None => return,
    };
    if n == 0 {
        empty_tab_state(ui, app, pane, tab_idx, pal);
        return;
    }
    let rv = app.resolved_for_tab(pane, tab_idx);
    let density: RowDensity = app.prefs.row_density;
    let icon_size = rv.icon_size.clamp(32, 320) as f32;
    let scale = density.tile_scale();
    let icon_px = (icon_size * scale).clamp(36.0, 300.0);
    let tile_w = ((icon_size + 44.0) * scale).max(96.0);
    let avail_w = ui.available_width().max(1.0);
    let cols = ((avail_w / tile_w).floor() as usize).max(1);
    let label_h = 36.0;
    let tile_h = icon_px + 14.0 + label_h + 12.0;
    let rows = n.div_ceil(cols);
    if let Some(t) = app.panes[pane].tabs.get_mut(tab_idx) {
        t.last_cols = cols;
    }
    let scroll_target = app.panes[pane].tabs[tab_idx].scroll_to.take();
    let mut area = ScrollArea::vertical()
        .id_salt(("icons-view", tab_id))
        .auto_shrink([false, false]);
    if let Some(t) = scroll_target {
        let row = t / cols;
        area = area.vertical_scroll_offset((row as f32 * tile_h - tile_h * 0.6).max(0.0));
    }
    let folder = folder_color(pal);
    // Register empty-space handling before the tiles so tile clicks are on top.
    let icons_bg_rect = ui.max_rect();
    let bg = ui.interact(icons_bg_rect, ui.id().with(("icons-bg", tab_id)), Sense::click_and_drag());
    let mut lasso_tile_rects: Vec<(usize, Rect)> = Vec::new();
    area.show_rows(ui, tile_h, rows, |ui, range| {
        let row_w = ui.available_width().max(1.0);
        let cell_w = row_w / cols as f32;
        for row in range {
            let (row_rect, _) = ui.allocate_exact_size(vec2(row_w, tile_h), Sense::hover());
            for c in 0..cols {
                let idx = row * cols + c;
                if idx >= n {
                    break;
                }
                let tile_rect = Rect::from_min_size(
                    pos2(row_rect.left() + c as f32 * cell_w, row_rect.top()),
                    vec2(cell_w, tile_h),
                );
                lasso_tile_rects.push((idx, tile_rect));
                paint_icon_tile(
                    ui,
                    app,
                    RowTarget { pane, tab_idx, idx },
                    tile_rect,
                    pal,
                    icon_px,
                    folder,
                );
            }
        }
    });
    if bg.drag_started_by(egui::PointerButton::Primary) {
        app.active_pane = pane;
        if let Some(start) = bg.interact_pointer_pos {
            app.lasso = Some((pane, tab_idx, start, start));
        }
    }
    if bg.dragged_by(egui::PointerButton::Primary) {
        if let Some(pos) = bg.interact_pointer_pos {
            if let Some((lasso_pane, lasso_tab, start, _)) = app.lasso {
                app.lasso = Some((lasso_pane, lasso_tab, start, pos));
            }
        }
    }
    if let Some((lasso_pane, lasso_tab, start, end)) = app.lasso {
        if lasso_pane == pane && lasso_tab == tab_idx {
            let rect = egui::Rect::from_two_pos(start, end);
            ui.painter().rect_filled(rect, CornerRadius::same(3), alpha(col(pal.accent), 28));
            ui.painter().rect_stroke(rect, CornerRadius::same(3), Stroke::new(1.0_f32, col(pal.accent)), StrokeKind::Inside);
        }
    }
    if bg.drag_stopped() {
        if let Some((lasso_pane, lasso_tab, start, end)) = app.lasso.take() {
            if lasso_pane == pane && lasso_tab == tab_idx {
                let rect = egui::Rect::from_two_pos(start, end);
                if let Some(tab) = app.panes[pane].tabs.get_mut(tab_idx) {
                    let mut selected = BTreeSet::new();
                    for (idx, tile_rect) in &lasso_tile_rects {
                        if rect.intersects(*tile_rect) {
                            if let Some(entry) = tab.entries.get(*idx) {
                                selected.insert(entry.path.clone());
                            }
                        }
                    }
                    tab.selection = selected;
                }
            }
        }
    }
    if bg.secondary_clicked() {
        app.active_pane = pane;
    }
    bg.context_menu(|ui| background_menu(ui, app, pane));
    typeahead_chip(ui, app, tab_idx, pane, pal);
}

fn paint_icon_tile(
    ui: &mut Ui,
    app: &mut FilezApp,
    target: RowTarget,
    tile_rect: Rect,
    pal: &ThemePalette,
    icon_px: f32,
    folder: Color32,
) {
    let RowTarget { pane, tab_idx, idx } = target;
    let Some(entry) = app.panes[pane].tabs.get(tab_idx).and_then(|t| t.entries.get(idx)).cloned() else { return };
    let cwd = app.panes[pane].tabs.get(tab_idx).map(|t| t.cwd.clone()).unwrap_or_default();
    let (selected, is_cursor) = match app.panes[pane].tabs.get(tab_idx) {
        Some(t) => (t.selection.contains(&entry.path), t.cursor == Some(idx)),
        None => (false, false),
    };
    let plate = tile_rect.shrink2(vec2(4.0, 3.0));
    let resp = ui.interact(tile_rect, ui.id().with(("icon-tile", pane, tab_idx, idx)), Sense::click_and_drag());
    let hovered = resp.hovered();
    let painter = ui.painter();
    let fill = if selected {
        col(pal.selection)
    } else if hovered {
        col(pal.hover)
    } else {
        Color32::TRANSPARENT
    };
    if fill != Color32::TRANSPARENT {
        painter.rect_filled(plate, CornerRadius::same(9), fill);
    }
    if is_cursor {
        painter.rect_stroke(
            plate,
            CornerRadius::same(9),
            Stroke::new(1.3_f32, col(pal.accent)),
            StrokeKind::Inside,
        );
    }
    let icon_rect = Rect::from_center_size(
        pos2(tile_rect.center().x, tile_rect.top() + 8.0 + icon_px * 0.5),
        vec2(icon_px, icon_px),
    );
    let bucket = bucket_for(icon_px);
    let thumb = if entry.kind == FileKind::Image && !entry.is_dir {
        app.thumbs.request(&entry.path, bucket);
        app.thumbs.ready(&entry.path, bucket)
    } else {
        None
    };
    // `thumbs` was borrowed immutably above; painting happens through &mut app.thumbs.ready result (a copy).
    icons::entry_icon(painter, icon_rect, &entry, folder, thumb, &mut app.system_icons);
    let dot = tag_dot(app.prefs.color_tag(&entry.path));
    if dot != Color32::TRANSPARENT {
        painter.circle_filled(pos2(icon_rect.right() - 1.0, icon_rect.top() + 1.0), 4.0, dot);
    }
    if let Some((letter, badge)) = is_git_tracked(app, &cwd, &entry) {
        paint_git_badge(painter, pos2(icon_rect.right() - 6.0, icon_rect.top() + 8.0), letter, badge);
    }
    let fg = if selected { col(pal.selected_text) } else { col(pal.text) };
    let max_chars_px = (tile_rect.width() - 14.0).max(30.0);
    let label = ui_util::fit_px(&entry.name, max_chars_px, 6.9);
    let label_y = icon_rect.bottom() + 9.0 + 7.0;
    painter.text(
        pos2(tile_rect.center().x, label_y),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(12.5),
        fg,
    );
    // A dim second line with the kind / measured size makes tiles easier to scan.
    let sub = if entry.is_dir {
        entry.size_text(&app.dir_sizes).unwrap_or_else(|| "Folder".into())
    } else {
        util::human_size(entry.size)
    };
    let sub_fg = if selected { alpha(col(pal.selected_text), 200) } else { col(pal.text_tertiary) };
    painter.text(
        pos2(tile_rect.center().x, label_y + 16.0),
        Align2::CENTER_CENTER,
        ui_util::fit_px(&sub, (tile_rect.width() - 20.0).max(24.0), 6.2),
        FontId::proportional(10.5),
        sub_fg,
    );

    entry_drag_and_drop(ui, app, &resp, pane, tab_idx, &entry);

    if resp.double_clicked() {
        open_entry_at(app, pane, tab_idx, idx);
    } else if resp.clicked() {
        select_entry(app, pane, tab_idx, idx, click_mods(ui));
    }
    if resp.secondary_clicked() {
        hover_select(app, pane, tab_idx, idx, selected);
    }
    let search_mode = app.panes[pane].tabs.get(tab_idx).map(|t| t.search.is_some()).unwrap_or(false);
    resp.context_menu(|ui| {
        let count = app.panes[pane]
            .tabs
            .get(tab_idx)
            .map(|t| if t.selection.is_empty() { 1 } else { t.selection.len() })
            .unwrap_or(1);
        entry_menu(ui, app, pane, &entry, count, search_mode);
    });
}

// ---------------------------------------------------------------------------
// Columns view (Miller columns + preview pane)
// ---------------------------------------------------------------------------

fn column_entries(app: &mut FilezApp, dir: &Path, show_hidden: bool) -> Vec<FileEntry> {
    let now = app.now();
    if let Some((at, cached)) = app.columns_cache.get(dir) {
        if now - *at < 1.5 {
            return cached.clone();
        }
    }
    let fetched = model::list_dir_visible(dir, show_hidden).unwrap_or_default();
    app.columns_cache.insert(dir.to_path_buf(), (now, fetched.clone()));
    fetched
}

fn dir_label(dir: &Path) -> String {
    dir.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| {
            let s = dir.to_string_lossy().to_string();
            if s.is_empty() { "/".into() } else { s }
        })
}

fn ancestor_menu(ui: &mut Ui, app: &mut FilezApp, ctx: &egui::Context, entry: &FileEntry, pane: usize) {
    ui.set_min_width(190.0);
    let _ = menu_item(ui, app, "Open", Action::OpenPath(entry.path.clone()).in_pane(pane));
    if !entry.is_dir {
        default_open_item(ui, app, &entry.path);
        let _ = menu_item(ui, app, "Open With…", Action::OpenWith(entry.path.clone()).in_pane(pane));
    }
    let _ = menu_item(ui, app, "Quick Look", Action::QuickLookPath(entry.path.clone()));
    let _ = menu_item(ui, app, "Open in New Tab", Action::OpenPathNewTab(entry.path.clone()).in_pane(pane));
    ui.separator();
    if ui.button("Copy Path").clicked() {
        ctx.copy_text(entry.path.to_string_lossy().to_string());
        ui.close_menu();
    }
}

fn show_columns(ui: &mut Ui, app: &mut FilezApp, pane: usize, tab_idx: usize, pal: &ThemePalette) {
    // Columns only makes sense for a real folder listing; search results fall
    // back to the virtualised List presentation.
    if app.panes[pane].tabs.get(tab_idx).map(|t| t.search.is_some()).unwrap_or(false) {
        show_list(ui, app, pane, tab_idx, pal);
        return;
    }
    if let Some(err) = app.panes[pane].tabs.get(tab_idx).and_then(|t| t.error.clone()) {
        error_state(ui, app, pane, &err, pal);
        return;
    }
    let (cwd, tab_id, n_entries) = match app.panes[pane].tabs.get(tab_idx) {
        Some(t) => (t.cwd.clone(), t.id, t.entries.len()),
        None => return,
    };
    if n_entries == 0 && app.panes[pane].tabs[tab_idx].selection.is_empty() {
        // Still show columns for empty folders (so siblings stay reachable), but
        // add a hint when the current column has nothing in it.
    }
    let mut chain: Vec<PathBuf> = cwd.ancestors().map(Path::to_path_buf).collect();
    chain.reverse();
    if chain.len() > 5 {
        chain = chain.split_off(chain.len() - 5);
    }
    if chain.last() != Some(&cwd) {
        chain.push(cwd.clone());
    }
    let hidden = app.prefs.hidden_files;
    let mut columns: Vec<(PathBuf, Vec<FileEntry>)> = Vec::with_capacity(chain.len());
    for dir in &chain {
        let mut list = column_entries(app, dir, hidden);
        let rv = app.prefs.resolved_view(dir);
        model::sort_entries(&mut list, &rv.sort, &app.dir_sizes);
        columns.push((dir.clone(), list));
    }
    let scroll_target = app.panes[pane].tabs[tab_idx].scroll_to.take();
    let cursor_idx = app.panes[pane].tabs[tab_idx].cursor;
    let preview_entry = app.panes[pane].tabs[tab_idx].primary().cloned();
    if let Some(entry) = &preview_entry {
        let _ = app.preview_for(entry);
    }
    let tab_selection = app.panes[pane].tabs[tab_idx].selection.clone();
    let folder = folder_color(pal);
    let col_w = 234.0;
    let row_h = 26.0;
    let preview_w = 292.0;

    // A slim header bar anchors the multi-column browser.
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.add_space(2.0);
        ui.label(RichText::new("Columns").size(12.0).strong().color(col(pal.text)));
        ui.label(RichText::new(format!("{} · {}", util::display_path(&cwd), util::human_count(n_entries))).size(11.5).color(col(pal.text_tertiary)));
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            if ui_util::subtle_button(ui, "Reveal Selection", pal).clicked() {
                if let Some(e) = &preview_entry {
                    app.act(Action::RevealPath(e.path.clone()).in_pane(pane));
                }
            }
        });
    });
    ui.add_space(4.0);

    let total_h = ui.available_height().max(120.0);
    ScrollArea::horizontal()
        .id_salt(("columns-view", tab_id))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 0.0);
                let n_cols = columns.len();
                for ci in 0..n_cols {
                    let dir = columns[ci].0.clone();
                    let entries = columns[ci].1.clone();
                    let is_current = ci + 1 == n_cols;
                    let active_child = columns.get(ci + 1).map(|(d, _)| d.clone());
                    let bg = if is_current { col(pal.content) } else { mix(col(pal.content), col(pal.sidebar), 0.55) };
                    let stroke = if is_current { Stroke::new(1.0_f32, col(pal.accent)) } else { Stroke::new(1.0_f32, col(pal.border)) };
                    ui.allocate_ui_with_layout(vec2(col_w, total_h), egui::Layout::top_down(Align::Min), |ui| {
                        ui.set_width(col_w);
                        ui.set_height(total_h);
                        egui::Frame::new()
                            .fill(bg)
                            .stroke(stroke)
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(egui::Margin::same(6))
                            .show(ui, |ui| {
                                ui.set_width(col_w - 12.0);
                                // Column title doubles as a navigation button.
                                let dir_name = dir_label(&dir);
                                let header = ui.add(
                                    egui::Button::new(RichText::new(ui_util::fit_px(&dir_name, col_w - 34.0, 7.2)).size(12.5).strong().color(col(pal.text)))
                                        .frame(false),
                                );
                                if header.on_hover_text(dir.to_string_lossy().to_string()).clicked() && !is_current {
                                    app.active_pane = pane;
                                    app.act(Action::GoTo(dir.clone()).in_pane(pane));
                                }
                                ui.add_space(2.0);
                                ui_util::hline(ui, pal);
                                ui.add_space(2.0);
                                let mut list_area = ScrollArea::vertical()
                                    .id_salt(("col-scroll", tab_id, ci))
                                    .auto_shrink([false, false])
                                    .max_height((total_h - 56.0).max(60.0));
                                let offset = if is_current {
                                    scroll_target.map(|t| (t as f32 * row_h - row_h * 3.0).max(0.0))
                                } else {
                                    active_child
                                        .as_ref()
                                        .and_then(|child| entries.iter().position(|e| &e.path == child))
                                        .map(|i| (i as f32 * row_h - row_h * 2.0).max(0.0))
                                };
                                if let Some(off) = offset {
                                    list_area = list_area.vertical_scroll_offset(off);
                                }
                                list_area.show(ui, |ui| {
                                    ui.spacing_mut().item_spacing.y = 0.0;
                                    let w = ui.available_width();
                                    if entries.is_empty() {
                                        ui.add_space(12.0);
                                        ui.vertical_centered(|ui| {
                                            ui.label(RichText::new("Empty folder").size(11.5).color(col(pal.text_tertiary)));
                                        });
                                    }
                                    for (i, e) in entries.iter().enumerate() {
                                        let selected = if is_current {
                                            tab_selection.contains(&e.path)
                                        } else {
                                            active_child.as_deref() == Some(e.path.as_path())
                                        };
                                        let is_cursor = is_current && cursor_idx == Some(i);
                                        let (rect, resp) = ui.allocate_exact_size(vec2(w, row_h), Sense::click_and_drag());
                                        let fill = if selected {
                                            col(pal.selection)
                                        } else if resp.hovered() {
                                            col(pal.hover)
                                        } else {
                                            Color32::TRANSPARENT
                                        };
                                        let painter = ui.painter();
                                        if fill != Color32::TRANSPARENT {
                                            painter.rect_filled(rect, CornerRadius::same(5), fill);
                                        }
                                        if is_cursor {
                                            painter.rect_stroke(rect.shrink(1.0), CornerRadius::same(5), Stroke::new(1.0_f32, col(pal.accent)), StrokeKind::Inside);
                                        }
                                        let fg = if selected { col(pal.selected_text) } else { col(pal.text) };
                                        let cy = rect.center().y;
                                        let icon_rect = Rect::from_center_size(pos2(rect.left() + 14.0, cy), vec2(16.0, 16.0));
                                        icons::entry_icon(painter, icon_rect, e, folder, None, &mut app.system_icons);
                                        if e.is_dir {
                                            let cr = Rect::from_center_size(pos2(rect.right() - 12.0, cy), vec2(13.0, 13.0));
                                            let ccol = if selected { alpha(col(pal.selected_text), 190) } else { col(pal.text_tertiary) };
                                            icons::ui_icon(painter, cr, UiIcon::ChevronRight, ccol);
                                        }
                                        let text = ui_util::fit_px(&e.name, (w - 52.0).max(20.0), 6.9);
                                        painter.text(pos2(rect.left() + 27.0, cy), Align2::LEFT_CENTER, text, FontId::proportional(12.5), fg);
                                        entry_drag_and_drop(ui, app, &resp, pane, tab_idx, e);
                                        let mods = click_mods(ui);
                                        if is_current {
                                            if resp.double_clicked() {
                                                open_entry_at(app, pane, tab_idx, i);
                                            } else if resp.clicked() {
                                                select_entry(app, pane, tab_idx, i, mods);
                                            }
                                            if resp.secondary_clicked() && !selected {
                                                hover_select(app, pane, tab_idx, i, false);
                                            }
                                            resp.context_menu(|ui| {
                                                let count = app.panes[pane].tabs.get(tab_idx).map(|t| if t.selection.is_empty() { 1 } else { t.selection.len() }).unwrap_or(1);
                                                entry_menu(ui, app, pane, e, count, false);
                                            });
                                        } else {
                                            if resp.clicked() || resp.double_clicked() {
                                                app.active_pane = pane;
                                                if e.is_dir {
                                                    app.act(Action::GoTo(e.path.clone()).in_pane(pane));
                                                } else {
                                                    app.act(Action::OpenPath(e.path.clone()).in_pane(pane));
                                                }
                                            }
                                            let ctx = ui.ctx().clone();
                                            resp.context_menu(|ui| ancestor_menu(ui, app, &ctx, e, pane));
                                        }
                                    }
                                });
                            });
                    });
                }

                // Preview column for the cursor/primary entry.
                let prev_bg = col(pal.preview);
                ui.allocate_ui_with_layout(vec2(preview_w, total_h), egui::Layout::top_down(Align::Min), |ui| {
                    ui.set_width(preview_w);
                    ui.set_height(total_h);
                    egui::Frame::new()
                        .fill(prev_bg)
                        .stroke(Stroke::new(1.0_f32, col(pal.border)))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(egui::Margin::same(10))
                        .show(ui, |ui| {
                            ui.set_width(preview_w - 20.0);
                            ui.label(RichText::new("PREVIEW").size(10.5).strong().color(col(pal.text_tertiary)));
                            ui.add_space(4.0);
                            match &preview_entry {
                                None => {
                                    ui.add_space(18.0);
                                    ui.label(RichText::new("Select an item to preview it.").size(12.0).color(col(pal.text_secondary)));
                                }
                                Some(entry) if entry.is_dir => {
                                    let (ir, _) = ui.allocate_exact_size(vec2(58.0, 58.0), Sense::hover());
                                    ui.painter().rect_filled(Rect::from_center_size(ir.center(), vec2(58.0, 58.0)), CornerRadius::same(8), alpha(col(pal.text), 10));
                                    icons::folder_icon(ui.painter(), ir.shrink(4.0), folder);
                                    ui.add_space(4.0);
                                    ui.add(egui::Label::new(RichText::new(&entry.name).size(14.0).strong().color(col(pal.text))).wrap());
                                    ui.label(RichText::new("Folder").size(11.5).color(col(pal.text_secondary)));
                                    ui.add_space(4.0);
                                    ui.add(egui::Label::new(RichText::new(util::display_path(&entry.path)).size(11.0).color(col(pal.text_tertiary))).wrap());
                                    ui.add_space(8.0);
                                    if ui_util::primary_button(ui, "Open Folder", pal).clicked() {
                                        app.act(Action::OpenPath(entry.path.clone()).in_pane(pane));
                                    }
                                }
                                Some(entry) => {
                                    let stats = app.preview_for(entry).and_then(preview_ui::preview_stats);
                                    ui.add(egui::Label::new(RichText::new(&entry.name).size(14.0).strong().color(col(pal.text))).wrap());
                                    let sub = match &stats {
                                        Some(s) => format!("{} · {}", entry.kind_label(), s),
                                        None => format!("{} · {}", entry.kind_label(), util::human_size(entry.size)),
                                    };
                                    ui.label(RichText::new(sub).size(11.0).color(col(pal.text_secondary)));
                                    ui.add_space(6.0);
                                    ui_util::hline(ui, pal);
                                    ui.add_space(6.0);
                                    let max_h = (total_h - 130.0).clamp(80.0, 560.0);
                                    let is_both = matches!(app.preview.as_ref().map(|(_, d)| d), Some(PreviewData::Text { .. }) | Some(PreviewData::Json { .. }));
                                    let is_image = matches!(app.preview.as_ref().map(|(_, d)| d), Some(PreviewData::Image { .. }));
                                    let path = entry.path.clone();
                                    if is_both {
                                        ScrollArea::both().id_salt("columns-prev-text").max_height(max_h).auto_shrink([false, false]).show(ui, |ui| {
                                            if let Some((_, data)) = app.preview.as_ref() {
                                                preview_ui::preview_ui(ui, data, &path, pal, &mut app.thumbs, 200.0);
                                            }
                                        });
                                    } else if is_image {
                                        if let Some((_, data)) = app.preview.as_ref() {
                                            preview_ui::preview_ui(ui, data, &path, pal, &mut app.thumbs, max_h.min(220.0));
                                        }
                                    } else {
                                        ScrollArea::vertical().id_salt("columns-prev-other").max_height(max_h).auto_shrink([false, false]).show(ui, |ui| {
                                            if let Some((_, data)) = app.preview.as_ref() {
                                                preview_ui::preview_ui(ui, data, &path, pal, &mut app.thumbs, 200.0);
                                            }
                                        });
                                    }
                                    ui.add_space(6.0);
                                    ui.horizontal(|ui| {
                                        if ui_util::subtle_button(ui, "Quick Look", pal).clicked() {
                                            app.act(Action::QuickLook.in_pane(pane));
                                        }
                                        if ui_util::subtle_button(ui, "Open", pal).clicked() {
                                            app.act(Action::OpenPath(entry.path.clone()).in_pane(pane));
                                        }
                                    });
                                }
                            }
                        });
                });
            });
        });
    typeahead_chip(ui, app, tab_idx, pane, pal);
}

// ---------------------------------------------------------------------------
// Gallery view: large preview over a virtualised filmstrip
// ---------------------------------------------------------------------------

fn show_gallery(ui: &mut Ui, app: &mut FilezApp, pane: usize, tab_idx: usize, pal: &ThemePalette) {
    if let Some(err) = app.panes[pane].tabs.get(tab_idx).and_then(|t| t.error.clone()) {
        error_state(ui, app, pane, &err, pal);
        return;
    }
    let (n, tab_id, primary_idx) = match app.panes[pane].tabs.get(tab_idx) {
        Some(t) => {
            if t.entries.is_empty() {
                empty_tab_state(ui, app, pane, tab_idx, pal);
                return;
            }
            let idx = t
                .cursor
                .filter(|i| *i < t.entries.len())
                .or_else(|| t.entries.iter().position(|e| t.selection.contains(&e.path)))
                .unwrap_or(0);
            (t.entries.len(), t.id, idx)
        }
        None => return,
    };
    let entry = app.panes[pane].tabs[tab_idx].entries[primary_idx].clone();
    let stats = app.preview_for(&entry).and_then(preview_ui::preview_stats);
    let total_h = ui.available_height().max(220.0);
    let strip_h = (total_h * 0.30).clamp(124.0, 190.0);
    let top_h = (total_h - strip_h - 8.0).max(140.0);
    let full_w = ui.available_width();
    let folder = folder_color(pal);

    ui.allocate_ui_with_layout(vec2(full_w, top_h), egui::Layout::top_down(Align::Min), |ui| {
        ui.set_width(full_w);
        ui.set_height(top_h);
        // Header row: title on the left, actions on the right.
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let title_w = (ui.available_width() - 170.0).max(90.0);
            ui.allocate_ui_with_layout(vec2(title_w, 24.0), egui::Layout::left_to_right(Align::Center), |ui| {
                ui.add(egui::Label::new(RichText::new(&entry.name).size(15.0).strong().color(col(pal.text))).truncate());
            });
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                if ui_util::subtle_button(ui, "Open", pal).clicked() {
                    app.act(Action::OpenPath(entry.path.clone()).in_pane(pane));
                }
                if ui_util::subtle_button(ui, "Quick Look", pal).clicked() {
                    app.act(Action::QuickLook.in_pane(pane));
                }
            });
        });
        let mut meta = format!("{} · {} · {} of {}", entry.kind_label(), entry.size_text(&app.dir_sizes).unwrap_or_else(|| "—".into()), primary_idx + 1, n);
        if let Some(s) = &stats {
            meta.push_str(" · ");
            meta.push_str(s);
        }
        ui.label(RichText::new(meta).size(11.5).color(col(pal.text_secondary)));
        ui.add_space(5.0);
        let inner_h = (ui.available_height() - 2.0).max(80.0);
        egui::Frame::new()
            .fill(col(pal.preview))
            .stroke(Stroke::new(1.0_f32, col(pal.border)))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(egui::Margin::same(12))
            .show(ui, |ui| {
                ui.set_width((full_w - 26.0).max(80.0));
                ui.set_min_height((inner_h - 22.0).max(50.0));
                ui.set_max_height((inner_h - 2.0).max(60.0));
                if entry.is_dir {
                    ui.vertical_centered(|ui| {
                        ui.add_space((inner_h * 0.12).clamp(8.0, 60.0));
                        let (ir, _) = ui.allocate_exact_size(vec2(84.0, 84.0), Sense::hover());
                        icons::folder_icon(ui.painter(), ir.shrink(6.0), folder);
                        ui.add_space(8.0);
                        ui.add(egui::Label::new(RichText::new(&entry.name).size(17.0).strong().color(col(pal.text))).wrap());
                        ui.label(RichText::new(format!("Folder · {}", util::display_path(&entry.path))).size(12.0).color(col(pal.text_secondary)));
                        ui.add_space(10.0);
                        if ui_util::primary_button(ui, "Open Folder", pal).clicked() {
                            app.act(Action::OpenPath(entry.path.clone()).in_pane(pane));
                        }
                    });
                } else {
                    let is_both = matches!(app.preview.as_ref().map(|(_, d)| d), Some(PreviewData::Text { .. }) | Some(PreviewData::Json { .. }));
                    let is_image = matches!(app.preview.as_ref().map(|(_, d)| d), Some(PreviewData::Image { .. }));
                    let max_img = (inner_h - 46.0).clamp(90.0, 560.0);
                    let path = entry.path.clone();
                    if is_both {
                        ScrollArea::both().id_salt("gallery-preview-text").auto_shrink([false, false]).show(ui, |ui| {
                            if let Some((_, data)) = app.preview.as_ref() {
                                preview_ui::preview_ui(ui, data, &path, pal, &mut app.thumbs, max_img);
                            }
                        });
                    } else if is_image {
                        ui.vertical_centered(|ui| {
                            if let Some((_, data)) = app.preview.as_ref() {
                                preview_ui::preview_ui(ui, data, &path, pal, &mut app.thumbs, max_img);
                            }
                        });
                    } else {
                        ScrollArea::vertical().id_salt("gallery-preview-other").auto_shrink([false, false]).show(ui, |ui| {
                            if let Some((_, data)) = app.preview.as_ref() {
                                preview_ui::preview_ui(ui, data, &path, pal, &mut app.thumbs, max_img);
                            }
                        });
                    }
                }
            });
    });

    ui.add_space(6.0);

    // Filmstrip. Only visible tiles are built, so folders with thousands of
    // images stay responsive while the strip is scrolled horizontally.
    let strip_frame = egui::Frame::new()
        .fill(mix(col(pal.content), col(pal.sidebar), 0.55))
        .stroke(Stroke::new(1.0_f32, col(pal.border)))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::same(5));
    strip_frame.show(ui, |ui| {
        let tile_w = 134.0_f32;
        let tile_h = (ui.available_height().max(96.0) - 4.0).clamp(96.0, 190.0);
        let scroll_target = app.panes[pane].tabs.get_mut(tab_idx).and_then(|t| t.scroll_to.take());
        let mut area = ScrollArea::horizontal()
            .id_salt(("gallery-strip", tab_id))
            .auto_shrink([false, false])
            .max_height(tile_h);
        if let Some(t) = scroll_target {
            area = area.horizontal_scroll_offset((t as f32 * tile_w - tile_w * 2.0).max(0.0));
        }
        area.show_viewport(ui, |ui, viewport| {
            let total_w = n as f32 * tile_w;
            let (content_rect, _) = ui.allocate_exact_size(vec2(total_w, tile_h), Sense::hover());
            let start = ((viewport.min.x / tile_w).floor() as isize - 1).max(0) as usize;
            let end = (((viewport.max.x / tile_w).ceil() as usize) + 2).min(n);
            ui.spacing_mut().item_spacing.y = 0.0;
            for idx in start..end {
                let Some(e) = app.panes[pane].tabs.get(tab_idx).and_then(|t| t.entries.get(idx)).cloned() else { continue };
                let (selected, is_cursor) = match app.panes[pane].tabs.get(tab_idx) {
                    Some(t) => (t.selection.contains(&e.path), t.cursor == Some(idx)),
                    None => (false, false),
                };
                let tile_rect = Rect::from_min_size(
                    content_rect.min + vec2(idx as f32 * tile_w + 3.0, 2.0),
                    vec2(tile_w - 8.0, tile_h - 6.0),
                );
                let resp = ui.interact(tile_rect, ui.id().with(("strip-tile", tab_id, idx)), Sense::click_and_drag());
                let fill = if selected {
                    col(pal.selection)
                } else if resp.hovered() {
                    col(pal.hover)
                } else {
                    Color32::TRANSPARENT
                };
                let painter = ui.painter();
                if fill != Color32::TRANSPARENT {
                    painter.rect_filled(tile_rect, CornerRadius::same(8), fill);
                }
                if is_cursor {
                    painter.rect_stroke(tile_rect, CornerRadius::same(8), Stroke::new(1.3_f32, col(pal.accent)), StrokeKind::Inside);
                }
                let thumb_rect = Rect::from_min_size(
                    tile_rect.min + vec2(8.0, 6.0),
                    vec2(tile_rect.width() - 16.0, (tile_rect.height() - 30.0).max(30.0)),
                );
                let bucket = BUCKET_TILE;
                let thumb = if e.kind == FileKind::Image && !e.is_dir {
                    app.thumbs.request(&e.path, bucket);
                    app.thumbs.ready(&e.path, bucket)
                } else {
                    None
                };
                // Use a padded square icon area so folder/page glyphs look balanced.
                let glyph_rect = Rect::from_center_size(thumb_rect.center(), vec2(thumb_rect.width().min(thumb_rect.height()) * 0.82, thumb_rect.width().min(thumb_rect.height()) * 0.82));
                icons::entry_icon(painter, glyph_rect, &e, folder, thumb, &mut app.system_icons);
                let fg = if selected { col(pal.selected_text) } else { col(pal.text) };
                let label_y = tile_rect.bottom() - 11.0;
                painter.text(
                    pos2(tile_rect.center().x, label_y),
                    Align2::CENTER_CENTER,
                    ui_util::fit_px(&e.name, (tile_rect.width() - 12.0).max(20.0), 6.5),
                    FontId::proportional(11.5),
                    fg,
                );
                entry_drag_and_drop(ui, app, &resp, pane, tab_idx, &e);
                if resp.double_clicked() {
                    open_entry_at(app, pane, tab_idx, idx);
                } else if resp.clicked() {
                    select_entry(app, pane, tab_idx, idx, click_mods(ui));
                }
                if resp.secondary_clicked() {
                    hover_select(app, pane, tab_idx, idx, selected);
                }
                let search_mode = app.panes[pane].tabs.get(tab_idx).map(|t| t.search.is_some()).unwrap_or(false);
                resp.context_menu(|ui| {
                    let count = app.panes[pane]
                        .tabs
                        .get(tab_idx)
                        .map(|t| if t.selection.is_empty() { 1 } else { t.selection.len() })
                        .unwrap_or(1);
                    entry_menu(ui, app, pane, &e, count, search_mode);
                });
            }
        });
    });
    typeahead_chip(ui, app, tab_idx, pane, pal);
}

// ---------------------------------------------------------------------------
// Disk Usage view (squarified treemap + legend)
// ---------------------------------------------------------------------------

struct TmItem {
    name: String,
    size: u64,
    child: Option<usize>,
    is_dir: bool,
    path: PathBuf,
}

struct TmSnapshot {
    root_name: String,
    node_name: String,
    total: u64,
    file_count: usize,
    dir_count: usize,
    crumbs: Vec<(String, usize)>,
    items: Vec<TmItem>,
    selected: Option<usize>,
}

fn treemap_snapshot(app: &FilezApp) -> Option<TmSnapshot> {
    let root = app.treemap.node.as_ref()?;
    let mut cur = root;
    let mut crumbs: Vec<(String, usize)> = vec![(root.name.clone(), 0)];
    for (depth, &ci) in app.treemap.zoom.iter().enumerate() {
        let Some(child) = cur.children.get(ci) else { break };
        cur = child;
        crumbs.push((child.name.clone(), depth + 1));
    }
    let mut items: Vec<TmItem> = cur
        .children
        .iter()
        .enumerate()
        .map(|(ci, c)| TmItem {
            name: c.name.clone(),
            size: c.size,
            child: Some(ci),
            is_dir: c.is_dir,
            path: c.path.clone(),
        })
        .collect();
    if cur.other_count > 0 && cur.other_size > 0 {
        items.push(TmItem {
            name: format!("{} smaller items", cur.other_count),
            size: cur.other_size,
            child: None,
            is_dir: false,
            path: PathBuf::new(),
        });
    }
    items.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.name.cmp(&b.name)));
    Some(TmSnapshot {
        root_name: root.name.clone(),
        node_name: cur.name.clone(),
        total: cur.size,
        file_count: cur.file_count,
        dir_count: cur.dir_count,
        crumbs,
        items,
        selected: app.treemap.selected,
    })
}

fn show_disk_usage(ui: &mut Ui, app: &mut FilezApp, pane: usize, tab_idx: usize, pal: &ThemePalette) {
    let cwd = match app.panes[pane].tabs.get(tab_idx) {
        Some(t) => t.cwd.clone(),
        None => return,
    };
    if app.treemap.root != cwd {
        app.start_treemap_scan(&cwd);
    }
    let scanning = app.treemap.scanning;
    let zoom_depth = app.treemap.zoom.len();
    let snapshot = if scanning { None } else { treemap_snapshot(app) };

    let mut pending_zoom: Option<usize> = None;
    let mut pending_zoom_out = false;
    let mut pending_crumb: Option<usize> = None;
    let mut pending_select: Option<usize> = None;
    let mut pending_reveal: Option<PathBuf> = None;
    let mut pending_rescan = false;
    let mut pending_cancel = false;

    // Toolbar.
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (ir, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
        icons::ui_icon(ui.painter(), ir, UiIcon::Disk, col(pal.accent));
        let title = snapshot.as_ref().map(|s| s.root_name.clone()).unwrap_or_else(|| dir_label(&cwd));
        ui.label(RichText::new(title).size(14.0).strong().color(col(pal.text)));
        if let Some(s) = &snapshot {
            ui.label(
                RichText::new(format!(
                    "{} · {} files · {} folders",
                    util::human_size(s.total),
                    util::human_count(s.file_count),
                    util::human_count(s.dir_count)
                ))
                .size(11.5)
                .color(col(pal.text_secondary)),
            );
        } else if scanning {
            ui.label(RichText::new("scanning…").size(11.5).color(col(pal.text_tertiary)));
        }
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            if ui_util::subtle_button(ui, "Rescan", pal).clicked() {
                pending_rescan = true;
            }
            if zoom_depth > 0 && ui_util::subtle_button(ui, "Zoom Out", pal).clicked() {
                pending_zoom_out = true;
            }
        });
    });

    if scanning {
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() * 0.28).clamp(24.0, 140.0));
            ui.spinner();
            ui.add_space(8.0);
            ui.label(RichText::new(format!("Measuring “{}”…", dir_label(&cwd))).size(14.5).strong().color(col(pal.text)));
            ui.add_space(3.0);
            ui.label(RichText::new("Sizes are exact across the whole tree. Very large folders can take a moment.").size(12.0).color(col(pal.text_secondary)));
            ui.add_space(12.0);
            if ui_util::subtle_button(ui, "Cancel Scan", pal).clicked() {
                pending_cancel = true;
            }
        });
        if pending_rescan {
            app.start_treemap_scan(&cwd);
        } else if pending_cancel {
            app.treemap.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        return;
    }

    let Some(snap) = snapshot else {
        empty_state(ui, UiIcon::Disk, "No disk usage data", "Press Rescan to measure this folder again, or switch to another view.", pal);
        if pending_rescan {
            app.start_treemap_scan(&cwd);
        }
        return;
    };

    // Breadcrumb of the zoomed path.
    if snap.crumbs.len() > 1 {
        ui.add_space(3.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for (i, (name, depth)) in snap.crumbs.iter().enumerate() {
                let is_last = i + 1 == snap.crumbs.len();
                let fg = if is_last { col(pal.text) } else { col(pal.text_secondary) };
                if ui.add(egui::Button::new(RichText::new(ui_util::shorten(name, 28)).size(12.0).color(fg)).frame(false)).clicked() && !is_last {
                    pending_crumb = Some(*depth);
                }
                if !is_last {
                    ui.label(RichText::new("›").size(12.0).color(col(pal.text_tertiary)));
                }
            }
        });
    }
    ui.add_space(5.0);

    let area = ui.available_size();
    let area_w = area.x.max(120.0);
    let area_h = area.y.max(160.0);
    let legend_w = if area_w >= 620.0 { 238.0 } else { 0.0 };
    let gap = if legend_w > 0.0 { 10.0 } else { 0.0 };
    let canvas_w = (area_w - legend_w - gap).max(80.0);

    let n_items = snap.items.len();
    let total = snap.total.max(1);
    let mut canvas_hover: Option<usize> = None;

    // Compute the treemap layout before painting so hover hit-testing is exact.
    let cells = treemap::squarify(
        &snap.items.iter().map(|i| i.size as f64).collect::<Vec<_>>(),
        treemap::Rect::new(0.0, 0.0, canvas_w, area_h),
    );

    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        let (canvas_rect, resp) = ui.allocate_exact_size(vec2(canvas_w, area_h), Sense::click());
        let bg = mix(col(pal.preview), col(pal.content), 0.35);
        let painter = ui.painter_at(canvas_rect);
        painter.rect_filled(canvas_rect, CornerRadius::same(8), bg);

        if n_items == 0 || snap.total == 0 {
            painter.text(canvas_rect.center(), Align2::CENTER_CENTER, "Nothing to measure here", FontId::proportional(13.5), col(pal.text_tertiary));
        } else {
            let local_hover = resp.hover_pos().map(|p| (p.x - canvas_rect.left(), p.y - canvas_rect.top()));
            let hovered_idx: Option<usize> = local_hover.and_then(|(lx, ly)| {
                cells.iter().find(|c| c.rect.contains(lx, ly)).map(|c| c.index)
            });
            canvas_hover = hovered_idx;
            let dark_plate = Color32::from_rgb(20, 24, 32);
            for cell in &cells {
                let Some(item) = snap.items.get(cell.index) else { continue };
                let r = Rect::from_min_size(
                    pos2(canvas_rect.left() + cell.rect.x, canvas_rect.top() + cell.rect.y),
                    vec2(cell.rect.w, cell.rect.h),
                )
                .shrink(1.0);
                if r.width() < 1.0 || r.height() < 1.0 {
                    continue;
                }
                let kind = FileKind::from_name(&item.name, item.is_dir, false);
                let base = preview_ui::kind_color(kind);
                let hovered = hovered_idx == Some(cell.index);
                let selected = snap.selected == Some(cell.index);
                let mut fill = mix(base, dark_plate, if pal.dark { 0.34 } else { 0.26 });
                if hovered {
                    fill = mix(fill, Color32::WHITE, 0.16);
                } else if selected {
                    fill = mix(fill, Color32::WHITE, 0.08);
                }
                painter.rect_filled(r, CornerRadius::same(3), fill);
                let (stroke_w, stroke_c) = if selected {
                    (2.0, col(pal.accent))
                } else if hovered {
                    (1.4, Color32::from_white_alpha(190))
                } else {
                    (1.0_f32, Color32::from_black_alpha(60))
                };
                painter.rect_stroke(r, CornerRadius::same(3), Stroke::new(stroke_w, stroke_c), StrokeKind::Inside);

                if r.width() >= 36.0 && r.height() >= 19.0 {
                    let name = ui_util::fit_px(&item.name, (r.width() - 12.0).max(12.0), 6.2);
                    if !name.is_empty() {
                        painter.text(pos2(r.left() + 6.0, r.top() + 6.0), Align2::LEFT_TOP, name, FontId::proportional(11.5), Color32::from_rgb(246, 248, 252));
                    }
                    if r.height() >= 35.0 && r.width() >= 62.0 {
                        let pct = item.size as f64 / total as f64 * 100.0;
                        let sub = format!("{} · {:.1}%", util::human_size(item.size), pct);
                        painter.text(
                            pos2(r.left() + 6.0, r.top() + 21.0),
                            Align2::LEFT_TOP,
                            ui_util::fit_px(&sub, r.width() - 10.0, 5.9),
                            FontId::proportional(10.0),
                            Color32::from_white_alpha(205),
                        );
                    }
                }
            }
        }
        painter.rect_stroke(canvas_rect, CornerRadius::same(8), Stroke::new(1.0_f32, col(pal.border)), StrokeKind::Inside);

        // Hover tooltip and clicks.
        let hovered_item: Option<&TmItem> = canvas_hover.and_then(|i| snap.items.get(i));
        let resp = if let Some(item) = hovered_item {
            let pct = item.size as f64 / total as f64 * 100.0;
            let hint = if item.is_dir && item.child.is_some() {
                "\nClick to zoom in"
            } else if item.child.is_some() {
                "\nDouble-click to reveal in the folder"
            } else {
                ""
            };
            resp.on_hover_text(format!("{}\n{} · {:.1}%{}", item.name, util::human_size(item.size), pct, hint))
        } else {
            resp
        };
        if resp.clicked() {
            if let Some(item) = hovered_item {
                if item.is_dir {
                    if let Some(ci) = item.child {
                        pending_zoom = Some(ci);
                    }
                } else if item.child.is_some() {
                    if let Some(hi) = canvas_hover {
                        pending_select = Some(hi);
                    }
                }
            }
        }
        if resp.double_clicked() {
            if let Some(item) = hovered_item {
                if item.child.is_some() && !item.path.as_os_str().is_empty() {
                    pending_reveal = Some(item.path.clone());
                }
            }
        }

        // Legend: ranked list with sizes, percentages and click-to-zoom.
        if legend_w > 0.0 {
            ui.allocate_ui_with_layout(vec2(legend_w, area_h), egui::Layout::top_down(Align::Min), |ui| {
                ui.set_width(legend_w);
                ui.set_height(area_h);
                egui::Frame::new()
                    .fill(col(pal.sidebar))
                    .stroke(Stroke::new(1.0_f32, col(pal.border)))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(egui::Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_width(legend_w - 18.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(ui_util::fit_px(&snap.node_name, legend_w - 80.0, 7.0)).size(12.5).strong().color(col(pal.text)));
                            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                                ui.label(RichText::new(util::human_size(snap.total)).size(11.0).color(col(pal.text_secondary)));
                            });
                        });
                        ui.label(RichText::new("Largest items · click a folder to zoom").size(10.5).color(col(pal.text_tertiary)));
                        ui.add_space(3.0);
                        ui_util::hline(ui, pal);
                        ui.add_space(2.0);
                        ScrollArea::vertical()
                            .id_salt(("treemap-legend", snap.crumbs.len()))
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                                let w = ui.available_width();
                                for (i, item) in snap.items.iter().enumerate() {
                                    let selected = snap.selected == Some(i);
                                    let (rect, lresp) = ui.allocate_exact_size(vec2(w, 34.0), Sense::click());
                                    let fill = if selected {
                                        col(pal.selection)
                                    } else if lresp.hovered() || canvas_hover == Some(i) {
                                        col(pal.hover)
                                    } else {
                                        Color32::TRANSPARENT
                                    };
                                    let p = ui.painter();
                                    if fill != Color32::TRANSPARENT {
                                        p.rect_filled(rect, CornerRadius::same(5), fill);
                                    }
                                    let fg = if selected { col(pal.selected_text) } else { col(pal.text) };
                                    let fg2 = if selected { alpha(col(pal.selected_text), 200) } else { col(pal.text_secondary) };
                                    let kind = FileKind::from_name(&item.name, item.is_dir, false);
                                    let strip = Rect::from_min_size(rect.min + vec2(2.0, 6.0), vec2(4.0, 22.0));
                                    p.rect_filled(strip, CornerRadius::same(2), preview_ui::kind_color(kind));
                                    let pct = item.size as f64 / total as f64 * 100.0;
                                    let size_text = ui_util::fit_px(&util::short_size(item.size), 58.0, 6.2);
                                    p.text(pos2(rect.left() + 12.0, rect.top() + 9.0), Align2::LEFT_CENTER, ui_util::fit_px(&item.name, (rect.width() - 78.0).max(20.0), 6.6), FontId::proportional(12.0), fg);
                                    p.text(pos2(rect.right() - 3.0, rect.top() + 9.0), Align2::RIGHT_CENTER, size_text, FontId::proportional(11.0), fg2);
                                    let sub = if item.is_dir { format!("Folder · {:.1}%", pct) } else { format!("{:.1}% of total", pct) };
                                    p.text(pos2(rect.left() + 12.0, rect.top() + 24.0), Align2::LEFT_CENTER, sub, FontId::proportional(10.0), fg2);
                                    if item.is_dir && item.child.is_some() {
                                        let cr = Rect::from_center_size(pos2(rect.right() - 10.0, rect.top() + 24.0), vec2(12.0, 12.0));
                                        icons::ui_icon(p, cr, UiIcon::ChevronRight, fg2);
                                    }
                                    if lresp.clicked() {
                                        if item.is_dir {
                                            if let Some(ci) = item.child {
                                                pending_zoom = Some(ci);
                                            }
                                        } else if item.child.is_some() {
                                            pending_select = Some(i);
                                        }
                                    }
                                    if lresp.double_clicked() && item.child.is_some() && !item.path.as_os_str().is_empty() {
                                        pending_reveal = Some(item.path.clone());
                                    }
                                    if let Some(ci) = item.child {
                                        lresp.on_hover_text(format!("{}\n{} · {:.1}%", item.name, util::human_size(item.size), pct));
                                        let _ = ci;
                                    }
                                }
                            });
                    });
            });
        }
    });

    if pending_rescan {
        app.start_treemap_scan(&cwd);
        return;
    }
    if let Some(depth) = pending_crumb {
        app.treemap.zoom.truncate(depth);
        app.treemap.selected = None;
    } else if pending_zoom_out {
        app.treemap.zoom.pop();
        app.treemap.selected = None;
    } else if let Some(ci) = pending_zoom {
        app.treemap.zoom.push(ci);
        app.treemap.selected = None;
    } else if let Some(sel) = pending_select {
        app.treemap.selected = Some(sel);
    }
    if let Some(path) = pending_reveal {
        app.act(Action::RevealPath(path).in_pane(pane));
    }
}

// VIEWS_CONTINUE

#[cfg(test)]
mod tests {
    use super::{drag_source_paths, list_background, results_view, ViewMode};
    use eframe::egui;
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};

    #[test]
    fn list_background_does_not_intercept_sort_header_clicks() {
        let ctx = egui::Context::default();
        let mut header_center = egui::Pos2::ZERO;
        let mut clicked = false;
        let mut frame = |events| {
            let input = egui::RawInput { events, ..Default::default() };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(200.0, 29.0), egui::Sense::click());
                    header_center = rect.center();
                    let header = ui.interact(rect, ui.id().with("sort-header"), egui::Sense::click());
                    clicked |= header.clicked();
                    let background = list_background(ui, 1);
                    assert!(!background.rect.intersects(rect) || background.rect.top() >= rect.bottom());
                });
            });
            header_center
        };
        let pos = frame(Vec::new());
        frame(vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
            pos, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE,
        }]);
        frame(vec![egui::Event::PointerButton {
            pos, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE,
        }]);
        assert!(clicked);
    }

    #[test]
    fn dragging_a_selected_file_includes_the_selection() {
        let selection = BTreeSet::from([PathBuf::from("/a"), PathBuf::from("/b")]);
        assert_eq!(drag_source_paths(&selection, Path::new("/a")), vec![PathBuf::from("/a"), PathBuf::from("/b")]);
        assert_eq!(drag_source_paths(&selection, Path::new("/c")), vec![PathBuf::from("/c")]);
    }

    #[test]
    fn tag_and_search_results_use_a_flat_view() {
        assert_eq!(results_view(ViewMode::Columns, true), ViewMode::List);
        assert_eq!(results_view(ViewMode::DiskUsage, true), ViewMode::List);
        assert_eq!(results_view(ViewMode::Columns, false), ViewMode::Columns);
        assert_eq!(results_view(ViewMode::Icons, true), ViewMode::Icons);
    }
}
