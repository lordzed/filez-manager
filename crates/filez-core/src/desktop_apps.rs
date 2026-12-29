//! Registered desktop applications for the Open With chooser.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use walkdir::WalkDir;

/// An application registered with the desktop.
#[derive(Clone, Debug)]
pub struct DesktopApp {
    /// Display name from the desktop entry.
    pub name: String,
    /// Icon theme name or absolute icon path from the desktop entry.
    pub icon: Option<String>,
    /// Desktop entry used to launch the application.
    pub entry: PathBuf,
    /// MIME types declared by the application.
    pub mime_types: Vec<String>,
}

fn application_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("XDG_DATA_HOME").filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|p| p.join(".local/share")));
    let mut dirs = Vec::new();
    if let Some(home) = home {
        dirs.push(home.join("applications"));
    }
    let system = std::env::var_os("XDG_DATA_DIRS").filter(|p| !p.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    dirs.extend(std::env::split_paths(&system).map(|p| p.join("applications")));
    dirs
}

fn parse_entry(entry: PathBuf, text: &str, include_no_display: bool) -> Option<DesktopApp> {
    let mut main = false;
    let mut name = None;
    let mut icon = None;
    let mut kind = "";
    let mut hidden = false;
    let mut no_display = false;
    let mut mime_types = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            main = line == "[Desktop Entry]";
        } else if main {
            if let Some((key, value)) = line.split_once('=') {
                match key {
                    "Name" => name = Some(value.to_owned()),
                    "Icon" if !value.is_empty() => icon = Some(value.to_owned()),
                    "Type" => kind = value,
                    "Hidden" => hidden = value.eq_ignore_ascii_case("true"),
                    "NoDisplay" => no_display = value.eq_ignore_ascii_case("true"),
                    "MimeType" => mime_types = value.split(';').filter(|s| !s.is_empty()).map(str::to_owned).collect(),
                    _ => {}
                }
            }
        }
    }
    if kind != "Application" || hidden || (no_display && !include_no_display) {
        return None;
    }
    Some(DesktopApp { name: name?, icon, entry, mime_types })
}

fn list_in(dirs: &[PathBuf]) -> Vec<DesktopApp> {
    let mut seen = HashSet::new();
    let mut apps = Vec::new();
    for root in dirs {
        for entry in WalkDir::new(root).follow_links(false).into_iter().filter_map(Result::ok) {
            let path = entry.path();
            if !path.is_file() || path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            let Some(id) = path.strip_prefix(root).ok().and_then(|p| p.to_str()) else { continue };
            // A user entry masks an entry with the same desktop ID, including Hidden entries.
            if !seen.insert(id.replace('/', "-")) {
                continue;
            }
            if let Ok(text) = fs::read_to_string(path) {
                if let Some(app) = parse_entry(path.to_owned(), &text, false) {
                    apps.push(app);
                }
            }
        }
    }
    apps.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.entry.cmp(&b.entry)));
    apps
}

/// List applications available in the user's desktop menu.
pub fn installed() -> Vec<DesktopApp> {
    list_in(&application_dirs())
}

/// Ask the desktop for the file's MIME type, when available.
pub fn file_mime(path: &Path) -> Option<String> {
    let path = std::path::absolute(path).ok()?;
    let output = Command::new("xdg-mime").arg("query").arg("filetype").arg(path).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let mime = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!mime.is_empty()).then_some(mime)
}


/// Resolve the desktop's current default application for a file.
pub fn default_for(path: &Path) -> Option<DesktopApp> {
    default_for_mime(&file_mime(path)?)
}

// GIO understands quoted Exec entries that some xdg-mime versions skip.
fn gio_default_id(output: &str) -> Option<String> {
    let line = output.lines().next()?;
    if !line.starts_with("Default application for ") {
        return None;
    }
    let id = line.split_once(": ")?.1.trim();
    (!id.is_empty()).then(|| id.to_owned())
}

fn default_id(mime: &str) -> Option<String> {
    match Command::new("gio").env("LC_ALL", "C").args(["mime", mime]).output() {
        Ok(output) => {
            if !output.status.success() {
                return None;
            }
            gio_default_id(&String::from_utf8_lossy(&output.stdout))
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            let output = Command::new("xdg-mime").args(["query", "default", mime]).output().ok()?;
            if !output.status.success() {
                return None;
            }
            let id = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            (!id.is_empty()).then_some(id)
        }
        Err(_) => None,
    }
}

/// Resolve the current desktop default for a MIME type.
pub fn default_for_mime(mime: &str) -> Option<DesktopApp> {
    let id = default_id(mime)?;
    for root in application_dirs() {
        for entry in WalkDir::new(&root).follow_links(false).into_iter().filter_map(Result::ok) {
            let path = entry.path();
            let Some(relative) = path.strip_prefix(&root).ok().and_then(|p| p.to_str()) else { continue };
            if relative.replace('/', "-") != id || !path.is_file() {
                continue;
            }
            // The first matching desktop ID takes precedence.
            let text = fs::read_to_string(path).ok()?;
            return parse_entry(path.to_owned(), &text, true);
        }
    }
    None
}

