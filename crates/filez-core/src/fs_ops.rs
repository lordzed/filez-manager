//! Places, volumes, directory mutations and desktop integration helpers.

use crate::util::valid_file_name;
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub id: &'static str,
    pub label: String,
    pub path: PathBuf,
    pub icon: &'static str,
}

/// Standard user folders that exist on this machine.
pub fn places() -> Vec<Place> {
    let mut out: Vec<Place> = Vec::new();
    let mut add = |id: &'static str, label: &str, icon: &'static str, path: Option<PathBuf>| {
        if let Some(path) = path {
            if path.is_dir() && !out.iter().any(|p| p.path == path) {
                out.push(Place { id, label: label.to_string(), path, icon });
            }
        }
    };
    add("home", "Home", "home", dirs::home_dir());
    add("desktop", "Desktop", "desktop", dirs::desktop_dir());
    add("documents", "Documents", "documents", dirs::document_dir());
    add("downloads", "Downloads", "downloads", dirs::download_dir());
    add("music", "Music", "music", dirs::audio_dir());
    add("pictures", "Pictures", "pictures", dirs::picture_dir());
    add("videos", "Videos", "videos", dirs::video_dir());
    add("public", "Public", "folder", dirs::public_dir());
    out
}

/// Parse an XDG `user-dirs.dirs` file. Returns keys such as `DESKTOP` mapped
/// to absolute paths; `$HOME` expansion and quoted values are supported.
pub fn parse_user_dirs(content: &str, home: &Path) -> HashMap<String, PathBuf> {
    let mut out = HashMap::new();
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        let key = key.trim().strip_prefix("XDG_").unwrap_or(key.trim());
        let Some(key) = key.strip_suffix("_DIR") else { continue };
        let value = value.trim().trim_matches('"');
        if value.is_empty() {
            continue;
        }
        let path = if let Some(rest) = value.strip_prefix("$HOME") {
            home.join(rest.strip_prefix('/').unwrap_or(rest))
        } else if let Some(rest) = value.strip_prefix("${HOME}") {
            home.join(rest.strip_prefix('/').unwrap_or(rest))
        } else if value.starts_with('/') {
            PathBuf::from(value)
        } else {
            continue;
        };
        out.insert(key.to_string(), path);
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Volume {
    pub name: String,
    pub mount_point: PathBuf,
    pub fs_type: String,
    pub total: u64,
    pub available: u64,
    pub removable: bool,
    pub is_root: bool,
}

impl Volume {
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.available)
    }
}

/// Mounted filesystems the user can browse, with free space.
pub fn volumes() -> Vec<Volume> {
    #[cfg(target_os = "linux")]
    {
        linux_volumes()
    }
    #[cfg(not(target_os = "linux"))]
    {
        fallback_volumes()
    }
}

fn volume_for(mount_point: PathBuf, name: String, fs_type: String) -> Option<Volume> {
    let total = fs2::total_space(&mount_point).ok()?;
    if total == 0 {
        return None;
    }
    let available = fs2::available_space(&mount_point).ok()?;
    let display = mount_point.to_string_lossy().to_string();
    let removable = display.starts_with("/media/")
        || display.starts_with("/run/media/")
        || display.starts_with("/mnt/");
    let is_root = mount_point == Path::new("/") || mount_point.parent().is_none();
    Some(Volume { name, mount_point, fs_type, total, available, removable, is_root })
}

#[cfg(not(target_os = "linux"))]
fn fallback_volumes() -> Vec<Volume> {
    if let Some(home) = dirs::home_dir() {
        let root = home.ancestors().last().map(|p| p.to_path_buf());
        if let Some(root) = root {
            let root = root.to_path_buf();
            return volume_for(root.clone(), "Filesystem".into(), String::new()).into_iter().collect();
        }
    }
    Vec::new()
}

