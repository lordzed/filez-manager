//! Chrome around the file views: tab strip, toolbar, search bar, sidebar,
//! inspector and status bar.

use eframe::egui::{
    self, Align, Align2, Color32, Context, CornerRadius, FontId, Frame, Id, Key, Label, Layout, Margin, Rect, RichText, ScrollArea, Sense, Stroke, TextEdit, Ui,
};
use std::path::{Component, Path, PathBuf};

use filez_core::fs_ops;
use filez_core::ops::TransferKind;
use filez_core::model::{self, FileEntry};
use filez_core::prefs::ViewMode;
use filez_core::search::IndexState;
use filez_core::theme::ThemePalette;
use filez_core::util;

use crate::app::FilezApp;
use crate::icons::{self, UiIcon};
use crate::preview_ui;
use crate::state::{Action, DropMenu, InternalDragPayload, ToastKind};
use crate::theme_map::{alpha, col, mix};
use crate::util as ui_util;
use crate::views;

pub const SEARCH_ID: &str = "filez-search-field";
pub const LOCATION_ID: &str = "filez-location-field";

// ---------------------------------------------------------------------------
// Top bar
// ---------------------------------------------------------------------------

pub fn top_bar(ctx: &Context, app: &mut FilezApp) {
    let pal = app.palette;
    egui::TopBottomPanel::top("filez-top")
        .frame(
            Frame::new()
                .fill(col(pal.chrome))
                .stroke(Stroke::new(1.0_f32, col(pal.border)))
                .inner_margin(Margin { left: 8, right: 8, top: 4, bottom: 4 }),
        )
        .show(ctx, |ui| {
            if !app.dual && app.panes[app.active_pane].tabs.len() > 1 {
                tab_strip(ui, app, app.active_pane, &pal);
                ui.add_space(5.0);
            }
            toolbar_row(ui, app, &pal);
            if app.active_tab().search.is_some() {
                ui.add_space(3.0);
                search_row(ui, app, &pal);
            }
            search_info_strip(ui, app);
        });
}

pub(crate) fn apply_internal_drop(
    app: &mut FilezApp,
    pane_idx: usize,
    tab_idx: Option<usize>,
    dest: &Path,
    sources: Vec<PathBuf>,
    ctx: &Context,
) {
    if sources.is_empty() { return; }
    app.active_pane = pane_idx;
    if let Some(idx) = tab_idx {
        app.set_active_tab(pane_idx, idx);
    }
    // The drop only selects a destination. The menu determines the operation.
    let position = ctx.pointer_interact_pos().unwrap_or_else(|| ctx.screen_rect().center());
    app.drop_menu = Some(DropMenu { sources, destination: dest.to_path_buf(), position });
}

/// Show the action chooser after a drop, before starting any file operation.
pub(crate) fn show_drop_menu(ctx: &Context, app: &mut FilezApp) {
    let Some(menu) = app.drop_menu.as_ref() else { return };
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
        app.drop_menu = None;
        return;
    }
    let screen = ctx.screen_rect();
    let position = egui::pos2(
        menu.position.x.clamp(screen.left(), (screen.right() - 180.0).max(screen.left())),
        menu.position.y.clamp(screen.top(), (screen.bottom() - 150.0).max(screen.top())),
    );
    let pal = app.palette;
    let mut choice = None;
    let menu_id = Id::new("filez-drop-menu");
    ctx.memory_mut(|memory| memory.set_modal_layer(egui::LayerId::new(egui::Order::Foreground, menu_id)));
    let area = egui::Area::new(menu_id)
        .order(egui::Order::Foreground)
        .fixed_pos(position)
        .show(ctx, |ui| {
            Frame::new()
                .fill(col(pal.chrome))
                .stroke(Stroke::new(1.0_f32, col(pal.border)))
                .corner_radius(CornerRadius::same(7))
                .inner_margin(Margin::same(6))
                .show(ui, |ui| {
                    ui.set_min_width(150.0);
                    for (index, (label, icon, theme_name)) in [
                        ("Copy Here", UiIcon::Copy, "edit-copy"),
                        ("Move Here", UiIcon::Move, "go-jump"),
                        ("Link Here", UiIcon::CopyPath, "insert-link"),
                        ("Cancel", UiIcon::Close, "dialog-cancel"),
                    ].into_iter().enumerate() {
                        if index == 3 { ui.separator(); }
                        let (rect, response) = ui.allocate_exact_size(egui::vec2(150.0, 26.0), Sense::click());
                        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
                        let highlighted = response.hovered() || response.is_pointer_button_down_on();
                        let painter = ui.painter();
                        if highlighted {
                            painter.rect_filled(rect, CornerRadius::same(5), col(pal.selection));
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        let fg = if highlighted { col(pal.selected_text) } else { col(pal.text) };
                        let icon_rect = Rect::from_center_size(
                            egui::pos2(rect.left() + 14.0, rect.center().y),
                            egui::vec2(16.0, 16.0),
                        );
                        if let Some(texture) = app.system_icons.symbolic_texture(ui.ctx(), vec![theme_name.into()]) {
                            painter.image(texture, icon_rect, Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)), fg);
                        } else {
                            icons::ui_icon(painter, icon_rect, icon, fg);
                        }
                        painter.text(
                            egui::pos2(rect.left() + 29.0, rect.center().y),
                            Align2::LEFT_CENTER, label, FontId::proportional(13.0), fg,
                        );
                        if response.clicked() { choice = Some(index); }
                    }
                });
        });
    let outside = ctx.input(|i| {
        i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !area.response.rect.contains(p))
    });
    if outside { choice = Some(3); }
    let Some(choice) = choice else { return };
    let Some(menu) = app.drop_menu.take() else { return };
    match choice {
        0 | 1 => {
            let kind = if choice == 0 { TransferKind::Copy } else { TransferKind::Move };
            if kind == TransferKind::Move && menu.sources.iter().all(|p| p.parent() == Some(menu.destination.as_path())) {
                app.push_toast("Items are already in this folder", ToastKind::Info);
            } else {
                app.request_transfer(kind, menu.sources, &menu.destination, app.prefs.verify_copies, false);
            }
        }
        2 => {
            let mut created = Vec::new();
            let mut errors = Vec::new();
            for source in &menu.sources {
                match filez_core::fs_ops::create_drop_link(source, &menu.destination) {
                    Ok(path) => created.push(path),
                    Err(err) => errors.push(format!("{}: {err}", source.display())),
                }
            }
            if !created.is_empty() {
                let count = created.len();
                app.log.record(filez_core::history::UndoAction::Create { paths: created }, format!("Created {count} link(s)"));
                app.push_toast(format!("Created {count} link(s)"), ToastKind::Success);
            }
            if !errors.is_empty() {
                app.push_toast(format!("Could not create {} link(s): {}", errors.len(), errors[0]), ToastKind::Error);
            }
        }
        _ => {}
    }
}

fn paint_tab_drop_hud(ui: &Ui, text: &str, pal: &ThemePalette) {
    let Some(pointer) = ui.ctx().pointer_interact_pos() else { return };
    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    let painter = ui
        .ctx()
        .layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("filez-tab-drop-hud")));
    let galley = painter.layout_no_wrap(text.to_string(), FontId::proportional(11.5), col(pal.text));
    let pad = egui::vec2(9.0, 5.0);
    let size = galley.size() + pad * 2.0;
    let screen = ui.ctx().screen_rect();
    let mut pos = pointer + egui::vec2(16.0, 18.0);
    if pos.x + size.x > screen.right() - 4.0 {
        pos.x = (pointer.x - 16.0 - size.x).max(screen.left() + 4.0);
    }
    if pos.y + size.y > screen.bottom() - 4.0 {
        pos.y = (pointer.y - 18.0 - size.y).max(screen.top() + 4.0);
    }
    let rect = Rect::from_min_size(pos, size);
    painter.rect_filled(rect, CornerRadius::same(7), col(pal.chrome));
    painter.rect_stroke(rect, CornerRadius::same(7), Stroke::new(1.0_f32, col(pal.accent)), egui::StrokeKind::Inside);
    painter.galley(rect.min + pad, galley, col(pal.text));
}

