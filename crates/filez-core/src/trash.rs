//! Freedesktop.org-compliant trash: `files/`, `info/` and `.trashinfo` records.
//! Works on any platform given a trash root, which keeps it fully testable.

use crate::fs_ops::delete_permanently;
use crate::model::FileEntry;
use crate::util::{format_iso_time, split_ext, unique_path};
use chrono::{Local, NaiveDateTime, TimeZone};
use percent_encoding::{percent_decode_str, utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Encode everything except RFC 3986 unreserved characters and `/`, so
/// `.trashinfo` records stay readable while remaining valid URLs.
const PATH_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'/')
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrashItem {
    pub id: String,
    pub original_path: PathBuf,
    pub name: String,
    pub trashed_path: PathBuf,
    pub deleted_at: SystemTime,
    pub is_dir: bool,
    pub size: u64,
}

#[derive(Clone, Debug)]
pub struct TrashStore {
    root: PathBuf,
}

impl TrashStore {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn default_store() -> Self {
        Self::new(crate::fs_ops::default_trash_root())
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn files_dir(&self) -> PathBuf {
        self.root.join("files")
    }

    pub fn info_dir(&self) -> PathBuf {
        self.root.join("info")
    }

    fn ensure(&self) -> io::Result<()> {
        fs::create_dir_all(self.files_dir())?;
        fs::create_dir_all(self.info_dir())?;
        Ok(())
    }

    fn info_path(&self, id: &str) -> PathBuf {
        self.info_dir().join(format!("{id}.trashinfo"))
    }

    /// Move a file or folder into the trash and write its `.trashinfo`.
    pub fn trash(&self, path: &Path) -> io::Result<TrashItem> {
        let meta = fs::symlink_metadata(path)?;
        let absolute = absolutize(path)?;
        self.ensure()?;

        let mut candidate = absolute
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Cannot trash the root directory"))?;
        let (stem, ext) = split_ext(&candidate).to_owned_pair();
        let mut counter = 2u32;
        while self.files_dir().join(&candidate).exists() || self.info_path(&candidate).exists() {
            candidate = format!("{stem}.{counter}{ext}");
            counter += 1;
            if counter > 100_000 {
                return Err(io::Error::other("Too many items with that name in the trash"));
            }
        }
        let id = candidate;
        let trashed_path = self.files_dir().join(&id);
        let info_path = self.info_path(&id);
        // `.trashinfo` stores whole seconds, so round now down to match what
        // `list()` will read back.
        let now = crate::util::from_unix_secs(crate::util::now_unix());

        let info = format!(
            "[Trash Info]\nPath={}\nDeletionDate={}\n",
            utf8_percent_encode(&absolute.to_string_lossy(), PATH_ENCODE_SET),
            format_iso_time(now)
        );
        // Write the info file first (atomically), so a crash can't leave a
        // trashed file with no record of where it came from.
        let tmp = self.info_dir().join(format!(".{id}.trashinfo.tmp"));
        fs::write(&tmp, info.as_bytes())?;
        fs::rename(&tmp, &info_path)?;

        let moved = match fs::rename(path, &trashed_path) {
            Ok(()) => Ok(()),
            Err(rename_err) => match copy_tree(path, &trashed_path) {
                Ok(()) => match delete_permanently(path) {
                    Ok(()) => Ok(()),
                    Err(remove_err) => {
                        let _ = delete_permanently(&trashed_path);
                        Err(remove_err)
                    }
                },
                Err(_) => Err(rename_err),
            },
        };
        if let Err(err) = moved {
            let _ = fs::remove_file(&info_path);
            return Err(err);
        }

        // Measure the folder where it now lives (the original path is gone).
        let size = if meta.is_dir() { crate::sizes::dir_size(&trashed_path) } else { meta.len() };
        Ok(TrashItem {
            id,
            size,
            original_path: absolute,
            name: trashed_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            trashed_path,
            deleted_at: now,
            is_dir: meta.is_dir(),
        })
    }

