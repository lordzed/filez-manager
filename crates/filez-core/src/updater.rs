//! AppImage update checks against GitLab Releases.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

const PROJECT_RELEASES_API: &str = "https://gitlab.com/api/v4/projects/90760910/releases";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateInfo {
    pub current: String,
    pub latest: String,
    pub appimage_url: String,
    pub release_url: String,
}

fn parse_numbers(version: &str) -> Option<(u64, u64, u64)> {
    let version = version.trim().trim_start_matches('v');
    let mut parts = version.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.split('-').next()?.parse().ok()?;
    Some((major, minor, patch))
}

pub fn is_newer(current: &str, latest: &str) -> bool {
    match (parse_numbers(current), parse_numbers(latest)) {
        (Some(a), Some(b)) => b > a,
        _ => latest.trim() != current.trim(),
    }
}

pub fn check_for_update(current: &str) -> Result<Option<UpdateInfo>, String> {
    let mut response = ureq::get(PROJECT_RELEASES_API)
        .header("User-Agent", "FileZ-Manager-Updater")
        .call()
        .map_err(|e| format!("Couldn’t check GitLab releases: {e}"))?;
    let mut body = String::new();
    response
        .body_mut()
        .as_reader()
        .read_to_string(&mut body)
        .map_err(|e| format!("Couldn’t read release response: {e}"))?;
    let releases: serde_json::Value = serde_json::from_str(&body)
        .map_err(|e| format!("Couldn’t parse GitLab releases: {e}"))?;
    let release = releases
        .as_array()
        .and_then(|items| {
            items.iter().find(|item| {
                !item.get("upcoming_release").and_then(|v| v.as_bool()).unwrap_or(false)
                    && item.get("tag_name").and_then(|v| v.as_str()).is_some()
            })
        })
        .ok_or_else(|| "No published GitLab release was found".to_string())?;

    let latest = release.get("tag_name").and_then(|v| v.as_str()).unwrap_or_default().to_string();
    if !is_newer(current, &latest) {
        return Ok(None);
    }

    let assets = release
        .get("assets")
        .and_then(|v| v.get("links"))
        .and_then(|v| v.as_array())
        .ok_or_else(|| "Release has no downloadable assets".to_string())?;
    let appimage_url = assets
        .iter()
        .filter_map(|link| link.get("direct_asset_url").and_then(|v| v.as_str()).or_else(|| link.get("url").and_then(|v| v.as_str())))
        .find(|url| url.contains(".AppImage") || url.ends_with(".AppImage"))
        .ok_or_else(|| "The latest release has no AppImage asset".to_string())?;

    let release_url = release
        .get("_links")
        .and_then(|v| v.get("self"))
        .and_then(|v| v.as_str())
        .unwrap_or("https://gitlab.com/lzzed07/filez-manager/-/releases")
        .to_string();

    Ok(Some(UpdateInfo { current: current.to_string(), latest, appimage_url: appimage_url.to_string(), release_url }))
}

pub fn download_appimage(info: &UpdateInfo, destination: &Path) -> Result<(), String> {
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Couldn’t prepare update folder: {e}"))?;
    }
    let mut response = ureq::get(&info.appimage_url)
        .header("User-Agent", "FileZ-Manager-Updater")
        .call()
        .map_err(|e| format!("Couldn’t download AppImage: {e}"))?;
    let mut file = fs::File::create(destination)
        .map_err(|e| format!("Couldn’t create downloaded AppImage: {e}"))?;
    let mut reader = response.body_mut().as_reader();
    std::io::copy(&mut reader, &mut file)
        .map_err(|e| format!("Couldn’t download AppImage: {e}"))?;
    file.sync_all().map_err(|e| format!("Couldn’t finalize AppImage: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(destination).map_err(|e| format!("Couldn’t inspect AppImage: {e}"))?.permissions();
        perms.set_mode(0o755);
        fs::set_permissions(destination, perms).map_err(|e| format!("Couldn’t mark AppImage executable: {e}"))?;
    }
    Ok(())
}

pub fn running_appimage() -> Option<PathBuf> {
    std::env::var_os("APPIMAGE").map(PathBuf::from).filter(|p| p.is_file())
}

pub fn replace_running_appimage(info: &UpdateInfo) -> Result<PathBuf, String> {
    let running = running_appimage().ok_or_else(|| "Automatic replacement is only available when running as an AppImage".to_string())?;
    let cache = dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("filez-manager");
    let downloaded = cache.join(format!("filez-manager-{}.AppImage", info.latest));
    download_appimage(info, &downloaded)?;

    let backup = running.with_extension("AppImage.backup");
    if backup.exists() {
        // A stale backup from an interrupted update is safe to discard.
        let _ = fs::remove_file(&backup);
    }
    fs::rename(&running, &backup).map_err(|e| format!("Couldn’t stage the running AppImage: {e}"))?;
    if let Err(error) = fs::copy(&downloaded, &running) {
        // Best-effort rollback; the original copy error is the actionable failure.
        let _ = fs::rename(&backup, &running);
        return Err(format!("Couldn’t replace AppImage: {error}"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&running).map_err(|e| format!("Couldn’t inspect replacement: {e}"))?.permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&running, perms).map_err(|e| format!("Couldn’t mark replacement executable: {e}"))?;
    }
    // Cleanup failures do not invalidate the completed replacement.
    let _ = fs::remove_file(&backup);
    let _ = fs::remove_file(&downloaded);
    Ok(running)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_semantic_versions() {
        assert!(is_newer("0.1.2", "0.1.3"));
        assert!(is_newer("v0.1.9", "v0.2.0"));
        assert!(!is_newer("0.2.0", "0.1.9"));
        assert!(!is_newer("0.1.3", "0.1.3"));
    }
}
