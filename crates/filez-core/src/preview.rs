//! Preview helpers: preview classification, bounded text reading, syntax
//! highlighting tokens, CSV parsing, JSON pretty printing, metadata rows and
//! project manifests (scripts + clean-up folders). Nothing here executes a
//! project script or deletes anything.

use crate::archive::detect_format;
use crate::model::{FileEntry, FileKind};
use crate::util::{display_path, format_full_time, human_count, human_size, normalized_ext};
use serde_json::Value;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// Default number of bytes read for text previews.
pub const PREVIEW_READ_LIMIT: u64 = 256 * 1024;
/// Files bigger than this are flagged as large for the UI.
pub const PREVIEW_LARGE_FILE: u64 = 4 * 1024 * 1024;
pub const CSV_MAX_ROWS: usize = 500;
pub const CSV_MAX_COLS: usize = 80;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewKind {
    Text,
    Code,
    Markdown,
    Json,
    Csv,
    Image,
    Svg,
    Archive,
    Pdf,
    Audio,
    Video,
    Binary,
    Empty,
    Font,
}

impl PreviewKind {
    pub fn label(self) -> &'static str {
        match self {
            PreviewKind::Text => "Text",
            PreviewKind::Code => "Source code",
            PreviewKind::Markdown => "Markdown",
            PreviewKind::Json => "JSON",
            PreviewKind::Csv => "Table",
            PreviewKind::Image => "Image",
            PreviewKind::Svg => "Vector image",
            PreviewKind::Archive => "Archive",
            PreviewKind::Pdf => "PDF",
            PreviewKind::Audio => "Audio",
            PreviewKind::Video => "Video",
            PreviewKind::Binary => "Binary",
            PreviewKind::Empty => "Empty",
            PreviewKind::Font => "Font",
        }
    }

    pub fn is_textual(self) -> bool {
        matches!(
            self,
            PreviewKind::Text | PreviewKind::Code | PreviewKind::Markdown | PreviewKind::Json | PreviewKind::Csv | PreviewKind::Svg
        )
    }
}

fn ext_of(path: &Path) -> String {
    path.file_name()
        .map(|n| normalized_ext(&n.to_string_lossy()))
        .unwrap_or_default()
}

/// Classify a path by name; content sniffing happens when reading.
pub fn classify(path: &Path) -> PreviewKind {
    if detect_format(path).is_some() {
        return PreviewKind::Archive;
    }
    let ext = ext_of(path);
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "tif" | "tiff" => PreviewKind::Image,
        "svg" => PreviewKind::Svg,
        "pdf" => PreviewKind::Pdf,
        "mp3" | "wav" | "flac" | "ogg" | "oga" | "m4a" | "aac" | "opus" | "wma" | "aiff" | "aif" => {
            PreviewKind::Audio
        }
        "mp4" | "mkv" | "mov" | "avi" | "webm" | "m4v" | "mpg" | "mpeg" | "ogv" => PreviewKind::Video,
        "ttf" | "otf" | "ttc" | "woff" | "woff2" => PreviewKind::Font,
        "json" | "jsonc" | "json5" | "geojson" => PreviewKind::Json,
        "csv" | "tsv" | "psv" => PreviewKind::Csv,
        "md" | "markdown" | "mdx" => PreviewKind::Markdown,
        "rs" | "py" | "pyw" | "js" | "mjs" | "cjs" | "jsx" | "ts" | "tsx" | "go" | "c" | "h"
        | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "java" | "kt" | "kts" | "scala" | "swift" | "m"
        | "rb" | "php" | "pl" | "lua" | "sh" | "bash" | "zsh" | "fish" | "ps1" | "html" | "htm"
        | "xhtml" | "css" | "scss" | "sass" | "less" | "vue" | "svelte" | "sql" | "graphql"
        | "gql" | "proto" | "dart" | "ex" | "exs" | "erl" | "hs" | "ml" | "clj" | "groovy"
        | "gradle" | "zig" | "nim" | "r" | "jl" | "cmake" | "toml" | "yaml" | "yml" | "xml"
        | "ini" | "cfg" | "conf" | "nix" | "tf" | "asm" | "s" => PreviewKind::Code,
        "txt" | "text" | "log" | "rst" | "adoc" | "org" | "tex" | "srt" | "vtt" | "nfo" | "env"
        | "lock" | "bat" | "cmd" | "properties" => PreviewKind::Text,
        "exe" | "dll" | "so" | "dylib" | "bin" | "o" | "a" | "lib" | "class" | "wasm" | "pyc"
        | "pyo" | "obj" | "msi" | "deb" | "rpm" | "iso" | "img" | "dmg" => PreviewKind::Binary,
        _ => PreviewKind::Text,
    }
}

/// Whether the file's extension maps to a raster image the `image` crate can
/// decode (SVG is handled as text).
pub fn is_raster_image(path: &Path) -> bool {
    matches!(
        ext_of(path).as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "tif" | "tiff"
    )
}

/// Read at most `max_bytes` from the beginning of a file.
pub fn read_bounded(path: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {
    let file = fs::File::open(path)?;
    let mut buf = Vec::new();
    let mut handle = file.take(max_bytes);
    handle.read_to_end(&mut buf)?;
    Ok(buf)
}

fn starts_with_utf16_bom(bytes: &[u8]) -> bool {
    bytes.len() >= 2 && ((bytes[0] == 0xFF && bytes[1] == 0xFE) || (bytes[0] == 0xFE && bytes[1] == 0xFF))
}

/// Heuristic binary detection: NUL bytes or a high share of control characters
/// in the leading sample. UTF-16 text is not binary.
pub fn is_binary(bytes: &[u8]) -> bool {
    if bytes.is_empty() || starts_with_utf16_bom(bytes) {
        return false;
    }
    let probe = &bytes[..bytes.len().min(8192)];
    if probe.contains(&0) {
        return true;
    }
    let control = probe
        .iter()
        .filter(|b| (**b < 0x09) || (**b > 0x0d && **b < 0x20 && **b != 0x1b))
        .count();
    control * 100 > probe.len() * 2
}

fn decode_utf16(bytes: &[u8], little_endian: bool) -> String {
    let body = &bytes[2..];
    let units: Vec<u16> = body
        .chunks_exact(2)
        .map(|pair| if little_endian { u16::from_le_bytes([pair[0], pair[1]]) } else { u16::from_be_bytes([pair[0], pair[1]]) })
        .collect();
    String::from_utf16_lossy(&units)
}

/// Decode bytes to text; strips a BOM and handles UTF-16 BOMs.
pub fn decode_text(bytes: &[u8]) -> (String, bool) {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        let body = &bytes[3..];
        return match std::str::from_utf8(body) {
            Ok(s) => (s.to_string(), false),
            Err(_) => (String::from_utf8_lossy(body).into_owned(), true),
        };
    }
    if starts_with_utf16_bom(bytes) {
        return (decode_utf16(bytes, bytes[0] == 0xFF), false);
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => (s.to_string(), false),
        Err(_) => (String::from_utf8_lossy(bytes).into_owned(), true),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextPreview {
    pub text: String,
    pub truncated: bool,
    pub binary: bool,
    /// True when invalid UTF-8 had to be replaced.
    pub lossy: bool,
}

/// Bounded, decoded text preview of a file.
pub fn text_preview(path: &Path, max_bytes: u64) -> io::Result<TextPreview> {
    let meta = fs::metadata(path)?;
    let truncated = meta.len() > max_bytes;
    let bytes = read_bounded(path, max_bytes)?;
    if is_binary(&bytes) {
        return Ok(TextPreview { text: String::new(), truncated, binary: true, lossy: false });
    }
    let (text, lossy) = decode_text(&bytes);
    Ok(TextPreview { text, truncated, binary: false, lossy })
}

// ---------------------------------------------------------------------------
// Language detection
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    Rust,
    Python,
    JavaScript,
    TypeScript,
    Go,
    C,
    Cpp,
    Java,
    CSharp,
    Ruby,
    Php,
    Shell,
    Html,
    Css,
    Sql,
    Toml,
    Yaml,
    Json,
    Markdown,
    Other,
}

impl Language {
    pub fn label(self) -> &'static str {
        match self {
            Language::Rust => "Rust",
            Language::Python => "Python",
            Language::JavaScript => "JavaScript",
            Language::TypeScript => "TypeScript",
            Language::Go => "Go",
            Language::C => "C",
            Language::Cpp => "C++",
            Language::Java => "Java",
            Language::CSharp => "C#",
            Language::Ruby => "Ruby",
            Language::Php => "PHP",
            Language::Shell => "Shell",
            Language::Html => "HTML",
            Language::Css => "CSS",
            Language::Sql => "SQL",
            Language::Toml => "TOML",
            Language::Yaml => "YAML",
            Language::Json => "JSON",
            Language::Markdown => "Markdown",
            Language::Other => "Plain text",
        }
    }

    pub fn from_path(path: &Path) -> Self {
        let ext = ext_of(path);
        if !matches!(ext.as_str(), "json" | "jsonc" | "json5") {
            if let Some(lang) = Self::from_extension(&ext) {
                return lang;
            }
        }
        match ext.as_str() {
            "json" | "jsonc" | "json5" => return Language::Json,
            "md" | "markdown" | "mdx" => return Language::Markdown,
            _ => {}
        }
        // Extension-less or unusual filenames.
        let name = path.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        match name.as_str() {
            "makefile" | "gnumakefile" | "dockerfile" | "containerfile" => Language::Shell,
            "cargo.lock" | "cmakelists.txt" => Language::Toml,
            "gemfile" | "rakefile" | "podfile" | "vagrantfile" => Language::Ruby,
            "justfile" | "procfile" => Language::Shell,
            _ => Language::Other,
        }
    }

    pub fn from_extension(ext: &str) -> Option<Self> {
        Some(match ext.to_ascii_lowercase().as_str() {
            "rs" => Language::Rust,
            "py" | "pyw" | "pyi" => Language::Python,
            "js" | "mjs" | "cjs" | "jsx" => Language::JavaScript,
            "ts" | "tsx" | "mts" | "cts" => Language::TypeScript,
            "go" => Language::Go,
            "c" | "h" => Language::C,
            "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" | "c++" => Language::Cpp,
            "java" | "kt" | "kts" | "scala" | "groovy" | "gradle" => Language::Java,
            "cs" => Language::CSharp,
            "rb" | "rake" | "gemspec" => Language::Ruby,
            "php" => Language::Php,
            "sh" | "bash" | "zsh" | "fish" | "ksh" | "ps1" | "bat" | "cmd" => Language::Shell,
            "html" | "htm" | "xhtml" | "vue" | "svelte" => Language::Html,
            "css" | "scss" | "sass" | "less" => Language::Css,
            "sql" => Language::Sql,
            "toml" => Language::Toml,
            "yaml" | "yml" => Language::Yaml,
            "json" | "jsonc" | "json5" | "geojson" => Language::Json,
            "md" | "markdown" | "mdx" => Language::Markdown,
            "xml" | "svg" | "plist" => Language::Html,
            _ => return None,
        })
    }
}