    fn read_record(&self, info_path: &Path) -> Option<(String, PathBuf, SystemTime)> {
        let id = info_path.file_name()?.to_string_lossy().strip_suffix(".trashinfo")?.to_string();
        let text = fs::read_to_string(info_path).ok()?;
        let mut lines = text.lines();
        if lines.next()?.trim() != "[Trash Info]" {
            return None;
        }
        let mut original: Option<PathBuf> = None;
        let mut deleted_at: Option<SystemTime> = None;
        for line in lines {
            if let Some(value) = line.strip_prefix("Path=") {
                let decoded = percent_decode_str(value).decode_utf8_lossy();
                let p = PathBuf::from(decoded.as_ref());
                if p.is_absolute() {
                    original = Some(p);
                }
            } else if let Some(value) = line.strip_prefix("DeletionDate=") {
                if let Ok(naive) = NaiveDateTime::parse_from_str(value.trim(), "%Y-%m-%dT%H:%M:%S") {
                    let secs = Local.from_local_datetime(&naive).earliest().map(|dt| dt.timestamp()).unwrap_or(0);
                    deleted_at = Some(crate::util::from_unix_secs(secs.max(0) as u64));
                }
            }
        }
        let original = original?;
        let deleted_at = deleted_at.or_else(|| fs::metadata(info_path).ok()?.modified().ok()).unwrap_or(SystemTime::UNIX_EPOCH);
        Some((id, original, deleted_at))
    }

    /// All recoverable items, newest first.
    pub fn list(&self) -> Vec<TrashItem> {
        let mut items = Vec::new();
        let Ok(entries) = fs::read_dir(self.info_dir()) else { return items };
        for entry in entries.flatten() {
            let info_path = entry.path();
            if info_path.extension().and_then(|e| e.to_str()) != Some("trashinfo") {
                continue;
            }
            let Ok(meta) = fs::symlink_metadata(&info_path) else { continue };
            if !meta.is_file() {
                continue;
            }
            let Some((id, original, deleted_at)) = self.read_record(&info_path) else { continue };
            let trashed_path = self.files_dir().join(&id);
            let Ok(file_meta) = fs::symlink_metadata(&trashed_path) else { continue };
            let is_dir = file_meta.is_dir();
            let size = if is_dir { crate::sizes::dir_size(&trashed_path) } else { file_meta.len() };
            let name = trashed_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| id.clone());
            items.push(TrashItem { id, original_path: original, name, trashed_path, deleted_at, is_dir, size });
        }
        items.sort_by(|a, b| b.deleted_at.cmp(&a.deleted_at).then_with(|| a.id.cmp(&b.id)));
        items
    }

    pub fn get(&self, id: &str) -> Option<TrashItem> {
        self.list().into_iter().find(|item| item.id == id)
    }

    /// Put an item back where it came from. If its original location is now
    /// occupied, restores under a numbered "name 2" in the same folder.
    pub fn restore(&self, id: &str) -> io::Result<PathBuf> {
        let info_path = self.info_path(id);
        let Some((_, original, _)) = self.read_record(&info_path) else {
            return Err(io::Error::new(io::ErrorKind::NotFound, "That item is no longer in the trash"));
        };
        let trashed_path = self.files_dir().join(id);
        if !trashed_path.exists() && fs::symlink_metadata(&trashed_path).is_err() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "The trashed file is missing"));
        }
        let parent = original.parent().unwrap_or_else(|| Path::new("/"));
        fs::create_dir_all(parent)?;
        let destination = if original.exists() || fs::symlink_metadata(&original).is_ok() {
            let name = original.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Restored".into());
            unique_path(parent, &name)
        } else {
            original.clone()
        };
        move_path(&trashed_path, &destination)?;
        let _ = fs::remove_file(&info_path);
        Ok(destination)
    }

    /// Delete one trashed item forever.
    pub fn purge(&self, id: &str) -> io::Result<()> {
        let info_path = self.info_path(id);
        if !info_path.exists() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "That item is no longer in the trash"));
        }
        let trashed_path = self.files_dir().join(id);
        if fs::symlink_metadata(&trashed_path).is_ok() {
            delete_permanently(&trashed_path)?;
        }
        let _ = fs::remove_file(&info_path);
        Ok(())
    }

    /// Delete everything in the trash permanently. Returns the count removed.
    pub fn empty(&self) -> io::Result<usize> {
        let mut removed = 0usize;
        for dir in [self.files_dir(), self.info_dir()] {
            let Ok(entries) = fs::read_dir(&dir) else { continue };
            for entry in entries.flatten() {
                let path = entry.path();
                if delete_permanently(&path).is_ok() {
                    removed += 1;
                }
            }
        }
        Ok(removed / 2)
    }

    /// Entries in the trash that have no usable `.trashinfo` (orphans).
    pub fn orphan_count(&self) -> usize {
        let Ok(entries) = fs::read_dir(self.files_dir()) else { return 0 };
        entries
            .flatten()
            .filter(|e| !self.info_path(&e.file_name().to_string_lossy()).exists())
            .count()
    }
}

