//! Small shared helpers: sizes, dates, natural ordering, fuzzy matching, paths.

use chrono::{DateTime, Datelike, Local, TimeZone, Timelike};
use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Decimal file sizes, like Finder (`1 KB = 1,000 bytes`).
pub fn human_size(bytes: u64) -> String {
    if bytes < 1000 {
        return format!("{bytes} bytes");
    }
    const UNITS: [&str; 6] = ["KB", "MB", "GB", "TB", "PB", "EB"];
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    let decimals = if value >= 100.0 {
        0
    } else if value >= 10.0 {
        1
    } else {
        2
    };
    format!("{value:.decimals$} {}", UNITS[unit - 1])
}

/// Compact size for dense columns (`1.5M`, `320K`), never wider than ~6 chars.
pub fn short_size(bytes: u64) -> String {
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    const UNITS: [&str; 6] = ["K", "M", "G", "T", "P", "E"];
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if value >= 100.0 {
        format!("{value:.0}{}", UNITS[unit - 1])
    } else if value >= 10.0 {
        format!("{value:.1}{}", UNITS[unit - 1])
    } else {
        format!("{value:.2}{}", UNITS[unit - 1])
    }
}

/// Parse `10mb`, `1.5 GiB`, `512`, `2k` into bytes. Decimal units, with binary
/// `KiB`/`MiB` names accepted as their power-of-two counterparts.
pub fn parse_size(input: &str) -> Option<u64> {
    let cleaned: String = input.trim().chars().filter(|c| !c.is_whitespace()).collect();
    if cleaned.is_empty() {
        return None;
    }
    let split_at = cleaned
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == ','))
        .unwrap_or(cleaned.len());
    let number: String = cleaned[..split_at].chars().filter(|c| *c != ',').collect();
    let unit = cleaned[split_at..].to_ascii_lowercase();
    let value: f64 = number.parse().ok()?;
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    let multiplier: f64 = match unit.as_str() {
        "" | "b" | "byte" | "bytes" => 1.0,
        "k" | "kb" => 1_000.0,
        "m" | "mb" => 1_000_000.0,
        "g" | "gb" => 1_000_000_000.0,
        "t" | "tb" => 1_000_000_000_000.0,
        "p" | "pb" => 1_000_000_000_000_000.0,
        "ki" | "kib" => 1024.0,
        "mi" | "mib" => 1024.0_f64.powi(2),
        "gi" | "gib" => 1024.0_f64.powi(3),
        "ti" | "tib" => 1024.0_f64.powi(4),
        "pi" | "pib" => 1024.0_f64.powi(5),
        _ => return None,
    };
    let bytes = value * multiplier;
    if bytes > u64::MAX as f64 {
        return None;
    }
    Some(bytes.round() as u64)
}

/// Group thousands: `12,345`.
pub fn human_count(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn unix_secs(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn from_unix_secs(secs: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(secs)
}

fn local_dt(t: SystemTime) -> DateTime<Local> {
    DateTime::<Local>::from(t)
}

/// Finder-like friendly date for columns: time today, "Yesterday", weekday within
/// a week, otherwise a short date.
pub fn format_modified(t: Option<SystemTime>) -> String {
    let Some(t) = t else { return "—".to_string() };
    if unix_secs(t) == 0 {
        return "—".to_string();
    }
    let dt = local_dt(t);
    let now = Local::now();
    let today = now.date_naive();
    let date = dt.date_naive();
    let days = (today - date).num_days();
    if days == 0 {
        format!("Today, {:02}:{:02}", dt.hour(), dt.minute())
    } else if days == 1 {
        "Yesterday".to_string()
    } else if (2..7).contains(&days) {
        format!("{}, {:02}:{:02}", dt.format("%a"), dt.hour(), dt.minute())
    } else if dt.year() == now.year() {
        dt.format("%b %-d").to_string()
    } else {
        dt.format("%b %-d, %Y").to_string()
    }
}

pub fn format_full_time(t: Option<SystemTime>) -> String {
    let Some(t) = t else { return "—".to_string() };
    if unix_secs(t) == 0 {
        return "—".to_string();
    }
    local_dt(t).format("%Y-%m-%d %H:%M:%S").to_string()
}

pub fn format_iso_time(t: SystemTime) -> String {
    local_dt(t).format("%Y-%m-%dT%H:%M:%S").to_string()
}

/// Replace the home directory prefix with `~` for display.
pub fn abbreviate_home(path: &Path) -> String {
    if let Some(home) = dirs::home_dir() {
        if path == home {
            return "~".to_string();
        }
        if let Ok(rest) = path.strip_prefix(&home) {
            return format!("~/{}", rest.to_string_lossy().replace('\\', "/"));
        }
    }
    path.to_string_lossy().to_string()
}

/// Join abbreviated display paths with `/` regardless of platform separator.
pub fn display_path(path: &Path) -> String {
    abbreviate_home(path).replace('\\', "/")
}

/// Lexically clean `.` and `..` components without touching the filesystem or
/// following symlinks. Used as a stable key for prefs and frecency.
pub fn clean_path(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut cleaned = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !cleaned.pop() {
                    cleaned.push("..");
                }
            }
            other => cleaned.push(other.as_os_str()),
        }
    }
    if cleaned.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        cleaned
    }
}

