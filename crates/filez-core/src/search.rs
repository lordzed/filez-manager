//! File search: structured query language with a plain-English front end,
//! matching/scoring against index documents, and a background filesystem index
//! with a compressed on-disk snapshot.
//!
//! Query syntax (tokens are whitespace separated; quotes and backslashes work):
//!   invoice report            name contains every term
//!   -draft                    name must not contain "draft"
//!   ext:pdf,png               extension filter
//!   kind:image,pdf            kind filter (folder, document, pdf, text, image,
//!                             video, audio, archive, code, spreadsheet,
//!                             presentation, book, font, executable, data, other)
//!   size:>10mb  size:1mb..1gb  size:<=500kb
//!   modified:today  modified:lastweek  modified:2026-01-01..2026-02-01
//!   modified:>2026-01-01      0 = after that instant
//!   regex:^IMG_\d+            name regular expression
//!   content:invoice           file text contains the term (read on demand)
//!   in:~/Projects             restrict to a folder
//!   is:folder / is:file
//!
//! Plain English is translated before parsing, e.g. "pdfs from last week bigger
//! than 10mb about invoices" becomes kind:pdf, modified:lastweek, size:>10mb and
//! content:invoices.

use crate::model::{FileEntry, FileKind};
use crate::util::{expand_tilde, human_size, local_now_secs, local_today_start_secs, now_unix, parse_size, path_within};
use chrono::{Datelike, Duration as ChronoDuration, Local, NaiveDate, TimeZone};
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};
use walkdir::WalkDir;

// ---------------------------------------------------------------------------
// Path snapshot encoding
// ---------------------------------------------------------------------------

/// Serde codec that preserves platform-native paths in the cache snapshot.
///
/// Serde's default `PathBuf` implementation refuses paths that are not valid
/// Unicode. Linux filenames are arbitrary bytes and Windows names can contain
/// unpaired surrogates, so one such file anywhere under the scanned roots used
/// to make the whole index snapshot fail to save. Plain Unicode paths still
/// serialise as JSON strings; only non-Unicode paths use an OS-native array.
mod path_codec {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::path::{Path, PathBuf};

    #[derive(Serialize, Deserialize)]
    #[serde(untagged)]
    pub(super) enum Repr {
        Text(String),
        #[cfg(unix)]
        Unix { unix_bytes: Vec<u8> },
        #[cfg(windows)]
        Windows { windows_utf16: Vec<u16> },
        #[cfg(not(any(unix, windows)))]
        Lossy { lossy: String },
    }

    pub(super) fn encode(path: &Path) -> Repr {
        if let Some(text) = path.to_str() {
            return Repr::Text(text.to_string());
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            Repr::Unix { unix_bytes: path.as_os_str().as_bytes().to_vec() }
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            Repr::Windows { windows_utf16: path.as_os_str().encode_wide().collect() }
        }
        #[cfg(not(any(unix, windows)))]
        {
            Repr::Lossy { lossy: path.to_string_lossy().into_owned() }
        }
    }

    pub(super) fn decode(repr: Repr) -> PathBuf {
        match repr {
            Repr::Text(text) => PathBuf::from(text),
            #[cfg(unix)]
            Repr::Unix { unix_bytes } => {
                use std::os::unix::ffi::OsStringExt;
                PathBuf::from(std::ffi::OsString::from_vec(unix_bytes))
            }
            #[cfg(windows)]
            Repr::Windows { windows_utf16 } => {
                use std::os::windows::ffi::OsStringExt;
                PathBuf::from(std::ffi::OsString::from_wide(&windows_utf16))
            }
            #[cfg(not(any(unix, windows)))]
            Repr::Lossy { lossy } => PathBuf::from(lossy),
        }
    }

    pub fn serialize<S: Serializer>(path: &PathBuf, serializer: S) -> Result<S::Ok, S::Error> {
        encode(path).serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<PathBuf, D::Error> {
        Repr::deserialize(deserializer).map(decode)
    }
}

mod path_vec_codec {
    use super::path_codec::{decode, encode, Repr};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::path::PathBuf;

    pub fn serialize<S: Serializer>(paths: &[PathBuf], serializer: S) -> Result<S::Ok, S::Error> {
        paths.iter().map(|p| encode(p)).collect::<Vec<_>>().serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<PathBuf>, D::Error> {
        Vec::<Repr>::deserialize(deserializer).map(|items| items.into_iter().map(decode).collect())
    }
}

// ---------------------------------------------------------------------------
// Documents
// ---------------------------------------------------------------------------

/// Lightweight metadata for one indexed filesystem item.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SearchDoc {
    #[serde(with = "path_codec")]
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    pub modified: Option<u64>,
    pub kind: FileKind,
    pub ext: String,
    pub is_dir: bool,
}

impl SearchDoc {
    pub fn from_entry(entry: &FileEntry) -> Self {
        SearchDoc {
            path: entry.path.clone(),
            name: entry.name.clone(),
            size: entry.size,
            modified: entry.modified.map(crate::util::unix_secs),
            kind: entry.kind,
            ext: entry.extension.clone(),
            is_dir: entry.is_dir,
        }
    }

    /// Best-effort document for a single path without reading file contents.
    pub fn from_path(path: &Path) -> Option<Self> {
        FileEntry::from_path(path).ok().map(|e| e.to_doc())
    }

    pub fn parent(&self) -> Option<&Path> {
        self.path.parent()
    }

    pub fn size_text(&self) -> String {
        if self.is_dir {
            "—".into()
        } else {
            human_size(self.size)
        }
    }
}

// ---------------------------------------------------------------------------
// Term splitting (quote and backslash aware)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Term {
    pub raw: String,
    pub value: String,
    pub quoted: bool,
    /// False while a quote or escape is still open.
    pub complete: bool,
}

fn split_terms(text: &str) -> Vec<Term> {
    let mut out = Vec::new();
    let mut raw = String::new();
    let mut value = String::new();
    let mut quoted = false;
    let mut escaped = false;
    let mut saw_quote = false;
    let mut flush = |raw: &mut String, value: &mut String, quoted: &mut bool, saw_quote: &mut bool| {
        if !raw.is_empty() {
            out.push(Term {
                raw: std::mem::take(raw),
                value: std::mem::take(value),
                quoted: *saw_quote,
                complete: !*quoted,
            });
        }
        *quoted = false;
        *saw_quote = false;
    };
    for ch in text.chars() {
        if ch.is_whitespace() && !quoted && !escaped {
            flush(&mut raw, &mut value, &mut quoted, &mut saw_quote);
            continue;
        }
        raw.push(ch);
        if escaped {
            if ch != '\\' && ch != '"' {
                value.push('\\');
            }
            value.push(ch);
            escaped = false;
        } else if quoted && ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            quoted = !quoted;
            saw_quote = true;
        } else {
            value.push(ch);
        }
    }
    if escaped {
        value.push('\\');
    }
    flush(&mut raw, &mut value, &mut quoted, &mut saw_quote);
    out
}

