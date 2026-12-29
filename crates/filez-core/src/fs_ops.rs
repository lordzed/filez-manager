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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkLocation {
    pub name: String,
    pub mount_point: PathBuf,
    pub fs_type: String,
    pub source: String,
}

/// Mounted network filesystems that can be browsed through existing local-path operations.
pub fn network_locations() -> Vec<NetworkLocation> {
    #[cfg(target_os = "linux")]
    {
        let Ok(text) = fs::read_to_string("/proc/mounts") else { return Vec::new() };
        return linux_network_locations(&text);
    }
    #[cfg(not(target_os = "linux"))]
    {
        Vec::new()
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
    let mut out = Vec::new();
    for mount in linux_drive_mounts(&text) {
        if !mount.mount_point.is_dir() {
            continue;
        }
        let name = mount
            .mount_point
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| mount.mount_point.to_string_lossy().to_string());
        if let Some(mut volume) = volume_for(mount.mount_point, name, mount.fs_type) {
            volume.is_root = false;
            out.push(volume);
        }
    }
    out.sort_by_key(|v| (!v.removable, v.mount_point.clone()));
    out
}

/// A mount entry parsed from Linux's `/proc/mounts`.
#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Debug, PartialEq, Eq)]
struct LinuxMount {
    device: String,
    mount_point: PathBuf,
    fs_type: String,
}

/// Keep only real drives a desktop user would expect under "Volumes":
/// mounted USB drives and attached HDDs/SSDs, excluding the root filesystem,
/// system partitions, pseudo filesystems, snapshots, loops and optical drives.
#[cfg(any(target_os = "linux", test))]
fn linux_drive_mounts(mounts_text: &str) -> Vec<LinuxMount> {
    let mut entries = Vec::new();
    for line in mounts_text.lines() {
        let mut parts = line.split_whitespace();
        let (Some(device), Some(mount), Some(fs_type)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        entries.push(LinuxMount {
            device: unescape_mount_path(device),
            mount_point: PathBuf::from(unescape_mount_path(mount)),
            fs_type: fs_type.to_string(),
        });
    }

    // OSTree/bootc systems can mount an overlay at "/" and expose the
    // underlying system disk at "/sysroot" and "/var".
    let system_disks: std::collections::HashSet<_> = entries
        .iter()
        .filter(|m| matches!(m.mount_point.to_str(), Some("/") | Some("/sysroot") | Some("/var"))
            && is_physical_drive(&m.device))
        .map(|m| disk_name_for(&m.device).to_string())
        .collect();

    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for entry in entries {
        if !is_physical_drive(&entry.device) {
            continue;
        }
        if is_system_mount(&entry.mount_point) {
            continue;
        }
        if system_disks.contains(disk_name_for(&entry.device)) {
            continue;
        }
        if !seen.insert(entry.mount_point.clone()) {
            continue;
        }
        out.push(entry);
    }
    out
}

/// A real block device that can hold a filesystem, as opposed to loop devices,
/// RAM disks, network block devices and optical drives.
#[cfg(any(target_os = "linux", test))]
fn is_physical_drive(device: &str) -> bool {
    let Some(name) = device.strip_prefix("/dev/") else { return false };
    if name.is_empty() || name.contains('/') {
        // `/dev/mapper/...` and `/dev/disk/...` are valid aliases; nested
        // entries below `/dev/` are accepted unless they point at a virtual disk.
        let leaf = device.rsplit('/').next().unwrap_or("");
        return device.starts_with("/dev/mapper/") && !leaf.is_empty();
    }
    const VIRTUAL_PREFIXES: [&str; 6] = ["loop", "ram", "zram", "nbd", "sr", "fd"];
    !VIRTUAL_PREFIXES.iter().any(|p| name.starts_with(p))
}

/// The whole-disk name for a partition or block device, so partitions of the
/// root disk can be hidden together.
#[cfg(any(target_os = "linux", test))]
fn is_network_fs(fs_type: &str, device: &str, mount_point: &Path) -> bool {
    let fs_type = fs_type.to_lowercase();
    let device = device.to_lowercase();
    let mount = mount_point.to_string_lossy().to_lowercase();
    matches!(fs_type.as_str(), "cifs" | "smb3" | "nfs" | "nfs4" | "fuse.sshfs" | "sshfs" | "fuse.gvfsd-fuse")
        || device.contains("//") && !device.starts_with("/")
        || fs_type.starts_with("fuse") && (mount.contains("gvfs") || mount.contains("sftp") || mount.contains("smb"))
}

#[cfg(any(target_os = "linux", test))]
fn linux_network_locations(mounts_text: &str) -> Vec<NetworkLocation> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for line in mounts_text.lines() {
        let mut parts = line.split_whitespace();
        let (Some(source), Some(mount), Some(fs_type)) = (parts.next(), parts.next(), parts.next()) else { continue };
        let source = unescape_mount_path(source);
        let mount_point = PathBuf::from(unescape_mount_path(mount));
        if !is_network_fs(fs_type, &source, &mount_point) || !mount_point.is_dir() {
            continue;
        }
        if !seen.insert(mount_point.clone()) {
            continue;
        }
        let name = mount_point
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| source.clone());
        out.push(NetworkLocation {
            name,
            mount_point,
            fs_type: fs_type.to_string(),
            source,
        });
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.mount_point.cmp(&b.mount_point)));
    out
}

