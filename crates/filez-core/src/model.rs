//! File model, kind classification, directory enumeration and ordering.

use crate::search::SearchDoc;
use crate::util::{is_hidden_name, natural_cmp, normalized_ext, unix_secs, human_size};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    Folder,
    Image,
    Video,
    Audio,
    Pdf,
    Document,
    Book,
    Code,
    Archive,
    Data,
    Text,
    Font,
    Executable,
    Symlink,
    Other,
}

impl FileKind {
    pub fn from_name(name: &str, is_dir: bool, executable: bool) -> Self {
        if is_dir {
            return FileKind::Folder;
        }
        let ext = normalized_ext(name);
        let kind = match ext.as_str() {
            "jpg" | "jpeg" | "png" | "gif" | "bmp" | "webp" | "tif" | "tiff" | "svg" | "heic"
            | "heif" | "avif" | "ico" | "psd" | "xcf" | "raw" | "cr2" | "cr3" | "nef" | "arw"
            | "dng" | "kra" | "ora" | "jxl" => FileKind::Image,
            "mp4" | "mkv" | "mov" | "avi" | "webm" | "m4v" | "mpg" | "mpeg" | "flv" | "wmv"
            | "ogv" | "3gp" | "m2ts" => FileKind::Video,
            "mp3" | "wav" | "flac" | "ogg" | "oga" | "m4a" | "aac" | "opus" | "wma" | "aiff"
            | "aif" | "mid" | "midi" | "m3u" | "m3u8" => FileKind::Audio,
            "pdf" => FileKind::Pdf,
            "epub" | "mobi" | "azw" | "azw3" | "fb2" | "cbz" | "cbr" | "cb7" | "cbt" => {
                FileKind::Book
            }
            "doc" | "docx" | "odt" | "rtf" | "pages" | "xls" | "xlsx" | "ods" | "numbers"
            | "ppt" | "pptx" | "odp" | "key" | "one" => FileKind::Document,
            "md" | "markdown" | "mdx" | "rst" | "adoc" | "org" | "tex" | "srt" | "vtt" | "log"
            | "nfo" | "readme" => FileKind::Text,
            "txt" | "text" => FileKind::Text,
            "rs" | "py" | "pyw" | "pyi" | "js" | "mjs" | "cjs" | "jsx" | "ts" | "tsx" | "go"
            | "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "java" | "kt" | "kts" | "scala"
            | "swift" | "m" | "mm" | "rb" | "php" | "pl" | "pm" | "lua" | "sh" | "bash" | "zsh"
            | "fish" | "bat" | "cmd" | "ps1" | "psm1" | "html" | "htm" | "xhtml" | "css"
            | "scss" | "sass" | "less" | "vue" | "svelte" | "astro" | "sql" | "graphql" | "gql"
            | "proto" | "dart" | "ex" | "exs" | "erl" | "hrl" | "hs" | "lhs" | "ml" | "mli"
            | "fs" | "fsx" | "clj" | "cljs" | "groovy" | "gradle" | "zig" | "nim" | "r" | "jl"
            | "v" | "sv" | "vhdl" | "asm" | "s" | "cmake" | "mk" | "makefile" | "dockerfile"
            | "nix" | "tf" | "hcl" | "toml" => FileKind::Code,
            "json" | "jsonc" | "json5" | "jsonl" | "ndjson" | "yaml" | "yml" | "xml" | "csv"
            | "tsv" | "psv" | "ini" | "cfg" | "conf" | "properties" | "env" | "sqlite"
            | "sqlite3" | "db" | "parquet" | "npy" | "npz" | "har" | "plist" | "lock" => {
                FileKind::Data
            }
            "zip" | "tar" | "gz" | "tgz" | "bz2" | "tbz2" | "xz" | "txz" | "zst" | "lz4"
            | "7z" | "rar" | "iso" | "img" | "dmg" | "cab" | "jar" | "war" | "apk" | "ipa"
            | "whl" | "deb" | "rpm" | "pkg" | "xpi" | "vsix" | "aab" | "appimage" | "flatpak"
            | "snap" | "squashfs" => FileKind::Archive,
            "ttf" | "otf" | "ttc" | "woff" | "woff2" | "eot" | "pfb" => FileKind::Font,
            "exe" | "dll" | "so" | "dylib" | "bin" | "o" | "a" | "lib" | "class" | "wasm"
            | "pyc" | "pyo" | "obj" | "msi" => FileKind::Executable,
            _ if executable => FileKind::Executable,
            _ => FileKind::Other,
        };
        kind
    }