/// Return the desktop ID used by XDG for a registered application.
pub fn desktop_id(app: &DesktopApp) -> Option<String> {
    application_dirs().iter().find_map(|root| {
        app.entry.strip_prefix(root).ok()?.to_str().map(|id| id.replace('/', "-"))
    })
}

/// Set and verify the desktop default for a MIME type.
pub fn set_default(mime: &str, app: &DesktopApp) -> io::Result<()> {
    let id = desktop_id(app).ok_or_else(|| io::Error::other("Application is not registered"))?;
    let output = match Command::new("gio").args(["mime", mime, &id]).output() {
        Ok(output) => output,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            Command::new("xdg-mime").args(["default", &id, mime]).output()?
        }
        Err(err) => return Err(io::Error::new(err.kind(), format!("Could not set the default: {err}"))),
    };
    if !output.status.success() {
        return Err(io::Error::other(format!("Could not change the default: {}", String::from_utf8_lossy(&output.stderr).trim())));
    }
    if default_id(mime).as_deref() != Some(id.as_str()) {
        return Err(io::Error::other("The desktop did not confirm the new default"));
    }
    Ok(())
}

/// Open a file with the selected registered application.
pub fn open_with(app: &DesktopApp, path: &Path) -> io::Result<()> {
    let file = std::path::absolute(path)?;
    let output = Command::new("gio").arg("launch").arg(&app.entry).arg(file).output()
        .map_err(|err| io::Error::new(err.kind(), format!("Could not start the desktop launcher: {err}")))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("Could not open with {}: {}", app.name, String::from_utf8_lossy(&output.stderr).trim())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_gio_default_with_unicode_quotes() {
        assert_eq!(
            gio_default_id("Default application for “application/pdf”: viewer.desktop\nRegistered applications:\n"),
            Some("viewer.desktop".into())
        );
        assert_eq!(gio_default_id("No default application for application/pdf"), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn saves_quoted_desktop_entry_in_isolated_profile() {
        const CHILD: &str = "FILEZ_TEST_ASSOCIATION_CHILD";
        if let Some(root) = std::env::var_os(CHILD) {
            let entry = PathBuf::from(root).join("data/applications/test-viewer.desktop");
            let app = parse_entry(entry, "[Desktop Entry]\nType=Application\nName=Test Viewer\nExec=\"/usr/bin/true\" %f\nMimeType=application/pdf;\n", false).unwrap();
            set_default("application/pdf", &app).unwrap();
            assert_eq!(default_for_mime("application/pdf").unwrap().name, "Test Viewer");
            return;
        }
        if Command::new("gio").arg("version").output().is_err() {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let config = tmp.path().join("config");
        fs::create_dir_all(data.join("applications")).unwrap();
        fs::create_dir_all(&config).unwrap();
        fs::write(data.join("applications/test-viewer.desktop"),
            "[Desktop Entry]\nType=Application\nName=Test Viewer\nExec=\"/usr/bin/true\" %f\nMimeType=application/pdf;\n").unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "desktop_apps::tests::saves_quoted_desktop_entry_in_isolated_profile"])
            .env(CHILD, tmp.path())
            .env("XDG_DATA_HOME", data)
            .env("XDG_CONFIG_HOME", config)
            .env("XDG_DATA_DIRS", tmp.path().join("empty"))
            .env("XDG_CONFIG_DIRS", tmp.path().join("empty"))
            .status().unwrap();
        assert!(status.success());
    }

    #[test]
    fn reads_only_application_entry() {
        let app = parse_entry("viewer.desktop".into(), "[Desktop Entry]\nType=Application\nName=Viewer\nIcon=viewer-icon\nMimeType=application/pdf;\n[Desktop Action Edit]\nName=Other\n", false).unwrap();
        assert_eq!(app.name, "Viewer");
        assert_eq!(app.icon.as_deref(), Some("viewer-icon"));
        assert_eq!(app.mime_types, ["application/pdf"]);
    }

    #[test]
    fn hidden_user_entry_masks_system_entry() {
        let tmp = tempfile::tempdir().unwrap();
        let user = tmp.path().join("user");
        let system = tmp.path().join("system");
        fs::create_dir_all(&user).unwrap();
        fs::create_dir_all(&system).unwrap();
        fs::write(user.join("viewer.desktop"), "[Desktop Entry]\nHidden=true\n").unwrap();
        fs::write(system.join("viewer.desktop"), "[Desktop Entry]\nType=Application\nName=Viewer\n").unwrap();
        assert!(list_in(&[user, system]).is_empty());
    }
}