/// Normalized string key for a path.
pub fn expand_clean(path: &Path) -> String {
    clean_path(path).to_string_lossy().to_string()
}

/// Expand a leading `~` (bare or `~/...`) to the home directory.
pub fn expand_tilde(input: &str) -> PathBuf {
    let trimmed = input.trim();
    if trimmed == "~" {
        return dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
    }
    if let Some(rest) = trimmed.strip_prefix("~/").or_else(|| trimmed.strip_prefix("~\\")) {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    }
    PathBuf::from(trimmed)
}

pub fn is_hidden_name(name: &str) -> bool {
    name.starts_with('.') && name != "." && name != ".."
}

/// Split a file name into (stem, extension-with-dot). A leading-dot dotfile like
/// `.bashrc` has no extension; `archive.tar.gz` has extension `.gz`.
pub fn split_ext(name: &str) -> (&str, &str) {
    let bytes = name.as_bytes();
    for i in (1..bytes.len()).rev() {
        if bytes[i] == b'.' {
            return (&name[..i], &name[i..]);
        }
    }
    (name, "")
}

pub fn normalized_ext(name: &str) -> String {
    split_ext(name).1.trim_start_matches('.').to_ascii_lowercase()
}

/// Natural, Finder-style name comparison: case-insensitive first, numeric runs
/// compared by value, then a case-sensitive tie-break for stability.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let a_lower: Vec<char> = a.to_lowercase().chars().collect();
    let b_lower: Vec<char> = b.to_lowercase().chars().collect();
    let mut i = 0usize;
    let mut j = 0usize;
    while i < a_lower.len() && j < b_lower.len() {
        let ca = a_lower[i];
        let cb = b_lower[j];
        if ca.is_ascii_digit() && cb.is_ascii_digit() {
            let si = i;
            let sj = j;
            while i < a_lower.len() && a_lower[i].is_ascii_digit() {
                i += 1;
            }
            while j < b_lower.len() && b_lower[j].is_ascii_digit() {
                j += 1;
            }
            let na: String = a_lower[si..i].iter().collect();
            let nb: String = b_lower[sj..j].iter().collect();
            let ta = na.trim_start_matches('0');
            let tb = nb.trim_start_matches('0');
            let ord = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
            if ord != Ordering::Equal {
                return ord;
            }
            let ord = na.len().cmp(&nb.len());
            if ord != Ordering::Equal {
                return ord;
            }
            continue;
        }
        let ord = ca.cmp(&cb);
        if ord != Ordering::Equal {
            return ord;
        }
        i += 1;
        j += 1;
    }
    let prefix_ord = a_lower.len().cmp(&b_lower.len());
    if prefix_ord != Ordering::Equal {
        return prefix_ord;
    }
    a.cmp(b)
}

pub fn has_extension(path: &Path, exts: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| exts.iter().any(|x| e.eq_ignore_ascii_case(x)))
        .unwrap_or(false)
}

/// True if anything exists at `path`, including a broken symlink.
pub fn lexists(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// Find a free path in `dir` for `name`, appending " 2", " 3", ... before the
/// extension when needed (Finder's Keep Both naming).
pub fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = split_ext(name);
    let mut n = 2u32;
    loop {
        let candidate = dir.join(format!("{stem} {n}{ext}"));
        if !candidate.exists() {
            return candidate;
        }
        n += 1;
        if n > 100_000 {
            return dir.join(format!("{stem} {}{ext}", now_unix()));
        }
    }
}