fn tab_strip(ui: &mut Ui, app: &mut FilezApp, pane_idx: usize, pal: &ThemePalette) {
    let tabs: Vec<(u64, String, bool, PathBuf)> = app.panes[pane_idx]
        .tabs
        .iter()
        .enumerate()
        .map(|(i, t)| (t.id, t.title(), i == app.panes[pane_idx].active, t.cwd.clone()))
        .collect();
    let multi = tabs.len() > 1;
    let mut closed: Option<usize> = None;
    let mut activate: Option<usize> = None;
    let mut dropped: Option<(usize, PathBuf, Vec<PathBuf>)> = None;
    ScrollArea::horizontal()
        .id_salt(("filez-tabstrip", pane_idx))
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for (i, (id, title, active, cwd)) in tabs.iter().enumerate() {
                    let text_w = (title.chars().count() as f32 * 6.9).min(190.0);
                    let w = text_w + if multi { 44.0 } else { 26.0 };
                    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 27.0), Sense::click());
                    let resp = resp.on_hover_text(format!("{title}\nDrop here to choose Copy, Move or Link"));
                    let drop_hover = resp.dnd_hover_payload::<InternalDragPayload>().is_some();
                    let p = ui.painter();
                    let fill = if drop_hover {
                        alpha(col(pal.accent), 46)
                    } else if *active {
                        col(pal.content)
                    } else if resp.hovered() {
                        col(pal.hover)
                    } else {
                        Color32::TRANSPARENT
                    };
                    p.rect_filled(rect, CornerRadius::same(7), fill);
                    if *active || drop_hover {
                        let stroke_col = if drop_hover { col(pal.accent) } else { col(pal.border) };
                        let stroke_w = if drop_hover { 1.8_f32 } else { 1.0_f32 };
                        p.rect_stroke(rect, CornerRadius::same(7), Stroke::new(stroke_w, stroke_col), egui::StrokeKind::Inside);
                    }
                    let fg = if *active || drop_hover { col(pal.text) } else { col(pal.text_secondary) };
                    let ir = Rect::from_center_size(egui::pos2(rect.left() + 15.0, rect.center().y), egui::vec2(13.0, 13.0));
                    icons::ui_icon(
                        p,
                        ir,
                        UiIcon::Folder,
                        if *active || drop_hover { col(pal.accent) } else { col(pal.text_tertiary) },
                    );
                    let label = ui_util::fit_px(title, text_w, 6.9);
                    p.text(egui::pos2(rect.left() + 26.0, rect.center().y), Align2::LEFT_CENTER, label, FontId::proportional(12.4), fg);
                    if multi {
                        let close_rect = Rect::from_center_size(egui::pos2(rect.right() - 13.0, rect.center().y), egui::vec2(16.0, 16.0));
                        let close_resp = ui.interact(close_rect, ui.id().with(("tab-close", pane_idx, *id)), Sense::click());
                        let c_fg = if close_resp.hovered() { col(pal.text) } else { col(pal.text_tertiary) };
                        if close_resp.hovered() {
                            p.rect_filled(close_rect, CornerRadius::same(4), alpha(col(pal.text), 22));
                        }
                        icons::ui_icon(p, close_rect.shrink(3.0), UiIcon::Close, c_fg);
                        if close_resp.clicked() {
                            closed = Some(i);
                        }
                    }
                    if resp.clicked() {
                        activate = Some(i);
                    }
                    if resp.middle_clicked() && multi {
                        closed = Some(i);
                    }
                    let release_payload = resp.dnd_release_payload::<InternalDragPayload>();
                    if let Some(payload) = release_payload {
                        dropped = Some((i, cwd.clone(), payload.sources.clone()));
                    } else if drop_hover {
                        let text = format!("Drop into \"{title}\"");
                        paint_tab_drop_hud(ui, &text, pal);
                    }
                }
                if icons::icon_button(ui, UiIcon::Plus, false, pal, "New tab (Ctrl+T)", &mut app.system_icons).clicked() {
                    app.active_pane = pane_idx;
                    app.act(Action::NewTab.in_pane(pane_idx));
                }
            });
        });
    if let Some((idx, dest, sources)) = dropped {
        apply_internal_drop(app, pane_idx, Some(idx), &dest, sources, ui.ctx());
        return;
    }
    if let Some(i) = closed {
        app.close_tab(pane_idx, i);
    } else if let Some(i) = activate {
        app.active_pane = pane_idx;
        app.set_active_tab(pane_idx, i);
    }
}

fn toolbar_row(ui: &mut Ui, app: &mut FilezApp, pal: &ThemePalette) {
    let cwd = app.active_tab().cwd.clone();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 3.0;
        if icons::icon_button(ui, UiIcon::Sidebar, app.sidebar_open, pal, "Toggle Sidebar", &mut app.system_icons).clicked() {
            app.act(Action::ToggleSidebar);
        }
        ui.add_space(5.0);
        if icons::icon_button(ui, UiIcon::Back, false, pal, "Back (Alt+Left)", &mut app.system_icons).clicked() {
            app.act(Action::Back);
        }
        if icons::icon_button(ui, UiIcon::Forward, false, pal, "Forward (Alt+Right)", &mut app.system_icons).clicked() {
            app.act(Action::Forward);
        }
        ui.add_space(4.0);
        // Reserve room for the view controls, inspector and search field.
        let location_width = (ui.available_width() - 420.0).clamp(64.0, 800.0);
        if app.location_edit.is_some() {
            location_edit(ui, app, pal, location_width);
        } else {
            location_bar(ui, app, pal, location_width, &cwd);
        }
        ui.add_space(5.0);
        if icons::icon_button(ui, UiIcon::Dual, app.dual, pal, "Toggle Dual Pane (Ctrl+\\)", &mut app.system_icons).clicked() {
            app.act(Action::ToggleDual);
        }
        let rv = app.prefs.resolved_view(&cwd);
        let show_view = if app.active_tab().search.is_some() { app.prefs.view } else { rv.view };
        Frame::new()
            .fill(col(pal.content))
            .stroke(Stroke::new(1.0_f32, col(pal.border)))
            .corner_radius(CornerRadius::same(7))
            .inner_margin(Margin::same(1))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    for (mode, icon) in [
                        (ViewMode::Icons, UiIcon::Grid),
                        (ViewMode::List, UiIcon::List),
                        (ViewMode::Columns, UiIcon::Columns),
                        (ViewMode::Gallery, UiIcon::Gallery),
                    ] {
                        let tip = format!("{} ({})", mode.label(), mode.shortcut());
                        if icons::icon_button(ui, icon, show_view == mode, pal, &tip, &mut app.system_icons).clicked() {
                            app.act(Action::View(mode));
                        }
                    }
                });
            });
        ui.menu_button(RichText::new("•••").size(12.0).color(col(pal.text_secondary)), |ui| {
            if ui.button("Enclosing Folder").clicked() {
                app.act(Action::Up);
                ui.close_menu();
            }
            if ui.button("Refresh").clicked() {
                app.act(Action::Refresh);
                ui.close_menu();
            }
            if ui.button("New Folder").clicked() {
                app.act(Action::NewFolder);
                ui.close_menu();
            }
            if ui.button("New Tab").clicked() {
                app.act(Action::NewTab);
                ui.close_menu();
            }
            if ui.button("Toggle Dual Pane").clicked() {
                app.act(Action::ToggleDual);
                ui.close_menu();
            }
            ui.separator();
            ui.label("Sort by");
            for (key, label) in [
                (filez_core::model::SortKey::Name, "Name"),
                (filez_core::model::SortKey::Size, "Size"),
                (filez_core::model::SortKey::Kind, "Kind"),
                (filez_core::model::SortKey::Modified, "Date Modified"),
                (filez_core::model::SortKey::Extension, "Extension"),
            ] {
                let current = rv.sort.key == key;
                let text = if current {
                    format!("{} · {}", if rv.sort.descending { "Descending" } else { "Ascending" }, label)
                } else {
                    format!("   {label}")
                };
                if ui.button(text).clicked() {
                    app.act(Action::SortBy(key));
                    ui.close_menu();
                }
            }
            ui.separator();
            if ui.button("Reverse Sort Order").clicked() {
                app.act(Action::ToggleSortDir);
                ui.close_menu();
            }
            if ui.button("Disk Usage").clicked() {
                app.act(Action::View(ViewMode::DiskUsage));
                ui.close_menu();
            }
            ui.separator();
            if ui.button("Rebuild Search Index").clicked() {
                app.act(Action::RebuildIndex);
                ui.close_menu();
            }
            if ui.button("Find Duplicate Files…").clicked() {
                app.act(Action::FindDuplicates);
                ui.close_menu();
            }
        });
        if icons::icon_button(ui, UiIcon::Inspector, app.inspector_open, pal, "Toggle Inspector (Ctrl+I)", &mut app.system_icons).clicked() {
            app.act(Action::ToggleInspector);
        }
        ui.add_space(4.0);
        let search_width = ui.available_width().clamp(120.0, 220.0);
        search_field(ui, app, pal, search_width);
    });
}


fn location_edit(ui: &mut Ui, app: &mut FilezApp, pal: &ThemePalette, width: f32) {
    let Some(mut text) = app.location_edit.take() else { return };
    let mut commit = false;
    let mut cancel = false;
    let resp = Frame::new()
        .fill(col(pal.content))
        .stroke(Stroke::new(1.0_f32, col(pal.accent)))
        .corner_radius(CornerRadius::same(7))
        .inner_margin(Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.set_width(width - 18.0);
            let resp = ui.add(
                TextEdit::singleline(&mut text)
                    .id(Id::new(LOCATION_ID))
                    .font(FontId::monospace(12.5))
                    .text_color(col(pal.text))
                    .frame(false)
                    .desired_width((width - 22.0).max(24.0))
                    .margin(Margin::symmetric(2, 2)),
            );
            resp
        })
        .inner;
    if app.location_focus {
        resp.request_focus();
        app.location_focus = false;
    }
    if resp.lost_focus() {
        let (enter, esc) = ui.input(|i| (i.key_pressed(Key::Enter), i.key_pressed(Key::Escape)));
        if esc {
            cancel = true;
        } else if enter {
            commit = true;
        } else {
            // Clicked elsewhere: keep the entered text as a committed navigation if it looks like a path.
            cancel = true;
        }
    }
    if ui.input(|i| i.key_pressed(Key::Escape)) && resp.has_focus() {
        cancel = true;
    }
    if cancel {
        app.location_focus = false;
        return;
    }
    if commit {
        let raw = text.trim().to_string();
        app.location_focus = false;
        if raw.is_empty() {
            return;
        }
        let expanded = util::clean_path(&util::expand_tilde(&raw));
        if expanded.is_dir() {
            let pane = app.active_pane;
            app.navigate(pane, &expanded, true);
        } else if expanded.is_file() {
            let parent = expanded.parent().map(Path::to_path_buf).unwrap_or_else(|| expanded.clone());
            let pane = app.active_pane;
            app.navigate(pane, &parent, true);
            app.replace_selection_with(&expanded);
        } else {
            app.push_toast(format!("Path not found: {raw}"), crate::state::ToastKind::Error);
            app.location_edit = Some(text);
            app.location_focus = true;
        }
        return;
    }
    app.location_edit = Some(text);
}