trait StringPairExt {
    fn to_owned_pair(self) -> (String, String);
}
impl StringPairExt for (&str, &str) {
    fn to_owned_pair(self) -> (String, String) {
        (self.0.to_string(), self.1.to_string())
    }
}

fn absolutize(path: &Path) -> io::Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    // Lexically clean `.` and `..` without resolving symlinks.
    use std::path::Component;
    let mut cleaned = PathBuf::new();
    for comp in absolute.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                cleaned.pop();
            }
            other => cleaned.push(other.as_os_str()),
        }
    }
    Ok(cleaned)
}

fn move_path(from: &Path, to: &Path) -> io::Result<()> {
    match fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(rename_err) => {
            if fs::symlink_metadata(to).is_ok() {
                return Err(rename_err);
            }
            copy_tree(from, to)?;
            delete_permanently(from).map_err(|_| rename_err)
        }
    }
}

/// Copy a file, symlink or directory tree without following symlinks.
pub fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(from)?;
    if meta.file_type().is_symlink() {
        let target = fs::read_link(from)?;
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&target, to)
        }
        #[cfg(windows)]
        {
            let is_target_dir = fs::metadata(from).map(|m| m.is_dir()).unwrap_or(false);
            if is_target_dir {
                std::os::windows::fs::symlink_dir(&target, to)
            } else {
                std::os::windows::fs::symlink_file(&target, to)
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = target;
            fs::copy(from, to).map(|_| ())
        }
    } else if meta.is_dir() {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(from, to).map(|_| ())
    }
}