// ---------------------------------------------------------------------------
// Syntax highlighting tokens
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenKind {
    Plain,
    Keyword,
    String,
    Comment,
    Number,
    Type,
    Function,
    Operator,
    Punctuation,
    Key,
    Tag,
    Attribute,
    Heading,
    Emphasis,
    Code,
    Link,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub text: String,
    pub kind: TokenKind,
}

fn push_token(tokens: &mut Vec<Token>, text: &str, kind: TokenKind) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = tokens.last_mut() {
        if last.kind == kind && kind == TokenKind::Plain {
            last.text.push_str(text);
            return;
        }
    }
    tokens.push(Token { text: text.to_string(), kind });
}

fn keywords_for(lang: Language) -> &'static [&'static str] {
    match lang {
        Language::Rust => &[
            "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum",
            "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod",
            "move", "mut", "pub", "ref", "return", "self", "Self", "static", "struct", "super",
            "trait", "true", "type", "unsafe", "use", "where", "while", "abstract", "become",
            "box", "do", "final", "macro", "override", "priv", "try", "typeof", "unsized",
            "virtual", "yield",
        ],
        Language::Python => &[
            "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del",
            "elif", "else", "except", "False", "finally", "for", "from", "global", "if", "import",
            "in", "is", "lambda", "None", "nonlocal", "not", "or", "pass", "raise", "return",
            "True", "try", "while", "with", "yield", "match", "case",
        ],
        Language::JavaScript | Language::TypeScript => &[
            "as", "async", "await", "break", "case", "catch", "class", "const", "continue",
            "debugger", "default", "delete", "do", "else", "enum", "export", "extends", "false",
            "finally", "for", "from", "function", "if", "implements", "import", "in", "instanceof",
            "interface", "let", "new", "null", "of", "return", "static", "super", "switch", "this",
            "throw", "true", "try", "type", "typeof", "undefined", "var", "void", "while", "with",
            "yield", "readonly", "declare", "namespace", "abstract", "private", "public",
            "protected", "keyof", "infer", "satisfies", "any", "number", "string", "boolean",
            "unknown", "never", "object",
        ],
        Language::Go => &[
            "break", "case", "chan", "const", "continue", "default", "defer", "else", "fallthrough",
            "for", "func", "go", "goto", "if", "import", "interface", "map", "package", "range",
            "return", "select", "struct", "switch", "type", "var", "true", "false", "nil", "iota",
        ],
        Language::C | Language::Cpp => &[
            "auto", "bool", "break", "case", "catch", "char", "class", "const", "constexpr",
            "continue", "default", "delete", "do", "double", "else", "enum", "explicit", "export",
            "extern", "false", "float", "for", "friend", "goto", "if", "inline", "int", "long",
            "namespace", "new", "noexcept", "nullptr", "operator", "private", "protected", "public",
            "register", "return", "short", "signed", "sizeof", "static", "struct", "switch",
            "template", "this", "throw", "true", "try", "typedef", "typename", "union", "unsigned",
            "using", "virtual", "void", "volatile", "while", "include", "define", "ifdef", "ifndef",
            "endif", "pragma",
        ],
        Language::Java | Language::CSharp => &[
            "abstract", "assert", "boolean", "break", "byte", "case", "catch", "char", "class",
            "const", "continue", "default", "do", "double", "else", "enum", "extends", "false",
            "final", "finally", "float", "for", "goto", "if", "implements", "import", "instanceof",
            "int", "interface", "long", "native", "new", "null", "package", "private", "protected",
            "public", "return", "short", "static", "strictfp", "super", "switch", "synchronized",
            "this", "throw", "throws", "transient", "true", "try", "void", "volatile", "while",
            "var", "record", "sealed", "yield", "namespace", "using", "string", "bool", "var",
        ],
        Language::Ruby => &[
            "alias", "and", "begin", "break", "case", "class", "def", "defined?", "do", "else",
            "elsif", "end", "ensure", "false", "for", "if", "in", "module", "next", "nil", "not",
            "or", "redo", "rescue", "retry", "return", "self", "super", "then", "true", "undef",
            "unless", "until", "when", "while", "yield", "require", "require_relative",
        ],
        Language::Php => &[
            "abstract", "and", "array", "as", "break", "callable", "case", "catch", "class", "clone",
            "const", "continue", "declare", "default", "do", "echo", "else", "elseif", "empty",
            "enddeclare", "endfor", "endforeach", "endif", "endswitch", "endwhile", "enum",
            "extends", "final", "finally", "fn", "for", "foreach", "function", "global", "goto",
            "if", "implements", "include", "include_once", "instanceof", "interface", "isset",
            "list", "match", "namespace", "new", "or", "print", "private", "protected", "public",
            "readonly", "require", "require_once", "return", "static", "switch", "throw", "trait",
            "try", "unset", "use", "var", "while", "xor", "yield", "true", "false", "null",
        ],
        Language::Shell => &[
            "if", "then", "else", "elif", "fi", "for", "while", "until", "do", "done", "case",
            "esac", "in", "function", "select", "time", "local", "export", "readonly", "return",
            "exit", "set", "unset", "shift", "source", "alias", "echo", "printf", "read", "test",
            "true", "false",
        ],
        Language::Sql => &[
            "SELECT", "FROM", "WHERE", "INSERT", "INTO", "VALUES", "UPDATE", "SET", "DELETE",
            "CREATE", "TABLE", "INDEX", "VIEW", "DROP", "ALTER", "ADD", "JOIN", "LEFT", "RIGHT",
            "INNER", "OUTER", "ON", "AND", "OR", "NOT", "NULL", "IS", "IN", "LIKE", "ORDER", "BY",
            "GROUP", "HAVING", "LIMIT", "OFFSET", "AS", "DISTINCT", "UNION", "ALL", "PRIMARY",
            "KEY", "FOREIGN", "REFERENCES", "DEFAULT", "CASE", "WHEN", "THEN", "ELSE", "END",
            "select", "from", "where", "insert", "into", "values", "update", "set", "delete",
            "create", "table", "index", "view", "drop", "alter", "add", "join", "left", "right",
            "inner", "outer", "on", "and", "or", "not", "null", "is", "in", "like", "order", "by",
            "group", "having", "limit", "offset", "as", "distinct", "union", "all", "primary",
            "key", "foreign", "references", "default", "case", "when", "then", "else", "end",
        ],
        Language::Toml => &["true", "false", "inf", "nan"],
        Language::Yaml => &["true", "false", "null", "yes", "no", "~"],
        Language::Json => &["true", "false", "null"],
        Language::Css | Language::Html | Language::Markdown | Language::Other => &[],
    }
}

fn hash_comments(lang: Language) -> bool {
    matches!(lang, Language::Python | Language::Ruby | Language::Shell | Language::Toml | Language::Yaml | Language::Php)
}

fn slash_comments(lang: Language) -> bool {
    matches!(
        lang,
        Language::Rust
            | Language::JavaScript
            | Language::TypeScript
            | Language::Go
            | Language::C
            | Language::Cpp
            | Language::Java
            | Language::CSharp
            | Language::Php
            | Language::Html
            | Language::Css
    )
}