/// Keep the current folder visible, with omitted ancestors available from a menu.
fn visible_crumbs(widths: &[f32], available: f32) -> Vec<Option<usize>> {
    const SEPARATOR: f32 = 12.0;
    const OVERFLOW: f32 = 28.0;
    let total = widths.iter().sum::<f32>() + SEPARATOR * widths.len().saturating_sub(1) as f32;
    if total <= available || widths.len() <= 1 {
        return (0..widths.len()).map(Some).collect();
    }
    let last = widths.len() - 1;
    let mut used = widths[last] + OVERFLOW + SEPARATOR;
    let mut first_tail = last;
    while first_tail > 1 && used + widths[first_tail - 1] + SEPARATOR <= available {
        first_tail -= 1;
        used += widths[first_tail] + SEPARATOR;
    }
    let mut visible = Vec::new();
    if used + widths[0] + SEPARATOR <= available {
        visible.push(Some(0));
    }
    visible.push(None);
    visible.extend((first_tail..widths.len()).map(Some));
    visible
}

fn location_bar(ui: &mut Ui, app: &mut FilezApp, pal: &ThemePalette, width: f32, cwd: &Path) {
    let mut crumbs: Vec<(String, PathBuf)> = Vec::new();
    let mut acc = PathBuf::new();
    for comp in cwd.components() {
        match comp {
            Component::Prefix(p) => acc.push(p.as_os_str()),
            Component::RootDir => {
                acc.push(Component::RootDir.as_os_str());
                crumbs.push((std::path::MAIN_SEPARATOR.to_string(), acc.clone()));
            }
            Component::Normal(name) => {
                acc.push(name);
                crumbs.push((name.to_string_lossy().into_owned(), acc.clone()));
            }
            Component::CurDir | Component::ParentDir => acc.push(comp.as_os_str()),
        }
    }

    let mut goto = None;
    let mut edit = false;
    Frame::new()
        .fill(mix(col(pal.content), col(pal.chrome), 0.18))
        .stroke(Stroke::new(1.0_f32, col(pal.border)))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(Margin::symmetric(7, 3))
        .show(ui, |ui| {
            ui.set_width((width - 16.0).max(64.0));
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                let (folder, _) = ui.allocate_exact_size(egui::vec2(19.0, 22.0), Sense::hover());
                icons::ui_icon(ui.painter(), folder, UiIcon::Folder, col(pal.accent));
                let available = (ui.available_width() - 29.0).max(24.0);
                let font = FontId::proportional(12.5);
                let max_label = (available - 34.0).clamp(20.0, 200.0);
                let labels: Vec<String> = crumbs.iter().map(|(name, _)| {
                    let measure = |s: &str| ui.painter().layout_no_wrap(s.to_owned(), font.clone(), col(pal.text)).size().x;
                    if measure(name) <= max_label {
                        return name.clone();
                    }
                    let mut shortened = name.clone();
                    while !shortened.is_empty() && measure(&format!("{shortened}…")) > max_label {
                        shortened.pop();
                    }
                    format!("{shortened}…")
                }).collect();
                let widths: Vec<f32> = labels.iter().map(|s| {
                    ui.painter().layout_no_wrap(s.clone(), font.clone(), col(pal.text)).size().x + 14.0
                }).collect();
                let visible = visible_crumbs(&widths, available);
                ui.allocate_ui_with_layout(
                    egui::vec2(available, 22.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        for (position, item) in visible.iter().enumerate() {
                            if position > 0 {
                                let (sep, _) = ui.allocate_exact_size(egui::vec2(12.0, 20.0), Sense::hover());
                                icons::ui_icon(ui.painter(), sep.shrink(2.0), UiIcon::ChevronRight, col(pal.text_tertiary));
                            }
                            if let Some(idx) = *item {
                                let current = idx + 1 == crumbs.len();
                                let (rect, response) = ui.allocate_exact_size(egui::vec2(widths[idx], 22.0), Sense::click());
                                let fill = if current {
                                    mix(col(pal.content), col(pal.accent), 0.18)
                                } else if response.hovered() {
                                    col(pal.hover)
                                } else {
                                    Color32::TRANSPARENT
                                };
                                ui.painter().rect_filled(rect, CornerRadius::same(5), fill);
                                let color = if current { col(pal.text) } else { col(pal.text_secondary) };
                                ui.painter().text(rect.center(), Align2::CENTER_CENTER, &labels[idx], font.clone(), color);
                                if response.on_hover_text(crumbs[idx].1.to_string_lossy()).clicked() {
                                    goto = Some(crumbs[idx].1.clone());
                                }
                            } else {
                                ui.menu_button(RichText::new("…").size(14.0).color(col(pal.text_secondary)), |ui| {
                                    for (idx, (name, path)) in crumbs.iter().enumerate() {
                                        if !visible.contains(&Some(idx)) && ui.button(name).on_hover_text(path.to_string_lossy()).clicked() {
                                            goto = Some(path.clone());
                                            ui.close_menu();
                                        }
                                    }
                                });
                            }
                        }
                    },
                );
                let (rect, response) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), Sense::click());
                if response.hovered() {
                    ui.painter().rect_filled(rect, CornerRadius::same(5), col(pal.hover));
                }
                let c = rect.center();
                let stroke = Stroke::new(1.5_f32, col(pal.text_secondary));
                ui.painter().line_segment([c + egui::vec2(-4.0, 4.0), c + egui::vec2(4.0, -4.0)], stroke);
                ui.painter().line_segment([c + egui::vec2(1.5, -4.0), c + egui::vec2(4.0, -1.5)], stroke);
                if response.on_hover_text("Edit location (Ctrl+L)").clicked() {
                    edit = true;
                }
            });
        });
    if edit {
        app.location_edit = Some(cwd.to_string_lossy().into_owned());
        app.location_focus = true;
    }
    if let Some(path) = goto {
        app.navigate(app.active_pane, &path, true);
    }
}

fn search_field(ui: &mut Ui, app: &mut FilezApp, pal: &ThemePalette, width: f32) {
    let search_id = Id::new(SEARCH_ID);
    let focused = ui.memory(|m| m.has_focus(search_id));
    let field_w = (width - if app.search_input.is_empty() { 36.0 } else { 64.0 }).max(48.0);
    let stroke_col = if focused { col(pal.accent) } else { col(pal.border) };
    Frame::new()
        .fill(col(pal.content))
        .stroke(Stroke::new(1.0_f32, stroke_col))
        .corner_radius(CornerRadius::same(7))
        .inner_margin(Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let (ir, _) = ui.allocate_exact_size(egui::vec2(15.0, 15.0), Sense::hover());
                icons::ui_icon(ui.painter(), ir, UiIcon::Search, if focused { col(pal.accent) } else { col(pal.text_tertiary) });
                let resp = ui.add(
                    TextEdit::singleline(&mut app.search_input)
                        .id(search_id)
                        .hint_text(RichText::new("Search files…").size(12.5))
                        .font(FontId::proportional(13.0))
                        .text_color(col(pal.text))
                        .frame(false)
                        .desired_width(field_w)
                        .margin(Margin::symmetric(2, 3)),
                );
                if app.search_focus {
                    resp.request_focus();
                    app.search_focus = false;
                }
                if resp.changed() {
                    let now = app.now();
                    app.search_dirty_at = Some(now + 0.35);
                }
                let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                let escape = resp.has_focus() && ui.input(|i| i.key_pressed(Key::Escape));
                if enter {
                    app.search_dirty_at = None;
                    let raw = app.search_input.clone();
                    app.submit_search(&raw);
                    resp.request_focus();
                } else if escape {
                    if app.search_input.is_empty() {
                        resp.surrender_focus();
                        app.search_focus = false;
                    } else {
                        app.search_input.clear();
                        app.search_dirty_at = None;
                        app.submit_search("");
                        resp.surrender_focus();
                    }
                }
                if !app.search_input.is_empty()
                    && icons::icon_button(ui, UiIcon::Close, false, pal, "Clear search", &mut app.system_icons).clicked()
                {
                    app.search_input.clear();
                    app.search_dirty_at = None;
                    app.submit_search("");
                    app.search_focus = true;
                }
            });
        });
}

