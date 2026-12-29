//! Vector icons painted directly with egui's painter. No image assets or icon
//! fonts are required, so the interface stays crisp at every DPI and never
//! renders missing-glyph boxes.

use eframe::egui::{
    self, pos2, vec2, Align2, Color32, FontId, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, TextureId,
};
use filez_core::model::{FileEntry, FileKind};
use filez_core::theme::ThemePalette;

use crate::theme_map::col;

pub fn darken(c: Color32, f: f32) -> Color32 {
    let f = f.clamp(0.0, 1.0);
    Color32::from_rgb((c.r() as f32 * f) as u8, (c.g() as f32 * f) as u8, (c.b() as f32 * f) as u8)
}

pub fn lighten(c: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let f = |x: u8| (x as f32 + (255.0 - x as f32) * t).round() as u8;
    Color32::from_rgb(f(c.r()), f(c.g()), f(c.b()))
}

/// A friendly folder icon filling `rect` (kept roughly square inside it).
pub fn folder_icon(painter: &Painter, rect: Rect, base: Color32) {
    let s = rect.width().min(rect.height());
    if s <= 2.0 {
        return;
    }
    let x = rect.center().x - s * 0.5;
    let y = rect.center().y - s * 0.5;
    let r = |px: f32| -> u8 { (px * 0.14).clamp(1.0, 14.0).round() as u8 };
    // Back tab.
    let tab = Rect::from_min_size(pos2(x + s * 0.07, y + s * 0.14), vec2(s * 0.42, s * 0.24));
    painter.rect_filled(tab, r(s), darken(base, 0.80));
    // Body.
    let body = Rect::from_min_size(pos2(x + s * 0.07, y + s * 0.25), vec2(s * 0.86, s * 0.60));
    painter.rect_filled(body, r(s), base);
    // Soft highlight strip across the top of the body.
    let strip = Rect::from_min_size(pos2(body.left() + s * 0.045, body.top() + s * 0.045), vec2(body.width() - s * 0.09, s * 0.085));
    painter.rect_filled(strip, r(s * 0.6), lighten(base, 0.16));
    painter.rect_stroke(
        body,
        r(s),
        Stroke::new((s * 0.018).clamp(1.0, 2.0), Color32::from_black_alpha(38)),
        StrokeKind::Inside,
    );
}

/// A file page with a folded corner and a short kind badge.
pub fn file_page(painter: &Painter, rect: Rect, base: Color32, badge: &str, symlink: bool, broken: bool) {
    let s = rect.width().min(rect.height());
    if s <= 2.0 {
        return;
    }
    let w = s * 0.72;
    let h = s * 0.90;
    let left = rect.center().x - w * 0.5;
    let top = rect.center().y - h * 0.5;
    let fold = w * 0.30;
    let cr = (s * 0.06).min(w * 0.2);
    let body_base = if broken { Color32::from_rgb(120, 120, 126) } else { base };
    let pts = vec![
        pos2(left + cr, top),
        pos2(left + w - fold, top),
        pos2(left + w, top + fold),
        pos2(left + w, top + h - cr),
        pos2(left + w - cr, top + h),
        pos2(left + cr, top + h),
        pos2(left, top + h - cr),
        pos2(left, top + cr),
    ];
    painter.add(Shape::convex_polygon(pts, body_base, Stroke::new(1.0_f32, Color32::from_black_alpha(30))));
    // Folded corner.
    let fold_pts = vec![pos2(left + w - fold, top), pos2(left + w - fold, top + fold), pos2(left + w, top + fold)];
    painter.add(Shape::convex_polygon(fold_pts, lighten(body_base, 0.42), Stroke::NONE));
    painter.line_segment(
        [pos2(left + w - fold, top), pos2(left + w - fold, top + fold)],
        Stroke::new(1.0_f32, Color32::from_black_alpha(28)),
    );
    painter.line_segment(
        [pos2(left + w - fold, top + fold), pos2(left + w, top + fold)],
        Stroke::new(1.0_f32, Color32::from_black_alpha(28)),
    );
    if !badge.is_empty() {
        let shown: String = badge.chars().take(6).collect();
        let len = shown.chars().count() as f32;
        let text_size = (w * 0.86 / (len * 0.62).max(1.0)).clamp(s * 0.11, s * 0.26);
        let font = FontId::proportional(text_size);
        painter.text(
            pos2(left + w * 0.5, top + h * 0.60),
            Align2::CENTER_CENTER,
            shown,
            font,
            Color32::from_rgb(255, 255, 255),
        );
    }
    if symlink {
        let c = pos2(left + w * 0.80, top + h * 0.88);
        painter.circle_filled(c, s * 0.14, Color32::from_rgb(40, 178, 198));
        painter.circle_stroke(c, s * 0.14, Stroke::new(1.4_f32, Color32::from_white_alpha(230)));
        // Tiny arrow.
        painter.line_segment([pos2(c.x - s * 0.055, c.y + s * 0.055), pos2(c.x + s * 0.05, c.y - s * 0.05)], Stroke::new(1.6_f32, Color32::WHITE));
        painter.line_segment([pos2(c.x - s * 0.02, c.y - s * 0.05), pos2(c.x + s * 0.05, c.y - s * 0.05)], Stroke::new(1.6_f32, Color32::WHITE));
    }
}