#[cfg(target_os = "linux")]
fn linux_volumes() -> Vec<Volume> {
    let Ok(text) = fs::read_to_string("/proc/mounts") else { return Vec::new() };
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(device) = parts.next() else { continue };
        let Some(mount) = parts.next() else { continue };
        let Some(fs_type) = parts.next() else { continue };
        let mount_point = PathBuf::from(unescape_mount_path(mount));
        if !mount_point.is_dir() {
            continue;
        }
        let pseudo = matches!(
            fs_type,
            "proc" | "sysfs" | "devtmpfs" | "devpts" | "cgroup" | "cgroup2" | "pstore"
                | "securityfs" | "debugfs" | "tracefs" | "mqueue" | "hugetlbfs" | "configfs"
                | "fusectl" | "bpf" | "autofs" | "rpc_pipefs" | "nsfs" | "efivarfs"
                | "binfmt_misc" | "fuse.gvfsd-fuse" | "fuse.portal" | "overlay" | "squashfs"
        );
        if pseudo || device == "tmpfs" || device == "devtmpfs" || fs_type == "tmpfs" {
            continue;
        }
        let mp = mount_point.to_string_lossy().to_string();
        if mp.starts_with("/snap/") || mp.starts_with("/var/lib/docker") || mp.starts_with("/var/snap") {
            continue;
        }
        if !seen.insert(mp.clone()) {
            continue;
        }
        let is_root = mp == "/";
        let name = if is_root {
            "Filesystem".to_string()
        } else {
            mount_point
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| mp.clone())
        };
        if let Some(v) = volume_for(mount_point, name, fs_type.to_string()) {
            out.push(v);
        }
    }
    out.sort_by_key(|v| (!v.is_root, !v.removable, v.mount_point.clone()));
    out
}

/// `/proc/mounts` escapes spaces and other characters as octal sequences.
pub fn unescape_mount_path(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 3 < bytes.len() {
            let octal = &raw[i + 1..i + 4];
            if let Ok(value) = u8::from_str_radix(octal, 8) {
                out.push(value);
                i += 4;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Create a new folder inside `parent`, returning its path.
pub fn create_folder(parent: &Path, name: &str) -> io::Result<PathBuf> {
    let name = name.trim();
    if !valid_file_name(name) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Enter a valid folder name"));
    }
    let target = parent.join(name);
    if target.exists() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("“{name}” already exists")));
    }
    fs::create_dir(&target)?;
    Ok(target)
}

/// Create a new empty file inside `parent`, returning its path.
pub fn create_file(parent: &Path, name: &str) -> io::Result<PathBuf> {
    let name = name.trim();
    if !valid_file_name(name) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Enter a valid file name"));
    }
    let target = parent.join(name);
    if target.exists() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("“{name}” already exists")));
    }
    fs::OpenOptions::new().write(true).create_new(true).open(&target)?;
    Ok(target)
}

pub fn free_space(path: &Path) -> Option<u64> {
    fs2::available_space(path).ok()
}

/// Open a file or folder with the desktop's default handler.
pub fn open_path(path: &Path) -> io::Result<()> {
    open::that_detached(path).map_err(|e| io::Error::other(e.to_string()))
}

pub fn delete_permanently(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.is_dir() && !meta.file_type().is_symlink() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

/// Spawn a terminal in `dir`. `available` decides which programs to try based
/// on PATH lookup; tests can pass a fake.
pub fn spawn_terminal_in(dir: &Path) -> io::Result<()> {
    spawn_terminal_with(dir, |program| which(program).is_some())
}

fn which(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(program);
        if candidate.is_file() {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            let exe = dir.join(format!("{program}.exe"));
            if exe.is_file() {
                return Some(exe);
            }
        }
    }
    None
}

fn terminal_candidates(dir: &Path) -> Vec<(String, Vec<String>)> {
    let dir_s = dir.to_string_lossy().to_string();
    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    if let Ok(term) = std::env::var("TERMINAL") {
        let term = term.trim();
        if !term.is_empty() {
            out.push((term.to_string(), Vec::new()));
        }
    }
    #[cfg(target_os = "linux")]
    {
        out.push(("x-terminal-emulator".into(), Vec::new()));
        out.push(("ptyxis".into(), vec![format!("--working-directory={dir_s}")]));
        out.push(("gnome-terminal".into(), vec![format!("--working-directory={dir_s}")]));
        out.push(("konsole".into(), vec!["--workdir".into(), dir_s.clone()]));
        out.push(("xfce4-terminal".into(), vec![format!("--working-directory={dir_s}")]));
        out.push(("kitty".into(), vec!["--directory".into(), dir_s.clone()]));
        out.push(("alacritty".into(), vec!["--working-directory".into(), dir_s.clone()]));
        out.push(("wezterm".into(), vec!["start".into(), "--cwd".into(), dir_s.clone()]));
        out.push(("foot".into(), vec!["--working-directory".into(), dir_s.clone()]));
        out.push(("xterm".into(), Vec::new()));
    }
    #[cfg(target_os = "macos")]
    {
        out.push(("open".into(), vec!["-a".into(), "Terminal".into(), dir_s.clone()]));
    }
    #[cfg(windows)]
    {
        out.push(("wt".into(), vec!["-d".into(), dir_s.clone()]));
        out.push(("cmd".into(), vec!["/C".into(), "start".into(), "cmd".into(), "/K".into(), format!("cd /d {dir_s}")]));
    }
    out
}