fn search_row(ui: &mut Ui, app: &mut FilezApp, pal: &ThemePalette) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        let has_search = app.active_tab().search.is_some();
        let scope_here = app.active_tab().search.as_ref().map(|s| s.scope_here).unwrap_or(false);
        let folder_label = app.active_tab().cwd.file_name()
            .map(|name| ui_util::shorten(&name.to_string_lossy(), 20))
            .unwrap_or_else(|| "This folder".into());
        ui.add_enabled_ui(has_search, |ui| {
            for (label, selected) in [("Everywhere", !scope_here), (folder_label.as_str(), scope_here)] {
                let fill = if selected { col(pal.selection) } else { col(pal.chrome) };
                let fg = if selected { col(pal.selected_text) } else { col(pal.text_secondary) };
                if ui.add(egui::Button::new(RichText::new(label).size(11.5).color(fg)).fill(fill).corner_radius(5)).clicked() && !selected {
                    app.act(Action::ToggleSearchScope);
                }
            }
        });
        if let Some(search) = app.active_tab().search.as_ref() {
            let count = search.last_docs;
            ui.label(RichText::new(format!("{count} result{}", if count == 1 { "" } else { "s" }))
                .size(11.5).color(col(pal.text_secondary)))
                .on_hover_text(search.query.describe());
        }

        // Index status menu.
        let st = app.index.status();
        let doc_count = app.index.doc_count();
        let label = match st.state {
            IndexState::Loading => "Index: not built".to_string(),
            IndexState::Scanning => format!("Indexing… {}", util::human_count(st.scanned)),
            IndexState::Ready => format!("Index: {}", util::human_count(doc_count)),
            IndexState::Error => "Index: error".to_string(),
        };
        ui.menu_button(RichText::new(label).size(12.0).color(col(pal.text_secondary)), |ui| {
            match st.state {
                IndexState::Error => {
                    if let Some(err) = &st.error {
                        ui.label(RichText::new(err).size(11.5).color(Color32::from_rgb(220, 90, 80)));
                    }
                }
                IndexState::Ready => {
                    ui.label(RichText::new(format!("{} indexed items", util::human_count(doc_count))).size(12.0));
                    if let Some(built) = st.last_built {
                        ui.label(RichText::new(format!("Built {}", util::format_modified(Some(util::from_unix_secs(built))))).size(11.5).color(col(pal.text_tertiary)));
                    }
                    let roots: Vec<String> = st.roots.iter().map(|r| util::abbreviate_home(r)).collect();
                    if !roots.is_empty() {
                        ui.label(RichText::new(format!("Roots: {}", roots.join(", "))).size(11.5).color(col(pal.text_tertiary)));
                    }
                }
                IndexState::Scanning => {
                    ui.label(RichText::new(format!("Scanning… {} items so far", util::human_count(st.scanned))).size(12.0));
                }
                IndexState::Loading => {
                    ui.label(RichText::new("Search the index in the background so plain-English and content searches work.").size(12.0));
                }
            }
            ui.separator();
            if ui.button("Rebuild Search Index").clicked() {
                app.act(Action::RebuildIndex);
                ui.close_menu();
            }
            if ui.add_enabled(st.state == IndexState::Scanning, egui::Button::new("Stop Index Scan")).clicked() {
                app.act(Action::CancelIndexScan);
                ui.close_menu();
            }
            if ui.button("Find Duplicate Files…").clicked() {
                app.act(Action::FindDuplicates);
                ui.close_menu();
            }
        });
        if st.state == IndexState::Scanning {
            ui.spinner();
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.button(RichText::new("Save Search").size(11.5)).clicked() {
                app.act(Action::SaveCurrentSearch);
            }
        });
    });
}

fn search_info_strip(ui: &mut Ui, app: &mut FilezApp) {
    let Some(search) = app.active_tab().search.as_ref() else { return };
    if search.query.errors.is_empty() {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        for error in &search.query.errors {
            ui_util::chip(ui, error, Color32::WHITE, Color32::from_rgb(190, 70, 60));
        }
    });
}

// ---------------------------------------------------------------------------
// Sidebar
// ---------------------------------------------------------------------------

fn recent_folder_label(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Root".to_owned())
}

fn side_item(ui: &mut Ui, pal: &ThemePalette, icon: UiIcon, label: &str, active: bool, trailing: Option<&str>) -> egui::Response {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 24.0), Sense::click());
    let p = ui.painter();
    if active {
        p.rect_filled(rect, CornerRadius::same(5), alpha(col(pal.accent), 38));
    } else if resp.hovered() {
        p.rect_filled(rect, CornerRadius::same(6), alpha(col(pal.text), 14));
    }
    let fg = col(pal.text);
    let ir = Rect::from_center_size(egui::pos2(rect.left() + 15.0, rect.center().y), egui::vec2(14.0, 14.0));
    icons::ui_icon(p, ir, icon, if active { fg } else { col(pal.text_secondary) });
    let trail_w = trailing.map(|t| t.chars().count() as f32 * 6.2 + 10.0).unwrap_or(0.0);
    let text = ui_util::fit_px(label, w - 32.0 - trail_w, 6.9);
    p.text(egui::pos2(rect.left() + 28.0, rect.center().y), Align2::LEFT_CENTER, text, FontId::proportional(12.8), fg);
    if let Some(t) = trailing {
        p.text(egui::pos2(rect.right() - 8.0, rect.center().y), Align2::RIGHT_CENTER, t, FontId::proportional(10.5), if active { fg } else { col(pal.text_tertiary) });
    }
    resp
}

fn highlight_drop_target(ui: &Ui, response: &egui::Response, pal: &ThemePalette) {
    let rect = response.rect.shrink(1.0);
    ui.painter().rect_filled(rect, CornerRadius::same(5), alpha(col(pal.accent), 42));
    ui.painter().rect_stroke(
        rect, CornerRadius::same(5), Stroke::new(1.5_f32, col(pal.accent)), egui::StrokeKind::Inside,
    );
}

