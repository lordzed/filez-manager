//! Builds cached preview data for the inspector and quick look, and renders it
//! with egui widgets (syntax-highlighted text, markdown blocks, CSV tables,
//! archive listings, image thumbnails).

use std::path::Path;

use eframe::egui::text::{LayoutJob, TextFormat, TextWrapping};
use eframe::egui::{self, Align, Color32, CornerRadius, FontId, Frame, Label, Margin, RichText, Stroke, Ui};
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use filez_core::model::FileKind;
use filez_core::preview::{
    self, Language, PreviewKind, Token, TokenKind, CSV_MAX_COLS, CSV_MAX_ROWS, PREVIEW_READ_LIMIT,
};
use filez_core::theme::ThemePalette;

use crate::state::{MdBlock, MdKind, PreviewData};
use crate::theme_map::{alpha, col};
use crate::thumbs::ThumbCache;
use crate::util;

const MAX_TEXT_LINES: usize = 500;

pub fn kind_color(kind: FileKind) -> Color32 {
    let c = kind.color();
    Color32::from_rgb(c[0], c[1], c[2])
}

// ---------------------------------------------------------------------------
// Markdown -> blocks
// ---------------------------------------------------------------------------

fn parse_markdown(source: &str) -> Vec<MdBlock> {
    let mut blocks: Vec<MdBlock> = Vec::new();
    let mut cur = String::new();
    let mut in_item = false;
    let mut item_kind = MdKind::Paragraph;
    let mut heading: Option<usize> = None;
    let mut quote_depth = 0usize;
    let mut list_depth = 0usize;
    let mut in_code = false;
    let mut next_numbers: Vec<u64> = Vec::new();

    for ev in Parser::new_ext(source, Options::empty()) {
        match ev {
            Event::Start(tag) => match tag {
                Tag::Heading { level, .. } => {
                    heading = Some(match level {
                        pulldown_cmark::HeadingLevel::H1 => 1,
                        pulldown_cmark::HeadingLevel::H2 => 2,
                        pulldown_cmark::HeadingLevel::H3 => 3,
                        pulldown_cmark::HeadingLevel::H4 => 4,
                        _ => 5,
                    });
                    cur.clear();
                }
                Tag::Paragraph => {}
                Tag::CodeBlock(_) => {
                    in_code = true;
                    cur.clear();
                }
                Tag::List(start) => {
                    list_depth += 1;
                    next_numbers.push(start.unwrap_or(0));
                }
                Tag::Item => {
                    in_item = true;
                    cur.clear();
                    let depth = list_depth.saturating_sub(1);
                    if let Some(start) = next_numbers.last_mut() {
                        if *start > 0 {
                            item_kind = MdKind::Numbered(*start as usize);
                            *start += 1;
                        } else {
                            item_kind = MdKind::Bullet(depth);
                        }
                    } else {
                        item_kind = MdKind::Bullet(depth);
                    }
                }
                Tag::BlockQuote(_) => quote_depth += 1,
                _ => {}
            },
            Event::End(tag) => match tag {
                TagEnd::Heading(_) => {
                    let lvl = heading.take().unwrap_or(2);
                    let text = cur.trim().to_string();
                    if !text.is_empty() {
                        blocks.push(MdBlock { kind: MdKind::Heading(lvl), text });
                    }
                    cur.clear();
                }
                TagEnd::Paragraph => {
                    cur = cur.trim().to_string();
                    if !cur.is_empty() {
                        if in_item {
                            blocks.push(MdBlock { kind: item_kind, text: cur.clone() });
                        } else if quote_depth > 0 {
                            blocks.push(MdBlock { kind: MdKind::Quote, text: cur.clone() });
                        } else {
                            blocks.push(MdBlock { kind: MdKind::Paragraph, text: cur.clone() });
                        }
                    }
                    cur.clear();
                }
                TagEnd::CodeBlock => {
                    let text = cur.trim_end().to_string();
                    if !text.is_empty() {
                        blocks.push(MdBlock { kind: MdKind::Code, text });
                    }
                    cur.clear();
                    in_code = false;
                }
                TagEnd::List(_) => {
                    list_depth = list_depth.saturating_sub(1);
                    next_numbers.pop();
                }
                TagEnd::Item => {
                    let text = cur.trim().to_string();
                    if !text.is_empty() {
                        blocks.push(MdBlock { kind: item_kind, text });
                    }
                    cur.clear();
                    in_item = false;
                }
                TagEnd::BlockQuote(_) => quote_depth = quote_depth.saturating_sub(1),
                _ => {}
            },
            Event::Text(t) => {
                if in_code {
                    cur.push_str(&t);
                } else {
                    cur.push_str(&t);
                }
            }
            Event::Code(t) => {
                cur.push_str(&t);
            }
            Event::SoftBreak => cur.push(' '),
            Event::HardBreak => cur.push('\n'),
            Event::Rule => {
                if !cur.trim().is_empty() {
                    blocks.push(MdBlock { kind: MdKind::Paragraph, text: cur.trim().to_string() });
                    cur.clear();
                }
                blocks.push(MdBlock { kind: MdKind::Rule, text: String::new() });
            }
            Event::TaskListMarker(done) => cur.push_str(if done { "[x] " } else { "[ ] " }),
            _ => {}
        }
    }
    if !cur.trim().is_empty() {
        blocks.push(MdBlock { kind: MdKind::Paragraph, text: cur.trim().to_string() });
    }
    blocks
}