/// Convert a `FileEntry` into a display row for a trash listing.
pub fn trash_item_is_dir(item: &TrashItem) -> bool {
    item.is_dir || FileEntry::from_path(&item.trashed_path).map(|e| e.is_dir).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trashes_lists_and_restores_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let store = TrashStore::new(dir.path().join("Trash"));
        let file = home.join("my notes.txt");
        fs::write(&file, b"remember this").unwrap();

        let item = store.trash(&file).unwrap();
        assert!(!file.exists());
        assert!(item.trashed_path.exists());
        assert_eq!(item.original_path, file);
        assert_eq!(item.name, "my notes.txt");
        assert_eq!(item.size, 13);
        assert!(!item.is_dir);

        let info = fs::read_to_string(store.info_dir().join("my notes.txt.trashinfo")).unwrap();
        assert!(info.starts_with("[Trash Info]\n"));
        assert!(info.contains("Path="));
        assert!(info.contains("DeletionDate="));
        // Spaces are percent-encoded in the record and must not break parsing.
        assert!(info.contains("my%20notes.txt"));

        let listed = store.list();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0], item);

        let restored = store.restore(&item.id).unwrap();
        assert_eq!(restored, file);
        assert_eq!(fs::read_to_string(&file).unwrap(), "remember this");
        assert!(store.list().is_empty());
        assert!(!store.info_dir().join("my notes.txt.trashinfo").exists());
    }

    #[test]
    fn handles_name_collisions_in_trash() {
        let dir = tempfile::tempdir().unwrap();
        let store = TrashStore::new(dir.path().join("Trash"));
        let a = dir.path().join("a");
        fs::create_dir_all(a.join("x")).unwrap();
        let first = a.join("x").join("dup.txt");
        fs::write(&first, "one").unwrap();
        let second = a.join("dup.txt");
        fs::write(&second, "two").unwrap();

        let i1 = store.trash(&first).unwrap();
        let i2 = store.trash(&second).unwrap();
        assert_eq!(i1.id, "dup.txt");
        assert_eq!(i2.id, "dup.2.txt");
        assert_eq!(store.list().len(), 2);
        assert_eq!(fs::read_to_string(&i1.trashed_path).unwrap(), "one");
        assert_eq!(fs::read_to_string(&i2.trashed_path).unwrap(), "two");

        // Restoring when the original location is occupied chooses a new name.
        fs::write(&second, "new occupant").unwrap();
        let restored = store.restore(&i2.id).unwrap();
        assert_eq!(restored.file_name().unwrap(), "dup 2.txt");
        assert_eq!(fs::read_to_string(&restored).unwrap(), "two");
        assert_eq!(fs::read_to_string(&second).unwrap(), "new occupant");
    }

    #[test]
    fn trashes_folders_and_restores_them() {
        let dir = tempfile::tempdir().unwrap();
        let store = TrashStore::new(dir.path().join("Trash"));
        let folder = dir.path().join("project");
        fs::create_dir_all(folder.join("src")).unwrap();
        fs::write(folder.join("src").join("lib.rs"), "pub fn x() {}").unwrap();
        fs::write(folder.join("readme.md"), "# hi").unwrap();

        let item = store.trash(&folder).unwrap();
        assert!(item.is_dir);
        assert!(!folder.exists());
        // "pub fn x() {}" (13 bytes) + "# hi" (4 bytes).
        assert_eq!(item.size, 17);
        assert_eq!(store.list().len(), 1);

        let restored = store.restore(&item.id).unwrap();
        assert_eq!(restored, folder);
        assert_eq!(fs::read_to_string(folder.join("src").join("lib.rs")).unwrap(), "pub fn x() {}");
    }

    #[test]
    fn empty_purges_everything() {
        let dir = tempfile::tempdir().unwrap();
        let store = TrashStore::new(dir.path().join("Trash"));
        for name in ["one.txt", "two.txt"] {
            let f = dir.path().join(name);
            fs::write(&f, name).unwrap();
            store.trash(&f).unwrap();
        }
        let folder = dir.path().join("folder");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("inside"), "x").unwrap();
        store.trash(&folder).unwrap();
        assert_eq!(store.list().len(), 3);

        let removed = store.empty().unwrap();
        assert_eq!(removed, 3);
        assert!(store.list().is_empty());
        assert_eq!(store.orphan_count(), 0);
    }

    #[test]
    fn ignores_invalid_and_foreign_records() {
        let dir = tempfile::tempdir().unwrap();
        let store = TrashStore::new(dir.path().join("Trash"));
        fs::create_dir_all(store.info_dir()).unwrap();
        fs::create_dir_all(store.files_dir()).unwrap();
        fs::write(store.info_dir().join("bad.trashinfo"), "not a trash record").unwrap();
        fs::write(store.info_dir().join("missing.txt.trashinfo"), "[Trash Info]\nPath=/tmp/missing.txt\nDeletionDate=2026-01-01T00:00:00\n").unwrap();
        // A record whose file exists but has a relative path is rejected.
        fs::write(store.files_dir().join("relative.txt"), "x").unwrap();
        fs::write(store.info_dir().join("relative.txt.trashinfo"), "[Trash Info]\nPath=relative.txt\nDeletionDate=2026-01-01T00:00:00\n").unwrap();
        assert!(store.list().is_empty());
        assert!(store.restore("nope").is_err());
        assert!(store.purge("nope").is_err());
    }

    #[test]
    fn percent_roundtrip_non_ascii_and_special_chars() {
        let dir = tempfile::tempdir().unwrap();
        let store = TrashStore::new(dir.path().join("Trash"));
        let name = "résumé & notes #1 (final).txt";
        let file = dir.path().join(name);
        fs::write(&file, "data").unwrap();
        let item = store.trash(&file).unwrap();
        let info = fs::read_to_string(store.info_dir().join(format!("{}.trashinfo", item.id))).unwrap();
        assert!(!info.contains("résumé"));
        let listed = store.list();
        assert_eq!(listed[0].original_path, file);
        let restored = store.restore(&item.id).unwrap();
        assert_eq!(restored, file);
    }
}
