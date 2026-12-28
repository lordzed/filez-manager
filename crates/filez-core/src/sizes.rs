//! Folder footprint measurement, usable from background workers.

use rayon::prelude::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use walkdir::WalkDir;

/// Total logical bytes of a file or directory tree, ignoring symlinks and
/// unreadable entries. Cancellation returns `None`.
pub fn dir_size_cancellable(path: &Path, cancel: &AtomicBool) -> Option<u64> {
    let mut total: u64 = 0;
    let mut seen = 0u32;
    for entry in WalkDir::new(path).follow_links(false).into_iter().filter_entry(|e| {
        e.depth() == 0 || !cancel.load(Ordering::Relaxed)
    }) {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        seen = seen.wrapping_add(1);
        if seen.is_multiple_of(512) && cancel.load(Ordering::Relaxed) {
            return None;
        }
        let Ok(entry) = entry else { continue };
        if entry.file_type().is_file() {
            if let Ok(meta) = entry.metadata() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    if cancel.load(Ordering::Relaxed) {
        None
    } else {
        Some(total)
    }
}

/// Total logical bytes of a path, following the same rules as the UI.
pub fn dir_size(path: &Path) -> u64 {
    let cancel = AtomicBool::new(false);
    dir_size_cancellable(path, &cancel).unwrap_or(0)
}

/// Measure many directories in parallel, reporting each finished directory as
/// soon as it is known. Stale work stops when `cancel` is set.
pub fn compute_dir_sizes<F>(dirs: &[PathBuf], cancel: &AtomicBool, progress: F)
where
    F: Fn(PathBuf, u64) + Sync,
{
    dirs.par_iter().for_each(|dir| {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        if let Some(size) = dir_size_cancellable(dir, cancel) {
            if !cancel.load(Ordering::Relaxed) {
                progress(dir.clone(), size);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn measures_nested_files_not_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("a/b")).unwrap();
        fs::write(dir.path().join("root.bin"), vec![0u8; 100]).unwrap();
        fs::write(dir.path().join("a/one.bin"), vec![0u8; 40]).unwrap();
        fs::write(dir.path().join("a/b/two.bin"), vec![0u8; 60]).unwrap();
        assert_eq!(dir_size(dir.path()), 200);
        assert_eq!(dir_size(&dir.path().join("a")), 100);
        assert_eq!(dir_size(&dir.path().join("root.bin")), 100);

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.path().join("root.bin"), dir.path().join("link.bin")).unwrap();
            assert_eq!(dir_size(dir.path()), 200);
        }
    }

    #[cfg(unix)]
    #[test]
    fn does_not_follow_directory_symlink_loops() {
        let dir = tempfile::tempdir().unwrap();
        let inner = dir.path().join("inner");
        fs::create_dir_all(&inner).unwrap();
        fs::write(inner.join("data"), vec![7u8; 33]).unwrap();
        std::os::unix::fs::symlink(dir.path(), inner.join("loop")).unwrap();
        assert_eq!(dir_size(dir.path()), 33);
    }

    #[test]
    fn reports_progress_for_each_directory() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("f"), vec![0u8; 10]).unwrap();
        fs::write(b.join("f"), vec![0u8; 25]).unwrap();
        let seen = std::sync::Mutex::new(Vec::new());
        let cancel = AtomicBool::new(false);
        compute_dir_sizes(&[a.clone(), b.clone()], &cancel, |path, size| {
            seen.lock().unwrap().push((path, size));
        });
        let mut seen = seen.into_inner().unwrap();
        seen.sort();
        assert_eq!(seen, vec![(a, 10), (b, 25)]);
    }

    #[test]
    fn cancelled_work_reports_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("sub");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("f"), vec![0u8; 5]).unwrap();
        let cancel = AtomicBool::new(true);
        let called = std::sync::atomic::AtomicUsize::new(0);
        compute_dir_sizes(&[sub], &cancel, |_, _| {
            called.fetch_add(1, Ordering::Relaxed);
        });
        assert_eq!(called.load(Ordering::Relaxed), 0);
        assert_eq!(dir_size_cancellable(dir.path(), &cancel), None);
    }
}