// ---------------------------------------------------------------------------
// Preview construction
// ---------------------------------------------------------------------------

fn unsupported(kind: PreviewKind, path: &Path) -> PreviewData {
    let ext = path.extension().map(|e| e.to_string_lossy().to_uppercase()).unwrap_or_default();
    let detail = match kind {
        PreviewKind::Pdf => "PDF pages are not rendered in-app. Open the file with your system viewer.",
        PreviewKind::Audio => "Audio is not played in-app. Open the file with your media player.",
        PreviewKind::Video => "Video is not played in-app. Open the file with your media player.",
        PreviewKind::Font => "Font files cannot be previewed in-app.",
        PreviewKind::Binary => "Binary files cannot be previewed as text.",
        PreviewKind::Empty => "This file is empty.",
        _ => "No preview is available for this file type.",
    };
    PreviewData::Unsupported {
        title: if ext.is_empty() { kind.label().to_string() } else { format!("{} · .{}", kind.label(), ext) },
        detail: detail.to_string(),
    }
}

/// Build preview data for a file. Cheap enough to run whenever the inspector's
/// primary selection changes; callers cache the result.
pub fn build_preview(path: &Path, _size: u64, _modified: Option<u64>) -> PreviewData {
    let kind = preview::classify(path);
    match kind {
        PreviewKind::Image => {
            if !preview::is_raster_image(path) {
                return unsupported(PreviewKind::Image, path);
            }
            match image::ImageReader::open(path)
                .map_err(|e| e.to_string())
                .and_then(|r| r.into_dimensions().map_err(|e| e.to_string()))
            {
                Ok((w, h)) => PreviewData::Image { width: w, height: h },
                Err(err) => PreviewData::Error(format!("Couldn't read image: {err}")),
            }
        }
        PreviewKind::Text | PreviewKind::Code | PreviewKind::Svg => {
            let lang = if kind == PreviewKind::Svg { Language::Html } else { Language::from_path(path) };
            match preview::text_preview(path, PREVIEW_READ_LIMIT) {
                Ok(tp) => {
                    if tp.binary {
                        return unsupported(PreviewKind::Binary, path);
                    }
                    let total_lines = tp.text.lines().count();
                    let text: String = tp.text.lines().take(MAX_TEXT_LINES).collect::<Vec<_>>().join("\n");
                    let lines = preview::highlight_lines(&text, lang);
                    PreviewData::Text {
                        lines,
                        language: lang,
                        lossy: tp.lossy,
                        truncated: tp.truncated || total_lines > MAX_TEXT_LINES,
                        wrap: false,
                    }
                }
                Err(err) => PreviewData::Error(format!("Couldn’t read file: {err}")),
            }
        }
        PreviewKind::Markdown => match preview::text_preview(path, PREVIEW_READ_LIMIT) {
            Ok(tp) => {
                let blocks = parse_markdown(&tp.text);
                PreviewData::Markdown { blocks, truncated: tp.truncated }
            }
            Err(err) => PreviewData::Error(format!("Couldn’t read file: {err}")),
        },
        PreviewKind::Json => match preview::text_preview(path, PREVIEW_READ_LIMIT) {
            Ok(tp) => {
                let (text, truncated) = match preview::pretty_json(&tp.text) {
                    Ok(pretty) => (pretty, tp.truncated),
                    Err(_) => (tp.text.clone(), tp.truncated),
                };
                let text: String = text.lines().take(MAX_TEXT_LINES).collect::<Vec<_>>().join("\n");
                let lines = preview::highlight_lines(&text, Language::Json);
                PreviewData::Text { lines, language: Language::Json, lossy: tp.lossy, truncated, wrap: false }
            }
            Err(err) => PreviewData::Error(format!("Couldn’t read file: {err}")),
        },
        PreviewKind::Csv => match preview::text_preview(path, PREVIEW_READ_LIMIT) {
            Ok(tp) => {
                let first = tp.text.lines().next().unwrap_or("");
                let delimiter = preview::detect_delimiter(first);
                let rows = preview::parse_csv_limited(&tp.text, delimiter, CSV_MAX_ROWS, CSV_MAX_COLS);
                let truncated = tp.truncated || rows.len() >= CSV_MAX_ROWS;
                PreviewData::Csv { rows, delimiter, truncated }
            }
            Err(err) => PreviewData::Error(format!("Couldn’t read file: {err}")),
        },
        PreviewKind::Archive => match filez_core::archive::list_entries(path) {
            Ok(entries) => PreviewData::Archive { entries, error: None },
            Err(err) => PreviewData::Archive { entries: Vec::new(), error: Some(err.to_string()) },
        },
        other => unsupported(other, path),
    }
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

fn token_color(kind: TokenKind, dark: bool, pal: &ThemePalette) -> Color32 {
    let c = |r, g, b| Color32::from_rgb(r, g, b);
    if dark {
        match kind {
            TokenKind::Plain => col(pal.text),
            TokenKind::Keyword => c(198, 120, 221),
            TokenKind::String => c(152, 195, 121),
            TokenKind::Comment => c(127, 132, 142),
            TokenKind::Number => c(209, 154, 102),
            TokenKind::Type => c(229, 192, 123),
            TokenKind::Function => c(97, 175, 239),
            TokenKind::Operator => c(86, 182, 194),
            TokenKind::Punctuation => col(pal.text_secondary),
            TokenKind::Key => c(224, 108, 117),
            TokenKind::Tag => c(224, 108, 117),
            TokenKind::Attribute => c(209, 154, 102),
            TokenKind::Heading => c(198, 120, 221),
            TokenKind::Emphasis => c(229, 192, 123),
            TokenKind::Code => c(152, 195, 121),
            TokenKind::Link => c(97, 175, 239),
        }
    } else {
        match kind {
            TokenKind::Plain => col(pal.text),
            TokenKind::Keyword => c(150, 40, 160),
            TokenKind::String => c(70, 130, 50),
            TokenKind::Comment => c(125, 130, 140),
            TokenKind::Number => c(180, 100, 20),
            TokenKind::Type => c(150, 110, 10),
            TokenKind::Function => c(25, 95, 190),
            TokenKind::Operator => c(20, 125, 145),
            TokenKind::Punctuation => col(pal.text_secondary),
            TokenKind::Key => c(185, 45, 55),
            TokenKind::Tag => c(185, 45, 55),
            TokenKind::Attribute => c(165, 95, 20),
            TokenKind::Heading => c(150, 40, 160),
            TokenKind::Emphasis => c(150, 110, 10),
            TokenKind::Code => c(70, 130, 50),
            TokenKind::Link => c(25, 95, 190),
        }
    }
}

fn text_job(lines: &[Vec<Token>], pal: &ThemePalette, size: f32) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap = TextWrapping { max_width: f32::INFINITY, ..Default::default() };
    let font = FontId::monospace(size);
    for (li, line) in lines.iter().enumerate() {
        for tok in line {
            let color = token_color(tok.kind, pal.dark, pal);
            job.append(&tok.text, 0.0, TextFormat { font_id: font.clone(), color, ..Default::default() });
        }
        if li + 1 < lines.len() {
            job.append("\n", 0.0, TextFormat { font_id: font.clone(), color: Color32::TRANSPARENT, ..Default::default() });
        }
    }
    job
}