/// Paint an entry's icon. If a decoded thumbnail is supplied for a raster image
/// it is drawn aspect-fit inside `rect`; returns true when the thumbnail was used.
pub fn entry_icon(
    painter: &Painter,
    rect: Rect,
    entry: &FileEntry,
    folder: Color32,
    thumb: Option<(TextureId, f32)>,
    system: &mut crate::system_icons::SystemIcons,
) -> bool {
    if thumb.is_none() || entry.kind != FileKind::Image || entry.is_symlink {
        if let Some(texture) = system.texture(painter.ctx(), entry) {
            painter.image(texture, rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            if entry.is_symlink {
                let center = rect.right_bottom() - vec2(rect.width() * 0.14, rect.height() * 0.14);
                painter.circle_filled(center, rect.width() * 0.12, Color32::from_rgb(40, 178, 198));
            }
            return false;
        }
    }
    if entry.is_symlink {
        // Symlink to a directory still uses the folder shape; files use a page
        // with the alias marker.
        if entry.is_dir {
            folder_icon(painter, rect, folder);
            let c = rect.right_bottom() - vec2(rect.width() * 0.16, rect.height() * 0.16);
            painter.circle_filled(c, rect.width() * 0.13, Color32::from_rgb(40, 178, 198));
            painter.circle_stroke(c, rect.width() * 0.13, Stroke::new(1.2_f32, Color32::from_white_alpha(230)));
            return false;
        }
        file_page(painter, rect, col_of(entry.kind_icon_color()), &entry.kind.badge(&entry.extension), true, entry.broken_symlink);
        return false;
    }
    if entry.is_dir {
        folder_icon(painter, rect, folder);
        return false;
    }
    if let Some((tex, aspect)) = thumb {
        if entry.kind == FileKind::Image {
            let pad = rect.width() * 0.04;
            let avail = rect.shrink(pad);
            let (w, h) = if aspect >= 1.0 {
                (avail.width(), avail.width() / aspect.max(0.01))
            } else {
                (avail.height() * aspect.max(0.01), avail.height())
            };
            let w = w.min(avail.width());
            let h = h.min(avail.height());
            let dst = Rect::from_center_size(rect.center(), vec2(w, h));
            // Soft backing plate.
            painter.rect_filled(rect.shrink(rect.width() * 0.02), egui::CornerRadius::same(4), Color32::from_black_alpha(28));
            painter.image(tex, dst, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            return true;
        }
    }
    file_page(
        painter,
        rect,
        col_of(entry.kind_icon_color()),
        &entry.kind.badge(&entry.extension),
        false,
        false,
    );
    false
}

pub fn col_of(rgb: [u8; 3]) -> Color32 {
    Color32::from_rgb(rgb[0], rgb[1], rgb[2])
}

// ---------------------------------------------------------------------------
// Small line icons for buttons and menus
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiIcon {
    Back,
    Forward,
    Up,
    Refresh,
    Home,
    Search,
    Close,
    Plus,
    Minus,
    ChevronDown,
    ChevronRight,
    ChevronLeft,
    ChevronUp,
    Check,
    Star,
    Grid,
    List,
    Columns,
    Gallery,
    Disk,
    Dual,
    Inspector,
    Sidebar,
    Play,
    Pause,
    Stop,
    Trash,
    Undo,
    Terminal,
    Open,
    Folder,
    File,
    Paste,
    Eye,
    Ruler,
    Sort,
    More,
    Copy,
    Move,
    Cut,
    Duplicate,
    CopyPath,
    CopyName,
    Edit,
    Archive,
    Delete,
}

/// Draw `icon` inside `rect` using a 24-unit design grid.
pub fn ui_icon(painter: &Painter, rect: Rect, icon: UiIcon, color: Color32) {
    let s = rect.width().min(rect.height());
    if s <= 1.0 {
        return;
    }
    let c = rect.center();
    let u = s / 24.0;
    let p = |x: f32, y: f32| pos2(c.x + (x - 12.0) * u, c.y + (y - 12.0) * u);
    let sw = (s * 0.085).clamp(1.3, 2.2);
    let st = Stroke::new(sw, color);
    let line = |a: (f32, f32), b: (f32, f32)| painter.line_segment([p(a.0, a.1), p(b.0, b.1)], st);
    let poly = |pts: &[(f32, f32)], close: bool, stroke: Stroke| {
        let mut v: Vec<Pos2> = pts.iter().map(|(x, y)| p(*x, *y)).collect();
        if close {
            v.push(v[0]);
        }
        painter.add(Shape::line(v, stroke));
    };
    match icon {
        UiIcon::Back => {
            line((19.0, 12.0), (5.0, 12.0));
            line((11.0, 6.0), (5.0, 12.0));
            line((11.0, 18.0), (5.0, 12.0));
        }
        UiIcon::Forward => {
            line((5.0, 12.0), (19.0, 12.0));
            line((13.0, 6.0), (19.0, 12.0));
            line((13.0, 18.0), (19.0, 12.0));
        }
        UiIcon::Up => {
            line((12.0, 19.0), (12.0, 5.0));
            line((6.0, 11.0), (12.0, 5.0));
            line((18.0, 11.0), (12.0, 5.0));
        }
        UiIcon::Refresh => {
            // Clockwise circular arrow: a smooth open ring plus a filled
            // arrowhead on the leading end, kept inside the 24-unit grid.
            let radius = 6.6_f32;
            let start = 0.9_f32;
            let sweep = std::f32::consts::TAU - 1.75;
            let steps = 36;
            let mut pts = Vec::with_capacity(steps + 1);
            for i in 0..=steps {
                let a = start + sweep * i as f32 / steps as f32;
                pts.push(p(12.0 + a.cos() * radius, 12.0 + a.sin() * radius));
            }
            painter.add(Shape::line(pts, st));
            let end = start + sweep;
            let c = end.cos();
            let s = end.sin();
            let ex = 12.0 + c * radius;
            let ey = 12.0 + s * radius;
            // Clockwise tangent at the end of the arc and the outward normal.
            let tx = -s;
            let ty = c;
            let head_len = 4.2_f32;
            let head_half = 2.7_f32;
            painter.add(Shape::convex_polygon(
                vec![
                    p(ex + tx * head_len, ey + ty * head_len),
                    p(ex + c * head_half, ey + s * head_half),
                    p(ex - c * head_half, ey - s * head_half),
                ],
                color,
                Stroke::NONE,
            ));
        }
        UiIcon::Home => {
            poly(&[(3.5, 11.5), (12.0, 4.0), (20.5, 11.5)], false, st);
            poly(&[(6.0, 10.5), (6.0, 19.5), (18.0, 19.5), (18.0, 10.5)], false, st);
            poly(&[(10.0, 19.5), (10.0, 14.5), (14.0, 14.5), (14.0, 19.5)], false, st);
        }
        UiIcon::Search => {
            painter.circle_stroke(p(10.5, 10.5), 6.0 * u, st);
            line((15.0, 15.0), (20.0, 20.0));
        }
        UiIcon::Close => {
            line((6.0, 6.0), (18.0, 18.0));
            line((18.0, 6.0), (6.0, 18.0));
        }
        UiIcon::Plus => {
            line((12.0, 5.0), (12.0, 19.0));
            line((5.0, 12.0), (19.0, 12.0));
        }
        UiIcon::Minus => {
            line((5.0, 12.0), (19.0, 12.0));
        }
        UiIcon::ChevronDown => {
            line((6.0, 9.0), (12.0, 15.0));
            line((18.0, 9.0), (12.0, 15.0));
        }
        UiIcon::ChevronUp => {
            line((6.0, 15.0), (12.0, 9.0));
            line((18.0, 15.0), (12.0, 9.0));
        }
        UiIcon::ChevronRight => {
            line((9.0, 6.0), (15.0, 12.0));
            line((15.0, 12.0), (9.0, 18.0));
        }
        UiIcon::ChevronLeft => {
            line((15.0, 6.0), (9.0, 12.0));
            line((9.0, 12.0), (15.0, 18.0));
        }
        UiIcon::Check => {
            line((5.0, 12.5), (10.0, 17.5));
            line((10.0, 17.5), (19.0, 7.0));
        }
        UiIcon::Star => {
            let mut pts = Vec::new();
            for i in 0..10 {
                let a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
                let r = if i % 2 == 0 { 8.2 } else { 3.6 };
                pts.push((12.0 + a.cos() * r, 12.0 + a.sin() * r));
            }
            poly(&pts, true, st);
        }
        UiIcon::Grid => {
            for (x, y) in [(4.0, 4.0), (13.0, 4.0), (4.0, 13.0), (13.0, 13.0)] {
                painter.rect_stroke(Rect::from_min_max(p(x, y), p(x + 7.0, y + 7.0)), egui::CornerRadius::same(1), st, StrokeKind::Middle);
            }
        }
        UiIcon::List => {
            for y in [6.5, 12.0, 17.5] {
                painter.circle_filled(p(4.5, y), sw * 0.9, color);
                line((8.5, y), (20.0, y));
            }
        }
        UiIcon::Columns => {
            painter.rect_stroke(Rect::from_min_max(p(3.5, 4.5), p(20.5, 19.5)), egui::CornerRadius::same(2), st, StrokeKind::Middle);
            line((9.2, 4.5), (9.2, 19.5));
            line((14.8, 4.5), (14.8, 19.5));
        }
        UiIcon::Gallery => {
            painter.rect_stroke(Rect::from_min_max(p(3.5, 5.0), p(20.5, 19.0)), egui::CornerRadius::same(2), st, StrokeKind::Middle);
            poly(&[(5.0, 17.0), (10.0, 11.5), (13.0, 14.5), (16.0, 10.5), (19.5, 15.0)], false, st);
            painter.circle_filled(p(8.0, 9.0), sw * 1.1, color);
        }
        UiIcon::Disk => {
            painter.circle_stroke(p(12.0, 12.0), 8.0 * u, st);
            line((12.0, 12.0), (12.0, 4.0));
            line((12.0, 12.0), (19.0, 16.0));
        }
        UiIcon::Dual => {
            painter.rect_stroke(Rect::from_min_max(p(3.5, 5.0), p(11.0, 19.0)), egui::CornerRadius::same(2), st, StrokeKind::Middle);
            painter.rect_stroke(Rect::from_min_max(p(13.0, 5.0), p(20.5, 19.0)), egui::CornerRadius::same(2), st, StrokeKind::Middle);
        }
        UiIcon::Inspector => {
            painter.rect_stroke(Rect::from_min_max(p(3.5, 5.0), p(20.5, 19.0)), egui::CornerRadius::same(2), st, StrokeKind::Middle);
            line((15.0, 5.0), (15.0, 19.0));
        }
        UiIcon::Sidebar => {
            painter.rect_stroke(Rect::from_min_max(p(3.5, 5.0), p(20.5, 19.0)), egui::CornerRadius::same(2), st, StrokeKind::Middle);
            line((9.0, 5.0), (9.0, 19.0));
        }
        UiIcon::Play => {
            let pts = vec![(p(8.0, 5.5)), p(18.5, 12.0), p(8.0, 18.5)];
            painter.add(Shape::convex_polygon(pts, color, Stroke::NONE));
        }
        UiIcon::Pause => {
            painter.rect_filled(Rect::from_min_max(p(6.5, 5.5), p(10.0, 18.5)), egui::CornerRadius::same(1), color);
            painter.rect_filled(Rect::from_min_max(p(14.0, 5.5), p(17.5, 18.5)), egui::CornerRadius::same(1), color);
        }
        UiIcon::Stop => {
            painter.rect_filled(Rect::from_min_max(p(6.5, 6.5), p(17.5, 17.5)), egui::CornerRadius::same(2), color);
        }
        UiIcon::Copy | UiIcon::Duplicate => {
            poly(&[(7.0, 16.0), (4.5, 16.0), (4.5, 4.5), (15.5, 4.5), (15.5, 7.0)], false, st);
            painter.rect_stroke(Rect::from_min_max(p(8.0, 8.0), p(19.5, 20.0)), egui::CornerRadius::same(2), st, StrokeKind::Middle);
            if icon == UiIcon::Duplicate {
                line((11.0, 14.0), (16.5, 14.0));
                line((13.75, 11.25), (13.75, 16.75));
            }
        }
        UiIcon::Move => {
            line((4.5, 12.0), (19.5, 12.0));
            poly(&[(14.0, 6.5), (19.5, 12.0), (14.0, 17.5)], false, st);
            line((4.5, 7.0), (4.5, 17.0));
        }
        UiIcon::Cut => {
            painter.circle_stroke(p(7.0, 17.0), 2.7 * u, st);
            painter.circle_stroke(p(17.0, 17.0), 2.7 * u, st);
            line((8.5, 14.5), (17.5, 4.5));
            line((15.5, 14.5), (6.5, 4.5));
        }
        UiIcon::CopyPath => {
            poly(&[(10.0, 15.0), (8.0, 17.0), (5.0, 17.0), (3.5, 15.5), (3.5, 13.0), (8.0, 8.5), (11.0, 8.5)], false, st);
            poly(&[(14.0, 9.0), (16.0, 7.0), (19.0, 7.0), (20.5, 8.5), (20.5, 11.0), (16.0, 15.5), (13.0, 15.5)], false, st);
            line((8.5, 15.5), (15.5, 8.5));
        }
        UiIcon::CopyName => {
            for y in [7.0, 12.0, 17.0] {
                line((5.0, y), (19.0, y));
            }
        }
        UiIcon::Edit => {
            poly(&[(5.0, 19.0), (6.0, 14.5), (16.5, 4.0), (20.0, 7.5), (9.5, 18.0), (5.0, 19.0)], false, st);
            line((14.5, 6.0), (18.0, 9.5));
        }
        UiIcon::Archive => {
            painter.rect_stroke(Rect::from_min_max(p(4.5, 5.0), p(19.5, 19.5)), egui::CornerRadius::same(2), st, StrokeKind::Middle);
            line((4.5, 9.0), (19.5, 9.0));
            line((10.0, 13.0), (14.0, 13.0));
        }
        UiIcon::Delete => {
            line((5.0, 7.0), (19.0, 7.0));
            poly(&[(8.0, 7.0), (8.0, 4.5), (16.0, 4.5), (16.0, 7.0)], false, st);
            poly(&[(6.5, 7.0), (7.5, 20.0), (16.5, 20.0), (17.5, 7.0)], false, st);
            line((10.0, 11.0), (14.0, 16.0));
            line((14.0, 11.0), (10.0, 16.0));
        }
        UiIcon::Trash => {
            line((4.5, 7.0), (19.5, 7.0));
            poly(&[(9.0, 7.0), (9.5, 4.5), (14.5, 4.5), (15.0, 7.0)], false, st);
            poly(&[(6.5, 7.0), (7.5, 19.5), (16.5, 19.5), (17.5, 7.0)], false, st);
            line((10.3, 10.5), (10.3, 16.5));
            line((13.7, 10.5), (13.7, 16.5));
        }
        UiIcon::Undo => {
            let mut pts = Vec::new();
            for i in 0..=16 {
                let a = (i as f32 / 16.0) * std::f32::consts::PI * 1.15 + std::f32::consts::PI * 0.1;
                pts.push(p(12.5 + a.cos() * 6.5, 13.0 + a.sin() * 6.0));
            }
            painter.add(Shape::line(pts, st));
            line((4.5, 9.0), (4.5, 14.5));
            line((4.5, 9.0), (10.0, 9.0));
        }
        UiIcon::Terminal => {
            painter.rect_stroke(Rect::from_min_max(p(3.0, 4.5), p(21.0, 19.5)), egui::CornerRadius::same(3), st, StrokeKind::Middle);
            poly(&[(7.0, 9.0), (10.5, 12.0), (7.0, 15.0)], false, st);
            line((12.5, 15.5), (17.0, 15.5));
        }
        UiIcon::Open => {
            poly(&[(11.0, 5.0), (5.0, 5.0), (5.0, 19.0), (19.0, 19.0), (19.0, 13.0)], false, st);
            line((11.5, 12.5), (19.5, 4.5));
            line((13.5, 4.5), (19.5, 4.5));
            line((19.5, 4.5), (19.5, 10.5));
        }
        UiIcon::File => {
            poly(&[(6.0, 3.5), (14.0, 3.5), (19.0, 8.5), (19.0, 20.5), (6.0, 20.5)], true, st);
            poly(&[(14.0, 3.5), (14.0, 8.5), (19.0, 8.5)], false, st);
        }
        UiIcon::Paste => {
            poly(&[(8.0, 5.5), (5.0, 5.5), (5.0, 20.0), (19.0, 20.0), (19.0, 5.5), (16.0, 5.5)], false, st);
            painter.rect_stroke(Rect::from_min_max(p(8.0, 3.5), p(16.0, 8.0)), egui::CornerRadius::same(2), st, StrokeKind::Middle);
            line((8.5, 12.0), (15.5, 12.0));
            line((8.5, 16.0), (15.5, 16.0));
        }
        UiIcon::Eye => {
            poly(&[(3.0, 12.0), (7.0, 7.5), (12.0, 6.0), (17.0, 7.5), (21.0, 12.0),
                (17.0, 16.5), (12.0, 18.0), (7.0, 16.5), (3.0, 12.0)], false, st);
            painter.circle_stroke(p(12.0, 12.0), 3.0 * u, st);
        }
        UiIcon::Ruler => {
            poly(&[(4.0, 15.0), (15.0, 4.0), (20.0, 9.0), (9.0, 20.0)], true, st);
            for (x, y) in [(8.0, 12.0), (11.0, 9.0), (14.0, 6.0)] {
                line((x, y), (x + 2.0, y + 2.0));
            }
        }
        UiIcon::Folder => folder_icon(painter, rect, color),
        UiIcon::Sort => {
            line((8.0, 5.0), (8.0, 19.0));
            line((4.5, 15.5), (8.0, 19.0));
            line((11.5, 15.5), (8.0, 19.0));
            line((16.0, 19.0), (16.0, 5.0));
            line((12.5, 8.5), (16.0, 5.0));
            line((19.5, 8.5), (16.0, 5.0));
        }
        UiIcon::More => {
            for x in [6.0, 12.0, 18.0] {
                painter.circle_filled(p(x, 12.0), sw * 1.15, color);
            }
        }
    }
}

/// Icon button: a small square clickable region with a hover/active plate.
/// Returns the response; the caller inspects `.clicked()`.
pub fn icon_button(
    ui: &mut egui::Ui,
    icon: UiIcon,
    active: bool,
    pal: &ThemePalette,
    tooltip: &str,
    system: &mut crate::system_icons::SystemIcons,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(28.0, 26.0), egui::Sense::click());
    let painter = ui.painter();
    if active {
        painter.rect_filled(rect, egui::CornerRadius::same(6), col(pal.selection));
    } else if resp.hovered() {
        painter.rect_filled(rect, egui::CornerRadius::same(6), col(pal.hover));
    }
    let fg = if active { col(pal.selected_text) } else { col(pal.text_secondary) };
    let r = Rect::from_center_size(rect.center(), vec2(16.0, 16.0));
    let names: &[&str] = match icon {
        UiIcon::Back => &["go-previous"],
        UiIcon::Forward => &["go-next"],
        UiIcon::Up => &["go-up"],
        UiIcon::Refresh => &["view-refresh"],
        UiIcon::Home => &["go-home"],
        UiIcon::Search => &["edit-find"],
        UiIcon::Close => &["window-close"],
        UiIcon::Plus => &["list-add"],
        UiIcon::Minus => &["list-remove"],
        UiIcon::Grid => &["view-grid"],
        UiIcon::List => &["view-list-details"],
        UiIcon::Trash => &["user-trash"],
        UiIcon::Undo => &["edit-undo"],
        UiIcon::Terminal => &["utilities-terminal"],
        UiIcon::Open => &["document-open"],
        UiIcon::Folder => &["folder"],
        _ => &[],
    };
    let texture = if names.is_empty() {
        None
    } else {
        system.symbolic_texture(painter.ctx(), names.iter().map(|name| (*name).to_string()).collect())
    };
    if let Some(texture) = texture {
        painter.image(texture, r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), fg);
    } else {
        ui_icon(painter, r, icon, fg);
    }
    if tooltip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tooltip)
    }
}