/// Quote a value for the search language.
pub fn quote_term(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

// ---------------------------------------------------------------------------
// Kind filters
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KindFilter {
    Folder,
    Image,
    Video,
    Audio,
    Pdf,
    Document,
    Text,
    Code,
    Spreadsheet,
    Presentation,
    Archive,
    Book,
    Font,
    Executable,
    Data,
    Other,
}

impl KindFilter {
    pub const ALL: [KindFilter; 16] = [
        KindFilter::Folder,
        KindFilter::Image,
        KindFilter::Video,
        KindFilter::Audio,
        KindFilter::Pdf,
        KindFilter::Document,
        KindFilter::Text,
        KindFilter::Code,
        KindFilter::Spreadsheet,
        KindFilter::Presentation,
        KindFilter::Archive,
        KindFilter::Book,
        KindFilter::Font,
        KindFilter::Executable,
        KindFilter::Data,
        KindFilter::Other,
    ];

    pub fn title(self) -> &'static str {
        match self {
            KindFilter::Folder => "Folders",
            KindFilter::Image => "Images",
            KindFilter::Video => "Videos",
            KindFilter::Audio => "Audio",
            KindFilter::Pdf => "PDFs",
            KindFilter::Document => "Documents",
            KindFilter::Text => "Text files",
            KindFilter::Code => "Code",
            KindFilter::Spreadsheet => "Spreadsheets",
            KindFilter::Presentation => "Presentations",
            KindFilter::Archive => "Archives",
            KindFilter::Book => "Books",
            KindFilter::Font => "Fonts",
            KindFilter::Executable => "Apps",
            KindFilter::Data => "Data",
            KindFilter::Other => "Other files",
        }
    }

    pub fn token(self) -> &'static str {
        match self {
            KindFilter::Folder => "folder",
            KindFilter::Image => "image",
            KindFilter::Video => "video",
            KindFilter::Audio => "audio",
            KindFilter::Pdf => "pdf",
            KindFilter::Document => "document",
            KindFilter::Text => "text",
            KindFilter::Code => "code",
            KindFilter::Spreadsheet => "spreadsheet",
            KindFilter::Presentation => "presentation",
            KindFilter::Archive => "archive",
            KindFilter::Book => "book",
            KindFilter::Font => "font",
            KindFilter::Executable => "executable",
            KindFilter::Data => "data",
            KindFilter::Other => "other",
        }
    }

    /// Parse a single `kind:` value (already lowercased, no dot).
    pub fn parse(word: &str) -> Option<Self> {
        Some(match word {
            "folder" | "folders" | "dir" | "directory" | "directories" => KindFilter::Folder,
            "image" | "images" | "photo" | "photos" | "picture" | "pictures" => KindFilter::Image,
            "video" | "videos" | "movie" | "movies" => KindFilter::Video,
            "audio" | "music" | "song" | "songs" | "sound" => KindFilter::Audio,
            "pdf" | "pdfs" => KindFilter::Pdf,
            "document" | "documents" | "doc" | "docs" => KindFilter::Document,
            "text" | "txt" | "textfile" | "textfiles" => KindFilter::Text,
            "code" | "source" | "script" | "scripts" => KindFilter::Code,
            "spreadsheet" | "spreadsheets" | "excel" => KindFilter::Spreadsheet,
            "presentation" | "presentations" | "slides" | "slide" => KindFilter::Presentation,
            "archive" | "archives" | "zip" | "zips" | "compressed" => KindFilter::Archive,
            "book" | "books" | "ebook" | "ebooks" | "comic" | "comics" => KindFilter::Book,
            "font" | "fonts" => KindFilter::Font,
            "executable" | "executables" | "app" | "apps" | "application" | "applications"
            | "binary" | "binaries" | "program" | "programs" => KindFilter::Executable,
            "data" | "database" | "databases" => KindFilter::Data,
            "other" | "others" => KindFilter::Other,
            _ => return None,
        })
    }

    /// A single word usable by the plain-English translator.
    fn from_english(word: &str) -> Option<Self> {
        let lower = word.to_ascii_lowercase();
        Some(match lower.as_str() {
            "pdf" | "pdfs" => KindFilter::Pdf,
            "image" | "images" | "photo" | "photos" | "picture" | "pictures" | "screenshot"
            | "screenshots" => KindFilter::Image,
            "video" | "videos" | "movie" | "movies" | "clip" | "clips" => KindFilter::Video,
            "audio" | "song" | "songs" | "music" | "track" | "tracks" | "recording"
            | "recordings" => KindFilter::Audio,
            "archive" | "archives" | "zip" | "zips" => KindFilter::Archive,
            "code" | "script" | "scripts" | "source" => KindFilter::Code,
            "folder" | "folders" | "directory" | "directories" | "dir" | "dirs" => {
                KindFilter::Folder
            }
            "document" | "documents" | "doc" | "docs" => KindFilter::Document,
            "book" | "books" | "ebook" | "ebooks" | "comic" | "comics" => KindFilter::Book,
            "font" | "fonts" => KindFilter::Font,
            "app" | "apps" | "application" | "applications" | "executable" | "executables"
            | "binary" | "binaries" | "program" | "programs" => KindFilter::Executable,
            "text" | "textfile" | "textfiles" => KindFilter::Text,
            _ => return None,
        })
    }

    fn extra_extensions(self) -> &'static [&'static str] {
        match self {
            KindFilter::Spreadsheet => &["xlsx", "xls", "ods", "csv", "tsv", "numbers"],
            KindFilter::Presentation => &["pptx", "ppt", "odp", "key"],
            _ => &[],
        }
    }

    fn kind_matches(self, kind: FileKind) -> bool {
        match self {
            KindFilter::Folder => kind == FileKind::Folder,
            KindFilter::Image => kind == FileKind::Image,
            KindFilter::Video => kind == FileKind::Video,
            KindFilter::Audio => kind == FileKind::Audio,
            KindFilter::Pdf => kind == FileKind::Pdf,
            KindFilter::Archive => kind == FileKind::Archive,
            KindFilter::Book => kind == FileKind::Book,
            KindFilter::Font => kind == FileKind::Font,
            KindFilter::Executable => kind == FileKind::Executable,
            KindFilter::Data => kind == FileKind::Data,
            KindFilter::Code => kind == FileKind::Code,
            KindFilter::Text => kind == FileKind::Text,
            KindFilter::Document => matches!(
                kind,
                FileKind::Document | FileKind::Pdf | FileKind::Text | FileKind::Book
            ),
            KindFilter::Spreadsheet | KindFilter::Presentation | KindFilter::Other => false,
        }
    }

    /// Whether `doc` belongs to this filter.
    pub fn matches(self, doc: &SearchDoc) -> bool {
        if self == KindFilter::Folder {
            return doc.is_dir;
        }
        if doc.is_dir {
            return false;
        }
        if self.kind_matches(doc.kind) {
            return true;
        }
        if !self.extra_extensions().is_empty() {
            let ext = doc.ext.as_str();
            if self.extra_extensions().contains(&ext) {
                return true;
            }
            return false;
        }
        if self == KindFilter::Other {
            return matches!(doc.kind, FileKind::Other | FileKind::Symlink);
        }
        false
    }
}

// ---------------------------------------------------------------------------
// Query
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct SearchQuery {
    pub raw: String,
    /// The query after plain-English normalization (tokens, quoted where needed).
    pub translated: String,
    pub match_case: bool,
    pub text_terms: Vec<String>,
    pub excluded_terms: Vec<String>,
    pub extensions: Vec<String>,
    pub excluded_extensions: Vec<String>,
    pub kinds: Vec<KindFilter>,
    pub excluded_kinds: Vec<KindFilter>,
    pub min_size: Option<u64>,
    pub max_size: Option<u64>,
    pub modified_after: Option<u64>,
    pub modified_before: Option<u64>,
    pub regex: Option<Regex>,
    pub regex_source: Option<String>,
    pub excluded_regex: Option<Regex>,
    pub content_terms: Vec<String>,
    pub in_paths: Vec<PathBuf>,
    pub excluded_paths: Vec<PathBuf>,
    pub folders_only: bool,
    pub files_only: bool,
    pub errors: Vec<String>,
    pub interpretation: String,
}

impl Default for SearchQuery {
    fn default() -> Self {
        Self {
            raw: String::new(),
            translated: String::new(),
            match_case: false,
            text_terms: Vec::new(),
            excluded_terms: Vec::new(),
            extensions: Vec::new(),
            excluded_extensions: Vec::new(),
            kinds: Vec::new(),
            excluded_kinds: Vec::new(),
            min_size: None,
            max_size: None,
            modified_after: None,
            modified_before: None,
            regex: None,
            regex_source: None,
            excluded_regex: None,
            content_terms: Vec::new(),
            in_paths: Vec::new(),
            excluded_paths: Vec::new(),
            folders_only: false,
            files_only: false,
            errors: Vec::new(),
            interpretation: String::new(),
        }
    }
}

impl SearchQuery {
    /// Parse a query with case-insensitive name matching.
    pub fn parse(raw: &str) -> Self {
        Self::parse_with(raw, false)
    }

    pub fn parse_with(raw: &str, match_case: bool) -> Self {
        let now_ts = local_now_secs();
        let today = Local::now().date_naive();
        let mut parser = Parser { q: SearchQuery { raw: raw.to_string(), match_case, ..Default::default() }, today, now_ts };
        if raw.trim().is_empty() {
            return parser.q;
        }
        let (tokens, translation_changed) = translate_plain_english(raw);
        parser.q.translated = if translation_changed {
            tokens.clone()
        } else {
            raw.trim().to_string()
        };
        for term in split_terms(&tokens) {
            if term.value.is_empty() {
                continue;
            }
            parser.parse_term(&term.value);
        }
        parser.finalize();
        parser.q
    }

    /// True when there is nothing to search for.
    pub fn is_empty(&self) -> bool {
        self.raw.trim().is_empty()
    }

    pub fn has_content_terms(&self) -> bool {
        !self.content_terms.is_empty()
    }

    /// Any constraint at all (excluding free text when none). Useful for UI.
    pub fn has_filters(&self) -> bool {
        !self.text_terms.is_empty()
            || !self.excluded_terms.is_empty()
            || !self.extensions.is_empty()
            || !self.excluded_extensions.is_empty()
            || !self.kinds.is_empty()
            || !self.excluded_kinds.is_empty()
            || self.min_size.is_some()
            || self.max_size.is_some()
            || self.modified_after.is_some()
            || self.modified_before.is_some()
            || self.regex.is_some()
            || !self.content_terms.is_empty()
            || !self.in_paths.is_empty()
            || !self.excluded_paths.is_empty()
            || self.folders_only
            || self.files_only
    }

    fn text_matches(&self, text: &str, term: &str) -> bool {
        if self.match_case {
            text.contains(term)
        } else {
            text.to_lowercase().contains(&term.to_lowercase())
        }
    }

    /// Metadata/name match. Content terms are ignored here; see `matches_content`.
    pub fn matches(&self, doc: &SearchDoc) -> bool {
        if self.folders_only && !doc.is_dir {
            return false;
        }
        if self.files_only && doc.is_dir {
            return false;
        }
        let has_ext_or_kind = !self.extensions.is_empty() || !self.kinds.is_empty();
        if has_ext_or_kind {
            let kind_hit = self.kinds.iter().any(|k| k.matches(doc));
            let ext_hit = !doc.is_dir && self.extensions.iter().any(|e| e == &doc.ext);
            if !kind_hit && !ext_hit {
                return false;
            }
        }
        if !doc.is_dir && self.excluded_extensions.iter().any(|e| e == &doc.ext) {
            return false;
        }
        if self.excluded_kinds.iter().any(|k| k.matches(doc)) {
            return false;
        }
        // Size filters apply to files: directory sizes are unknown in the index.
        if self.min_size.is_some() || self.max_size.is_some() {
            if doc.is_dir {
                return false;
            }
            if let Some(min) = self.min_size {
                if doc.size < min {
                    return false;
                }
            }
            if let Some(max) = self.max_size {
                if doc.size > max {
                    return false;
                }
            }
        }
        if self.modified_after.is_some() || self.modified_before.is_some() {
            let Some(m) = doc.modified else { return false };
            if let Some(after) = self.modified_after {
                if m < after {
                    return false;
                }
            }
            if let Some(before) = self.modified_before {
                if m >= before {
                    return false;
                }
            }
        }
        if !self.in_paths.is_empty() {
            let path = doc.path.as_path();
            if !self.in_paths.iter().any(|base| path_within(path, base)) {
                return false;
            }
        }
        if self.excluded_paths.iter().any(|base| path_within(doc.path.as_path(), base)) {
            return false;
        }
        for term in &self.text_terms {
            if !self.text_matches(&doc.name, term) {
                return false;
            }
        }
        for term in &self.excluded_terms {
            if self.text_matches(&doc.name, term) {
                return false;
            }
        }
        if let Some(re) = &self.regex {
            if !re.is_match(&doc.name) {
                return false;
            }
        }
        if let Some(re) = &self.excluded_regex {
            if re.is_match(&doc.name) {
                return false;
            }
        }
        true
    }

    /// Check content terms by reading a bounded amount of the file's text.
    pub fn matches_content(&self, doc: &SearchDoc) -> bool {
        if self.content_terms.is_empty() {
            return true;
        }
        if doc.is_dir {
            return false;
        }
        let Some(text) = read_searchable_text(&doc.path, CONTENT_READ_LIMIT) else {
            return false;
        };
        let haystack = if self.match_case { text } else { text.to_lowercase() };
        self.content_terms.iter().all(|term| {
            if self.match_case {
                haystack.contains(term.as_str())
            } else {
                haystack.contains(&term.to_lowercase())
            }
        })
    }