fn text_stats(data: &PreviewData) -> Option<String> {
    match data {
        PreviewData::Text { lines, language, lossy, truncated, .. } => {
            let mut parts = vec![format!("{} lines", lines.len()), language.label().to_string()];
            if *truncated {
                parts.push("truncated preview".into());
            }
            if *lossy {
                parts.push("lossy decoding".into());
            }
            Some(parts.join(" · "))
        }
        PreviewData::Markdown { blocks, truncated } => {
            let mut parts = vec![format!("{} blocks", blocks.len())];
            if *truncated {
                parts.push("truncated preview".into());
            }
            Some(parts.join(" · "))
        }
        PreviewData::Csv { rows, delimiter, truncated } => {
            let cols = rows.iter().map(|r| r.len()).max().unwrap_or(0);
            let mut parts = vec![format!("{} rows × {} cols", rows.len(), cols), format!("delimiter {}", delimiter_label(*delimiter))];
            if *truncated {
                parts.push("truncated".into());
            }
            Some(parts.join(" · "))
        }
        PreviewData::Image { width, height } => Some(format!("{width} × {height} px")),
        _ => None,
    }
}

pub fn delimiter_label(d: char) -> &'static str {
    match d {
        ',' => "comma",
        ';' => "semicolon",
        '\t' => "tab",
        '|' => "pipe",
        _ => "custom",
    }
}

