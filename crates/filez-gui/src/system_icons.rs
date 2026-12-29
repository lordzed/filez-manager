//! Linux icon theme lookup and rasterization for file entries.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use eframe::egui::{ColorImage, Context, TextureHandle, TextureId, TextureOptions};
use filez_core::model::{FileEntry, FileKind};

struct IconDir {
    path: PathBuf,
    size: u32,
    priority: usize,
}

pub struct SystemIcons {
    dirs: Vec<IconDir>,
    roots: Vec<PathBuf>,
    mime: HashMap<String, (u32, String)>,
    textures: HashMap<Vec<String>, Option<TextureHandle>>,
}

fn command_value(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8(output.stdout).ok()?;
    let value = value.trim().trim_matches('\'').trim_matches('"').trim();
    (!value.is_empty()).then(|| value.to_string())
}

fn current_theme() -> String {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .to_lowercase();
    let kde = || {
        command_value(
            "kreadconfig6",
            &["--file", "kdeglobals", "--group", "Icons", "--key", "Theme"],
        )
        .or_else(|| {
            command_value(
                "kreadconfig5",
                &["--file", "kdeglobals", "--group", "Icons", "--key", "Theme"],
            )
        })
    };
    let gtk = || {
        command_value(
            "gsettings",
            &["get", "org.gnome.desktop.interface", "icon-theme"],
        )
        .or_else(|| {
            let config = std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .or_else(|| {
                    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config"))
                })?;
            for version in ["gtk-4.0", "gtk-3.0"] {
                if let Ok(text) = std::fs::read_to_string(config.join(version).join("settings.ini"))
                {
                    if let Some(value) = text
                        .lines()
                        .filter_map(|line| line.split_once('='))
                        .find(|(key, _)| key.trim() == "gtk-icon-theme-name")
                        .map(|(_, value)| value.trim().to_string())
                    {
                        return Some(value);
                    }
                }
            }
            None
        })
    };
    let theme = if desktop.contains("kde") || desktop.contains("plasma") {
        kde().or_else(gtk)
    } else if desktop.contains("xfce") {
        command_value(
            "xfconf-query",
            &["-c", "xsettings", "-p", "/Net/IconThemeName"],
        )
        .or_else(gtk)
    } else {
        gtk().or_else(kde)
    };
    theme.unwrap_or_else(|| "hicolor".into())
}

fn icon_roots() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut roots = Vec::new();
    if let Some(data) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        roots.push(PathBuf::from(data).join("icons"));
    } else if let Some(home) = &home {
        roots.push(home.join(".local/share/icons"));
    }
    if let Some(home) = home {
        roots.push(home.join(".icons"));
    }
    let data_dirs =
        std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    roots.extend(std::env::split_paths(&data_dirs).map(|p| p.join("icons")));
    roots
}

// Read the simple key/value sections used by index.theme.
fn parse_theme(text: &str) -> HashMap<String, HashMap<String, String>> {
    let mut sections: HashMap<String, HashMap<String, String>> = HashMap::new();
    let mut section = String::new();
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].to_string();
        } else if let Some((key, value)) = line.split_once('=') {
            if !section.is_empty() {
                sections
                    .entry(section.clone())
                    .or_default()
                    .insert(key.trim().into(), value.trim().into());
            }
        }
    }
    sections
}

fn comma_list(value: Option<&String>) -> impl Iterator<Item = &str> {
    value
        .into_iter()
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .filter(|v| !v.is_empty())
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && !name.contains('/') && name != "." && name != ".."
}

fn theme_dirs(theme: &str, roots: &[PathBuf], seen: &mut HashSet<String>, dirs: &mut Vec<IconDir>) {
    if !valid_name(theme) || !seen.insert(theme.into()) {
        return;
    }
    let Some(text) = roots
        .iter()
        .find_map(|r| std::fs::read_to_string(r.join(theme).join("index.theme")).ok())
    else {
        return;
    };
    let sections = parse_theme(&text);
    let Some(header) = sections.get("Icon Theme") else {
        return;
    };
    let priority = seen.len();
    for dir in
        comma_list(header.get("Directories")).chain(comma_list(header.get("ScaledDirectories")))
    {
        let path = Path::new(dir);
        if path.is_absolute()
            || path
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            continue;
        }
        let size = sections
            .get(dir)
            .and_then(|s| s.get("Size"))
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(48);
        let scale = sections
            .get(dir)
            .and_then(|s| s.get("Scale"))
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(1);
        for root in roots {
            dirs.push(IconDir {
                path: root.join(theme).join(dir),
                size: size.saturating_mul(scale),
                priority,
            });
        }
    }
    for parent in comma_list(header.get("Inherits")) {
        theme_dirs(parent, roots, seen, dirs);
    }
}