fn sidebar_folder_drop(ui: &Ui, app: &mut FilezApp, response: &egui::Response, dest: &Path) {
    if !dest.is_dir() {
        return;
    }
    if response.dnd_hover_payload::<InternalDragPayload>().is_some() {
        highlight_drop_target(ui, response, &app.palette);
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if let Some(payload) = response.dnd_release_payload::<InternalDragPayload>() {
        let pane = app.active_pane;
        apply_internal_drop(app, pane, None, dest, payload.sources.clone(), ui.ctx());
    }
}

fn sidebar_tag_drop(ui: &Ui, app: &mut FilezApp, response: &egui::Response, tag: &str) {
    if response.dnd_hover_payload::<InternalDragPayload>().is_some() {
        highlight_drop_target(ui, response, &app.palette);
        ui.ctx().set_cursor_icon(egui::CursorIcon::Copy);
    }
    if let Some(payload) = response.dnd_release_payload::<InternalDragPayload>() {
        for path in &payload.sources {
            app.prefs.set_color_tag(path, tag);
        }
        app.save_prefs();
        app.refresh_tag_filters();
        app.push_toast(format!("Applied {tag} tag to {} item(s)", payload.sources.len()), ToastKind::Success);
    }
}

fn workspace_drop_folder(workspace: &filez_core::prefs::Workspace) -> Option<&Path> {
    let folders: Vec<&Path> = workspace.tabs.iter().map(PathBuf::as_path).filter(|p| p.is_dir()).collect();
    folders.get(workspace.active.min(folders.len().saturating_sub(1))).copied()
}

fn sidebar_heading(ui: &mut Ui, title: &str, pal: &ThemePalette) {
    ui.add_space(5.0);
    ui.label(RichText::new(title).size(11.5).strong().color(col(pal.text_tertiary)));
    ui.add_space(2.0);
}

fn place_icon(id: &str) -> UiIcon {
    match id {
        "home" => UiIcon::Home,
        "desktop" => UiIcon::Grid,
        "documents" => UiIcon::List,
        "downloads" => UiIcon::ChevronDown,
        "music" => UiIcon::Play,
        "pictures" => UiIcon::Gallery,
        "videos" => UiIcon::Play,
        _ => UiIcon::Folder,
    }
}

pub fn sidebar(ctx: &Context, app: &mut FilezApp) {
    let pal = app.palette;
    egui::SidePanel::left("filez-sidebar")
        .resizable(true)
        .default_width(176.0)
        .width_range(140.0..=300.0)
        .frame(
            Frame::new()
                .fill(col(pal.sidebar))
                .stroke(Stroke::new(1.0_f32, col(pal.border)))
                .inner_margin(Margin::symmetric(8, 8)),
        )
        .show(ctx, |ui| {
            ScrollArea::vertical().id_salt("filez-sidebar-scroll").auto_shrink([false, false]).show(ui, |ui| {
                let cwd = app.active_tab().cwd.clone();
                let active_pane = app.active_pane;

                // Favorites
                let favorites = app.prefs.favorites.clone();
                let has_favorites = !favorites.is_empty();
                if has_favorites {
                    sidebar_heading(ui, "Favorites", &pal);
                    for fav in favorites {
                        let label = fav.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| util::display_path(&fav));
                        let resp = side_item(ui, &pal, UiIcon::Star, &label, cwd == fav, None);
                        let resp = resp.on_hover_text(fav.to_string_lossy().to_string());
                        sidebar_folder_drop(ui, app, &resp, &fav);
                        if resp.clicked() {
                            app.act(Action::GoTo(fav.clone()));
                        }
                        resp.context_menu(|ui| {
                            if ui.button("Open").clicked() {
                                app.act(Action::GoTo(fav.clone()));
                                ui.close_menu();
                            }
                            if ui.button("Remove from Favorites").clicked() {
                                app.act(Action::ToggleFavorite.in_pane(active_pane));
                                app.pending_actions.push_back(Action::ToggleFavorite);
                                ui.close_menu();
                            }
                        });
                    }
                    ui.add_space(6.0);
                }

                // Places
                let places = app.places.clone();
                if !places.is_empty() || !app.prefs.custom_places.is_empty() {
                    sidebar_heading(ui, if has_favorites { "Places" } else { "Favorites" }, &pal);
                    for place in places {
                        if !place.path.is_dir() {
                            continue;
                        }
                        let resp = side_item(ui, &pal, place_icon(place.icon), &place.label, cwd == place.path, None)
                            .on_hover_text(place.path.to_string_lossy().to_string());
                        sidebar_folder_drop(ui, app, &resp, &place.path);
                        if let Some(tag) = app.prefs.color_tag(&place.path) {
                            let dot = match tag {
                                "red" => egui::Color32::from_rgb(220, 80, 70),
                                "orange" => egui::Color32::from_rgb(235, 145, 55),
                                "yellow" => egui::Color32::from_rgb(235, 205, 70),
                                "green" => egui::Color32::from_rgb(80, 185, 110),
                                "blue" => egui::Color32::from_rgb(75, 145, 220),
                                "purple" => egui::Color32::from_rgb(170, 105, 215),
                                _ => egui::Color32::TRANSPARENT,
                            };
                            ui.painter().circle_filled(egui::pos2(resp.rect.right() - 12.0, resp.rect.center().y), 4.0, dot);
                        }
                        if resp.clicked() {
                            app.act(Action::GoTo(place.path.clone()));
                        }
                        resp.context_menu(|ui| {
                            if ui.button("Open").clicked() {
                                app.act(Action::GoTo(place.path.clone()));
                                ui.close_menu();
                            }
                            if ui.button("Copy Path").clicked() {
                                ui.ctx().copy_text(place.path.to_string_lossy().to_string());
                                ui.close_menu();
                            }
                        });
                    }
                    for custom in app.prefs.custom_places.clone() {
                        if !custom.is_dir() {
                            continue;
                        }
                        let label = custom.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| util::display_path(&custom));
                        let resp = side_item(ui, &pal, UiIcon::Folder, &label, cwd == custom, None)
                            .on_hover_text(custom.to_string_lossy().to_string());
                        sidebar_folder_drop(ui, app, &resp, &custom);
                        if let Some(tag) = app.prefs.color_tag(&custom) {
                            let dot = match tag {
                                "red" => egui::Color32::from_rgb(220, 80, 70),
                                "orange" => egui::Color32::from_rgb(235, 145, 55),
                                "yellow" => egui::Color32::from_rgb(235, 205, 70),
                                "green" => egui::Color32::from_rgb(80, 185, 110),
                                "blue" => egui::Color32::from_rgb(75, 145, 220),
                                "purple" => egui::Color32::from_rgb(170, 105, 215),
                                _ => egui::Color32::TRANSPARENT,
                            };
                            ui.painter().circle_filled(egui::pos2(resp.rect.right() - 12.0, resp.rect.center().y), 4.0, dot);
                        }
                        if resp.clicked() {
                            app.act(Action::GoTo(custom.clone()));
                        }
                        resp.context_menu(|ui| {
                            if ui.button("Open").clicked() {
                                app.act(Action::GoTo(custom.clone()));
                                ui.close_menu();
                            }
                            if ui.button("Remove from Places").clicked() {
                                app.prefs.remove_custom_place(&custom);
                                app.save_prefs();
                                ui.close_menu();
                            }
                        });
                    }
                    // Trash shortcut.
                    let trash_icon = UiIcon::Trash;
                    if side_item(ui, &pal, trash_icon, "Trash", false, None).on_hover_text("Open the trash manager").clicked() {
                        app.act(Action::OpenTrash);
                    }
                    ui.add_space(6.0);
                }

                // Keep every color available, including the active color after its last tag is cleared.
                sidebar_heading(ui, "Tags", &pal);
                for (tag, label) in [
                    ("red", "Red"), ("orange", "Orange"), ("yellow", "Yellow"),
                    ("green", "Green"), ("blue", "Blue"), ("purple", "Purple"),
                ] {
                    let active = app.active_tab().tag_filter.as_deref() == Some(tag);
                    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 24.0), Sense::click());
                    let painter = ui.painter();
                    if active || resp.hovered() {
                        painter.rect_filled(rect, CornerRadius::same(5), alpha(col(pal.accent), if active { 38 } else { 18 }));
                    }
                    painter.circle_filled(egui::pos2(rect.left() + 15.0, rect.center().y), 5.0, views::tag_dot(Some(tag)));
                    painter.text(egui::pos2(rect.left() + 28.0, rect.center().y), Align2::LEFT_CENTER,
                        label, FontId::proportional(12.8), col(pal.text));
                    sidebar_tag_drop(ui, app, &resp, tag);
                    if resp.clicked() {
                        app.toggle_tag_filter(tag);
                    }
                }
                ui.add_space(6.0);

                // Mounted network locations (SMB/NFS/SSHFS/GVfs).
                // These use normal local PathBuf operations only after the OS
                // mount point is available; no passwords or remote credentials are stored.
                let network_locations = app.network_locations.clone();
                if !network_locations.is_empty() {
                    sidebar_heading(ui, "Network", &pal);
                    for location in &network_locations {
                        let connected = location.mount_point.is_dir();
                        let status = if connected { "Mounted" } else { "Disconnected" };
                        let resp = side_item(
                            ui,
                            &pal,
                            UiIcon::Disk,
                            &location.name,
                            cwd == location.mount_point,
                            Some(status),
                        )
                        .on_hover_text(format!("{}\nSource: {}\nFilesystem: {}", location.mount_point.to_string_lossy(), location.source, location.fs_type));
                        sidebar_folder_drop(ui, app, &resp, &location.mount_point);
                        if resp.clicked() && connected {
                            app.act(Action::GoTo(location.mount_point.clone()));
                        }
                        resp.context_menu(|ui| {
                            if ui.button("Open").clicked() {
                                if connected {
                                    app.act(Action::GoTo(location.mount_point.clone()));
                                } else {
                                    app.push_toast("Network share is disconnected", ToastKind::Info);
                                }
                                ui.close_menu();
                            }
                            if ui.button("Copy Mount Path").clicked() {
                                ui.ctx().copy_text(location.mount_point.to_string_lossy().to_string());
                                ui.close_menu();
                            }
                        });
                    }
                    ui.add_space(6.0);
                }

                // Cloud accounts (rclone remotes, mounted on demand).
                let cloud_accounts = app.prefs.cloud_accounts.clone();
                if !cloud_accounts.is_empty() {
                    sidebar_heading(ui, "Cloud", &pal);
                    for account in &cloud_accounts {
                        let mounted = app.cloud_mounts.is_mounted(&account.remote_name);
                        let mount_point = app.cloud_mount_point(account);
                        let status = if mounted { "Connected" } else { "Not mounted" };
                        let resp = side_item(ui, &pal, UiIcon::Disk, &account.display_name, mounted && cwd == mount_point, Some(status))
                            .on_hover_text(format!("{} · rclone remote: {}", account.provider, account.remote_name));
                        if resp.clicked() {
                            match app.connect_cloud_account(account) {
                                Ok(path) => app.act(Action::GoTo(path)),
                                Err(err) => app.push_toast(format!("Couldn’t mount cloud account: {err}"), ToastKind::Error),
                            }
                        }
                        resp.context_menu(|ui| {
                            if ui.button("Open").clicked() {
                                match app.connect_cloud_account(account) {
                                    Ok(path) => app.act(Action::GoTo(path)),
                                    Err(err) => app.push_toast(format!("Couldn’t mount cloud account: {err}"), ToastKind::Error),
                                }
                                ui.close_menu();
                            }
                            if mounted && ui.button("Disconnect").clicked() {
                                if let Err(err) = app.disconnect_cloud_account(account) {
                                    app.push_toast(format!("Couldn’t disconnect cloud account: {err}"), ToastKind::Error);
                                }
                                ui.close_menu();
                            }
                            if ui.button("Remove Account").clicked() {
                                let _ = app.disconnect_cloud_account(account);
                                app.prefs.remove_cloud_account(&account.id);
                                app.save_prefs();
                                ui.close_menu();
                            }
                        });
                    }
                    ui.add_space(6.0);
                }

                // Volumes
                let volumes = app.volumes.clone();
                if !volumes.is_empty() {
                    sidebar_heading(ui, "Volumes", &pal);
                    for vol in &volumes {
                        let label = if vol.name.is_empty() { util::abbreviate_home(&vol.mount_point) } else { vol.name.clone() };
                        let resp = side_item(ui, &pal, UiIcon::Disk, &label, cwd == vol.mount_point, None)
                            .on_hover_text(format!("{}\n{} free of {}", vol.mount_point.to_string_lossy(), util::human_size(vol.available), util::human_size(vol.total)));
                        sidebar_folder_drop(ui, app, &resp, &vol.mount_point);
                        if resp.clicked() {
                            app.act(Action::GoTo(vol.mount_point.clone()));
                        }
                        if vol.total > 0 {
                            let used_frac = vol.used() as f32 / vol.total as f32;
                            let _ = ui_util::progress_bar(ui, used_frac, &pal, 3.0);
                            ui.add_space(3.0);
                        }
                    }
                    ui.add_space(6.0);
                }

                // Saved searches
                let saved = app.prefs.saved_searches.clone();
                if !saved.is_empty() {
                    sidebar_heading(ui, "Saved Searches", &pal);
                    for s in saved {
                        let resp = side_item(ui, &pal, UiIcon::Search, &s.name, false, None).on_hover_text(&s.query);
                        if resp.clicked() {
                            app.act(Action::ApplySavedSearch(s.name.clone()));
                        }
                        resp.context_menu(|ui| {
                            if ui.button("Run Search").clicked() {
                                app.act(Action::ApplySavedSearch(s.name.clone()));
                                ui.close_menu();
                            }
                            if ui.button("Delete").clicked() {
                                app.act(Action::DeleteSavedSearch(s.name.clone()));
                                ui.close_menu();
                            }
                        });
                    }
                    ui.add_space(6.0);
                }

                // Workspaces
                let workspaces = app.prefs.workspaces.clone();
                if !workspaces.is_empty() {
                    sidebar_heading(ui, "Workspaces", &pal);
                    for (i, ws) in workspaces.iter().enumerate() {
                        let resp = side_item(ui, &pal, UiIcon::Dual, &ws.name, false, Some(&format!("{} tab{}", ws.tabs.len(), if ws.tabs.len() == 1 { "" } else { "s" })));
                        let resp = if let Some(dest) = workspace_drop_folder(ws) {
                            sidebar_folder_drop(ui, app, &resp, dest);
                            resp.on_hover_text(format!("Drop destination: {}", dest.display()))
                        } else {
                            resp
                        };
                        if resp.clicked() {
                            app.act(Action::OpenWorkspace(i));
                        }
                        resp.context_menu(|ui| {
                            if ui.button("Open Workspace").clicked() {
                                app.act(Action::OpenWorkspace(i));
                                ui.close_menu();
                            }
                            if ui.button("Delete Workspace").clicked() {
                                app.act(Action::DeleteWorkspace(i));
                                ui.close_menu();
                            }
                        });
                    }
                    ui.add_space(6.0);
                }

                // Recent folders
                let recents: Vec<(PathBuf, f64)> = app.prefs.frecency.top(util::now_unix(), 7);
                if !recents.is_empty() {
                    ui.add_space(5.0);
                    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 22.0), Sense::click());
                    let painter = ui.painter();
                    if response.hovered() {
                        painter.rect_filled(rect, CornerRadius::same(5), alpha(col(pal.text), 14));
                    }
                    painter.text(egui::pos2(rect.left() + 2.0, rect.center().y), Align2::LEFT_CENTER,
                        "Recent", FontId::proportional(11.5), col(pal.text_tertiary));
                    let arrow = Rect::from_center_size(egui::pos2(rect.right() - 9.0, rect.center().y), egui::vec2(13.0, 13.0));
                    icons::ui_icon(painter, arrow,
                        if app.prefs.recent_collapsed { UiIcon::ChevronRight } else { UiIcon::ChevronDown },
                        col(pal.text_tertiary));
                    if response.clicked() {
                        app.prefs.recent_collapsed = !app.prefs.recent_collapsed;
                        app.save_prefs();
                    }
                    let visible_recents = if app.prefs.recent_collapsed { 0 } else { recents.len() };
                    for (path, _score) in recents.into_iter().take(visible_recents) {
                        if !path.is_dir() || path == cwd {
                            continue;
                        }
                        let label = recent_folder_label(&path);
                        let resp = side_item(ui, &pal, UiIcon::Folder, &label, false, None);
                        if resp.clicked() {
                            app.act(Action::GoTo(path.clone()));
                        }
                        resp.context_menu(|ui| {
                            if ui.button("Open").clicked() {
                                app.act(Action::GoTo(path.clone()));
                                ui.close_menu();
                            }
                            if ui.button("Forget This Folder").clicked() {
                                app.prefs.frecency.remove(&util::clean_path(&path));
                                app.save_prefs();
                                ui.close_menu();
                            }
                        });
                    }
                    ui.add_space(6.0);
                }

                // Workspace save button at the bottom of the list.
                ui.add_space(4.0);
                ui_util::hline(ui, &pal);
                ui.add_space(4.0);
                if ui_util::subtle_button(ui, "Save Workspace", &pal).on_hover_text("Remember all open tabs and panes as a workspace").clicked() {
                    app.act(Action::SaveWorkspace);
                }
            });
        });
}