/// Render preview data inside the current `Ui`. The caller decides scrolling:
/// textual previews should live inside `ScrollArea::both()`, everything else
/// inside `ScrollArea::vertical()`.
pub fn preview_ui(
    ui: &mut Ui,
    data: &PreviewData,
    path: &Path,
    pal: &ThemePalette,
    thumbs: &mut ThumbCache,
    max_image_height: f32,
) {
    match data {
        PreviewData::None => {}
        PreviewData::Text { lines, truncated, .. } => {
            if lines.is_empty() {
                ui.label(RichText::new("Empty file").color(col(pal.text_tertiary)));
            } else {
                let job = text_job(lines, pal, 12.0);
                ui.add(Label::new(job).selectable(true));
            }
            if *truncated {
                ui.add_space(4.0);
                ui.label(RichText::new("Preview truncated — open the file to see everything.").size(11.0).color(col(pal.text_tertiary)));
            }
        }
        PreviewData::Markdown { blocks, truncated } => {
            if blocks.is_empty() {
                ui.label(RichText::new("Empty document").color(col(pal.text_tertiary)));
            }
            for block in blocks {
                match block.kind {
                    MdKind::Heading(level) => {
                        let size = match level {
                            1 => 21.0,
                            2 => 17.5,
                            3 => 15.0,
                            _ => 13.5,
                        };
                        ui.add_space(if level <= 2 { 6.0 } else { 3.0 });
                        ui.add(Label::new(RichText::new(&block.text).size(size).strong().color(col(pal.text))).wrap());
                        if level <= 2 {
                            let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
                            ui.painter().rect_filled(rect, CornerRadius::ZERO, col(pal.border));
                        }
                    }
                    MdKind::Paragraph => {
                        ui.add(Label::new(RichText::new(&block.text).size(13.0).color(col(pal.text))).wrap());
                        ui.add_space(4.0);
                    }
                    MdKind::Bullet(depth) => {
                        ui.horizontal_wrapped(|ui| {
                            ui.add_space(depth as f32 * 14.0);
                            ui.label(RichText::new("•").color(col(pal.accent)));
                            ui.add(Label::new(RichText::new(&block.text).size(13.0).color(col(pal.text))).wrap());
                        });
                    }
                    MdKind::Numbered(n) => {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(format!("{n}.")).color(col(pal.text_secondary)));
                            ui.add(Label::new(RichText::new(&block.text).size(13.0).color(col(pal.text))).wrap());
                        });
                    }
                    MdKind::Code => {
                        Frame::new()
                            .fill(col(pal.preview))
                            .stroke(Stroke::new(1.0, col(pal.border)))
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::same(8))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.add(Label::new(RichText::new(&block.text).monospace().size(12.0).color(col(pal.text))).wrap());
                            });
                        ui.add_space(4.0);
                    }
                    MdKind::Quote => {
                        Frame::new()
                            .fill(alpha(col(pal.accent), 22))
                            .corner_radius(CornerRadius::same(4))
                            .inner_margin(Margin::symmetric(10, 6))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.add(Label::new(RichText::new(&block.text).italics().size(13.0).color(col(pal.text_secondary))).wrap());
                            });
                        ui.add_space(4.0);
                    }
                    MdKind::Rule => {
                        ui.add_space(4.0);
                        let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
                        ui.painter().rect_filled(rect, CornerRadius::ZERO, col(pal.border));
                        ui.add_space(4.0);
                    }
                }
            }
            if *truncated {
                ui.add_space(4.0);
                ui.label(RichText::new("Preview truncated — open the file to see everything.").size(11.0).color(col(pal.text_tertiary)));
            }
        }
        PreviewData::Json { pretty, truncated } => {
            let lines = preview::highlight_lines(pretty, Language::Json);
            let job = text_job(&lines, pal, 12.0);
            ui.add(Label::new(job).selectable(true));
            if *truncated {
                ui.label(RichText::new("Preview truncated.").size(11.0).color(col(pal.text_tertiary)));
            }
        }
        PreviewData::Csv { rows, delimiter, truncated } => {
            if rows.is_empty() {
                ui.label(RichText::new("No rows").color(col(pal.text_tertiary)));
            } else {
                csv_table(ui, rows, pal);
            }
            if *delimiter != ',' {
                ui.label(RichText::new(format!("Delimiter auto-detected: {}", delimiter_label(*delimiter))).size(11.0).color(col(pal.text_tertiary)));
            }
            if *truncated {
                ui.label(RichText::new("Showing the first rows only.").size(11.0).color(col(pal.text_tertiary)));
            }
        }
        PreviewData::Image { width, height } => {
            let aspect = (*width as f32 / (*height).max(1) as f32).max(0.01);
            let bucket = crate::thumbs::bucket_for(ui.available_width().min(max_image_height));
            thumbs.request(path, bucket);
            let avail_w = ui.available_width().max(60.0);
            let max_h = max_image_height.min(ui.available_height().max(120.0)).max(80.0);
            let mut dw = avail_w;
            let mut dh = dw / aspect;
            if dh > max_h {
                dh = max_h;
                dw = dh * aspect;
            }
            let (rect, _) = ui.allocate_exact_size(egui::vec2(avail_w, dh), egui::Sense::hover());
            let dst = egui::Rect::from_center_size(rect.center(), egui::vec2(dw, dh));
            if let Some((tex, _)) = thumbs.ready(path, bucket) {
                // Soft checker plate behind the image.
                ui.painter().rect_filled(dst.expand(3.0), CornerRadius::same(6), alpha(col(pal.text), 12));
                ui.painter().image(tex, dst, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
            } else {
                match thumbs.get(path, bucket) {
                    Some(crate::thumbs::Thumb::Failed) => {
                        ui.painter().text(
                            dst.center(),
                            egui::Align2::CENTER_CENTER,
                            "Couldn’t decode image",
                            FontId::proportional(13.0),
                            col(pal.text_tertiary),
                        );
                    }
                    _ => {
                        ui.painter().text(
                            dst.center(),
                            egui::Align2::CENTER_CENTER,
                            "Loading preview…",
                            FontId::proportional(12.5),
                            col(pal.text_tertiary),
                        );
                        ui.ctx().request_repaint();
                    }
                }
            }
            ui.add_space(4.0);
            ui.label(RichText::new(format!("{width} × {height} px")).size(11.0).color(col(pal.text_tertiary)));
        }
        PreviewData::Archive { entries, error } => {
            if let Some(err) = error {
                ui.label(RichText::new(err).color(Color32::from_rgb(220, 90, 80)));
            } else if entries.is_empty() {
                ui.label(RichText::new("This archive is empty.").color(col(pal.text_tertiary)));
            } else {
                egui::ScrollArea::vertical().id_salt("archive-list").max_height(260.0).show(ui, |ui| {
                    for entry in entries {
                        ui.horizontal(|ui| {
                            if entry.is_dir {
                                ui.label(RichText::new("▸").color(col(pal.text_tertiary)));
                            } else {
                                ui.label(RichText::new("·").color(col(pal.text_tertiary)));
                            }
                            ui.add(Label::new(RichText::new(&entry.name).size(12.0).color(col(pal.text))).truncate());
                            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                                if !entry.is_dir {
                                    ui.label(RichText::new(filez_core::util::short_size(entry.size)).size(11.0).color(col(pal.text_secondary)));
                                }
                            });
                        });
                    }
                });
                let total: u64 = entries.iter().map(|e| e.size).sum();
                ui.label(
                    RichText::new(format!("{} entries · {}", entries.len(), filez_core::util::human_size(total)))
                        .size(11.0)
                        .color(col(pal.text_tertiary)),
                );
            }
        }
        PreviewData::Unsupported { title, detail } => {
            ui.vertical_centered(|ui| {
                ui.add_space(18.0);
                let (rect, _) = ui.allocate_exact_size(egui::vec2(44.0, 44.0), egui::Sense::hover());
                let ib = filez_core::model::FileKind::from_name(path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default().as_str(), false, false);
                crate::icons::file_page(ui.painter(), rect, kind_color(ib), &strip_dot(&path.extension().map(|e| e.to_string_lossy().to_uppercase()).unwrap_or_default()), false, false);
                ui.add_space(8.0);
                ui.label(RichText::new(title).strong().color(col(pal.text)));
                ui.add(Label::new(RichText::new(detail).size(12.0).color(col(pal.text_secondary))).wrap());
            });
        }
        PreviewData::Error(msg) => {
            ui.add(Label::new(RichText::new(msg).color(Color32::from_rgb(220, 90, 80))).wrap());
        }
    }
}