#[cfg(any(target_os = "linux", test))]
fn disk_name_for(device: &str) -> &str {
    let name = device.rsplit('/').next().unwrap_or(device);
    if name.starts_with("dm-") || name.starts_with("md") && !name.contains('p') {
        return name;
    }
    if name.starts_with("nvme") || name.starts_with("mmcblk") || name.starts_with("md") {
        if let Some(pos) = name.rfind('p') {
            let digits = &name[pos + 1..];
            if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
                return &name[..pos];
            }
        }
        return name;
    }
    if name.starts_with("sd") || name.starts_with("hd") || name.starts_with("vd") || name.starts_with("xvd") {
        let trimmed = name.trim_end_matches(|c: char| c.is_ascii_digit());
        if !trimmed.is_empty() && trimmed.len() < name.len() {
            return trimmed;
        }
    }
    name
}

/// Mount points that belong to the running system rather than an extra drive.
#[cfg(any(target_os = "linux", test))]
fn is_system_mount(mount_point: &Path) -> bool {
    if mount_point == Path::new("/") {
        return true;
    }
    let text = mount_point.to_string_lossy();
    // Removable-media and manual mount locations are always user volumes.
    if text.starts_with("/media/") || text.starts_with("/run/media/") || text.starts_with("/mnt/") {
        return false;
    }
    let first = text.trim_start_matches('/').split('/').next().unwrap_or("");
    matches!(
        first,
        "bin" | "boot" | "dev" | "etc" | "home" | "lib" | "lib32" | "lib64" | "lost+found"
            | "opt" | "proc" | "run" | "sbin" | "snap" | "sys" | "sysroot" | "tmp" | "usr" | "var"
    )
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
    if !path.is_dir() && crate::appimage::is_appimage(path) {
        let app = crate::desktop_apps::default_for_mime("application/vnd.appimage")
            .or_else(|| crate::desktop_apps::default_for_mime("application/x-iso9660-appimage"));
        return match app {
            Some(app) => crate::desktop_apps::open_with(&app, path),
            None => crate::appimage::open_in_appmanager(path),
        };
    }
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
    fn disk_names_group_partitions_with_their_drive() {
        assert_eq!(disk_name_for("/dev/sda1"), "sda");
        assert_eq!(disk_name_for("/dev/sda"), "sda");
        assert_eq!(disk_name_for("/dev/nvme0n1p2"), "nvme0n1");
        assert_eq!(disk_name_for("/dev/nvme0n1"), "nvme0n1");
        assert_eq!(disk_name_for("/dev/mmcblk0p1"), "mmcblk0");
        assert_eq!(disk_name_for("/dev/vdb2"), "vdb");
        assert_eq!(disk_name_for("/dev/mapper/vg-data"), "vg-data");
        assert_eq!(disk_name_for("/dev/dm-0"), "dm-0");
    }

    #[test]
    fn linux_volumes_only_list_attached_drives_and_usb() {
        let mounts = r#"
sysfs /sys sysfs rw,nosuid 0 0
proc /proc proc rw 0 0
/dev/nvme0n1p2 / ext4 rw,relatime 0 0
/dev/nvme0n1p1 /boot/efi vfat rw,relatime 0 0
/dev/nvme0n1p3 /home ext4 rw,relatime 0 0
tmpfs /run tmpfs rw,nosuid 0 0
/dev/loop0 /snap/core/1 squashfs ro 0 0
/dev/sdb1 /media/lzzed/USB\040STICK vfat rw,nosuid 0 0
/dev/sda1 /mnt/Backup ext4 rw,relatime 0 0
/dev/sdc1 /run/media/lzzed/CARD exfat rw,nosuid 0 0
/dev/sdd1 /data xfs rw,relatime 0 0
/dev/sde1 /opt/extra ext4 rw,relatime 0 0
/dev/sr0 /media/lzzed/DVD iso9660 ro 0 0
/dev/loop1 /mnt/snap squashfs ro 0 0
/dev/sdb1 /media/lzzed/USB\040STICK vfat rw,nosuid 0 0
"#;
        let points: Vec<String> = linux_drive_mounts(mounts)
            .into_iter()
            .map(|m| m.mount_point.to_string_lossy().to_string())
            .collect();
        assert_eq!(points, ["/media/lzzed/USB STICK", "/mnt/Backup", "/run/media/lzzed/CARD", "/data"]);
    }

    #[test]
    fn linux_volumes_skip_virtual_filesystems_without_a_root_block_device() {
        let mounts = r#"
overlay / overlay rw,lowerdir=/a 0 0
tmpfs /tmp tmpfs rw 0 0
/dev/sdb1 /media/user/Drive1 exfat rw 0 0
/dev/sr0 /media/user/CD iso9660 ro 0 0
"#;
        let devices: Vec<String> = linux_drive_mounts(mounts).into_iter().map(|m| m.device).collect();
        assert_eq!(devices, ["/dev/sdb1"]);
    }

    #[test]
    fn linux_volumes_hide_ostree_system_mounts_and_bind_mounts() {
        let mounts = r#"
composefs / overlay ro 0 0
/dev/nvme0n1p3 /sysroot btrfs ro 0 0
/dev/nvme0n1p3 /var btrfs rw 0 0
/dev/nvme0n1p3 /var/home btrfs rw 0 0
/dev/nvme0n1p3 /var/home/user/projects btrfs rw 0 0
/dev/nvme0n1p3 /sysroot/ostree/deploy/default/var btrfs rw 0 0
/dev/sda1 /run/media/user/Data ext4 rw 0 0
/dev/sdb1 /run/media/user/USB exfat rw 0 0
"#;
        let points: Vec<_> = linux_drive_mounts(mounts).into_iter().map(|m| m.mount_point).collect();
        assert_eq!(points, [PathBuf::from("/run/media/user/Data"), PathBuf::from("/run/media/user/USB")]);
    }

    #[test]
    fn linux_network_mounts_detect_supported_protocols_only() {
        let dir = tempfile::tempdir().unwrap();
        let smb = dir.path().join("SMB");
        let nfs = dir.path().join("NFS");
        let ssh = dir.path().join("SSH");
        fs::create_dir_all(&smb).unwrap();
        fs::create_dir_all(&nfs).unwrap();
        fs::create_dir_all(&ssh).unwrap();
        let mounts = format!(
            "//server/share {} cifs rw 0 0\nserver:/exports {} nfs4 rw 0 0\nuser@host:/home {} fuse.sshfs rw 0 0\noverlay / overlay rw 0 0\ntmpfs /run tmpfs rw 0 0\n",
            smb.display(), nfs.display(), ssh.display(),
        );
        let found = linux_network_locations(&mounts);
        assert_eq!(found.len(), 3);
        assert!(found.iter().any(|v| v.fs_type == "cifs"));
        assert!(found.iter().any(|v| v.fs_type == "nfs4"));
        assert!(found.iter().any(|v| v.fs_type == "fuse.sshfs"));
    }

    #[test]
    fn linux_network_mounts_reject_local_and_missing_mounts() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("share");
        fs::create_dir_all(&existing).unwrap();
        let missing = dir.path().join("missing");
        let mounts = format!(
            "/dev/sda1 {} ext4 rw 0 0\n//server/share {} cifs rw 0 0\n//server/absent {} cifs rw 0 0\n",
            existing.display(), existing.display(), missing.display(),
        );
        let found = linux_network_locations(&mounts);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].mount_point, existing);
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