    /// Full match including content terms (reads from disk when needed).
    pub fn matches_with_content(&self, doc: &SearchDoc) -> bool {
        self.matches(doc) && self.matches_content(doc)
    }

    /// Relevance score for a document that already matches. Higher is better.
    pub fn score(&self, doc: &SearchDoc) -> i64 {
        let name = if self.match_case { doc.name.clone() } else { doc.name.to_lowercase() };
        let mut score: i64 = 0;
        if self.text_terms.is_empty() && self.regex.is_none() && self.content_terms.is_empty() {
            // Pure metadata searches prefer smaller names and folders.
            score += 10;
            if doc.is_dir {
                score += 5;
            }
            return score;
        }
        let mut all_positions: Vec<(usize, i64)> = Vec::new();
        for term in &self.text_terms {
            let needle = if self.match_case { term.clone() } else { term.to_lowercase() };
            if let Some(pos) = name.find(&needle) {
                let mut s: i64 = 120 - (pos.min(80) as i64);
                let byte_before = name[..pos].chars().next_back();
                let boundary = pos == 0
                    || byte_before
                        .map(|c| matches!(c, ' ' | '_' | '-' | '.' | '(' | '[') || c == std::path::MAIN_SEPARATOR)
                        .unwrap_or(false);
                if pos == 0 {
                    s += 70;
                } else if boundary {
                    s += 30;
                }
                if name == needle {
                    s += 400;
                } else {
                    let (stem, _) = crate::util::split_ext(&name);
                    if stem == needle {
                        s += 140;
                    }
                }
                score += s;
                all_positions.push((pos, s));
            }
        }
        if self.text_terms.len() > 1 && all_positions.len() == self.text_terms.len() {
            all_positions.sort_by_key(|(p, _)| *p);
            let sequential = all_positions.windows(2).all(|w| w[0].0 < w[1].0);
            if sequential {
                score += 40;
            }
        }
        if let Some(re) = &self.regex {
            if let Some(m) = re.find(&doc.name) {
                score += 90 - (m.start().min(60) as i64);
                if m.start() == 0 && m.end() == doc.name.len() {
                    score += 180;
                }
            }
        }
        for term in &self.content_terms {
            let _ = term;
            score += 15;
        }
        // Prefer shallower parents slightly: shorter full paths win ties.
        let depth = doc.path.components().count() as i64;
        score -= depth.min(30);
        score
    }

    /// One-line human summary of what the search will find.
    pub fn describe(&self) -> String {
        self.interpretation.clone()
    }
}

/// How many bytes of a file are scanned for `content:` checks.
pub const CONTENT_READ_LIMIT: usize = 512 * 1024;

/// Read up to `max_bytes` and return lossy UTF-8 when the file looks textual.
pub fn read_searchable_text(path: &Path, max_bytes: usize) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let file = File::open(path).ok()?;
    let mut buf = Vec::new();
    file.take(max_bytes as u64).read_to_end(&mut buf).ok()?;
    let probe = &buf[..buf.len().min(4096)];
    if probe.contains(&0) {
        return None;
    }
    Some(String::from_utf8_lossy(&buf).into_owned())
}

// ---------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------

struct Parser {
    q: SearchQuery,
    today: NaiveDate,
    now_ts: u64,
}

impl Parser {
    fn err(&mut self, message: impl Into<String>) {
        self.q.errors.push(message.into());
    }

    fn parse_term(&mut self, value: &str) {
        if let Some(rest) = value.strip_prefix('-') {
            if !rest.is_empty() {
                self.parse_negated(rest);
                return;
            }
        }
        if let Some((key, val)) = value.split_once(':') {
            if !key.is_empty() {
                let handled = self.parse_keyed(key, val);
                if handled {
                    return;
                }
            }
        }
        // Bare comparison / range: size shorthand.
        if looks_like_size_expression(value) {
            match parse_size_expression(value) {
                Ok((min, max)) => {
                    self.apply_size(min, max);
                    return;
                }
                Err(e) => {
                    self.err(e);
                    return;
                }
            }
        }
        self.q.text_terms.push(value.to_string());
    }

    fn parse_negated(&mut self, rest: &str) {
        if rest.starts_with('-') {
            // "--literal" searches for a term starting with a dash.
            self.q.text_terms.push(rest.to_string());
            return;
        }
        if let Some((key, val)) = rest.split_once(':') {
            let key_lower = key.to_ascii_lowercase();
            match key_lower.as_str() {
                "ext" | "extension" | "extensions" => {
                    let exts = parse_ext_list(val);
                    if exts.is_empty() {
                        self.err("Excluded extension filter is empty");
                    } else {
                        self.q.excluded_extensions.extend(exts);
                    }
                }
                "kind" | "kinds" => {
                    let kinds = parse_kind_list(val);
                    if kinds.is_empty() {
                        self.err(format!("Unknown kind in exclusion “{rest}”"));
                    } else {
                        self.q.excluded_kinds.extend(kinds);
                    }
                }
                "regex" | "re" => match self.build_regex(val) {
                    Ok(re) => self.q.excluded_regex = Some(re),
                    Err(e) => self.err(e),
                },
                "in" | "folder" | "path" => {
                    self.q.excluded_paths.push(PathBuf::from(expand_tilde(val)));
                }
                _ => self.q.excluded_terms.push(rest.to_string()),
            }
            return;
        }
        self.q.excluded_terms.push(rest.to_string());
    }

    fn parse_keyed(&mut self, key: &str, val: &str) -> bool {
        let key = key.to_ascii_lowercase();
        match key.as_str() {
            "ext" | "extension" | "extensions" => {
                let exts = parse_ext_list(val);
                if exts.is_empty() {
                    self.err("Extension filter is empty");
                } else {
                    self.q.extensions.extend(exts);
                }
                true
            }
            "kind" | "kinds" => {
                let kinds = parse_kind_list(val);
                if kinds.is_empty() {
                    self.err(format!("Unknown kind “{val}”"));
                } else {
                    self.q.kinds.extend(kinds);
                }
                true
            }
            "size" => {
                match parse_size_expression(val) {
                    Ok((min, max)) => self.apply_size(min, max),
                    Err(e) => self.err(e),
                }
                true
            }
            "modified" | "date" | "mtime" | "changed" => {
                match parse_modified_expression(val, self.today, self.now_ts) {
                    Ok((after, before)) => {
                        if let Some(a) = after {
                            self.q.modified_after = Some(self.q.modified_after.map_or(a, |old| old.max(a)));
                        }
                        if let Some(b) = before {
                            self.q.modified_before = Some(self.q.modified_before.map_or(b, |old| old.min(b)));
                        }
                        if after.is_none() && before.is_none() {
                            self.err(format!("No date range understood in “{val}”"));
                        }
                    }
                    Err(e) => self.err(e),
                }
                true
            }
            "regex" | "re" | "pattern" => {
                match self.build_regex(val) {
                    Ok(re) => {
                        self.q.regex = Some(re);
                        self.q.regex_source = Some(val.to_string());
                    }
                    Err(e) => self.err(e),
                }
                true
            }
            "content" | "contains" | "text" => {
                if val.trim().is_empty() {
                    self.err("Content filter is empty");
                } else {
                    self.q.content_terms.push(val.to_string());
                }
                true
            }
            "in" | "folder" | "path" => {
                let trimmed = val.trim();
                if trimmed.is_empty() {
                    self.err("Folder filter is empty");
                } else {
                    self.q.in_paths.push(PathBuf::from(expand_tilde(trimmed)));
                }
                true
            }
            "is" => {
                match val.to_ascii_lowercase().as_str() {
                    "folder" | "folders" | "dir" | "directory" => self.q.folders_only = true,
                    "file" | "files" => self.q.files_only = true,
                    _ => self.err(format!("Unknown “is:” filter “{val}” (use is:folder or is:file)")),
                }
                true
            }
            "name" | "named" => {
                if val.trim().is_empty() {
                    self.err("Name filter is empty");
                } else {
                    self.q.text_terms.push(val.to_string());
                }
                true
            }
            _ => false,
        }
    }

    fn build_regex(&self, pattern: &str) -> Result<Regex, String> {
        if pattern.is_empty() {
            return Err("Regular expression is empty".into());
        }
        RegexBuilder::new(pattern)
            .case_insensitive(!self.q.match_case)
            .build()
            .map_err(|e| format!("Invalid regular expression: {e}"))
    }

    fn apply_size(&mut self, min: Option<u64>, max: Option<u64>) {
        if let (Some(a), Some(b)) = (min, max) {
            if a > b {
                self.err("Size range is reversed (minimum is larger than maximum)");
                return;
            }
        }
        if let Some(a) = min {
            self.q.min_size = Some(self.q.min_size.map_or(a, |old| old.max(a)));
        }
        if let Some(b) = max {
            self.q.max_size = Some(self.q.max_size.map_or(b, |old| old.min(b)));
        }
        if let (Some(a), Some(b)) = (self.q.min_size, self.q.max_size) {
            if a > b {
                self.err("Size filters conflict");
            }
        }
    }

    fn finalize(&mut self) {
        // Dedupe while preserving order.
        fn dedupe<T: PartialEq + Clone>(v: &mut Vec<T>) {
            let mut seen = Vec::new();
            v.retain(|x| {
                if seen.contains(x) {
                    false
                } else {
                    seen.push(x.clone());
                    true
                }
            });
        }
        dedupe(&mut self.q.text_terms);
        dedupe(&mut self.q.excluded_terms);
        dedupe(&mut self.q.extensions);
        dedupe(&mut self.q.excluded_extensions);
        dedupe(&mut self.q.kinds);
        dedupe(&mut self.q.excluded_kinds);
        dedupe(&mut self.q.content_terms);
        dedupe(&mut self.q.in_paths);
        dedupe(&mut self.q.excluded_paths);
        self.q.interpretation = build_interpretation(&self.q);
    }
}

fn parse_ext_list(val: &str) -> Vec<String> {
    val.split(|c| c == ',' || c == '|' || c == ' ')
        .map(|part| part.trim().trim_start_matches('.').to_ascii_lowercase())
        .filter(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'))
        .collect()
}

fn parse_kind_list(val: &str) -> Vec<KindFilter> {
    val.split(|c| c == ',' || c == '|' || c == ' ')
        .filter(|part| !part.trim().is_empty())
        .filter_map(|part| KindFilter::parse(&part.trim().to_ascii_lowercase()))
        .collect()
}

fn looks_like_size_expression(value: &str) -> bool {
    if value.is_empty() {
        return false;
    }
    let first = value.chars().next().unwrap();
    if matches!(first, '>' | '<') {
        return value.chars().nth(1).map(|c| c.is_ascii_digit() || c == '=').unwrap_or(false);
    }
    if value.contains("..") {
        let mut parts = value.splitn(2, "..");
        let a = parts.next().unwrap_or("");
        let b = parts.next().unwrap_or("");
        return a.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false)
            && b.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false);
    }
    false
}