fn mime_extensions() -> HashMap<String, (u32, String)> {
    let mut result = HashMap::new();
    if let Ok(text) = std::fs::read_to_string("/usr/share/mime/globs2") {
        for line in text.lines() {
            let mut fields = line.split(':');
            let (Some(weight), Some(mime), Some(glob)) =
                (fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            let (Ok(weight), Some(ext)) = (weight.parse::<u32>(), glob.strip_prefix("*.")) else {
                continue;
            };
            if ext.contains(['*', '?', '[', '/']) || !mime.contains('/') {
                continue;
            }
            let entry = result
                .entry(ext.to_lowercase())
                .or_insert((0, String::new()));
            if weight > entry.0 {
                *entry = (weight, mime.to_string());
            }
        }
    }
    result
}

fn candidates(entry: &FileEntry, mime: &HashMap<String, (u32, String)>) -> Vec<String> {
    if entry.is_dir {
        return vec!["folder".into(), "inode-directory".into()];
    }
    let mut names = Vec::new();
    let lower = entry.name.to_lowercase();
    // Try compound extensions before their shorter suffixes.
    for (i, _) in lower.match_indices('.') {
        if let Some((_, value)) = mime.get(&lower[i + 1..]) {
            names.push(value.replace('/', "-"));
            break;
        }
    }
    let generic = match entry.kind {
        FileKind::Image => "image-x-generic",
        FileKind::Video => "video-x-generic",
        FileKind::Audio => "audio-x-generic",
        FileKind::Pdf => "application-pdf",
        FileKind::Archive => "package-x-generic",
        FileKind::Code => "text-x-script",
        FileKind::Text => "text-x-generic",
        FileKind::Document | FileKind::Book => "x-office-document",
        FileKind::Executable => "application-x-executable",
        _ => "application-octet-stream",
    };
    names.push(generic.into());
    names.push("text-x-generic".into());
    names.push("unknown".into());
    names
}

fn rasterize(path: &Path) -> Option<(usize, usize, Vec<u8>, bool)> {
    let data = std::fs::read(path).ok()?;
    if path.extension()?.to_str()? == "svg" {
        let tree = resvg::usvg::Tree::from_data(&data, &resvg::usvg::Options::default()).ok()?;
        let size = tree.size();
        let scale = 128.0 / size.width().max(size.height());
        let w = (size.width() * scale).round().max(1.0) as u32;
        let h = (size.height() * scale).round().max(1.0) as u32;
        let mut pixmap = resvg::tiny_skia::Pixmap::new(w, h)?;
        resvg::render(
            &tree,
            resvg::tiny_skia::Transform::from_scale(scale, scale),
            &mut pixmap.as_mut(),
        );
        Some((w as usize, h as usize, pixmap.take(), true))
    } else {
        let image = image::load_from_memory(&data).ok()?.to_rgba8();
        let (w, h) = image.dimensions();
        Some((w as usize, h as usize, image.into_raw(), false))
    }
}

impl Default for SystemIcons {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemIcons {
    pub fn new() -> Self {
        let roots = icon_roots();
        let mut dirs = Vec::new();
        let mut seen = HashSet::new();
        theme_dirs(&current_theme(), &roots, &mut seen, &mut dirs);
        theme_dirs("hicolor", &roots, &mut seen, &mut dirs);
        Self {
            dirs,
            roots,
            mime: mime_extensions(),
            textures: HashMap::new(),
        }
    }

    fn find(&self, name: &str) -> Option<PathBuf> {
        let path = Path::new(name);
        if path.is_absolute() && path.is_file() {
            return Some(path.to_owned());
        }
        if !valid_name(name) {
            return None;
        }
        // Keep theme directory order for equal sizes, favor scalable icons at high DPI.
        let mut dirs: Vec<_> = self.dirs.iter().collect();
        dirs.sort_by_key(|d| (d.priority, d.size.abs_diff(96)));
        for dir in dirs {
            for ext in ["svg", "png"] {
                let path = dir.path.join(format!("{name}.{ext}"));
                if path.is_file() {
                    return Some(path);
                }
            }
        }
        for root in &self.roots {
            for ext in ["svg", "png"] {
                let path = root.join(format!("{name}.{ext}"));
                if path.is_file() {
                    return Some(path);
                }
            }
        }
        None
    }

    pub fn texture(&mut self, ctx: &Context, entry: &FileEntry) -> Option<TextureId> {
        let names = candidates(entry, &self.mime);
        self.named_texture(ctx, names)
    }

    pub fn named_texture(&mut self, ctx: &Context, names: Vec<String>) -> Option<TextureId> {
        self.load_texture(ctx, names, false)
    }

    pub fn app_texture(&mut self, ctx: &Context, icon: Option<&str>) -> Option<TextureId> {
        let mut names = Vec::new();
        if let Some(icon) = icon {
            names.push(icon.to_owned());
        }
        names.push("application-x-executable".into());
        names.push("system-run".into());
        self.named_texture(ctx, names)
    }

    pub fn symbolic_texture(&mut self, ctx: &Context, names: Vec<String>) -> Option<TextureId> {
        self.load_texture(ctx, names, true)
    }

    fn load_texture(
        &mut self,
        ctx: &Context,
        names: Vec<String>,
        symbolic: bool,
    ) -> Option<TextureId> {
        let mut key = names.clone();
        if symbolic {
            key.push("\0symbolic".into());
        }
        if !self.textures.contains_key(&key) {
            let texture = names
                .iter()
                .find_map(|name| self.find(name).and_then(|path| rasterize(&path)))
                .map(|(w, h, mut rgba, premultiplied)| {
                    if symbolic {
                        for pixel in rgba.as_chunks_mut::<4>().0 {
                            let alpha = pixel[3];
                            pixel.copy_from_slice(&[alpha, alpha, alpha, alpha]);
                        }
                    }
                    let image = if premultiplied || symbolic {
                        ColorImage::from_rgba_premultiplied([w, h], &rgba)
                    } else {
                        ColorImage::from_rgba_unmultiplied([w, h], &rgba)
                    };
                    ctx.load_texture("system icon", image, TextureOptions::LINEAR)
                });
            self.textures.insert(key.clone(), texture);
        }
        self.textures
            .get(&key)
            .and_then(Option::as_ref)
            .map(TextureHandle::id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_theme_sections_and_rejects_paths() {
        let sections = parse_theme("[Icon Theme]\nDirectories=32x32/mimetypes,scalable/places\nInherits=hicolor\n[32x32/mimetypes]\nSize=32\n");
        assert_eq!(sections["32x32/mimetypes"]["Size"], "32");
        assert_eq!(
            comma_list(sections["Icon Theme"].get("Inherits")).collect::<Vec<_>>(),
            vec!["hicolor"]
        );
        assert!(!valid_name("../other"));
    }

    #[test]
    fn preferred_theme_wins_over_inherited_theme() {
        let root = tempfile::tempdir().unwrap();
        for (theme, size, parent) in [("custom", 32, "base"), ("base", 96, "")] {
            let dir = root.path().join(theme);
            std::fs::create_dir_all(dir.join("places")).unwrap();
            std::fs::write(
                dir.join("index.theme"),
                format!(
                    "[Icon Theme]\nDirectories=places\nInherits={parent}\n[places]\nSize={size}\n"
                ),
            )
            .unwrap();
            std::fs::write(dir.join("places/folder.svg"), "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"32\" height=\"32\"><rect width=\"32\" height=\"32\" fill=\"red\"/></svg>").unwrap();
        }
        let roots = vec![root.path().to_path_buf()];
        let mut dirs = Vec::new();
        theme_dirs("custom", &roots, &mut HashSet::new(), &mut dirs);
        let icons = SystemIcons {
            dirs,
            roots,
            mime: HashMap::new(),
            textures: HashMap::new(),
        };
        let path = icons.find("folder").unwrap();
        assert!(path.starts_with(root.path().join("custom")));
        let (w, h, rgba, premultiplied) = rasterize(&path).unwrap();
        assert_eq!((w, h), (128, 128));
        assert_eq!(rgba.len(), w * h * 4);
        assert!(premultiplied);
    }
}