    pub fn label(self) -> &'static str {
        match self {
            FileKind::Folder => "Folder",
            FileKind::Image => "Image",
            FileKind::Video => "Video",
            FileKind::Audio => "Audio",
            FileKind::Pdf => "PDF Document",
            FileKind::Document => "Document",
            FileKind::Book => "Book or Comic",
            FileKind::Code => "Source Code",
            FileKind::Archive => "Archive",
            FileKind::Data => "Data",
            FileKind::Text => "Text",
            FileKind::Font => "Font",
            FileKind::Executable => "Executable",
            FileKind::Symlink => "Alias",
            FileKind::Other => "Document",
        }
    }

    /// Stable rank used when sorting by kind.
    pub fn sort_rank(self) -> u8 {
        match self {
            FileKind::Folder => 0,
            FileKind::Image => 1,
            FileKind::Video => 2,
            FileKind::Audio => 3,
            FileKind::Pdf => 4,
            FileKind::Document => 5,
            FileKind::Book => 6,
            FileKind::Text => 7,
            FileKind::Code => 8,
            FileKind::Data => 9,
            FileKind::Archive => 10,
            FileKind::Font => 11,
            FileKind::Executable => 12,
            FileKind::Symlink => 13,
            FileKind::Other => 14,
        }
    }

    /// Whether this kind usually has a readable text preview.
    pub fn is_text_like(self) -> bool {
        matches!(
            self,
            FileKind::Code | FileKind::Data | FileKind::Text | FileKind::Other | FileKind::Pdf
        )
    }

    /// Vivid per-kind identity color shared by tiles, treemaps and previews.
    pub fn color(self) -> [u8; 3] {
        match self {
            FileKind::Folder => [86, 156, 255],
            FileKind::Image => [20, 160, 220],
            FileKind::Video => [154, 92, 230],
            FileKind::Audio => [232, 72, 128],
            FileKind::Pdf => [226, 74, 66],
            FileKind::Document => [52, 130, 230],
            FileKind::Book => [238, 142, 48],
            FileKind::Code => [112, 92, 232],
            FileKind::Archive => [224, 158, 38],
            FileKind::Data => [20, 164, 142],
            FileKind::Text => [104, 128, 156],
            FileKind::Font => [146, 104, 82],
            FileKind::Executable => [72, 170, 96],
            FileKind::Symlink => [40, 178, 198],
            FileKind::Other => [136, 142, 154],
        }
    }

    /// Short badge printed on file-tile icons.
    pub fn badge(self, ext: &str) -> String {
        match self {
            FileKind::Folder => String::new(),
            FileKind::Image => "IMG".into(),
            FileKind::Video => "VID".into(),
            FileKind::Audio => "AUD".into(),
            FileKind::Pdf => "PDF".into(),
            FileKind::Book => "BOOK".into(),
            FileKind::Code => {
                if ext.is_empty() {
                    "CODE".into()
                } else {
                    ext.to_uppercase()
                }
            }
            FileKind::Archive => "ZIP".into(),
            FileKind::Data => {
                if ext.is_empty() {
                    "DATA".into()
                } else {
                    ext.to_uppercase()
                }
            }
            FileKind::Text => "TXT".into(),
            FileKind::Document => {
                if ext.is_empty() {
                    "DOC".into()
                } else {
                    ext.to_uppercase()
                }
            }
            FileKind::Font => "FONT".into(),
            FileKind::Executable => "EXEC".into(),
            FileKind::Symlink => "LINK".into(),
            FileKind::Other => {
                if ext.is_empty() {
                    "FILE".into()
                } else {
                    ext.to_uppercase()
                }
            }
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileEntry {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub broken_symlink: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub created: Option<SystemTime>,
    pub kind: FileKind,
    pub extension: String,
    pub hidden: bool,
    pub readonly: bool,
    pub executable: bool,
}

impl FileEntry {
    /// Stat a path into an entry. Follows symlinks for type and size, while
    /// retaining that the entry itself is a link.
    pub fn from_path(path: &Path) -> io::Result<Self> {
        let link_meta = fs::symlink_metadata(path)?;
        let is_symlink = link_meta.file_type().is_symlink();
        let (meta, broken) = if is_symlink {
            match fs::metadata(path) {
                Ok(target) => (target, false),
                Err(_) => (link_meta, true),
            }
        } else {
            (link_meta, false)
        };
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        let is_dir = meta.is_dir();
        let readonly = meta.permissions().readonly();
        let executable = is_executable(&meta);
        let mut kind = FileKind::from_name(&name, is_dir, executable);
        if is_symlink {
            kind = FileKind::Symlink;
        }
        let extension = normalized_ext(&name);
        Ok(Self {
            path: path.to_path_buf(),
            hidden: is_hidden_name(&name),
            name,
            is_dir,
            is_symlink,
            broken_symlink: broken,
            size: if is_dir { 0 } else { meta.len() },
            modified: meta.modified().ok(),
            created: meta.created().ok(),
            kind,
            extension,
            readonly,
            executable,
        })
    }

    /// Build a lightweight entry from an index document without touching disk.
    pub fn from_doc(doc: &SearchDoc) -> Self {
        let name = doc.name.clone();
        Self {
            path: doc.path.clone(),
            hidden: is_hidden_name(&name),
            name,
            is_dir: doc.is_dir,
            is_symlink: false,
            broken_symlink: false,
            size: doc.size,
            modified: doc.modified.map(crate::util::from_unix_secs),
            created: None,
            kind: doc.kind,
            extension: doc.ext.clone(),
            readonly: false,
            executable: doc.kind == FileKind::Executable,
        }
    }

    pub fn to_doc(&self) -> SearchDoc {
        SearchDoc {
            path: self.path.clone(),
            name: self.name.clone(),
            size: self.size,
            modified: self.modified.map(unix_secs),
            kind: if self.is_symlink { FileKind::Symlink } else { self.kind },
            ext: self.extension.clone(),
            is_dir: self.is_dir,
        }
    }

    /// Size text for a directory whose footprint hasn't been measured yet.
    pub fn size_text(&self, dir_sizes: &HashMap<PathBuf, u64>) -> Option<String> {
        if self.is_dir {
            dir_sizes.get(&self.path).map(|s| human_size(*s))
        } else {
            Some(human_size(self.size))
        }
    }

    /// Type description shown in the Kind column and inspector.
    pub fn kind_label(&self) -> String {
        if self.is_dir {
            if self.is_symlink {
                "Folder alias".into()
            } else {
                "Folder".into()
            }
        } else if self.kind == FileKind::Symlink {
            if self.broken_symlink {
                "Broken alias".into()
            } else {
                "Alias".into()
            }
        } else if self.kind == FileKind::Other && !self.extension.is_empty() {
            format!("{} file", self.extension.to_uppercase())
        } else {
            self.kind.label().to_string()
        }
    }

    pub fn kind_icon_color(&self) -> [u8; 3] {
        if self.is_symlink {
            FileKind::Symlink.color()
        } else {
            self.kind.color()
        }
    }
}

#[cfg(unix)]
fn is_executable(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.is_file() && (meta.permissions().mode() & 0o111) != 0
}

#[cfg(not(unix))]
fn is_executable(_meta: &fs::Metadata) -> bool {
    false
}

/// List a directory, skipping `.` and `..`. Entries that vanish or can't be
/// stat'ed are skipped; failure to read the directory itself is returned.
pub fn list_dir(dir: &Path) -> io::Result<Vec<FileEntry>> {
    let mut entries = Vec::new();
    for item in fs::read_dir(dir)? {
        let Ok(item) = item else { continue };
        let path = item.path();
        if let Ok(entry) = FileEntry::from_path(&path) {
            entries.push(entry);
        }
    }
    Ok(entries)
}

/// List entries with hidden files included or excluded.
pub fn list_dir_visible(dir: &Path, show_hidden: bool) -> io::Result<Vec<FileEntry>> {
    let mut entries = list_dir(dir)?;
    if !show_hidden {
        entries.retain(|e| !e.hidden);
    }
    Ok(entries)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortKey {
    Name,
    Size,
    Kind,
    Modified,
    Extension,
    Relevance,
}

impl SortKey {
    pub const ALL: [SortKey; 5] = [
        SortKey::Name,
        SortKey::Size,
        SortKey::Kind,
        SortKey::Modified,
        SortKey::Extension,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SortKey::Name => "Name",
            SortKey::Size => "Size",
            SortKey::Kind => "Kind",
            SortKey::Modified => "Date Modified",
            SortKey::Extension => "Extension",
            SortKey::Relevance => "Relevance",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SortSpec {
    pub key: SortKey,
    pub descending: bool,
    pub folders_first: bool,
}

impl Default for SortSpec {
    fn default() -> Self {
        Self { key: SortKey::Name, descending: false, folders_first: true }
    }
}

impl SortSpec {
    pub fn new(key: SortKey) -> Self {
        Self { key, ..Default::default() }
    }

    pub fn with_desc(mut self, descending: bool) -> Self {
        self.descending = descending;
        self
    }
}

/// Sort entries in place according to `spec`. Directory sizes come from
/// `dir_sizes` when available; an unmeasured folder sorts as zero.
pub fn sort_entries(
    entries: &mut [FileEntry],
    spec: &SortSpec,
    dir_sizes: &HashMap<PathBuf, u64>,
) {
    if spec.key == SortKey::Relevance {
        return;
    }
    entries.sort_by(|a, b| {
        if spec.folders_first && a.is_dir != b.is_dir {
            return if a.is_dir { Ordering::Less } else { Ordering::Greater };
        }
        let ord = match spec.key {
            SortKey::Name => natural_cmp(&a.name, &b.name),
            SortKey::Size => {
                let sa = if a.is_dir { dir_sizes.get(&a.path).copied().unwrap_or(0) } else { a.size };
                let sb = if b.is_dir { dir_sizes.get(&b.path).copied().unwrap_or(0) } else { b.size };
                sa.cmp(&sb)
            }
            SortKey::Kind => a
                .kind
                .sort_rank()
                .cmp(&b.kind.sort_rank())
                .then_with(|| a.extension.cmp(&b.extension)),
            SortKey::Modified => {
                let ta = a.modified.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
                let tb = b.modified.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
                ta.cmp(&tb)
            }
            SortKey::Extension => a.extension.cmp(&b.extension),
            SortKey::Relevance => Ordering::Equal,
        };
        let ord = if spec.descending { ord.reverse() } else { ord };
        ord.then_with(|| natural_cmp(&a.name, &b.name)).then_with(|| a.path.cmp(&b.path))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, is_dir: bool, size: u64) -> FileEntry {
        FileEntry {
            path: PathBuf::from("/tmp").join(name),
            name: name.to_string(),
            is_dir,
            is_symlink: false,
            broken_symlink: false,
            size,
            modified: Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(if is_dir { 50 } else { 100 })),
            created: None,
            kind: FileKind::from_name(name, is_dir, false),
            extension: normalized_ext(name),
            hidden: name.starts_with('.'),
            readonly: false,
            executable: false,
        }
    }

    #[test]
    fn kinds_cover_common_extensions() {
        assert_eq!(FileKind::from_name("photo.JPG", false, false), FileKind::Image);
        assert_eq!(FileKind::from_name("main.rs", false, false), FileKind::Code);
        assert_eq!(FileKind::from_name("archive.tar.gz", false, false), FileKind::Archive);
        assert_eq!(FileKind::from_name("data.json", false, false), FileKind::Data);
        assert_eq!(FileKind::from_name("Cargo.lock", false, false), FileKind::Data);
        assert_eq!(FileKind::from_name("README", false, false), FileKind::Other);
        assert_eq!(FileKind::from_name("Makefile", false, false), FileKind::Other);
        assert_eq!(FileKind::from_name("script", false, true), FileKind::Executable);
        assert_eq!(FileKind::from_name("Movies", true, false), FileKind::Folder);
        assert_eq!(FileKind::from_name("book.epub", false, false), FileKind::Book);
        assert_eq!(FileKind::from_name("song.flac", false, false), FileKind::Audio);
    }

    #[test]
    fn list_dir_reads_files_and_dirs() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("note.txt"), "hello").unwrap();
        std::fs::write(dir.path().join(".hidden"), "secret").unwrap();
        let all = list_dir(dir.path()).unwrap();
        assert_eq!(all.len(), 3);
        let visible = list_dir_visible(dir.path(), false).unwrap();
        assert_eq!(visible.len(), 2);
        let note = visible.iter().find(|e| e.name == "note.txt").unwrap();
        assert_eq!(note.size, 5);
        assert_eq!(note.kind, FileKind::Text);
        assert!(!note.is_dir);
    }

    #[test]
    fn sorting_respects_folders_and_direction() {
        let mut entries = vec![
            entry("b.txt", false, 20),
            entry("folder2", true, 0),
            entry("a.txt", false, 10),
            entry("folder10", true, 0),
            entry("image.png", false, 300),
        ];
        let mut sizes = HashMap::new();
        sizes.insert(PathBuf::from("/tmp/folder2"), 5);
        sizes.insert(PathBuf::from("/tmp/folder10"), 50);
        let spec = SortSpec::new(SortKey::Name);
        sort_entries(&mut entries, &spec, &sizes);
        let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["folder2", "folder10", "a.txt", "b.txt", "image.png"]);

        let spec = SortSpec { key: SortKey::Size, descending: true, folders_first: true };
        sort_entries(&mut entries, &spec, &sizes);
        let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["folder10", "folder2", "image.png", "b.txt", "a.txt"]);

        let spec = SortSpec { key: SortKey::Kind, descending: false, folders_first: false };
        sort_entries(&mut entries, &spec, &sizes);
        assert_eq!(entries.last().unwrap().kind, FileKind::Text);
    }

    #[test]
    fn sorting_is_natural() {
        let mut entries = vec![entry("file10", false, 0), entry("file2", false, 0)];
        sort_entries(&mut entries, &SortSpec::default(), &HashMap::new());
        assert_eq!(entries[0].name, "file2");
    }
}