fn block_comments(lang: Language) -> bool {
    matches!(
        lang,
        Language::Rust
            | Language::JavaScript
            | Language::TypeScript
            | Language::Go
            | Language::C
            | Language::Cpp
            | Language::Java
            | Language::CSharp
            | Language::Php
            | Language::Css
    )
}

fn dash_comments(lang: Language) -> bool {
    matches!(lang, Language::Sql)
}

fn char_is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == '$'
}

fn char_is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

fn lex_generic(line: &str, lang: Language, in_block_comment: &mut bool) -> Vec<Token> {
    let chars: Vec<char> = line.chars().collect();
    let n = chars.len();
    let mut tokens: Vec<Token> = Vec::new();
    let keywords = keywords_for(lang);
    let mut i = 0usize;

    if *in_block_comment {
        if let Some(end) = line.find("*/") {
            push_token(&mut tokens, &chars[..end + 2].iter().collect::<String>(), TokenKind::Comment);
            *in_block_comment = false;
            i = line[..end + 2].chars().count();
        } else {
            push_token(&mut tokens, line, TokenKind::Comment);
            return tokens;
        }
    }

    while i < n {
        let c = chars[i];
        // Block comment start.
        if block_comments(lang) && c == '/' && i + 1 < n && chars[i + 1] == '*' {
            if let Some(rel) = line[i..].find("*/") {
                let end = i + line[i..][..rel].chars().count() + 2;
                let end = end.min(n);
                push_token(&mut tokens, &chars[i..end].iter().collect::<String>(), TokenKind::Comment);
                i = end;
            } else {
                push_token(&mut tokens, &chars[i..].iter().collect::<String>(), TokenKind::Comment);
                *in_block_comment = true;
                break;
            }
            continue;
        }
        // Line comments.
        if c == '#' && hash_comments(lang) {
            push_token(&mut tokens, &chars[i..].iter().collect::<String>(), TokenKind::Comment);
            break;
        }
        if c == '/' && i + 1 < n && chars[i + 1] == '/' && (slash_comments(lang) || matches!(lang, Language::Toml | Language::Yaml)) {
            push_token(&mut tokens, &chars[i..].iter().collect::<String>(), TokenKind::Comment);
            break;
        }
        if c == '-' && i + 1 < n && chars[i + 1] == '-' && (dash_comments(lang) || matches!(lang, Language::Toml | Language::Yaml)) {
            push_token(&mut tokens, &chars[i..].iter().collect::<String>(), TokenKind::Comment);
            break;
        }
        // Python triple-quoted strings.
        if lang == Language::Python && (c == '"' || c == '\'') && i + 2 < n && chars[i + 1] == c && chars[i + 2] == c {
            let triple = [c, c, c];
            let mut j = i + 3;
            let mut closed = false;
            while j + 2 < n {
                if chars[j] == triple[0] && chars[j + 1] == triple[0] && chars[j + 2] == triple[0] {
                    j += 3;
                    closed = true;
                    break;
                }
                j += 1;
            }
            if !closed {
                j = n;
            }
            push_token(&mut tokens, &chars[i..j].iter().collect::<String>(), TokenKind::String);
            i = j;
            continue;
        }
        // Strings.
        if c == '"' || c == '\'' || (c == '`' && matches!(lang, Language::JavaScript | Language::TypeScript | Language::Go)) {
            let quote = c;
            let mut j = i + 1;
            let mut closed = false;
            while j < n {
                if chars[j] == '\\' {
                    j += 2;
                    continue;
                }
                if chars[j] == quote {
                    j += 1;
                    closed = true;
                    break;
                }
                j += 1;
            }
            if !closed {
                // Char literals / lifetimes: `'a` in Rust without a closing quote
                // is punctuation, not an unterminated string.
                if quote == '\'' && matches!(lang, Language::Rust) {
                    push_token(&mut tokens, "'", TokenKind::Punctuation);
                    i += 1;
                    continue;
                }
                j = n;
            }
            let j = j.min(n);
            let text: String = chars[i..j].iter().collect();
            let kind = if lang == Language::Json && next_non_space(&chars, j) == Some(':') {
                TokenKind::Key
            } else {
                TokenKind::String
            };
            push_token(&mut tokens, &text, kind);
            i = j;
            continue;
        }
        // Rust attributes like #[derive(...)] / #![...].
        if c == '#' && lang == Language::Rust {
            if i + 1 < n && (chars[i + 1] == '[' || (chars[i + 1] == '!' && i + 2 < n && chars[i + 2] == '[')) {
                let open = if chars[i + 1] == '[' { i + 1 } else { i + 2 };
                let mut j = open + 1;
                let mut depth = 1usize;
                while j < n && depth > 0 {
                    match chars[j] {
                        '[' => depth += 1,
                        ']' => depth -= 1,
                        _ => {}
                    }
                    j += 1;
                }
                push_token(&mut tokens, &chars[i..j].iter().collect::<String>(), TokenKind::Attribute);
                i = j;
                continue;
            }
        }
        // Numbers.
        if c.is_ascii_digit() {
            let mut j = i + 1;
            while j < n && (chars[j].is_ascii_alphanumeric() || chars[j] == '_' || (chars[j] == '.' && j + 1 < n && chars[j + 1].is_ascii_digit())) {
                j += 1;
            }
            push_token(&mut tokens, &chars[i..j].iter().collect::<String>(), TokenKind::Number);
            i = j;
            continue;
        }
        // Identifiers, keywords, types, function calls.
        if char_is_ident_start(c) {
            let mut j = i + 1;
            while j < n && char_is_ident(chars[j]) {
                j += 1;
            }
            let word: String = chars[i..j].iter().collect();
            let kind = if keywords.contains(&word.as_str()) {
                TokenKind::Keyword
            } else {
                // Rust macro calls and function calls.
                let mut k = j;
                while k < n && chars[k] == ' ' {
                    k += 1;
                }
                let next = chars.get(k).copied();
                if next == Some('!') && lang == Language::Rust && chars.get(k + 1) != Some(&'=') {
                    TokenKind::Function
                } else if next == Some('(') {
                    TokenKind::Function
                } else if word.chars().next().map(|ch| ch.is_uppercase()).unwrap_or(false)
                    && matches!(
                        lang,
                        Language::Rust | Language::Java | Language::Cpp | Language::CSharp | Language::TypeScript | Language::C | Language::Go
                    )
                {
                    TokenKind::Type
                } else {
                    TokenKind::Plain
                }
            };
            push_token(&mut tokens, &word, kind);
            i = j;
            continue;
        }
        // Punctuation / operators.
        if c.is_whitespace() {
            let mut j = i + 1;
            while j < n && chars[j].is_whitespace() {
                j += 1;
            }
            push_token(&mut tokens, &chars[i..j].iter().collect::<String>(), TokenKind::Plain);
            i = j;
            continue;
        }
        let kind = if "()[]{}.,;:".contains(c) { TokenKind::Punctuation } else { TokenKind::Operator };
        push_token(&mut tokens, &c.to_string(), kind);
        i += 1;
    }
    tokens
}

fn next_non_space(chars: &[char], mut j: usize) -> Option<char> {
    while j < chars.len() {
        if !chars[j].is_whitespace() {
            return Some(chars[j]);
        }
        j += 1;
    }
    None
}