/// Shorten an abbreviated path for narrow headers: `~/Projects/…/views`.
pub fn shorten_path(path: &str, max_chars: usize) -> String {
    let chars: Vec<char> = path.chars().collect();
    if chars.len() <= max_chars {
        return path.to_string();
    }
    let sep = if path.contains('\\') { '\\' } else { '/' };
    let parts: Vec<&str> = path.split(sep).filter(|p| !p.is_empty()).collect();
    if parts.len() <= 2 {
        let keep = max_chars.saturating_sub(1);
        return format!("…{}", chars[chars.len() - keep..].iter().collect::<String>());
    }
    let first = parts[0];
    let last = parts[parts.len() - 1];
    let last_two = format!("{}/{}", parts[parts.len() - 2], last);
    if 1 + first.chars().count() + 2 + last_two.chars().count() <= max_chars {
        return format!("{first}/…/{last_two}");
    }
    let budget = max_chars.saturating_sub(2);
    let tail: String = last.chars().rev().take(budget).collect::<Vec<_>>().into_iter().rev().collect();
    format!("…/{tail}")
}

/// A measured fuzzy match with the matched character indices in the target.
#[derive(Clone, Debug, PartialEq)]
pub struct FuzzyMatch {
    pub score: i64,
    pub positions: Vec<usize>,
}

fn is_separator(c: char) -> bool {
    matches!(c, ' ' | '_' | '-' | '.' | '/' | '\\' | '(' | '[' | ',')
}

fn fuzzy_word(word: &str, target: &[char]) -> Option<(i64, Vec<usize>)> {
    let lowered: Vec<char> = target.iter().map(|c| c.to_lowercase().next().unwrap_or(*c)).collect();
    let w: Vec<char> = word.chars().flat_map(|c| c.to_lowercase()).collect();
    if w.is_empty() {
        return Some((0, Vec::new()));
    }
    // Exact substring match: strongest and yields contiguous highlights.
    let mut best_sub: Option<(i64, Vec<usize>)> = None;
    if w.len() <= lowered.len() {
        for start in 0..=(lowered.len() - w.len()) {
            if lowered[start..start + w.len()] == w[..] {
                let mut score = 90 - (start as i64).min(60);
                if start == 0 {
                    score += 30;
                } else if is_separator(target[start - 1]) {
                    score += 20;
                }
                let positions = (start..start + w.len()).collect();
                if best_sub.as_ref().map(|(s, _)| score > *s).unwrap_or(true) {
                    best_sub = Some((score, positions));
                }
            }
        }
    }
    if let Some(found) = best_sub {
        return Some(found);
    }
    // Subsequence match with boundary and adjacency bonuses.
    let mut positions = Vec::with_capacity(w.len());
    let mut wi = 0usize;
    let mut score = 0i64;
    let mut prev: Option<usize> = None;
    for (ti, tc) in lowered.iter().enumerate() {
        if wi >= w.len() {
            break;
        }
        if *tc == w[wi] {
            positions.push(ti);
            score += 8;
            if prev == Some(ti.wrapping_sub(1)) {
                score += 14;
            }
            if ti == 0 {
                score += 24;
            } else if is_separator(target[ti - 1]) {
                score += 16;
            }
            if let Some(p) = prev {
                if ti > p + 1 {
                    score -= (ti - p - 1).min(6) as i64;
                }
            }
            prev = Some(ti);
            wi += 1;
        }
    }
    if wi == w.len() {
        Some((score, positions))
    } else {
        None
    }
}

/// Word-aware subsequence match, case-insensitive. Every whitespace-separated
/// word in `query` must match `target` in order.
pub fn fuzzy_match(query: &str, target: &str) -> Option<FuzzyMatch> {
    let words: Vec<&str> = query.split_whitespace().collect();
    if words.is_empty() {
        return Some(FuzzyMatch { score: 0, positions: Vec::new() });
    }
    let chars: Vec<char> = target.chars().collect();
    let mut total = 0i64;
    let mut positions = Vec::new();
    for word in words {
        let (score, mut pos) = fuzzy_word(word, &chars)?;
        total += score;
        positions.append(&mut pos);
    }
    positions.sort_unstable();
    positions.dedup();
    Some(FuzzyMatch { score: total, positions })
}

/// True when `path` is inside (or equal to) `base`, component-wise.
pub fn path_within(path: &Path, base: &Path) -> bool {
    path.starts_with(base)
}

/// Make a name safe as a single path component (no separators or NUL).
pub fn valid_file_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains('\0')
        && !name.ends_with(' ')
}

/// Convert bytes to hex (lowercase) without pulling extra crates.
pub fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// Number of days in a local civil date helper used by search filters.
pub fn local_date_start_secs(year: i32, month: u32, day: u32) -> Option<u64> {
    let date = chrono::NaiveDate::from_ymd_opt(year, month, day)?;
    let naive = date.and_hms_opt(0, 0, 0)?;
    let local = Local.from_local_datetime(&naive).earliest()?;
    Some(local.timestamp().max(0) as u64)
}