// ---------------------------------------------------------------------------
// Status bar
// ---------------------------------------------------------------------------

pub fn status_bar(ctx: &Context, app: &mut FilezApp) {
    let pal = app.palette;
    egui::TopBottomPanel::bottom("filez-status")
        .frame(
            Frame::new()
                .fill(col(pal.chrome))
                .stroke(Stroke::new(1.0_f32, col(pal.border)))
                .inner_margin(Margin::symmetric(12, 4)),
        )
        .show(ctx, |ui| {
            let tab = app.active_tab();
            let cwd = tab.cwd.clone();
            let n = tab.entries.len();
            let sel = tab.selection.len();
            let sel_size: u64 = tab.entries.iter().filter(|e| tab.selection.contains(&e.path) && !e.is_dir).map(|e| e.size).sum();
            let searching = tab.search.as_ref().map(|s| (s.last_docs, s.total_size));
            let active_transfers = app.transfers.active_count();
            let clip = app.clipboard.as_ref().map(|c| match c {
                crate::app::Clip::Copy(v) => ("Copied", v.len()),
                crate::app::Clip::Cut(v) => ("Cut", v.len()),
            });
            let free = fs_ops::free_space(&cwd);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let text_col = col(pal.text_secondary);
                match searching {
                    Some((count, total)) => {
                        ui.label(RichText::new(format!("{} result{} · {}", util::human_count(count), if count == 1 { "" } else { "s" }, util::human_size(total))).size(11.5).color(text_col));
                    }
                    None => {
                        let mut line = format!("{n} item{}", if n == 1 { "" } else { "s" });
                        if sel > 0 {
                            if sel == 1 && sel_size > 0 {
                                line.push_str(&format!(" · 1 selected ({})", util::human_size(sel_size)));
                            } else {
                                line.push_str(&format!(" · {sel} selected"));
                            }
                        }
                        ui.label(RichText::new(line).size(11.5).color(text_col));
                    }
                }
                if let Some((kind, count)) = clip {
                    ui.label(RichText::new("·").size(11.5).color(col(pal.text_tertiary)));
                    ui.label(RichText::new(format!("Clipboard: {count} {kind}")).size(11.5).color(col(pal.text_tertiary)));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if let Some(free) = free {
                        ui.label(RichText::new(format!("{} free", util::human_size(free))).size(11.5).color(text_col)).on_hover_text(util::abbreviate_home(&cwd));
                    }
                    if active_transfers > 0 {
                        let resp = ui.add(egui::Button::new(RichText::new(format!("⇄ {active_transfers} transfer{}", if active_transfers == 1 { "" } else { "s" })).size(11.5).color(col(pal.accent))).frame(false));
                        if resp.on_hover_text("Open the transfer queue").clicked() {
                            app.act(Action::OpenQueue);
                        }
                    }
                    if app.index.is_scanning() {
                        ui.spinner();
                        ui.label(RichText::new("Indexing").size(11.5).color(col(pal.text_tertiary)));
                    }
                });
            });
        });
}

// ---------------------------------------------------------------------------
// Inspector
// ---------------------------------------------------------------------------

pub fn inspector(ctx: &Context, app: &mut FilezApp) {
    let pal = app.palette;
    egui::SidePanel::right("filez-inspector")
        .resizable(true)
        .default_width(218.0)
        .width_range(170.0..=360.0)
        .frame(
            Frame::new()
                .fill(col(pal.inspector))
                .stroke(Stroke::new(1.0_f32, col(pal.border)))
                .inner_margin(Margin::symmetric(10, 10)),
        )
        .show(ctx, |ui| {
            ScrollArea::vertical().id_salt("filez-inspector-scroll").auto_shrink([false, false]).show(ui, |ui| {
                inspector_body(ui, app, &pal);
            });
        });
}

fn meta_row(ui: &mut Ui, pal: &ThemePalette, label: &str, value: &str, mono: bool) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.add_sized(
            [78.0, 17.0],
            Label::new(RichText::new(label).size(11.5).color(col(pal.text_tertiary))).halign(Align::LEFT),
        );
        let mut rich = RichText::new(value).size(12.2).color(col(pal.text));
        if mono {
            rich = rich.monospace().size(11.5);
        }
        ui.add(Label::new(rich).wrap());
    });
}

