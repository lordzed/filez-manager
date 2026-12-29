//! Open AppImages in the registered AppManager desktop application.

use std::collections::HashSet;
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Whether the path has an AppImage extension, ignoring case.
pub fn is_appimage(path: &Path) -> bool {
    path.extension().and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("appimage"))
}

fn application_dirs() -> Vec<PathBuf> {
    let home = env::var_os("XDG_DATA_HOME").filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|p| p.join(".local/share")));
    let mut dirs = Vec::new();
    if let Some(home) = home {
        dirs.push(home.join("applications"));
    }
    let system = env::var_os("XDG_DATA_DIRS").filter(|p| !p.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    dirs.extend(env::split_paths(&system).map(|p| p.join("applications")));
    dirs
}

fn is_appmanager_entry(text: &str) -> bool {
    let mut main = false;
    let mut name = "";
    let mut kind = "";
    let mut hidden = false;
    let mut appimage = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            main = line == "[Desktop Entry]";
        } else if main {
            if let Some((key, value)) = line.split_once('=') {
                match key {
                    "Name" => name = value,
                    "Type" => kind = value,
                    "Hidden" => hidden = value.eq_ignore_ascii_case("true"),
                    "MimeType" => appimage = value.split(';').any(|mime| {
                        matches!(mime, "application/vnd.appimage" | "application/x-iso9660-appimage")
                    }),
                    _ => {}
                }
            }
        }
    }
    name.replace(' ', "").eq_ignore_ascii_case("appmanager")
        && kind == "Application" && !hidden && appimage
}

fn find_appmanager_in(dirs: &[PathBuf]) -> Option<PathBuf> {
    let mut seen = HashSet::new();
    for dir in dirs {
        let Ok(directory) = fs::read_dir(dir) else { continue };
        let mut entries: Vec<_> = directory.filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("desktop"))
            .collect();
        entries.sort();
        for path in entries {
            let Some(id) = path.file_name() else { continue };
            if !seen.insert(id.to_owned()) {
                continue;
            }
            if let Ok(text) = fs::read_to_string(&path) {
                if is_appmanager_entry(&text) {
                    return Some(path);
                }
            }
        }
    }
    None
}

/// Open an AppImage as a document in the registered AppManager application.
///
/// The desktop entry supplies the application invocation. The AppImage is
/// passed as a file argument and is never executed by FileZ.
pub fn open_in_appmanager(path: &Path) -> io::Result<()> {
    let desktop = find_appmanager_in(&application_dirs()).ok_or_else(|| {
        io::Error::new(io::ErrorKind::NotFound, "AppManager is not registered for AppImage files")
    })?;
    let file = std::path::absolute(path)?;
    let output = Command::new("gio").arg("launch").arg(&desktop).arg(&file).output()
        .map_err(|err| io::Error::new(err.kind(), format!("Could not launch AppManager through gio: {err}")))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("AppManager could not open the file: {}", String::from_utf8_lossy(&output.stderr).trim())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_appimage_extensions() {
        assert!(is_appimage(Path::new("Example.AppImage")));
        assert!(is_appimage(Path::new("example.appimage")));
        assert!(!is_appimage(Path::new("example.appimage.txt")));
    }

    #[test]
    fn resolves_registered_appmanager_and_respects_user_overrides() {
        let tmp = tempfile::tempdir().unwrap();
        let user = tmp.path().join("user");
        let system = tmp.path().join("system");
        fs::create_dir_all(&user).unwrap();
        fs::create_dir_all(&system).unwrap();
        let entry = "[Desktop Entry]\nType=Application\nName=AppManager\nMimeType=application/vnd.appimage;\n";
        fs::write(system.join("manager.desktop"), entry).unwrap();
        assert_eq!(find_appmanager_in(&[user.clone(), system.clone()]), Some(system.join("manager.desktop")));
        fs::write(user.join("manager.desktop"), "[Desktop Entry]\nHidden=true\n").unwrap();
        assert_eq!(find_appmanager_in(&[user, system]), None);
    }

    #[test]
    fn ignores_desktop_actions_and_unrelated_apps() {
        assert!(!is_appmanager_entry("[Desktop Entry]\nType=Application\nName=Viewer\n[Desktop Action Other]\nName=AppManager\nMimeType=application/vnd.appimage;\n"));
        assert!(!is_appmanager_entry("[Desktop Entry]\nType=Application\nName=AppManager\nMimeType=text/plain;\n"));
    }
}