pub fn local_today_start_secs() -> u64 {
    let now = Local::now();
    local_date_start_secs(now.year(), now.month(), now.day()).unwrap_or(0)
}

pub fn local_now_secs() -> u64 {
    Local::now().timestamp().max(0) as u64
}

pub fn format_duration_short(secs: f64) -> String {
    if secs < 1.0 {
        format!("{:.0} ms", secs * 1000.0)
    } else if secs < 60.0 {
        format!("{secs:.1} s")
    } else {
        format!("{}m {}s", (secs / 60.0) as u64, (secs % 60.0) as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_decimal_and_parseable() {
        assert_eq!(human_size(0), "0 bytes");
        assert_eq!(human_size(999), "999 bytes");
        assert_eq!(human_size(1000), "1.00 KB");
        assert_eq!(human_size(1_500_000), "1.50 MB");
        assert_eq!(human_size(123_000_000), "123 MB");
        assert_eq!(parse_size("500kb"), Some(500_000));
        assert_eq!(parse_size("1.5 MB"), Some(1_500_000));
        assert_eq!(parse_size("2 GiB"), Some(2 * 1024 * 1024 * 1024));
        assert_eq!(parse_size("nope"), None);
        assert_eq!(short_size(1_500_000), "1.50M");
    }

    #[test]
    fn natural_order_sorts_numbers_by_value() {
        let mut names = vec!["file10", "file2", "File1", "file02", "a", "B"];
        names.sort_by(|a, b| natural_cmp(a, b));
        // Numbers compare by value first; ties on value put fewer leading
        // zeros first (`file2` before `file02`).
        assert_eq!(names, vec!["a", "B", "File1", "file2", "file02", "file10"]);
    }

    #[test]
    fn split_extension_handles_dotfiles_and_multi_dots() {
        assert_eq!(split_ext("archive.tar.gz"), ("archive.tar", ".gz"));
        assert_eq!(split_ext(".bashrc"), (".bashrc", ""));
        assert_eq!(split_ext("README"), ("README", ""));
        assert_eq!(split_ext(".config.json"), (".config", ".json"));
    }

    #[test]
    fn fuzzy_prefers_prefix_and_substring() {
        let prefix = fuzzy_match("read", "README.md").unwrap();
        let middle = fuzzy_match("read", "thread.rs").unwrap();
        assert!(prefix.score > middle.score);
        assert_eq!(prefix.positions, vec![0, 1, 2, 3]);
        assert!(fuzzy_match("zzz", "README.md").is_none());

        let scattered = fuzzy_match("cargo", "Cargo.toml").unwrap();
        assert_eq!(scattered.positions.len(), 5);
        let words = fuzzy_match("car toml", "Cargo.toml").unwrap();
        assert!(words.positions.contains(&0));
    }

    #[test]
    fn unique_path_appends_before_extension() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(unique_path(dir.path(), "notes.txt"), dir.path().join("notes.txt"));
        std::fs::write(dir.path().join("notes.txt"), "a").unwrap();
        assert_eq!(unique_path(dir.path(), "notes.txt"), dir.path().join("notes 2.txt"));
        std::fs::write(dir.path().join("notes 2.txt"), "b").unwrap();
        assert_eq!(unique_path(dir.path(), "notes.txt"), dir.path().join("notes 3.txt"));
    }

    #[test]
    fn validates_file_names() {
        assert!(valid_file_name("photo.jpg"));
        assert!(!valid_file_name(""));
        assert!(!valid_file_name(".."));
        assert!(!valid_file_name("a/b"));
        assert!(!valid_file_name("bad\0name"));
    }

    #[test]
    fn modified_dates_are_friendly() {
        assert_eq!(format_modified(None), "—");
        let now = SystemTime::now();
        assert!(format_modified(Some(now)).starts_with("Today"));
        let two_days = now - Duration::from_secs(2 * 86_400);
        let formatted = format_modified(Some(two_days));
        assert!(!formatted.is_empty() && !formatted.starts_with("Today"));
    }

    #[test]
    fn shortens_long_paths() {
        let s = shorten_path("~/Projects/very/long/nested/path/views", 20);
        assert!(s.chars().count() <= 22);
        assert!(s.contains('…'));
        assert_eq!(shorten_path("~/short", 20), "~/short");
    }
}
