//! Optional rclone-backed cloud mounts.
//!
//! FileZ stores only non-secret account metadata. rclone owns providers,
//! authentication, and credentials. Mounted remotes are then browsed using
//! the existing local PathBuf file operations.

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::process::{Child, Command, Stdio};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RcloneRemote {
    pub name: String,
    pub provider: Option<String>,
}

pub fn rclone_available() -> bool {
    Command::new("rclone")
        .arg("version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

pub fn configured_remotes() -> io::Result<Vec<RcloneRemote>> {
    let output = Command::new("rclone")
        .args(["listremotes", "--long"])
        .stdin(Stdio::null())
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(String::from_utf8_lossy(&output.stderr).trim().to_string()));
    }

    let mut remotes = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let name = parts.next().unwrap_or_default().trim_end_matches(':').to_string();
        let provider = parts.next().map(|s| s.trim().trim_matches(|c| c == '(' || c == ')').to_string());
        if !name.is_empty() {
            remotes.push(RcloneRemote { name, provider });
        }
    }
    remotes.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    Ok(remotes)
}

pub fn remotes_by_name() -> io::Result<HashMap<String, RcloneRemote>> {
    Ok(configured_remotes()?.into_iter().map(|r| (r.name.clone(), r)).collect())
}

#[derive(Debug)]
pub struct RcloneMountManager {
    mounts: HashMap<String, Child>,
}

impl Default for RcloneMountManager {
    fn default() -> Self {
        Self { mounts: HashMap::new() }
    }
}

impl RcloneMountManager {
    pub fn mount(&mut self, remote: &str, mount_point: &Path) -> io::Result<()> {
        let remote = remote.trim();
        if remote.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "Remote name is empty"));
        }
        std::fs::create_dir_all(mount_point)?;
        if self.mounts.contains_key(remote) {
            if mount_point.is_dir() {
                return Ok(());
            }
            self.disconnect(remote)?;
        }

        let child = Command::new("rclone")
            .arg("mount")
            .arg(format!("{remote}:"))
            .arg(mount_point)
            .arg("--vfs-cache-mode=full")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        self.mounts.insert(remote.to_string(), child);
        Ok(())
}

    pub fn disconnect(&mut self, remote: &str) -> io::Result<()> {
        if let Some(mut child) = self.mounts.remove(remote) {
            let _ = child.kill();
            let _ = child.wait();
        }
        Ok(())
    }

    pub fn prune_finished(&mut self) {
        let mut finished = Vec::new();
        for (remote, child) in &mut self.mounts {
            match child.try_wait() {
                Ok(Some(_)) => finished.push(remote.clone()),
                Ok(None) => {}
                Err(_) => {}
            }
        }
        for remote in finished {
            self.mounts.remove(&remote);
        }
    }

    pub fn is_mounted(&self, remote: &str) -> bool {
        self.mounts.contains_key(remote)
    }

    pub fn mounted_count(&self) -> usize {
        self.mounts.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mount_manager_rejects_empty_remote() {
        let dir = std::env::temp_dir().join("filez-cloud-empty-test");
        let mut manager = RcloneMountManager::default();
        assert_eq!(manager.mount("", &dir).unwrap_err().kind(), io::ErrorKind::InvalidInput);
    }
}
