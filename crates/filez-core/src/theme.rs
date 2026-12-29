//! Color themes: the 17 bundled palettes, seed/tint surface derivation, custom
//! JSON theme validation and loading from the user's themes folder.

use serde_json::Value;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    pub fn hex(hex: &str) -> Option<Self> {
        let hex = hex.strip_prefix('#')?;
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        Some(Self::new(
            u8::from_str_radix(&hex[0..2], 16).ok()?,
            u8::from_str_radix(&hex[2..4], 16).ok()?,
            u8::from_str_radix(&hex[4..6], 16).ok()?,
        ))
    }

    pub fn to_hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }

    fn linear(channel: u8) -> f64 {
        let c = channel as f64 / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }

    /// WCAG relative luminance (0 = black, 1 = white).
    pub fn luminance(self) -> f64 {
        0.2126 * Self::linear(self.r) + 0.7152 * Self::linear(self.g) + 0.0722 * Self::linear(self.b)
    }

    pub fn contrast(self, other: Rgb) -> f64 {
        let a = self.luminance();
        let b = other.luminance();
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// Opaque blend `self * (1 - t) + other * t`.
    pub fn blend(self, other: Rgb, t: f64) -> Rgb {
        let t = t.clamp(0.0, 1.0);
        let mix = |a: u8, b: u8| ((a as f64) * (1.0 - t) + (b as f64) * t).round().clamp(0.0, 255.0) as u8;
        Rgb::new(mix(self.r, other.r), mix(self.g, other.g), mix(self.b, other.b))
    }

    pub fn scale(self, factor: f64) -> Rgb {
        let f = |c: u8| ((c as f64) * factor).round().clamp(0.0, 255.0) as u8;
        Rgb::new(f(self.r), f(self.g), f(self.b))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StatedColors {
    pub content: Rgb,
    pub sidebar: Rgb,
    pub inspector: Rgb,
    pub preview: Rgb,
    pub chrome: Rgb,
    pub alternating_row: Rgb,
    pub selection: Rgb,
    pub accent: Rgb,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ThemeKind {
    Derived {
        tint_strength: f64,
        light_shift: f64,
        dark_shift: f64,
    },
    Stated {
        light: StatedColors,
        dark: StatedColors,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct ThemeDefinition {
    pub id: String,
    pub name: String,
    pub comment: String,
    pub order: i64,
    pub seed: [f64; 3],
    pub kind: ThemeKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThemeError(pub String);

impl std::fmt::Display for ThemeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ThemeError {}

fn valid_id(id: &str) -> bool {
    if id.is_empty() || id.len() > 48 || id == "system" {
        return false;
    }
    let mut parts = id.split('-');
    let Some(first) = parts.next() else { return false };
    if first.is_empty() || !first.as_bytes()[0].is_ascii_lowercase() {
        return false;
    }
    if !first.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()) {
        return false;
    }
    parts.all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()))
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 40
        && name == name.trim()
        && !name.contains('%')
        && !name.chars().any(|c| c.is_control())
}

fn number_in(value: &Value, min: f64, max: f64) -> Option<f64> {
    let n = value.as_f64()?;
    (n.is_finite() && n >= min && n <= max).then_some(n)
}

fn keys_of(obj: &serde_json::Map<String, Value>, expected: &[&str]) -> bool {
    obj.len() == expected.len() && expected.iter().all(|k| obj.contains_key(*k))
}

fn parse_rgb(value: &Value) -> Result<Rgb, ThemeError> {
    let text = value.as_str().ok_or_else(|| ThemeError("Colors are written #RRGGBB in sRGB".into()))?;
    Rgb::hex(text).filter(|_| text.len() == 7 && text.starts_with('#')).ok_or_else(|| ThemeError(format!("Invalid color {text}")))
}

fn parse_stated(value: &Value) -> Result<StatedColors, ThemeError> {
    const KEYS: [&str; 8] = ["content", "sidebar", "inspector", "preview", "chrome", "alternatingRow", "selection", "accent"];
    let obj = value.as_object().ok_or_else(|| ThemeError("Expected a color object".into()))?;
    if !keys_of(obj, &KEYS) {
        return Err(ThemeError("Expected every surface, selection and accent color".into()));
    }
    Ok(StatedColors {
        content: parse_rgb(&obj["content"])?,
        sidebar: parse_rgb(&obj["sidebar"])?,
        inspector: parse_rgb(&obj["inspector"])?,
        preview: parse_rgb(&obj["preview"])?,
        chrome: parse_rgb(&obj["chrome"])?,
        alternating_row: parse_rgb(&obj["alternatingRow"])?,
        selection: parse_rgb(&obj["selection"])?,
        accent: parse_rgb(&obj["accent"])?,
    })
}

fn validate_stated(colors: &StatedColors, dark: bool) -> Result<(), ThemeError> {
    let surfaces = [
        ("content", colors.content),
        ("sidebar", colors.sidebar),
        ("inspector", colors.inspector),
        ("preview", colors.preview),
        ("chrome", colors.chrome),
        ("alternatingRow", colors.alternating_row),
        ("selection", colors.selection),
    ];
    for (name, rgb) in surfaces {
        let lum = rgb.luminance();
        if dark && lum > 0.12 {
            return Err(ThemeError(format!("{name} is too light for a dark appearance")));
        }
        if !dark && lum < 0.4 {
            return Err(ThemeError(format!("{name} is too dark for a light appearance")));
        }
    }
    for (name, rgb) in surfaces.iter().take(6) {
        if colors.accent.contrast(*rgb) < 4.5 {
            return Err(ThemeError(format!("accent needs 4.5:1 contrast with {name}")));
        }
    }
    Ok(())
}

impl ThemeDefinition {
    /// Strict parser mirroring the upstream schema rules for contributed themes.
    pub fn from_json(text: &str) -> Result<Self, ThemeError> {
        let value: Value = serde_json::from_str(text).map_err(|e| ThemeError(format!("Invalid JSON: {e}")))?;
        let obj = value.as_object().ok_or_else(|| ThemeError("Theme must be a JSON object".into()))?;

        let derived_keys = ["version", "id", "name", "comment", "order", "seed", "tintStrength", "lightnessShift"];
        let stated_keys = ["version", "id", "name", "comment", "order", "seed", "light", "dark"];
        let is_derived = keys_of(obj, &derived_keys);
        let is_stated = keys_of(obj, &stated_keys);
        if !is_derived && !is_stated {
            return Err(ThemeError("Unknown or missing theme fields".into()));
        }
        if obj["version"].as_i64() != Some(1) {
            return Err(ThemeError("Unsupported theme version".into()));
        }
        let id = obj["id"].as_str().ok_or_else(|| ThemeError("Missing theme id".into()))?.to_string();
        if !valid_id(&id) {
            return Err(ThemeError(format!("Invalid theme id “{id}”")));
        }
        let name = obj["name"].as_str().ok_or_else(|| ThemeError("Missing theme name".into()))?.to_string();
        if !valid_name(&name) {
            return Err(ThemeError("Invalid theme name".into()));
        }
        let comment = obj["comment"].as_str().ok_or_else(|| ThemeError("Missing theme comment".into()))?.to_string();
        if comment.trim().is_empty() || comment.chars().count() > 240 {
            return Err(ThemeError("Invalid theme comment".into()));
        }
        let order = obj["order"].as_i64().ok_or_else(|| ThemeError("Invalid theme order".into()))?;
        if !(1..=10_000).contains(&order) {
            return Err(ThemeError("Theme order must be between 1 and 10000".into()));
        }
        let seed_arr = obj["seed"].as_array().ok_or_else(|| ThemeError("Seed must be three RGB values".into()))?;
        if seed_arr.len() != 3 {
            return Err(ThemeError("Seed must be three RGB values".into()));
        }
        let mut seed = [0.0; 3];
        for (i, v) in seed_arr.iter().enumerate() {
            seed[i] = number_in(v, 0.0, 1.0).ok_or_else(|| ThemeError("Seed channels must be in 0..1".into()))?;
        }
        let kind = if is_derived {
            let tint_strength = number_in(&obj["tintStrength"], 0.0, 1.25)
                .ok_or_else(|| ThemeError("tintStrength must be between 0 and 1.25".into()))?;
            let shift = obj["lightnessShift"].as_object().ok_or_else(|| ThemeError("Expected light and dark lightness shifts".into()))?;
            if !keys_of(shift, &["light", "dark"]) {
                return Err(ThemeError("Expected light and dark lightness shifts".into()));
            }
            let light_shift = number_in(&shift["light"], -0.02, 0.04)
                .ok_or_else(|| ThemeError("Light lightnessShift is out of range".into()))?;
            let dark_shift = number_in(&shift["dark"], -0.12, 0.04)
                .ok_or_else(|| ThemeError("Dark lightnessShift is out of range".into()))?;
            ThemeKind::Derived { tint_strength, light_shift, dark_shift }
        } else {
            let light = parse_stated(&obj["light"])?;
            let dark = parse_stated(&obj["dark"])?;
            validate_stated(&light, false)?;
            validate_stated(&dark, true)?;
            ThemeKind::Stated { light, dark }
        };
        Ok(Self { id, name, comment, order, seed, kind })
    }
}

macro_rules! bundled_themes {
    ($($id:literal => $file:literal),+ $(,)?) => {
        pub const BUNDLED_JSON: &[(&str, &str)] = &[
            $(($id, include_str!(concat!("../../../assets/themes/", $file))),)+
        ];
    };
}

bundled_themes!(
    "graphite" => "graphite.json",
    "blue" => "blue.json",
    "green" => "green.json",
    "purple" => "purple.json",
    "sand" => "sand.json",
    "teal" => "teal.json",
    "rose" => "rose.json",
    "amber" => "amber.json",
    "slate" => "slate.json",
    "sage" => "sage.json",
    "coral" => "coral.json",
    "plum" => "plum.json",
    "ice" => "ice.json",
    "midnight" => "midnight.json",
    "catppuccin" => "catppuccin.json",
    "dracula" => "dracula.json",
    "tokyo-night" => "tokyo-night.json",
);

/// Bundled themes sorted by their declared order.
pub fn bundled_themes() -> Vec<ThemeDefinition> {
    let mut out: Vec<ThemeDefinition> = BUNDLED_JSON
        .iter()
        .filter_map(|(_, text)| ThemeDefinition::from_json(text).ok())
        .collect();
    out.sort_by_key(|t| (t.order, t.name.clone()));
    out
}

/// Load and validate extra themes from `dir` (max 1024 entries, files ≤ 16 KiB).
/// Invalid files and duplicates of bundled IDs, names or orders are skipped.
pub fn load_user_themes(dir: &Path) -> Vec<ThemeDefinition> {
    let bundled = bundled_themes();
    let mut seen_ids: HashSet<String> = bundled.iter().map(|t| t.id.clone()).collect();
    let mut seen_names: HashSet<String> = bundled.iter().map(|t| t.name.clone()).collect();
    let mut seen_orders: HashSet<i64> = bundled.iter().map(|t| t.order).collect();
    seen_ids.insert("system".into());
    seen_names.insert("System".into());
    let mut themes = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else { return themes };
    for (index, entry) in entries.flatten().take(1024).enumerate() {
        let path: PathBuf = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(meta) = fs::metadata(&path) else { continue };
        if !meta.is_file() || meta.len() > 16 * 1024 {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else { continue };
        match ThemeDefinition::from_json(&text) {
            Ok(theme) => {
                if seen_ids.contains(&theme.id) || seen_names.contains(&theme.name) || seen_orders.contains(&theme.order) {
                    eprintln!("filez-manager: skipping theme {}: duplicate id, name or order", path.display());
                    continue;
                }
                seen_ids.insert(theme.id.clone());
                seen_names.insert(theme.name.clone());
                seen_orders.insert(theme.order);
                themes.push(theme);
            }
            Err(err) => eprintln!("filez-manager: skipping theme {index} in {}: {err}", dir.display()),
        }
    }
    themes.sort_by_key(|t| (t.order, t.name.clone()));
    themes
}

/// Complete theme choice list: bundled plus user themes, sorted. The synthetic
/// "System" theme is handled separately by the UI.
pub fn catalog(user_dir: &Path) -> Vec<ThemeDefinition> {
    let mut all = bundled_themes();
    all.extend(load_user_themes(user_dir));
    all.sort_by_key(|t| (t.order, t.name.clone()));
    all
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ThemePalette {
    pub dark: bool,
    pub content: Rgb,
    pub sidebar: Rgb,
    pub inspector: Rgb,
    pub preview: Rgb,
    pub chrome: Rgb,
    pub alternating_row: Rgb,
    pub selection: Rgb,
    pub accent: Rgb,
    /// Readable foreground (text/icons) when painted on top of `accent`.
    pub accent_text: Rgb,
    /// Readable foreground when painted on top of `selection`.
    pub selected_text: Rgb,
    pub text: Rgb,
    pub text_secondary: Rgb,
    pub text_tertiary: Rgb,
    pub border: Rgb,
    pub hover: Rgb,
}

fn selection_from_seed(seed: [f64; 3]) -> Rgb {
    let mut r = seed[0];
    let mut g = seed[1];
    let mut b = seed[2];
    let mut rgb = Rgb::new((r * 255.0).round() as u8, (g * 255.0).round() as u8, (b * 255.0).round() as u8);
    let mut guard = 0;
    while rgb.luminance() > 0.12 && guard < 64 {
        r *= 0.94;
        g *= 0.94;
        b *= 0.94;
        rgb = Rgb::new((r * 255.0).round() as u8, (g * 255.0).round() as u8, (b * 255.0).round() as u8);
        guard += 1;
    }
    rgb
}

/// Derive a surface from the seed, following upstream's hue/tint/lightness rules.
fn derived_surface(seed: [f64; 3], dark: bool, role: SurfaceRole, tint_strength: f64, shift: f64) -> Rgb {
    let (r, g, b) = (seed[0], seed[1], seed[2]);
    let max_c = r.max(g).max(b);
    let min_c = r.min(g).min(b);
    let chroma = max_c - min_c;
    let mut hue = 0.0f64;
    if chroma > 0.0001 {
        if max_c == r {
            hue = ((g - b) / chroma) % 6.0;
        } else if max_c == g {
            hue = (b - r) / chroma + 2.0;
        } else {
            hue = (r - g) / chroma + 4.0;
        }
        hue /= 6.0;
        if hue < 0.0 {
            hue += 1.0;
        }
    }
    let saturation = if chroma < 0.025 { 0.0 } else { (if dark { 0.33 } else { 0.40 }) * tint_strength };
    let mut level = match role {
        SurfaceRole::Content => if dark { 0.29 } else { 0.92 },
        SurfaceRole::Sidebar | SurfaceRole::Inspector => if dark { 0.31 } else { 0.86 },
        SurfaceRole::Preview => if dark { 0.26 } else { 0.94 },
        SurfaceRole::Chrome => if dark { 0.33 } else { 0.82 },
        SurfaceRole::AlternatingRow => if dark { 0.31 } else { 0.90 },
    };
    if dark && chroma < 0.025 {
        level -= 0.10;
    }
    level = (level + shift).clamp(0.0, 1.0);
    let c = (1.0 - (2.0 * level - 1.0).abs()) * saturation;
    let h6 = hue * 6.0;
    let x = c * (1.0 - (h6 % 2.0 - 1.0).abs());
    let m = level - c / 2.0;
    let (rr, gg, bb) = if h6 < 1.0 {
        (c, x, 0.0)
    } else if h6 < 2.0 {
        (x, c, 0.0)
    } else if h6 < 3.0 {
        (0.0, c, x)
    } else if h6 < 4.0 {
        (0.0, x, c)
    } else if h6 < 5.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    let to_u8 = |v: f64| ((v + m).clamp(0.0, 1.0) * 255.0).round() as u8;
    Rgb::new(to_u8(rr), to_u8(gg), to_u8(bb))
}

#[derive(Clone, Copy)]
enum SurfaceRole {
    Content,
    Sidebar,
    Inspector,
    Preview,
    Chrome,
    AlternatingRow,
}

fn build_palette(dark: bool, colors: StatedColors) -> ThemePalette {
    let StatedColors {
        content,
        sidebar,
        inspector,
        preview,
        chrome,
        alternating_row,
        selection,
        accent,
    } = colors;
    let selected_text = if selection.luminance() > 0.35 { Rgb::new(20, 20, 22) } else { Rgb::new(250, 250, 252) };
    // Accent fills are independent of row selection (derived themes use a
    // near-white accent in dark mode and a deep accent in light mode), so
    // pick the foreground with the better contrast against the accent itself.
    let on_light = Rgb::new(250, 250, 252);
    let on_dark = Rgb::new(20, 20, 22);
    let accent_text = if accent.contrast(on_dark) >= accent.contrast(on_light) { on_dark } else { on_light };
    let light_text = content.luminance() > 0.35;
    let (text, text_secondary, text_tertiary) = if light_text {
        (Rgb::new(28, 28, 30), Rgb::new(92, 97, 105), Rgb::new(132, 138, 148))
    } else {
        (Rgb::new(240, 242, 246), Rgb::new(178, 184, 194), Rgb::new(124, 131, 143))
    };
    let border = content.blend(accent, 0.25);
    let hover = content.blend(accent, if dark { 0.16 } else { 0.10 });
    ThemePalette {
        dark,
        content,
        sidebar,
        inspector,
        preview,
        chrome,
        alternating_row,
        selection,
        accent,
        accent_text,
        selected_text,
        text,
        text_secondary,
        text_tertiary,
        border,
        hover,
    }
}

/// Built-in "System" appearance, approximating a native desktop palette.
pub fn system_palette(dark: bool) -> ThemePalette {
    let colors = if dark {
        StatedColors {
            content: Rgb::new(29, 31, 35),
            sidebar: Rgb::new(36, 38, 43),
            inspector: Rgb::new(33, 35, 40),
            preview: Rgb::new(22, 24, 27),
            chrome: Rgb::new(45, 48, 54),
            alternating_row: Rgb::new(34, 36, 40),
            selection: Rgb::new(35, 91, 158),
            accent: Rgb::new(111, 176, 255),
        }
    } else {
        StatedColors {
            content: Rgb::new(255, 255, 255),
            sidebar: Rgb::new(240, 241, 244),
            inspector: Rgb::new(246, 246, 248),
            preview: Rgb::new(255, 255, 255),
            chrome: Rgb::new(244, 244, 246),
            alternating_row: Rgb::new(250, 250, 251),
            selection: Rgb::new(0, 98, 220),
            accent: Rgb::new(0, 98, 220),
        }
    };
    let mut palette = build_palette(dark, colors);
    palette.border = if dark { Rgb::new(65, 67, 73) } else { Rgb::new(218, 219, 224) };
    palette.hover = if dark { Rgb::new(44, 47, 53) } else { Rgb::new(238, 240, 244) };
    palette
}

pub fn resolve_theme(theme: &ThemeDefinition, dark: bool) -> ThemePalette {
    match &theme.kind {
        ThemeKind::Stated { light, dark: d } => {
            let c = if dark { d } else { light };
            build_palette(dark, *c)
        }
        ThemeKind::Derived { tint_strength, light_shift, dark_shift } => {
            let shift = if dark { *dark_shift } else { *light_shift };
            let surf = |role| derived_surface(theme.seed, dark, role, *tint_strength, shift);
            let content = surf(SurfaceRole::Content);
            let sidebar = surf(SurfaceRole::Sidebar);
            let inspector = surf(SurfaceRole::Inspector);
            let preview = surf(SurfaceRole::Preview);
            let chrome = surf(SurfaceRole::Chrome);
            let alternating_row = surf(SurfaceRole::AlternatingRow);
            let selection_rgb = selection_from_seed(theme.seed);
            let selection = if dark {
                selection_rgb
            } else {
                chrome.blend(Rgb::new(0, 0, 0), 0.08)
            };
            // Derived accent: dark lifts the seed toward white, light deepens it.
            let seed_u8 = |v: f64| (v * 255.0).round().clamp(0.0, 255.0) as u8;
            let mut sr = seed_u8(theme.seed[0]);
            let mut sg = seed_u8(theme.seed[1]);
            let mut sb = seed_u8(theme.seed[2]);
            let _ = (&mut sr, &mut sg, &mut sb);
            let base = selection_rgb;
            let accent = if dark {
                let lift = 0.90;
                Rgb::new(
                    ((base.r as f64 / 255.0 + (1.0 - base.r as f64 / 255.0) * lift) * 255.0).round().clamp(0.0, 255.0) as u8,
                    ((base.g as f64 / 255.0 + (1.0 - base.g as f64 / 255.0) * lift) * 255.0).round().clamp(0.0, 255.0) as u8,
                    ((base.b as f64 / 255.0 + (1.0 - base.b as f64 / 255.0) * lift) * 255.0).round().clamp(0.0, 255.0) as u8,
                )
            } else {
                base.scale(0.80)
            };
            build_palette(
                dark,
                StatedColors { content, sidebar, inspector, preview, chrome, alternating_row, selection, accent },
            )
        }
    }
}

/// Resolve by theme ID, falling back to System for unknown IDs.
pub fn resolve(theme_id: &str, catalog: &[ThemeDefinition], dark: bool) -> ThemePalette {
    if theme_id == "system" {
        return system_palette(dark);
    }
    match catalog.iter().find(|t| t.id == theme_id) {
        Some(theme) => resolve_theme(theme, dark),
        None => system_palette(dark),
    }
}

/// Look up a theme's display name, `System` for the built-in default.
pub fn theme_name(id: &str, catalog: &[ThemeDefinition]) -> String {
    if id == "system" {
        "System".into()
    } else {
        catalog.iter().find(|t| t.id == id).map(|t| t.name.clone()).unwrap_or_else(|| "System".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_themes_parse_in_order() {
        let themes = bundled_themes();
        assert_eq!(themes.len(), 17);
        assert_eq!(themes.first().unwrap().id, "graphite");
        assert_eq!(themes.last().unwrap().id, "tokyo-night");
        assert_eq!(themes.iter().find(|t| t.id == "catppuccin").unwrap().name, "Catppuccin");
        assert!(matches!(themes.iter().find(|t| t.id == "catppuccin").unwrap().kind, ThemeKind::Stated { .. }));
        assert!(matches!(themes.iter().find(|t| t.id == "sage").unwrap().kind, ThemeKind::Derived { .. }));
    }

    #[test]
    fn derived_palettes_are_readable_in_both_appearances() {
        for theme in bundled_themes() {
            for dark in [false, true] {
                let p = resolve_theme(&theme, dark);
                if dark {
                    for (name, c) in [("content", p.content), ("sidebar", p.sidebar), ("preview", p.preview), ("chrome", p.chrome)] {
                        assert!(c.luminance() <= 0.15, "{} dark {name} too light: {:.3}", theme.id, c.luminance());
                    }
                    assert!(p.text.contrast(p.content) >= 4.5, "{} dark text contrast", theme.id);
                    assert!(p.accent.contrast(p.content) >= 4.5, "{} dark accent contrast {:?}", theme.id, p.accent);
                } else {
                    for (name, c) in [("content", p.content), ("sidebar", p.sidebar), ("preview", p.preview), ("chrome", p.chrome)] {
                        assert!(c.luminance() >= 0.35, "{} light {name} too dark: {:.3}", theme.id, c.luminance());
                    }
                    assert!(p.text.contrast(p.content) >= 4.5, "{} light text contrast", theme.id);
                    assert!(p.accent.contrast(p.content) >= 3.0, "{} light accent contrast {:?}", theme.id, p.accent);
                }
                assert!(p.selected_text.contrast(p.selection) >= 4.5, "{} selection contrast", theme.id);
                assert!(p.accent_text.contrast(p.accent) >= 4.5, "{} accent foreground contrast: {:?} on {:?}", theme.id, p.accent_text, p.accent);
            }
        }
        let system_light = system_palette(false);
        assert!(system_light.accent_text.contrast(system_light.accent) >= 4.5, "system light accent foreground");
        let system_dark = system_palette(true);
        assert!(system_dark.accent_text.contrast(system_dark.accent) >= 4.5, "system dark accent foreground");
    }

    #[test]
    fn stated_scheme_uses_its_own_colors() {
        let def = bundled_themes().into_iter().find(|t| t.id == "catppuccin").unwrap();
        let light = resolve_theme(&def, false);
        assert_eq!(light.content, Rgb::hex("#eff1f5").unwrap());
        assert_eq!(light.accent, Rgb::hex("#702fc5").unwrap());
        let dark = resolve_theme(&def, true);
        assert_eq!(dark.content, Rgb::hex("#1e1e2e").unwrap());
        assert_eq!(dark.sidebar, Rgb::hex("#181825").unwrap());
        assert_eq!(dark.selection, Rgb::hex("#5b4e74").unwrap());
        assert_eq!(dark.accent, Rgb::hex("#cba6f7").unwrap());
    }

    #[test]
    fn theme_json_validation_rejects_bad_files() {
        let valid = r#"{"version":1,"id":"meadow","name":"Meadow","comment":"soft green","order":150,
            "seed":[0.45,0.60,0.25],"tintStrength":0.5,"lightnessShift":{"light":0,"dark":-0.02}}"#;
        let parsed = ThemeDefinition::from_json(valid).unwrap();
        assert_eq!(parsed.id, "meadow");
        assert!(matches!(parsed.kind, ThemeKind::Derived { tint_strength, .. } if (tint_strength - 0.5).abs() < 1e-9));

        let mut bad = serde_json::from_str::<Value>(valid).unwrap();
        bad["id"] = Value::String("system".into());
        assert!(ThemeDefinition::from_json(&bad.to_string()).is_err());
        let mut bad = serde_json::from_str::<Value>(valid).unwrap();
        bad["id"] = Value::String("Bad_ID".into());
        assert!(ThemeDefinition::from_json(&bad.to_string()).is_err());
        let mut bad = serde_json::from_str::<Value>(valid).unwrap();
        bad["order"] = Value::from(0);
        assert!(ThemeDefinition::from_json(&bad.to_string()).is_err());
        let mut bad = serde_json::from_str::<Value>(valid).unwrap();
        bad["tintStrength"] = Value::from(2.0);
        assert!(ThemeDefinition::from_json(&bad.to_string()).is_err());
        let mut bad = serde_json::from_str::<Value>(valid).unwrap();
        bad["extra"] = Value::Bool(true);
        assert!(ThemeDefinition::from_json(&bad.to_string()).is_err());
        let mut bad = serde_json::from_str::<Value>(valid).unwrap();
        bad["seed"] = Value::Array(vec![Value::from(0.1), Value::from(1.5), Value::from(0.2)]);
        assert!(ThemeDefinition::from_json(&bad.to_string()).is_err());
        assert!(ThemeDefinition::from_json("not json").is_err());
    }

    #[test]
    fn user_themes_load_and_deduplicate() {
        let dir = tempfile::tempdir().unwrap();
        let user = dir.path().join("themes");
        fs::create_dir_all(&user).unwrap();
        let meadow = r#"{"version":1,"id":"meadow","name":"Meadow","comment":"soft yellow-green","order":500,
            "seed":[0.45,0.60,0.25],"tintStrength":0.5,"lightnessShift":{"light":0,"dark":-0.02}}"#;
        fs::write(user.join("meadow.json"), meadow).unwrap();
        // Duplicate of a bundled id, a bad file, and too-large files are skipped.
        fs::write(user.join("dup.json"), meadow.replace("\"meadow\"", "\"blue\"")).unwrap();
        fs::write(user.join("bad.json"), "{oops").unwrap();
        fs::write(user.join("huge.json"), " ".repeat(17 * 1024)).unwrap();
        fs::write(user.join("notes.txt"), "ignore me").unwrap();

        let themes = load_user_themes(&user);
        assert_eq!(themes.len(), 1);
        assert_eq!(themes[0].name, "Meadow");
        let all = catalog(&user);
        assert_eq!(all.len(), 18);
        let resolved = resolve("meadow", &all, false);
        assert!(resolved.content.luminance() > 0.6);
        // Unknown IDs fall back to System.
        assert_eq!(resolve("missing-theme", &all, true), system_palette(true));
    }

    #[test]
    fn hex_and_contrast_helpers() {
        assert_eq!(Rgb::hex("#ff8000"), Some(Rgb::new(255, 128, 0)));
        assert_eq!(Rgb::hex("ff8000"), None);
        assert_eq!(Rgb::hex("#zzz000"), None);
        assert!((Rgb::new(255, 255, 255).contrast(Rgb::new(0, 0, 0)) - 21.0).abs() < 0.01);
        assert_eq!(Rgb::new(255, 255, 255).to_hex(), "#ffffff");
        assert_eq!(Rgb::new(100, 100, 100).blend(Rgb::new(0, 0, 0), 0.5), Rgb::new(50, 50, 50));
    }
}