fn inspector_body(ui: &mut Ui, app: &mut FilezApp, pal: &ThemePalette) {
    let tab = app.active_tab();
    let primary = tab.primary().cloned();
    let sel_count = tab.selection.len();
    let total = tab.entries.len();
    let cwd = tab.cwd.clone();
    let Some(entry) = primary else {
        empty_inspector(ui, app, pal, &cwd);
        return;
    };

    // Center the large preview above the file details.
    ui.add_space(10.0);
    ui.vertical_centered(|ui| {
        let size = (ui.available_width() - 20.0).clamp(72.0, 144.0);
        let (icon_rect, _) = ui.allocate_exact_size(egui::vec2(size, size), Sense::hover());
        let thumb = if entry.kind == filez_core::model::FileKind::Image && filez_core::preview::is_raster_image(&entry.path) {
            let bucket = crate::thumbs::BUCKET_GALLERY;
            app.thumbs.request(&entry.path, bucket);
            app.thumbs.ready(&entry.path, bucket)
        } else {
            None
        };
        icons::entry_icon(ui.painter(), icon_rect, &entry, col(pal.accent), thumb, &mut app.system_icons);
        ui.add_space(8.0);
        ui.add(Label::new(RichText::new(&entry.name).size(14.0).strong().color(col(pal.text))).wrap());
        ui.add(Label::new(RichText::new(entry.kind_label()).size(11.5).color(col(pal.text_secondary))).wrap());
    });
    if sel_count > 1 {
        ui.add_space(4.0);
        ui_util::accent_chip(ui, &format!("{sel_count} of {total} items selected"), pal);
    }
    ui.add_space(6.0);
    ui_util::hline(ui, pal);
    ui.add_space(6.0);

    // ---- Metadata ----
    let dir_size = if entry.is_dir { app.dir_sizes.get(&entry.path).copied() } else { None };
    for row in filez_core::preview::metadata_rows(&entry, dir_size) {
        meta_row(ui, pal, &row.label, &row.value, row.label == "Path" || row.label == "Permissions");
    }
    // Git
    if entry.is_dir {
        if let Some(info) = app.git_cache.get(&entry.path).map(|(_, i)| i.clone()).filter(|i| i.is_repo) {
            meta_row(ui, pal, "Git", &info.summary(), false);
        }
    } else if let Some((info, letter)) = app.git_detail_for(&entry.path) {
        let status = filez_core::git::status_label(letter);
        let summary = info.summary();
        let line = if summary.is_empty() { status.to_string() } else { format!("{status} · {summary}") };
        meta_row(ui, pal, "Git", &line, false);
    }

    // ---- Entry actions ----
    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(5.0, 5.0);
        if ui_util::subtle_button(ui, "Quick Look", pal).clicked() {
            app.pending_actions.push_back(Action::QuickLook.in_pane(app.active_pane));
        }
        if ui_util::subtle_button(ui, "Copy Path", pal).clicked() {
            ui.ctx().copy_text(entry.path.to_string_lossy().to_string());
            app.push_toast("Copied path", crate::state::ToastKind::Info);
        }
        if entry.is_dir {
            if ui_util::subtle_button(ui, "Open Terminal", pal).clicked() {
                app.pending_actions.push_back(Action::OpenTerminalIn(entry.path.clone()));
            }
            if ui_util::subtle_button(ui, "Open in New Tab", pal).clicked() {
                app.pending_actions.push_back(Action::GoToInNewTab(entry.path.clone()));
            }
        } else if ui_util::subtle_button(ui, "Open", pal).clicked() {
            app.pending_actions.push_back(Action::OpenPath(entry.path.clone()));
        }
    });

    if entry.is_dir {
        ui.add_space(8.0);
        // ---- Project info ----
        if let Some(proj) = app.project_info_for(&entry.path) {
            ui_util::side_card(pal).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("Project · {}", proj.kind)).size(12.5).strong().color(col(pal.text)));
                    if let Some(name) = &proj.name {
                        ui.label(RichText::new(name).size(12.0).color(col(pal.text_secondary)));
                    }
                    if let Some(ver) = &proj.version {
                        ui_util::soft_chip(ui, &format!("v{ver}"), pal);
                    }
                });
                if let Some(desc) = &proj.description {
                    ui.add(Label::new(RichText::new(desc).size(12.0).color(col(pal.text_secondary))).wrap());
                }
                ui.label(RichText::new(format!("Manifest: {} · {}", proj.manifest.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(), proj.language.label())).size(11.0).color(col(pal.text_tertiary)));
                if !proj.scripts.is_empty() {
                    ui.add_space(4.0);
                    ui.label(RichText::new("SCRIPTS (display only — never run by FileZ Manager)").size(10.0).strong().color(col(pal.text_tertiary)));
                    for script in &proj.scripts {
                        ui.horizontal(|ui| {
                            ui.add_sized([62.0, 18.0], Label::new(RichText::new(&script.name).size(12.0).strong().color(col(pal.text))).truncate());
                            let cmd = ui.add(Label::new(RichText::new(&script.command).size(11.5).monospace().color(col(pal.text_secondary))).truncate());
                            let _ = cmd.on_hover_text(format!("{}\nSource: {}", script.command, script.source));
                            if ui.add(egui::Button::new(RichText::new("Copy").size(10.5)).small()).on_hover_text("Copy the command to run it yourself").clicked() {
                                ui.ctx().copy_text(script.command.clone());
                                app.push_toast(format!("Copied “{}” command", script.name), crate::state::ToastKind::Info);
                            }
                        });
                    }
                }
                let existing_build: Vec<PathBuf> = proj.build_dirs.iter().filter(|d| d.is_dir()).cloned().collect();
                if !existing_build.is_empty() {
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("Build folders:").size(11.0).color(col(pal.text_tertiary)));
                        for d in &existing_build {
                            let name = d.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                            let size = app.dir_sizes.get(d).map(|s| util::human_size(*s)).unwrap_or_else(|| "—".into());
                            ui_util::soft_chip(ui, &format!("{name} · {size}"), pal);
                        }
                    });
                    if ui_util::subtle_button(ui, "Clean Build Directories…", pal).clicked() {
                        app.confirm = Some(crate::state::ConfirmDialog {
                            title: "Remove build directories?".into(),
                            message: format!("This permanently removes {} generated folder(s) ({}) inside this project. Source files are untouched. This cannot be undone.", existing_build.len(), existing_build.iter().filter_map(|d| d.file_name().map(|n| n.to_string_lossy().to_string())).collect::<Vec<_>>().join(", ")),
                            confirm_label: "Remove Build Folders".into(),
                            danger: true,
                            action: crate::state::ConfirmAction::CleanDirs(existing_build),
                        });
                    }
                }
            });
            ui.add_space(8.0);
        }

        // ---- Folder contents preview ----
        ui.add_space(2.0);
        let header = if entry.path == cwd {
            format!("CONTENTS · {} item{}", total, if total == 1 { "" } else { "s" })
        } else {
            "CONTENTS".to_string()
        };
        ui.label(RichText::new(header).size(10.5).strong().color(col(pal.text_tertiary)));
        ui.add_space(3.0);
        let entries: Vec<FileEntry> = if entry.path == cwd {
            app.active_tab().entries.iter().take(60).cloned().collect()
        } else {
            model::list_dir_visible(&entry.path, app.prefs.hidden_files)
                .map(|mut v| {
                    model::sort_entries(&mut v, &filez_core::model::SortSpec::default(), &app.dir_sizes);
                    v.into_iter().take(40).collect()
                })
                .unwrap_or_default()
        };
        if entries.is_empty() {
            ui.label(RichText::new("This folder is empty.").size(12.0).color(col(pal.text_tertiary)));
        }
        for child in entries {
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 22.0), Sense::click());
            let p = ui.painter();
            if resp.hovered() {
                p.rect_filled(rect, CornerRadius::same(5), alpha(col(pal.text), 14));
            }
            let ir = Rect::from_center_size(egui::pos2(rect.left() + 11.0, rect.center().y), egui::vec2(14.0, 14.0));
            icons::entry_icon(p, ir, &child, col(pal.accent), None, &mut app.system_icons);
            let size_text = if child.is_dir {
                app.dir_sizes.get(&child.path).map(|s| util::short_size(*s)).unwrap_or_default()
            } else {
                util::short_size(child.size)
            };
            let size_w = if size_text.is_empty() { 0.0 } else { size_text.chars().count() as f32 * 6.5 + 8.0 };
            let name = ui_util::fit_px(&child.name, rect.width() - 32.0 - size_w, 6.8);
            p.text(egui::pos2(rect.left() + 24.0, rect.center().y), Align2::LEFT_CENTER, name, FontId::proportional(12.2), col(pal.text));
            if !size_text.is_empty() {
                p.text(egui::pos2(rect.right() - 4.0, rect.center().y), Align2::RIGHT_CENTER, size_text, FontId::proportional(10.8), col(pal.text_tertiary));
            }
            if resp.clicked() {
                if child.is_dir {
                    app.pending_actions.push_back(Action::GoTo(child.path.clone()));
                } else {
                    app.pending_actions.push_back(Action::RevealPath(child.path.clone()));
                }
            }
            resp.context_menu(|ui| {
                if ui.button("Open").clicked() {
                    app.pending_actions.push_back(Action::OpenPath(child.path.clone()));
                    ui.close_menu();
                }
                if !child.is_dir {
                    crate::views::default_open_item(ui, app, &child.path);
                }
                if !child.is_dir && ui.button("Open With…").clicked() {
                    app.pending_actions.push_back(Action::OpenWith(child.path.clone()));
                    ui.close_menu();
                }
                if ui.button("Reveal in Folder").clicked() {
                    app.pending_actions.push_back(Action::RevealPath(child.path.clone()));
                    ui.close_menu();
                }
                if ui.button("Quick Look").clicked() {
                    app.pending_actions.push_back(Action::QuickLookPath(child.path.clone()));
                    ui.close_menu();
                }
            });
        }
        return;
    }

    // ---- File preview ----
    ui.add_space(8.0);
    ui_util::hline(ui, pal);
    ui.add_space(6.0);
    let stats = {
        let data = app.preview_for(&entry);
        data.and_then(preview_ui::preview_stats)
    };
    ui.horizontal(|ui| {
        ui.label(RichText::new("PREVIEW").size(10.5).strong().color(col(pal.text_tertiary)));
        if let Some(s) = &stats {
            ui.label(RichText::new(s).size(11.0).color(col(pal.text_tertiary)));
        }
    });
    ui.add_space(4.0);
    let is_scroll_both = matches!(
        app.preview.as_ref().map(|(_, d)| d),
        Some(crate::state::PreviewData::Text { .. }) | Some(crate::state::PreviewData::Json { .. })
    );
    let is_image = matches!(app.preview.as_ref().map(|(_, d)| d), Some(crate::state::PreviewData::Image { .. }));
    let path = entry.path.clone();
    let max_h = (ui.available_height() - 30.0).clamp(160.0, 420.0);
    if is_scroll_both {
        ScrollArea::both().id_salt("insp-preview-text").max_height(max_h).auto_shrink([false, false]).show(ui, |ui| {
            if let Some((_, data)) = app.preview.as_ref() {
                preview_ui::preview_ui(ui, data, &path, pal, &mut app.thumbs, 260.0);
            }
        });
    } else if let Some((_, data)) = app.preview.as_ref() {
        if is_image {
            preview_ui::preview_ui(ui, data, &path, pal, &mut app.thumbs, 280.0);
        } else {
            ScrollArea::vertical().id_salt("insp-preview-other").max_height(max_h).auto_shrink([false, false]).show(ui, |ui| {
                if let Some((_, data)) = app.preview.as_ref() {
                    preview_ui::preview_ui(ui, data, &path, pal, &mut app.thumbs, 260.0);
                }
            });
        }
    }
}