fn lex_markup(line: &str, lang: Language, in_comment: &mut bool) -> Vec<Token> {
    let chars: Vec<char> = line.chars().collect();
    let n = chars.len();
    let mut tokens = Vec::new();
    let mut i = 0usize;
    if *in_comment {
        if let Some(end) = line.find("-->") {
            let end_idx = line[..end + 3].chars().count();
            push_token(&mut tokens, &chars[..end_idx.min(n)].iter().collect::<String>(), TokenKind::Comment);
            *in_comment = false;
            i = end_idx.min(n);
        } else {
            push_token(&mut tokens, line, TokenKind::Comment);
            return tokens;
        }
    }
    while i < n {
        let c = chars[i];
        if line[i..].starts_with("<!--") {
            if let Some(rel) = line[i..].find("-->") {
                let end = i + line[i..][..rel].chars().count() + 3;
                push_token(&mut tokens, &chars[i..end.min(n)].iter().collect::<String>(), TokenKind::Comment);
                i = end.min(n);
            } else {
                push_token(&mut tokens, &chars[i..].iter().collect::<String>(), TokenKind::Comment);
                *in_comment = true;
                break;
            }
            continue;
        }
        if c == '<' {
            // Tag: <name attr="value"> or </name>
            push_token(&mut tokens, "<", TokenKind::Punctuation);
            i += 1;
            if i < n && (chars[i] == '/' || chars[i] == '!' || chars[i] == '?') {
                push_token(&mut tokens, &chars[i].to_string(), TokenKind::Punctuation);
                i += 1;
            }
            let start = i;
            while i < n && (chars[i].is_alphanumeric() || "-_:".contains(chars[i])) {
                i += 1;
            }
            if i > start {
                push_token(&mut tokens, &chars[start..i].iter().collect::<String>(), TokenKind::Tag);
            }
            // Attributes until '>' or end of line.
            while i < n && chars[i] != '>' {
                if chars[i].is_whitespace() {
                    let ws = i;
                    while i < n && chars[i].is_whitespace() {
                        i += 1;
                    }
                    push_token(&mut tokens, &chars[ws..i].iter().collect::<String>(), TokenKind::Plain);
                } else if chars[i] == '=' {
                    push_token(&mut tokens, "=", TokenKind::Operator);
                    i += 1;
                } else if chars[i] == '"' || chars[i] == '\'' {
                    let quote = chars[i];
                    let s = i;
                    i += 1;
                    while i < n && chars[i] != quote {
                        i += 1;
                    }
                    if i < n {
                        i += 1;
                    }
                    let text: String = chars[s..i].iter().collect();
                    if lang == Language::Html {
                        push_token(&mut tokens, &text, TokenKind::String);
                    } else {
                        // CSS inside style attributes is close enough as a string.
                        push_token(&mut tokens, &text, TokenKind::String);
                    }
                } else {
                    let s = i;
                    while i < n && !chars[i].is_whitespace() && chars[i] != '=' && chars[i] != '>' && chars[i] != '"' && chars[i] != '\'' {
                        i += 1;
                    }
                    if i == s {
                        i += 1;
                    }
                    push_token(&mut tokens, &chars[s..i].iter().collect::<String>(), TokenKind::Attribute);
                }
            }
            if i < n && chars[i] == '>' {
                push_token(&mut tokens, ">", TokenKind::Punctuation);
                i += 1;
            }
            continue;
        }
        let s = i;
        while i < n && chars[i] != '<' && !line[i..].starts_with("<!--") {
            i += 1;
        }
        push_token(&mut tokens, &chars[s..i].iter().collect::<String>(), TokenKind::Plain);
    }
    tokens
}

fn lex_markdown_line(line: &str, in_fence: &mut Option<String>) -> Vec<Token> {
    let mut tokens = Vec::new();
    let trimmed = line.trim_start();
    let indent_len = line.len() - trimmed.len();
    if let Some(fence) = in_fence.clone() {
        if trimmed.starts_with(&fence) {
            *in_fence = None;
            push_token(&mut tokens, line, TokenKind::Punctuation);
        } else {
            push_token(&mut tokens, line, TokenKind::Code);
        }
        return tokens;
    }
    if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
        let marker = trimmed[..3].to_string();
        *in_fence = Some(marker);
        push_token(&mut tokens, line, TokenKind::Punctuation);
        return tokens;
    }
    if trimmed.starts_with('#') {
        push_token(&mut tokens, line, TokenKind::Heading);
        return tokens;
    }
    let leading = &line[..indent_len];
    if !leading.is_empty() {
        push_token(&mut tokens, leading, TokenKind::Plain);
    }
    if trimmed.starts_with('>') {
        // Block quote: highlight inline content as emphasis-ish plain.
        push_token(&mut tokens, trimmed, TokenKind::Emphasis);
        return tokens;
    }
    let body = trimmed;
    // List marker.
    let list_prefix_len = if body.starts_with("- ") || body.starts_with("* ") || body.starts_with("+ ") {
        Some(2usize)
    } else {
        let digits = body.chars().take_while(|c| c.is_ascii_digit()).count();
        if digits > 0 && body[digits..].starts_with(". ") {
            Some(digits + 2)
        } else {
            None
        }
    };
    let mut rest = body;
    if let Some(prefix) = list_prefix_len {
        push_token(&mut tokens, &rest[..prefix], TokenKind::Punctuation);
        rest = &rest[prefix..];
    }
    // Inline: `code`, **bold**, *italic*, [text](url).
    let chars: Vec<char> = rest.chars().collect();
    let n = chars.len();
    let mut i = 0usize;
    let mut plain = String::new();
    let flush_plain = |plain: &mut String, tokens: &mut Vec<Token>| {
        if !plain.is_empty() {
            push_token(tokens, plain, TokenKind::Plain);
            plain.clear();
        }
    };
    while i < n {
        let c = chars[i];
        if c == '`' {
            if let Some(close) = rest[i + 1..].find('`') {
                let end = i + 1 + rest[i + 1..][..close].chars().count() + 1;
                flush_plain(&mut plain, &mut tokens);
                push_token(&mut tokens, &chars[i..end].iter().collect::<String>(), TokenKind::Code);
                i = end;
                continue;
            }
        }
        if c == '*' && i + 1 < n && chars[i + 1] == '*' {
            if let Some(rel) = rest[i + 2..].find("**") {
                let end = i + 2 + rest[i + 2..][..rel].chars().count() + 2;
                flush_plain(&mut plain, &mut tokens);
                push_token(&mut tokens, &chars[i..end].iter().collect::<String>(), TokenKind::Emphasis);
                i = end;
                continue;
            }
        }
        if c == '[' {
            if let Some(close_text) = rest[i + 1..].find(']') {
                let text_end = i + 1 + rest[i + 1..][..close_text].chars().count();
                if chars.get(text_end + 1) == Some(&'(') {
                    if let Some(close_url) = rest[text_end + 2..].find(')') {
                        let end = text_end + 2 + rest[text_end + 2..][..close_url].chars().count() + 1;
                        flush_plain(&mut plain, &mut tokens);
                        push_token(&mut tokens, &chars[i..end].iter().collect::<String>(), TokenKind::Link);
                        i = end;
                        continue;
                    }
                }
            }
        }
        plain.push(c);
        i += 1;
    }
    flush_plain(&mut plain, &mut tokens);
    tokens
}

/// Highlight one line in isolation (block comments/fences start fresh).
pub fn highlight_line(line: &str, lang: Language) -> Vec<Token> {
    let mut state = false;
    let mut fence = None;
    highlight_line_state(line, lang, &mut state, &mut fence)
}

fn highlight_line_state(line: &str, lang: Language, block_comment: &mut bool, fence: &mut Option<String>) -> Vec<Token> {
    match lang {
        Language::Markdown => lex_markdown_line(line, fence),
        Language::Html => lex_markup(line, Language::Html, block_comment),
        Language::Json => lex_generic(line, Language::Json, block_comment),
        _ => lex_generic(line, lang, block_comment),
    }
}

/// Track an open Python triple-quoted string at the end of `line`.
fn python_triple_state(line: &str, mut open: Option<char>) -> Option<char> {
    let chars: Vec<char> = line.chars().collect();
    let n = chars.len();
    let mut i = 0usize;
    while i < n {
        let c = chars[i];
        if let Some(q) = open {
            if c == '\\' {
                i += 2;
                continue;
            }
            if c == q && i + 2 < n && chars[i + 1] == q && chars[i + 2] == q {
                open = None;
                i += 3;
                continue;
            }
            i += 1;
            continue;
        }
        if c == '#' {
            break;
        }
        if c == '"' || c == '\'' {
            if i + 2 < n && chars[i + 1] == c && chars[i + 2] == c {
                open = Some(c);
                i += 3;
                continue;
            }
            let q = c;
            i += 1;
            while i < n {
                if chars[i] == '\\' {
                    i += 2;
                    continue;
                }
                if chars[i] == q {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        i += 1;
    }
    open
}

fn highlight_python_lines(text: &str) -> Vec<Vec<Token>> {
    let mut triple: Option<char> = None;
    let mut block_comment = false;
    let mut out = Vec::new();
    for raw in text.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let mut tokens: Vec<Token> = Vec::new();
        let mut rest = line;
        if let Some(q) = triple {
            let delim: String = std::iter::repeat(q).take(3).collect();
            if let Some(pos) = line.find(&delim) {
                push_token(&mut tokens, &line[..pos + 3], TokenKind::String);
                rest = &line[pos + 3..];
                triple = None;
            } else {
                push_token(&mut tokens, line, TokenKind::String);
                out.push(tokens);
                continue;
            }
        }
        if !rest.is_empty() {
            for t in lex_generic(rest, Language::Python, &mut block_comment) {
                push_token(&mut tokens, &t.text, t.kind);
            }
        }
        triple = python_triple_state(rest, triple);
        out.push(tokens);
    }
    out
}

/// Highlight a whole snippet, carrying block-comment / code-fence state across
/// lines. Always returns exactly one token list per input line.
pub fn highlight_lines(text: &str, lang: Language) -> Vec<Vec<Token>> {
    if lang == Language::Python {
        return highlight_python_lines(text);
    }
    if lang == Language::Json || lang == Language::Markdown {
        let mut state = false;
        let mut fence = None;
        return text
            .split('\n')
            .map(|line| {
                let line = line.strip_suffix('\r').unwrap_or(line);
                highlight_line_state(line, lang, &mut state, &mut fence)
            })
            .collect();
    }
    let mut state = false;
    let mut fence = None;
    text.split('\n')
        .map(|line| {
            let line = line.strip_suffix('\r').unwrap_or(line);
            highlight_line_state(line, lang, &mut state, &mut fence)
        })
        .collect()
}

pub fn language_for(path: &Path) -> Language {
    Language::from_path(path)
}

// ---------------------------------------------------------------------------
// CSV
// ---------------------------------------------------------------------------

/// Guess the delimiter from the header line.
pub fn detect_delimiter(line: &str) -> char {
    let mut best = (',', 0usize);
    for candidate in [',', '\t', ';', '|'] {
        let count = count_delimiter(line, candidate);
        if count > best.1 {
            best = (candidate, count);
        }
    }
    best.0
}

fn count_delimiter(line: &str, delim: char) -> usize {
    let mut in_quotes = false;
    let mut count = 0usize;
    for c in line.chars() {
        if c == '"' {
            in_quotes = !in_quotes;
        } else if c == delim && !in_quotes {
            count += 1;
        }
    }
    count
}

/// RFC 4180-style parser: quoted fields, doubled quotes, embedded newlines and
/// CRLF line endings.
pub fn parse_csv(text: &str, delimiter: char) -> Vec<Vec<String>> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut field_started = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(c);
            }
            continue;
        }
        if c == '"' && field.is_empty() && !field_started {
            in_quotes = true;
            field_started = true;
        } else if c == delimiter {
            row.push(std::mem::take(&mut field));
            field_started = false;
        } else if c == '\n' {
            row.push(std::mem::take(&mut field));
            rows.push(std::mem::take(&mut row));
            field_started = false;
        } else if c == '\r' {
            // swallow CR; the following LF closes the row
        } else {
            field.push(c);
            field_started = true;
        }
    }
    if field_started || !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