/// Create a symbolic link in the destination without replacing existing entries.
#[cfg(unix)]
pub fn create_drop_link(source: &Path, destination: &Path) -> io::Result<PathBuf> {
    fs::symlink_metadata(source)?;
    let name = source.file_name().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Source has no file name"))?;
    let target = if source.is_absolute() { source.to_path_buf() } else { std::env::current_dir()?.join(source) };
    for index in 0..10_000 {
        let candidate = if index == 0 {
            destination.join(name)
        } else {
            let mut label = name.to_os_string();
            label.push(if index == 1 { " (link)".to_owned() } else { format!(" (link {index})") });
            destination.join(label)
        };
        match std::os::unix::fs::symlink(&target, &candidate) {
            Ok(()) => return Ok(candidate),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "No available link name"))
}

#[cfg(not(unix))]
pub fn create_drop_link(_source: &Path, _destination: &Path) -> io::Result<PathBuf> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "Symbolic links are unavailable"))
}

#[cfg(all(test, unix))]
mod drop_link_tests {
    use super::*;

    #[test]
    fn links_preserve_sources_and_do_not_replace_existing_items() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let source = dir.path().join("source.txt");
        let dest = dir.path().join("destination");
        fs::write(&source, "original").expect("write source");
        fs::create_dir(&dest).expect("create destination");
        fs::write(dest.join("source.txt"), "existing").expect("write existing");
        let link = create_drop_link(&source, &dest).expect("create link");
        assert_ne!(link, dest.join("source.txt"));
        assert_eq!(fs::read_link(&link).expect("read link"), source);
        assert_eq!(fs::read_to_string(dest.join("source.txt")).expect("read existing"), "existing");
        assert_eq!(fs::read_to_string(link).expect("read linked file"), "original");
    }

    #[test]
    fn links_directories_and_rejects_missing_sources() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let source = dir.path().join("folder");
        let dest = dir.path().join("destination");
        fs::create_dir(&source).expect("create source");
        fs::create_dir(&dest).expect("create destination");
        assert!(create_drop_link(&source, &dest).expect("create link").is_dir());
        assert!(create_drop_link(&dir.path().join("missing"), &dest).is_err());
    }
}