fn empty_inspector(ui: &mut Ui, app: &mut FilezApp, pal: &ThemePalette, cwd: &Path) {
    ui.add_space(10.0);
    ui.label(RichText::new("No item selected").size(14.0).strong().color(col(pal.text)));
    ui.add_space(2.0);
    ui.add(Label::new(RichText::new("Move with the arrow keys or click an item to see its details and preview here.").size(12.0).color(col(pal.text_secondary))).wrap());
    ui.add_space(10.0);
    ui_util::hline(ui, pal);
    ui.add_space(10.0);
    ui.label(RichText::new("CURRENT FOLDER").size(10.5).strong().color(col(pal.text_tertiary)));
    ui.add_space(3.0);
    ui.add(Label::new(RichText::new(cwd.to_string_lossy().to_string()).size(11.5).monospace().color(col(pal.text_secondary))).wrap());
    ui.add_space(6.0);
    let items = app.active_tab().entries.len();
    let total: u64 = app
        .active_tab()
        .entries
        .iter()
        .map(|e| if e.is_dir { app.dir_sizes.get(&e.path).copied().unwrap_or(0) } else { e.size })
        .sum();
    ui.label(RichText::new(format!("{items} items · {}", util::human_size(total))).size(12.0).color(col(pal.text_secondary)));
    if let Some(free) = fs_ops::free_space(cwd) {
        ui.add_space(6.0);
        let vol = app.volumes.iter().filter(|v| cwd.starts_with(&v.mount_point)).max_by_key(|v| v.mount_point.as_os_str().len());
        if let Some(v) = vol {
            if v.total > 0 {
                let _ = ui_util::progress_bar(ui, v.used() as f32 / v.total as f32, pal, 5.0);
                ui.add_space(4.0);
                ui.label(RichText::new(format!("{} free of {} on {}", util::human_size(free), util::human_size(v.total), v.name)).size(11.5).color(col(pal.text_secondary)));
            }
        } else {
            ui.label(RichText::new(format!("{} free", util::human_size(free))).size(11.5).color(col(pal.text_secondary)));
        }
    }
    ui.add_space(14.0);
    ui_util::hline(ui, pal);
    ui.add_space(10.0);
    ui.label(RichText::new("TIPS").size(10.5).strong().color(col(pal.text_tertiary)));
    ui.add_space(4.0);
    for (keys, what) in [
        ("Ctrl+K", "Command palette — jump to folders and run any command"),
        ("Ctrl+F", "Plain-English search across indexed folders"),
        ("Space", "Quick Look the item under the cursor"),
        ("F2", "Rename · Shift+F2 batch rename"),
        ("Ctrl+1…5", "Switch between Icons, List, Columns, Gallery and Disk Usage"),
        ("Ctrl+\\", "Toggle the second pane"),
    ] {
        ui.horizontal(|ui| {
            ui_util::kbd(ui, keys, pal);
            ui.add(Label::new(RichText::new(what).size(11.5).color(col(pal.text_secondary))).wrap());
        });
        ui.add_space(2.0);
    }
}

// ---------------------------------------------------------------------------
// Central panel
// ---------------------------------------------------------------------------

pub fn central(ctx: &Context, app: &mut FilezApp) {
    let pal = app.palette;
    egui::CentralPanel::default()
        .frame(Frame::new().fill(col(pal.content)).inner_margin(Margin::same(6)))
        .show(ctx, |ui| {
            if app.dual {
                let gap = 6.0;
                let avail = ui.available_size();
                let w = ((avail.x - gap) / 2.0).max(120.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    ui.allocate_ui_with_layout(egui::vec2(w, avail.y), Layout::top_down(Align::Min), |ui| {
                        ui.set_width(w);
                        ui.set_height(avail.y);
                        let active = app.active_pane == 0;
                        Frame::new()
                            .stroke(Stroke::new(if active { 2.0 } else { 1.0_f32 }, if active { col(pal.accent) } else { col(pal.border) }))
                            .corner_radius(CornerRadius::same(7))
                            .inner_margin(Margin::same(2))
                            .show(ui, |ui| {
                                // Register a non-consuming activation hit area so the file view
                                // still gets the frame's full layout space.
                                let pane_rect = ui.available_rect_before_wrap();
                                let resp = ui.interact(pane_rect, ui.id().with(("pane-activate", 0usize)), Sense::click());
                                if resp.clicked() { app.active_pane = 0; }
                                tab_strip(ui, app, 0, &pal);
                                ui.add_space(4.0);
                                let (_drop_inner, payload) = ui.dnd_drop_zone::<InternalDragPayload, ()>(Frame::new(), |ui| {
                                    views::show_pane(ui, app, 0);
                                });
                                if let Some(payload) = payload {
                                    let dest = app.tab_at(0, app.panes[0].active).cwd.clone();
                                    // egui shares the payload via Arc, so the sources must be cloned.
                                    apply_internal_drop(app, 0, None, &dest, payload.sources.clone(), ctx);
                                }
                            });
                    });
                    ui.allocate_ui_with_layout(egui::vec2(w, avail.y), Layout::top_down(Align::Min), |ui| {
                        ui.set_width(w);
                        ui.set_height(avail.y);
                        let active = app.active_pane == 1;
                        Frame::new()
                            .stroke(Stroke::new(if active { 2.0 } else { 1.0_f32 }, if active { col(pal.accent) } else { col(pal.border) }))
                            .corner_radius(CornerRadius::same(7))
                            .inner_margin(Margin::same(2))
                            .show(ui, |ui| {
                                let pane_rect = ui.available_rect_before_wrap();
                                let resp = ui.interact(pane_rect, ui.id().with(("pane-activate", 1usize)), Sense::click());
                                if resp.clicked() { app.active_pane = 1; }
                                tab_strip(ui, app, 1, &pal);
                                ui.add_space(4.0);
                                let (_drop_inner, payload) = ui.dnd_drop_zone::<InternalDragPayload, ()>(Frame::new(), |ui| {
                                    views::show_pane(ui, app, 1);
                                });
                                if let Some(payload) = payload {
                                    let dest = app.tab_at(1, app.panes[1].active).cwd.clone();
                                    // egui shares the payload via Arc, so the sources must be cloned.
                                    apply_internal_drop(app, 1, None, &dest, payload.sources.clone(), ctx);
                                }
                            });
                    });
                });
            } else {
                let pane = app.active_pane;
                let dest = app.panes[pane].tab().cwd.clone();
                let (_inner, payload) = ui.dnd_drop_zone::<InternalDragPayload, ()>(Frame::new(), |ui| {
                    views::show_pane(ui, app, pane);
                });
                if let Some(payload) = payload {
                    apply_internal_drop(app, pane, None, &dest, payload.sources.clone(), ctx);
                }
            }
        });
}

/// Shared button style for dialogs and overlays.
pub fn small_close_button(ui: &mut Ui, pal: &ThemePalette) -> bool {
    ui.add(egui::Button::new(RichText::new("Close").size(12.0).color(col(pal.text))).fill(col(pal.chrome)).stroke(Stroke::new(1.0_f32, col(pal.border))).corner_radius(7)).clicked()
}

pub fn secondary(ui: &Ui) -> Color32 {
    ui_util::secondary(ui)
}

pub fn _keep_mix_import(c: Color32) -> Color32 {
    mix(c, c, 0.5)
}

#[cfg(test)]
mod tests {
    use super::{recent_folder_label, visible_crumbs};
    use std::path::Path;

    #[test]
    fn recent_labels_show_only_the_final_folder() {
        assert_eq!(recent_folder_label(Path::new("/var/home/user/Desktop")), "Desktop");
        assert_eq!(recent_folder_label(Path::new("/var/home/user/Projects/App")), "App");
        assert_eq!(recent_folder_label(Path::new("/")), "Root");
    }

    #[test]
    fn breadcrumbs_keep_current_folder_and_expose_omitted_ancestors() {
        assert_eq!(visible_crumbs(&[20.0, 40.0, 50.0], 150.0), vec![Some(0), Some(1), Some(2)]);
        assert_eq!(visible_crumbs(&[20.0, 60.0, 60.0, 50.0], 130.0), vec![Some(0), None, Some(3)]);
        assert_eq!(visible_crumbs(&[20.0, 60.0, 50.0], 80.0), vec![None, Some(2)]);
    }

}