/// Parse CSV up to `max_rows` rows, trimming each row to `max_cols` fields.
pub fn parse_csv_limited(text: &str, delimiter: char, max_rows: usize, max_cols: usize) -> Vec<Vec<String>> {
    let mut rows = parse_csv(text, delimiter);
    rows.truncate(max_rows);
    for row in &mut rows {
        row.truncate(max_cols);
    }
    rows
}

/// Convert rows back to CSV text (used when copying a selection).
pub fn rows_to_csv(rows: &[Vec<String>], delimiter: char) -> String {
    let mut out = String::new();
    for row in rows {
        let line: Vec<String> = row
            .iter()
            .map(|field| {
                if field.contains(delimiter) || field.contains('"') || field.contains('\n') || field.contains('\r') {
                    format!("\"{}\"", field.replace('"', "\"\""))
                } else {
                    field.clone()
                }
            })
            .collect();
        out.push_str(&line.join(&delimiter.to_string()));
        out.push('\n');
    }
    out
}

// ---------------------------------------------------------------------------
// JSON
// ---------------------------------------------------------------------------

/// Pretty-print JSON with two-space indentation.
pub fn pretty_json(text: &str) -> Result<String, String> {
    let value: Value = serde_json::from_str(text).map_err(|e| format!("Invalid JSON: {e}"))?;
    serde_json::to_string_pretty(&value).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Metadata rows
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MetaRow {
    pub label: String,
    pub value: String,
}

fn permissions_label(entry: &FileEntry) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = fs::symlink_metadata(&entry.path) {
            let mode = meta.permissions().mode();
            let file_type = if meta.file_type().is_symlink() {
                'l'
            } else if meta.is_dir() {
                'd'
            } else {
                '-'
            };
            let mut text = String::new();
            text.push(file_type);
            for shift in [6, 3, 0] {
                let bits = (mode >> shift) & 0o7;
                text.push(if bits & 4 != 0 { 'r' } else { '-' });
                text.push(if bits & 2 != 0 { 'w' } else { '-' });
                text.push(if bits & 1 != 0 { 'x' } else { '-' });
            }
            return format!("{text}  ({:04o})", mode & 0o7777);
        }
    }
    if entry.readonly {
        "Read-only".into()
    } else {
        "Read & Write".into()
    }
}

/// Rows shown by the inspector's Details section.
pub fn metadata_rows(entry: &FileEntry, dir_size: Option<u64>) -> Vec<MetaRow> {
    let mut rows = Vec::new();
    rows.push(MetaRow { label: "Kind".into(), value: entry.kind_label() });
    let size = if entry.is_dir {
        match dir_size {
            Some(bytes) => format!("{} ({} files)", human_size(bytes), human_count(0).replace('0', "")).trim_end().to_string(),
            None => "Folder".into(),
        }
    } else {
        format!("{} ({} bytes)", human_size(entry.size), human_count(entry.size as usize))
    };
    // Keep folder size text simple and accurate.
    if entry.is_dir {
        if let Some(bytes) = dir_size {
            rows.push(MetaRow { label: "Size".into(), value: human_size(bytes) });
        } else {
            rows.push(MetaRow { label: "Size".into(), value: "—".into() });
        }
    } else {
        rows.push(MetaRow { label: "Size".into(), value: size });
    }
    rows.push(MetaRow { label: "Modified".into(), value: format_full_time(entry.modified) });
    if entry.created.is_some() {
        rows.push(MetaRow { label: "Created".into(), value: format_full_time(entry.created) });
    }
    rows.push(MetaRow { label: "Permissions".into(), value: permissions_label(entry) });
    if !entry.extension.is_empty() && !entry.is_dir {
        rows.push(MetaRow { label: "Extension".into(), value: format!(".{}", entry.extension) });
    }
    if entry.is_symlink {
        let target = fs::read_link(&entry.path)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| "—".into());
        let suffix = if entry.broken_symlink { " (broken)" } else { "" };
        rows.push(MetaRow { label: "Link target".into(), value: format!("{target}{suffix}") });
    }
    let where_text = entry
        .path
        .parent()
        .map(display_path)
        .unwrap_or_else(|| "—".into());
    rows.push(MetaRow { label: "Where".into(), value: where_text });
    rows
}

/// Extra info shown for the active selection: name and full path.
pub fn path_rows(path: &Path) -> Vec<MetaRow> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    vec![
        MetaRow { label: "Name".into(), value: name },
        MetaRow { label: "Path".into(), value: display_path(path) },
    ]
}

/// Kind-specific note used by the inspector for special previews.
pub fn kind_for_entry(entry: &FileEntry) -> PreviewKind {
    if entry.is_dir {
        return PreviewKind::Code;
    }
    let by_name = classify(&entry.path);
    match entry.kind {
        FileKind::Image => {
            if ext_of(&entry.path) == "svg" {
                PreviewKind::Svg
            } else {
                PreviewKind::Image
            }
        }
        FileKind::Archive => PreviewKind::Archive,
        FileKind::Pdf => PreviewKind::Pdf,
        FileKind::Audio => PreviewKind::Audio,
        FileKind::Video => PreviewKind::Video,
        FileKind::Font => PreviewKind::Font,
        FileKind::Executable => PreviewKind::Binary,
        _ => by_name,
    }
}

// ---------------------------------------------------------------------------
// Project manifests: scripts and clean-up candidates
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectScript {
    pub name: String,
    /// Command text shown to the user; FileZ Manager never runs it on its own.
    pub command: String,
    /// Manifest or source the script was read from.
    pub source: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectInfo {
    pub root: PathBuf,
    pub kind: String,
    pub language: Language,
    pub manifest: PathBuf,
    pub name: Option<String>,
    pub version: Option<String>,
    pub description: Option<String>,
    pub scripts: Vec<ProjectScript>,
    /// Existing build/cache folders that are safe to offer for clean-up.
    pub build_dirs: Vec<PathBuf>,
}

const BUILD_DIRS_CARGO: &[&str] = &["target"];
const BUILD_DIRS_NODE: &[&str] = &[
    "node_modules", "dist", "build", ".next", ".nuxt", ".svelte-kit", ".output", "coverage", ".turbo",
    ".parcel-cache", ".vite", "out", ".cache",
];
const BUILD_DIRS_PYTHON: &[&str] = &[
    ".venv", "venv", "__pycache__", ".pytest_cache", ".mypy_cache", ".ruff_cache", "build", "dist",
    "htmlcov", ".tox", ".eggs",
];
const BUILD_DIRS_GO: &[&str] = &["bin", "dist"];
const BUILD_DIRS_CMAKE: &[&str] = &["build", "cmake-build-debug", "cmake-build-release", "out"];
const BUILD_DIRS_MAKE: &[&str] = &["build", "dist"];
const BUILD_DIRS_MAVEN: &[&str] = &["target"];
const BUILD_DIRS_GRADLE: &[&str] = &["build", ".gradle", "out"];
const BUILD_DIRS_PHP: &[&str] = &["vendor"];
const BUILD_DIRS_RUBY: &[&str] = &["vendor/bundle", "tmp", "coverage"];
const BUILD_DIRS_ELIXIR: &[&str] = &["_build", "deps"];

fn existing_build_dirs(root: &Path, candidates: &[&str], extra_globs: &[&str]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for rel in candidates {
        let path = root.join(rel);
        if path.is_dir() {
            out.push(path);
        }
    }
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if extra_globs.iter().any(|suffix| name.ends_with(suffix)) {
                let path = entry.path();
                if path.is_dir() && !out.contains(&path) {
                    out.push(path);
                }
            }
        }
    }
    out
}