/// Parse `>10mb`, `<=500kb`, `1mb..1gb` into inclusive bounds.
pub fn parse_size_expression(value: &str) -> Result<(Option<u64>, Option<u64>), String> {
    let v: String = value.trim().chars().filter(|c| !c.is_whitespace()).collect();
    if v.is_empty() {
        return Err("Size filter is empty".into());
    }
    if let Some(rest) = v.strip_prefix(">=") {
        let n = parse_size(rest).ok_or_else(|| format!("Cannot understand size “{value}”"))?;
        return Ok((Some(n), None));
    }
    if let Some(rest) = v.strip_prefix("<=") {
        let n = parse_size(rest).ok_or_else(|| format!("Cannot understand size “{value}”"))?;
        return Ok((None, Some(n)));
    }
    if let Some(rest) = v.strip_prefix('>') {
        let n = parse_size(rest).ok_or_else(|| format!("Cannot understand size “{value}”"))?;
        return Ok((Some(n.saturating_add(1)), None));
    }
    if let Some(rest) = v.strip_prefix('<') {
        let n = parse_size(rest).ok_or_else(|| format!("Cannot understand size “{value}”"))?;
        return Ok((None, Some(n.saturating_sub(1))));
    }
    if let Some((a, b)) = v.split_once("..") {
        let lo = parse_size(a).ok_or_else(|| format!("Cannot understand size “{a}”"))?;
        let hi = parse_size(b).ok_or_else(|| format!("Cannot understand size “{b}”"))?;
        if lo > hi {
            return Err(format!("Size range {a}..{b} is reversed"));
        }
        return Ok((Some(lo), Some(hi)));
    }
    let n = parse_size(&v).ok_or_else(|| format!("Cannot understand size “{value}”"))?;
    Ok((Some(n), Some(n)))
}

fn local_midnight(date: NaiveDate) -> u64 {
    date.and_hms_opt(0, 0, 0)
        .and_then(|naive| Local.from_local_datetime(&naive).earliest())
        .map(|dt| dt.timestamp().max(0) as u64)
        .unwrap_or(0)
}

fn parse_ymd(text: &str) -> Option<NaiveDate> {
    let text = text.trim();
    let mut parts = text.split('-');
    let y: i32 = parts.next()?.parse().ok()?;
    let m: u32 = parts.next()?.parse().ok()?;
    let d: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    NaiveDate::from_ymd_opt(y, m, d)
}

fn add_months(date: NaiveDate, months: i32) -> NaiveDate {
    let total = date.year() * 12 + (date.month() as i32 - 1) + months;
    let year = total.div_euclid(12);
    let month = (total.rem_euclid(12) + 1) as u32;
    let mut day = date.day();
    loop {
        if let Some(d) = NaiveDate::from_ymd_opt(year, month, day) {
            return d;
        }
        day -= 1;
    }
}

/// A half-open timestamp interval `[start, end)`.
fn named_date_range(word: &str, today: NaiveDate, now_ts: u64) -> Option<(u64, u64)> {
    let word = word.trim().to_ascii_lowercase();
    let week_start = today - ChronoDuration::days(today.weekday().num_days_from_monday() as i64);
    let month_start = NaiveDate::from_ymd_opt(today.year(), today.month(), 1)?;
    let next_month = add_months(month_start, 1);
    let year_start = NaiveDate::from_ymd_opt(today.year(), 1, 1)?;
    let next_year = NaiveDate::from_ymd_opt(today.year() + 1, 1, 1)?;
    let day_secs = 86_400u64;
    match word.as_str() {
        "today" => Some((local_midnight(today), local_midnight(today + ChronoDuration::days(1)))),
        "yesterday" => Some((
            local_midnight(today - ChronoDuration::days(1)),
            local_midnight(today),
        )),
        "thisweek" | "this-week" => Some((local_midnight(week_start), local_midnight(week_start + ChronoDuration::days(7)))),
        "lastweek" | "last-week" => Some((
            local_midnight(week_start - ChronoDuration::days(7)),
            local_midnight(week_start),
        )),
        "thismonth" | "this-month" => Some((local_midnight(month_start), local_midnight(next_month))),
        "lastmonth" | "last-month" => Some((local_midnight(add_months(month_start, -1)), local_midnight(month_start))),
        "thisyear" | "this-year" => Some((local_midnight(year_start), local_midnight(next_year))),
        "lastyear" | "last-year" => Some((
            local_midnight(NaiveDate::from_ymd_opt(today.year() - 1, 1, 1)?),
            local_midnight(year_start),
        )),
        _ => {
            // Relative durations: "7d", "2w", "3m", "1y", "last7days", "last30days".
            let mut token = word.replace(' ', "");
            if let Some(rest) = token.strip_prefix("last") {
                token = rest.to_string();
            }
            let token = token
                .strip_suffix("days")
                .or_else(|| token.strip_suffix("day"))
                .map(|s| format!("{s}d"))
                .or_else(|| token.strip_suffix("weeks").map(|s| format!("{s}w")))
                .or_else(|| token.strip_suffix("week").map(|s| format!("{s}w")))
                .or_else(|| token.strip_suffix("months").map(|s| format!("{s}m")))
                .or_else(|| token.strip_suffix("month").map(|s| format!("{s}m")))
                .or_else(|| token.strip_suffix("years").map(|s| format!("{s}y")))
                .or_else(|| token.strip_suffix("year").map(|s| format!("{s}y")))
                .unwrap_or(token);
            let mut chars = token.chars();
            let last = chars.next_back()?;
            let digits: String = chars.collect();
            let n: u64 = digits.parse().ok()?;
            if n == 0 {
                return None;
            }
            let span = match last {
                'd' => day_secs,
                'w' => 7 * day_secs,
                'm' => 30 * day_secs,
                'y' => 365 * day_secs,
                _ => return None,
            };
            let start = now_ts.saturating_sub(n.saturating_mul(span));
            Some((start, now_ts.saturating_add(1)))
        }
    }
}

/// Resolve one side of a date expression. For plain dates and keywords this is
/// a whole interval; `7d` and friends cover the last N days up to now.
fn date_interval(word: &str, today: NaiveDate, now_ts: u64) -> Option<(u64, u64)> {
    let word = word.trim();
    if let Some((a, b)) = named_date_range(word, today, now_ts) {
        return Some((a, b));
    }
    if let Some(date) = parse_ymd(word) {
        let start = local_midnight(date);
        return Some((start, local_midnight(date + ChronoDuration::days(1))));
    }
    None
}

fn date_point(word: &str, today: NaiveDate, now_ts: u64) -> Option<u64> {
    let word = word.trim();
    if let Some(date) = parse_ymd(word) {
        return Some(local_midnight(date));
    }
    let lower = word.to_ascii_lowercase();
    match lower.as_str() {
        "now" => return Some(now_ts),
        "today" => return Some(local_today_start_secs()),
        "yesterday" => return Some(local_midnight(today - ChronoDuration::days(1))),
        _ => {}
    }
    date_interval(word, today, now_ts).map(|(start, _)| start)
}

/// Parse `modified:` values into `[after, before)` bounds.
pub fn parse_modified_expression(
    value: &str,
    today: NaiveDate,
    now_ts: u64,
) -> Result<(Option<u64>, Option<u64>), String> {
    let v: String = value.trim().chars().filter(|c| !c.is_whitespace()).collect();
    if v.is_empty() {
        return Err("Date filter is empty".into());
    }
    let lower = v.to_ascii_lowercase();
    // Comparisons.
    for (prefix, kind) in [(">=", "ge"), ("<=", "le"), (">", "gt"), ("<", "lt")] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            let point = date_point(rest, today, now_ts)
                .ok_or_else(|| format!("Cannot understand date “{value}”"))?;
            return Ok(match kind {
                "ge" => (Some(point), None),
                "gt" => (Some(point.saturating_add(1)), None),
                "lt" => (None, Some(point)),
                _ => (None, Some(point.saturating_add(1))),
            });
        }
    }
    if let Some((a, b)) = lower.split_once("..") {
        let start = date_interval(a, today, now_ts)
            .map(|(s, _)| s)
            .ok_or_else(|| format!("Cannot understand start date “{a}”"))?;
        let end = date_interval(b, today, now_ts)
            .map(|(_, e)| e)
            .ok_or_else(|| format!("Cannot understand end date “{b}”"))?;
        if start >= end {
            return Err(format!("Date range “{value}” is reversed"));
        }
        return Ok((Some(start), Some(end)));
    }
    if let Some((start, end)) = date_interval(&lower, today, now_ts) {
        return Ok((Some(start), Some(end)));
    }
    Err(format!("Cannot understand date “{value}”"))
}

fn build_interpretation(q: &SearchQuery) -> String {
    let mut parts: Vec<String> = Vec::new();
    if q.folders_only {
        parts.push("Folders only".into());
    }
    if q.files_only {
        parts.push("Files only".into());
    }
    if !q.kinds.is_empty() {
        parts.push(q.kinds.iter().map(|k| k.title()).collect::<Vec<_>>().join(" or "));
    }
    if !q.extensions.is_empty() {
        parts.push(format!(
            "type {}",
            q.extensions.iter().map(|e| format!(".{e}")).collect::<Vec<_>>().join(", ")
        ));
    }
    match (q.min_size, q.max_size) {
        (Some(a), Some(b)) if a == b => parts.push(format!("exactly {}", human_size(a))),
        (Some(a), Some(b)) => parts.push(format!("between {} and {}", human_size(a), human_size(b))),
        (Some(a), None) => parts.push(format!("larger than {}", human_size(a))),
        (None, Some(b)) => parts.push(format!("smaller than {}", human_size(b))),
        (None, None) => {}
    }
    match (q.modified_after, q.modified_before) {
        (Some(a), Some(b)) => parts.push(format!("modified {} to {}", fmt_day(a), fmt_day(b.saturating_sub(1)))),
        (Some(a), None) => parts.push(format!("modified after {}", fmt_day(a))),
        (None, Some(b)) => parts.push(format!("modified before {}", fmt_day(b))),
        (None, None) => {}
    }
    for term in &q.text_terms {
        parts.push(format!("name contains “{term}”"));
    }
    for term in &q.content_terms {
        parts.push(format!("content contains “{term}”"));
    }
    if let Some(pattern) = &q.regex_source {
        parts.push(format!("name matches /{pattern}/"));
    }
    for path in &q.in_paths {
        parts.push(format!("inside {}", crate::util::display_path(path)));
    }
    for path in &q.excluded_paths {
        parts.push(format!("not inside {}", crate::util::display_path(path)));
    }
    for term in &q.excluded_terms {
        parts.push(format!("not “{term}”"));
    }
    for ext in &q.excluded_extensions {
        parts.push(format!("not .{ext}"));
    }
    for kind in &q.excluded_kinds {
        parts.push(format!("not {}", kind.title().to_lowercase()));
    }
    if let Some(re) = &q.excluded_regex {
        parts.push(format!("name does not match /{}/", re.as_str()));
    }
    parts.join(" · ")
}