fn strip_dot(ext: &str) -> String {
    ext.chars().filter(|c| c.is_ascii_alphanumeric()).take(5).collect::<String>().to_uppercase()
}

fn csv_table(ui: &mut Ui, rows: &[Vec<String>], pal: &ThemePalette) {
    let cols = rows.iter().map(|r| r.len()).max().unwrap_or(1).max(1);
    let col_w = 130.0f32;
    egui::ScrollArea::horizontal().id_salt("csv-h").show(ui, |ui| {
        egui::Grid::new("csv-grid")
            .striped(true)
            .spacing(egui::vec2(14.0, 4.0))
            .min_col_width(40.0)
            .show(ui, |ui| {
                for (ri, row) in rows.iter().enumerate() {
                    for ci in 0..cols {
                        let cell = row.get(ci).map(|s| s.as_str()).unwrap_or("");
                        let text = util::shorten(cell.replace('\n', " ").as_str(), 60);
                        let rich = if ri == 0 {
                            RichText::new(text).size(12.0).strong().color(col(pal.text))
                        } else {
                            RichText::new(text).size(12.0).color(col(pal.text))
                        };
                        let _ = col_w;
                        ui.add(Label::new(rich).truncate());
                    }
                    ui.end_row();
                }
            });
    });
}

/// Compact preview block used by the inspector: header stats + content.
pub fn preview_stats(data: &PreviewData) -> Option<String> {
    text_stats(data)
}