fn unquote_toml(raw: &str) -> String {
    let raw = raw.trim();
    // Strip trailing comments outside quotes (best effort for simple values).
    if let Some(rest) = raw.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            return rest[..end].to_string();
        }
    }
    if let Some(rest) = raw.strip_prefix('\'') {
        if let Some(end) = rest.find('\'') {
            return rest[..end].to_string();
        }
    }
    raw.split(" #").next().unwrap_or(raw).trim().to_string()
}

/// Read `key = value` from a TOML section (`[package]`, `[project]`, ...).
fn toml_value(text: &str, section: &str, key: &str) -> Option<String> {
    let mut current = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            current = line.trim_matches(|c| c == '[' || c == ']').trim().to_string();
            continue;
        }
        if current != section || line.starts_with('#') || line.is_empty() {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            if k.trim() == key {
                let value = unquote_toml(v);
                if !value.is_empty() {
                    return Some(value);
                }
            }
        }
    }
    None
}

/// Read simple `name = "value"` pairs from a TOML table section, in order.
fn toml_pairs(text: &str, section: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut current = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            current = line.trim_matches(|c| c == '[' || c == ']').trim().to_string();
            continue;
        }
        if current != section || line.starts_with('#') || line.is_empty() {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim().trim_matches('"').to_string();
            let value = unquote_toml(v);
            if !key.is_empty() && !value.is_empty() {
                out.push((key, value));
            }
        }
    }
    out
}

fn cargo_project(root: &Path) -> ProjectInfo {
    let manifest = root.join("Cargo.toml");
    let text = fs::read_to_string(&manifest).unwrap_or_default();
    let name = toml_value(&text, "package", "name");
    let version = toml_value(&text, "package", "version");
    let description = toml_value(&text, "package", "description");
    let mut scripts = vec![
        ProjectScript { name: "Build".into(), command: "cargo build".into(), source: "Cargo.toml".into() },
        ProjectScript { name: "Test".into(), command: "cargo test".into(), source: "Cargo.toml".into() },
    ];
    if name.is_some() {
        scripts.push(ProjectScript { name: "Run".into(), command: "cargo run".into(), source: "Cargo.toml".into() });
    }
    ProjectInfo {
        root: root.to_path_buf(),
        kind: "Rust (Cargo)".into(),
        language: Language::Rust,
        manifest,
        name,
        version,
        description,
        scripts,
        build_dirs: existing_build_dirs(root, BUILD_DIRS_CARGO, &[]),
    }
}

fn node_project(root: &Path) -> ProjectInfo {
    let manifest = root.join("package.json");
    let value: Value = fs::read_to_string(&manifest).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
    let name = value.get("name").and_then(|v| v.as_str()).map(|s| s.to_string());
    let version = value.get("version").and_then(|v| v.as_str()).map(|s| s.to_string());
    let description = value.get("description").and_then(|v| v.as_str()).map(|s| s.to_string());
    let mut scripts = Vec::new();
    if let Some(map) = value.get("scripts").and_then(|v| v.as_object()) {
        let mut keys: Vec<&String> = map.keys().collect();
        keys.sort();
        // Put the common lifecycle scripts first.
        keys.sort_by_key(|k| match k.as_str() {
            "dev" | "start" => 0,
            "build" => 1,
            "test" => 2,
            "lint" => 3,
            _ => 4,
        });
        for key in keys {
            if let Some(cmd) = map.get(key).and_then(|v| v.as_str()) {
                scripts.push(ProjectScript { name: key.clone(), command: format!("npm run {key}"), source: format!("package.json (“{cmd}”)") });
            }
        }
    }
    ProjectInfo {
        root: root.to_path_buf(),
        kind: "Node.js".into(),
        language: Language::JavaScript,
        manifest,
        name,
        version,
        description,
        scripts,
        build_dirs: existing_build_dirs(root, BUILD_DIRS_NODE, &[]),
    }
}

fn python_project(root: &Path) -> ProjectInfo {
    let manifest = ["pyproject.toml", "setup.py", "requirements.txt", "Pipfile"]
        .iter()
        .map(|n| root.join(n))
        .find(|p| p.is_file())
        .unwrap_or_else(|| root.join("pyproject.toml"));
    let text = fs::read_to_string(&manifest).unwrap_or_default();
    let name = toml_value(&text, "project", "name").or_else(|| toml_value(&text, "tool.poetry", "name"));
    let version = toml_value(&text, "project", "version").or_else(|| toml_value(&text, "tool.poetry", "version"));
    let description = toml_value(&text, "project", "description").or_else(|| toml_value(&text, "tool.poetry", "description"));
    let mut scripts = Vec::new();
    for (key, target) in toml_pairs(&text, "project.scripts") {
        let module = target.split(':').next().unwrap_or(&target).trim().to_string();
        if !module.is_empty() {
            scripts.push(ProjectScript { name: key, command: format!("python -m {module}"), source: "pyproject.toml".into() });
        }
    }
    if scripts.is_empty() && root.join("tests").is_dir() {
        scripts.push(ProjectScript { name: "Test".into(), command: "pytest".into(), source: "tests/".into() });
    }
    if scripts.is_empty() {
        scripts.push(ProjectScript { name: "Build".into(), command: "python -m build".into(), source: "Python".into() });
    }
    ProjectInfo {
        root: root.to_path_buf(),
        kind: "Python".into(),
        language: Language::Python,
        manifest,
        name,
        version,
        description,
        scripts,
        build_dirs: existing_build_dirs(root, BUILD_DIRS_PYTHON, &[".egg-info"]),
    }
}

fn go_project(root: &Path) -> ProjectInfo {
    let manifest = root.join("go.mod");
    let text = fs::read_to_string(&manifest).unwrap_or_default();
    let module = text
        .lines()
        .find_map(|l| l.trim().strip_prefix("module ").map(|m| m.trim().to_string()))
        .filter(|m| !m.is_empty());
    let version = text.lines().find_map(|l| l.trim().strip_prefix("go ").map(|v| v.trim().to_string()));
    let name = module.as_deref().and_then(|m| m.rsplit('/').next()).map(|s| s.to_string());
    let scripts = vec![
        ProjectScript { name: "Build".into(), command: "go build ./...".into(), source: "go.mod".into() },
        ProjectScript { name: "Test".into(), command: "go test ./...".into(), source: "go.mod".into() },
        ProjectScript { name: "Run".into(), command: "go run .".into(), source: "go.mod".into() },
    ];
    ProjectInfo {
        root: root.to_path_buf(),
        kind: "Go".into(),
        language: Language::Go,
        manifest,
        name,
        version: version.map(|v| format!("go {v}")),
        description: module.map(|m| format!("module {m}")),
        scripts,
        build_dirs: existing_build_dirs(root, BUILD_DIRS_GO, &[]),
    }
}

fn simple_project(root: &Path, manifest_name: &str, kind: &str, language: Language, scripts: Vec<(&str, &str, &str)>, candidates: &[&str]) -> ProjectInfo {
    ProjectInfo {
        root: root.to_path_buf(),
        kind: kind.into(),
        language,
        manifest: root.join(manifest_name),
        name: root.file_name().map(|n| n.to_string_lossy().into_owned()),
        version: None,
        description: None,
        scripts: scripts
            .into_iter()
            .map(|(name, command, source)| ProjectScript { name: name.into(), command: command.into(), source: source.into() })
            .collect(),
        build_dirs: existing_build_dirs(root, candidates, &[]),
    }
}

/// Identify the project at `dir` from its manifest. Returns `None` when no
/// known manifest exists directly inside the folder.
pub fn project_info(dir: &Path) -> Option<ProjectInfo> {
    if !dir.is_dir() {
        return None;
    }
    if dir.join("Cargo.toml").is_file() {
        return Some(cargo_project(dir));
    }
    if dir.join("package.json").is_file() {
        return Some(node_project(dir));
    }
    if ["pyproject.toml", "setup.py", "requirements.txt", "Pipfile"].iter().any(|n| dir.join(n).is_file()) {
        return Some(python_project(dir));
    }
    if dir.join("go.mod").is_file() {
        return Some(go_project(dir));
    }
    if dir.join("CMakeLists.txt").is_file() {
        return Some(simple_project(
            dir,
            "CMakeLists.txt",
            "CMake",
            Language::Other,
            vec![("Configure", "cmake -S . -B build", "CMakeLists.txt"), ("Build", "cmake --build build", "CMakeLists.txt")],
            BUILD_DIRS_CMAKE,
        ));
    }
    if ["Makefile", "makefile", "GNUmakefile"].iter().any(|n| dir.join(n).is_file()) {
        return Some(simple_project(
            dir,
            "Makefile",
            "Make",
            Language::Shell,
            vec![("Build", "make", "Makefile"), ("Test", "make test", "Makefile")],
            BUILD_DIRS_MAKE,
        ));
    }
    if dir.join("pom.xml").is_file() {
        return Some(simple_project(
            dir,
            "pom.xml",
            "Java (Maven)",
            Language::Java,
            vec![("Build", "mvn package", "pom.xml"), ("Test", "mvn test", "pom.xml")],
            BUILD_DIRS_MAVEN,
        ));
    }
    if dir.join("build.gradle").is_file() || dir.join("build.gradle.kts").is_file() {
        let manifest = if dir.join("build.gradle.kts").is_file() { "build.gradle.kts" } else { "build.gradle" };
        return Some(simple_project(
            dir,
            manifest,
            "Java (Gradle)",
            Language::Java,
            vec![("Build", "gradle build", manifest), ("Test", "gradle test", manifest)],
            BUILD_DIRS_GRADLE,
        ));
    }
    if dir.join("composer.json").is_file() {
        return Some(simple_project(dir, "composer.json", "PHP (Composer)", Language::Php, vec![("Install", "composer install", "composer.json")], BUILD_DIRS_PHP));
    }
    if dir.join("Gemfile").is_file() {
        return Some(simple_project(dir, "Gemfile", "Ruby (Bundler)", Language::Ruby, vec![("Install", "bundle install", "Gemfile")], BUILD_DIRS_RUBY));
    }
    if dir.join("mix.exs").is_file() {
        return Some(simple_project(
            dir,
            "mix.exs",
            "Elixir (Mix)",
            Language::Other,
            vec![("Build", "mix compile", "mix.exs"), ("Test", "mix test", "mix.exs")],
            BUILD_DIRS_ELIXIR,
        ));
    }
    None
}