fn fmt_day(secs: u64) -> String {
    let dt = Local.timestamp_opt(secs as i64, 0).single();
    dt.map(|d| d.format("%Y-%m-%d").to_string()).unwrap_or_else(|| secs.to_string())
}

// ---------------------------------------------------------------------------
// Plain-English translation
// ---------------------------------------------------------------------------

fn is_home_folder_word(word: &str) -> Option<&'static str> {
    Some(match word {
        "downloads" | "download" => "~/Downloads",
        "desktop" => "~/Desktop",
        "documents" | "document" | "docs" => "~/Documents",
        "pictures" | "photos" => "~/Pictures",
        "music" | "songs" => "~/Music",
        "videos" | "movies" => "~/Videos",
        "home" => "~",
        _ => return None,
    })
}

fn token_has_key(raw: &str) -> bool {
    // A token like `ext:pdf` (not a URL such as `http://...`) is structured.
    if raw.starts_with('-') {
        return token_has_key(&raw[1..]);
    }
    match raw.split_once(':') {
        Some((key, _)) => {
            !key.is_empty()
                && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        }
        None => false,
    }
}

/// Translate natural language search phrases into explicit filter tokens.
/// Returns the translated token string and whether anything changed.
pub fn translate_plain_english(raw: &str) -> (String, bool) {
    let terms = split_terms(raw);
    if terms.is_empty() {
        return (raw.trim().to_string(), false);
    }
    let lower: Vec<String> = terms.iter().map(|t| t.value.to_ascii_lowercase()).collect();
    let mut out: Vec<String> = Vec::new();
    let mut changed = false;
    let mut i = 0usize;

    let words_left = |i: usize, n: usize| i + n <= terms.len();
    let is_plain_at = |j: usize| -> bool {
        let t = &terms[j];
        // Structured tokens and raw size expressions are left alone.
        if token_has_key(&t.raw) || looks_like_size_expression(&t.raw) {
            return false;
        }
        // Words that were explicitly quoted stay literal.
        if t.raw.starts_with('"') {
            return false;
        }
        true
    };

    // Try to read a size after the current position, allowing "10 mb".
    fn take_size(terms: &[Term], start: usize) -> Option<(usize, u64, String)> {
        if start >= terms.len() {
            return None;
        }
        let one = terms[start].value.trim();
        // Prefer "10 mb" as a unit pair over reading "10" as ten bytes.
        if start + 1 < terms.len() {
            let unit = terms[start + 1].value.trim();
            let is_number = !one.is_empty() && one.chars().all(|c| c.is_ascii_digit() || c == '.' || c == ',');
            let is_unit = !unit.is_empty() && unit.chars().all(|c| c.is_ascii_alphabetic());
            if is_number && is_unit {
                let joined = format!("{one}{unit}");
                if let Some(bytes) = parse_size(&joined) {
                    return Some((2, bytes, joined));
                }
            }
        }
        if let Some(bytes) = parse_size(one) {
            return Some((1, bytes, one.to_string()));
        }
        if start + 1 < terms.len() {
            let joined = format!("{}{}", one, terms[start + 1].value.trim());
            if let Some(bytes) = parse_size(&joined) {
                return Some((2, bytes, joined));
            }
            let spaced = format!("{} {}", one, terms[start + 1].value.trim());
            if let Some(bytes) = parse_size(&spaced) {
                return Some((2, bytes, spaced));
            }
        }
        None
    }

    while i < terms.len() {
        if !is_plain_at(i) {
            out.push(terms[i].raw.clone());
            i += 1;
            continue;
        }
        let w = lower[i].as_str();
        // --- date phrases -------------------------------------------------
        let mut consumed = 0usize;
        let mut replacement: Option<Vec<String>> = None;
        let phrase2 = if words_left(i, 2) && is_plain_at(i + 1) {
            Some((w, lower[i + 1].as_str()))
        } else {
            None
        };
        let phrase3 = if words_left(i, 3) && is_plain_at(i + 1) && is_plain_at(i + 2) {
            Some((w, lower[i + 1].as_str(), lower[i + 2].as_str()))
        } else {
            None
        };

        if let Some(p3) = phrase3 {
            match p3 {
                ("last" | "past" | "previous", "7", "days") => {
                    replacement = Some(vec!["modified:7d".into()]);
                    consumed = 3;
                }
                ("last" | "past" | "previous", "30", "days") => {
                    replacement = Some(vec!["modified:30d".into()]);
                    consumed = 3;
                }
                ("last" | "past" | "previous", "24", "hours" | "hour") => {
                    replacement = Some(vec!["modified:1d".into()]);
                    consumed = 3;
                }
                ("at", "least", _) => {
                    if let Some((n, bytes, original)) = take_size(&terms, i + 2) {
                        let _ = original;
                        replacement = Some(vec![format!("size:>={bytes}")]);
                        consumed = 2 + n;
                    }
                }
                ("at", "most", _) | ("up", "to", _) => {
                    if let Some((n, bytes, _)) = take_size(&terms, i + 2) {
                        replacement = Some(vec![format!("size:<={bytes}")]);
                        consumed = 2 + n;
                    }
                }
                _ => {}
            }
        }

        if replacement.is_none() {
            // Filler verbs before a date phrase ("modified yesterday") are
            // dropped; the date phrase itself is translated on the next pass.
            if let Some((a, b)) = phrase2 {
                let is_edit_verb = matches!(a, "modified" | "changed" | "edited" | "updated" | "created");
                let is_date_start = matches!(b, "today" | "yesterday" | "this" | "last" | "past" | "previous")
                    || b.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false);
                if is_edit_verb && is_date_start {
                    replacement = Some(Vec::new());
                    consumed = 1;
                }
            }
        }

        if replacement.is_none() {
            if let Some((a, b)) = phrase2 {
                match (a, b) {
                    ("last" | "past" | "previous", "week") => {
                        replacement = Some(vec!["modified:lastweek".into()]);
                        consumed = 2;
                    }
                    ("last" | "past" | "previous", "month") => {
                        replacement = Some(vec!["modified:lastmonth".into()]);
                        consumed = 2;
                    }
                    ("last" | "past" | "previous", "year") => {
                        replacement = Some(vec!["modified:lastyear".into()]);
                        consumed = 2;
                    }
                    ("this", "week") => {
                        replacement = Some(vec!["modified:thisweek".into()]);
                        consumed = 2;
                    }
                    ("this", "month") => {
                        replacement = Some(vec!["modified:thismonth".into()]);
                        consumed = 2;
                    }
                    ("this", "year") => {
                        replacement = Some(vec!["modified:thisyear".into()]);
                        consumed = 2;
                    }
                    ("last" | "past", "days") => {
                        replacement = Some(vec!["modified:7d".into()]);
                        consumed = 2;
                    }
                    ("bigger" | "larger" | "more" | "greater", "than") => {
                        if let Some((n, bytes, _)) = take_size(&terms, i + 2) {
                            replacement = Some(vec![format!("size:>{bytes}")]);
                            consumed = 2 + n;
                        }
                    }
                    ("smaller" | "less" | "fewer", "than") => {
                        if let Some((n, bytes, _)) = take_size(&terms, i + 2) {
                            replacement = Some(vec![format!("size:<{bytes}")]);
                            consumed = 2 + n;
                        }
                    }
                    ("no", "more") if words_left(i, 4) && lower[i + 2] == "than" => {
                        if let Some((n, bytes, _)) = take_size(&terms, i + 3) {
                            replacement = Some(vec![format!("size:<={bytes}")]);
                            consumed = 3 + n;
                        }
                    }
                    ("source" | "from", _) => {
                        // Download-source metadata is not indexed on Linux; leave the words.
                    }
                    (_, _) => {}
                }
            }
        }

        if replacement.is_none() {
            match w {
                "today" => {
                    replacement = Some(vec!["modified:today".into()]);
                    consumed = 1;
                }
                "yesterday" => {
                    replacement = Some(vec!["modified:yesterday".into()]);
                    consumed = 1;
                }
                "over" | "above" | "exceeding" => {
                    if let Some((n, bytes, _)) = take_size(&terms, i + 1) {
                        replacement = Some(vec![format!("size:>{bytes}")]);
                        consumed = 1 + n;
                    }
                }
                "under" | "below" => {
                    if let Some((n, bytes, _)) = take_size(&terms, i + 1) {
                        replacement = Some(vec![format!("size:<{bytes}")]);
                        consumed = 1 + n;
                    }
                }
                "bigger" | "larger" if words_left(i, 2) && lower[i + 1] == "than" => {
                    if let Some((n, bytes, _)) = take_size(&terms, i + 2) {
                        replacement = Some(vec![format!("size:>{bytes}")]);
                        consumed = 2 + n;
                    }
                }
                "named" | "called" => {
                    if words_left(i, 2) {
                        replacement = Some(vec![quote_term(&terms[i + 1].value)]);
                        consumed = 2;
                    }
                }
                "about" | "containing" | "contains" => {
                    if words_left(i, 2) {
                        replacement = Some(vec![format!("content:{}", quote_term(&terms[i + 1].value))]);
                        consumed = 2;
                    }
                }
                "in" | "inside" => {
                    if words_left(i, 2) && !is_plain_at(i + 1) && !lower[i + 1].contains(':') {
                        // e.g. "in /home/me/work"
                        replacement = Some(vec![format!("in:{}", quote_term(&terms[i + 1].value))]);
                        consumed = 2;
                    } else if words_left(i, 2) {
                        if let Some(home) = is_home_folder_word(&lower[i + 1]) {
                            replacement = Some(vec![format!("in:{}", quote_term(home))]);
                            consumed = 2;
                        } else if !terms[i + 1].raw.starts_with('-')
                            && KindFilter::from_english(&lower[i + 1]).is_none()
                            && !matches!(lower[i + 1].as_str(), "the" | "a" | "an" | "my")
                        {
                            replacement = Some(vec![format!("in:{}", quote_term(&terms[i + 1].value))]);
                            consumed = 2;
                        }
                    }
                }
                "not" | "without" | "excluding" | "except" => {
                    if words_left(i, 2) {
                        let next = lower[i + 1].as_str();
                        if let Some(kind) = KindFilter::from_english(next) {
                            replacement = Some(vec![format!("-kind:{}", kind.token())]);
                            consumed = 2;
                        } else if !matches!(next, "the" | "a" | "an") {
                            replacement = Some(vec![format!("-{}", quote_term(&terms[i + 1].value))]);
                            consumed = 2;
                        }
                    }
                }
                _ => {}
            }
        }

        if replacement.is_none() {
            // Bare kind words, including "text files" and "source code".
            if matches!(w, "text" | "source") && words_left(i, 2) && lower[i + 1] == "files" {
                if w == "text" {
                    replacement = Some(vec!["kind:text".into()]);
                    consumed = 2;
                } else {
                    replacement = Some(vec!["kind:code".into()]);
                    consumed = 2;
                }
            } else if matches!(w, "spreadsheets" | "spreadsheet" | "excel") {
                replacement = Some(vec!["ext:xlsx,xls,ods,csv,tsv,numbers".into()]);
                consumed = 1;
            } else if matches!(w, "presentations" | "presentation" | "slides" | "slideshow") {
                replacement = Some(vec!["ext:pptx,ppt,odp,key".into()]);
                consumed = 1;
            } else if let Some(kind) = KindFilter::from_english(w) {
                // Only treat standalone kind words as filters; skip filler
                // words that could otherwise swallow a name.
                replacement = Some(vec![format!("kind:{}", kind.token())]);
                consumed = 1;
            }
        }

        if let (Some(tokens), n) = (replacement, consumed) {
            if n > 0 {
                changed = true;
                out.extend(tokens);
                i += n;
                continue;
            }
        }
        out.push(terms[i].raw.clone());
        i += 1;
    }
    (out.join(" "), changed)
}