pub fn spawn_terminal_with(dir: &Path, available: impl Fn(&str) -> bool) -> io::Result<()> {
    let candidate = terminal_candidates(dir).into_iter().find(|(program, _)| available(program));
    let Some((program, args)) = candidate else {
        return Err(io::Error::new(io::ErrorKind::NotFound, "No terminal emulator found. Set $TERMINAL to your preferred terminal."));
    };
    let mut cmd = Command::new(&program);
    cmd.args(&args);
    // x-terminal-emulator and xterm use `-e` for commands, but when no command
    // is given they simply open an interactive shell in the current directory.
    cmd.current_dir(dir);
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    cmd.spawn().map(|_| ()).map_err(|e| io::Error::other(format!("Could not start {program}: {e}")))
}

pub fn open_in_editor(dir: &Path, file: &Path) -> io::Result<()> {
    let editor = std::env::var("VISUAL").or_else(|_| std::env::var("EDITOR")).unwrap_or_else(|_| "xdg-open".into());
    let mut parts = editor.split_whitespace();
    let Some(program) = parts.next() else {
        return open_path(file);
    };
    Command::new(program)
        .args(parts)
        .arg(file)
        .current_dir(dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| io::Error::other(format!("Could not start {program}: {e}")))
}

/// The location of the shared trash directory, honoring `$XDG_DATA_HOME`.
pub fn default_trash_root() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("FileZ Manager").join("Trash")
    }
    #[cfg(not(target_os = "macos"))]
    {
        dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("Trash")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_xdg_user_dirs() {
        let home = Path::new("/home/sam");
        let content = r#"
# comment
XDG_DESKTOP_DIR="$HOME/Desktop"
XDG_DOWNLOAD_DIR="/data/Downloads"
XDG_TEMPLATES_DIR="$HOME"
XDG_BAD="/relative"
"#;
        let parsed = parse_user_dirs(content, home);
        assert_eq!(parsed.get("DESKTOP"), Some(&PathBuf::from("/home/sam/Desktop")));
        assert_eq!(parsed.get("DOWNLOAD"), Some(&PathBuf::from("/data/Downloads")));
        assert_eq!(parsed.get("TEMPLATES"), Some(&PathBuf::from("/home/sam")));
        assert!(!parsed.contains_key("BAD"));
    }

    #[test]
    fn unescapes_mount_paths() {
        assert_eq!(unescape_mount_path("/media/My\\040Disk"), "/media/My Disk");
        assert_eq!(unescape_mount_path("/mnt/plain"), "/mnt/plain");
    }

    #[test]
    fn creates_folders_and_files_safely() {
        let dir = tempfile::tempdir().unwrap();
        let folder = create_folder(dir.path(), "New Folder").unwrap();
        assert!(folder.is_dir());
        assert!(create_folder(dir.path(), "New Folder").is_err());
        assert!(create_folder(dir.path(), "bad/name").is_err());
        assert!(create_folder(dir.path(), "..").is_err());
        let file = create_file(dir.path(), "notes.txt").unwrap();
        assert!(file.is_file());
        assert!(create_file(dir.path(), "notes.txt").is_err());
        assert!(create_file(dir.path(), "").is_err());
    }

    #[test]
    fn places_are_unique_and_exist() {
        for place in places() {
            assert!(place.path.is_dir(), "{:?}", place.path);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn lists_terminal_candidates_and_reports_when_none_found() {
        let dir = tempfile::tempdir().unwrap();
        let candidates = terminal_candidates(dir.path());
        assert!(candidates.iter().any(|(p, _)| p == "xterm"));
        let err = spawn_terminal_with(dir.path(), |_| false).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }
}