/// Existing build/cache folders in `dir` for the "Clean up" section; uses the
/// project manifest when available and generic names otherwise.
pub fn cleanup_dirs(dir: &Path) -> Vec<PathBuf> {
    match project_info(dir) {
        Some(info) => info.build_dirs,
        None => {
            let mut generic: Vec<&str> = Vec::new();
            for name in ["node_modules", "target", "build", "dist", ".venv", "venv", "__pycache__"] {
                generic.push(name);
            }
            existing_build_dirs(dir, &generic, &[".egg-info"])
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(tokens: &[Token]) -> Vec<(String, TokenKind)> {
        tokens.iter().map(|t| (t.text.clone(), t.kind)).collect()
    }

    #[test]
    fn classification_covers_common_files() {
        assert_eq!(classify(Path::new("photo.PNG")), PreviewKind::Image);
        assert_eq!(classify(Path::new("icon.svg")), PreviewKind::Svg);
        assert_eq!(classify(Path::new("doc.pdf")), PreviewKind::Pdf);
        assert_eq!(classify(Path::new("song.flac")), PreviewKind::Audio);
        assert_eq!(classify(Path::new("clip.mp4")), PreviewKind::Video);
        assert_eq!(classify(Path::new("data.json")), PreviewKind::Json);
        assert_eq!(classify(Path::new("table.csv")), PreviewKind::Csv);
        assert_eq!(classify(Path::new("README.md")), PreviewKind::Markdown);
        assert_eq!(classify(Path::new("main.rs")), PreviewKind::Code);
        assert_eq!(classify(Path::new("Cargo.toml")), PreviewKind::Code);
        assert_eq!(classify(Path::new("notes.txt")), PreviewKind::Text);
        assert_eq!(classify(Path::new("bundle.tar.gz")), PreviewKind::Archive);
        assert_eq!(classify(Path::new("pack.zip")), PreviewKind::Archive);
        assert_eq!(classify(Path::new("tool.bin")), PreviewKind::Binary);
        assert_eq!(classify(Path::new("font.woff2")), PreviewKind::Font);
        assert!(PreviewKind::Json.is_textual());
        assert!(!PreviewKind::Image.is_textual());
    }

    #[test]
    fn binary_and_text_detection() {
        assert!(is_binary(&[0x7f, b'E', 0, 1, 2]));
        assert!(!is_binary(b"plain text\nwith lines\tand tabs\n"));
        assert!(!is_binary(&[]));
        // UTF-16 LE BOM text is not binary and decodes.
        let utf16: Vec<u8> = vec![0xFF, 0xFE, b'h', 0, b'i', 0];
        assert!(!is_binary(&utf16));
        assert_eq!(decode_text(&utf16), ("hi".to_string(), false));
        // UTF-8 BOM is stripped.
        assert_eq!(decode_text(&[0xEF, 0xBB, 0xBF, b'o', b'k']).0, "ok");
        // Invalid UTF-8 falls back lossily.
        let (text, lossy) = decode_text(&[b'a', 0xFF, b'b']);
        assert!(lossy);
        assert!(text.starts_with('a') && text.ends_with('b'));
    }

    #[test]
    fn bounded_text_preview_reports_truncation_and_binary() {
        let dir = tempfile::tempdir().unwrap();
        let text = dir.path().join("notes.txt");
        fs::write(&text, "abcdefghij").unwrap();
        let preview = text_preview(&text, 4).unwrap();
        assert_eq!(preview.text, "abcd");
        assert!(preview.truncated && !preview.binary && !preview.lossy);
        let full = text_preview(&text, 100).unwrap();
        assert_eq!(full.text, "abcdefghij");
        assert!(!full.truncated);

        let bin = dir.path().join("blob.bin");
        fs::write(&bin, [0u8, 1, 2, 3, 0, 9]).unwrap();
        let preview = text_preview(&bin, 100).unwrap();
        assert!(preview.binary);
        assert!(preview.text.is_empty());

        assert_eq!(read_bounded(&text, 100).unwrap(), b"abcdefghij");
    }

    #[test]
    fn language_detection_by_extension_and_name() {
        assert_eq!(Language::from_path(Path::new("src/main.rs")), Language::Rust);
        assert_eq!(Language::from_path(Path::new("app.tsx")), Language::TypeScript);
        assert_eq!(Language::from_path(Path::new("script.PY")), Language::Python);
        assert_eq!(Language::from_path(Path::new("Cargo.toml")), Language::Toml);
        assert_eq!(Language::from_path(Path::new("config.yml")), Language::Yaml);
        assert_eq!(Language::from_path(Path::new("data.json")), Language::Json);
        assert_eq!(Language::from_path(Path::new("README.md")), Language::Markdown);
        assert_eq!(Language::from_path(Path::new("index.html")), Language::Html);
        assert_eq!(Language::from_path(Path::new("Makefile")), Language::Shell);
        assert_eq!(Language::from_path(Path::new("mystery.xyz")), Language::Other);
        assert_eq!(Language::Rust.label(), "Rust");
    }

    #[test]
    fn rust_highlighting_marks_keywords_strings_comments_and_functions() {
        let tokens = highlight_line("pub fn main() { let x: String = \"hi\".to_string(); // greet", Language::Rust);
        let k = kinds(&tokens);
        assert!(k.contains(&("pub".into(), TokenKind::Keyword)));
        assert!(k.contains(&("fn".into(), TokenKind::Keyword)));
        assert!(k.contains(&("main".into(), TokenKind::Function)));
        assert!(k.contains(&("let".into(), TokenKind::Keyword)));
        assert!(k.contains(&("String".into(), TokenKind::Type)));
        assert!(k.contains(&("\"hi\"".into(), TokenKind::String)));
        assert!(k.contains(&("// greet".into(), TokenKind::Comment)));
        // Reassembling the tokens always reproduces the source line.
        let joined: String = tokens.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(joined, "pub fn main() { let x: String = \"hi\".to_string(); // greet");
    }

    #[test]
    fn multi_line_comments_and_strings() {
        let code = "/* start\nstill comment\nend */ fn x() {}\nlet s = \"multi\nline\";";
        let lines = highlight_lines(code, Language::JavaScript);
        assert_eq!(lines.len(), 5);
        assert!(lines[0].iter().any(|t| t.kind == TokenKind::Comment));
        assert!(lines[1].iter().all(|t| t.kind == TokenKind::Comment));
        assert!(lines[2].iter().any(|t| t.text.contains("fn") && t.kind == TokenKind::Plain));
        assert!(lines[3].iter().any(|t| t.kind == TokenKind::String));
        // Python '#' comments and triple quoted strings.
        let py = highlight_line("def greet(name):  # say hi", Language::Python);
        assert!(kinds(&py).contains(&("def".into(), TokenKind::Keyword)));
        assert!(kinds(&py).contains(&("greet".into(), TokenKind::Function)));
        assert!(kinds(&py).contains(&("# say hi".into(), TokenKind::Comment)));
        let py_doc = highlight_lines("x = \"\"\"one\ntwo\nthree\"\"\"\ny = 1", Language::Python);
        assert!(py_doc[0].iter().any(|t| t.kind == TokenKind::String));
        assert!(py_doc[1].iter().any(|t| t.kind == TokenKind::String));
        assert!(py_doc[2].iter().any(|t| t.kind == TokenKind::String));
    }

    #[test]
    fn json_markdown_and_html_tokens() {
        let json = highlight_line("{\"name\": \"filez\", \"count\": 3, \"ok\": true}", Language::Json);
        let k = kinds(&json);
        assert!(k.contains(&("\"name\"".into(), TokenKind::Key)));
        assert!(k.contains(&("\"filez\"".into(), TokenKind::String)));
        assert!(k.contains(&("3".into(), TokenKind::Number)));
        assert!(k.contains(&("true".into(), TokenKind::Keyword)));
        let joined: String = json.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(joined, "{\"name\": \"filez\", \"count\": 3, \"ok\": true}");

        let md = highlight_lines("# Title\n\nSome **bold** and `code` and [link](https://x.y)\n```rust\nfn main() {}\n```", Language::Markdown);
        assert!(md[0].iter().any(|t| t.kind == TokenKind::Heading));
        let inline = kinds(&md[2]);
        assert!(inline.iter().any(|(t, k)| t == "**bold**" && *k == TokenKind::Emphasis), "{inline:?}");
        assert!(inline.iter().any(|(t, k)| t == "`code`" && *k == TokenKind::Code));
        assert!(inline.iter().any(|(t, k)| t == "[link](https://x.y)" && *k == TokenKind::Link));
        assert!(md[4].iter().all(|t| t.kind == TokenKind::Code));
        assert!(md[5].iter().all(|t| t.kind == TokenKind::Punctuation));

        let html = highlight_line("<a href=\"x\">hi</a><!-- note -->", Language::Html);
        let h = kinds(&html);
        assert!(h.contains(&("a".into(), TokenKind::Tag)));
        assert!(h.contains(&("href".into(), TokenKind::Attribute)));
        assert!(h.contains(&("\"x\"".into(), TokenKind::String)));
        assert!(h.contains(&("hi".into(), TokenKind::Plain)));
        assert!(h.contains(&("<!-- note -->".into(), TokenKind::Comment)));
        assert_eq!(html.iter().map(|t| t.text.as_str()).collect::<String>(), "<a href=\"x\">hi</a><!-- note -->");
    }

    #[test]
    fn csv_delimiter_and_parser() {
        assert_eq!(detect_delimiter("a,b,c"), ',');
        assert_eq!(detect_delimiter("a;b;c"), ';');
        assert_eq!(detect_delimiter("a\tb\tc"), '\t');
        assert_eq!(detect_delimiter("a|b|c"), '|');
        assert_eq!(detect_delimiter("single"), ',');

        let rows = parse_csv("name,note\r\n\"Smith, Alice\",\"said \"\"hi\"\"\"\n\"multi\nline\",plain\n,empty\n", ',');
        assert_eq!(rows.len(), 4, "{rows:?}");
        assert_eq!(rows[0], vec!["name", "note"]);
        assert_eq!(rows[1], vec!["Smith, Alice", "said \"hi\""]);
        assert_eq!(rows[2], vec!["multi\nline", "plain"]);
        assert_eq!(rows[3], vec!["", "empty"]);

        let limited = parse_csv_limited("a;b;c\n1;2;3\n4;5;6\n", ';', 2, 2);
        assert_eq!(limited, vec![vec!["a", "b"], vec!["1", "2"]]);
        assert_eq!(rows_to_csv(&[vec!["a,b".into(), "c\"d".into()]], ','), "\"a,b\",\"c\"\"d\"\n");
        assert!(parse_csv("", ',').is_empty());
    }

    #[test]
    fn pretty_json_formats_and_reports_errors() {
        let pretty = pretty_json("{\"a\":[1,2],\"b\":{\"c\":true}}").unwrap();
        assert!(pretty.contains("\n  \"a\": ["), "{pretty}");
        assert!(pretty.contains("\n    1,"), "{pretty}");
        let err = pretty_json("{oops").unwrap_err();
        assert!(err.starts_with("Invalid JSON"));
    }

    #[test]
    fn metadata_rows_include_core_fields() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("report.txt");
        fs::write(&file, "hello").unwrap();
        let entry = FileEntry::from_path(&file).unwrap();
        let rows = metadata_rows(&entry, None);
        let labels: Vec<&str> = rows.iter().map(|r| r.label.as_str()).collect();
        for expected in ["Kind", "Size", "Modified", "Permissions", "Extension", "Where"] {
            assert!(labels.contains(&expected), "missing {expected}: {labels:?}");
        }
        let size = rows.iter().find(|r| r.label == "Size").unwrap();
        assert!(size.value.contains("5 bytes"), "{}", size.value);

        let folder = dir.path().join("sub");
        fs::create_dir(&folder).unwrap();
        let folder_entry = FileEntry::from_path(&folder).unwrap();
        let rows = metadata_rows(&folder_entry, Some(12_000));
        let size = rows.iter().find(|r| r.label == "Size").unwrap();
        assert_eq!(size.value, "12.0 KB");
        let rows = metadata_rows(&folder_entry, None);
        assert_eq!(rows.iter().find(|r| r.label == "Size").unwrap().value, "—");

        let _ = path_rows(&file);
    }

    #[test]
    fn cargo_projects_report_metadata_scripts_and_cleanup_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("my-app");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join("target/debug")).unwrap();
        fs::write(root.join("target/debug/junk"), "junk").unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"my-app\" # comment\nversion = \"0.2.1\"\ndescription = \"Demo app\"\n\n[dependencies]\nserde = \"1\"\n",
        )
        .unwrap();
        let info = project_info(&root).unwrap();
        assert_eq!(info.kind, "Rust (Cargo)");
        assert_eq!(info.language, Language::Rust);
        assert_eq!(info.name.as_deref(), Some("my-app"));
        assert_eq!(info.version.as_deref(), Some("0.2.1"));
        assert_eq!(info.description.as_deref(), Some("Demo app"));
        let script_names: Vec<&str> = info.scripts.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(script_names, vec!["Build", "Test", "Run"]);
        assert_eq!(info.scripts[1].command, "cargo test");
        assert_eq!(info.build_dirs, vec![root.join("target")]);
        assert_eq!(cleanup_dirs(&root), vec![root.join("target")]);
        assert!(project_info(dir.path()).is_none());
    }

    #[test]
    fn node_projects_read_package_json_scripts() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("web");
        fs::create_dir_all(root.join("node_modules/pkg")).unwrap();
        fs::create_dir_all(root.join("dist")).unwrap();
        fs::write(
            root.join("package.json"),
            r#"{"name":"web","version":"1.0.0","description":"site","scripts":{"test":"vitest","dev":"vite","build":"tsc -b"}}"#,
        )
        .unwrap();
        let info = project_info(&root).unwrap();
        assert_eq!(info.kind, "Node.js");
        assert_eq!(info.name.as_deref(), Some("web"));
        let names: Vec<&str> = info.scripts.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["dev", "build", "test"], "lifecycle order first");
        let dev = &info.scripts[0];
        assert_eq!(dev.command, "npm run dev");
        assert!(dev.source.contains("vite"));
        assert_eq!(info.build_dirs, vec![root.join("node_modules"), root.join("dist")]);
    }

    #[test]
    fn python_go_and_generic_projects() {
        let dir = tempfile::tempdir().unwrap();
        let py = dir.path().join("pytool");
        fs::create_dir_all(py.join(".venv/lib")).unwrap();
        fs::create_dir_all(py.join("pytool.egg-info")).unwrap();
        fs::write(
            py.join("pyproject.toml"),
            "[project]\nname = \"pytool\"\nversion = \"0.1.0\"\n\n[project.scripts]\npytool = \"pytool.cli:main\"\n",
        )
        .unwrap();
        let info = project_info(&py).unwrap();
        assert_eq!(info.kind, "Python");
        assert_eq!(info.name.as_deref(), Some("pytool"));
        assert_eq!(info.scripts[0].name, "pytool");
        assert_eq!(info.scripts[0].command, "python -m pytool.cli");
        assert!(info.build_dirs.contains(&py.join(".venv")));
        assert!(info.build_dirs.contains(&py.join("pytool.egg-info")));
        assert!(!info.build_dirs.contains(&py.join("build")));

        let go = dir.path().join("gotool");
        fs::create_dir_all(go.join("bin")).unwrap();
        fs::write(go.join("go.mod"), "module example.com/acme/gotool\n\ngo 1.22\n").unwrap();
        let info = project_info(&go).unwrap();
        assert_eq!(info.kind, "Go");
        assert_eq!(info.name.as_deref(), Some("gotool"));
        assert_eq!(info.version.as_deref(), Some("go 1.22"));
        assert_eq!(info.build_dirs, vec![go.join("bin")]);

        let cmake = dir.path().join("native");
        fs::create_dir_all(cmake.join("build")).unwrap();
        fs::write(cmake.join("CMakeLists.txt"), "project(native)\n").unwrap();
        let info = project_info(&cmake).unwrap();
        assert_eq!(info.kind, "CMake");
        assert!(info.scripts.iter().any(|s| s.command.contains("cmake --build")));
        assert_eq!(info.build_dirs, vec![cmake.join("build")]);

        // Generic clean-up finds only existing build folders.
        let plain = dir.path().join("plain");
        fs::create_dir_all(plain.join("build")).unwrap();
        fs::create_dir_all(plain.join("src")).unwrap();
        assert_eq!(cleanup_dirs(&plain), vec![plain.join("build")]);
    }
}