// ---------------------------------------------------------------------------
// Search index
// ---------------------------------------------------------------------------

const SNAPSHOT_VERSION: u32 = 1;
const INDEX_BATCH: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum IndexState {
    #[default]
    Loading,
    Scanning,
    Ready,
    Error,
}

impl IndexState {
    pub fn label(self) -> &'static str {
        match self {
            IndexState::Loading => "Not built",
            IndexState::Scanning => "Scanning…",
            IndexState::Ready => "Ready",
            IndexState::Error => "Error",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct IndexStatus {
    pub state: IndexState,
    pub scanned: usize,
    pub roots: Vec<PathBuf>,
    pub last_built: Option<u64>,
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Snapshot {
    version: u32,
    built_at: u64,
    #[serde(with = "path_vec_codec")]
    roots: Vec<PathBuf>,
    docs: Vec<SearchDoc>,
}

/// Names never descended into while indexing (VCS data, dependency caches,
/// build output, and virtual filesystems).
fn excluded_index_dir(name: &str) -> bool {
    matches!(
        name,
        ".git" | ".hg" | ".svn" | "node_modules" | "target" | ".cache" | ".local" | ".cargo"
            | ".rustup" | ".npm" | ".pnpm-store" | ".yarn" | ".venv" | "venv" | "proc" | "sys"
            | "dev" | "run" | "snap" | "flatpak" | ".Trash" | ".Trash-1000" | "__pycache__"
    )
}

/// Home plus removable volumes not already inside home.
pub fn default_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(home) = dirs::home_dir() {
        if home.is_dir() {
            roots.push(home.clone());
        }
        for volume in crate::fs_ops::volumes() {
            let mp = volume.mount_point.clone();
            if volume.is_root || mp.starts_with(&home) || roots.iter().any(|r| mp.starts_with(r)) {
                continue;
            }
            if volume.removable || mp.starts_with("/media/") || mp.starts_with("/run/media/") {
                roots.push(mp);
            }
        }
    }
    if roots.is_empty() {
        if let Some(home) = dirs::home_dir() {
            roots.push(home);
        }
    }
    roots
}

/// Shared handle to a background-updated list of documents.
#[derive(Clone)]
pub struct SearchIndex {
    docs: Arc<RwLock<Vec<SearchDoc>>>,
    status: Arc<Mutex<IndexStatus>>,
    generation: Arc<AtomicU64>,
    cache: Option<PathBuf>,
}

impl Default for SearchIndex {
    fn default() -> Self {
        Self::new()
    }
}

impl SearchIndex {
    pub fn new() -> Self {
        Self::with_cache(None)
    }

    /// Empty index that saves a gzip JSON snapshot to `cache` after each scan.
    pub fn with_cache(cache: Option<PathBuf>) -> Self {
        Self {
            docs: Arc::new(RwLock::new(Vec::new())),
            status: Arc::new(Mutex::new(IndexStatus::default())),
            generation: Arc::new(AtomicU64::new(0)),
            cache,
        }
    }

    /// Load an existing snapshot when possible; otherwise start empty.
    pub fn open(cache: Option<PathBuf>) -> Self {
        let index = Self::with_cache(cache);
        index.load_snapshot();
        index
    }

    pub fn cache_path(&self) -> Option<&Path> {
        self.cache.as_deref()
    }

    pub fn status(&self) -> IndexStatus {
        self.status.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    pub fn doc_count(&self) -> usize {
        self.docs.read().map(|d| d.len()).unwrap_or(0)
    }

    pub fn docs(&self) -> Vec<SearchDoc> {
        self.docs.read().map(|d| d.clone()).unwrap_or_default()
    }

    pub fn is_scanning(&self) -> bool {
        self.status.lock().map(|s| s.state == IndexState::Scanning).unwrap_or(false)
    }

    /// Try to populate the index from the gzip snapshot. Returns true on success.
    pub fn load_snapshot(&self) -> bool {
        let Some(cache) = &self.cache else { return false };
        match read_snapshot(cache) {
            Ok(snapshot) => {
                let count = snapshot.docs.len();
                if let Ok(mut docs) = self.docs.write() {
                    *docs = snapshot.docs;
                }
                if let Ok(mut status) = self.status.lock() {
                    *status = IndexStatus {
                        state: IndexState::Ready,
                        scanned: count,
                        roots: snapshot.roots,
                        last_built: Some(snapshot.built_at),
                        error: None,
                    };
                }
                true
            }
            Err(_) => false,
        }
    }

    /// Save the current documents to the cache snapshot. No-op without a cache path.
    pub fn save_snapshot(&self) -> io::Result<()> {
        let Some(cache) = &self.cache else {
            return Ok(());
        };
        let docs = self.docs();
        let status = self.status();
        let built_at = status.last_built.unwrap_or_else(now_unix);
        write_snapshot(cache, &Snapshot { version: SNAPSHOT_VERSION, built_at, roots: status.roots, docs })
    }

    /// Start (or restart) a background index of `roots`. Returns the new
    /// generation; older scans stop at their next checkpoint.
    pub fn start_scan(&self, roots: Vec<PathBuf>) -> u64 {
        let my_gen = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        if let Ok(mut status) = self.status.lock() {
            *status = IndexStatus {
                state: IndexState::Scanning,
                scanned: 0,
                roots: roots.clone(),
                last_built: None,
                error: None,
            };
        }
        let docs = self.docs.clone();
        let status = self.status.clone();
        let generation = self.generation.clone();
        let cache = self.cache.clone();
        let spawn = thread::Builder::new().name("filez-index".into()).spawn(move || {
            let current = || generation.load(Ordering::SeqCst) == my_gen;
            // Build the result privately. Shared state is only touched while
            // holding its lock *and* confirming this scan is still the latest,
            // so a superseded scan can never wipe or mix into a newer one.
            let mut local: Vec<SearchDoc> = Vec::new();
            for root in &roots {
                if !current() {
                    return;
                }
                if !root.is_dir() {
                    continue;
                }
                let walker = WalkDir::new(root).follow_links(false).into_iter().filter_entry(|e| {
                    if e.depth() == 0 {
                        return true;
                    }
                    let name = e.file_name().to_string_lossy();
                    if e.file_type().is_dir() && excluded_index_dir(&name) {
                        return false;
                    }
                    true
                });
                for entry in walker {
                    if !current() {
                        return;
                    }
                    let Ok(entry) = entry else { continue };
                    if entry.depth() == 0 {
                        continue;
                    }
                    if let Ok(file_entry) = FileEntry::from_path(entry.path()) {
                        local.push(file_entry.to_doc());
                        if local.len() % INDEX_BATCH == 0 {
                            if let Ok(mut st) = status.lock() {
                                if st.state == IndexState::Scanning {
                                    st.scanned = local.len();
                                }
                            }
                        }
                    }
                }
            }
            if !current() {
                return;
            }
            let built_at = now_unix();
            if let Some(cache) = &cache {
                let snapshot = Snapshot { version: SNAPSHOT_VERSION, built_at, roots: roots.clone(), docs: local.clone() };
                match write_snapshot_checked(cache, &snapshot, &current) {
                    Ok(()) => {}
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => return,
                    Err(err) => eprintln!("filez-manager: could not save search index: {err}"),
                }
            }
            {
                let Ok(mut guard) = docs.write() else { return };
                if !current() {
                    return;
                }
                *guard = local;
            }
            if let Ok(mut st) = status.lock() {
                if current() {
                    st.state = IndexState::Ready;
                    st.scanned = docs.read().map(|d| d.len()).unwrap_or(0);
                    st.last_built = Some(built_at);
                    st.error = None;
                }
            }
        });
        if let Err(err) = spawn {
            if let Ok(mut status) = self.status.lock() {
                status.state = IndexState::Error;
                status.error = Some(format!("Could not start indexer: {err}"));
            }
        }
        my_gen
    }

    /// Stop any running scan; whatever was indexed so far stays available.
    pub fn cancel(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut status) = self.status.lock() {
            if status.state == IndexState::Scanning {
                status.state = if self.doc_count() > 0 { IndexState::Ready } else { IndexState::Loading };
            }
        }
    }

    /// Block until the scan finishes or `timeout` elapses.
    pub fn wait_ready(&self, timeout: Duration) -> IndexStatus {
        let start = Instant::now();
        loop {
            let st = self.status();
            if st.state != IndexState::Scanning && st.state != IndexState::Loading {
                return st;
            }
            if start.elapsed() >= timeout {
                return st;
            }
            thread::sleep(Duration::from_millis(15));
        }
    }

    /// Search the in-memory index. Results are ordered by relevance and limited
    /// to `limit`; `root` optionally restricts results to a subtree.
    pub fn search(&self, query: &SearchQuery, root: Option<&Path>, limit: usize) -> Vec<SearchDoc> {
        if limit == 0 || query.is_empty() {
            return Vec::new();
        }
        let Ok(docs) = self.docs.read() else { return Vec::new() };
        let mut scored: Vec<(i64, usize)> = Vec::new();
        for (i, doc) in docs.iter().enumerate() {
            if let Some(base) = root {
                if !base.as_os_str().is_empty() && !path_within(&doc.path, base) {
                    continue;
                }
            }
            if query.matches(doc) {
                scored.push((query.score(doc), i));
            }
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| docs[a.1].path.cmp(&docs[b.1].path)));
        let mut out = Vec::new();
        let needs_content = query.has_content_terms();
        for (_, i) in scored {
            let doc = &docs[i];
            if needs_content && !query.matches_content(doc) {
                continue;
            }
            out.push(doc.clone());
            if out.len() >= limit {
                break;
            }
        }
        out
    }
}

fn read_snapshot(path: &Path) -> io::Result<Snapshot> {
    let file = File::open(path)?;
    let decoder = GzDecoder::new(BufReader::new(file));
    let snapshot: Snapshot = serde_json::from_reader(decoder).map_err(io::Error::other)?;
    if snapshot.version != SNAPSHOT_VERSION {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Unsupported index snapshot version"));
    }
    Ok(snapshot)
}

fn write_snapshot(path: &Path, snapshot: &Snapshot) -> io::Result<()> {
    write_snapshot_checked(path, snapshot, &|| true)
}

/// Write the gzip JSON snapshot to a unique temp file and rename it into place.
/// `current` is checked just before the rename; if it returns false the temp
/// file is discarded and `Interrupted` is returned so an older scan can never
/// overwrite the snapshot produced by a newer one.
fn write_snapshot_checked(path: &Path, snapshot: &Snapshot, current: &dyn Fn() -> bool) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    static TMP_COUNTER: AtomicU64 = AtomicU64::new(1);
    let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let stem = path
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_else(|| "index".into());
    let tmp = path.with_file_name(format!(".{stem}.{}.{n}.tmp", std::process::id()));
    if !current() {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "Index scan superseded"));
    }
    let write_result = (|| -> io::Result<()> {
        let file = File::create(&tmp)?;
        let mut encoder = GzEncoder::new(BufWriter::new(file), Compression::default());
        serde_json::to_writer(&mut encoder, snapshot).map_err(io::Error::other)?;
        let mut inner = encoder.finish()?;
        inner.flush()?;
        Ok(())
    })();
    if let Err(err) = write_result {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    if !current() {
        let _ = fs::remove_file(&tmp);
        return Err(io::Error::new(io::ErrorKind::Interrupted, "Index scan superseded"));
    }
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(first_err) => {
            // On Windows `rename` does not replace an existing destination, so
            // swap the old snapshot out and retry once. On Unix the first
            // rename already replaced it atomically and this branch is unused.
            if path.exists() {
                let _ = fs::remove_file(path);
                if fs::rename(&tmp, path).is_ok() {
                    return Ok(());
                }
            }
            let _ = fs::remove_file(&tmp);
            Err(io::Error::new(io::ErrorKind::Other, format!("Could not replace index snapshot: {first_err}")))
        }
    }
}

/// Sum of sizes of successfully returned docs; small helper for status bars.
pub fn total_size(docs: &[SearchDoc]) -> u64 {
    docs.iter().filter(|d| !d.is_dir).map(|d| d.size).sum()
}

/// Distinct extensions in a result list, most common first.
pub fn top_extensions(docs: &[SearchDoc], limit: usize) -> Vec<(String, usize)> {
    let mut counts: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for d in docs {
        if !d.is_dir && !d.ext.is_empty() {
            *counts.entry(d.ext.as_str()).or_default() += 1;
        }
    }
    let mut out: Vec<(String, usize)> = counts.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    out.truncate(limit);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(path: &str, size: u64, modified: Option<u64>) -> SearchDoc {
        let p = PathBuf::from(path);
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        let is_dir = !name.contains('.');
        let kind = FileKind::from_name(&name, is_dir, false);
        let ext = crate::util::normalized_ext(&name);
        SearchDoc { path: p, name, size, modified, kind, ext, is_dir }
    }

    #[test]
    fn splits_quoted_and_escaped_terms() {
        let terms = split_terms(r#"foo "bar baz" ext:pdf "a \"b\"" tail"#);
        let values: Vec<&str> = terms.iter().map(|t| t.value.as_str()).collect();
        assert_eq!(values, vec!["foo", "bar baz", "ext:pdf", "a \"b\"", "tail"]);
        assert!(terms.iter().all(|t| t.complete));
        let open = split_terms("\"unfinished phrase");
        assert_eq!(open.len(), 1);
        assert!(!open[0].complete);
        assert_eq!(quote_term("a \"b\""), "\"a \\\"b\\\"\"");
    }

    #[test]
    fn parses_structured_tokens() {
        let q = SearchQuery::parse("invoice ext:pdf,png kind:image,book size:>10mb modified:2026-01-01..2026-02-01 regex:^inv content:total in:~/Projects -draft -kind:archive");
        assert!(q.errors.is_empty(), "{:?}", q.errors);
        assert_eq!(q.text_terms, vec!["invoice"]);
        assert_eq!(q.excluded_terms, vec!["draft"]);
        assert_eq!(q.extensions, vec!["pdf", "png"]);
        assert_eq!(q.kinds, vec![KindFilter::Image, KindFilter::Book]);
        assert_eq!(q.excluded_kinds, vec![KindFilter::Archive]);
        assert_eq!(q.min_size, Some(10_000_001));
        assert_eq!(q.max_size, None);
        assert!(q.modified_after.is_some());
        assert!(q.modified_before.unwrap() > q.modified_after.unwrap());
        assert_eq!(q.regex_source.as_deref(), Some("^inv"));
        assert_eq!(q.content_terms, vec!["total"]);
        assert_eq!(q.in_paths.len(), 1);
        assert!(q.in_paths[0].ends_with("Projects"));
        assert!(!q.interpretation.is_empty());
        assert!(q.interpretation.contains("Images or Books"), "{}", q.interpretation);
        assert!(q.interpretation.contains("larger than 10.0 MB"), "{}", q.interpretation);
    }

    #[test]
    fn size_expressions_and_errors() {
        assert_eq!(parse_size_expression(">10mb").unwrap(), (Some(10_000_001), None));
        assert_eq!(parse_size_expression(">=10mb").unwrap(), (Some(10_000_000), None));
        assert_eq!(parse_size_expression("<1kb").unwrap(), (None, Some(999)));
        assert_eq!(parse_size_expression("1mb..2mb").unwrap(), (Some(1_000_000), Some(2_000_000)));
        assert!(parse_size_expression("5mb..1mb").is_err());
        assert!(parse_size_expression("huge").is_err());

        let q = SearchQuery::parse("size:2mb..1mb");
        assert_eq!(q.errors.len(), 1);
        assert!(q.errors[0].contains("reversed"));
        let q = SearchQuery::parse("size:>5mb size:<1mb");
        assert!(!q.errors.is_empty());
        let q = SearchQuery::parse("regex:(");
        assert!(q.errors.iter().any(|e| e.contains("Invalid regular expression")));
        let q = SearchQuery::parse("kind:unicorn");
        assert!(q.errors.iter().any(|e| e.contains("Unknown kind")));
    }

    #[test]
    fn modified_keywords_make_sensible_ranges() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 25).unwrap();
        let now = 1_800_000_000u64;
        let (a, b) = parse_modified_expression("today", today, now).unwrap();
        assert_eq!(a.unwrap_or(0) > 0, true);
        assert!(b.unwrap() > a.unwrap());
        let (y0, y1) = parse_modified_expression("yesterday", today, now).unwrap();
        assert_eq!(y1, a);
        assert!(y0 < y1);
        let (w0, w1) = parse_modified_expression("thisweek", today, now).unwrap();
        assert!(w0 <= y0 && w1 > y1);
        assert!(parse_modified_expression("notaday", today, now).is_err());
        assert!(parse_modified_expression("2026-02-01..2026-01-01", today, now).is_err());
        let (r0, _) = parse_modified_expression("7d", today, now).unwrap();
        assert_eq!(r0, Some(now - 7 * 86_400));
        let (a0, b0) = parse_modified_expression(">2026-01-01", today, now).unwrap();
        assert_eq!(a0, Some(local_midnight(NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()) + 1));
        assert_eq!(b0, None);
    }

    #[test]
    fn plain_english_translates_into_filters() {
        let (tokens, changed) = translate_plain_english("pdfs from last week bigger than 10mb about invoices");
        assert!(changed);
        assert!(tokens.contains("kind:pdf"), "{tokens}");
        assert!(tokens.contains("modified:lastweek"), "{tokens}");
        assert!(tokens.contains("size:>10000000"), "{tokens}");
        assert!(tokens.contains("content:\"invoices\""), "{tokens}");

        let q = SearchQuery::parse("images modified yesterday smaller than 500kb in Downloads");
        assert!(q.errors.is_empty(), "{:?}", q.errors);
        assert_eq!(q.kinds, vec![KindFilter::Image]);
        assert_eq!(q.max_size, Some(500_000 - 1));
        assert!(q.modified_after.is_some() && q.modified_before.is_some());
        assert_eq!(q.in_paths.len(), 1);
        assert!(q.in_paths[0].ends_with("Downloads"));
        assert!(q.text_terms.is_empty(), "{:?}", q.text_terms);

        let q = SearchQuery::parse("spreadsheets named budget not archived");
        assert!(q.errors.is_empty(), "{:?}", q.errors);
        assert_eq!(q.extensions, vec!["xlsx", "xls", "ods", "csv", "tsv", "numbers"]);
        assert_eq!(q.excluded_terms, vec!["archived"]);

        let q = SearchQuery::parse("text files under 2 mb");
        assert_eq!(q.kinds, vec![KindFilter::Text]);
        assert_eq!(q.max_size, Some(2_000_000 - 1));
        assert!(q.interpretation.contains("Text files"), "{}", q.interpretation);
        assert!(q.interpretation.contains("smaller than 2.00 MB"), "{}", q.interpretation);

        // Structured queries pass through unchanged.
        let raw = "ext:pdf kind:image size:>1mb modified:lastweek";
        let (tokens2, changed2) = translate_plain_english(raw);
        assert_eq!(tokens2, raw);
        assert!(!changed2);

        // Ordinary words that aren't phrases stay as name terms.
        let q = SearchQuery::parse("project notes");
        assert_eq!(q.text_terms, vec!["project", "notes"]);
    }

    #[test]
    fn matching_combines_constraints() {
        let now = 1_000_000_000u64;
        let docs = vec![
            doc("/home/me/Invoices/Report.pdf", 2_000_000, Some(now - 3600)),
            doc("/home/me/Invoices/report-draft.pdf", 2_500_000, Some(now - 7200)),
            doc("/home/me/Invoices/logo.png", 50_000, Some(now - 3600)),
            doc("/home/me/Invoices/Archive", 0, Some(now - 100)),
            doc("/home/me/Invoices/old.txt", 20, Some(now - 30 * 86_400)),
        ];
        let q = SearchQuery::parse("report kind:pdf size:>1mb");
        assert!(q.errors.is_empty());
        assert!(q.matches(&docs[0]));
        assert!(q.matches(&docs[1]));
        assert!(!q.matches(&docs[2]));
        assert!(!q.matches(&docs[3]), "size filters exclude folders");
        assert!(!q.matches(&docs[4]));

        let q = SearchQuery::parse("report -draft");
        assert!(q.matches(&docs[0]));
        assert!(!q.matches(&docs[1]));

        let q = SearchQuery::parse("ext:png,pdf -kind:pdf");
        assert!(!q.matches(&docs[0]));
        assert!(q.matches(&docs[2]));

        let q = SearchQuery::parse("kind:folder");
        assert!(q.matches(&docs[3]));
        assert!(!q.matches(&docs[0]));
        assert_eq!(q.score(&docs[3]) > 0, true);

        let q = SearchQuery::parse("is:file");
        assert!(!q.matches(&docs[3]));
        assert!(q.matches(&docs[0]));

        let q = SearchQuery::parse("in:/home/me/Invoices");
        assert!(q.matches(&docs[0]));
        let q = SearchQuery::parse("in:/home/me/Invoices -in:/home/me/Invoices/Archive");
        assert!(q.matches(&docs[0]));

        // Case sensitivity and regex.
        let q = SearchQuery::parse_with("Report", true);
        assert!(q.matches(&docs[0]));
        assert!(!q.matches(&docs[1]), "case-sensitive search must not fold");
        let q = SearchQuery::parse("regex:^rep.*\\.pdf$");
        assert!(q.matches(&docs[0]));
        assert!(q.matches(&docs[1]));
        assert!(!q.matches(&docs[2]));
    }

    #[test]
    fn relevance_ranks_exact_and_prefix_names_first() {
        let now = 1_000_000_000u64;
        let docs = [
            doc("/w/notes-final.txt", 10, Some(now)),
            doc("/w/notes.txt", 10, Some(now)),
            doc("/w/old-notes.txt", 10, Some(now)),
            doc("/deep/a/b/c/notes.txt", 10, Some(now)),
        ];
        let q = SearchQuery::parse("notes");
        let mut scores: Vec<i64> = docs.iter().map(|d| q.score(d)).collect();
        let idx = |path: &str| docs.iter().position(|d| d.path == Path::new(path)).unwrap();
        assert!(scores[idx("/w/notes.txt")] > scores[idx("/w/notes-final.txt")]);
        assert!(scores[idx("/w/notes-final.txt")] > scores[idx("/w/old-notes.txt")]);
        assert!(scores[idx("/w/notes.txt")] > scores[idx("/deep/a/b/c/notes.txt")]);
        let _ = &mut scores;

        // Content terms match file text on disk.
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.txt");
        fs::write(&a, "The total amount is due Friday").unwrap();
        let b = dir.path().join("b.txt");
        fs::write(&b, "Nothing relevant").unwrap();
        let da = SearchDoc::from_path(&a).unwrap();
        let db = SearchDoc::from_path(&b).unwrap();
        let q = SearchQuery::parse("content:total content:amount");
        assert!(q.errors.is_empty(), "{:?}", q.errors);
        assert_eq!(q.content_terms, vec!["total", "amount"]);
        assert!(q.matches_with_content(&da));
        assert!(!q.matches_with_content(&db));
        assert!(q.matches(&db), "metadata-only match ignores content until checked");
        assert!(q.errors.is_empty(), "{:?}", q.errors);
    }

    #[test]
    fn snapshot_roundtrip_and_scan() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache/index.json.gz");
        let root = dir.path().join("files");
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("alpha.pdf"), b"%PDF-1.4").unwrap();
        fs::write(root.join("sub/beta.txt"), b"beta body").unwrap();
        fs::write(root.join("sub/.hidden"), b"hidden").unwrap();
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(root.join(".git/config"), b"ignored").unwrap();

        let index = SearchIndex::with_cache(Some(cache.clone()));
        assert_eq!(index.doc_count(), 0);
        let gen = index.start_scan(vec![root.clone()]);
        assert!(gen >= 1);
        let status = index.wait_ready(Duration::from_secs(10));
        assert_eq!(status.state, IndexState::Ready, "{:?}", status);
        assert_eq!(status.scanned, 4, "alpha, beta, .hidden and sub (git skipped)");
        assert!(status.last_built.is_some());
        assert!(cache.exists());

        let q = SearchQuery::parse("beta");
        let hits = index.search(&q, None, 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "beta.txt");
        assert!(index.search(&q, None, 0).is_empty());
        let q = SearchQuery::parse("ext:pdf");
        assert_eq!(index.search(&q, Some(&root.join("sub")), 10).len(), 0);
        assert_eq!(index.search(&q, Some(&root), 10).len(), 1);
        assert!(index.search(&SearchQuery::parse(""), None, 10).is_empty());

        // Reload from the snapshot.
        let loaded = SearchIndex::open(Some(cache.clone()));
        let st = loaded.status();
        assert_eq!(st.state, IndexState::Ready);
        assert_eq!(loaded.doc_count(), 4);
        assert_eq!(loaded.search(&SearchQuery::parse("beta"), None, 5)[0].name, "beta.txt");

        // Corruption and version mismatch are tolerated.
        fs::write(&cache, b"not gzip").unwrap();
        let broken = SearchIndex::open(Some(cache.clone()));
        assert_eq!(broken.status().state, IndexState::Loading);
        assert_eq!(broken.doc_count(), 0);
        assert!(!SearchIndex::new().load_snapshot());
    }

    #[test]
    fn snapshot_roundtrips_non_unicode_paths() {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        let name = {
            use std::os::unix::ffi::OsStringExt;
            std::ffi::OsString::from_vec(b"bad\xffname.txt".to_vec())
        };
        #[cfg(windows)]
        let name = {
            use std::os::windows::ffi::OsStringExt;
            // An unpaired surrogate is legal in an NTFS name but cannot be
            // represented as UTF-8 (which broke snapshot saving before).
            std::ffi::OsString::from_wide(&[0x62, 0x61, 0x64, 0xD800, 0x2E, 0x74, 0x78, 0x74])
        };
        let path = dir.path().join(&name);
        fs::write(&path, b"payload").unwrap();
        let cache = dir.path().join("cache/index.json.gz");
        let index = SearchIndex::with_cache(Some(cache.clone()));
        index.start_scan(vec![dir.path().to_path_buf()]);
        let status = index.wait_ready(Duration::from_secs(10));
        assert_eq!(status.state, IndexState::Ready, "{:?}", status);
        assert_eq!(status.scanned, 1);
        assert!(cache.exists(), "snapshot must save even with a non-Unicode name");
        let loaded = SearchIndex::open(Some(cache));
        assert_eq!(loaded.doc_count(), 1);
        assert_eq!(loaded.docs()[0].path, path, "native path survives the snapshot");
    }

    #[test]
    fn cancelling_and_restarting_scans_keeps_latest() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("one.txt"), b"1").unwrap();
        fs::write(b.join("two.txt"), b"2").unwrap();
        let index = SearchIndex::new();
        let first = index.start_scan(vec![a.clone(), b.clone()]);
        let second = index.start_scan(vec![a.clone()]);
        assert!(second > first);
        let status = index.wait_ready(Duration::from_secs(10));
        assert_eq!(status.state, IndexState::Ready);
        let names: Vec<String> = index.docs().into_iter().map(|d| d.name).collect();
        assert_eq!(names, vec!["one.txt"], "only the latest scan's root is indexed");

        index.cancel();
        assert!(!index.is_scanning());
        let total = total_size(&index.docs());
        assert_eq!(total, 1);
    }

    #[test]
    fn kind_filters_map_to_documents() {
        let pdf = doc("/x/a.pdf", 10, None);
        let csv = doc("/x/a.csv", 10, None);
        let docx = doc("/x/a.docx", 10, None);
        let dir = doc("/x/folder", 0, None);
        let png = doc("/x/a.png", 10, None);
        assert!(KindFilter::Pdf.matches(&pdf));
        assert!(!KindFilter::Pdf.matches(&png));
        assert!(KindFilter::Spreadsheet.matches(&csv));
        assert!(KindFilter::Document.matches(&pdf));
        assert!(KindFilter::Document.matches(&docx));
        assert!(KindFilter::Folder.matches(&dir));
        assert!(!KindFilter::Folder.matches(&pdf));
        assert!(!KindFilter::Image.matches(&dir));
        assert!(KindFilter::from_english("movies") == Some(KindFilter::Video));
        assert!(KindFilter::from_english("unicorns").is_none());
        assert!(KindFilter::Other.matches(&doc("/x/blob.xyz", 5, None)));
    }
}
